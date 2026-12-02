//! Continue playback on another device, through TIDAL's own per-account
//! playback state (no SDAT server, no pairing, any network).
//!
//! Every install is a player of the account. Only the active player writes
//! the queue, the current item, the position and the status; the others
//! read them. Starting to play makes a device the active player, which
//! tells the previous one to pause.

mod follow;
mod mirror;
mod wire;
mod worker;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::error::{CoreError, CoreResult as Result};
use crate::model::Track;
use worker::Worker;

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_THREAD: &str = "handoff";

/// Another player of the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum QueueSource {
    #[default]
    Fixed,
    Discover,
}

/// What another device plays, or played last.
#[derive(Debug, Clone)]
pub struct Elsewhere {
    pub device: Device,
    pub track: Track,
    /// Position at `updated_at_ms`.
    pub position_ms: i64,
    pub playing: bool,
    /// Unix ms of the last position write.
    pub updated_at_ms: i64,
}

/// The local player, as the app sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalPlayback {
    /// Track id; `None` when nothing is loaded.
    pub current: Option<String>,
    /// Track ids after the current one, in play order (play-next first).
    pub future: Vec<String>,
    /// Track ids repeat all plays again after the last of `future`, in that
    /// order: the part of the list before the current track.
    pub past: Vec<String>,
    /// The queue is Discover's endless shuffle.
    pub discover: bool,
    pub position_ms: i64,
    pub playing: bool,
    pub repeat: Repeat,
}

impl LocalPlayback {
    fn queue_source(&self) -> QueueSource {
        if self.discover { QueueSource::Discover } else { QueueSource::Fixed }
    }

    /// The repeat mode written to the queue. Discover never ends, and TIDAL
    /// would hand its played tracks on as the ones to repeat.
    fn queue_repeat(&self) -> Repeat {
        if self.discover && self.repeat == Repeat::All { Repeat::Off } else { self.repeat }
    }
}

/// Playback taken over from another device: the current track only, so it
/// starts sooner. What follows it comes after, as [`HandoffEvent::Upcoming`].
#[derive(Debug, Clone)]
pub struct Resume {
    pub from: Device,
    pub current: Track,
    pub position_ms: i64,
    pub repeat: Repeat,
    /// The queue is Discover's endless shuffle: go on with this device's own
    /// once it runs out.
    pub discover: bool,
}

/// The tracks after a resumed one.
#[derive(Debug, Clone)]
pub struct Upcoming {
    /// Track id of the resumed track they follow.
    pub current: String,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone)]
pub enum HandoffEvent {
    /// The other players of the account.
    Devices(Vec<Device>),
    /// What another device plays or last played. `None` hides the banner.
    Elsewhere(Option<Elsewhere>),
    /// Another device sent its playback here: load and play it.
    Arrived(Resume),
    /// Another device became the active player: pause here.
    MovedTo(Device),
    /// What follows the track of the last [`HandoffEvent::Arrived`] or
    /// [`Handoff::continue_here`], read after it. Append it while that track
    /// is still the current one. Without tracks when nothing follows it or
    /// that could not be read: the app need not wait for them.
    Upcoming(Upcoming),
}

/// Called on the handoff's own thread: hand events on, don't block on them.
/// [`Handoff::send_to`] and [`Handoff::continue_here`] fail when called from it.
pub trait HandoffListener: Send + Sync {
    fn on_event(&self, ev: HandoffEvent);
}

