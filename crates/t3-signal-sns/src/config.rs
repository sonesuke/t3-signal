//! Environment boundary for a single standard queue.

use std::env;
use url::Url;

use crate::error::ConfigError;

pub const QUEUE_URL_ENV: &str = "T3_SIGNAL_SQS_QUEUE_URL";
pub const MAX_CERT_PEM_BYTES: usize = 64 * 1024;

// Deliberately omit Debug so diagnostics cannot print AWS credentials.
pub struct SnsConfig {
    pub(crate) queue_url: Url,
    pub(crate) region: String,
    pub(crate) access_key: String,
    pub(crate) secret_key: String,
    pub(crate) token: Option<String>,
}

impl SnsConfig {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| env::var(key))
    }

    pub fn from_lookup(
        get: impl Fn(&str) -> Result<String, env::VarError>,
    ) -> Result<Self, ConfigError> {
        let optional = |key: &'static str| match get(key) {
            Ok(value) => Ok(Some(value.trim().to_owned()).filter(|s| !s.is_empty())),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => Err(ConfigError::Invalid(key)),
        };
        let required = |key| optional(key)?.ok_or(ConfigError::Missing(key));
        let queue_url = Url::parse(&required(QUEUE_URL_ENV)?)
            .map_err(|_| ConfigError::Invalid(QUEUE_URL_ENV))?;
        if queue_url.scheme() != "https"
            || !queue_url.username().is_empty()
            || queue_url.password().is_some()
            || queue_url.query().is_some()
            || queue_url.fragment().is_some()
            || queue_url.path().trim_matches('/').is_empty()
        {
            return Err(ConfigError::Invalid(QUEUE_URL_ENV));
        }
        let region = match optional("AWS_REGION")? {
            Some(region) => region,
            None => required("AWS_DEFAULT_REGION")?,
        };
        Ok(Self {
            queue_url,
            region,
            access_key: required("AWS_ACCESS_KEY_ID")?,
            secret_key: required("AWS_SECRET_ACCESS_KEY")?,
            token: optional("AWS_SESSION_TOKEN")?,
        })
    }
}
