//! iroh transport for Listen Together (feature `live-net`).
//!
//! Star topology: guests dial the host's endpoint with ALPN `sdat-live/1` and
//! keep one bidirectional stream of length-prefixed messages. iroh tries a
//! direct connection first and falls back to a relay. Relays are configurable
//! ([`NetConfig`]); no key or secret lives in the code.

#![allow(clippy::clone_on_ref_ptr, clippy::semicolon_outside_block, clippy::needless_pass_by_value, reason = "async task wiring: clones move into spawned tasks")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey, Watcher as _};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use super::drift::Correction;
use super::proto::{self, EndReason, GuestCommand, Msg, ReadyTarget, RejectReason};
use super::queue::QueueItem;
use super::session::{GuestEvent, GuestInfo, GuestLink, GuestLinkInfo, GuestPhase, GuestSession, HostCommand, HostSession, Refusal, Target, To};
use super::ticket::Ticket;
use super::{ALPN, HOST_QUIET_NS, PROTO_VERSION, SILENT_RECONNECT_NS, mono_now_ns};

/// Relay of the SDAT project on iroh services (public URL, not a secret).
pub const DEFAULT_RELAYS: &[&str] = &["https://efc2pr1s527pykb0a.euc1.relay.iroh-svc.com/"];
/// Comma-separated relay URLs overriding [`DEFAULT_RELAYS`].
/// How long an incoming connection may take to open its stream and to be
/// accepted (valid `Hello`) before the host drops it.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

pub const RELAYS_ENV: &str = "SDAT_LIVE_RELAYS";

#[derive(Debug, Clone)]
pub struct NetConfig {
    /// Preferred relays, tried as home relay first.
    pub relays: Vec<String>,
    /// Also use n0's public relays as fallback.
    pub n0_fallback: bool,
}

impl Default for NetConfig {
    /// [`DEFAULT_RELAYS`] (or `SDAT_LIVE_RELAYS`) plus n0's public relays.
    fn default() -> Self {
        let relays = std::env::var(RELAYS_ENV)
            .ok()
            .map(|v| v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_RELAYS.iter().map(|s| (*s).to_owned()).collect());
        Self { relays, n0_fallback: true }
    }
}

impl NetConfig {
    fn relay_mode(&self) -> RelayMode {
        let mut urls: Vec<RelayUrl> = self.relays.iter().filter_map(|u| u.parse().ok()).collect();
        if self.n0_fallback {
            urls.extend(RelayMode::Default.relay_map().urls::<Vec<_>>());
        }
        if !urls.is_empty() {
            RelayMode::Custom(urls.into_iter().collect::<RelayMap>())
        } else if self.relays.is_empty() {
            // Nothing configured at all: iroh's defaults.
            RelayMode::Default
        } else {
            // Relays were configured but none parsed and the public fallback
            // is off: honour that and stay direct-only instead of silently
            // using n0's relays.
            RelayMode::Disabled
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("{0}")]
    Ticket(#[from] super::ticket::TicketError),
    #[error("network: {0}")]
    Net(String),
}

fn net<E: std::fmt::Display>(e: E) -> NetError {
    NetError::Net(e.to_string())
}

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("live").enable_all().build().expect("tokio runtime")
    })
}

async fn bind(cfg: &NetConfig, alpns: Vec<Vec<u8>>, key: Option<SecretKey>) -> Result<Endpoint, NetError> {
    let mut b = Endpoint::builder(presets::N0).relay_mode(cfg.relay_mode()).alpns(alpns);
    if let Some(key) = key {
        b = b.secret_key(key);
    }
    b.bind().await.map_err(net)
}

/// A fresh endpoint with the same key (the host sees the same guest) when
/// `ep` has relays but reaches none. After failed relay dials iroh waits ever
/// longer before the next one (up to 16 s plus jitter) and a network change
/// does not cut that wait short, so a guest back in coverage would go that
/// long without its relay path.
async fn rebind_if_relay_down(ep: &Endpoint, cfg: &NetConfig) -> Option<Endpoint> {
    let relays = ep.home_relay_status().get();
    if relays.is_empty() || relays.iter().any(iroh::endpoint::RelayStatus::is_connected) {
        return None;
    }
    bind(cfg, Vec::new(), Some(ep.secret_key().clone())).await.ok()
}

async fn write_msg(send: &mut SendStream, m: &Msg) -> Result<(), NetError> {
    let f = proto::encode(m).map_err(net)?;
    send.write_all(&f).await.map_err(net)
}

async fn read_msg(recv: &mut RecvStream) -> Result<Msg, NetError> {
    let mut h = [0u8; 4];
    recv.read_exact(&mut h).await.map_err(net)?;
    let mut body = vec![0u8; proto::frame_len(h).map_err(net)?];
    recv.read_exact(&mut body).await.map_err(net)?;
    proto::decode(&body).map_err(net)
}

/// Messages buffered between the frame reader and the session.
const READ_BUFFER: usize = 32;

/// One-shot stop signal. Unlike a bare `Notify::notify_waiters`, a task
/// that starts waiting after the signal still sees it.
#[derive(Debug, Default)]
struct Stop {
    flag: AtomicBool,
    n: tokio::sync::Notify,
}

impl Stop {
    /// Returns true the first time only.
    fn trigger(&self) -> bool {
        let first = !self.flag.swap(true, Ordering::SeqCst);
        self.n.notify_waiters();
        first
    }
    fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
    async fn wait(&self) {
        loop {
            let f = self.n.notified();
            tokio::pin!(f);
            f.as_mut().enable();
            if self.is_set() {
                return;
            }
            f.await;
        }
    }
}

/// Reads whole messages in their own task, so callers can `select!` on the
/// channel without cancelling a half-read frame (`read_exact` is not
/// cancel-safe).
/// The channel is bounded: when the consumer falls behind, the reader stops
/// reading and QUIC flow control pushes back on the host.
fn spawn_reader(mut recv: RecvStream) -> (mpsc::Receiver<Msg>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(READ_BUFFER);
    let h = tokio::spawn(async move {
        while let Ok(m) = read_msg(&mut recv).await {
            if tx.send(m).await.is_err() {
                break;
            }
        }
    });
    (rx, h)
}

/// Everything the UI needs to hear about.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    /// Host: guests list changed.
    Guests(Vec<GuestInfo>),
    /// Host: whether at least one joined guest is currently unreachable
    /// (silent past `PEER_SILENT_NS` or dropped without `Bye` within reconnect grace).
    PeersUnreachable(bool),
    Guest(GuestEvent),
    /// Guest: connection dropped, retrying.
    Reconnecting,
    /// Host: a guest asked for a playback change (only while guest control
    /// is allowed). Apply it through the normal player path.
    Command(HostCommand),
}

pub trait LiveListener: Send + Sync {
    fn on_event(&self, ev: LiveEvent);
}

// ---------------------------------------------------------------- host

pub struct LiveHost {
    state: Arc<Mutex<HostSession>>,
    peers: Peers,
    endpoint: Endpoint,
    ticket: Ticket,
    stop: Arc<Stop>,
}

impl std::fmt::Debug for LiveHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveHost").finish_non_exhaustive()
    }
}

/// Accepted guests only: (connection token, sender). The token tells a
/// reconnected guest's new connection apart from its old one.
type Peers = Arc<Mutex<HashMap<String, (u64, Outbox)>>>;

