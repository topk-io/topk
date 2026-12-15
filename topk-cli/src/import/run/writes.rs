use std::cell::Cell;
use std::ops::ControlFlow::{self, Break, Continue};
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
    inflight: FuturesUnordered<BoxFuture<'a, (u64, Attempt)>>,
    waiting: Vec<Request>,
}

impl<'a> Writes<'a> {
    pub fn new(window: Window, continue_on_error: bool, retry: RetryConfig) -> Self {
        Self {
            retry,
            continue_on_error,
            window,
            inflight: FuturesUnordered::new(),
            waiting: Vec::new(),
        }
    }

    pub fn can_accept(&self) -> bool {
        self.inflight.len() + self.waiting.len() < self.window.max
    }

    pub fn is_empty(&self) -> bool {
        self.inflight.is_empty() && self.waiting.is_empty()
    }

    pub fn push(&mut self, partition: Option<String>, batch: Batch) {
        self.waiting
            .push(Request::Fresh(Write::new(partition, batch)));
    }

    /// Waits for one batch to resolve. Cancelling this wait retains requests and retries.
    pub async fn wait_for_completion(
        &mut self,
        sink: &'a impl Sink,
        progress: &Cell<WriteProgress>,
    ) -> BatchOutcome {
        let mut status = progress.get();
        status.pending = true;

        let batch = loop {
            progress.set(status);
            let (generation, attempt) = self.wait_for_attempt(sink).await;
            let next = match attempt {
                Attempt::BatchWritten {
                    rows,
                    bytes,
                    outcome,
                } => {
                    let now = status.acknowledge(rows, bytes);
                    self.window.success(generation, bytes, now);
                    break outcome;
                }
                Attempt::IsolatedRowWritten { bytes, next } => {
                    status.acknowledge(1, bytes);
                    next
                }
                Attempt::Retry(retry) => {
                    self.window.throttled(generation);
                    status.retries += 1;
                    info!(
                        error = %retry.error,
                        delay = ?retry.delay,
                        retries = status.retries,
                        "retrying write"
                    );
                    self.waiting.push(Request::Retry(retry));
                    continue;
                }
                Attempt::Rejected(next) => next,
            };

            match next {
                Continue(write) => self.waiting.push(Request::Fresh(write)),
                Break(batch) => break batch,
            }
        };

        status.pending = !self.is_empty();
        progress.set(status);
        batch
    }

