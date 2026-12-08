use std::sync::Arc;

use tokio::sync::OnceCell;
use tonic::transport::Channel;

use super::config::ClientConfig;
use super::retry::call_with_retry;
use crate::proto::v1::data::Document;
use crate::proto::v1::web::{
    web_search_client::WebSearchClient, web_write_client::WebWriteClient, IngestRequest,
    SearchRequest,
};
use crate::{create_client, Error};

#[derive(Clone)]
pub struct WebClient {
    config: ClientConfig,
    channel: Arc<OnceCell<Channel>>,
}

impl WebClient {
    pub fn new(config: ClientConfig, channel: Arc<OnceCell<Channel>>) -> Self {
        Self { config, channel }
    }

    /// Returns once all partitions committed; on error some may be, and a retry re-embeds all.
    pub async fn ingest(&self, docs: Vec<Document>) -> Result<(), Error> {
        let client = create_client!(WebWriteClient, self.channel, self.config).await?;
        let request = IngestRequest { docs };

        call_with_retry(self.config.retry_config(), || {
            let mut client = client.clone();
            let request = request.clone();
            async move { client.ingest(request).await.map_err(Error::from) }
        })
        .await?;

        Ok(())
    }

    /// Returns one list of documents per query, in query order.
    pub async fn search(&self, queries: Vec<String>, k: u32) -> Result<Vec<Vec<Document>>, Error> {
        let client = create_client!(WebSearchClient, self.channel, self.config).await?;
        let request = SearchRequest { queries, k };

        let response = call_with_retry(self.config.retry_config(), || {
            let mut client = client.clone();
            let request = request.clone();
            async move { client.search(request).await.map_err(Error::from) }
        })
        .await?;

        Ok(response
            .into_inner()
            .results
            .into_iter()
            .map(|r| r.results)
            .collect())
    }
}