/// Messages queued for one guest before it counts as too slow.
const OUT_BUFFER: usize = 64;

/// Pre-encoded framed message shared across every peer in a broadcast so the
/// host serializes JSON once instead of once per guest.
#[derive(Debug, Clone)]
struct EncodedFrame {
    bytes: Arc<[u8]>,
    ends_stream: bool,
}

impl EncodedFrame {
    fn encode(m: &Msg) -> Option<Self> {
        let bytes = proto::encode(m).ok()?;
        Some(Self { bytes: bytes.into(), ends_stream: matches!(m, Msg::End { .. } | Msg::Reject { .. }) })
    }
}

/// Bounded outbound queue of one guest connection. A guest that stops
/// reading fills it; it is then disconnected instead of growing memory.
#[derive(Debug, Clone)]
struct Outbox {
    tx: mpsc::Sender<EncodedFrame>,
    kicked: Arc<Stop>,
}

impl Outbox {
    fn new() -> (Self, mpsc::Receiver<EncodedFrame>) {
        let (tx, rx) = mpsc::channel(OUT_BUFFER);
        (Self { tx, kicked: Arc::default() }, rx)
    }
    /// A full queue (guest stopped reading) or a closed one (the writer hit a
    /// dead stream) disconnects the guest, so it reconnects instead of
    /// silently missing every update.
    fn send(&self, f: EncodedFrame) {
        if self.tx.try_send(f).is_err() {
            self.kicked.trigger();
        }
    }
}

fn next_token() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

fn route(peers: &Peers, outs: Vec<super::session::Out>) {
    route_from(peers, outs, None);
}

/// Like [`route`]; `own` delivers replies (e.g. `Reject`) to a connection
/// that is not registered because its `Hello` was not accepted.
fn route_from(peers: &Peers, outs: Vec<super::session::Out>, own: Option<(&str, &Outbox)>) {
    let p = peers.lock().unwrap_or_else(PoisonError::into_inner);
    for o in outs {
        match o.to {
            To::All => {
                if !p.is_empty()
                    && let Some(frame) = EncodedFrame::encode(&o.msg)
                {
                    for (_, tx) in p.values() {
                        tx.send(frame.clone());
                    }
                }
            }
            To::Peer(id) => {
                let target = if let Some((own_id, tx)) = own
                    && own_id == id
                {
                    Some(tx)
                } else {
                    p.get(&id).map(|(_, tx)| tx)
                };
                if let Some(tx) = target
                    && let Some(frame) = EncodedFrame::encode(&o.msg)
                {
                    tx.send(frame);
                }
            }
        }
    }
}

/// The invitation for `state`. Uses the session's (already shortened) name,
/// so a long host name cannot push the ticket over the parse limit.
fn host_ticket(state: &HostSession, addr: String) -> Ticket {
    Ticket { v: PROTO_VERSION, addr, secret: state.secret.clone(), name: Some(state.name.clone()) }
}

/// The guest list last handed to the listener, shared by every connection.
type Reported = Arc<Mutex<Vec<GuestInfo>>>;

/// The peer-unreachability flag last handed to the listener.
type ReportedUnreachable = Arc<Mutex<bool>>;

/// Tells the listener the guest list if it differs from the last one told.
/// The list is read and delivered under the `reported` lock, so concurrent
/// connections cannot deliver an older list after a newer one.
fn report_guests(reported: &Reported, state: &Mutex<HostSession>, listener: &dyn LiveListener) {
    let mut last = reported.lock().unwrap_or_else(PoisonError::into_inner);
    let guests = state.lock().unwrap_or_else(PoisonError::into_inner).guests();
    if *last != guests {
        last.clone_from(&guests);
        listener.on_event(LiveEvent::Guests(guests));
    }
}

/// Tells the listener when host peer unreachability flips.
fn report_unreachable(reported: &ReportedUnreachable, state: &Mutex<HostSession>, listener: &dyn LiveListener) {
    let mut last = reported.lock().unwrap_or_else(PoisonError::into_inner);
    let unreachable = state.lock().unwrap_or_else(PoisonError::into_inner).peers_unreachable(mono_now_ns());
    if *last != unreachable {
        *last = unreachable;
        listener.on_event(LiveEvent::PeersUnreachable(unreachable));
    }
}

/// Removes `peer` only if `token` still owns it. Returns whether it did.
fn unregister(peers: &Peers, peer: &str, token: u64) -> bool {
    let mut p = peers.lock().unwrap_or_else(PoisonError::into_inner);
    if p.get(peer).is_some_and(|(t, _)| *t == token) {
        p.remove(peer);
        true
    } else {
        false
    }
}

impl LiveHost {
    /// Opens a session. Returns once the endpoint is online (or after a
    /// short timeout, so a relay outage still leaves direct connections).
    pub fn start(name: String, cfg: &NetConfig, listener: Arc<dyn LiveListener>) -> Result<Self, NetError> {
        runtime().block_on(async {
            let endpoint = bind(cfg, vec![ALPN.to_vec()], None).await?;
            drop(tokio::time::timeout(Duration::from_secs(5), endpoint.online()).await);
            let state = Arc::new(Mutex::new(HostSession::new(name, mono_now_ns())));
            let addr = serde_json::to_string(&endpoint.addr()).map_err(net)?;
            let ticket = host_ticket(&state.lock().unwrap_or_else(PoisonError::into_inner), addr);
            let peers: Peers = Arc::default();
            let stop = Arc::new(Stop::default());
            let reported = Reported::default();
            let reported_unreachable = ReportedUnreachable::default();
            // Accept loop.
            {
                let (ep, state, peers, listener, stop, reported, reported_unreachable) = (
                    endpoint.clone(),
                    state.clone(),
                    peers.clone(),
                    listener.clone(),
                    stop.clone(),
                    reported.clone(),
                    reported_unreachable.clone(),
                );
                tokio::spawn(async move {
                    loop {
                        let inc = tokio::select! { i = ep.accept() => i, () = stop.wait() => None };
                        let Some(inc) = inc else { break };
                        let (state, peers, reported, reported_unreachable, listener) =
                            (state.clone(), peers.clone(), reported.clone(), reported_unreachable.clone(), listener.clone());
                        tokio::spawn(async move {
                            if let Ok(conn) = inc.await {
                                serve_guest(conn, state, peers, reported, reported_unreachable, listener).await;
                            }
                        });
                    }
                });
            }
            // Ticks: heartbeats, debounced anchors, peer reachability.
            {
                let (state, peers, stop, reported, reported_unreachable, listener) =
                    (state.clone(), peers.clone(), stop.clone(), reported.clone(), reported_unreachable.clone(), listener.clone());
                tokio::spawn(async move {
                    let mut iv = tokio::time::interval(Duration::from_millis(250));
                    loop {
                        tokio::select! { _ = iv.tick() => {}, () = stop.wait() => break }
                        {
                            let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
                            let outs = s.tick(mono_now_ns());
                            peers.lock().unwrap_or_else(PoisonError::into_inner).retain(|id, (_, tx)| {
                                if s.has_guest(id) {
                                    true
                                } else {
                                    tx.kicked.trigger();
                                    false
                                }
                            });
                            route(&peers, outs);
                        }
                        report_guests(&reported, &state, &*listener);
                        report_unreachable(&reported_unreachable, &state, &*listener);
                    }
                });
            }
            Ok(Self { state, peers, endpoint, ticket, stop })
        })
    }

