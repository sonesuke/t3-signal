//! Production endpoints. Only the test executable substitutes loopback servers.
use std::sync::Arc;
use t3_signal_core::Change;
use t3_signal_sns::{ConfigError, SnsAdapter, TopicProvider};
use tokio::sync::mpsc;

pub type Github = t3_signal_github::Adapter;

pub fn teams() -> Result<t3_signal_teams::Config, t3_signal_teams::ConfigError> {
    t3_signal_teams::Config::from_env()
}

pub fn sns(
    topics: Arc<dyn TopicProvider>,
    changes: mpsc::Sender<Change>,
) -> Result<SnsAdapter, ConfigError> {
    SnsAdapter::from_env(topics, changes)
}
