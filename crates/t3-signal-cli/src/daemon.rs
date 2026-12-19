//! The command socket owns subscriptions. Polling, SNS and delivery read the same
//! live set, and no network operation holds a borrow of it.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::{self, Write};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use t3_signal_core::{Change, Source, SourceState, Subscriptions, Target, decide};
use t3_signal_sns::{TopicProvider, subscribed_sns_topics};
use t3_signal_t3code::{T3CodeAdapter, T3CodeConfig};
use t3_signal_teams as teams;
use tokio::runtime::Builder;
use tokio::sync::{mpsc, watch};

use super::socket;
use crate::endpoints;

#[derive(Clone)]
struct Current(watch::Receiver<Subscriptions>);

impl TopicProvider for Current {
    fn subscribed_topics(&self) -> Pin<Box<dyn Future<Output = BTreeSet<Target>> + Send + '_>> {
        Box::pin(async { subscribed_sns_topics(&self.0.borrow()) })
    }
}

pub fn serve() -> io::Result<()> {
    let runtime = Builder::new_multi_thread().enable_all().build()?;
    let (subscriptions, current) = watch::channel(Subscriptions::new());
    runtime.block_on(start(Current(current)));
    socket::serve(subscriptions)
}

async fn start(current: Current) {
    let (changes, receiver) = mpsc::channel(128);
    if let Ok(mut adapter) = endpoints::Github::from_env() {
        // One adapter holds the rate limit for the whole credential.
        poll(
            current.clone(),
            changes.clone(),
            Source::Github,
            endpoints::GITHUB_INTERVAL,
            move |target| adapter.poll(target),
        );
    }
    if let Ok(config) = endpoints::teams() {
        let interval = config.poll_interval;
        let mut adapter = teams::Adapter::new(config, Arc::new(teams::SystemClock));
        poll(
            current.clone(),
            changes.clone(),
            Source::MicrosoftTeams,
            interval,
            move |target| {
                adapter
                    .poll(std::slice::from_ref(target))
                    .into_iter()
                    .next()
                    .map_or_else(|| Ok(Vec::new()), |outcome| outcome.result)
            },
        );
    }
    if let Ok(server) = endpoints::sns(Arc::new(current.clone()), changes).await {
        tokio::spawn(server.serve());
    }
    tokio::spawn(deliver(current, receiver));
}

// Each blocking source runs independently. Re-read membership before each
// target, including after a slow request. A new target need not wait for the
// next daily Teams round, and adding a thread never accelerates an old target.
fn poll<E>(
    Current(mut current): Current,
    changes: mpsc::Sender<Change>,
    source: Source,
    interval: Duration,
    mut fetch: impl FnMut(&Target) -> Result<Vec<Change>, E> + Send + 'static,
) {
    tokio::task::spawn_blocking(move || {
        let mut due = BTreeMap::new();
        current.mark_changed();
        while let Ok(changed) = current.has_changed() {
            if changed {
                let targets: BTreeSet<_> = current
                    .borrow_and_update()
                    .iter()
                    .filter(|r| r.source == source)
                    .map(|r| r.target.clone())
                    .collect();
                due.retain(|target, _| targets.contains(target));
                for target in targets {
                    due.entry(target).or_insert_with(Instant::now);
                }
            }
            let next = due.iter_mut().min_by_key(|(_, at)| **at);
            let wait = match next {
                Some((target, at)) if *at <= Instant::now() => {
                    let result = fetch(target);
                    *at = Instant::now() + interval;
                    let Ok(batch) = result else {
                        // Leave this target for its next poll and continue with the others.
                        continue;
                    };
                    for change in batch {
                        if changes.blocking_send(change).is_err() {
                            return;
                        }
                    }
                    continue;
                }
                Some((_, at)) => at.saturating_duration_since(Instant::now()),
                None => interval,
            };
            let wake = tokio::runtime::Handle::current()
                .block_on(async { tokio::time::timeout(wait, current.changed()).await });
            match wake {
                Ok(Err(_)) => return,
                Ok(Ok(())) => current.mark_changed(),
                Err(_) => continue,
            }
        }
    });
}

async fn deliver(current: Current, mut receiver: mpsc::Receiver<Change>) {
    let t3 = T3CodeConfig::from_env()
        .and_then(T3CodeAdapter::new)
        .map(Arc::new);
    // Keep retries independent without spawning an unlimited number of
    // simultaneous MCP requests when a source returns a large page.
    let mut pending = tokio::task::JoinSet::new();
    while let Some(change) = receiver.recv().await {
        let deliveries = decide(&current.0.borrow(), &SourceState::Changed(change));
        for delivery in deliveries {
            match &t3 {
                Ok(adapter) => {
                    let adapter = adapter.clone();
                    if pending.len() >= 32 {
                        pending.join_next().await;
                    }
                    pending.spawn(async move {
                        // The adapter owns retries and the failure line.
                        adapter.deliver(&delivery, &mut io::stderr()).await
                    });
                }
                Err(_) => {
                    // Invalid MCP configuration is permanent. No request can be made.
                    if writeln!(io::stderr().lock(), "{}", delivery.failure()).is_err() {
                        // A closed stderr must not stop other deliveries.
                        continue;
                    }
                }
            }
        }
    }
    while pending.join_next().await.is_some() {}
}
