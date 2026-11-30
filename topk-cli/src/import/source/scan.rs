use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use futures::stream::BoxStream;
use indexmap::IndexSet;
use serde::{Deserialize, Serialize};
use serde_with::{DeserializeFromStr, SerializeDisplay};
use sha2::{Digest, Sha256};
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::proto::v1::data::Value;

use crate::import::error::Error;

#[derive(Clone, Debug)]
pub struct Table {
    pub from: SourceLocation,
    pub columns: Vec<(String, FieldSpec)>,
    pub file_schema: Vec<(String, String)>,
    pub key: Option<String>,
    pub complete: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Scan {
    pub from: SourceLocation,
    pub filter: Option<String>,
    pub limit: Option<u64>,
    /// Source column names and DuckDB types for a file filter, so a resumed filter reads
    /// columns missing from a file as NULL. Empty without a filter.
    pub file_schema: Vec<(String, String)>,
    /// The share of a glob's files this import reads.
    pub shard: Option<Shard>,
}

impl Scan {
    pub fn validate(&self) -> Result<(), Error> {
        if self.from.value().trim().is_empty() {
            return Err(Error::InvalidArgument(
                "`from` is empty — name the table, index, collection or file path to read".into(),
            ));
        }
        if self.shard.is_some() && matches!(self.from, SourceLocation::Object(_)) {
            return Err(Error::InvalidArgument(format!(
                "--shard splits a glob's files; {} is not a file source",
                self.from
            )));
        }
        Ok(())
    }

    pub fn capped(&self, limit: u64) -> Self {
        Self {
            limit: Some(self.limit.map_or(limit, |existing| existing.min(limit))),
            ..self.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceLocation {
    Local(PathBuf),
    Remote(String),
    Object(String),
}

impl SourceLocation {
    pub fn value(&self) -> Cow<'_, str> {
        match self {
            Self::Local(path) => path.to_string_lossy(),
            Self::Remote(value) | Self::Object(value) => Cow::Borrowed(value),
        }
    }
}

impl fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(path) => {
                let dir = std::env::current_dir().ok();
                let path = dir
                    .as_ref()
                    .and_then(|dir| path.strip_prefix(dir).ok())
                    .unwrap_or(path);
                write!(f, "{}", path.display())
            }
            Self::Remote(value) | Self::Object(value) => f.write_str(value),
        }
    }
}

/// Required source columns survive exclusion; file reads retain other unplanned columns.
pub struct Projection<'a> {
    pub required: IndexSet<&'a str>,
    pub exclude: &'a [String],
}

pub type Record = Vec<(String, Value)>;

pub struct Reader {
    /// Where this traversal actually starts, or `None` at the beginning.
    pub start: Option<Resume>,
    pub events: ReadStream,
}

pub enum ReadEvent {
    Open {
        part: PartId,
        after: Option<Cursor>,
    },
    /// At least one row, with the cursor immediately after the last row, including errors.
    Rows {
        part: PartId,
        after: Cursor,
        /// Rows before this chunk within its file, or within the traversal for other sources.
        first: u64,
        rows: Vec<Result<Record, Error>>,
    },
    /// The part reached the end of the source.
    Eof {
        part: PartId,
    },
}

pub type ReadStream = BoxStream<'static, Result<ReadEvent, Error>>;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PartId {
    Scan,
    File(Arc<str>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cursor {
    Key(String),
    Mongo(String),
    Sql { column: String, value: String },
    Offset(u64),
    Page { pit: String, sort: Vec<i64> },
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cursor::Key(value) | Cursor::Mongo(value) => f.write_str(value),
            Cursor::Sql { column, value } => write!(f, "{column}={value}"),
            Cursor::Offset(rows) => write!(f, "row {rows}"),
            Cursor::Page { pit, sort } => write!(f, "{pit} {sort:?}"),
        }
    }
}

/// Where a stopped run continues.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resume {
    /// Cursors of the files being read, in plan order; every file before the first is done.
    /// A source read as one stream has one.
    pub open: Vec<(PartId, Cursor)>,
    /// Files done after the first open one.
    pub done: Vec<PartId>,
    pub consumed: u64,
}

/// How a file or table source is read.
#[derive(Clone, Copy, Debug)]
pub struct Readers {
    /// Files read at once; one keeps source order.
    pub count: usize,
    /// Rows travel in chunks of at most this many bytes.
    pub chunk_bytes: u64,
}

impl Readers {
    /// One reader forwarding whole DuckDB batches, the way a preview or a sample reads.
    pub fn one() -> Self {
        Readers {
            count: 1,
            chunk_bytes: u64::MAX,
        }
    }
}

/// One share of a source's files: `1/3` is the first of three.
#[derive(Clone, Copy, Debug, PartialEq, DeserializeFromStr, SerializeDisplay)]
pub struct Shard {
    index: u64,
    count: u64,
}

impl Shard {
    /// A file is in the share its path below the glob's fixed folders hashes to, whatever
    /// else the glob matches and wherever the folders are.
    pub fn takes(&self, file: &str) -> bool {
        let digest = Sha256::digest(file.as_bytes());
        let head: [u8; 8] = std::array::from_fn(|i| digest[i]);
        u64::from_be_bytes(head) % self.count + 1 == self.index
    }
}

impl FromStr for Shard {
    type Err = Error;

    fn from_str(shard: &str) -> Result<Self, Error> {
        let parsed = shard
            .split_once('/')
            .and_then(|(index, count)| Some((index.parse().ok()?, count.parse().ok()?)));
        match parsed {
            Some((index, count)) if index >= 1 && index <= count => Ok(Shard { index, count }),
            _ => Err(Error::InvalidArgument(format!(
                "shard {shard:?} is not <share>/<shares>, such as 1/3"
            ))),
        }
    }
}

impl fmt::Display for Shard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.index, self.count)
    }
}
