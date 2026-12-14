use std::time::Duration;

use thiserror::Error as ThisError;

pub const MAX_DOC_BYTES: usize = 2_000_000;
pub const MAX_IMAGE_BYTES: usize = 512 * 1024;
pub const SEMANTIC_TEXT_LIMIT: usize = 32768;

#[derive(Debug, ThisError)]
pub enum Error {
    #[error("{}: couldn't detect an id column — available: {} — pass --id {}", .from, .columns.join(", "), id_hint(.columns))]
    MissingId { from: String, columns: Vec<String> },
    #[error(transparent)]
    Setup(#[from] anyhow::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("duckdb error: {0}")]
    Duck(#[from] duckdb::Error),

    #[error("arrow error: {0}")]
    Arrow(#[from] duckdb::arrow::error::ArrowError),

    #[error("parquet error: {0}")]
    Parquet(#[from] parquet::errors::ParquetError),

    #[error("elasticsearch error: {0}")]
    Es(#[from] elasticsearch::Error),

    #[error("elasticsearch {status}: {reason}")]
    EsStatus { status: u16, reason: String },

    #[error("elasticsearch returned partial results (timed out: {timed_out}, failed shards: {failed}) {reason}")]
    EsPartial {
        timed_out: bool,
        failed: u32,
        reason: String,
    },

    #[error("mongodb error: {0}")]
    Mongo(#[from] mongodb::error::Error),

    #[error("worker task failed: {0}")]
    Join(#[from] tokio::task::JoinError),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Topk(#[from] topk_rs::Error),

    #[error("write timed out after {timeout:?} (attempts={attempts}, retries={})", attempts.saturating_sub(1))]
    WriteTimeout {
        timeout: Duration,
        attempts: usize,
        #[source]
        last: Option<topk_rs::Error>,
    },

    #[error("{0}")]
    InvalidArgument(String),

    #[error("cannot coerce to {0}")]
    CannotCoerce(&'static str),

    #[error("doc {id:?}: {} exceeds the {} document limit; largest field {field:?}",
        bytesize::ByteSize(*size as u64).to_string_as(false),
        bytesize::ByteSize(MAX_DOC_BYTES as u64).to_string_as(false))]
    Oversized {
        id: String,
        size: usize,
        field: String,
    },

    #[error("{}{}: {source}",
        id.as_deref().map(|i| format!("doc {i:?}")).unwrap_or_else(|| "row".to_string()),
        field.as_deref().map(|f| format!(" field {f:?}")).unwrap_or_default())]
    Doc {
        id: Option<String>,
        field: Option<String>,
        source: Box<Error>,
    },

    #[error(
        "the collection's schema is set when it is created and cannot change; import into a new \
         collection, or change -f, --exclude or --rename:\n  {0}"
    )]
    SchemaMismatch(String),
}

impl Error {
    /// Names the row and column of a row failure; an error that names them already is kept.
    pub fn at(self, id: Option<&str>, field: &str) -> Error {
        match self {
            Error::Doc { .. } => self,
            source => Error::Doc {
                id: id.map(str::to_string),
                field: Some(field.to_string()),
                source: Box::new(source),
            },
        }
    }

    /// The document id and field of a failed row, where the error names them.
    pub fn identity(&self) -> Result<(Option<String>, Option<String>), Error> {
        Ok(match self {
            Error::Doc { id, field, .. } => (id.clone(), field.clone()),
            Error::Oversized { id, field, .. } => (Some(id.clone()), Some(field.clone())),
            Error::Topk(topk_rs::Error::DocumentValidationError(errors)) => {
                // Externally tagged: {"MissingField": {"doc_id": "a", "field": "title"}}
                let first = serde_json::to_value(errors.iter().next())?;
                let fields = first.as_object().and_then(|tag| tag.values().next());
                let named = |key| fields?.get(key)?.as_str().map(str::to_string);
                (named("doc_id"), named("field"))
            }
            _ => (None, None),
        })
    }

    /// A failure of one row, which `--continue-on-error` skips.
    pub fn skippable(&self) -> bool {
        matches!(
            self,
            Error::Doc { .. }
                | Error::Oversized { .. }
                | Error::Topk(topk_rs::Error::DocumentValidationError(_))
        )
    }
}

/// The only column ending in `_id`, else a placeholder.
fn id_hint(columns: &[String]) -> &str {
    let mut ids = columns
        .iter()
        .filter(|column| column.to_ascii_lowercase().ends_with("_id"));
    match (ids.next(), ids.next()) {
        (Some(column), None) => column,
        _ => "<column>",
    }
}
