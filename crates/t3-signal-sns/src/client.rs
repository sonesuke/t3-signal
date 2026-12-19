//! Outbound HTTPS client used by the AWS SNS I/O adapter to fetch signing certificates
//! (`SigningCertURL`, `REQ-SNS-01`) and confirm subscriptions (`SubscribeURL`, `REQ-SNS-03`).
//!
//! No AWS API actions (`Subscribe`, `ConfirmSubscription`, `Unsubscribe`) are called by this
//! adapter, so `REQ-SNS-06` holds without any AWS SigV4 request to sign.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::redirect::Policy;
use url::Url;

use crate::config::MAX_CERT_PEM_BYTES;
use crate::error::{ConfigError, SnsError};

/// Outbound HTTP operations performed by the AWS SNS I/O adapter.
///
/// The adapter always validates `url` with [`crate::detect::validate_signing_cert_url`] or
/// [`crate::detect::validate_subscribe_url`] before calling either method.
pub trait SnsHttpClient: Send + Sync {
    /// Fetches the X.509 PEM certificate bytes from a validated `SigningCertURL` (`REQ-SNS-01`).
    fn fetch_signing_cert<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SnsError>> + Send + 'a>>;

    /// Performs an HTTP GET to a validated `SubscribeURL` to confirm a subscription
    /// (`REQ-SNS-03`).
    fn confirm_subscription<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<(), SnsError>> + Send + 'a>>;
}

/// Production [`SnsHttpClient`] backed by `reqwest` over `rustls`.
///
/// Redirects are disabled (`Policy::none()`) and `https_only(true)` is enabled so requests can
/// only reach the validated Amazon SNS HTTPS host.
#[derive(Debug, Clone)]
pub struct ReqwestSnsClient {
    client: reqwest::Client,
    max_cert_bytes: usize,
}

impl ReqwestSnsClient {
    /// Builds a new HTTPS client with the given per-request timeout.
    ///
    /// # Errors
    ///
    /// [`ConfigError::HttpClientInit`] if the TLS/HTTP client cannot be constructed.
    pub fn new(timeout: Duration) -> Result<Self, ConfigError> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|err| ConfigError::HttpClientInit(err.to_string()))?;
        Ok(Self {
            client,
            max_cert_bytes: MAX_CERT_PEM_BYTES,
        })
    }
}

impl SnsHttpClient for ReqwestSnsClient {
    fn fetch_signing_cert<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SnsError>> + Send + 'a>> {
        Box::pin(async move {
            let mut response = self.client.get(url.clone()).send().await.map_err(|err| {
                SnsError::CertFetchFailed {
                    url: url.to_string(),
                    reason: err.to_string(),
                }
            })?;

            if !response.status().is_success() {
                return Err(SnsError::CertFetchFailed {
                    url: url.to_string(),
                    reason: format!("unexpected HTTP status {}", response.status().as_u16()),
                });
            }

            let mut pem = Vec::new();
            while let Some(chunk) =
                response
                    .chunk()
                    .await
                    .map_err(|err| SnsError::CertFetchFailed {
                        url: url.to_string(),
                        reason: err.to_string(),
                    })?
            {
                if pem.len().saturating_add(chunk.len()) > self.max_cert_bytes {
                    return Err(SnsError::CertFetchFailed {
                        url: url.to_string(),
                        reason: format!(
                            "certificate body exceeds maximum size of {} bytes",
                            self.max_cert_bytes
                        ),
                    });
                }
                pem.extend_from_slice(&chunk);
            }
            Ok(pem)
        })
    }

    fn confirm_subscription<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<(), SnsError>> + Send + 'a>> {
        Box::pin(async move {
            let response = self.client.get(url.clone()).send().await.map_err(|err| {
                SnsError::ConfirmationFailed {
                    url: url.to_string(),
                    reason: err.to_string(),
                }
            })?;

            if !response.status().is_success() {
                return Err(SnsError::ConfirmationFailed {
                    url: url.to_string(),
                    reason: format!("unexpected HTTP status {}", response.status().as_u16()),
                });
            }

            Ok(())
        })
    }
}
