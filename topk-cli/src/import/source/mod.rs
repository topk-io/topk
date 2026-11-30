mod duck;
mod es;
mod file;
mod mongo;
mod scan;
mod topk;
mod uri;

use std::collections::HashMap;

use topk_rs::proto::v1::control::FieldSpec;
use tracing::{debug, info};

use crate::import::error::Error;

pub use duck::aws_process_profile;
use duck::Duckdb;
use es::Es;
pub use file::{File, Format, ObjectStore, Segment};
use mongo::Mongo;
pub use scan::{
    Cursor, PartId, Projection, ReadEvent, ReadStream, Reader, Readers, Record, Resume, Scan,
    Shard, SourceLocation, Table,
};
use topk::Topk;
pub use uri::{SourceUrl, Uri};

pub struct Source {
    locator: String,
    backend: Backend,
    table: tokio::sync::OnceCell<Table>,
}

enum Backend {
    Files(File),
    Sql(Duckdb),
    Es(Es),
    Mongo(Mongo),
    Topk(Topk),
}

impl Source {
    pub async fn connect(uri: Uri) -> Result<Self, Error> {
        let locator = uri.to_string();
        let backend = match uri {
            Uri::Postgres { url, object } => Backend::Sql(Duckdb::Postgres { url, object }),
            Uri::Mysql { url, object } => Backend::Sql(Duckdb::Mysql { url, object }),
            Uri::Sqlite { path, object } => Backend::Sql(Duckdb::Sqlite { path, object }),
            Uri::Files(file) => Backend::Files(file),
            Uri::Elasticsearch { url, index } => Backend::Es(Es::new(url.0, index)?),
            Uri::Mongo {
                connection, object, ..
            } => Backend::Mongo(Mongo::connect(connection, object).await?),
            Uri::Topk { .. } => {
                return Err(Error::InvalidArgument(
                    "TopK sources require a connected client; use Source::topk".into(),
                ))
            }
        };
        Ok(Self {
            locator,
            backend,
            table: tokio::sync::OnceCell::new(),
        })
    }

    pub fn locator(&self) -> &str {
        &self.locator
    }

    pub fn format(&self) -> Option<Format> {
        match &self.backend {
            Backend::Files(file) => Some(file.format),
            _ => None,
        }
    }

    /// A `topk://` source read with `client`; `schema` is the collection's.
    pub fn topk(
        client: topk_rs::Client,
        uri: Uri,
        schema: HashMap<String, FieldSpec>,
    ) -> Result<Self, Error> {
        let locator = uri.to_string();
        let name = match uri {
            Uri::Topk { collection, .. } => collection,
            _ => {
                return Err(Error::InvalidArgument(format!(
                    "{locator} is not a topk:// source"
                )))
            }
        };
        Ok(Self {
            locator,
            backend: Backend::Topk(Topk::new(client, name, schema)),
            table: tokio::sync::OnceCell::new(),
        })
    }

    pub async fn discover(&self, sample_files: usize) -> Result<&Table, Error> {
        self.table
            .get_or_try_init(|| async {
                info!("discovering source");
                // A file source's errors name the file; the others are named here.
                match &self.backend {
                    Backend::Files(file) => return duck::files::discover(file, sample_files).await,
                    Backend::Sql(duck) => duck.discover().await,
                    Backend::Es(es) => es.discover().await,
                    Backend::Mongo(mongo) => mongo.discover().await,
                    Backend::Topk(topk) => topk.discover().await,
                }
                .map_err(|error| {
                    anyhow::Error::new(error)
                        .context(format!("source {}", self.locator))
                        .into()
                })
            })
            .await
    }

    /// Resolves the starting position before returning traversal events.
    pub async fn scan(
        &self,
        scan: &Scan,
        projection: Projection<'_>,
        after: Option<&Resume>,
        readers: Readers,
    ) -> Result<Reader, Error> {
        if readers.count == 0 {
            return Err(Error::InvalidArgument(
                "reader count must be at least 1".into(),
            ));
        }
        let columns = projection.required;
        debug!(
            columns = columns.len(),
            limit = scan.limit,
            resumed = after.is_some(),
            "opening source scan"
        );
        let consumed = after.map_or(0, |resume| resume.consumed);
        let remaining_limit = scan.limit.map(|limit| limit.saturating_sub(consumed));
        if remaining_limit == Some(0) {
            return Ok(Reader {
                start: after.cloned(),
                events: Box::pin(futures::stream::empty()),
            });
        }
        let cursor = match after {
            Some(resume) if !matches!(&self.backend, Backend::Files(_)) => {
                match resume.open.as_slice() {
                    [(PartId::Scan, cursor)] if resume.done.is_empty() => Some(cursor),
                    _ => {
                        return Err(Error::InvalidArgument(format!(
                            "resume parts do not fit {}; start a new import",
                            scan.from
                        )))
                    }
                }
            }
            _ => None,
        };
        let es_filter: Option<es::Filter> = match (&self.backend, scan.filter.as_deref()) {
            (Backend::Es(_), Some(filter)) => Some(filter.parse()?),
            _ => None,
        };
        let reads = match &self.backend {
            Backend::Mongo(mongo) => {
                matches!(&scan.from, SourceLocation::Object(name) if name == &mongo.object)
            }
            Backend::Files(file) => file.location(&file.path) == scan.from,
            _ => self.discover(usize::MAX).await?.from == scan.from,
        };
        if !reads {
            return Err(Error::InvalidArgument(format!(
                "source {}, saved plan reads {}; start a new import",
                self.locator, scan.from
            )));
        }
        let rest = Scan {
            limit: remaining_limit,
            ..scan.clone()
        };
        let exclude: Vec<String> = projection
            .exclude
            .iter()
            .filter(|name| !columns.contains(name.as_str()))
            .cloned()
            .collect();
        let events = match &self.backend {
            Backend::Files(file) => {
                duck::files::scan(file.clone(), rest, exclude, after.cloned(), readers)?
            }
            Backend::Sql(duck) => {
                let table = self.discover(usize::MAX).await?;
                let key = table.key.as_deref().ok_or_else(|| {
                    Error::InvalidArgument(format!(
                        "{}: SQL imports require a single-column non-null primary or unique key",
                        scan.from
                    ))
                })?;
                let cursor = match cursor {
                    None => None,
                    Some(Cursor::Sql { column, value }) if column == key => Some(value.as_str()),
                    Some(cursor) => {
                        return Err(Error::InvalidArgument(format!(
                            "resume cursor {cursor:?} does not match source key {key:?}; start a new import"
                        )))
                    }
                };
                let mut columns = columns;
                columns.insert(key);
                duck.table(&rest, columns, key, cursor, readers.chunk_bytes, consumed)
            }
            Backend::Es(es) => {
                return es.scan(scan, es_filter, exclude, after).await;
            }
            Backend::Mongo(mongo) => mongo.scan(&rest, exclude, cursor.cloned(), consumed)?,
            Backend::Topk(topk) => topk.scan(&rest, cursor.cloned(), consumed)?,
        };
        Ok(Reader {
            start: after.cloned(),
            events,
        })
    }
}
