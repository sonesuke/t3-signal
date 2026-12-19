//! One connection carries one line of JSON in each direction.

use std::collections::BTreeMap;
use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use t3_signal_core::{Request, Response, Source, Subscriptions, Target, respond};

fn path() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("T3_SIGNAL_SOCKET") {
        return Ok(path.into());
    }
    env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".t3-signal.sock"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing HOME"))
}

fn configure(stream: &UnixStream) -> io::Result<()> {
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)
}

fn receive(stream: &UnixStream) -> io::Result<String> {
    // Bound allocations even when a peer never terminates its line.
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut line = String::new();
    if BufReader::new(stream).take(LIMIT).read_line(&mut line)? as u64 == LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized message",
        ));
    }
    Ok(line)
}

pub fn exchange(request: Request) -> io::Result<Response> {
    let mut stream = UnixStream::connect(path()?)?;
    configure(&stream)?;
    writeln!(stream, "{}", request.to_json().map_err(io::Error::other)?)?;
    Response::from_json(&receive(&stream)?).map_err(io::Error::other)
}

// A watch receiver can miss intermediate updates. Give each uninterrupted
// watch a distinct identity so even a quick removal and return is visible.
#[derive(Default)]
pub struct Snapshot {
    pub subscriptions: Subscriptions,
    pub github: BTreeMap<Target, Arc<()>>,
    pub teams: BTreeMap<Target, Arc<()>>,
}

impl Snapshot {
    fn replace(&mut self, subscriptions: Subscriptions) {
        for (source, active) in [
            (Source::Github, &mut self.github),
            (Source::MicrosoftTeams, &mut self.teams),
        ] {
            *active = subscriptions
                .iter()
                .filter(|r| r.source == source)
                .map(|r| {
                    (
                        r.target.clone(),
                        active.get(&r.target).cloned().unwrap_or_default(),
                    )
                })
                .collect();
        }
        self.subscriptions = subscriptions;
    }
}

type State = tokio::sync::watch::Sender<Snapshot>;

fn answer(mut stream: UnixStream, subscriptions: &State) -> io::Result<()> {
    configure(&stream)?;
    let request = Request::from_json(&receive(&stream)?).map_err(io::Error::other)?;
    let transition = respond(subscriptions.borrow().subscriptions.clone(), request);
    if transition.subscriptions != subscriptions.borrow().subscriptions {
        subscriptions.send_modify(|state| state.replace(transition.subscriptions));
    }
    writeln!(
        stream,
        "{}",
        transition.response.to_json().map_err(io::Error::other)?
    )
}

pub fn serve(subscriptions: State) -> io::Result<()> {
    let listener = UnixListener::bind(path()?)?;
    for stream in listener.incoming() {
        if answer(stream?, &subscriptions).is_err() {
            // Reject only this connection. The daemon stays silent and keeps serving.
            continue;
        }
    }
    Ok(())
}
