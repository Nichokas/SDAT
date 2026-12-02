//! Follows one of TIDAL's change event streams. Every event only means
//! "read the state again", so the event format does not matter.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Cmd;
use crate::api::send;

/// Each connection is cut after this long and reopened, so a dead one is
/// noticed (the server sends a keepalive about every 15 s). It also bounds
/// how long a stopped follower blocked in a read lives on: a blocking
/// request cannot be interrupted.
const CONNECTION: Duration = Duration::from_mins(1);
const MAX_BACKOFF: Duration = Duration::from_mins(1);

/// A stream thread; it ends within one keepalive after [`Self::stop`] or drop.
#[derive(Debug)]
pub(super) struct Follower {
    pub url: String,
    stop: Arc<AtomicBool>,
    /// Not connected (also before the first connection, and for good when
    /// the thread could not start), so the worker polls instead.
    down: Arc<AtomicBool>,
    /// The thread gave up for good (no client or account changed): replace this follower.
    dead: Arc<AtomicBool>,
}

impl Follower {
    pub(super) fn spawn(url: String, account: String, tx: Sender<Cmd>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let down = Arc::new(AtomicBool::new(true));
        let dead = Arc::new(AtomicBool::new(false));
        let (u, s, d, x) = (url.clone(), Arc::clone(&stop), Arc::clone(&down), Arc::clone(&dead));
        let spawned = std::thread::Builder::new().name("handoff-follow".into()).spawn(move || run(&u, &account, &tx, &s, &d, &x));
        if let Err(e) = spawned {
            log::warn!("handoff: no stream thread error={e}");
            dead.store(true, Ordering::Relaxed);
        }
        Self { url, stop, down, dead }
    }

    pub(super) fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Relaxed)
    }

    pub(super) fn is_down(&self) -> bool {
        self.down.load(Ordering::Relaxed)
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The user token goes only to TIDAL hosts over TLS.
fn trusted(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| h == "tidal.com" || h.ends_with(".tidal.com")))
}

#[derive(Debug, PartialEq, Eq)]
enum Bearer {
    Token(String),
    AccountChanged,
    Failed(String),
}

/// Fetches the user token and confirms the owning account is still signed in,
/// so a token from a replacement account is never sent to this stream.
fn account_bearer(
    account: &str,
    fetch_token: impl FnOnce() -> crate::error::CoreResult<String>,
    current_user: impl FnOnce() -> String,
) -> Bearer {
    let token = match fetch_token() {
        Ok(t) => t,
        Err(e) => {
            return if current_user() == account {
                Bearer::Failed(e.to_string())
            } else {
                Bearer::AccountChanged
            };
        }
    };
    if current_user() != account {
        return Bearer::AccountChanged;
    }
    Bearer::Token(token)
}

fn run(url: &str, account: &str, tx: &Sender<Cmd>, stop: &AtomicBool, down: &AtomicBool, dead: &AtomicBool) {
    if !trusted(url) {
        log::warn!("handoff: not following an event stream outside TIDAL url={url}");
        return;
    }
    // A server compressing the stream could hold events back until its buffer fills.
    let client = match crate::http::client_builder().timeout(CONNECTION).no_gzip().build() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("handoff: no stream client error={e}");
            // Tried again by a new follower on the next state read.
            dead.store(true, Ordering::Relaxed);
            return;
        }
    };
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Ordering::Relaxed) {
        let opened = Instant::now();
        let resp = match account_bearer(account, || crate::api::user_bearer_for(account), || crate::auth::tokens().user_id()) {
            Bearer::Token(t) => send(client.get(url).bearer_auth(t).header("Accept", "text/event-stream")).map_err(|e| e.to_string()),
            Bearer::AccountChanged => {
                down.store(true, Ordering::Relaxed);
                dead.store(true, Ordering::Relaxed);
                return;
            }
            Bearer::Failed(e) => Err(e),
        };
        match resp {
            Ok(r) if r.status().is_success() => {
                down.store(false, Ordering::Relaxed);
                // Changes made while this stream was closed.
                if tx.send(Cmd::Changed).is_err() {
                    return;
                }
                for line in BufReader::new(r).lines() {
                    let Ok(line) = line else { break };
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if line.starts_with("data:") && !line.contains("SUBSCRIBE_SUCCESS") && tx.send(Cmd::Changed).is_err() {
                        return;
                    }
                }
            }
            Ok(r) => log::info!("handoff: stream refused status={}", r.status()),
            Err(e) => log::info!("handoff: stream failed error={e}"),
        }
        down.store(true, Ordering::Relaxed);
        if opened.elapsed() > Duration::from_secs(10) {
            backoff = Duration::from_secs(1);
            continue;
        }
        let until = Instant::now() + backoff;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(500));
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

#[cfg(test)]
mod tests {
    use super::{Bearer, account_bearer};
    use crate::error::CoreError;

    #[test]
    fn follows_tidal_streams_only() {
        assert!(super::trusted("https://pulsar.tidal.com/userPlaybackStates/x"));
        assert!(!super::trusted("http://pulsar.tidal.com/x"));
        assert!(!super::trusted("https://pulsar.tidal.com.evil.example/x"));
        assert!(!super::trusted("https://eviltidal.com/x"));
    }

    #[test]
    fn account_bearer_rejects_mismatched_account() {
        assert_eq!(account_bearer("user-a", || Ok("tok-a".into()), || "user-a".into()), Bearer::Token("tok-a".into()));
        assert_eq!(account_bearer("user-a", || Ok("tok-b".into()), || "user-b".into()), Bearer::AccountChanged);
        assert_eq!(account_bearer("user-a", || Err(CoreError::NotSignedIn), String::new), Bearer::AccountChanged);
        assert!(matches!(
            account_bearer("user-a", || Err(CoreError::Network("timeout".into())), || "user-a".into()),
            Bearer::Failed(_)
        ));
    }

    #[test]
    fn run_marks_follower_dead_and_down_when_account_changes() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let down = std::sync::atomic::AtomicBool::new(false);
        let dead = std::sync::atomic::AtomicBool::new(false);
        super::run("https://pulsar.tidal.com/userPlaybackStates/x", "user-a", &tx, &stop, &down, &dead);
        assert!(down.load(std::sync::atomic::Ordering::Relaxed));
        assert!(dead.load(std::sync::atomic::Ordering::Relaxed));
    }
}
