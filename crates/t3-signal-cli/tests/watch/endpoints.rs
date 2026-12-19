//! Loopback sources for the process tests.
//! The adapter still verifies a real signature on every delivery.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::Url;
use t3_signal_core::{Change, Target};
use t3_signal_sns::{
    ConfigError, FixedClock, SnsAdapter, SnsConfig, SnsError, SnsHttpClient, TopicProvider,
};
use tokio::sync::mpsc;

pub fn teams() -> Result<t3_signal_teams::Config, t3_signal_teams::ConfigError> {
    let mut config = t3_signal_teams::Config::from_env()?;
    config.graph_base_url = std::env::var("T3_SIGNAL_TEST_GRAPH").unwrap();
    config.login_base_url = config.graph_base_url.clone();
    config.poll_interval = Duration::from_millis(100);
    Ok(config)
}

struct Certificates(String);

impl SnsHttpClient for Certificates {
    fn fetch_signing_cert<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SnsError>> + Send + 'a>> {
        Box::pin(async move {
            assert_eq!(url.as_str(), super::sns::CERT_URL);
            let response = reqwest::get(format!("{}{}", self.0, url.path()))
                .await
                .unwrap();
            Ok(response.bytes().await.unwrap().to_vec())
        })
    }

    fn confirm_subscription<'a>(
        &'a self,
        _: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<(), SnsError>> + Send + 'a>> {
        panic!("test sends only notifications")
    }
}

pub fn sns(
    topics: Arc<dyn TopicProvider>,
    changes: mpsc::Sender<Change>,
) -> Result<SnsAdapter, ConfigError> {
    let addr = std::env::var("T3_SIGNAL_TEST_SQS_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    let cert = STANDARD
        .decode(std::env::var("T3_SIGNAL_TEST_SQS_CERT").unwrap())
        .unwrap();
    SnsAdapter::with_parts(
        SnsConfig::from_env()?,
        super::queue::client(addr, &cert),
        topics,
        Arc::new(Certificates(std::env::var("T3_SIGNAL_TEST_SNS").unwrap())),
        Arc::new(FixedClock(super::sns::now_timestamp())),
        changes,
    )
}

// The GitHub adapter fixes its HTTPS origin and its clock. Use its actual
// event detector with a loopback transport here. The production binary also
// exercises the real adapter against a failing CONNECT in req_watch_02.
#[path = "../../../t3-signal-github/src/detection.rs"]
mod detection;

pub const GITHUB_INTERVAL: Duration = Duration::from_millis(100);

pub struct Github {
    base: String,
    histories: std::collections::BTreeMap<Target, detection::History>,
}

impl Github {
    pub fn from_env() -> Result<Self, std::env::VarError> {
        Ok(Self {
            base: std::env::var("T3_SIGNAL_TEST_GITHUB")?,
            histories: Default::default(),
        })
    }

    pub fn run(
        &mut self,
        mut targets: impl FnMut() -> Option<Vec<Target>>,
        mut report: impl FnMut(&Target, Result<Vec<Change>, Box<dyn std::error::Error>>),
    ) {
        while let Some(round) = targets() {
            self.histories.retain(|target, _| round.contains(target));
            for target in round {
                report(&target, self.poll(&target));
            }
            std::thread::sleep(GITHUB_INTERVAL);
        }
    }

    fn poll(&mut self, target: &Target) -> Result<Vec<Change>, Box<dyn std::error::Error>> {
        let url = format!("{}/repos/{target}/events", self.base);
        let body = ureq::get(url).call()?.body_mut().read_to_string()?;
        let events = detection::Response::Events(serde_json::from_str(&body)?);
        Ok(self.histories.entry(target.clone()).or_default().detect(
            target,
            events,
            None,
            super::sns::now_timestamp(),
        )?)
    }
}
