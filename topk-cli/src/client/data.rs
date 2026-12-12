use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use topk_rs::client::retry::{BackoffConfig, RetryConfig as SdkRetryConfig};
use topk_rs::{Client, ClientConfig};

use crate::client::{AccessTokenProvider, ManagementClient};
use crate::config::Config;
use crate::ProjectId;

#[derive(Clone, Copy, Debug)]
pub struct RetryConfig {
    /// Bounds the entire request, including waits between attempts.
    pub timeout: Duration,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5 * 60),
            initial_backoff: Duration::from_millis(250),
            max_backoff: BackoffConfig::default().max_backoff,
        }
    }
}

impl Config {
    pub fn retry_config(&self) -> SdkRetryConfig {
        let retry = RetryConfig::default();
        SdkRetryConfig {
            max_retries: usize::MAX,
            timeout: retry.timeout,
            backoff: BackoffConfig {
                init_backoff: retry.initial_backoff,
                max_backoff: retry.max_backoff,
                ..BackoffConfig::default()
            },
        }
    }

    pub fn data_client(&self, project_id: ProjectId, region: &str) -> Result<Client> {
        let client = ClientConfig::default()
            .with_region(region)
            .with_interceptor(Arc::new(AccessTokenProvider::new(
                ManagementClient::new(self.clone())?,
                self.clone(),
                project_id,
            )));
        Ok(Client::new(
            client
                .with_host(self.host())
                .with_https(self.https())
                .with_retry_config(self.retry_config()),
        ))
    }
}
