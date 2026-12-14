use std::fmt;

use anyhow::Context;
use clap::builder::{ArgPredicate, StringValueParser, Styles, TypedValueParser};
use clap::{Args, ValueEnum};

use crate::config::Config;
use crate::import::source::{Format, Readers, Uri};
use crate::import::{collection_name, Aimd, ExecuteOpts, RunId, RunOptions, Spec, To};
use crate::scope::ScopeArgs;

#[derive(Args, Debug)]
#[command(
    override_usage = "topk import [OPTIONS] --to <COLLECTION> <SOURCE>\n       topk import --resume <RUN>",
    help_template = "{about-with-newline}\n{usage-heading} {usage}\n\n{before-help}{all-args}",
    before_help = format!(r#"{header}Examples:{header:#}
  Preview an import
    topk import ./books.parquet --to books --dry-run

  Import files (* matches one folder, ** includes subfolders)
    topk import './data/*.parquet' --to books --id isbn -y

  Use folders as columns
    topk import 'data/{{lang}}/*.parquet' --to docs --partition lang
    topk import 'data/lang=sw/*.parquet' --to docs --partition lang

  Add search indexes
    topk import books.jsonl --to books -f title=keyword,body=semantic
    topk import docs.parquet --to docs -f embedding=vector:cosine

  Import from a database
    topk import postgres://user:pw@host/db#orders --to orders
    topk import mongodb://host/shop#products --to products
    topk import sqlite:./shop.db#orders --to orders
    topk import es://localhost:9200/articles --to articles"#, header = Styles::styled().get_header())
)]
pub struct ImportArgs {
    #[arg(
        required_unless_present = "resume",
        value_parser = StringValueParser::new().map(Input),
        help = "Source URL, file path, or glob"
    )]
    pub source: Option<Input>,
    #[arg(
        long,
        value_enum,
        help_heading = "Source options",
        help = "Input file format; overrides the file extension"
    )]
    pub format: Option<Format>,
    #[arg(
        long,
        value_name = "COLLECTION",
        required_unless_present = "resume",
        help = "Collection to import into; created when it does not exist"
    )]
    pub to: Option<String>,
    #[arg(hide = true, value_parser = |object: &str| Err::<String, _>(format!(
        "one import reads one source; put the table, collection or index in its URI, e.g. postgres://host/db#{object} or es://host/{object}"
    )))]
    pub object: Option<String>,
    #[arg(
        long,
        value_name = "RUN",
        conflicts_with_all = ["to", "id", "filter", "limit", "partition", "shard", "fields", "exclude", "renames", "dry_run"],
        help = "Continue a saved import from its last checkpoint. Add SOURCE if its URL needs credentials"
    )]
    pub resume: Option<RunId>,
    #[arg(short = 'y', long, help = "Skip confirmation")]
    pub yes: bool,
    #[arg(
        long,
        conflicts_with = "resume",
        help = "Show the import plan and validate a sample without writing"
    )]
    pub dry_run: bool,
    #[arg(long, hide = true, value_enum, default_value_t = Sink::Collection, conflicts_with = "resume")]
    pub sink: Sink,

    #[command(flatten)]
    pub plan: Spec,
    #[arg(long, hide = true, default_value_t = 4, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=256))]
    pub readers: usize,
    #[arg(long, hide = true, default_value = "32MiB", value_name = "SIZE", value_parser = batch_bytes)]
    pub chunk_bytes: bytesize::ByteSize,
    #[arg(
        long,
        value_name = "SIZE",
        value_parser = batch_bytes,
        default_value = "8GiB",
        default_value_if("resume", ArgPredicate::IsPresent, None),
        help_heading = "Tuning options",
        help = "Byte budget for queued and active writes"
    )]
    pub write_buffer: Option<bytesize::ByteSize>,
    #[arg(
        long,
        help = "Skip invalid rows and save a rejection report. Operational errors still stop the import"
    )]
    pub continue_on_error: bool,
    #[arg(
        short = 'c',
        long,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=1024),
        help_heading = "Tuning options",
        help = "Maximum concurrent upserts within --write-buffer"
    )]
    pub concurrency: Option<usize>,
    #[arg(
        long,
        value_name = "N",
        default_value_t = 4,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=1024),
        help_heading = "Tuning options",
        help = "Maximum TopK write connections sharing the concurrency limit"
    )]
    pub connections: usize,
    #[arg(
        short = 'b',
        long,
        value_name = "SIZE",
        value_parser = batch_bytes,
        default_value = "8MiB",
        default_value_if("resume", ArgPredicate::IsPresent, None),
        help_heading = "Tuning options",
        help = "Target document bytes per partition batch"
    )]
    pub batch_bytes: Option<bytesize::ByteSize>,
    #[arg(long, hide = true, default_value_t = 1, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=1024))]
    pub window_start: usize,
    #[arg(long, hide = true, default_value_t = 0.9, value_parser = window_cut)]
    pub window_cut: f64,
    #[arg(long, hide = true, default_value_t = 0.1, value_parser = window_grow)]
    pub window_grow: f64,
    #[arg(long, hide = true, default_value_t = 0.05, value_parser = window_grow)]
    pub window_gain: f64,
    #[arg(long, hide = true, default_value_t = 3, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=64))]
    pub window_rounds: usize,

    #[command(flatten)]
    pub scope: ScopeArgs,
}