fn uuid_v4() -> String {
    let b = rand::random::<u128>() & !(0xf000 << 64) & !(0xc << 60) | (0x4000 << 64) | (0x8 << 60);
    let h = format!("{b:032x}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// A random installation key (UUID v4) for the app to keep in its settings.
pub fn new_installation_key() -> String {
    uuid_v4()
}

enum Cmd {
    /// With the time it was reported, which a playing position counts from.
    Report(LocalPlayback, Instant),
    Changed,
    /// The caller gives up at the deadline: nothing changes hands after it.
    SendTo(String, Instant, Sender<Result<()>>),
    ContinueHere(Instant, Sender<Result<Resume>>),
    /// With the access token at the time of the stop, for the detach.
    Stop(Option<String>),
}

/// Workers told to stop that have not detached yet.
static STOPPING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

fn stopping_done() {
    *STOPPING.0.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
    STOPPING.1.notify_all();
}

/// Live instances per installation id: the attachment is shared, so only the
/// last instance to stop detaches it.
static LIVE: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());

/// Held around every attach and detach, so a stopping instance's detach and a
/// new instance's attach of the same installation can't interleave.
static ATTACHING: Mutex<()> = Mutex::new(());

/// One more live instance of installation `id`.
fn attached(id: &str) {
    let mut l = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    match l.iter_mut().find(|(i, _)| i == id) {
        Some((_, n)) => *n += 1,
        None => l.push((id.to_string(), 1)),
    }
}

/// One live instance of `id` fewer; `true` if it was the last.
fn released(id: &str) -> bool {
    let mut l = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(k) = l.iter().position(|(i, _)| i == id) else { return true };
    l[k].1 -= 1;
    let last = l[k].1 == 0;
    if last {
        l.remove(k);
    }
    last
}

/// Waits up to `timeout` until every stopped [`Handoff`] has detached
/// (before quitting); `false` on timeout.
pub fn wait_detached(timeout: Duration) -> bool {
    let n = STOPPING.0.lock().unwrap_or_else(PoisonError::into_inner);
    let (n, _) = STOPPING.1.wait_timeout_while(n, timeout, |n| *n > 0).unwrap_or_else(PoisonError::into_inner);
    *n == 0
}

/// This device as a player of the account. Dropping it detaches.
pub struct Handoff {
    tx: Sender<Cmd>,
    devices: Arc<Mutex<Vec<Device>>>,
    stopped: AtomicBool,
    /// The user this instance was started for: the detach token must be theirs.
    account: String,
}

impl std::fmt::Debug for Handoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handoff").finish_non_exhaustive()
    }
}

impl Handoff {
    /// Registers this install (idempotent), attaches it and follows the
    /// account's state. Blocking. `installation_key` comes from
    /// [`new_installation_key`], kept by the app.
    pub fn start(installation_key: &str, device_name: &str, listener: Arc<dyn HandoffListener>) -> Result<Self> {
        let account = crate::auth::tokens().user_id();
        // Registration and attach go out for the account signed in now, and no other.
        wire::bind_to(account.clone());
        let started = Self::start_bound(account, installation_key, device_name, listener);
        wire::unbind();
        started
    }

    fn start_bound(account: String, installation_key: &str, device_name: &str, listener: Arc<dyn HandoffListener>) -> Result<Self> {
        // A previous instance's late detach would undo this attach.
        if !wait_detached(Duration::from_secs(5)) {
            return Err(CoreError::Network("an earlier handoff is still detaching".into()));
        }
        let me = wire::register(installation_key, device_name)?;
        // To detach with this account if another one signs in during the attach.
        let token = crate::api::cached_user_token_for(&account);
        {
            let _serial = ATTACHING.lock().unwrap_or_else(PoisonError::into_inner);
            attached(&me);
            if let Err(e) = wire::attach(&me) {
                released(&me);
                return Err(e);
            }
        }
        // Signed into another account meanwhile: this installation belongs to the old one.
        if crate::auth::tokens().user_id() != account {
            if released(&me)
                && let Some(t) = token.as_deref()
            {
                drop(wire::detach(&me, Some(t)));
            }
            return Err(CoreError::NotSignedIn);
        }
        let (tx, rx) = mpsc::channel();
        let devices = Arc::new(Mutex::new(Vec::new()));
        let mut w = Worker::new(me.clone(), account.clone(), listener, Arc::clone(&devices), tx.clone(), Some(Instant::now()));
        if let Err(e) = std::thread::Builder::new().name(WORKER_THREAD.into()).spawn(move || w.run(&rx)) {
            // No worker will ever detach it.
            if released(&me) {
                drop(wire::detach(&me, None));
            }
            return Err(CoreError::Other(e.to_string()));
        }
        Ok(Self { tx, devices, stopped: AtomicBool::new(false), account })
    }