    async fn wait_for_attempt(&mut self, sink: &'a impl Sink) -> (u64, Attempt) {
        loop {
            let now = Deadline::now();
            let mut ready = None;
            let mut expires = None;
            let generation = self.window.generation;

            // Expired retries resolve even when all slots are occupied.
            for request in self.waiting.extract_if(.., |request| {
                let inflight = self.inflight.len();
                if let Request::Retry(retry) = request {
                    if retry.deadline <= now
                        || (retry.ready <= now && self.window.try_admit(inflight))
                    {
                        return true;
                    }
                    expires = Some(retry.deadline.min(expires.unwrap_or(retry.deadline)));
                    ready = Some(retry.ready.min(ready.unwrap_or(retry.ready)));
                    return false;
                }
                self.window.try_admit(inflight)
            }) {
                let attempt = request.attempt(sink, self.retry, self.continue_on_error);
                self.inflight
                    .push(attempt.map(move |a| (generation, a)).boxed());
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
}

pub struct BatchOutcome {
    pub skipped: Vec<Error>,
    pub completed: Result<Vec<(ChunkId, usize)>, Error>,
}

type Next = ControlFlow<BatchOutcome, Write>;

enum Attempt {
    BatchWritten {
        rows: usize,
        bytes: u64,
        outcome: BatchOutcome,
    },
    IsolatedRowWritten {
        bytes: u64,
        next: Next,
    },
    Retry(Retry),
    Rejected(Next),
}

enum Request {
    Fresh(Write),
    Retry(Retry),
}

impl Request {
    async fn attempt(
        self,
        sink: &impl Sink,
        config: RetryConfig,
        continue_on_error: bool,
    ) -> Attempt {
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

        let docs = (now < deadline).then(|| write.docs.as_slice().to_vec());
        // Cloning can exhaust the deadline. timeout_at polls the request first.
        let result = match docs {
            Some(docs) if Deadline::now() < deadline => {
                attempts += 1;
                let send = sink.write(write.partition.as_deref(), docs);
                timeout_at(deadline, send).await.ok()
            }
            _ => None,
        };

        let error = match result {
            Some(Ok(())) => return write.accept(),
            Some(Err(Error::Topk(error))) if error.is_retryable() && Deadline::now() < deadline => {
                let delay = rand::thread_rng()
                    .gen_range(base..=3 * previous.max(base))
                    .min(config.max_backoff);
                return Attempt::Retry(Retry {
                    write,
                    attempts,
                    deadline,
                    ready: Deadline::now() + delay,
                    delay,
                    error,
                });
            }
            None | Some(Err(Error::Topk(topk_rs::Error::RetryTimeout))) => Error::WriteTimeout {
                timeout: config.timeout,
                attempts,
                last,
            },
            Some(Err(error)) => error,
        };
        Attempt::Rejected(write.reject(error, continue_on_error))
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

struct Write {
    partition: Option<String>,
    docs: Documents,
    bytes: u64,
    chunks: Vec<(ChunkId, usize)>,
    skipped: Vec<Error>,
}

impl Write {
    fn new(partition: Option<String>, batch: Batch) -> Self {
        Self {
            partition,
            docs: Documents::Batch(batch.docs),
            bytes: batch.bytes,
            chunks: batch.chunks,
            skipped: Vec::new(),
        }
    }

    fn accept(self) -> Attempt {
        match &self.docs {
            Documents::Batch(docs) => Attempt::BatchWritten {
                rows: docs.len(),
                bytes: self.bytes,
                outcome: self.finish(),
            },
            Documents::Rows(_) => Attempt::IsolatedRowWritten {
                bytes: self.bytes,
                next: self.advance(),
            },
        }
    }

    fn finish(self) -> BatchOutcome {
        BatchOutcome {
            skipped: self.skipped,
            completed: Ok(self.chunks),
        }
    }

    fn advance(mut self) -> Next {
        if let Documents::Rows(rows) = &mut self.docs {
            rows.next();
            if let Some(row) = rows.as_slice().first() {
                self.bytes = row.encoded_len() as u64;
                return Continue(self);
            }
        }
        Break(self.finish())
    }

    fn reject(mut self, error: Error, continue_on_error: bool) -> Next {
        if !continue_on_error
            || !matches!(
                error,
                Error::Topk(topk_rs::Error::DocumentValidationError(_))
            )
        {
            return Break(BatchOutcome {
                skipped: self.skipped,
                completed: Err(error),
            });
        }

        match self.docs {
            Documents::Batch(docs) if docs.len() > 1 => {
                debug!(count = docs.len(), "retrying rejected batch individually");
                self.bytes = docs[0].encoded_len() as u64;
                self.docs = Documents::Rows(docs.into_iter());
                Continue(self)
            }
            _ => {
                self.skipped.push(error);
                self.advance()
            }
        }
    }
}

enum Documents {
    Batch(Vec<Document>),
    Rows(std::vec::IntoIter<Document>),
}

impl Documents {
    fn as_slice(&self) -> &[Document] {
        match self {
            Self::Batch(docs) => docs,
            Self::Rows(rows) => &rows.as_slice()[..rows.len().min(1)],
        }
    }
}

#[cfg(test)]
mod tests {
    use topk_rs::error::{DocumentValidationError, ValidationErrorBag};

    use super::*;

    #[test]
    fn only_individual_rejections_count_as_skips() {
        let mut batch = Batch::default();
        batch.docs.resize(2, Document::default());
        let mut write = Write::new(None, batch);
        // Reject the batch, then reject its first row.
        for _ in 0..2 {
            let missing = DocumentValidationError::MissingId { doc_offset: 0 };
            let error =
                topk_rs::Error::DocumentValidationError(ValidationErrorBag::from([missing]));
            write = write.reject(error.into(), true).continue_value().unwrap();
        }

        let Attempt::IsolatedRowWritten {
            next: Break(outcome),
            ..
        } = write.accept()
        else {
            panic!("the last row must finish the batch");
        };
        assert_eq!(outcome.skipped.len(), 1);
        assert!(outcome.completed.is_ok());
    }
}
