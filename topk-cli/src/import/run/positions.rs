use std::collections::{BTreeMap, BTreeSet};

use crate::import::error::Error;
use crate::import::source::{Cursor, PartId, Resume};

#[derive(Clone, PartialEq)]
pub struct ChunkId {
    pub part: PartId,
    pub end: u64,
}

/// The resume point of a run: per part, the rows before its first chunk still in flight.
#[derive(Default)]
pub struct Positions {
    /// Rows done before this invocation.
    resumed: u64,
    parts: BTreeMap<PartId, Part>,
    done: BTreeSet<PartId>,
    /// Rows acknowledged in this invocation.
    acknowledged: u64,
    /// End of the last part that left.
    tail: Option<(PartId, Cursor)>,
}

impl Positions {
    pub fn after(resume: Option<&Resume>) -> Self {
        let mut positions = Self::default();
        if let Some(resume) = resume {
            positions.resumed = resume.consumed;
            for (part, cursor) in &resume.open {
                positions.open(part.clone(), Some(cursor.clone()));
            }
            positions.done.extend(resume.done.iter().cloned());
        }
        positions
    }

    pub fn open(&mut self, part: PartId, after: Option<Cursor>) {
        self.parts.entry(part).or_insert_with(|| Part {
            mark: after.map(|cursor| (0, cursor)),
            ..Default::default()
        });
    }

    pub fn push(&mut self, name: PartId, rows: usize, cursor: Cursor) -> Result<ChunkId, Error> {
        let part = self.parts.get_mut(&name).ok_or_else(unknown_part)?;
        part.pushed += rows as u64;
        let id = ChunkId {
            part: name,
            end: part.pushed,
        };
        part.chunks.insert(id.end, (rows, cursor));
        Ok(id)
    }

    pub fn eof(&mut self, part: &PartId) -> Result<(), Error> {
        self.parts.get_mut(part).ok_or_else(unknown_part)?.exhausted = true;
        Ok(())
    }

    pub fn complete(&mut self, id: &ChunkId, rows: usize) -> Result<(), Error> {
        self.parts
            .get_mut(&id.part)
            .ok_or_else(unknown_part)?
            .complete(id.end, rows)
    }

    /// The resume point, once a chunk or part finished since the last call.
    pub fn ready(&mut self) -> Option<Resume> {
        let mut moved = false;
        self.parts.retain(|name, part| {
            if let Some(rows) = part.advance() {
                self.acknowledged += rows;
                moved = true;
            }
            if !part.exhausted || !part.chunks.is_empty() {
                return true;
            }
            if self.tail.as_ref().is_none_or(|(tail, _)| tail < name) {
                if let Some((_, cursor)) = part.mark.take() {
                    self.tail = Some((name.clone(), cursor));
                }
            }
            self.done.insert(name.clone());
            moved = true;
            false
        });
        if !moved {
            return None;
        }

        let open: Vec<_> = if self.parts.is_empty() {
            self.tail.iter().cloned().collect()
        } else {
            self.parts
                .iter()
                .filter_map(|(name, part)| {
                    part.mark
                        .as_ref()
                        .map(|(_, cursor)| (name.clone(), cursor.clone()))
                })
                .collect()
        };
        // A resume skips parts before the first open one, so `done` keeps only later parts.
        match open.first() {
            Some((first, _)) => self.done.retain(|name| name > first),
            None => self.done.clear(),
        }
        if open.is_empty() || self.acknowledged == 0 {
            return None;
        }

        Some(Resume {
            open,
            done: self.done.iter().cloned().collect(),
            consumed: self.resumed + self.acknowledged,
        })
    }
}

#[derive(Default)]
struct Part {
    chunks: BTreeMap<u64, (usize, Cursor)>,
    /// Rows read in this invocation.
    pushed: u64,
    mark: Option<(u64, Cursor)>,
    exhausted: bool,
}

impl Part {
    fn complete(&mut self, id: u64, rows: usize) -> Result<(), Error> {
        let chunk = self
            .chunks
            .get_mut(&id)
            .ok_or_else(|| invalid!("unknown source chunk"))?;
        chunk.0 = chunk
            .0
            .checked_sub(rows)
            .ok_or_else(|| invalid!("source chunk completed twice"))?;
        if chunk.0 != 0 {
            return Ok(());
        }

        // Of adjacent completed chunks keep the last: its cursor covers the earlier ones.
        if let Some((&previous, (0, _))) = self.chunks.range(..id).next_back() {
            self.chunks.remove(&previous);
        }
        if let Some((_, (0, _))) = self
            .chunks
            .range((std::ops::Bound::Excluded(id), std::ops::Bound::Unbounded))
            .next()
        {
            self.chunks.remove(&id);
        }
        Ok(())
    }

    fn advance(&mut self) -> Option<u64> {
        if let Some(first) = self.chunks.first_entry().filter(|first| first.get().0 == 0) {
            let (consumed, (_, cursor)) = first.remove_entry();
            let previous = self.mark.replace((consumed, cursor));
            return Some(consumed - previous.map_or(0, |(rows, _)| rows));
        }
        None
    }
}

