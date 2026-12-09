mod parquet;

use std::fmt;
use std::future::Future;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::data::Document;
use topk_rs::{Client, CollectionClient, WebClient};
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
    Collection(Collection),
    Web(Web),
    Parquet(Parquet),
}

impl Destination {
    /// Opens `to` without creating it; an existing collection's schema is read.
    pub async fn open(config: &Config, to: &To) -> Result<Self, Error> {
        Ok(match to {
            To::Collection { scope, name } => {
                let client = config.data_client(scope.project_id.clone(), &scope.region)?;
                Self::Collection(Collection::open(client, name).await?)
            }
            To::Web { scope, name } => {
                let client = config.data_client(scope.project_id.clone(), &scope.region)?;
                Self::Web(Web::open(client, name).await?)
            }
            To::Parquet(dir) => Self::Parquet(Parquet { dir: dir.clone() }),
        })
    }

    /// Plans `source` into this destination, against the collection's schema when it exists.
    pub async fn plan(&self, source: &Source, spec: &Spec) -> Result<Plan, Error> {
        let existing = match self {
            Self::Collection(sink) => sink.topk.existing.as_ref(),
            Self::Web(sink) => sink.topk.existing.as_ref(),
            Self::Parquet(_) => None,
        };
        Plan::build(source, spec, existing).await
    }
}

impl Sink for Destination {
    fn validate(&self, plan: &Plan, consumed: u64) -> Result<(), Error> {
        match self {
            Self::Collection(sink) => sink.validate(plan, consumed),
            Self::Web(sink) => sink.validate(plan, consumed),
            Self::Parquet(sink) => sink.validate(plan, consumed),
        }
    }

    async fn prepare(&self, plan: &Plan) -> Result<(), Error> {
        match self {
            Self::Collection(sink) => sink.prepare(plan).await,
            Self::Web(sink) => sink.prepare(plan).await,
            Self::Parquet(sink) => sink.prepare(plan).await,
        }
    }

    async fn write(&self, partition: Option<&str>, docs: Vec<Document>) -> Result<(), Error> {
        match self {
            Self::Collection(sink) => sink.write(partition, docs).await,
            Self::Web(sink) => sink.write(partition, docs).await,
            Self::Parquet(sink) => sink.write(partition, docs).await,
        }
    }
}

/// A collection, written by upsert.
pub struct Collection {
    topk: Topk,
    writes: CollectionClient,
}

impl Collection {
    pub async fn open(client: Client, name: &str) -> Result<Self, Error> {
        let topk = Topk::open(client, name).await?;
        Ok(Self {
            writes: topk.writes().collection(name),
            topk,
        })
    }
}

impl Sink for Collection {
    fn validate(&self, plan: &Plan, consumed: u64) -> Result<(), Error> {
        self.topk.validate(plan, consumed)
    }

    async fn prepare(&self, plan: &Plan) -> Result<(), Error> {
        if self.topk.existing.is_some() {
            return Ok(());
        }
        let schema: Schema = plan
            .fields
            .iter()
            .map(|(name, field)| (name.clone(), field.schema.clone()))
            .collect();
        let collections = self.topk.client.collections();
        info!(collection = %self.topk.name, "creating collection");
        match collections.create(&self.topk.name, schema, None).await {
            Ok(_) => Ok(()),
            Err(topk_rs::Error::CollectionAlreadyExists) => {
                let existing = collections.get(&self.topk.name).await?;
                plan.validate_schema(&existing.schema)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn write(&self, partition: Option<&str>, docs: Vec<Document>) -> Result<(), Error> {
        let collection = match partition {
            Some(partition) => self.writes.clone().partition(partition),
            None => self.writes.clone(),
        };
        collection.upsert(docs).await?;
        Ok(())
    }
}

/// A web collection, written by web ingest.
pub struct Web {
    topk: Topk,
    writes: WebClient,
}

impl Web {
    /// Opens an existing web collection; a web import never creates one.
    pub async fn open(client: Client, name: &str) -> Result<Self, Error> {
        let topk = Topk::open(client, name).await?;
        ensure!(
            topk.existing.is_some(),
            "web collection {name:?} does not exist"
        );
        Ok(Self {
            writes: topk.writes().web(name),
            topk,
        })
    }
}

impl Sink for Web {
    fn validate(&self, plan: &Plan, consumed: u64) -> Result<(), Error> {
        if plan.partition.is_some() {
            warn!("web sink ignores --partition; partitions are assigned on the server");
        }
        self.topk.validate(plan, consumed)
    }

    async fn write(&self, _partition: Option<&str>, docs: Vec<Document>) -> Result<(), Error> {
        self.writes.ingest(docs).await?;
        Ok(())
    }
}

/// A TopK collection, opened without creating it.
struct Topk {
    client: Client,
    name: String,
    existing: Option<Schema>,
}

impl Topk {
    async fn open(client: Client, name: &str) -> Result<Self, Error> {
        let existing = match client.collections().get(name).await {
            Ok(collection) => Some(collection.schema),
            Err(topk_rs::Error::CollectionNotFound) => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            client,
            name: name.to_string(),
            existing,
        })
    }

    /// A client for writes; the run owns their retries.
    fn writes(&self) -> Client {
        let config = self.client.config().clone();
        let retry = RetryConfig {
            max_retries: 0,
            ..config.retry_config().clone()
        };
        Client::new(config.with_retry_config(retry))
    }

    fn validate(&self, plan: &Plan, consumed: u64) -> Result<(), Error> {
        match &self.existing {
            Some(schema) => plan.validate_schema(schema)?,
            None if consumed > 0 => bail!(
                "collection {:?} does not exist, but the saved run is {consumed} rows in; start a new import",
                self.name
            ),
            None => {}
        }
        Ok(())
    }
}
