use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use futures::{FutureExt, StreamExt};
use prost::Message;
use rand::Rng;
use tokio::time::{sleep_until, timeout_at, Instant as Deadline};
use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::data::Document;
use tracing::debug;

use crate::import::error::Error;
use crate::import::sink::Sink;

use super::input::Batch;
use super::positions::ChunkId;
use super::window::Window;

pub struct Writes<S> {
    sink: Arc<S>,
    retry: RetryConfig,
    continue_on_error: bool,
    window: Window,
    inflight: FuturesUnordered<BoxFuture<'static, (Write, u64, Result<(), Error>)>>,
    waiting: VecDeque<Write>,
}

impl<S: Sink> Writes<S> {
    pub fn new(sink: S, retry: RetryConfig, window: Window, continue_on_error: bool) -> Self {
        Self {
            sink: Arc::new(sink),
            retry,
            continue_on_error,
            window,
            inflight: FuturesUnordered::new(),
            waiting: VecDeque::new(),
        }
    }

    pub fn can_accept(&self) -> bool {
        self.inflight.len() + self.waiting.len() < self.window.max
    }

    pub fn is_empty(&self) -> bool {
        self.inflight.is_empty() && self.waiting.is_empty()
    }

    pub fn push(&mut self, partition: Option<String>, batch: Batch) {
        self.waiting.push_back(Write {
            partition,
            docs: Documents::Batch(batch.docs),
            bytes: batch.bytes,
            outcome: BatchOutcome {
                chunks: batch.chunks,
                ..Default::default()
            },
            deadline: None,
            ready: Deadline::now(),
            delay: Duration::ZERO,
            last_error: None,
        });
    }

    /// Waits for one batch to resolve. Cancelling this wait retains requests and retries.
    pub async fn wait_for_completion(&mut self) -> BatchOutcome {
        loop {
            let now = Deadline::now();
            // Send ready writes the window admits. An expired write goes regardless and fails
            // with its last error.
            while let Some(index) = self.waiting.iter().position(|write| {
                write.deadline.is_some_and(|deadline| deadline <= now)
                    || self.window.admits(self.inflight.len()) && write.ready <= now
            }) {
                if let Some(mut write) = self.waiting.remove(index) {
                    let sink = Arc::clone(&self.sink);
                    let generation = self.window.generation;
                    let timeout = self.retry.timeout;
                    let attempt = async move {
                        let deadline = *write
                            .deadline
                            .get_or_insert_with(|| Deadline::now() + timeout);
                        let result = if Deadline::now() < deadline {
                            timeout_at(
                                deadline,
                                sink.write(
                                    write.partition.as_deref(),
                                    write.docs.as_slice().to_vec(),
                                ),
                            )
                            .await
                            .ok()
                        } else {
                            None
                        };
                        let result = result.unwrap_or_else(|| {
                            Err(write
                                .last_error
                                .take()
                                .unwrap_or(topk_rs::Error::RetryTimeout)
                                .into())
                        });
                        (write, generation, result)
                    };
                    self.inflight.push(attempt.boxed());
                }
            }

            // Only a window that held back ready work may grow at its next judgement.
            if self.waiting.iter().any(|write| write.ready <= now)
                && !self.window.admits(self.inflight.len())
            {
                self.window.waiting = true;
            }

            let wake = self
                .waiting
                .iter()
                .filter_map(|write| {
                    match (self.window.admits(self.inflight.len()), write.deadline) {
                        (true, Some(deadline)) => Some(write.ready.min(deadline)),
                        (true, None) => Some(write.ready),
                        (false, deadline) => deadline,
                    }
                })
                .min();

            let (mut write, generation, result) = tokio::select! {
                biased;
                Some(completed) = self.inflight.next(), if !self.inflight.is_empty() => completed,
                _ = sleep_until(wake.unwrap_or(now)), if wake.is_some() => continue,
            };

            match result {
                Ok(()) => {
                    write.outcome.written += write.docs.as_slice().len();
                    write.outcome.bytes += write.bytes;
                    if matches!(write.docs, Documents::Batch(_)) {
                        self.window.success(generation, write.bytes, Instant::now());
                    }
                }
                Err(Error::Topk(topk_rs::Error::DocumentValidationError(_)))
                    if self.continue_on_error
                        && matches!(&write.docs, Documents::Batch(docs) if docs.len() > 1) =>
                {
                    if let Documents::Batch(docs) = write.docs {
                        debug!(count = docs.len(), "retrying rejected batch individually");
                        write.docs = Documents::Rows(docs.into_iter());
                    }
                    write.restart();
                    self.waiting.push_back(write);
                    continue;
                }
                Err(error @ Error::Topk(topk_rs::Error::DocumentValidationError(_)))
                    if self.continue_on_error =>
                {
                    write.outcome.skipped.push(error);
                }
                Err(Error::Topk(error))
                    if error.is_retryable()
                        && write
                            .deadline
                            .is_some_and(|deadline| Deadline::now() < deadline) =>
                {
                    if matches!(error, topk_rs::Error::SlowDown(_)) {
                        self.window.throttled(generation);
                    }
                    let base = self.retry.backoff.init_backoff;
                    write.delay = rand::thread_rng()
                        .gen_range(base..=3 * write.delay.max(base))
                        .min(self.retry.backoff.max_backoff);
                    debug!(%error, delay = ?write.delay, "retrying write");
                    write.ready = Deadline::now() + write.delay;
                    write.last_error = Some(error);
                    self.waiting.push_back(write);
                    continue;
                }
                Err(error) => write.outcome.error = Some(error),
            }

            if write.outcome.error.is_none() {
                if let Documents::Rows(rows) = &mut write.docs {
                    rows.next();
                    if !rows.as_slice().is_empty() {
                        write.restart();
                        self.waiting.push_back(write);
                        continue;
                    }
                }
            }
            return write.outcome;
        }
    }
}

#[derive(Default)]
pub struct BatchOutcome {
    pub chunks: Vec<(ChunkId, usize)>,
    pub written: usize,
    pub bytes: u64,
    pub skipped: Vec<Error>,
    pub error: Option<Error>,
}

struct Write {
    partition: Option<String>,
    docs: Documents,
    bytes: u64,
    outcome: BatchOutcome,
    deadline: Option<Deadline>,
    ready: Deadline,
    delay: Duration,
    last_error: Option<topk_rs::Error>,
}

impl Write {
    fn restart(&mut self) {
        self.bytes = self
            .docs
            .as_slice()
            .iter()
            .map(|doc| doc.encoded_len() as u64)
            .sum();
        self.deadline = None;
        self.ready = Deadline::now();
        self.delay = Duration::ZERO;
        self.last_error = None;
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
