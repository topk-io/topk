use std::collections::VecDeque;
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytesize::ByteSize;
use comfy_table::{presets::NOTHING, Attribute, Cell, Color, ContentArrangement, Table};
use dialoguer::console::{style, Term};
use indicatif::HumanCount;
use topk_rs::proto::v1::control::{
    field_index, field_type::DataType, field_type_list::ListValueType, InvertedIndexType,
    KeywordIndexType, VectorDistanceMetric,
};
use tracing::Span;
use tracing_indicatif::span_ext::IndicatifSpanExt;
use tracing_indicatif::suspend_tracing_indicatif;

use crate::import::{Error, Event, Plan, To, WriteProgress};
use crate::output::{json_line, Output};

pub struct ImportOutput {
    format: Output,
    status: Span,
    progress: ProgressDisplay,
    rejected: Option<PathBuf>,
}

impl ImportOutput {
    pub fn new(format: Output) -> Self {
        Self {
            format,
            status: Span::none(),
            progress: ProgressDisplay::new(Instant::now()),
            rejected: None,
        }
    }

    pub fn message(&self, message: impl Display) -> io::Result<()> {
        suspend_tracing_indicatif(|| writeln!(io::stderr().lock(), "{message}"))
    }

    pub fn confirm(&self, to: &To, plan: &Plan, yes: bool) -> Result<bool> {
        suspend_tracing_indicatif(|| {
            let mut out = Term::stderr();
            Self::write_plan(to, plan, &mut out)?;
            writeln!(out)
        })?;
        crate::prompt::Prompt::confirm(format!("Import into {to}?"), yes)
            .context("pass --yes to import without confirmation")
    }

    pub fn plan(&self, to: &To, plan: &Plan) -> Result<()> {
        match self.format {
            Output::Json => {
                let into = match to.scope() {
                    Some(scope) => format!(
                        "into {to}, project {}, region {}",
                        scope.project_id, scope.region
                    ),
                    None => format!("into {to}"),
                };
                self.message(style(into).for_stderr().dim())?;
                json_line(&mut io::stdout().lock(), plan)?;
            }
            Output::Text => Self::write_plan(to, plan, &mut Term::stdout())?,
        }
        Ok(())
    }

