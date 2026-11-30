use std::fmt;

use anyhow::Context;
use clap::builder::{StringValueParser, Styles, TypedValueParser};
use clap::Args;

use crate::import::{source::Format, Error, Plan};

use crate::client::ManagementClient;
use crate::config::Config;
use crate::import::source::{Readers, Source, Uri};
use crate::import::{collection_name, Aimd, ExecuteOpts, RunId, RunOptions, Spec};
use crate::scope::ScopeArgs;

const DEFAULT_READERS: usize = 4;
const DEFAULT_CHUNK_BYTES: u64 = 32 << 20;
const DEFAULT_WRITE_BUFFER: u64 = 8 << 30;
const DEFAULT_BATCH_BYTES: u64 = 8 << 20;
const DEFAULT_CONCURRENCY: usize = 1024;
const DEFAULT_WINDOW_START: usize = 8;
const DEFAULT_WINDOW_CUT: f64 = 0.9;
const DEFAULT_WINDOW_GROW: f64 = 0.1;
const DEFAULT_WINDOW_GAIN: f64 = 0.05;
const DEFAULT_WINDOW_ROUNDS: usize = 3;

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
        value_parser = collection_name,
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

    #[command(flatten)]
    pub plan: Spec,
    #[arg(long, hide = true, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=256))]
    pub readers: Option<usize>,
    #[arg(long, hide = true, value_name = "SIZE", value_parser = batch_bytes)]
    pub chunk_bytes: Option<bytesize::ByteSize>,
    #[arg(long, value_name = "SIZE", value_parser = batch_bytes, help_heading = "Tuning options", help = "Byte budget for queued and active writes")]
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
        short = 'b',
        long,
        value_name = "SIZE",
        value_parser = batch_bytes,
        help_heading = "Tuning options",
        help = "Target document bytes per partition batch"
    )]
    pub batch_bytes: Option<bytesize::ByteSize>,
    #[arg(long, hide = true, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=1024))]
    pub window_start: Option<usize>,
    #[arg(long, hide = true, value_parser = window_cut)]
    pub window_cut: Option<f64>,
    #[arg(long, hide = true, value_parser = window_grow)]
    pub window_grow: Option<f64>,
    #[arg(long, hide = true, value_parser = window_grow)]
    pub window_gain: Option<f64>,
    #[arg(long, hide = true, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=64))]
    pub window_rounds: Option<usize>,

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
                .unwrap_or(DEFAULT_WRITE_BUFFER),
            concurrency: self
                .concurrency
                .or(saved.and_then(|saved| saved.concurrency)),
            batch_bytes: self
                .batch_bytes
                .map(|size| size.as_u64())
                .or(saved.map(|saved| saved.batch_bytes))
                .unwrap_or(DEFAULT_BATCH_BYTES),
            continue_on_error: self.continue_on_error
                || saved.is_some_and(|saved| saved.continue_on_error),
        };
        anyhow::ensure!(
            options.write_buffer >= options.batch_bytes,
            "--write-buffer must be at least --batch-bytes"
        );
        let max = (options.write_buffer / options.batch_bytes)
            .min(options.concurrency.unwrap_or(DEFAULT_CONCURRENCY) as u64)
            as usize;

        Ok((
            options,
            ExecuteOpts {
                window: Aimd {
                    start: self.window_start.unwrap_or(DEFAULT_WINDOW_START),
                    max,
                    cut: self.window_cut.unwrap_or(DEFAULT_WINDOW_CUT),
                    grow: self.window_grow.unwrap_or(DEFAULT_WINDOW_GROW),
                    gain: self.window_gain.unwrap_or(DEFAULT_WINDOW_GAIN),
                    rounds: self.window_rounds.unwrap_or(DEFAULT_WINDOW_ROUNDS),
                },
                readers: Readers {
                    count: self.readers.unwrap_or(DEFAULT_READERS),
                    chunk_bytes: self
                        .chunk_bytes
                        .map(|size| size.as_u64())
                        .unwrap_or(DEFAULT_CHUNK_BYTES),
                },
            },
        ))
    }

    pub async fn source(&self, uri: Uri, config: &Config) -> anyhow::Result<Source> {
        anyhow::ensure!(
            self.plan.shard.is_none() || matches!(uri, Uri::Files(_)),
            "--shard splits a glob's files; {uri} is not a file source"
        );
        if let Uri::Topk {
            project,
            collection: name,
        } = &uri
        {
            let project_id = project.clone().context("topk:// source has no project")?;
            let collection = ManagementClient::new(config.clone())?
                .collections()
                .get(&project_id, name)
                .await?;
            anyhow::ensure!(
                !collection.region.is_empty(),
                "source collection has no region"
            );
            let client = config.data_client(project_id, &collection.region)?;
            return Ok(Source::topk(client, uri, collection.schema)?);
        }
        Ok(Source::connect(uri).await?)
    }
    pub fn uri(&self, saved: Option<&Plan>) -> Result<Option<Uri>, Error> {
        if let (Some(plan), Some(format)) = (saved, self.format) {
            let uri = Uri::parse(&plan.source, plan.format)?;
            if !matches!(uri, Uri::Files(file) if file.format == format) {
                return Err(Error::InvalidArgument(
                    "cannot change the saved input format; start a new import".into(),
                ));
            }
        }
        let format = saved.and_then(|plan| plan.format).or(self.format);
        self.source
            .as_ref()
            .map(|source| Uri::parse(&source.0, format))
            .transpose()
    }
}

/// Unresolved command input, kept out of diagnostics until credentials can be redacted.
#[derive(Clone)]
pub struct Input(String);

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
