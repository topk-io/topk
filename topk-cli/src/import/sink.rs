mod parquet;

use std::fmt;
use std::future::Future;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use topk_rs::client::retry::RetryConfig;
use topk_rs::client::MAX_CONCURRENT_STREAMS;
use topk_rs::proto::v1::data::Document;
use topk_rs::Client;
use tracing::{info, warn};

use crate::config::Config;
use crate::Scope;

use super::error::Error;
use super::plan::{Plan, Schema, Spec};
use super::source::Source;

pub use parquet::Parquet;

/// A destination for partitioned document batches.
pub trait Sink: Send + Sync + 'static {
    /// Checks the destination before reading the source or saving a checkpoint.
    fn validate(&self, _plan: &Plan, _consumed: u64) -> Result<(), Error> {
        Ok(())
    }

    /// Prepares the destination after the source opens, before the first write.
    fn prepare(&self, _plan: &Plan) -> impl Future<Output = Result<(), Error>> + Send {
        async { Ok(()) }
    }

    /// Returns success only after accepting the whole batch. The run owns retries.
    fn write(
        &self,
        partition: Option<&str>,
        docs: Vec<Document>,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Where an import writes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum To {
    /// A collection, written by upsert.
    Collection { scope: Scope, name: String },
    /// A web collection, written by web ingest.
    Web { scope: Scope, name: String },
    /// A directory of parquet parts.
    Parquet(PathBuf),
}

impl To {
    /// The project and region a collection is in.
    pub fn scope(&self) -> Option<&Scope> {
        match self {
            To::Collection { scope, .. } | To::Web { scope, .. } => Some(scope),
            To::Parquet(_) => None,
        }
    }
}

impl fmt::Display for To {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            To::Collection { name, .. } | To::Web { name, .. } => f.write_str(name),
            To::Parquet(dir) => write!(f, "{}", dir.display()),
        }
    }
}

/// The sink `To` names.
pub enum Destination {
    Collection(Topk),
    Web(Topk),
    Parquet(Parquet),
}

impl Destination {
    /// Reads the schema if the collection exists and sizes the write pool for `max_concurrency`.
    pub async fn open(config: &Config, to: &To, max_concurrency: usize) -> Result<Self, Error> {
        Ok(match to {
            To::Collection { scope, name } | To::Web { scope, name } => {
                let client = config.data_client(scope.project_id.clone(), &scope.region)?;
                let existing = match client.collections().get(name).await {
                    Ok(collection) => Some(collection.schema),
                    Err(topk_rs::Error::CollectionNotFound) => None,
                    Err(error) => return Err(error.into()),
                };

                let config = {
                    let config = client.config().clone();
                    let retry = RetryConfig {
                        max_retries: 0,
                        ..config.retry_config().clone()
                    };

                    config
                        .with_retry_config(retry)
                        .with_connections(max_concurrency.div_ceil(MAX_CONCURRENT_STREAMS))
                };
                let writes = Client::new(config);

                let topk = Topk {
                    client,
                    writes,
                    name: name.clone(),
                    existing,
                };
                if matches!(to, To::Web { .. }) {
                    ensure!(
                        topk.existing.is_some(),
                        "web collection {name:?} does not exist"
                    );
                    Self::Web(topk)
                } else {
                    Self::Collection(topk)
                }
            }
            To::Parquet(dir) => Self::Parquet(Parquet { dir: dir.clone() }),
        })
    }

    /// Plans `source` into this destination, against the collection's schema when it exists.
    pub async fn plan(&self, source: &Source, spec: &Spec) -> Result<Plan, Error> {
        let existing = match self {
            Self::Collection(topk) | Self::Web(topk) => topk.existing.as_ref(),
            Self::Parquet(_) => None,
        };
        Plan::build(source, spec, existing).await
    }
}

impl Sink for Destination {
    fn validate(&self, plan: &Plan, consumed: u64) -> Result<(), Error> {
        if matches!(self, Self::Web(_)) && plan.partition.is_some() {
            warn!("web sink ignores --partition; partitions are assigned on the server");
        }
        let topk = match self {
            Self::Collection(topk) | Self::Web(topk) => topk,
            Self::Parquet(_) => return Ok(()),
        };
        match &topk.existing {
            Some(schema) => plan.validate_schema(schema),
            None if consumed > 0 => bail!(
                "collection {:?} does not exist, but the saved run is {consumed} rows in; start a new import",
                topk.name
            ),
            None => Ok(()),
        }
    }

    async fn prepare(&self, plan: &Plan) -> Result<(), Error> {
        let topk = match self {
            Self::Collection(topk) if topk.existing.is_none() => topk,
            _ => return Ok(()),
        };
        let schema: Schema = plan
            .fields
            .iter()
            .map(|(name, field)| (name.clone(), field.schema.clone()))
            .collect();
        let collections = topk.client.collections();
        info!(collection = %topk.name, "creating collection");
        match collections.create(&topk.name, schema, None).await {
            Ok(_) => Ok(()),
            Err(topk_rs::Error::CollectionAlreadyExists) => {
                let existing = collections.get(&topk.name).await?;
                plan.validate_schema(&existing.schema)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn write(&self, partition: Option<&str>, docs: Vec<Document>) -> Result<(), Error> {
        // The import task polls both input and writes. Encode large batches on workers
        // so reads and other writes can progress. A timeout drops the JoinSet and
        // aborts the worker task.
        let mut request = JoinSet::new();

        match self {
            Self::Collection(topk) => {
                let collection = topk.writes.collection(&topk.name);
                let collection = match partition {
                    Some(partition) => collection.partition(partition),
                    None => collection,
                };

                request.spawn(async move { collection.upsert(docs).await.map(drop) });
            }
            Self::Web(topk) => {
                let web = topk.writes.web(&topk.name);
                request.spawn(async move { web.ingest(docs).await });
            }
            Self::Parquet(sink) => return sink.write(partition, docs).await,
        }

        while let Some(result) = request.join_next().await {
            result??;
        }

        Ok(())
    }
}

/// A TopK collection, opened without creating it.
pub struct Topk {
    client: Client,
    writes: Client,
    name: String,
    existing: Option<Schema>,
}
