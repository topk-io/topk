use std::future::Future;

use serde::{Deserialize, Serialize};
use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::control::FieldType;
use topk_rs::proto::v1::data::Document;
use topk_rs::{Client, CollectionClient, WebClient};
use tracing::{info, warn};

use crate::Scope;

use super::error::Error;
use super::plan::{Plan, Schema, Spec};
use super::source::Source;

#[derive(clap::ValueEnum, Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    #[value(name = "topk")]
    Collection,
    Web,
}

/// A destination for partitioned document batches.
pub trait Sink: Send + Sync + 'static {
    /// Checks the destination before reading the source or saving a checkpoint.
    fn validate(&self, _plan: &Plan, _scope: &Scope, _consumed: u64) -> Result<(), Error> {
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
    ) -> impl Future<Output = Result<(), topk_rs::Error>> + Send;
}

pub struct Topk {
    client: Client,
    collection: String,
    writes: WriteClient,
    existing: Option<Schema>,
}

impl Topk {
    /// Reads the destination schema without creating the collection.
    pub async fn open(
        client: Client,
        collection: &str,
        destination: Destination,
    ) -> Result<Self, Error> {
        let existing = match client.collections().get(collection).await {
            Ok(collection) => Some(collection.schema),
            Err(topk_rs::Error::CollectionNotFound) => None,
            Err(error) => return Err(error.into()),
        };
        let retry = client.config().retry_config().clone();
        let writes = Client::new(client.config().clone().with_retry_config(RetryConfig {
            max_retries: 0,
            ..retry
        }));
        let writes = match destination {
            Destination::Collection => WriteClient::Collection(writes.collection(collection)),
            Destination::Web => WriteClient::Web(writes.web()),
        };
        Ok(Self {
            client,
            collection: collection.to_string(),
            writes,
            existing,
        })
    }

    pub async fn plan(&self, source: &Source, spec: &Spec) -> Result<Plan, Error> {
        Plan::build(source, &self.collection, spec, self.existing.as_ref()).await
    }
}

impl Sink for Topk {
    fn validate(&self, plan: &Plan, scope: &Scope, consumed: u64) -> Result<(), Error> {
        ensure!(
            plan.collection == self.collection,
            "destination collection does not match the saved run"
        );
        if matches!(self.writes, WriteClient::Web(_)) {
            if plan.partition.is_some() {
                warn!("web sink ignores --partition; partitions are assigned on the server");
            }
            ensure!(
                plan.fields.get("text").is_some_and(|field| {
                    field.schema.data_type == Some(FieldType::text())
                        && field.schema.as_semantic_index().is_some()
                }),
                "web imports require a text field with a semantic index; use -f text=semantic"
            );
        }
        match &self.existing {
            Some(schema) => plan.validate_schema(schema)?,
            None if consumed > 0 => bail!(
                "collection {:?} does not exist, but the saved run is {consumed} rows in; start a new import",
                plan.collection
            ),
            None => {}
        }
        ensure!(
            self.client.config().region() == Some(scope.region.as_str()),
            "destination region does not match the saved run"
        );
        Ok(())
    }

    async fn prepare(&self, plan: &Plan) -> Result<(), Error> {
        if self.existing.is_some() {
            return Ok(());
        }
        let schema: Schema = plan
            .fields
            .iter()
            .map(|(name, field)| (name.clone(), field.schema.clone()))
            .collect();
        info!(collection = %plan.collection, "creating collection");
        match self
            .client
            .collections()
            .create(&plan.collection, schema, None)
            .await
        {
            Ok(_) => Ok(()),
            Err(topk_rs::Error::CollectionAlreadyExists) => {
                let existing = self.client.collections().get(&plan.collection).await?;
                plan.validate_schema(&existing.schema)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn write(
        &self,
        partition: Option<&str>,
        docs: Vec<Document>,
    ) -> Result<(), topk_rs::Error> {
        match &self.writes {
            WriteClient::Collection(collection) => {
                let collection = match partition {
                    Some(partition) => collection.clone().partition(partition),
                    None => collection.clone(),
                };
                collection.upsert(docs).await.map(|_| ())
            }
            WriteClient::Web(web) => web.ingest(docs).await,
        }
    }
}

enum WriteClient {
    Collection(CollectionClient),
    Web(WebClient),
}
