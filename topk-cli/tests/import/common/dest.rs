use std::collections::HashMap;
use std::fmt;

use topk::import::{Destination, Error, Topk};
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::proto::v1::data::{ConsistencyLevel, Document};
use topk_rs::query::{field, filter, SortOrder};

use super::Ctx;

pub struct Dest<'a> {
    ctx: &'a Ctx,
    partition: Option<&'a str>,
}

impl Ctx {
    /// The collection this test imports into.
    pub fn dest(&self) -> Dest<'_> {
        Dest {
            ctx: self,
            partition: None,
        }
    }
}

impl<'a> Dest<'a> {
    pub async fn sink(&self, destination: Destination) -> Result<Topk, Error> {
        Topk::open(
            self.ctx.remote().await.client.clone(),
            &self.ctx.collection,
            destination,
        )
        .await
    }

    pub fn partition(self, name: &'a str) -> Self {
        Self {
            partition: Some(name),
            ..self
        }
    }

    pub async fn create(&self, schema: HashMap<String, FieldSpec>) {
        self.ctx
            .remote()
            .await
            .client
            .collections()
            .create(&self.ctx.collection, schema, None)
            .await
            .unwrap();
    }

    /// Every document, in `_id` order, without the fields the server derives (`_embedding…`).
    pub async fn docs(&self) -> Vec<Document> {
        let collection = self
            .ctx
            .remote()
            .await
            .client
            .collection(&self.ctx.collection);
        match self.partition {
            Some(partition) => collection.partition(partition),
            None => collection,
        }
        .query(
            filter(field("_id").gt(""))
                .sort((field("_id"), SortOrder::Asc))
                .limit(10_000)
                .fetch(["*"]),
            None,
            Some(ConsistencyLevel::Strong),
        )
        .await
        .expect("documents")
        .into_iter()
        .map(|mut doc| {
            doc.fields
                .retain(|name, _| name == "_id" || !name.starts_with('_'));
            doc
        })
        .collect()
    }

    pub async fn ids(&self) -> Vec<String> {
        self.docs()
            .await
            .iter()
            .map(|doc| doc.id().expect("document id").to_string())
            .collect()
    }

    /// `None` when the collection does not exist.
    pub async fn schema(&self) -> Option<HashMap<String, FieldSpec>> {
        let collections = self.ctx.remote().await.client.collections();
        match collections.get(&self.ctx.collection).await {
            Ok(collection) => Some(collection.schema),
            Err(topk_rs::Error::CollectionNotFound) => None,
            Err(error) => panic!("{error}"),
        }
    }

    pub async fn delete(&self) {
        self.ctx
            .remote()
            .await
            .client
            .collections()
            .delete(&self.ctx.collection)
            .await
            .unwrap();
    }
}

/// The collection's name, as a command line names it.
impl fmt::Display for Dest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.ctx.collection)
    }
}
