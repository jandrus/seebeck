use async_trait::async_trait;
use reqwest::Client;
use seebeck_protocol::NodeSnapshot;
use std::time::{Duration, Instant};

use crate::net::describe_error;

#[derive(Debug, Clone)]
pub struct FetchResult {
    pub snapshot: NodeSnapshot,
    pub latency_ms: u64,
}

#[async_trait]
pub trait NodeFetcher: Send + Sync {
    /// Reads one node. The error text must not contain the URL.
    async fn fetch(&self, base_url: &str) -> Result<FetchResult, String>;
}

pub struct HttpNodeFetcher {
    client: Client,
}

impl HttpNodeFetcher {
    pub fn new(timeout_ms: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_millis(timeout_ms))
            .build()
            .expect("reqwest client builder");
        Self { client }
    }
}

#[async_trait]
impl NodeFetcher for HttpNodeFetcher {
    async fn fetch(&self, base_url: &str) -> Result<FetchResult, String> {
        let url = format!("{}/api/v1/telemetry", base_url.trim_end_matches('/'));
        let start = Instant::now();
        let resp = self.client.get(&url).send().await.map_err(describe_error)?;
        match resp.status() {
            s if s.is_success() => {}
            reqwest::StatusCode::FORBIDDEN => {
                return Err("the node refused this monitor (check allow_from on the node)".into());
            }
            s => return Err(format!("the node answered HTTP {s}")),
        }
        let snapshot: NodeSnapshot = resp.json().await.map_err(|e| {
            format!(
                "the node sent telemetry that cannot be read: {}",
                describe_error(e)
            )
        })?;
        Ok(FetchResult {
            snapshot,
            latency_ms: start.elapsed().as_millis() as u64,
        })
    }
}
