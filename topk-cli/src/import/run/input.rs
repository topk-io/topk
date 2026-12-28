use std::collections::VecDeque;
use std::sync::Arc;

use futures::stream::{Fuse, FusedStream};
use futures::{StreamExt, TryStreamExt};
use indexmap::IndexMap;
use prost::Message;
use tokio::task::JoinSet;
use topk_rs::proto::v1::data::Document;

use crate::import::error::Error;
use crate::import::plan::Plan;
use crate::import::source::{PartId, ReadEvent, ReadStream, Resume};

use super::positions::{ChunkId, Positions};

pub struct Input {
    events: Fuse<ReadStream>,
    plan: Arc<Plan>,
    mapping: JoinSet<Mapped>,
    current: Option<Mapped>,
    batches: IndexMap<Option<String>, Batch>,
    // Open batches, oldest first; an entry outlives a batch that went when full.
    opened: VecDeque<(u64, Option<String>)>,
    batched: u64,
    batch_bytes: u64,
    age_bytes: u64,
    mappers: usize,
    continue_on_error: bool,
}

impl Input {
    pub fn new(
        events: ReadStream,
        plan: Arc<Plan>,
        batch_bytes: u64,
        concurrency: usize,
        mappers: usize,
        continue_on_error: bool,
    ) -> Self {
        Self {
            events: events.fuse(),
            plan,
            mapping: JoinSet::new(),
            current: None,
            batches: IndexMap::new(),
            opened: VecDeque::new(),
            batched: 0,
            batch_bytes,
            age_bytes: batch_bytes.saturating_mul(concurrency as u64),
            mappers,
            continue_on_error,
        }
    }

    pub fn is_done(&self) -> bool {
        self.events.is_terminated()
            && self.mapping.is_empty()
            && self.current.is_none()
            && self.batches.is_empty()
    }

    /// Returns prepared work or a safe checkpoint. Cancelling this wait retains buffered work.
    pub async fn next(&mut self, positions: &mut Positions) -> Result<Option<Item>, Error> {
        loop {
            // Flush a batch once `age_bytes` were buffered after it opened, so a rare partition
            // does not pin the checkpoint until the end.
            while let Some((since, partition)) = self
                .opened
                .pop_front_if(|(since, _)| self.batched - *since >= self.age_bytes)
            {
                if self
                    .batches
                    .get(&partition)
                    .is_some_and(|batch| batch.opened == since)
                {
                    if let Some(batch) = self.batches.swap_remove(&partition) {
                        return Ok(Some(Item::Batch { partition, batch }));
                    }
                }
            }

            if let Some(chunk) = &mut self.current {
                let row = match chunk.rows.next() {
                    Some(row) => row,
                    None => {
                        self.current = None;
                        continue;
                    }
                };
                chunk.first += 1;
                let (partition, size, doc) = match row {
                    Ok(row) => row,
                    Err(error) if self.continue_on_error => {
                        let part = match &chunk.id.part {
                            PartId::File(path) if path.as_ref() != self.plan.scan.from.value() => {
                                Some(path.to_string())
                            }
                            _ => None,
                        };
                        return Ok(Some(Item::Skipped {
                            chunk: chunk.id.clone(),
                            row: chunk.first,
                            part,
                            error,
                        }));
                    }
                    Err(error) => return Err(error),
                };

                let entry = self.batches.entry(partition);
                let slot = entry.index();
                let batch = entry.or_insert_with_key(|partition| {
                    self.opened.push_back((self.batched, partition.clone()));
                    Batch {
                        opened: self.batched,
                        ..Default::default()
                    }
                });
                batch.bytes += size;
                batch.docs.push(doc);
                match batch.chunks.last_mut() {
                    Some((id, count)) if *id == chunk.id => *count += 1,
                    _ => batch.chunks.push((chunk.id.clone(), 1)),
                }
                self.batched += size;
                if batch.bytes >= self.batch_bytes {
                    if let Some((partition, batch)) = self.batches.swap_remove_index(slot) {
                        return Ok(Some(Item::Batch { partition, batch }));
                    }
                }
                continue;
            }

            if self.events.is_terminated() && self.mapping.is_empty() {
                return Ok(self
                    .batches
                    .pop()
                    .map(|(partition, batch)| Item::Batch { partition, batch }));
            }

            tokio::select! {
                biased;
                Some(mapped) = self.mapping.join_next(), if !self.mapping.is_empty() => self.current = Some(mapped?),
                event = self.events.try_next(), if !self.events.is_terminated() && self.mapping.len() < self.mappers => {
                    match event? {
                        None => {},
                        Some(ReadEvent::Open { part, after }) => positions.open(part, after),
                        Some(ReadEvent::Eof { part }) => {
                            positions.eof(&part)?;
                            if let Some(resume) = positions.ready() {
                                return Ok(Some(Item::Checkpoint(resume)));
                            }
                        }
                        Some(ReadEvent::Rows { part, after, first, rows }) => {
                            let id = positions.push(part, rows.len(), after)?;
                            let plan = Arc::clone(&self.plan);
                            self.mapping.spawn_blocking(move || Mapped {
                                id,
                                first,
                                rows: rows.into_iter().map(|row| {
                                    let (partition, doc) = plan.document(row?)?;
                                    Ok((partition, doc.encoded_len() as u64, doc))
                                }).collect::<Vec<_>>().into_iter(),
                            });
                        }
                    }
                }
            }
        }
    }
}

pub enum Item {
    Batch {
        partition: Option<String>,
        batch: Batch,
    },
    Skipped {
        chunk: ChunkId,
        row: u64,
        part: Option<String>,
        error: Error,
    },
    Checkpoint(Resume),
}

#[derive(Default)]
pub struct Batch {
    pub bytes: u64,
    /// Bytes batched before its first document.
    opened: u64,
    pub docs: Vec<Document>,
    pub chunks: Vec<(ChunkId, usize)>,
}

/// A chunk's rows as documents with their encoded sizes.
struct Mapped {
    id: ChunkId,
    first: u64,
    rows: std::vec::IntoIter<Result<(Option<String>, u64, Document), Error>>,
}
