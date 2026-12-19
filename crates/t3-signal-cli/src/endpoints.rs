//! Production endpoints. Only the test executable substitutes loopback servers.
use std::sync::Arc;
use t3_signal_core::Change;
use t3_signal_sns::{ConfigError, SnsConfig, SnsServer, TopicProvider};
use tokio::sync::mpsc;

pub type Github = t3_signal_github::Adapter;
pub const GITHUB_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

pub fn teams() -> Result<t3_signal_teams::Config, t3_signal_teams::ConfigError> {
    t3_signal_teams::Config::from_env()
}

pub async fn sns(
    topics: Arc<dyn TopicProvider>,
    changes: mpsc::Sender<Change>,
) -> Result<SnsServer, ConfigError> {
    SnsServer::bind_from_env(SnsConfig::default(), topics, changes).await
}
