use thiserror::Error as ThisError;
use topk_rs::error::DocumentValidationError;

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
    /// The document id and field of a failed row, where the error names them.
    pub fn identity(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Error::Doc { id, field, .. } => (id.as_deref(), field.as_deref()),
            Error::Oversized { id, field, .. } => (Some(id.as_str()), Some(field.as_str())),
            Error::Topk(topk_rs::Error::DocumentValidationError(errors)) => {
                match errors.iter().next() {
                    Some(
                        DocumentValidationError::MissingField { doc_id, field }
                        | DocumentValidationError::ReservedFieldName { doc_id, field }
                        | DocumentValidationError::InvalidFieldName { doc_id, field }
                        | DocumentValidationError::InvalidDataType { doc_id, field, .. }
                        | DocumentValidationError::InvalidVectorDimension { doc_id, field, .. }
                        | DocumentValidationError::InvalidMatrixDimension { doc_id, field, .. }
                        | DocumentValidationError::InvalidMatrix { doc_id, field, .. }
                        | DocumentValidationError::InvalidSparseVector { doc_id, field, .. }
                        | DocumentValidationError::InvalidStructDepth { doc_id, field, .. }
                        | DocumentValidationError::InvalidImage { doc_id, field, .. }
                        | DocumentValidationError::TextTooLong { doc_id, field, .. },
                    ) => (Some(doc_id.as_str()), Some(field.as_str())),
                    Some(
                        DocumentValidationError::DocumentTooLarge { doc_id, .. }
                        | DocumentValidationError::DocumentNotFound { doc_id },
                    ) => (Some(doc_id.as_str()), None),
                    _ => (None, None),
                }
            }
            _ => (None, None),
        }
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
