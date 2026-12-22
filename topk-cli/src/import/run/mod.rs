mod input;
mod positions;
mod window;
mod writes;

use std::cell::Cell;
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, LineWriter, Write};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::future::Either;
use futures::stream::LocalBoxStream;
use futures::{Stream, StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, FromInto};
use tracing::{info, warn};

use crate::client::RetryConfig;
use crate::import::error::Error;
use crate::import::plan::Plan;
use crate::import::sink::Sink;
use crate::import::sink::To;
use crate::import::source::{Format, Readers, Resume, Source, Uri};
use crate::storage;

use input::{Input, Item};
use positions::Positions;
pub use uuid::Uuid as RunId;
pub use window::Aimd;
use window::Window;
pub use writes::WriteProgress;
use writes::Writes;

const DEFAULT_CONCURRENCY: usize = 1024;
/// Nominal document bytes that the default concurrency keeps queued or in flight.
const WRITE_BUFFER: u64 = 1 << 30;

pub struct Run {
    pub id: RunId,
    state: State,
    path: PathBuf,
    _lock: File,
}

impl Run {
    /// Acquires the run lock. The execution stream saves the first checkpoint.
    pub async fn start(
        directory: &Path,
        to: To,
        plan: Plan,
        options: RunOptions,
    ) -> Result<Run, Error> {
        let state = State {
            to,
            plan: Arc::new(plan),
            options,
            progress: None,
        };
        let id = RunId::new_v4();
        let path = directory.join(format!("{id}.toml"));
        Ok(Run {
            id,
            _lock: storage::lock(path.with_extension("lock")).await?,
            path,
            state,
        })
    }

    pub async fn load(directory: &Path, id: RunId) -> Result<Run, Error> {
        let path = directory.join(format!("{id}.toml"));
        let lock = storage::lock(path.with_extension("lock")).await?;
        let state: State = storage::read_toml(&path)
            .map_err(|error| {
                Error::Setup(error.context(format!(
                    "run {id} cannot be resumed: invalid or older saved state; start a new import"
                )))
            })?
            .ok_or_else(|| {
                let _ = std::fs::remove_file(path.with_extension("lock"));
                invalid!("no run {id} to resume ({})", path.display())
            })?;
        state.plan.validate()?;
        if let (Some(resume), Some(limit)) = (state.resumed(), state.plan.scan.limit) {
            ensure!(
                resume.consumed <= limit,
                "checkpoint consumed {} rows, exceeding limit {limit}",
                resume.consumed
            );
        }
        Ok(Run {
            id,
            state,
            path,
            _lock: lock,
        })
    }

    pub fn to(&self) -> &To {
        &self.state.to
    }

    pub fn plan(&self) -> &Plan {
        &self.state.plan
    }

    pub fn options(&self) -> RunOptions {
        self.state.options
    }

    pub fn set_options(&mut self, options: RunOptions) {
        self.state.options = options;
    }

    pub fn resumed_after(&self) -> Option<u64> {
        self.state.resumed().map(|resume| resume.consumed)
    }

    /// Removes completed state before a caller reconnects to either service.
    pub fn remove_if_done(&self) -> Result<bool, Error> {
        let done = match &self.state.progress {
            Some(Progress::Done) => true,
            Some(Progress::After(resume)) => self.plan().scan.limit == Some(resume.consumed),
            None => false,
        };
        if done {
            self.remove()?;
        }
        Ok(done)
    }

    pub fn source(&self, supplied: Option<&str>, format: Option<Format>) -> Result<Uri, Error> {
        ensure!(
            !matches!(self.to(), To::Parquet(_)),
            "Parquet imports cannot be resumed. Start a new import into an empty directory."
        );
        Uri::resume(&self.plan().source, self.plan().format, supplied, format)
    }