    fn write_plan(to: &To, plan: &Plan, out: &mut Term) -> io::Result<()> {
        let style = out.style();
        writeln!(
            out,
            "{} {}",
            style.clone().bold().apply_to("Import into"),
            style.clone().cyan().bold().apply_to(to)
        )?;
        if let Some(scope) = to.scope() {
            writeln!(
                out,
                "  Project    {}\n  Region     {}",
                style.clone().dim().apply_to(&scope.project_id),
                style.clone().dim().apply_to(&scope.region)
            )?;
        }
        writeln!(out, "  Source     {}", plan.scan.from)?;
        writeln!(out, "  ID         {}", plan.id)?;
        if let Some(partition) = &plan.partition {
            writeln!(out, "  Partition  {partition}")?;
        }
        if let Some(filter) = &plan.scan.filter {
            writeln!(out, "  Filter     {filter}")?;
        }
        if let Some(limit) = plan.scan.limit {
            writeln!(out, "  Limit      {limit}")?;
        }
        if let Some(shard) = plan.scan.shard {
            writeln!(out, "  Shard      {shard}")?;
        }
        if !plan.exclude.is_empty() {
            writeln!(out, "  Exclude    {}", plan.exclude.join(", "))?;
        }

        if plan.fields.is_empty() {
            return Ok(());
        }

        let columns = if plan
            .fields
            .values()
            .any(|field| field.schema.index.is_some())
        {
            3
        } else {
            2
        };
        let mut table = Table::new();
        table.load_preset(NOTHING).force_no_tty();
        if out.features().colors_supported() {
            table.enforce_styling();
        }
        if let Some((_, width)) = out.size_checked() {
            table
                .set_width(width.saturating_sub(1))
                .set_content_arrangement(ContentArrangement::Dynamic);
        }
        table.set_header(
            ["Field", "Type", "Index"]
                .into_iter()
                .take(columns)
                .map(|name| Cell::new(name).add_attribute(Attribute::Bold)),
        );

        for (name, field) in &plan.fields {
            let ty = field
                .schema
                .data_type
                .as_ref()
                .and_then(|ty| ty.data_type.as_ref());
            let ty = match ty {
                Some(DataType::Text(_)) => "text".to_string(),
                Some(DataType::Integer(_)) => "int".to_string(),
                Some(DataType::Float(_)) => "float".to_string(),
                Some(DataType::Boolean(_)) => "bool".to_string(),
                Some(DataType::Bytes(_)) => "bytes".to_string(),
                Some(DataType::Image(_)) => "image".to_string(),
                Some(DataType::Timestamp(_)) => "timestamp".to_string(),
                Some(DataType::Struct(_)) => "struct".to_string(),
                Some(DataType::List(list)) => match list.value_type() {
                    ListValueType::String => "text_list",
                    ListValueType::Integer => "int_list",
                    ListValueType::Float => "float_list",
                    _ => "list",
                }
                .to_string(),
                Some(DataType::F32Vector(v)) => format!("vector:{}", v.dimension),
                Some(DataType::F16Vector(v)) => format!("f16_vector:{}", v.dimension),
                Some(DataType::F8Vector(v)) => format!("f8_vector:{}", v.dimension),
                Some(DataType::U8Vector(v)) => format!("u8_vector:{}", v.dimension),
                Some(DataType::I8Vector(v)) => format!("i8_vector:{}", v.dimension),
                Some(DataType::BinaryVector(v)) => format!("binary_vector:{}", v.dimension),
                Some(DataType::Matrix(m)) => format!("matrix:{}", m.dimension),
                Some(
                    DataType::F32SparseVector(_)
                    | DataType::F16SparseVector(_)
                    | DataType::F8SparseVector(_)
                    | DataType::U8SparseVector(_)
                    | DataType::I8SparseVector(_),
                ) => "sparse".to_string(),
                _ => "unknown".to_string(),
            };
            let index = match field.schema.index.as_ref().and_then(|i| i.index.as_ref()) {
                Some(field_index::Index::KeywordIndex(i))
                    if i.index_type() == KeywordIndexType::Exact =>
                {
                    "exact"
                }
                Some(field_index::Index::KeywordIndex(_)) => "keyword",
                Some(field_index::Index::SemanticIndex(i)) => match i.inverted_index() {
                    InvertedIndexType::Ngram => "semantic:ngram",
                    InvertedIndexType::None => "semantic:none",
                    _ => "semantic",
                },
                Some(field_index::Index::NgramIndex(_)) => "ngram",
                Some(field_index::Index::VectorIndex(i)) => match i.metric() {
                    VectorDistanceMetric::Cosine => "cosine",
                    VectorDistanceMetric::Euclidean => "euclidean",
                    VectorDistanceMetric::DotProduct => "dot_product",
                    VectorDistanceMetric::Hamming => "hamming",
                    _ => "unknown",
                },
                Some(field_index::Index::MultiVectorIndex(_)) => "maxsim",
                None => "",
            };
            let name = match &field.from {
                Some(from) => format!("{name} ← {from}"),
                None => name.clone(),
            };
            table.add_row(
                [
                    Cell::new(name).fg(Color::Cyan),
                    Cell::new(ty),
                    Cell::new(index),
                ]
                .into_iter()
                .take(columns),
            );
        }

        writeln!(out)?;
        for line in table.to_string().lines() {
            writeln!(out, " {}", line.trim_end())?;
        }
        Ok(())
    }

