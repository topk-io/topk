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

pub struct Writes<'a> {
    retry: RetryConfig,
    continue_on_error: bool,
    window: Window,
    inflight: FuturesUnordered<BoxFuture<'a, (Write, u64, Attempt)>>,
    waiting: Vec<Write>,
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
        self.waiting.push(Write {
            partition,
            docs: Documents::Batch(batch.docs),
            bytes: batch.bytes,
            outcome: BatchOutcome {
                chunks: batch.chunks,
                ..Default::default()
            },
            attempts: 0,
            retry: None,
        });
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
            let (mut write, generation, attempt) = self.wait_for_attempt(sink).await;
            let next = match attempt {
                Attempt::Written => {
                    let now = Instant::now();
                    status.written += write.docs.as_slice().len();
                    status.bytes += write.bytes;
                    status.last_write = Some(now);

                    if matches!(write.docs, Documents::Batch(_)) {
                        self.window.success(generation, write.bytes, now);
                    }
                    write.advance()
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
                    write.retry = Some(retry);
                    Continue(write)
                }
                Attempt::Failed(error) => write.reject(error, self.continue_on_error),
            };

            match next {
                Continue(write) => self.waiting.push(write),
                Break(batch) => break batch,
            }
        };

        status.pending = !self.is_empty();
        progress.set(status);
        batch
    }

    async fn wait_for_attempt(&mut self, sink: &'a impl Sink) -> (Write, u64, Attempt) {
        loop {
            let now = Deadline::now();
            let mut ready = None;
            let mut expires = None;
            let generation = self.window.generation;

            // Expired retries resolve even when all slots are occupied.
            for write in self.waiting.extract_if(.., |write| {
                let available = self.window.admits(self.inflight.len());
                if let Some(retry) = &write.retry {
                    if retry.deadline <= now || (available && retry.ready <= now) {
                        return true;
                    }
                    expires = Some(retry.deadline.min(expires.unwrap_or(retry.deadline)));
                    ready = Some(retry.ready.min(ready.unwrap_or(retry.ready)));
                    self.window.waiting |= retry.ready <= now;
                    return false;
                }
                self.window.waiting |= !available;
                available
            }) {
                let attempt = write.attempt(sink, generation, self.retry);
                self.inflight.push(attempt.boxed());
            }

            let wake = expires
                .into_iter()
                .chain(ready.filter(|_| self.window.admits(self.inflight.len())))
                .min();

            tokio::select! {
                biased;
                Some(completed) = self.inflight.next(), if !self.inflight.is_empty() => return completed,
                _ = sleep_until(wake.unwrap_or(now)), if wake.is_some() => continue,
            }
        }
    }
}

#[derive(Default)]
pub struct BatchOutcome {
    pub chunks: Vec<(ChunkId, usize)>,
    pub skipped: Vec<Error>,
    pub error: Option<Error>,
}

enum Attempt {
    Written,
    Retry(Retry),
    Failed(Error),
}

struct Write {
    partition: Option<String>,
    docs: Documents,
    bytes: u64,
    outcome: BatchOutcome,
    attempts: usize,
    retry: Option<Retry>,
}

impl Write {
    async fn attempt(
        mut self,
        sink: &impl Sink,
        generation: u64,
        config: RetryConfig,
    ) -> (Self, u64, Attempt) {
        let now = Deadline::now();
        let retry = self.retry.as_ref();
        let deadline = retry.map_or_else(|| now + config.timeout, |r| r.deadline);

        // timeout_at polls the request even if its deadline already passed.
        let result = if now < deadline {
            self.attempts += 1;
            let docs = self.docs.as_slice().to_vec();
            let send = sink.write(self.partition.as_deref(), docs);
            timeout_at(deadline, send).await.ok()
        } else {
            None
        };

        let attempt = match result {
            Some(Ok(())) => Attempt::Written,
            Some(Err(Error::Topk(error))) if error.is_retryable() && Deadline::now() < deadline => {
                let base = config.initial_backoff;
                let previous = retry.map_or(base, |r| r.delay);
                let delay = rand::thread_rng()
                    .gen_range(base..=3 * previous.max(base))
                    .min(config.max_backoff);
                Attempt::Retry(Retry {
                    deadline,
                    ready: Deadline::now() + delay,
                    delay,
                    error,
                })
            }
            None | Some(Err(Error::Topk(topk_rs::Error::RetryTimeout))) => {
                Attempt::Failed(Error::WriteTimeout {
                    timeout: config.timeout,
                    attempts: self.attempts,
                    last: self.retry.take().map(|r| r.error),
                })
            }
            Some(Err(error)) => Attempt::Failed(error),
        };
        (self, generation, attempt)
    }

    fn advance(mut self) -> ControlFlow<BatchOutcome, Self> {
        if let Documents::Rows(rows) = &mut self.docs {
            rows.next();
            if !rows.as_slice().is_empty() {
                self.restart();
                return Continue(self);
            }
        }
        Break(self.outcome)
    }

    fn reject(mut self, error: Error, continue_on_error: bool) -> ControlFlow<BatchOutcome, Self> {
        if !continue_on_error
            || !matches!(
                error,
                Error::Topk(topk_rs::Error::DocumentValidationError(_))
            )
        {
            self.outcome.error = Some(error);
            return Break(self.outcome);
        }

        match self.docs {
            Documents::Batch(docs) if docs.len() > 1 => {
                debug!(count = docs.len(), "retrying rejected batch individually");
                self.docs = Documents::Rows(docs.into_iter());
                self.restart();
                Continue(self)
            }
            _ => {
                self.outcome.skipped.push(error);
                self.advance()
            }
        }
    }

    fn restart(&mut self) {
        self.bytes = self
            .docs
            .as_slice()
            .iter()
            .map(|doc| doc.encoded_len() as u64)
            .sum();
        self.attempts = 0;
        self.retry = None;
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

struct Retry {
    deadline: Deadline,
    ready: Deadline,
    delay: Duration,
    error: topk_rs::Error,
}
