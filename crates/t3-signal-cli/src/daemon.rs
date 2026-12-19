//! The command socket owns subscriptions. Polling, SNS and delivery read the same
//! live set, and no network operation holds a borrow of it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::{self, Write};
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Instant;

use t3_signal_core::{Change, SourceState, Target, decide};
use t3_signal_sns::{TopicProvider, subscribed_sns_topics};
use t3_signal_t3code::{T3CodeAdapter, T3CodeConfig};
use t3_signal_teams as teams;
use tokio::runtime::Builder;
use tokio::sync::{mpsc, watch};

use super::socket;
use crate::endpoints;

#[derive(Clone)]
struct Current(watch::Receiver<socket::Snapshot>);

impl TopicProvider for Current {
    fn subscribed_topics(&self) -> Pin<Box<dyn Future<Output = BTreeSet<Target>> + Send + '_>> {
        Box::pin(async { subscribed_sns_topics(&self.0.borrow().subscriptions) })
    }
}

pub fn serve() -> io::Result<()> {
    let runtime = Builder::new_multi_thread().enable_all().build()?;
    let (subscriptions, current) = watch::channel(socket::Snapshot::default());
    runtime.block_on(start(Current(current)));
    socket::serve(subscriptions)
}

async fn start(current: Current) {
    let (changes, polled) = mpsc::channel(128);
    if let Ok(adapter) = endpoints::Github::from_env() {
        let repos = current.clone();
        let tx = changes.clone();
        tokio::task::spawn_blocking(move || github(repos, tx, adapter));
    }
    if let Ok(config) = endpoints::teams() {
        let channels = current.clone();
        let tx = changes.clone();
        tokio::task::spawn_blocking(move || poll_teams(channels, tx, config));
    }
    let (notifications, sns) = mpsc::channel(128);
    if let Ok(server) = endpoints::sns(Arc::new(current.clone()), notifications).await {
        tokio::spawn(server.serve());
    }
    tokio::spawn(deliver(current, polled, sns));
}

// Only the socket's current snapshot owns a strong reference. An old poll
// and its queued changes expire together when the last subscriber leaves.
type Polled = (Change, Weak<()>);

struct Poll {
    watch: Weak<()>,
    next: Instant,
    needs_baseline: bool,
}

impl Poll {
    fn new(watch: &Arc<()>) -> Self {
        Self {
            watch: Arc::downgrade(watch),
            next: Instant::now(),
            needs_baseline: true,
        }
    }

    fn report<E>(&mut self, result: Result<Vec<Change>, E>, changes: &mpsc::Sender<Polled>) {
        let Ok(batch) = result else {
            // A failed poll cannot establish a baseline.
            return;
        };
        if self.needs_baseline {
            self.needs_baseline = false;
            return;
        }
        self.send(batch, changes);
    }

    fn send(&self, batch: Vec<Change>, changes: &mpsc::Sender<Polled>) {
        for change in batch {
            if changes.blocking_send((change, self.watch.clone())).is_err() {
                return;
            }
        }
    }
}

fn github(
    Current(mut current): Current,
    changes: mpsc::Sender<Polled>,
    mut adapter: endpoints::Github,
) {
    // Only run() forgets repository history. poll() alone can return an empty
    // success without fetching anything when the credential is rate limited.
    let round = RefCell::new(BTreeMap::<Target, Poll>::new());
    adapter.run(
        || {
            let mut due = round.borrow_mut();
            while due.is_empty() && current.borrow().github.is_empty() {
                tokio::runtime::Handle::current()
                    .block_on(current.changed())
                    .ok()?;
            }
            if current.has_changed().is_err() {
                return None;
            }
            let active = &current.borrow_and_update().github;
            due.retain(|target, _| active.contains_key(target));
            for (target, watch) in active {
                // If removal and return happened within one round, omit the
                // repository for one round so the adapter drops its history.
                if due
                    .get(target)
                    .is_some_and(|poll| poll.watch.strong_count() == 0)
                {
                    due.remove(target);
                } else {
                    due.entry(target.clone())
                        .or_insert_with(|| Poll::new(watch));
                }
            }
            Some(due.keys().cloned().collect())
        },
        |target, result| {
            if let Some(poll) = round.borrow_mut().get_mut(target) {
                poll.report(result, &changes);
            }
        },
    );
}

fn poll_teams(Current(mut current): Current, changes: mpsc::Sender<Polled>, config: teams::Config) {
    let interval = config.poll_interval;
    let mut adapter = teams::Adapter::new(config, Arc::new(teams::SystemClock));
    let mut due = BTreeMap::<Target, Poll>::new();
    current.mark_changed();
    while let Ok(changed) = current.has_changed() {
        if changed {
            let active = &current.borrow_and_update().teams;
            due.retain(|_, poll| poll.watch.strong_count() != 0);
            for (target, watch) in active {
                due.entry(target.clone())
                    .or_insert_with(|| Poll::new(watch));
            }
        }
        let next = due.iter_mut().min_by_key(|(_, poll)| poll.next);
        let wait = match next {
            Some((target, poll)) if poll.next <= Instant::now() => {
                for outcome in adapter.poll(std::slice::from_ref(target)) {
                    match outcome.result {
                        // A new watch may still be reading the previous watch's cursor.
                        Err(_) if !poll.needs_baseline => {
                            poll.send(outcome.changes_before_failed_restart, &changes);
                        }
                        result => poll.report(result, &changes),
                    }
                }
                poll.next = Instant::now() + interval;
                continue;
            }
            Some((_, poll)) => poll.next.saturating_duration_since(Instant::now()),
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
}

async fn deliver(
    current: Current,
    mut polled: mpsc::Receiver<Polled>,
    mut sns: mpsc::Receiver<Change>,
) {
    let t3 = T3CodeConfig::from_env()
        .and_then(T3CodeAdapter::new)
        .map(Arc::new);
    // Keep retries independent without spawning an unlimited number of
    // simultaneous MCP requests when a source returns a large page.
    let mut pending = tokio::task::JoinSet::new();
    loop {
        let (change, watch) = tokio::select! {
            Some((change, watch)) = polled.recv() => (change, Some(watch)),
            Some(change) = sns.recv() => (change, None),
            else => break,
        };
        let deliveries = {
            let snapshot = current.0.borrow();
            if watch.is_some_and(|watch| watch.strong_count() == 0) {
                continue;
            }
            decide(&snapshot.subscriptions, &SourceState::Changed(change))
        };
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