    pub fn error(&mut self, error: &Error) -> io::Result<()> {
        self.status = Span::none();
        self.message(format_args!(
            "{} {error:#}",
            style("error:").for_stderr().red().bold()
        ))?;
        if let Error::WriteTimeout {
            last: Some(last), ..
        } = error
        {
            self.message(format_args!("last error: {last}"))?;
        }
        if self.progress.failed != 0 {
            if let Some(path) = &self.rejected {
                self.message(format_args!("Skipped rows: {}", path.display()))?;
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, writes: WriteProgress) {
        // Started supplies the report path and resets the clock after confirmation.
        if self.rejected.is_none() {
            return;
        }

        let now = Instant::now();
        if !self.status.is_disabled() {
            self.status
                .pb_set_message(&self.progress.render(now, writes));
        } else if let Some(line) = self.progress.line(now, writes) {
            let _ = self.message(line);
        }
    }

    pub fn event(&mut self, event: Event, retry_count: usize) -> Result<()> {
        match event {
            Event::Started {
                rejected_path,
                resumed_after,
                ..
            } => {
                if let Some(rows) = resumed_after {
                    self.message(format_args!("Resuming after {rows} rows"))?;
                }
                self.rejected = Some(rejected_path);
                self.progress = ProgressDisplay::new(Instant::now());
                if self.format == Output::Text && io::stderr().is_terminal() {
                    self.status = tracing::info_span!(parent: None, "import_progress", indicatif.pb_show = tracing::field::Empty);
                    self.tick(WriteProgress::default());
                    self.status.pb_start();
                }
            }
            Event::Progress { .. } => {}
            Event::Skipped { row, part, error } => {
                self.progress.failed += 1;
                match self.progress.failed {
                    1..=3 => self.message(format_args!(
                        "{} {}{error}",
                        style("Skipped").for_stderr().yellow(),
                        match (row, &part) {
                            (Some(row), Some(part)) => format!("{part} row {row}: "),
                            (Some(row), None) => format!("row {row}: "),
                            (None, _) => String::new(),
                        }
                    ))?,
                    4 => self
                        .message("Additional skipped rows are recorded in the rejection report.")?,
                    _ => {}
                }
            }
            Event::Completed {
                outcome,
                elapsed,
                bytes,
                rejected_rows,
            } => {
                let imported = if self.status.is_disabled() {
                    "Imported"
                } else {
                    "✓ Imported"
                };
                self.status = Span::none();
                if self.format == Output::Json {
                    json_line(&mut io::stdout().lock(), &outcome)?;
                }

                if self.format == Output::Text || retry_count != 0 {
                    let summary = self.message(format_args!(
                        "{} {} · {}{} · {}{}",
                        style(imported).for_stderr().green().bold(),
                        docs(outcome.rows, true),
                        ByteSize(bytes),
                        match outcome.failed {
                            0 => String::new(),
                            rows => format!(
                                " · {}",
                                style(format!("{rows} skipped")).for_stderr().yellow()
                            ),
                        },
                        time(elapsed),
                        retries(retry_count),
                    ));
                    if self.format == Output::Text {
                        summary?;
                    }
                }
                if let Some(path) = &self.rejected {
                    if rejected_rows != 0 {
                        self.message(format_args!("Skipped rows: {}", path.display()))?;
                    }
                }
            }
        }
        Ok(())
    }
}

const LINE_EVERY: Duration = Duration::from_secs(10);
const RATE_WINDOW: Duration = Duration::from_secs(5);

struct ProgressDisplay {
    started: Instant,
    failed: usize,
    samples: VecDeque<(Instant, u64)>,
}

impl ProgressDisplay {
    fn new(now: Instant) -> Self {
        Self {
            started: now,
            failed: 0,
            samples: VecDeque::from([(now, 0)]),
        }
    }

    /// Without a terminal, a plain line every `LINE_EVERY` instead of the redrawn bar.
    fn line(&mut self, now: Instant, writes: WriteProgress) -> Option<String> {
        (now.duration_since(self.samples.back()?.0) >= LINE_EVERY).then(|| self.render(now, writes))
    }

    fn render(&mut self, now: Instant, writes: WriteProgress) -> String {
        while self.samples.len() > 1 && now.duration_since(self.samples[1].0) >= RATE_WINDOW {
            self.samples.pop_front();
        }
        let (sampled, old_bytes) = self.samples[0];
        let seconds = now.duration_since(sampled).as_secs_f64().max(f64::EPSILON);
        self.samples.push_back((now, writes.bytes));

        let elapsed = time(now.duration_since(self.started));
        let mut message = match writes.last_write {
            None => format!("Starting import · {elapsed}"),
            Some(last) => {
                let docs = docs(writes.written, false);
                let age = now.duration_since(last);
                if writes.pending && age >= RATE_WINDOW {
                    format!("{docs} · last write {} ago", time(age))
                } else {
                    let rate = ByteSize(((writes.bytes - old_bytes) as f64 / seconds) as u64);
                    format!("{docs} · {rate}/s · {elapsed}")
                }
            }
        };
        if self.failed != 0 {
            message.push_str(&format!(" · {} skipped", self.failed));
        }
        message + &retries(writes.retries)
    }
}

fn time(duration: Duration) -> impl Display {
    humantime::format_duration(Duration::from_secs(duration.as_secs()))
}

fn docs(rows: usize, exact: bool) -> String {
    match rows {
        1 => "1 doc".into(),
        1_000..1_000_000 if !exact || rows.is_multiple_of(10) => {
            format!("{}k docs", (rows as f64 / 10.0).round() / 100.0)
        }
        1_000_000.. if !exact || rows.is_multiple_of(10_000) => {
            format!("{}M docs", (rows as f64 / 10_000.0).round() / 100.0)
        }
        _ => format!("{} docs", HumanCount(rows as u64)),
    }
}

fn retries(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => " · 1 retry".into(),
        _ => format!(" · {count} retries"),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::import::Outcome;
    use rstest::rstest;
    use tracing_subscriber::prelude::*;

    fn completed(outcome: Outcome) -> Event {
        Event::Completed {
            outcome,
            elapsed: Duration::from_secs(2),
            bytes: 1_048_576,
            rejected_rows: 0,
        }
    }

    #[test]
    fn progress_output() -> Result<()> {
        let subscriber = tracing_subscriber::registry().with(
            tracing_indicatif::IndicatifLayer::new()
                .with_progress_style(tracing_indicatif::style::ProgressStyle::default_spinner()),
        );
        let _guard = tracing::subscriber::set_default(subscriber);
        let mut output = ImportOutput::new(Output::Text);
        output.progress = ProgressDisplay::new(Instant::now() - LINE_EVERY);
        output.tick(Default::default());
        assert_eq!(output.progress.samples.len(), 1);

        let started = Event::Started {
            run: "12345678-1234-4234-8234-123456789abc".parse()?,
            rejected_path: std::env::temp_dir().join("unused.rejected.jsonl"),
            resumed_after: None,
        };
        output.event(started, 0)?;
        assert_eq!(!output.status.is_disabled(), io::stderr().is_terminal());
        let writes = WriteProgress {
            written: 100,
            bytes: 1_048_576,
            last_write: Some(Instant::now()),
            ..Default::default()
        };
        output.progress = ProgressDisplay::new(Instant::now() - Duration::from_secs(2));
        output.tick(writes);
        output.event(completed(Outcome::default().success(100)), 0)?;
        assert!(output.status.is_disabled());
        Ok(())
    }

    #[test]
    fn json_after_retry_with_closed_stderr() -> Result<()> {
        let outcome = Outcome::default().success(7);
        if std::env::var_os("TOPK_TEST_CLOSED_STDERR").is_some() {
            return ImportOutput::new(Output::Json).event(completed(outcome), 1);
        }

        let (_, stderr) = io::pipe()?;
        let output = Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg("commands::import::output::tests::json_after_retry_with_closed_stderr")
            .env("TOPK_TEST_CLOSED_STDERR", "1")
            .stderr(stderr)
            .output()?;
        let stdout = String::from_utf8(output.stdout)?;
        assert!(output.status.success(), "{stdout}");
        assert!(
            stdout.contains(&serde_json::to_string(&outcome)?),
            "{stdout}"
        );
        Ok(())
    }

    #[test]
    fn progress_lines_without_terminal() {
        let start = Instant::now();
        let mut progress = ProgressDisplay::new(start);
        let at = |s| start + Duration::from_secs(s);
        let mut line = |s, writes| progress.line(at(s), writes);
        let mut writes = WriteProgress {
            pending: true,
            ..Default::default()
        };
        assert_eq!(line(9, writes), None);
        assert_eq!(line(10, writes).unwrap(), "Starting import · 10s");
        writes.retries = 1;
        assert_eq!(line(15, writes), None);
        assert_eq!(line(20, writes).unwrap(), "Starting import · 20s · 1 retry");

        writes.written = 142_000;
        writes.bytes = 1_048_576;
        writes.last_write = Some(at(21));
        writes.retries = 4;
        assert_eq!(
            line(30, writes).unwrap(),
            "142k docs · last write 9s ago · 4 retries"
        );
        writes.pending = false;
        assert_eq!(
            line(40, writes).unwrap(),
            "142k docs · 0 B/s · 40s · 4 retries"
        );
    }

    #[rstest]
    #[case::writes_stall((400, 4_194_304), 3, "400 docs · 2.1 MB/s · 2s · 3 skipped")]
    #[case::small_rate((1, 100), 0, "1 doc · 50 B/s · 2s")]
    #[case::kilobyte_rate((1, 2048), 0, "1 doc · 1.0 KB/s · 2s")]
    #[case::thousand_docs((123_310, 0), 0, "123.31k docs · 0 B/s · 2s")]
    #[case::million_docs((1_957_082, 0), 0, "1.96M docs · 0 B/s · 2s")]
    fn progress_rates(
        #[case] written: (usize, u64),
        #[case] skipped: usize,
        #[case] initial: &str,
    ) {
        let now = Instant::now();
        let mut progress = ProgressDisplay::new(now);
        progress.failed = skipped;
        let at = |s| now + Duration::from_secs(s);
        let mut writes = WriteProgress {
            written: written.0,
            bytes: written.1,
            last_write: Some(at(2)),
            pending: true,
            retries: 0,
        };
        assert_eq!(progress.render(at(2), writes), initial);
        for tick in 9..=40 {
            let message = progress.render(now + Duration::from_millis(tick * 250), writes);
            assert_eq!(message.contains("last write"), tick >= 28, "{message}");
        }
        assert!(progress.samples.len() <= 22);
        writes.written += 500;
        writes.bytes += 5_242_880;
        writes.last_write = Some(at(11));
        let message = progress.render(at(11), writes);
        assert!(!message.contains(" · 0 B/s"), "{message}");
        assert!(message.contains("/s · 11s"), "{message}");
        writes.pending = false;
        let message = progress.render(at(656), writes);
        assert!(message.contains(" · 10m 56s"), "{message}");
    }
}