    pub fn ticket_url(&self) -> String {
        self.ticket.to_url()
    }

    pub fn guests(&self) -> Vec<GuestInfo> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).guests()
    }

    /// Per guest: reachable now and how long since last heard (diagnostics).
    pub fn guest_links(&self) -> Vec<GuestLinkInfo> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).guest_links(mono_now_ns())
    }

    pub fn peers_unreachable(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).peers_unreachable(mono_now_ns())
    }

    pub fn set_playback(&self, item_id: Option<String>, track_id: Option<String>, position_ms: i64, playing: bool) {
        self.set_playback_with_readiness(item_id, track_id, position_ms, playing, true);
    }

    pub fn set_playback_with_readiness(&self, item_id: Option<String>, track_id: Option<String>, position_ms: i64, playing: bool, host_ready: bool) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let outs = s.set_playback_with_readiness(item_id, track_id, position_ms, playing, host_ready, mono_now_ns());
        route(&self.peers, outs);
    }

    /// See [`HostSession::playback_held`].
    pub fn playback_held(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).playback_held()
    }

    pub fn start_held_playback(&self) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        route(&self.peers, s.start_held_playback(mono_now_ns()));
    }

    /// Allows or forbids guest playback commands (off by default).
    pub fn set_guest_control(&self, allowed: bool) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let outs = s.set_guest_control(allowed);
        route(&self.peers, outs);
    }

    pub fn guest_control(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).guest_control()
    }

    /// Declares that the app applies guest Play Next (see
    /// [`HostSession::set_play_next`]). Off by default.
    pub fn set_play_next(&self, enabled: bool) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let outs = s.set_play_next(enabled);
        route(&self.peers, outs);
    }

    /// See [`HostSession::play_next_offset`].
    pub fn play_next_offset(&self, track_ids: &[String]) -> usize {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).play_next_offset(track_ids)
    }

    /// Replaces the shared queue; returns the entry id of each track.
    /// Entries that stay keep their id (see [`HostSession::replace_queue`]).
    pub fn replace_queue(&self, track_ids: Vec<String>) -> Result<Vec<String>, NetError> {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (outs, ids) = s.replace_queue(track_ids).map_err(net)?;
        route(&self.peers, outs);
        drop(s);
        Ok(ids)
    }

    /// See [`HostSession::replace_queue_after_edit`].
    pub fn replace_queue_after_edit(&self, track_ids: Vec<String>, edit: &GuestCommand) -> Result<Vec<String>, NetError> {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (outs, ids) = s.replace_queue_after_edit(track_ids, edit).map_err(net)?;
        route(&self.peers, outs);
        drop(s);
        Ok(ids)
    }

    /// See [`HostSession::replace_queue_entries`].
    pub fn replace_queue_entries(&self, entries: Vec<QueueItem>) -> Result<(), NetError> {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let outs = s.replace_queue_entries(entries).map_err(net)?;
        route(&self.peers, outs);
        Ok(())
    }

    /// Notifies iroh that the host's network interfaces may have changed
    /// (needed on mobile platforms where native code does not observe OS
    /// interface transitions directly).
    pub fn network_change(&self) {
        let ep = self.endpoint.clone();
        runtime().spawn(async move {
            ep.network_change().await;
        });
    }

    /// Ends the session for everyone.
    pub fn end(&self) {
        if !self.stop.trigger() {
            return;
        }
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let outs = s.end();
        route(&self.peers, outs);
        drop(s);
        let ep = self.endpoint.clone();
        runtime().spawn(async move {
            // Let the End message flush before closing.
            tokio::time::sleep(Duration::from_millis(500)).await;
            ep.close().await;
        });
    }
}

/// Per-connection host state: a connection joins `peers` only when its own
/// `Hello` produces a `Welcome`, never because an older connection for the
/// same peer is still open.
#[derive(Debug)]
struct GuestConn {
    peer: String,
    token: u64,
    tx: Outbox,
    registered: bool,
}

impl GuestConn {
    fn on_message(&mut self, state: &Mutex<HostSession>, peers: &Peers, m: Msg, now: i64) -> Vec<HostCommand> {
        if !self.registered && !matches!(m, Msg::Hello { .. }) {
            return Vec::new();
        }
        // Snapshot (Welcome), registration and routing happen under the
        // state lock, and every other sender routes under it too, so no
        // queue or playback update can fall between them.
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        if self.registered
            && !peers.lock().unwrap_or_else(PoisonError::into_inner).get(&self.peer).is_some_and(|(t, _)| *t == self.token)
        {
            return Vec::new();
        }
        let outs = s.on_message(&self.peer, m, now);
        // Broadcasts reach a connection only once its Hello is accepted.
        if !self.registered && outs.iter().any(|o| matches!(o.msg, Msg::Welcome { .. })) {
            self.registered = true;
            // The guest's previous connection (a path lost in a tunnel) would
            // otherwise linger until QUIC's idle timeout.
            if let Some((_, old)) = peers.lock().unwrap_or_else(PoisonError::into_inner).insert(self.peer.clone(), (self.token, self.tx.clone())) {
                old.kicked.trigger();
            }
        }
        route_from(peers, outs, (!self.registered).then_some((self.peer.as_str(), &self.tx)));
        s.take_commands()
    }

    /// Removes the peer from `peers` and `state` if this connection still
    /// owns the entry. Returns whether the guest list may have changed.
    fn disconnect(self, state: &Mutex<HostSession>, peers: &Peers) -> bool {
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.registered || !unregister(peers, &self.peer, self.token) {
            return false;
        }
        s.peer_dropped(&self.peer, mono_now_ns());
        true
    }
}

async fn serve_guest(
    conn: Connection,
    state: Arc<Mutex<HostSession>>,
    peers: Peers,
    reported: Reported,
    reported_unreachable: ReportedUnreachable,
    listener: Arc<dyn LiveListener>,
) {
    let peer = conn.remote_id().to_string();
    let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(HELLO_TIMEOUT, conn.accept_bi()).await else { return };
    let (tx, mut rx) = Outbox::new();
    let kicked = Arc::clone(&tx.kicked);
    let mut guest = GuestConn { peer, token: next_token(), tx, registered: false };
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if send.write_all(&frame.bytes).await.is_err() {
                break;
            }
            if frame.ends_stream {
                drop(send.finish());
                break;
            }
        }
    });
    let mut clean_bye = false;
    loop {
        // Dropping a half-read frame is fine here: a kicked guest is gone.
        // Until its Hello is accepted a connection must speak within
        // HELLO_TIMEOUT, so idle or uninvited peers cannot pile up.
        let read = async {
            if guest.registered {
                Some(read_msg(&mut recv).await)
            } else {
                tokio::time::timeout(HELLO_TIMEOUT, read_msg(&mut recv)).await.ok()
            }
        };
        let m = tokio::select! {
            m = read => m,
            () = kicked.wait() => break,
        };
        let Some(Ok(m)) = m else { break };
        let is_bye = matches!(m, Msg::Bye);
        let was_registered = guest.registered;
        let cmds = guest.on_message(&state, &peers, m, mono_now_ns());
        for c in cmds {
            listener.on_event(LiveEvent::Command(c));
        }
        if was_registered || guest.registered {
            report_guests(&reported, &state, &*listener);
            report_unreachable(&reported_unreachable, &state, &*listener);
        }
        if is_bye && was_registered {
            clean_bye = true;
            break;
        }
    }
    // A newer connection from the same guest may own the entry by now.
    // Both removals happen under the state lock (order state -> peers), so
    // a reconnect's Hello cannot slip in between them.
    if guest.disconnect(&state, &peers) {
        report_guests(&reported, &state, &*listener);
        report_unreachable(&reported_unreachable, &state, &*listener);
    }
    if kicked.is_set() {
        conn.close(1u32.into(), b"too slow");
    } else if clean_bye {
        // Close after processing Bye and unregistering so the guest observes completion cleanly.
        conn.close(0u32.into(), b"bye");
    }
    writer.abort();
}

