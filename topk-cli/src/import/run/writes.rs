use std::cell::Cell;
use std::ops::ControlFlow::{self, Break, Continue};
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use futures::{FutureExt, StreamExt};
use prost::Message;
use rand::Rng;
use tokio::time::{sleep_until, timeout_at, Instant as Deadline};
use topk_rs::proto::v1::data::Document;
use tracing::{debug, info};

use crate::client::RetryConfig;
use crate::import::error::Error;
use crate::import::sink::Sink;

use super::input::Batch;
use super::positions::ChunkId;
use super::window::Window;

#[derive(Clone, Copy, Default)]
pub struct WriteProgress {
    pub written: usize,
    pub bytes: u64,
    pub pending: bool,
    pub last_write: Option<Instant>,
    pub retries: usize,
}

impl WriteProgress {
    fn acknowledge(&mut self, rows: usize, bytes: u64) -> Instant {
        let now = Instant::now();
        self.written += rows;
        self.bytes += bytes;
        self.last_write = Some(now);
        now
    }
}

pub struct Writes<'a> {
    retry: RetryConfig,
    continue_on_error: bool,
    window: Window,
    progress: Rc<Cell<WriteProgress>>,
    inflight: FuturesUnordered<BoxFuture<'a, Attempt>>,
    waiting: Vec<Request>,
}

impl<'a> Writes<'a> {
    pub fn new(
        window: Window,
        continue_on_error: bool,
        retry: RetryConfig,
        progress: Rc<Cell<WriteProgress>>,
    ) -> Self {
        Self {
            retry,
            continue_on_error,
            window,
            progress,
            inflight: FuturesUnordered::new(),
            waiting: Vec::new(),
        }
    }

    pub fn can_accept(&self) -> bool {
        self.window
            .can_buffer(self.inflight.len() + self.waiting.len())
    }

    pub fn is_empty(&self) -> bool {
        self.inflight.is_empty() && self.waiting.is_empty()
    }

    pub fn progress(&self) -> WriteProgress {
        self.progress.get()
    }

    pub fn push(&mut self, partition: Option<String>, batch: Batch) {
        self.waiting
            .push(Request::Fresh(Write::new(partition, batch)));
        self.update_progress(|status| status.pending = true);
    }

    /// Waits for one batch to resolve. Cancelling this wait retains requests and retries.
    pub async fn wait_for_completion(&mut self, sink: &'a impl Sink) -> BatchOutcome {
        let batch = loop {
            let next = match self.wait_for_attempt(sink).await {
                Attempt::Written { write, generation } => match write.written() {
                    Written::Batch {
                        rows,
                        bytes,
                        outcome,
                    } => {
                        let now = self.update_progress(|status| status.acknowledge(rows, bytes));
                        self.window.success(generation, bytes, now);
                        Break(outcome)
                    }
                    Written::Row { bytes, next } => {
                        self.update_progress(|status| status.acknowledge(1, bytes));
                        next
                    }
                },
                Attempt::Retry { retry, generation } => {
                    self.window.throttled(generation);
                    let retries = self.update_progress(|status| {
                        status.retries += 1;
                        status.retries
                    });
                    info!(
                        error = %retry.error,
                        delay = ?retry.delay,
                        retries,
                        "retrying write"
                    );
                    self.waiting.push(Request::Retry(retry));
                    continue;
                }
                Attempt::Failed(write, error) => write.reject(error, self.continue_on_error),
            };

            match next {
                Continue(write) => self.waiting.push(Request::Fresh(write)),
                Break(batch) => break batch,
            }
        };

        self.update_progress(|status| status.pending = !self.is_empty());
        batch
    }

    async fn wait_for_attempt(&mut self, sink: &'a impl Sink) -> Attempt {
        loop {
            let now = Deadline::now();

            // Expired retries resolve even when all slots are occupied.
            if let Some(index) = self.waiting.iter().position(
                |request| matches!(request, Request::Retry(retry) if retry.deadline <= now),
            ) {
                if let Request::Retry(retry) = self.waiting.swap_remove(index) {
                    return retry.expire(self.retry.timeout);
                }
            }

            let mut ready = None;
            let mut expires = None;
            let generation = self.window.generation();

            for request in self.waiting.extract_if(.., |request| {
                let eligible = match request {
                    Request::Fresh(_) => true,
                    Request::Retry(retry) => retry.ready <= now,
                };
                if eligible && self.window.try_admit(self.inflight.len()) {
                    return true;
                }
                if let Request::Retry(retry) = request {
                    expires = Some(retry.deadline.min(expires.unwrap_or(retry.deadline)));
                    ready = Some(retry.ready.min(ready.unwrap_or(retry.ready)));
                }
                false
            }) {
                self.inflight
                    .push(request.attempt(sink, generation, self.retry).boxed());
            }

            let wake = expires
                .into_iter()
                .chain(ready.filter(|_| self.window.has_capacity(self.inflight.len())))
                .min();

            tokio::select! {
                biased;
                Some(completed) = self.inflight.next(), if !self.inflight.is_empty() => return completed,
                _ = sleep_until(wake.unwrap_or(now)), if wake.is_some() => continue,
            }
        }
    }

    fn update_progress<R>(&self, f: impl FnOnce(&mut WriteProgress) -> R) -> R {
        let mut status = self.progress.get();
        let result = f(&mut status);
        self.progress.set(status);
        result
    }
}