    /// Performs the import when polled. Checkpoints cover consecutive completed chunks per part.
    pub fn execute(mut self, source: Source, sink: impl Sink, opts: ExecuteOpts) -> ImportStream {
        let progress = Rc::new(Cell::new(WriteProgress::default()));
        let status = Rc::clone(&progress);
        let events = Box::pin(async_stream::try_stream! {
            let consumed = self.resumed_after().unwrap_or(0);
            if self.remove_if_done()? {
                yield Event::Completed { outcome: Outcome::default().resumed_after(consumed), elapsed: Duration::ZERO, bytes: 0, rejected_rows: 0 };
                return;
            }

            let plan = Arc::clone(&self.state.plan);
            sink.validate(&plan, consumed)?;
            if source.locator() != plan.source || plan.format.is_some_and(|format| source.format() != Some(format)) {
                Err(invalid!("source does not match the saved run"))?;
            }

            let reader = source
                .scan(
                    &plan.scan,
                    plan.projection(),
                    self.state.resumed(),
                    opts.readers,
                )
                .await?;
            drop(source);
            // Save before `Started`: the resume command it prints needs this file.
            self.state.progress = reader.start.map(Progress::After);
            self.save()?;
            let mut rejected = Rejected::open(self.path.with_extension("rejected.jsonl"))?;
            let resumed_after = self.resumed_after();
            yield Event::Started { run: self.id, rejected_path: rejected.path.clone(), resumed_after };

            let started = Instant::now();
            let options = self.options();
            let concurrency = options.max_concurrency();
            let consumed = resumed_after.unwrap_or(0);
            let mut positions = Positions::after(self.state.resumed());
            info!(run = %self.id, to = %self.state.to, consumed, ?options, concurrency, mappers = opts.readers.count, "import started");
            sink.prepare(&plan).await?;
            let mut input = Input::new(reader.events, Arc::clone(&plan), options.batch_bytes, concurrency, opts.readers.count, options.continue_on_error);
            let mut writes = Writes::new(
                Window::new(opts.window, concurrency),
                options.continue_on_error,
                opts.retry,
                status,
            );
            let mut outcome = Outcome::default().resumed_after(consumed);

            while !input.is_done() || !writes.is_empty() {
                let next = tokio::select! {
                    // Completions first: they free window slots and advance the checkpoint.
                    biased;
                    batch = writes.wait_for_completion(&sink), if !writes.is_empty() => Either::Left(batch),
                    next = input.next(&mut positions), if !input.is_done() && writes.can_accept() => Either::Right(next),
                };
                match next {
                    Either::Left(batch) => {
                        let progress = writes.progress();
                        outcome.failed += batch.skipped.len();
                        for error in batch.skipped {
                            rejected.record(None, None, &error)?;
                            yield Event::Skipped { row: None, part: None, error };
                        }
                        yield Event::Progress { written: progress.written, bytes: progress.bytes };
                        for (id, count) in batch.completed? { positions.complete(&id, count)?; }
                    }
                    Either::Right(next) => {
                        match next? {
                            Some(Item::Batch { partition, batch }) => writes.push(partition, batch),
                            Some(Item::Skipped { chunk, row, part, error }) => {
                                rejected.record(part.as_deref(), Some(row), &error)?;
                                positions.complete(&chunk, 1)?;
                                outcome.failed += 1;
                                yield Event::Skipped { row: Some(row), part, error };
                            }
                            Some(Item::Checkpoint(resume)) => self.mark(Progress::After(resume))?,
                            None => {},
                        }
                    }
                }
                if let Some(resume) = positions.ready() {
                    self.mark(Progress::After(resume))?;
                }
            }

            self.mark(Progress::Done)?;
            let elapsed = started.elapsed();
            if let Err(error) = self.remove() { warn!(%error, "cannot remove run state"); }
            let progress = writes.progress();
            yield Event::Completed { outcome: outcome.success(progress.written), elapsed, bytes: progress.bytes, rejected_rows: rejected.rows() };
        });
        ImportStream { events, progress }
    }

    fn save(&self) -> Result<(), Error> {
        storage::write_toml(&self.path, &self.state)?;
        Ok(())
    }

    fn mark(&mut self, mark: Progress) -> Result<(), Error> {
        if self.state.progress.as_ref() == Some(&mark) {
            return Ok(());
        }
        self.state.progress = Some(mark);
        self.save()
    }

    fn remove(&self) -> Result<(), Error> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Run {
    /// A lock is kept only next to a state file, for the resume that will take it.
    fn drop(&mut self) {
        if self.path.exists() {
            return;
        }
        match std::fs::remove_file(self.path.with_extension("lock")) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                warn!(%error, "cannot remove run lock")
            }
            _ => {}
        }
    }
}

/// Run settings saved for the next resume.
#[serde_as]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunOptions {
    /// Most upserts in flight; see [`RunOptions::max_concurrency`] when unset.
    #[serde_as(deserialize_as = "Option<FromInto<NonZeroUsize>>")]
    pub concurrency: Option<usize>,
    #[serde_as(deserialize_as = "FromInto<NonZeroU64>")]
    pub batch_bytes: u64,
    pub continue_on_error: bool,
}

impl RunOptions {
    /// Most batches queued or in flight: as many as [`WRITE_BUFFER`] holds, at least one, and
    /// at most `concurrency` or [`DEFAULT_CONCURRENCY`].
    pub fn max_concurrency(&self) -> usize {
        let budget = (WRITE_BUFFER / self.batch_bytes).max(1);
        budget.min(self.concurrency.unwrap_or(DEFAULT_CONCURRENCY) as u64) as usize
    }
}