impl Drop for LiveHost {
    /// Releasing the handle (e.g. Swift ARC) ends the session.
    fn drop(&mut self) {
        self.end();
    }
}

// ---------------------------------------------------------------- guest

/// Network path the guest uses to reach the host right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathSnapshot {
    /// Through a relay server (otherwise a direct UDP path).
    pub relay: bool,
    pub rtt_ms: i64,
}

/// Path between the guest and the host, refreshed every 2 s while connected.
type PathSlot = Arc<Mutex<Option<PathSnapshot>>>;

async fn watch_path(conn: &Connection, slot: &PathSlot) {
    loop {
        let snap = conn.paths().iter().find(|p| p.is_selected()).map(|p| PathSnapshot {
            relay: p.is_relay(),
            rtt_ms: i64::try_from(p.rtt().as_millis()).unwrap_or(i64::MAX),
        });
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = snap;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub struct LiveGuest {
    path: PathSlot,
    endpoint: Arc<Mutex<Option<Endpoint>>>,
    /// Bumped on every OS network change hint.
    net_changed: tokio::sync::watch::Sender<u64>,
    state: Arc<Mutex<GuestSession>>,
    tx: Arc<Mutex<Option<mpsc::UnboundedSender<Msg>>>>,
    stop: Arc<Stop>,
    left: AtomicBool,
}

impl std::fmt::Debug for LiveGuest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveGuest").finish_non_exhaustive()
    }
}

fn finished(s: &GuestSession) -> bool {
    matches!(s.phase(), GuestPhase::Ended(_) | GuestPhase::Rejected(_))
}

