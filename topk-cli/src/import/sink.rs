use std::future::Future;

use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::data::Document;
use topk_rs::{Client, CollectionClient};
use tracing::info;

use crate::Scope;

use super::error::Error;
use super::plan::{Plan, Schema};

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
    upserts: CollectionClient,
    existing: Option<Schema>,
}

impl Topk {
    pub fn new(client: Client, collection: &str, existing: Option<Schema>) -> Self {
        let retry = client.config().retry_config().clone();
        let upserts = Client::new(client.config().clone().with_retry_config(RetryConfig {
            max_retries: 0,
            ..retry
        }))
        .collection(collection);
        Self {
            client,
            upserts,
            existing,
        }
    }
}

impl Sink for Topk {
    fn validate(&self, plan: &Plan, scope: &Scope, consumed: u64) -> Result<(), Error> {
        match &self.existing {
            Some(schema) => plan.validate_schema(schema)?,
            None if consumed > 0 => return Err(Error::InvalidArgument(format!(
                "collection {:?} does not exist, but the saved run is {consumed} rows in; start a new import",
                plan.collection
            ))),
            None => {}
        }
        if self.client.config().region() != Some(scope.region.as_str()) {
            return Err(Error::InvalidArgument(
                "destination region does not match the saved run".into(),
            ));
        }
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
        let collection = match partition {
            Some(partition) => self.upserts.clone().partition(partition),
            None => self.upserts.clone(),
        };
        collection.upsert(docs).await.map(|_| ())
    }
}