#[derive(Clone, Copy)]
pub struct ExecuteOpts {
    pub retry: RetryConfig,
    pub window: Aimd,
    pub readers: Readers,
}

/// The events of an import. Polling it performs the import.
pub struct ImportStream {
    events: LocalBoxStream<'static, Result<Event, Error>>,
    progress: Rc<Cell<WriteProgress>>,
}

impl ImportStream {
    /// Includes retries while the next batch is still pending.
    pub fn write_progress(&self) -> WriteProgress {
        self.progress.get()
    }

    /// Runs the import to its end and returns its outcome.
    pub async fn drain(mut self) -> Result<Outcome, Error> {
        while let Some(event) = self.try_next().await? {
            if let Event::Completed { outcome, .. } = event {
                return Ok(outcome);
            }
        }
        Err(invalid!("import ended without completing"))
    }
}

impl Stream for ImportStream {
    type Item = Result<Event, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.events.poll_next_unpin(cx)
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Outcome {
    /// Rows written; rows sharing an id collapse into one document (upsert).
    pub rows: usize,
    /// Rows skipped by --continue-on-error.
    pub failed: usize,
    /// Source rows consumed before this invocation, by the run it resumed.
    pub resumed_after: u64,
}

impl Outcome {
    pub fn success(self, rows: usize) -> Self {
        Self { rows, ..self }
    }

    pub fn failed(self, failed: usize) -> Self {
        Self { failed, ..self }
    }

    pub fn resumed_after(self, rows: u64) -> Self {
        Self {
            resumed_after: rows,
            ..self
        }
    }
}

pub enum Event {
    /// The run is saved under `run` from here on.
    Started {
        run: RunId,
        rejected_path: PathBuf,
        resumed_after: Option<u64>,
    },
    Progress {
        written: usize,
        bytes: u64,
    },
    /// `row` counts from 1 in the file `part` when the source is several files, and in source
    /// order otherwise; a destination rejection has none.
    Skipped {
        row: Option<u64>,
        part: Option<String>,
        error: Error,
    },
    /// `elapsed` starts at `Started` and includes collection creation.
    Completed {
        outcome: Outcome,
        elapsed: Duration,
        bytes: u64,
        rejected_rows: usize,
    },
}

/// Written before execution and at every checkpoint, then removed on success.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    to: To,
    plan: Arc<Plan>,
    options: RunOptions,
    progress: Option<Progress>,
}

impl State {
    /// The checkpoint a stopped run continues after.
    fn resumed(&self) -> Option<&Resume> {
        match &self.progress {
            Some(Progress::After(resume)) => Some(resume),
            _ => None,
        }
    }
}

/// Where the import stands.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Progress {
    Done,
    After(Resume),
}

/// The rows a run skipped, one JSON line each. A resumed run appends and lists a row once:
/// a source row by its number, a destination rejection by its id.
struct Rejected {
    path: PathBuf,
    listed: HashSet<(Option<String>, Option<u64>, Option<String>, Option<String>)>,
    file: Option<LineWriter<File>>,
}

impl Rejected {
    fn open(path: PathBuf) -> Result<Self, Error> {
        let mut listed = HashSet::new();
        match std::fs::read_to_string(&path) {
            Ok(lines) => {
                for line in lines.lines() {
                    let line: serde_json::Value = serde_json::from_str(line)?;
                    let row = line["row"].as_u64();
                    listed.insert((
                        line["file"].as_str().map(str::to_string),
                        row,
                        line["id"]
                            .as_str()
                            .filter(|_| row.is_none())
                            .map(str::to_string),
                        line["field"].as_str().map(str::to_string),
                    ));
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(Self {
            path,
            listed,
            file: None,
        })
    }

    /// Lists a skipped row unless it is listed already. The first row creates the file.
    fn record(&mut self, part: Option<&str>, row: Option<u64>, error: &Error) -> Result<(), Error> {
        let (id, field) = error.identity()?;
        if !self.listed.insert((
            part.map(str::to_string),
            row,
            id.clone().filter(|_| row.is_none()),
            field.clone(),
        )) {
            return Ok(());
        }
        let file = match &mut self.file {
            Some(file) => file,
            file => file.insert(LineWriter::new(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?,
            )),
        };
        let mut line = serde_json::to_vec(
            &serde_json::json!({"file": part, "row": row, "id": id, "field": field, "error": error.to_string()}),
        )?;
        line.push(b'\n');
        file.write_all(&line)?;
        Ok(())
    }

    /// Rows listed, by this run and the runs it resumes.
    fn rows(&self) -> usize {
        self.listed.len()
    }
}