impl LiveGuest {
    /// Parses `sdat://join/...` and starts connecting in the background.
    /// Progress arrives through `listener` (`Joined`, `Rejected`, `Ended`).
    pub fn join(url: &str, name: String, cfg: &NetConfig, listener: Arc<dyn LiveListener>) -> Result<Self, NetError> {
        let ticket = Ticket::parse(url)?;
        let addr: EndpointAddr = serde_json::from_str(&ticket.addr).map_err(|_e| NetError::Ticket(super::ticket::TicketError::Malformed))?;
        let mut guest = GuestSession::new(ticket.secret, name, mono_now_ns());
        guest.set_ready_target(None, false);
        let state = Arc::new(Mutex::new(guest));
        let tx: Arc<Mutex<Option<mpsc::UnboundedSender<Msg>>>> = Arc::default();
        let stop = Arc::new(Stop::default());
        let path = PathSlot::default();
        let endpoint: Arc<Mutex<Option<Endpoint>>> = Arc::default();
        let (net_changed, mut net_rx) = tokio::sync::watch::channel(0u64);
        let cfg = cfg.clone();
        {
            let (state, tx, stop, listener, path, endpoint) =
                (state.clone(), tx.clone(), stop.clone(), listener.clone(), path.clone(), endpoint.clone());
            runtime().spawn(async move {
                let Ok(mut ep) = bind(&cfg, Vec::new(), None).await else {
                    listener.on_event(LiveEvent::Guest(GuestEvent::Ended(EndReason::Unreachable)));
                    return;
                };
                *endpoint.lock().unwrap_or_else(PoisonError::into_inner) = Some(ep.clone());
                let mut first = true;
                let mut immediate_retry = false;
                let mut bound_hint = *net_rx.borrow();
                loop {
                    if finished(&state.lock().unwrap_or_else(PoisonError::into_inner)) {
                        break;
                    }
                    if !first {
                        listener.on_event(LiveEvent::Reconnecting);
                        tokio::select! {
                            () = ep.network_change() => {}
                            () = watch_timeout(&state, &listener) => break,
                            () = stop.wait() => break,
                        }
                    }
                    let hint = *net_rx.borrow();
                    if hint != bound_hint {
                        bound_hint = hint;
                        if let Some(fresh) = rebind_if_relay_down(&ep, &cfg).await {
                            *endpoint.lock().unwrap_or_else(PoisonError::into_inner) = Some(fresh.clone());
                            let old = std::mem::replace(&mut ep, fresh);
                            tokio::spawn(async move { old.close().await });
                        }
                    }
                    // The host timeout keeps running while we dial. Opening the
                    // stream is part of the bounded attempt: a peer that accepts
                    // the connection but never the stream cannot stall us.
                    let dial = async {
                        let conn = ep.connect(addr.clone(), ALPN).await.ok()?;
                        let (send, recv) = conn.open_bi().await.ok()?;
                        Some((conn, send, recv))
                    };
                    // An attempt started on the old network can hang until its
                    // timeout after coverage returns: a network change redials.
                    net_rx.borrow_and_update();
                    let mut redial = false;
                    let attempt = tokio::select! {
                        r = tokio::time::timeout(Duration::from_secs(8), dial) => r.ok().flatten(),
                        Ok(()) = net_rx.changed() => { redial = true; None }
                        () = watch_timeout(&state, &listener) => break,
                        () = stop.wait() => break,
                    };
                    if let Some((conn, send, recv)) = attempt {
                        let now = mono_now_ns();
                        let hello = {
                            let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
                            if first {
                                s.mark_hello_sent(now);
                                vec![s.hello()]
                            } else {
                                s.on_reconnect(now)
                            }
                        };
                        first = false;
                        let heard_before = state.lock().unwrap_or_else(PoisonError::into_inner).last_heard_ns();
                        tokio::select! {
                            () = run_guest_conn(send, recv, hello, &state, &tx, &listener, &stop, &mut net_rx) => {}
                            () = watch_path(&conn, &path) => {}
                        }
                        // Redial at once after a connection that worked; one the
                        // host closed without a word backs off like a failed dial.
                        {
                            let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
                            immediate_retry = s.last_heard_ns() > heard_before;
                            s.on_link_down(mono_now_ns());
                        }
                        *path.lock().unwrap_or_else(PoisonError::into_inner) = None;
                        conn.close(0u32.into(), b"bye");
                    }
                    let ev = state.lock().unwrap_or_else(PoisonError::into_inner).check_timeout(mono_now_ns());
                    for e in ev {
                        listener.on_event(LiveEvent::Guest(e));
                    }
                    if finished(&state.lock().unwrap_or_else(PoisonError::into_inner)) {
                        break;
                    }
                    if immediate_retry || redial {
                        immediate_retry = false;
                        continue;
                    }
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(1)) => {},
                        Ok(()) = net_rx.changed() => {},
                        () = watch_timeout(&state, &listener) => break,
                        () = stop.wait() => break,
                    }
                }
                *endpoint.lock().unwrap_or_else(PoisonError::into_inner) = None;
                ep.close().await;
            });
        }
        Ok(Self { path, endpoint, net_changed, state, tx, stop, left: AtomicBool::new(false) })
    }

    /// Where the local player should be (`latency_ms`: output delay the
    /// player's position leaves out, i.e. the manual offset). `None` until the
    /// clock is calibrated.
    pub fn target(&self, latency_ms: i64) -> Option<Target> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).target(mono_now_ns(), latency_ms)
    }

    pub fn expected_playing_track(&self, latency_ms: i64) -> Option<String> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).expected_playing_track(mono_now_ns(), latency_ms)
    }

    pub fn correction(&self, latency_ms: i64, actual_ms: i64) -> Correction {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).correction(mono_now_ns(), latency_ms, actual_ms)
    }

    /// Selected network path to the host; `None` while not connected.
    pub fn path(&self) -> Option<PathSnapshot> {
        *self.path.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Connection state, last heard, reconnects and drift (diagnostics).
    pub fn link(&self) -> GuestLink {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).link(mono_now_ns())
    }

    /// Clock sync state: (host - local offset in ms, best RTT in ms).
    pub fn clock_stats(&self) -> (Option<i64>, Option<i64>) {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let c = s.clock();
        (c.offset().map(|o| o / 1_000_000), c.min_rtt().map(|r| r / 1_000_000))
    }

    pub fn queue(&self) -> Vec<QueueItem> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).queue_items().to_vec()
    }

    pub fn set_track_durations(&self, durations: Vec<(String, i64)>) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).set_track_durations(durations);
    }

    pub fn host_name(&self) -> String {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).host_name.clone()
    }

    pub fn set_seek_only(&self, on: bool) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).set_seek_only(on);
    }

    /// Whether the host allows our playback commands.
    pub fn guest_control(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).guest_control()
    }

    /// Asks the host for a playback change. The per-guest budget also bounds
    /// the outgoing queue. A seek goes out once seeking settles, replaced by
    /// any newer one before that.
    pub fn send_command(&self, cmd: GuestCommand) -> Result<(), Refusal> {
        // Without a stream the command is not charged to the budget.
        let tx = self.tx.lock().unwrap_or_else(PoisonError::into_inner).clone().ok_or(Refusal::Unreachable)?;
        match self.state.lock().unwrap_or_else(PoisonError::into_inner).command(cmd, mono_now_ns())? {
            Some(m) => tx.send(m).map_err(|_e| Refusal::Unreachable),
            None => Ok(()),
        }
    }

    /// Whether the host places our Play Next after the playing track; when
    /// `false`, [`Self::send_play_next`] appends instead.
    pub fn host_supports_play_next(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).host_supports_play_next()
    }

    /// Whether the host applies [`GuestCommand::Seek`].
    pub fn host_supports_seek(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).host_supports_seek()
    }

    /// Whether the host applies [`GuestCommand::Move`] and [`GuestCommand::Remove`].
    pub fn host_supports_queue_edit(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).host_supports_queue_edit()
    }

    /// See [`GuestSession::set_ready_target`]. Without a stream readiness is
    /// kept and sent after the next `Welcome`.
    pub fn set_ready_target(&self, target: Option<ReadyTarget>, suspended: bool) {
        // The transport is read under the session lock: a Welcome handled in
        // between would otherwise find the set sent while this send is lost.
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = self.tx.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(m) = s.set_ready_target(target, suspended)
            && tx.is_none_or(|tx| tx.send(m).is_err())
        {
            // Not delivered: the next Welcome sends it again.
            s.forget_ready_sent();
        }
    }

    /// Asks the host to play `track_ids` next.
    pub fn send_play_next(&self, track_ids: Vec<String>) -> Result<(), Refusal> {
        let tx = self.tx.lock().unwrap_or_else(PoisonError::into_inner).clone().ok_or(Refusal::Unreachable)?;
        let m = self.state.lock().unwrap_or_else(PoisonError::into_inner).play_next(track_ids, mono_now_ns())?;
        tx.send(m).map_err(|_e| Refusal::Unreachable)
    }

    pub fn reject_reason(&self) -> Option<RejectReason> {
        match self.state.lock().unwrap_or_else(PoisonError::into_inner).phase() {
            GuestPhase::Rejected(r) => Some(*r),
            _ => None,
        }
    }

    /// Notifies iroh of a network interface transition and wakes any reconnect
    /// backoff immediately.
    pub fn network_change(&self) {
        self.net_changed.send_modify(|n| *n = n.wrapping_add(1));
        let ep = self.endpoint.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(ep) = ep {
            runtime().spawn(async move {
                ep.network_change().await;
            });
        }
    }

    pub fn leave(&self) {
        if self.left.swap(true, Ordering::SeqCst) {
            return;
        }
        // Hold the session lock while enqueueing Bye so run_guest_conn cannot see
        // finished(&state) and drop tx_slot before Bye reaches the writer.
        {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let msgs = s.leave();
            if let Some(tx) = self.tx.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                for m in msgs {
                    drop(tx.send(m));
                }
            }
        }
        let stop = self.stop.clone();
        runtime().spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            stop.trigger();
        });
    }
}

impl Drop for LiveGuest {
    /// Releasing the handle (e.g. Swift ARC) leaves the session.
    fn drop(&mut self) {
        self.leave();
    }
}

/// Watches only the host silence deadline every 250 ms while dialing; returns
/// once the session has finished (host timeout, end or reject).
async fn watch_timeout(state: &Arc<Mutex<GuestSession>>, listener: &Arc<dyn LiveListener>) {
    let mut iv = tokio::time::interval(Duration::from_millis(250));
    loop {
        iv.tick().await;
        let ev = {
            let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
            let ev = s.check_timeout(mono_now_ns());
            if !finished(&s) && ev.is_empty() {
                continue;
            }
            (ev, finished(&s))
        };
        ev.0.into_iter().for_each(|e| listener.on_event(LiveEvent::Guest(e)));
        if ev.1 {
            return;
        }
    }
}

/// Whether to drop the connection and redial: nothing heard for
/// [`SILENT_RECONNECT_NS`], or for [`HOST_QUIET_NS`] since a network change
/// (the old path is likely gone, so waiting the full deadline only delays).
fn connection_went_silent(now_ns: i64, last_activity_ns: i64, net_changed_ns: Option<i64>) -> bool {
    let quiet = now_ns.saturating_sub(last_activity_ns);
    quiet >= SILENT_RECONNECT_NS
        || net_changed_ns.is_some_and(|c| c > last_activity_ns && now_ns.saturating_sub(c) >= HOST_QUIET_NS)
}