pub struct BatchOutcome {
    pub skipped: Vec<Error>,
    pub completed: Result<Vec<(ChunkId, usize)>, Error>,
}

enum Attempt {
    Written { write: Write, generation: u64 },
    Retry { retry: Retry, generation: u64 },
    Failed(Write, Error),
}

enum Request {
    Fresh(Write),
    Retry(Retry),
}

impl Request {
    async fn attempt(self, sink: &impl Sink, generation: u64, config: RetryConfig) -> Attempt {
        let now = Deadline::now();
        let base = config.initial_backoff;
        let (write, deadline, mut attempts, previous, last) = match self {
            Self::Fresh(write) => (write, now + config.timeout, 0, base, None),
            Self::Retry(retry) => (
                retry.write,
                retry.deadline,
                retry.attempts,
                retry.delay,
                Some(retry.error),
            ),
        };

        let docs = (now < deadline).then(|| write.docs().to_vec());
        // Cloning can exhaust the deadline. timeout_at polls the request first.
        let result = match docs {
            Some(docs) if Deadline::now() < deadline => {
                attempts += 1;
                let send = sink.write(write.partition.as_deref(), docs);
                timeout_at(deadline, send).await.ok()
            }
            _ => None,
        };

        match result {
            Some(Ok(())) => Attempt::Written { write, generation },
            Some(Err(Error::Topk(error))) if error.is_retryable() && Deadline::now() < deadline => {
                let delay = rand::thread_rng()
                    .gen_range(base..=3 * previous.max(base))
                    .min(config.max_backoff);
                Attempt::Retry {
                    retry: Retry {
                        write,
                        attempts,
                        deadline,
                        ready: Deadline::now() + delay,
                        delay,
                        error,
                    },
                    generation,
                }
            }
            None | Some(Err(Error::Topk(topk_rs::Error::RetryTimeout))) => Attempt::Failed(
                write,
                Error::WriteTimeout {
                    timeout: config.timeout,
                    attempts,
                    last,
                },
            ),
            Some(Err(error)) => Attempt::Failed(write, error),
        }
    }
}

struct Retry {
    write: Write,
    deadline: Deadline,
    ready: Deadline,
    delay: Duration,
    attempts: usize,
    error: topk_rs::Error,
}

impl Retry {
    fn expire(self, timeout: Duration) -> Attempt {
        Attempt::Failed(
            self.write,
            Error::WriteTimeout {
                timeout,
                attempts: self.attempts,
                last: Some(self.error),
            },
        )
    }
}

enum Written {
    Batch {
        rows: usize,
        bytes: u64,
        outcome: BatchOutcome,
    },
    Row {
        bytes: u64,
        next: ControlFlow<BatchOutcome, Write>,
    },
}

struct Write {
    partition: Option<String>,
    docs: Documents,
    chunks: Vec<(ChunkId, usize)>,
    skipped: Vec<Error>,
}

impl Write {
    fn new(partition: Option<String>, batch: Batch) -> Self {
        Self {
            partition,
            docs: Documents::Batch {
                docs: batch.docs,
                bytes: batch.bytes,
            },
            chunks: batch.chunks,
            skipped: Vec::new(),
        }
    }

    fn docs(&self) -> &[Document] {
        match &self.docs {
            Documents::Batch { docs, .. } => docs,
            Documents::Rows(rows) => &rows.as_slice()[..rows.len().min(1)],
        }
    }

    fn written(mut self) -> Written {
        match &mut self.docs {
            Documents::Batch { docs, bytes } => {
                let (rows, bytes) = (docs.len(), *bytes);
                Written::Batch {
                    rows,
                    bytes,
                    outcome: self.finish(Ok(())),
                }
            }
            Documents::Rows(rows) => Written::Row {
                bytes: rows.next().map_or(0, |doc| doc.encoded_len() as u64),
                next: self.remaining(),
            },
        }
    }

    fn reject(mut self, error: Error, continue_on_error: bool) -> ControlFlow<BatchOutcome, Self> {
        if !continue_on_error
            || !matches!(
                error,
                Error::Topk(topk_rs::Error::DocumentValidationError(_))
            )
        {
            return Break(self.finish(Err(error)));
        }

        match &mut self.docs {
            Documents::Batch { docs, .. } if docs.len() > 1 => {
                debug!(count = docs.len(), "retrying rejected batch individually");
                self.docs = Documents::Rows(std::mem::take(docs).into_iter());
                Continue(self)
            }
            docs => {
                self.skipped.push(error);
                if let Documents::Rows(rows) = docs {
                    rows.next();
                }
                self.remaining()
            }
        }
    }

    fn remaining(self) -> ControlFlow<BatchOutcome, Self> {
        match &self.docs {
            Documents::Rows(rows) if !rows.as_slice().is_empty() => Continue(self),
            _ => Break(self.finish(Ok(()))),
        }
    }

    fn finish(self, result: Result<(), Error>) -> BatchOutcome {
        BatchOutcome {
            skipped: self.skipped,
            completed: result.map(|()| self.chunks),
        }
    }
}

enum Documents {
    Batch { docs: Vec<Document>, bytes: u64 },
    Rows(std::vec::IntoIter<Document>),
}