    /// Every local change (track, queue, play, pause, seek). Cheap: only
    /// differences are written, and only while this device is active.
    pub fn report(&self, local: LocalPlayback) {
        let _ = self.tx.send(Cmd::Report(local, Instant::now()));
    }

    pub fn devices(&self) -> Vec<Device> {
        self.devices.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Push the playback last reported to `device_id`. Pause here after it returns.
    pub fn send_to(&self, device_id: &str) -> Result<()> {
        self.call(|deadline, tx| Cmd::SendTo(device_id.to_string(), deadline, tx))
    }

    /// Pull: makes this device active and returns what to play.
    pub fn continue_here(&self) -> Result<Resume> {
        self.call(Cmd::ContinueHere)
    }

    /// Detach (backgrounded, quit, sign-out). Drop does the same. Returns
    /// at once; call it before removing the credentials.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::Relaxed) {
            return;
        }
        *STOPPING.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        // Another account already signed in: its token mustn't detach this one; TIDAL drops it later.
        let token = crate::api::cached_user_token_for(&self.account);
        if self.tx.send(Cmd::Stop(token)).is_err() {
            stopping_done();
        }
    }

    /// Waits for the worker's answer, which always comes: every request has
    /// its own timeout, and past the deadline it refuses to change hands.
    fn call<T>(&self, cmd: impl FnOnce(Instant, Sender<Result<T>>) -> Cmd) -> Result<T> {
        // From the listener, on the worker thread: waiting for the worker would never end.
        if std::thread::current().name() == Some(WORKER_THREAD) {
            return Err(CoreError::Other("handoff: called from its own listener".into()));
        }
        let (tx, rx) = mpsc::channel();
        self.tx.send(cmd(Instant::now() + CALL_TIMEOUT, tx)).map_err(|_stopped| CoreError::Other("handoff stopped".into()))?;
        rx.recv().map_err(|_stopped| CoreError::Other("handoff stopped".into()))?
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        self.stop();
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_keys_are_uuid_v4() {
        let k = new_installation_key();
        assert_eq!(k.split('-').map(str::len).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert_eq!(&k[14..15], "4");
        assert!(matches!(&k[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(k, new_installation_key());
    }

    struct Log(Mutex<Vec<String>>);
    impl HandoffListener for Log {
        fn on_event(&self, ev: HandoffEvent) {
            let line = match ev {
                HandoffEvent::Devices(d) => format!("devices {:?}", d.iter().map(|d| &d.name).collect::<Vec<_>>()),
                HandoffEvent::Elsewhere(e) => format!("elsewhere {:?}", e.map(|e| (e.device.name, e.track.title().to_string(), e.playing))),
                HandoffEvent::Arrived(r) => format!("arrived {} at {}", r.current.title(), r.position_ms),
                HandoffEvent::MovedTo(d) => format!("moved to {}", d.name),
                HandoffEvent::Upcoming(u) => format!("upcoming after {}: {}", u.current, u.tracks.iter().map(Track::id).collect::<Vec<_>>().join(",")),
            };
            eprintln!("{line}");
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(line);
        }
    }

    /// Signs the live tests in with `SDAT_LIVE_REFRESH_TOKEN`.
    pub(super) fn live_sign_in() {
        struct Env;
        impl crate::auth::TokenStore for Env {
            fn has_refresh_token(&self) -> bool {
                std::env::var("SDAT_LIVE_REFRESH_TOKEN").is_ok()
            }
            fn credentials(&self) -> Option<crate::auth::UserCredentials> {
                let refresh_token = std::env::var("SDAT_LIVE_REFRESH_TOKEN").unwrap_or_default();
                (!refresh_token.is_empty()).then(|| crate::auth::UserCredentials { user_id: self.user_id(), refresh_token })
            }
            fn user_id(&self) -> String {
                String::new()
            }
        }
        crate::auth::install(Box::new(Env));
    }

    /// Two installs of the signed-in account hand playback back and forth.
    /// Needs `SDAT_LIVE_REFRESH_TOKEN`; changes the account's playback state.
    #[test]
    #[ignore = "live: writes the TIDAL account's playback state"]
    fn live_handoff_between_two_installs() {
        live_sign_in();
        let wait = |log: &Log, what: &str| {
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                if log.0.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|l| l.starts_with(what) || what.contains('*') && what.split('*').all(|p| l.contains(p))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            panic!("no '{what}' in {:?}", log.0.lock().unwrap_or_else(PoisonError::into_inner));
        };
        let (la, lb) = (Arc::new(Log(Mutex::new(vec![]))), Arc::new(Log(Mutex::new(vec![]))));
        let a = Handoff::start(&std::env::var("SDAT_LIVE_KEY_A").unwrap_or_else(|_| new_installation_key()), "SDAT test A", Arc::clone(&la) as Arc<dyn HandoffListener>).expect("start a");
        let b = Handoff::start(&std::env::var("SDAT_LIVE_KEY_B").unwrap_or_else(|_| new_installation_key()), "SDAT test B", Arc::clone(&lb) as Arc<dyn HandoffListener>).expect("start b");
        let ids: Vec<String> = ["35707532", "60923645", "40475829", "504370449", "162358163"].map(String::from).to_vec();
        a.report(LocalPlayback { current: Some(ids[0].clone()), future: ids[1..].to_vec(), position_ms: 30_000, playing: true, repeat: Repeat::Off, ..LocalPlayback::default() });
        // Playing, so not what a previous run left behind.
        wait(&lb, "elsewhere Some((\"SDAT test A\"*true))");
        let r = b.continue_here().expect("continue here");
        assert_eq!(r.current.id(), ids[0]);
        assert!(r.position_ms >= 30_000, "position {}", r.position_ms);
        wait(&lb, &format!("upcoming after {}: {}", ids[0], ids[1..].join(",")));
        wait(&la, "moved to SDAT test B");
        a.report(LocalPlayback { current: Some(ids[0].clone()), future: ids[1..].to_vec(), position_ms: 31_000, playing: false, repeat: Repeat::Off, ..LocalPlayback::default() });
        // B still reports its old playback, then the resumed one, then moves on.
        b.report(LocalPlayback { current: Some("1".into()), future: vec![], position_ms: 0, playing: false, repeat: Repeat::Off, ..LocalPlayback::default() });
        b.report(LocalPlayback { current: Some(ids[0].clone()), future: ids[1..].to_vec(), position_ms: r.position_ms, playing: true, repeat: Repeat::Off, ..LocalPlayback::default() });
        std::thread::sleep(Duration::from_secs(1));
        b.report(LocalPlayback { current: Some(ids[1].clone()), future: ids[2..].to_vec(), position_ms: 12_345, playing: true, repeat: Repeat::Off, ..LocalPlayback::default() });
        std::thread::sleep(Duration::from_secs(2));
        let a_id = b.devices().into_iter().find(|d| d.name == "SDAT test A").expect("a listed").id;
        b.send_to(&a_id).expect("send to a");
        wait(&la, "arrived");
        wait(&la, &format!("upcoming after {}: {}", ids[1], ids[2..].join(",")));
        let got = la.0.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|l| l.starts_with("arrived")).cloned().unwrap_or_default();
        // Reported playing at 12 345 ms about 2 s before the send: written where it plays then.
        let at: i64 = got.rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        assert!((12_345..16_000).contains(&at), "{got}");
        a.stop();
        b.stop();
        assert!(wait_detached(Duration::from_secs(10)), "not detached");
    }
}

#[cfg(test)]
mod mock_tests;