fn unknown_part() -> Error {
    invalid!("unknown source part")
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::completed_file(None)]
    #[case::unopened_offset(Some(offset("c", 5)))]
    fn repeated_resume_keeps_files(#[case] unopened: Option<(PartId, Cursor)>) {
        let mut saved = Resume {
            open: std::iter::once(offset("a", 0))
                .chain(unopened.clone())
                .collect(),
            done: vec![file("b")],
            consumed: 8,
        };

        for end in 1..=2 {
            let mut positions = Positions::after(Some(&saved));
            positions.open(file("a"), Some(Cursor::Offset(end - 1)));
            assert!(positions.ready().is_none());
            let chunk = positions.push(file("a"), 1, Cursor::Offset(end)).unwrap();
            positions.complete(&chunk, 1).unwrap();
            saved = positions.ready().unwrap();

            assert_eq!(
                saved.open,
                std::iter::once(offset("a", end))
                    .chain(unopened.clone())
                    .collect::<Vec<_>>()
            );
            assert_eq!(saved.done, [file("b")]);
            assert_eq!(saved.consumed, 8 + end);
        }
    }

    #[test]
    fn resumed_file_end_keeps_later_files() {
        let saved = Resume {
            open: vec![offset("a", 0)],
            done: vec![file("b")],
            consumed: 8,
        };
        let mut positions = Positions::after(Some(&saved));
        positions.open(file("a"), Some(Cursor::Offset(0)));
        let chunk = positions.push(file("a"), 1, Cursor::Offset(1)).unwrap();
        positions.eof(&file("a")).unwrap();

        assert!(positions.ready().is_none());
        assert!(positions.parts.contains_key(&file("a")));
        positions.complete(&chunk, 1).unwrap();
        let resume = positions.ready().unwrap();
        assert_eq!(resume.open, [offset("a", 1)]);
        assert_eq!(resume.done, [file("b")]);
        assert_eq!(resume.consumed, 9);
        assert!(positions.parts.is_empty());
    }

    #[test]
    fn unordered_completion_keeps_prefix() {
        let mut part = Part::default();
        part.chunks.insert(2, (2, Cursor::Offset(2)));
        part.chunks.insert(3, (1, Cursor::Offset(3)));
        part.complete(3, 1).unwrap();
        assert_eq!(part.advance(), None);
        part.complete(2, 1).unwrap();
        assert_eq!(part.advance(), None);
        part.complete(2, 1).unwrap();
        assert_eq!(part.advance(), Some(3));
        assert_eq!(part.mark, Some((3, Cursor::Offset(3))));
        assert!(part.chunks.is_empty());
    }

    #[test]
    fn files_resume_independently() {
        let mut positions = Positions {
            resumed: 10,
            ..Default::default()
        };
        positions.open(file("a"), Some(Cursor::Offset(0)));
        positions.open(file("b"), Some(Cursor::Offset(0)));
        let a1 = positions.push(file("a"), 2, Cursor::Offset(2)).unwrap();
        let b1 = positions.push(file("b"), 3, Cursor::Offset(3)).unwrap();
        let a2 = positions.push(file("a"), 2, Cursor::Offset(4)).unwrap();
        positions.eof(&b1.part).unwrap();
        assert!(positions.ready().is_none());

        positions.complete(&b1, 3).unwrap();
        let resume = positions.ready().unwrap();
        assert_eq!(resume.open, [offset("a", 0)]);
        assert_eq!(resume.done, [file("b")]);
        assert_eq!(resume.consumed, 13);

        positions.complete(&a2, 2).unwrap();
        assert!(positions.ready().is_none());
        positions.complete(&a1, 2).unwrap();
        let resume = positions.ready().unwrap();
        assert_eq!(resume.open, [offset("a", 4)]);
        assert_eq!(resume.done, [file("b")]);
        assert_eq!(resume.consumed, 17);

        positions.eof(&a1.part).unwrap();
        let resume = positions.ready().unwrap();
        assert_eq!(resume.open, [offset("b", 3)]);
        assert!(resume.done.is_empty());
        assert_eq!(resume.consumed, 17);
        assert!(positions.parts.is_empty());
    }

    #[test]
    fn empty_file_retires_at_start() {
        let mut positions = Positions::default();
        positions.open(file("a"), Some(Cursor::Offset(0)));
        positions.open(file("b"), Some(Cursor::Offset(0)));
        positions.eof(&file("b")).unwrap();
        assert!(positions.ready().is_none());
        assert!(!positions.parts.contains_key(&file("b")));

        let a = positions.push(file("a"), 1, Cursor::Offset(1)).unwrap();
        positions.complete(&a, 1).unwrap();
        positions.eof(&a.part).unwrap();
        let resume = positions.ready().unwrap();
        assert_eq!(resume.open, [offset("b", 0)]);
        assert!(resume.done.is_empty());
        assert_eq!(resume.consumed, 1);
    }

    #[test]
    fn stalled_chunk_bounds_checkpoints() {
        let mut part = Part::default();
        part.chunks.insert(1, (1, Cursor::Offset(1)));
        for n in 2..10_000 {
            part.chunks.insert(n, (1, Cursor::Offset(n)));
            part.complete(n, 1).unwrap();
            assert_eq!(part.advance(), None);
            assert_eq!(part.chunks.len(), 2);
        }
        part.complete(1, 1).unwrap();
        assert_eq!(part.advance(), Some(9999));
        assert_eq!(part.mark, Some((9999, Cursor::Offset(9999))));
    }

    fn file(name: &str) -> PartId {
        PartId::File(name.into())
    }

    fn offset(name: &str, rows: u64) -> (PartId, Cursor) {
        (file(name), Cursor::Offset(rows))
    }
}