impl ImportArgs {
    /// The run's options from these flags; with `--resume`, `saved` gives every flag left out.
    pub fn opts(&self, saved: Option<RunOptions>) -> anyhow::Result<(RunOptions, ExecuteOpts)> {
        let options = RunOptions {
            write_buffer: self
                .write_buffer
                .map(|size| size.as_u64())
                .or(saved.map(|saved| saved.write_buffer))
                .context("missing saved write buffer")?,
            concurrency: self
                .concurrency
                .or(saved.and_then(|saved| saved.concurrency)),
            batch_bytes: self
                .batch_bytes
                .map(|size| size.as_u64())
                .or(saved.map(|saved| saved.batch_bytes))
                .context("missing saved batch size")?,
            continue_on_error: self.continue_on_error
                || saved.is_some_and(|saved| saved.continue_on_error),
        };

        anyhow::ensure!(
            options.write_buffer >= options.batch_bytes,
            "--write-buffer must be at least --batch-bytes"
        );

        Ok((
            options,
            ExecuteOpts {
                retry: Default::default(),
                window: Aimd {
                    start: self.window_start,
                    cut: self.window_cut,
                    grow: self.window_grow,
                    gain: self.window_gain,
                    rounds: self.window_rounds,
                },
                readers: Readers {
                    count: self.readers,
                    chunk_bytes: self.chunk_bytes.as_u64(),
                },
            },
        ))
    }

    /// Where a new run writes: `--to` read as `--sink` names it. A collection is in the project
    /// and region `--project-id` and `--region` resolve to.
    pub async fn destination(&self, config: &Config) -> anyhow::Result<To> {
        let to = self
            .to
            .as_deref()
            .context("--to <collection> is required")?;
        Ok(match self.sink {
            Sink::Collection => To::Collection {
                name: collection_name(to)?,
                scope: self.scope.resolve(config).await?,
            },
            Sink::Web => To::Web {
                name: collection_name(to)?,
                scope: self.scope.resolve(config).await?,
            },
            Sink::Parquet => To::Parquet(std::path::absolute(&*shellexpand::tilde(to))?),
        })
    }
}

/// The kind of destination `--to` names.
#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum Sink {
    /// A collection, written by upsert.
    Collection,
    /// A web collection, written by web ingest.
    Web,
    /// A directory of parquet parts.
    Parquet,
}

/// Unresolved command input, kept out of diagnostics until credentials can be redacted.
#[derive(Clone)]
pub struct Input(String);

impl AsRef<str> for Input {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match Uri::parse(&self.0, None) {
            Ok(uri) => fmt::Debug::fmt(&uri, f),
            Err(_) => f.write_str("<unresolved source>"),
        }
    }
}

fn batch_bytes(raw: &str) -> Result<bytesize::ByteSize, String> {
    match raw.parse::<bytesize::ByteSize>()? {
        size if size.as_u64() == 0 => Err("must be at least 1B".into()),
        size => Ok(size),
    }
}

fn window_cut(raw: &str) -> Result<f64, String> {
    match raw.parse::<f64>().map_err(|e| e.to_string())? {
        cut if cut > 0.0 && cut < 1.0 => Ok(cut),
        _ => Err("must be between 0 and 1, exclusive".into()),
    }
}

fn window_grow(raw: &str) -> Result<f64, String> {
    match raw.parse::<f64>().map_err(|e| e.to_string())? {
        grow if grow.is_finite() && grow > 0.0 => Ok(grow),
        _ => Err("must be positive".into()),
    }
}
