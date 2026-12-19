//! Amazon SQS JSON transport. The queue URL travels in the signed body.

use reqwest::{Client, ClientBuilder, Response, redirect::Policy};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use t3_signal_core::UtcTimestamp;

use crate::{ConfigError, QueueError, SnsConfig, sigv4};

pub const MAX_BODY: usize = 1_048_576;
// Allow JSON escaping of every byte plus the SQS response metadata.
const MAX_RESPONSE: usize = 6 * MAX_BODY + 64 * 1024;
pub const VISIBILITY: Duration = Duration::from_secs(90);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Receipt {
    pub message_id: String,
    pub receipt_handle: String,
    pub body: String,
}

#[derive(Deserialize)]
struct Received {
    #[serde(default, rename = "Messages")]
    messages: Vec<Receipt>,
}

pub struct Queue {
    config: SnsConfig,
    client: Client,
}

impl Queue {
    pub fn new(config: SnsConfig, builder: ClientBuilder) -> Result<Self, ConfigError> {
        let client = builder
            .https_only(true)
            .redirect(Policy::none())
            .build()
            .map_err(|err| ConfigError::HttpClientInit(err.to_string()))?;
        Ok(Self { config, client })
    }

    async fn post(
        &self,
        target: &str,
        body: String,
        now: UtcTimestamp,
        timeout: Duration,
    ) -> Result<Response, QueueError> {
        let signature = sigv4::sign(&self.config, target, &body, now);
        let mut endpoint = self.config.queue_url.clone();
        endpoint.set_path("/");
        let mut request = self
            .client
            .post(endpoint)
            .timeout(timeout)
            .header("content-type", sigv4::CONTENT_TYPE)
            .header("x-amz-date", signature.timestamp)
            .header("x-amz-target", target)
            .header("authorization", signature.authorization)
            .body(body);
        if let Some(token) = &self.config.token {
            request = request.header("x-amz-security-token", token);
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            return Err(QueueError::Status(response.status()));
        }
        Ok(response)
    }

    pub async fn receive(&self, now: UtcTimestamp) -> Result<Option<Receipt>, QueueError> {
        let body = json!({
            "QueueUrl": self.config.queue_url.as_str(),
            "WaitTimeSeconds": 20,
            "MaxNumberOfMessages": 1,
            "VisibilityTimeout": VISIBILITY.as_secs(),
        });
        let mut response = self
            .post(
                "AmazonSQS.ReceiveMessage",
                body.to_string(),
                now,
                Duration::from_secs(30),
            )
            .await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE {
                return Err(QueueError::InvalidResponse);
            }
            bytes.extend_from_slice(&chunk);
        }
        let Received { mut messages } =
            serde_json::from_slice(&bytes).map_err(|_| QueueError::InvalidResponse)?;
        let receipt = messages.pop();
        if !messages.is_empty()
            || receipt
                .as_ref()
                .is_some_and(|r| r.receipt_handle.is_empty() || r.message_id.is_empty())
        {
            return Err(QueueError::InvalidResponse);
        }
        Ok(receipt)
    }

    pub async fn delete(&self, handle: &str, now: UtcTimestamp) -> Result<(), QueueError> {
        let body = json!({
            "QueueUrl": self.config.queue_url.as_str(),
            "ReceiptHandle": handle,
        });
        self.post(
            "AmazonSQS.DeleteMessage",
            body.to_string(),
            now,
            Duration::from_secs(10),
        )
        .await?;
        Ok(())
    }
}
