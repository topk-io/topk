use std::collections::VecDeque;
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytesize::ByteSize;
use comfy_table::{presets::NOTHING, Attribute, Cell, Color, ContentArrangement, Table};
use dialoguer::console::{style, Term};
use indicatif::{HumanCount, ProgressStyle};
use topk_rs::proto::v1::control::{
    field_index, field_type::DataType, field_type_list::ListValueType, InvertedIndexType,
    KeywordIndexType, VectorDistanceMetric,
};
use tracing::Span;
use tracing_indicatif::span_ext::IndicatifSpanExt;
use tracing_indicatif::suspend_tracing_indicatif;

use crate::import::{Error, Event, Plan, To};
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
        if self.progress.failed != 0 {
            if let Some(path) = &self.rejected {
                self.message(format_args!("Skipped rows: {}", path.display()))?;
            }
        }
        Ok(())
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        if !self.status.is_disabled() {
            self.status.pb_set_message(&self.progress.render(now));
        } else if let Some(line) = self.progress.line(now) {
            let _ = self.message(line);
        }
    }

    pub fn event(&mut self, event: Event) -> Result<()> {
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
                    self.status
                        .pb_set_style(&ProgressStyle::with_template("\n{spinner} {msg}\n")?);
                    self.status.pb_start();
                }
            }
            Event::Progress { written, bytes } => {
                self.progress.written = (written, bytes);
            }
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
                self.status = Span::none();
                if self.format == Output::Text {
                    self.message(format_args!(
                        "{} {} docs · {}{} · {}",
                        style("Imported").for_stderr().green().bold(),
                        HumanCount(outcome.rows as u64),
                        ByteSize(bytes),
                        match outcome.failed {
                            0 => String::new(),
                            rows => format!(
                                " · {}",
                                style(format!("{rows} skipped")).for_stderr().yellow()
                            ),
                        },
                        humantime::format_duration(Duration::from_secs(elapsed.as_secs())),
                    ))?;
                }
                if self.format == Output::Json {
                    json_line(&mut io::stdout().lock(), &outcome)?;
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

struct ProgressDisplay {
    started: Instant,
    printed: Instant,
    failed: usize,
    written: (usize, u64),
    samples: VecDeque<(Instant, u64)>,
}

impl ProgressDisplay {
    fn new(now: Instant) -> Self {
        Self {
            started: now,
            printed: now,
            failed: 0,
            written: (0, 0),
            samples: VecDeque::from([(now, 0)]),
        }
    }

    /// Without a terminal, a plain line every `LINE_EVERY` instead of the redrawn bar.
    fn line(&mut self, now: Instant) -> Option<String> {
        if now.duration_since(self.printed) < LINE_EVERY {
            return None;
        }
        self.printed = now;
        Some(self.render(now))
    }

    fn render(&mut self, now: Instant) -> String {
        let (rows, bytes) = self.written;
        while self.samples.len() > 1
            && now.duration_since(self.samples[1].0) >= Duration::from_secs(5)
        {
            self.samples.pop_front();
        }
        let (sampled, old_bytes) = self.samples[0];
        let seconds = now.duration_since(sampled).as_secs_f64().max(f64::EPSILON);
        self.samples.push_back((now, bytes));
        let rows = match rows {
            0..1_000 => rows.to_string(),
            1_000..1_000_000 => format!("{:.2}k", rows as f64 / 1_000.0),
            _ => format!("{:.2}M", rows as f64 / 1_000_000.0),
        };
        let mut message = format!(
            "{rows} docs · {} written · {}/s · elapsed {}",
            ByteSize(bytes),
            ByteSize(((bytes - old_bytes) as f64 / seconds) as u64),
            humantime::format_duration(Duration::from_secs(
                now.duration_since(self.started).as_secs(),
            )),
        );
        if self.failed != 0 {
            message.push_str(&format!(" · {} skipped", self.failed));
        }
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::Outcome;
    use rstest::rstest;
    use tracing_subscriber::prelude::*;

    #[test]
    fn progress_output() {
        let subscriber = tracing_subscriber::registry().with(
            tracing_indicatif::IndicatifLayer::new()
                .with_progress_style(tracing_indicatif::style::ProgressStyle::default_spinner()),
        );
        let _guard = tracing::subscriber::set_default(subscriber);
        let mut output = ImportOutput::new(Output::Text);
        output
            .event(Event::Started {
                run: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
                rejected_path: std::env::temp_dir().join("unused.rejected.jsonl"),
                resumed_after: None,
            })
            .unwrap();
        assert_eq!(!output.status.is_disabled(), io::stderr().is_terminal());
        output
            .event(Event::Progress {
                written: 100,
                bytes: 1_048_576,
            })
            .unwrap();
        output.progress.started -= Duration::from_secs(2);
        output.progress.samples[0].0 -= Duration::from_secs(2);
        output.tick();
        output
            .event(Event::Completed {
                outcome: Outcome::default().success(100),
                elapsed: Duration::from_secs(2),
                bytes: 1_048_576,
                rejected_rows: 0,
            })
            .unwrap();
        assert_eq!(output.progress.written, (100, 1_048_576));
        assert!(output.status.is_disabled());
    }

    #[test]
    fn progress_lines_without_terminal() {
        let now = Instant::now();
        let mut progress = ProgressDisplay::new(now);
        assert_eq!(progress.line(now + Duration::from_secs(9)), None);
        progress.written = (100, 1_048_576);
        let line = progress.line(now + Duration::from_secs(10)).unwrap();
        assert!(line.starts_with("100 docs · "), "{line}");
        assert_eq!(progress.line(now + Duration::from_secs(15)), None);
        assert!(progress.line(now + Duration::from_secs(20)).is_some());
    }

    #[rstest]
    #[case::writes_stall(
        (400, 4_194_304), 3,
        "400 docs · 4.2 MB written · 2.1 MB/s · elapsed 2s · 3 skipped"
    )]
    #[case::first_write_pending(
        (0, 0), 0, "0 docs · 0 B written · 0 B/s · elapsed 2s"
    )]
    #[case::small_rate((1, 100), 0, "1 docs · 100 B written · 50 B/s · elapsed 2s")]
    #[case::kilobyte_rate((1, 2048), 0, "1 docs · 2.0 KB written · 1.0 KB/s · elapsed 2s")]
    #[case::thousand_docs((123_310, 0), 0, "123.31k docs · 0 B written · 0 B/s · elapsed 2s")]
    #[case::million_docs((1_957_082, 0), 0, "1.96M docs · 0 B written · 0 B/s · elapsed 2s")]
    fn progress_rates(
        #[case] written: (usize, u64),
        #[case] skipped: usize,
        #[case] initial: &str,
    ) {
        let now = Instant::now();
        let mut progress = ProgressDisplay::new(now);
        progress.written = written;
        progress.failed = skipped;
        assert_eq!(progress.render(now + Duration::from_secs(2)), initial);
        let mut message = String::new();
        for tick in 9..=40 {
            message = progress.render(now + Duration::from_millis(tick * 250));
        }
        assert!(message.contains(" · 0 B/s · elapsed 10s"), "{message}");
        assert!(progress.samples.len() <= 22);
        assert!(!message.contains("last write"), "{message}");
        assert!(!message.contains("waiting"), "{message}");
        progress.written = (500, 5_242_880);
        let message = progress.render(now + Duration::from_secs(11));
        assert!(!message.contains(" · 0 B/s"), "{message}");
        let message = progress.render(now + Duration::from_secs(656));
        assert!(message.contains(" · elapsed 10m 56s"), "{message}");
    }
}