#[allow(clippy::too_many_arguments, reason = "the reconnect loop's shared handles")]
async fn run_guest_conn(
    mut send: SendStream,
    recv: RecvStream,
    hello: Vec<Msg>,
    state: &Arc<Mutex<GuestSession>>,
    tx_slot: &Arc<Mutex<Option<mpsc::UnboundedSender<Msg>>>>,
    listener: &Arc<dyn LiveListener>,
    stop: &Arc<Stop>,
    net_rx: &mut tokio::sync::watch::Receiver<u64>,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    *tx_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx.clone());
    for m in hello {
        drop(tx.send(m));
    }
    let mut writer = tokio::spawn(async move {
        let mut sent_bye = false;
        while let Some(m) = rx.recv().await {
            let bye = matches!(m, Msg::Bye);
            if write_msg(&mut send, &m).await.is_err() {
                break;
            }
            if bye {
                drop(send.finish());
                sent_bye = true;
                break;
            }
        }
        sent_bye
    });
    let emit = |ev: Vec<GuestEvent>| {
        for e in ev {
            listener.on_event(LiveEvent::Guest(e));
        }
    };
    let (mut inbox, reader) = spawn_reader(recv);
    let mut iv = tokio::time::interval(Duration::from_millis(50));
    let mut conn_activity_ns = mono_now_ns();
    let mut net_changed_ns = None;
    let mut writer_done = false;
    let mut sent_bye = false;
    loop {
        tokio::select! {
            // A dead outbound side means pings and resyncs no longer reach
            // the host: drop this connection so the retry path reconnects.
            res = &mut writer => {
                writer_done = true;
                sent_bye = res.unwrap_or(false);
                break;
            }
            m = inbox.recv() => {
                let Some(m) = m else { break };
                let now = mono_now_ns();
                let ev = {
                    let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
                    let (mut out, mut ev) = s.on_message(m, now);
                    let heard = s.last_heard_ns();
                    if heard > conn_activity_ns {
                        conn_activity_ns = heard;
                    }
                    if ev.iter().any(|e| matches!(e, GuestEvent::Joined { .. })) {
                        let (ping_out, ping_ev) = s.tick(now);
                        out.extend(ping_out);
                        ev.extend(ping_ev);
                    }
                    // Queued under the lock, like `LiveGuest::set_ready_target`,
                    // so a newer `Ready` can never be overtaken by this one.
                    for m in out {
                        drop(tx.send(m));
                    }
                    ev
                };
                emit(ev);
            }
            _ = iv.tick() => {
                let now = mono_now_ns();
                let (out, ev) = state.lock().unwrap_or_else(PoisonError::into_inner).tick(now);
                for m in out {
                    drop(tx.send(m));
                }
                emit(ev);
                if connection_went_silent(now, conn_activity_ns, net_changed_ns) {
                    break;
                }
            }
            Ok(()) = net_rx.changed() => net_changed_ns = Some(mono_now_ns()),
            () = stop.wait() => break,
        }
        if finished(&state.lock().unwrap_or_else(PoisonError::into_inner)) {
            break;
        }
    }
    *tx_slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
    drop(tx);
    if !writer_done
        && let Ok(Ok(bye)) = tokio::time::timeout(Duration::from_millis(500), writer).await
    {
        sent_bye = bye;
    }
    if sent_bye {
        // Wait briefly for the host to process Bye and close the connection before conn.close aborts delivery.
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            while inbox.recv().await.is_some() {}
        })
        .await;
    }
    reader.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_prefers_project_relay_then_n0() {
        let cfg = NetConfig { relays: DEFAULT_RELAYS.iter().map(|s| (*s).to_owned()).collect(), n0_fallback: true };
        let RelayMode::Custom(map) = cfg.relay_mode() else { panic!() };
        let urls: Vec<RelayUrl> = map.urls();
        assert!(urls.len() > 1);
        assert!(urls.iter().any(|u| u.as_str().contains("iroh-svc.com")));
        let only = NetConfig { relays: vec![], n0_fallback: false };
        assert_eq!(only.relay_mode(), RelayMode::Default);
    }

    #[test]
    fn invalid_relays_without_fallback_do_not_use_public_relays() {
        let cfg = NetConfig { relays: vec!["not a url".into()], n0_fallback: false };
        assert_eq!(cfg.relay_mode(), RelayMode::Disabled);
    }

    #[test]
    fn host_ticket_with_long_name_still_parses() {
        let state = HostSession::new("x".repeat(100_000), 0);
        let t = host_ticket(&state, "addr".repeat(100));
        assert_eq!(t.name.as_deref().map(|n| n.chars().count()), Some(40));
        assert!(super::super::ticket::Ticket::parse(&t.to_url()).is_ok());
    }

    fn sender() -> Outbox {
        Outbox::new().0
    }

    fn frame(m: &Msg) -> EncodedFrame {
        EncodedFrame::encode(m).expect("encode frame")
    }

    fn recv_msg(rx: &mut mpsc::Receiver<EncodedFrame>) -> Result<Msg, mpsc::error::TryRecvError> {
        let f = rx.try_recv()?;
        Ok(proto::decode(&f.bytes[4..]).expect("decode frame"))
    }

    #[test]
    fn guest_that_stops_reading_is_kicked() {
        let (out, mut rx) = Outbox::new();
        for _ in 0..OUT_BUFFER {
            out.send(frame(&Msg::Bye));
        }
        assert!(!out.kicked.is_set(), "a full but not overflowing buffer is fine");
        out.send(frame(&Msg::Bye));
        assert!(out.kicked.is_set(), "overflow disconnects the guest");
        // Memory stays bounded: nothing beyond the buffer was queued.
        let mut n = 0;
        while rx.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, OUT_BUFFER);
    }

    #[test]
    fn guest_whose_writer_died_is_kicked() {
        let (out, rx) = Outbox::new();
        drop(rx);
        out.send(frame(&Msg::Bye));
        assert!(out.kicked.is_set(), "a dead outbound stream disconnects the guest so it reconnects");
    }

    #[test]
    fn stale_connection_does_not_remove_newer_one() {
        let peers: Peers = Arc::default();
        peers.lock().unwrap().insert("g".into(), (1, sender()));
        // Guest reconnects: new connection (token 2) takes over the entry.
        peers.lock().unwrap().insert("g".into(), (2, sender()));
        assert!(!unregister(&peers, "g", 1), "old handler must not remove the new entry");
        assert!(peers.lock().unwrap().contains_key("g"));
        assert!(unregister(&peers, "g", 2));
        assert!(peers.lock().unwrap().is_empty());
    }

    #[test]
    fn unaccepted_connection_gets_only_its_own_replies() {
        let peers: Peers = Arc::default();
        let (atx, mut arx) = Outbox::new();
        peers.lock().unwrap().insert("accepted".into(), (1, atx));
        let (utx, mut urx) = Outbox::new();
        let outs = vec![
            super::super::session::Out { to: To::All, msg: Msg::Bye },
            super::super::session::Out { to: To::Peer("stranger".into()), msg: Msg::Reject { reason: RejectReason::BadSecret, proto: PROTO_VERSION } },
        ];
        route_from(&peers, outs, Some(("stranger", &utx)));
        assert!(matches!(recv_msg(&mut arx), Ok(Msg::Bye)));
        assert!(matches!(recv_msg(&mut urx), Ok(Msg::Reject { .. })), "reject reaches the caller");
        assert!(urx.try_recv().is_err(), "broadcast does not reach an unaccepted connection");
    }

    #[test]
    fn stop_seen_by_late_waiter() {
        let stop = Stop::default();
        assert!(stop.trigger());
        assert!(!stop.trigger());
        runtime().block_on(async { tokio::time::timeout(Duration::from_secs(1), stop.wait()).await.expect("late waiter sees stop") });
    }

    #[derive(Default)]
    struct Rec(Mutex<Vec<LiveEvent>>);
    impl LiveListener for Rec {
        fn on_event(&self, ev: LiveEvent) {
            self.0.lock().unwrap().push(ev);
        }
    }

    #[test]
    fn guest_list_is_reported_once_per_change() {
        let state = Mutex::new(HostSession::new("Host".into(), 0));
        let secret = state.lock().unwrap().secret.clone();
        let hello = |name: &str| Msg::Hello { proto: PROTO_VERSION, secret: secret.clone(), name: name.into(), reports_ready: false };
        let (reported, rec) = (Reported::default(), Rec::default());
        let names = || -> Vec<Vec<String>> {
            let evs = rec.0.lock().unwrap();
            evs.iter().filter_map(|e| if let LiveEvent::Guests(g) = e { Some(g.iter().map(|g| g.name.clone()).collect()) } else { None }).collect()
        };
        let step = |peer: &str, m: Msg, now_s: i64| {
            drop(state.lock().unwrap().on_message(peer, m, now_s * 1_000_000_000));
            report_guests(&reported, &state, &rec);
        };
        // A message before Hello changes nothing and reports nothing.
        step("x", Msg::Ping { id: 1, t0: 0 }, 0);
        assert!(names().is_empty());
        step("a", hello("A"), 1);
        // Another connection's traffic does not repeat the list.
        step("a", Msg::Ping { id: 2, t0: 0 }, 2);
        assert_eq!(names(), [["A"]]);
        // Same count, other members: one guest leaves, another joins.
        state.lock().unwrap().peer_disconnected("a");
        step("b", hello("B"), 3);
        // Same count, same peer, new name.
        step("b", hello("B2"), 10);
        assert_eq!(names(), [vec!["A"], vec!["B"], vec!["B2"]]);
    }

    #[test]
    fn rate_limited_hello_does_not_register_connection() {
        use super::super::HEARTBEAT_NS;
        use super::super::session::{HELLO_RETRY_NS, RESYNC_MIN_NS};
        let state = Mutex::new(HostSession::new("Host".into(), 0));
        let secret = state.lock().expect("state").secret.clone();
        let hello = || Msg::Hello { proto: PROTO_VERSION, secret: secret.clone(), name: "Guest".into(), reports_ready: false };
        let peers: Peers = Arc::default();

        let t0 = HEARTBEAT_NS;
        let (tx1, mut rx1) = Outbox::new();
        let mut conn1 = GuestConn { peer: "g".into(), token: 1, tx: tx1, registered: false };
        conn1.on_message(&state, &peers, hello(), t0);
        assert!(conn1.registered);
        assert!(matches!(recv_msg(&mut rx1), Ok(Msg::Welcome { .. })));

        // Reconnect arrives within RESYNC_MIN_NS while conn1 is still open:
        // host drops Hello silently, so conn2 must NOT register or steal peers["g"].
        let (tx2, mut rx2) = Outbox::new();
        let mut conn2 = GuestConn { peer: "g".into(), token: 2, tx: tx2, registered: false };
        conn2.on_message(&state, &peers, hello(), t0 + RESYNC_MIN_NS / 5);
        assert!(!conn2.registered);
        assert_eq!(peers.lock().expect("peers").get("g").map(|(t, _)| *t), Some(1));
        assert!(matches!(rx2.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

        // Broadcasts reach conn1 only, never unregistered conn2.
        let hb = state.lock().expect("state").tick(t0 + RESYNC_MIN_NS / 2);
        route(&peers, hb);
        assert!(matches!(recv_msg(&mut rx1), Ok(Msg::Heartbeat { .. })));
        assert!(matches!(rx2.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

        // Non-Hello messages from unregistered conn2 are ignored (no Pong to conn1,
        // no Resync bumping last_resync_ns right before the Hello retry).
        conn2.on_message(&state, &peers, Msg::Resync { have: 0 }, t0 + HELLO_RETRY_NS - 2);
        conn2.on_message(&state, &peers, Msg::Ping { id: 1, t0: 0 }, t0 + HELLO_RETRY_NS - 1);
        assert!(matches!(rx1.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        assert!(matches!(rx2.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

        // Once conn2 retries Hello after HELLO_RETRY_NS, it receives Welcome and takes over.
        conn2.on_message(&state, &peers, hello(), t0 + HELLO_RETRY_NS);
        assert!(conn2.registered);
        assert_eq!(peers.lock().expect("peers").get("g").map(|(t, _)| *t), Some(2));
        assert!(matches!(recv_msg(&mut rx2), Ok(Msg::Welcome { .. })));

        // conn1 later closing does not drop the guest now owned by conn2.
        assert!(!conn1.disconnect(&state, &peers));
        assert_eq!(state.lock().expect("state").guests().len(), 1);
        assert_eq!(peers.lock().expect("peers").get("g").map(|(t, _)| *t), Some(2));
    }

    #[test]
    fn rejected_reconnect_and_old_disconnect_preserve_correct_owner() {
        use super::super::session::RESYNC_MIN_NS;
        let state = Mutex::new(HostSession::new("Host".into(), 0));
        let secret = state.lock().expect("state").secret.clone();
        let hello = |s: &str| Msg::Hello { proto: PROTO_VERSION, secret: s.into(), name: "Guest".into(), reports_ready: false };
        let peers: Peers = Arc::default();

        let (tx1, mut rx1) = Outbox::new();
        let mut conn1 = GuestConn { peer: "g".into(), token: 1, tx: tx1, registered: false };
        conn1.on_message(&state, &peers, hello(&secret), 0);
        assert!(matches!(recv_msg(&mut rx1), Ok(Msg::Welcome { .. })));

        // A second connection with a bad secret gets Reject itself without affecting conn1.
        let (tx_bad, mut rx_bad) = Outbox::new();
        let mut bad = GuestConn { peer: "g".into(), token: 2, tx: tx_bad, registered: false };
        bad.on_message(&state, &peers, hello("wrong"), RESYNC_MIN_NS);
        assert!(!bad.registered);
        assert!(matches!(recv_msg(&mut rx_bad), Ok(Msg::Reject { reason: RejectReason::BadSecret, .. })));
        assert!(matches!(rx1.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        assert!(!bad.disconnect(&state, &peers));
        assert_eq!(state.lock().expect("state").guests().len(), 1);

        // Refresh conn1's rate limit so conn2's first Hello is dropped, then disconnect conn1.
        conn1.on_message(&state, &peers, hello(&secret), RESYNC_MIN_NS);
        assert!(matches!(recv_msg(&mut rx1), Ok(Msg::Welcome { .. })));

        let (tx2, mut rx2) = Outbox::new();
        let mut conn2 = GuestConn { peer: "g".into(), token: 3, tx: tx2, registered: false };
        conn2.on_message(&state, &peers, hello(&secret), RESYNC_MIN_NS + 10);
        assert!(!conn2.registered);
        assert!(conn1.disconnect(&state, &peers));
        assert!(state.lock().expect("state").guests().is_empty());

        // The snapshot rate limit outlives disconnect, so an immediate retry is still dropped
        // and the next retry after RESYNC_MIN_NS succeeds.
        conn2.on_message(&state, &peers, hello(&secret), RESYNC_MIN_NS + 20);
        assert!(!conn2.registered);
        conn2.on_message(&state, &peers, hello(&secret), 2 * RESYNC_MIN_NS);
        assert!(conn2.registered);
        assert!(matches!(recv_msg(&mut rx2), Ok(Msg::Welcome { .. })));
        assert_eq!(state.lock().expect("state").guests().len(), 1);
    }

    #[test]
    fn stale_connection_bye_does_not_remove_reconnected_guest() {
        use super::super::session::RESYNC_MIN_NS;
        let hello = |s: &str| Msg::Hello { proto: super::super::PROTO_VERSION, secret: s.into(), name: "g".into(), reports_ready: false };
        let state = Arc::new(Mutex::new(HostSession::new("H".into(), 0)));
        let secret = state.lock().expect("state").secret.clone();
        let peers: Peers = Arc::default();

        let (tx1, mut rx1) = Outbox::new();
        let mut conn1 = GuestConn { peer: "g".into(), token: 1, tx: tx1, registered: false };
        conn1.on_message(&state, &peers, hello(&secret), 0);
        assert!(conn1.registered);
        assert!(matches!(recv_msg(&mut rx1), Ok(Msg::Welcome { .. })));

        // Guest reconnects on a new connection and takes ownership of the peer entry.
        let (tx2, mut rx2) = Outbox::new();
        let mut conn2 = GuestConn { peer: "g".into(), token: 2, tx: tx2, registered: false };
        conn2.on_message(&state, &peers, hello(&secret), RESYNC_MIN_NS);
        assert!(conn2.registered);
        assert!(matches!(recv_msg(&mut rx2), Ok(Msg::Welcome { .. })));
        assert!(conn1.tx.kicked.is_set(), "the superseded connection is closed instead of lingering");
        assert!(!conn2.tx.kicked.is_set());

        // A buffered Bye on the stale connection must be ignored and keep conn2's guest intact.
        conn1.on_message(&state, &peers, Msg::Bye, RESYNC_MIN_NS + 10);
        assert!(!conn1.disconnect(&state, &peers));
        assert_eq!(state.lock().expect("state").guests().len(), 1);
        assert!(!state.lock().expect("state").peers_unreachable(RESYNC_MIN_NS + 20));
    }

    #[test]
    fn silent_reconnect_threshold_triggers_before_timeouts() {
        use super::super::{HEARTBEAT_NS, HOST_TIMEOUT_NS, JOIN_TIMEOUT_NS};
        assert!(SILENT_RECONNECT_NS > 2 * HEARTBEAT_NS);
        assert!(SILENT_RECONNECT_NS < JOIN_TIMEOUT_NS);
        assert!(JOIN_TIMEOUT_NS < HOST_TIMEOUT_NS);
        assert!(HOST_QUIET_NS > HEARTBEAT_NS && HOST_QUIET_NS < SILENT_RECONNECT_NS);
        assert!(!connection_went_silent(10 * SILENT_RECONNECT_NS, 10 * SILENT_RECONNECT_NS - SILENT_RECONNECT_NS + 1, None));
        assert!(connection_went_silent(10 * SILENT_RECONNECT_NS, 9 * SILENT_RECONNECT_NS, None));
    }

    #[test]
    fn network_change_shortens_the_silence_deadline() {
        let s = 1_000_000_000;
        // Heard at 10 s, network changed at 11 s: redial once nothing came for HOST_QUIET_NS after the change.
        assert!(!connection_went_silent(11 * s + HOST_QUIET_NS - 1, 10 * s, Some(11 * s)));
        assert!(connection_went_silent(11 * s + HOST_QUIET_NS, 10 * s, Some(11 * s)));
        // A host message after the change clears it.
        assert!(!connection_went_silent(11 * s + HOST_QUIET_NS, 12 * s, Some(11 * s)));
    }

    /// A relay that answers iroh's latency probes, so it becomes the home
    /// relay, but fails every relay connection. Sends the time of each one.
    async fn failing_relay() -> (u16, mpsc::UnboundedReceiver<std::time::Instant>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let port = listener.local_addr().expect("address").port();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut b = [0u8; 512];
                    let n = c.read(&mut b).await.unwrap_or(0);
                    if b[..n].starts_with(b"GET /ping") {
                        drop(c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await);
                    } else if b[..n].starts_with(b"GET /relay") {
                        let _sent = tx.send(std::time::Instant::now());
                    }
                });
            }
        });
        (port, rx)
    }

    #[test]
    fn rebound_endpoint_dials_a_relay_iroh_is_backing_off_from() {
        runtime().block_on(async {
            let (port, mut dials) = failing_relay().await;
            let cfg = NetConfig { relays: vec![format!("http://127.0.0.1:{port}/")], n0_fallback: false };
            let ep = bind(&cfg, Vec::new(), None).await.expect("bind");
            let start = std::time::Instant::now();
            // After a failed dial this late, iroh waits at least 10 s before the next one.
            while dials.recv().await.expect("relay running") < start + Duration::from_secs(17) {}
            let fresh = rebind_if_relay_down(&ep, &cfg).await.expect("the relay is down, so the endpoint is rebound");
            assert_eq!(fresh.id(), ep.id(), "the host must see the same guest");
            assert!(tokio::time::timeout(Duration::from_secs(7), dials.recv()).await.is_ok(), "nothing dialed the relay soon after the rebind");
            fresh.close().await;
            ep.close().await;
        });
    }

    /// Real iroh connection between two endpoints on this machine. Needs
    /// network (relays / address lookup), so it is ignored by default:
    /// `cargo test -p tonearm-core --features live-net -- --ignored live_loopback`
    #[test]
    #[ignore = "needs network"]
    fn live_loopback() {
        let cfg = NetConfig::default();
        let hl = Arc::new(Rec::default());
        let host = LiveHost::start("Host".into(), &cfg, hl.clone()).unwrap();
        host.replace_queue(vec!["1".into(), "2".into(), "3".into()]).unwrap();
        let q = host.state.lock().unwrap().queue_items().to_vec();
        host.set_playback(Some(q[1].item_id.clone()), Some("2".into()), 30_000, true);
        let gl = Arc::new(Rec::default());
        let guest = LiveGuest::join(&host.ticket_url(), "Guest".into(), &cfg, gl.clone()).unwrap();
        let mut target = None;
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(100));
            target = guest.target(0);
            if target.is_some() {
                break;
            }
        }
        let t = target.expect("guest calibrated and got the anchor");
        assert_eq!(t.track_id.as_deref(), Some("2"));
        assert_eq!(guest.queue().len(), 3);
        assert!(hl.0.lock().unwrap().iter().any(|e| matches!(e, LiveEvent::Guests(g) if g.len() == 1)));
        // A network change hint on a healthy link keeps the connection: heartbeats keep arriving.
        guest.network_change();
        std::thread::sleep(Duration::from_millis(u64::try_from(HOST_QUIET_NS / 1_000_000).unwrap() + 1_500));
        assert!(!gl.0.lock().unwrap().contains(&LiveEvent::Reconnecting), "healthy link was dropped after a network change");
        assert!(guest.target(0).is_some());
        host.end();
        std::thread::sleep(Duration::from_secs(2));
        assert!(gl.0.lock().unwrap().contains(&LiveEvent::Guest(GuestEvent::Ended(EndReason::HostEnded))));
    }
}
