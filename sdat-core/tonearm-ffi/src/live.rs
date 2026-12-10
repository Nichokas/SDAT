//! Listen Together for Swift: host/guest handles over `tonearm_core::live`.

use std::sync::Arc;

use tonearm_core::live::drift::Correction;
use tonearm_core::live::net::{self, LiveEvent, LiveListener, NetConfig};
use tonearm_core::live::proto::{EndReason, GuestCommand, ReadyTarget, RejectReason};
use tonearm_core::live::session::{GuestEvent, LinkState, Refusal};

use crate::FfiError;

#[derive(Debug, Clone, uniffi::Record)]
pub struct LiveGuestInfo {
    pub peer: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LiveEnd {
    /// The host ended the session.
    HostEnded,
    /// Lost contact with the host.
    HostLost,
    /// Never got in: the host is down or the invitation is stale.
    Unreachable,
    Left,
    /// Host refused: wrong or old invitation.
    BadInvite,
    /// Host runs another protocol version: update SDAT.
    Incompatible,
    Full,
}

/// Playback request from a guest (host side) or to the host (guest side).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum LiveCommand {
    Play,
    Pause,
    Next,
    /// Append these TIDAL track ids to the shared queue (max 50, digits only).
    Enqueue { track_ids: Vec<String> },
    /// Move the shared playback to this position (ms).
    Seek { position_ms: i64 },
    /// Move a shared queue entry right after `after` (`None`: the front).
    /// Entries are the `item_id`s of the shared queue. The host checked
    /// that both are in the queue it last published and that `item_id` is
    /// not the playing entry.
    Move { item_id: String, after: Option<String> },
    /// Take a shared queue entry out (never the playing one).
    Remove { item_id: String },
}

fn command_of(c: GuestCommand) -> Option<LiveCommand> {
    Some(match c {
        GuestCommand::Play => LiveCommand::Play,
        GuestCommand::Pause => LiveCommand::Pause,
        GuestCommand::Next => LiveCommand::Next,
        GuestCommand::Enqueue { track_ids } => LiveCommand::Enqueue { track_ids },
        GuestCommand::Seek { position_ms } => LiveCommand::Seek { position_ms },
        GuestCommand::Move { item_id, after } => LiveCommand::Move { item_id, after },
        GuestCommand::Remove { item_id } => LiveCommand::Remove { item_id },
        GuestCommand::Unknown => return None,
    })
}

fn to_core(c: LiveCommand) -> GuestCommand {
    match c {
        LiveCommand::Play => GuestCommand::Play,
        LiveCommand::Pause => GuestCommand::Pause,
        LiveCommand::Next => GuestCommand::Next,
        LiveCommand::Enqueue { track_ids } => GuestCommand::Enqueue { track_ids },
        LiveCommand::Seek { position_ms } => GuestCommand::Seek { position_ms },
        LiveCommand::Move { item_id, after } => GuestCommand::Move { item_id, after },
        LiveCommand::Remove { item_id } => GuestCommand::Remove { item_id },
    }
}

/// What became of a guest playback request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LiveSendOutcome {
    /// Sent, or for a seek, sent once seeking settles.
    Sent,
    /// The link to the host is down (or not up yet).
    Unreachable,
    /// The host does not allow guest playback control.
    NotAllowed,
    Invalid,
    /// Too many requests just now; room frees up within two seconds.
    Busy,
}

fn outcome(r: Result<(), Refusal>) -> LiveSendOutcome {
    match r {
        Ok(()) => LiveSendOutcome::Sent,
        Err(Refusal::Unreachable) => LiveSendOutcome::Unreachable,
        Err(Refusal::NotAllowed) => LiveSendOutcome::NotAllowed,
        Err(Refusal::Invalid) => LiveSendOutcome::Invalid,
        Err(Refusal::Busy) => LiveSendOutcome::Busy,
    }
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum LiveUpdate {
    Guests { guests: Vec<LiveGuestInfo> },
    PeersUnreachable { unreachable: bool },
    Joined { host_name: String },
    QueueChanged,
    PlaybackChanged,
    Reconnecting,
    Ended { reason: LiveEnd },
}

/// Implemented in Swift; called from a background thread.
#[uniffi::export(with_foreign)]
pub trait LiveObserver: Send + Sync {
    fn on_update(&self, update: LiveUpdate);
}

/// Guest playback control, kept apart from [`LiveObserver`] so adding it
/// does not change [`LiveUpdate`]. Implemented in Swift; called from a
/// background thread. Install it with `set_control_observer`.
#[uniffi::export(with_foreign)]
pub trait LiveControlObserver: Send + Sync {
    /// Guest: the host allowed (`true`) or forbade guest playback control.
    fn on_control_changed(&self, allowed: bool);
    /// Host: a guest asked for a playback change. Permission, validation
    /// and rate limits are already checked; apply it through the normal
    /// player path, which then updates every guest.
    fn on_guest_command(&self, peer: String, name: String, command: LiveCommand);
}

/// Host: guest Play Next, kept apart from [`LiveControlObserver`] so apps
/// that do not handle it are unaffected (they keep getting `Enqueue`).
/// Install it with `LiveHost::set_play_next_observer`.
#[uniffi::export(with_foreign)]
pub trait LivePlayNextObserver: Send + Sync {
    /// A guest asked to play these tracks next (permission, validation and
    /// rate limits already checked). Insert them at
    /// `index_of_playing + 1 + LiveHost::play_next_offset(track_ids)`.
    fn on_guest_play_next(&self, peer: String, name: String, track_ids: Vec<String>);
}

type PlayNextSlot = Arc<std::sync::Mutex<Option<Arc<dyn LivePlayNextObserver>>>>;

type ControlSlot = Arc<std::sync::Mutex<Option<Arc<dyn LiveControlObserver>>>>;

fn control(slot: &ControlSlot) -> Option<Arc<dyn LiveControlObserver>> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct LiveRelayConfig {
    /// Preferred relay URLs; empty uses the built-in default.
    pub relays: Vec<String>,
    pub n0_fallback: bool,
}

fn cfg(c: Option<LiveRelayConfig>) -> NetConfig {
    match c {
        Some(c) if !c.relays.is_empty() => NetConfig { relays: c.relays, n0_fallback: c.n0_fallback },
        Some(c) => NetConfig { n0_fallback: c.n0_fallback, ..NetConfig::default() },
        None => NetConfig::default(),
    }
}

struct Bridge(Arc<dyn LiveObserver>, ControlSlot, PlayNextSlot);

fn end_of(r: EndReason) -> LiveEnd {
    match r {
        EndReason::HostEnded | EndReason::Other => LiveEnd::HostEnded,
        EndReason::HostLost => LiveEnd::HostLost,
        EndReason::Unreachable => LiveEnd::Unreachable,
        EndReason::Left => LiveEnd::Left,
    }
}

fn reject_of(r: RejectReason) -> LiveEnd {
    match r {
        RejectReason::IncompatibleVersion => LiveEnd::Incompatible,
        RejectReason::Full => LiveEnd::Full,
        RejectReason::BadSecret | RejectReason::Other => LiveEnd::BadInvite,
    }
}

impl LiveListener for Bridge {
    fn on_event(&self, ev: LiveEvent) {
        let u = match ev {
            LiveEvent::Command(c) => {
                let next = if c.next { self.2.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() } else { None };
                match (next, command_of(c.cmd)) {
                    (Some(p), Some(LiveCommand::Enqueue { track_ids })) => p.on_guest_play_next(c.peer, c.name, track_ids),
                    (_, Some(command)) => {
                        if let Some(o) = control(&self.1) {
                            o.on_guest_command(c.peer, c.name, command);
                        }
                    }
                    (_, None) => {}
                }
                return;
            }
            LiveEvent::Guest(GuestEvent::ControlChanged(allowed)) => {
                if let Some(o) = control(&self.1) {
                    o.on_control_changed(allowed);
                }
                return;
            }
            LiveEvent::Guests(g) => LiveUpdate::Guests { guests: g.into_iter().map(|g| LiveGuestInfo { peer: g.peer, name: g.name }).collect() },
            LiveEvent::PeersUnreachable(unreachable) => LiveUpdate::PeersUnreachable { unreachable },
            LiveEvent::Reconnecting => LiveUpdate::Reconnecting,
            LiveEvent::Guest(GuestEvent::Joined { host_name }) => LiveUpdate::Joined { host_name },
            LiveEvent::Guest(GuestEvent::QueueChanged) => LiveUpdate::QueueChanged,
            LiveEvent::Guest(GuestEvent::PlaybackChanged) => LiveUpdate::PlaybackChanged,
            LiveEvent::Guest(GuestEvent::Ended(r)) => LiveUpdate::Ended { reason: end_of(r) },
            LiveEvent::Guest(GuestEvent::Rejected(r)) => LiveUpdate::Ended { reason: reject_of(r) },
        };
        self.0.on_update(u);
    }
}

fn err(e: net::NetError) -> FfiError {
    FfiError::Other { detail: e.to_string() }
}

/// A session this device hosts.
#[derive(uniffi::Object)]
pub struct LiveHost(net::LiveHost, ControlSlot, PlayNextSlot);

impl std::fmt::Debug for LiveHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LiveHost").field(&self.0).finish_non_exhaustive()
    }
}

#[uniffi::export]
impl LiveHost {
    /// Opens a session (blocks up to ~5 s while the endpoint goes online).
    #[uniffi::constructor]
    pub async fn start(name: String, relays: Option<LiveRelayConfig>, observer: Arc<dyn LiveObserver>) -> Result<Arc<Self>, FfiError> {
        let c = cfg(relays);
        let slot = ControlSlot::default();
        let next = PlayNextSlot::default();
        let bridge = Arc::new(Bridge(observer, slot.clone(), Arc::clone(&next)));
        let h = blocking::unblock(move || net::LiveHost::start(name, &c, bridge)).await.map_err(err)?;
        Ok(Arc::new(Self(h, slot, next)))
    }
    /// `sdat://join/...`, for the QR code.
    pub fn invite_url(&self) -> String {
        self.0.ticket_url()
    }
    pub fn guests(&self) -> Vec<LiveGuestInfo> {
        self.0.guests().into_iter().map(|g| LiveGuestInfo { peer: g.peer, name: g.name }).collect()
    }
    pub fn peers_unreachable(&self) -> bool {
        self.0.peers_unreachable()
    }
    /// Every joined guest, and each dropped one the host still waits for,
    /// with its reachability (connection diagnostics).
    pub fn guest_links(&self) -> Vec<LiveGuestLink> {
        self.0.guest_links().into_iter().map(|g| LiveGuestLink { peer: g.peer, name: g.name, reachable: g.reachable, heard_ago_ms: g.heard_ago_ms }).collect()
    }
    /// Replaces the shared queue (max 500); returns one entry id per track.
    pub fn set_queue(&self, track_ids: Vec<String>) -> Result<Vec<String>, FfiError> {
        self.0.replace_queue(track_ids).map_err(err)
    }
    /// Publishes the shared queue after the player applied a guest move or removal.
    pub fn set_queue_after_edit(&self, track_ids: Vec<String>, edit: LiveCommand) -> Result<Vec<String>, FfiError> {
        self.0.replace_queue_after_edit(track_ids, &to_core(edit)).map_err(err)
    }
    /// Replaces the shared queue from the app's whole queue with the app's
    /// own stable entry ids (max 20000; the first 500 are shared). Prefer it
    /// over `set_queue`: Play Next tracking is then exact. Pass the same
    /// entry ids to `set_playback`.
    pub fn set_queue_entries(&self, entries: Vec<LiveQueueEntry>) -> Result<(), FfiError> {
        let items = entries.into_iter().map(|e| tonearm_core::live::queue::QueueItem { item_id: e.item_id, track_id: e.track_id }).collect();
        self.0.replace_queue_entries(items).map_err(err)
    }
    /// Call on play, pause, seek and track change. `host_ready` is false
    /// when the host is still preparing the position of a held track.
    pub fn set_playback(&self, item_id: Option<String>, track_id: Option<String>, position_ms: i64, playing: bool, host_ready: bool) {
        self.0.set_playback_with_readiness(item_id, track_id, position_ms, playing, host_ready);
    }
    /// Whether a new track is waiting for reachable guests to be ready.
    /// Keep the player paused while it waits and resume once it is `false`.
    /// Meanwhile keep calling `set_playback` with
    /// `playing: true`; `playing: false` (the user paused) ends the wait.
    pub fn playback_held(&self) -> bool {
        self.0.playback_held()
    }

    /// Starts a held track when the host explicitly presses Play.
    pub fn start_held_playback(&self) {
        self.0.start_held_playback();
    }
    /// Receives guest commands (dropped while none is installed).
    pub fn set_control_observer(&self, observer: Option<Arc<dyn LiveControlObserver>>) {
        *self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = observer;
    }
    /// Lets guests play/pause, skip, add, reorder and remove tracks (off by default).
    pub fn set_guest_control(&self, allowed: bool) {
        self.0.set_guest_control(allowed);
    }
    pub fn guest_control(&self) -> bool {
        self.0.guest_control()
    }
    /// Receives guest Play Next (off while none is installed: guests then
    /// append). Guests already joined are told about the change.
    pub fn set_play_next_observer(&self, observer: Option<Arc<dyn LivePlayNextObserver>>) {
        // Under the slot lock, and the slot is filled before the host
        // accepts Play Next (and emptied after it stops), so a request
        // accepted as Play Next always finds the observer. Only a request
        // already in flight while the app removes the observer is handed
        // over as a plain enqueue, which is what the app now wants.
        let mut slot = self.2.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let on = observer.is_some();
        if on {
            *slot = observer;
            self.0.set_play_next(true);
        } else {
            self.0.set_play_next(false);
            *slot = None;
        }
    }
    /// Offset after the playing entry at which to insert these guest Play
    /// Next tracks; keeps several requests in order. Call `set_queue` after
    /// each insertion so the next offset sees it.
    pub fn play_next_offset(&self, track_ids: Vec<String>) -> u32 {
        u32::try_from(self.0.play_next_offset(&track_ids)).unwrap_or(u32::MAX)
    }
    /// Notifies iroh that network interfaces changed (cellular handover, tunnel exit).
    pub fn network_change(&self) {
        self.0.network_change();
    }
    pub fn end(&self) {
        self.0.end();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LiveQueueEntry {
    pub item_id: String,
    pub track_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LiveTrackDuration {
    pub track_id: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct LiveTarget {
    pub item_id: Option<String>,
    pub track_id: Option<String>,
    pub position_ms: i64,
    pub playing: bool,
    pub preparation_revision: Option<u64>,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum LiveCorrection {
    None,
    Rate { rate: f64 },
    Seek { position_ms: i64 },
}

/// What a guest keeps whole in its audio cache, most urgent first: `playing`, then the next few of `upcoming`.
#[uniffi::export]
pub fn live_guest_fills(playing: Option<String>, upcoming: Vec<String>) -> Vec<String> {
    tonearm_core::live::guest_fills(playing.as_deref(), &upcoming)
}

/// A session this device joined.
#[derive(uniffi::Object)]
pub struct LiveGuest(net::LiveGuest, ControlSlot);

impl std::fmt::Debug for LiveGuest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LiveGuest").field(&self.0).finish_non_exhaustive()
    }
}

#[uniffi::export]
impl LiveGuest {
    /// Starts joining from an `sdat://join/...` link or QR content.
    #[uniffi::constructor]
    pub fn join(invite: String, name: String, relays: Option<LiveRelayConfig>, observer: Arc<dyn LiveObserver>) -> Result<Arc<Self>, FfiError> {
        let slot = ControlSlot::default();
        let g = net::LiveGuest::join(&invite, name, &cfg(relays), Arc::new(Bridge(observer, slot.clone(), PlayNextSlot::default()))).map_err(err)?;
        Ok(Arc::new(Self(g, slot)))
    }
    pub fn host_name(&self) -> String {
        self.0.host_name()
    }
    /// Shared queue in order; `item_id` matches [`LiveTarget::item_id`], so
    /// repeated tracks can be told apart.
    pub fn queue(&self) -> Vec<LiveQueueEntry> {
        self.0.queue().into_iter().map(|i| LiveQueueEntry { item_id: i.item_id, track_id: i.track_id }).collect()
    }
    /// Shared queue as track ids, in order.
    pub fn queue_track_ids(&self) -> Vec<String> {
        self.0.queue().into_iter().map(|i| i.track_id).collect()
    }
    /// Supplies known track durations (ms) so `target` can advance through the
    /// shared queue while the host is unreachable (e.g. inside a tunnel).
    pub fn set_track_durations(&self, durations: Vec<LiveTrackDuration>) {
        self.0.set_track_durations(durations.into_iter().map(|d| (d.track_id, d.duration_ms)).collect());
    }
    /// Where the player should be now; `None` until synced.
    pub fn target(&self, latency_ms: i64) -> Option<LiveTarget> {
        self.0.target(latency_ms).map(|t| LiveTarget {
            item_id: t.item_id, track_id: t.track_id, position_ms: t.position_ms, playing: t.playing, preparation_revision: t.preparation_revision,
        })
    }
    /// Drift correction for a player at `actual_ms` on the target track. Only
    /// `None` or `Seek` (errors above a few seconds) are returned; `Rate` is
    /// never produced and exists only for API compatibility.
    pub fn correction(&self, latency_ms: i64, actual_ms: i64) -> LiveCorrection {
        match self.0.correction(latency_ms, actual_ms) {
            Correction::None => LiveCorrection::None,
            Correction::Rate(rate) => LiveCorrection::Rate { rate },
            Correction::Seek(position_ms) => LiveCorrection::Seek { position_ms },
        }
    }
    /// No effect any more: the drift policy never changes the rate. Kept for
    /// API compatibility.
    pub fn set_seek_only(&self, on: bool) {
        self.0.set_seek_only(on);
    }
    /// Hears when the host allows or forbids guest control. Read
    /// [`Self::guest_control`] after installing it for the current value.
    pub fn set_control_observer(&self, observer: Option<Arc<dyn LiveControlObserver>>) {
        *self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = observer;
    }
    /// Whether the host allows our playback commands (lock controls otherwise).
    pub fn guest_control(&self) -> bool {
        self.0.guest_control()
    }
    /// Asks the host for a playback change. Seeks are coalesced: a burst
    /// (a scrubber) sends only the last position, once it settles.
    pub fn send_command(&self, command: LiveCommand) -> LiveSendOutcome {
        outcome(self.0.send_command(to_core(command)))
    }
    /// Whether the host places our Play Next after the playing track
    /// (otherwise `send_play_next` appends, like `Enqueue`).
    pub fn host_supports_play_next(&self) -> bool {
        self.0.host_supports_play_next()
    }
    /// Whether the host applies `LiveCommand::Seek` (older hosts ignore it).
    pub fn host_supports_seek(&self) -> bool {
        self.0.host_supports_seek()
    }
    /// Whether the host applies `LiveCommand::Move` and `Remove` (older hosts ignore them).
    pub fn host_supports_queue_edit(&self) -> bool {
        self.0.host_supports_queue_edit()
    }
    /// Reports the paused target the player has prepared, or `None` while loading.
    pub fn set_ready_target(&self, target: Option<LiveTarget>, suspended: bool) {
        let target = target.filter(|t| !t.playing).and_then(|t| {
            Some(ReadyTarget { track_id: t.track_id?, revision: t.preparation_revision })
        });
        self.0.set_ready_target(target, suspended);
    }
    /// Asks the host to play these tracks next.
    pub fn send_play_next(&self, track_ids: Vec<String>) -> LiveSendOutcome {
        outcome(self.0.send_play_next(track_ids))
    }
    /// Notifies iroh of a network interface change and wakes reconnect backoff.
    pub fn network_change(&self) {
        self.0.network_change();
    }
    pub fn leave(&self) {
        self.0.leave();
    }
    /// Connection, clock and sync diagnostics (logs and the session sheet).
    pub fn diagnostics(&self) -> LiveDiagnostics {
        let p = self.0.path();
        // Between connections the clock estimate belongs to the old one.
        let (clock_offset_ms, clock_rtt_ms) = if p.is_some() { self.0.clock_stats() } else { (None, None) };
        let l = self.0.link();
        LiveDiagnostics {
            path: match p { None => LivePath::Unknown, Some(p) if p.relay => LivePath::Relay, Some(_) => LivePath::Direct },
            path_rtt_ms: p.map(|p| p.rtt_ms),
            clock_offset_ms,
            clock_rtt_ms,
            link: match l.state {
                LinkState::Joining => LiveLinkState::Joining,
                LinkState::Connected => LiveLinkState::Connected,
                LinkState::Rejoining => LiveLinkState::Rejoining,
                LinkState::Reconnecting { down_ms } => LiveLinkState::Reconnecting { down_ms },
                LinkState::Ended => LiveLinkState::Ended,
            },
            heard_ago_ms: l.heard_ago_ms,
            reconnects: l.reconnects,
            drift_ms: l.drift_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LivePath {
    /// Not connected (or no path selected yet).
    Unknown,
    /// Direct UDP between the devices (same network or hole-punched).
    Direct,
    /// Through a relay server.
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LiveLinkState {
    /// Waiting for the host's first answer.
    Joining,
    Connected,
    /// Connected again, waiting for the host to take us back.
    Rejoining,
    /// No connection for `down_ms`; retrying.
    Reconnecting { down_ms: i64 },
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LiveDiagnostics {
    pub path: LivePath,
    pub path_rtt_ms: Option<i64>,
    /// Host clock minus local clock.
    pub clock_offset_ms: Option<i64>,
    /// Best round trip used for the clock estimate.
    pub clock_rtt_ms: Option<i64>,
    pub link: LiveLinkState,
    /// Time since the last message from the host.
    pub heard_ago_ms: i64,
    /// Connections opened again after a drop in this session.
    pub reconnects: u32,
    /// Player position minus the host's (positive: ahead) at the last drift
    /// check, from `correction`; `None` without one in the last 5 s.
    pub drift_ms: Option<i64>,
}

/// Host side: one guest's connection (diagnostics).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LiveGuestLink {
    pub peer: String,
    pub name: String,
    /// Heard from recently on an open connection.
    pub reachable: bool,
    pub heard_ago_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_map_both_ways() {
        for c in [
            LiveCommand::Play,
            LiveCommand::Pause,
            LiveCommand::Next,
            LiveCommand::Enqueue { track_ids: vec!["1".into()] },
            LiveCommand::Move { item_id: "a".into(), after: Some("b".into()) },
            LiveCommand::Remove { item_id: "a".into() },
        ] {
            assert_eq!(command_of(to_core(c.clone())), Some(c));
        }
        assert_eq!(command_of(GuestCommand::Unknown), None);
    }

    #[derive(Default)]
    struct Rec(std::sync::Mutex<Vec<String>>);
    use tonearm_core::live::session::HostCommand;
    impl LiveObserver for Rec {
        fn on_update(&self, _: LiveUpdate) {}
    }
    impl LiveControlObserver for Rec {
        fn on_control_changed(&self, _: bool) {}
        fn on_guest_command(&self, _: String, _: String, command: LiveCommand) {
            self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(format!("cmd {command:?}"));
        }
    }
    impl LivePlayNextObserver for Rec {
        fn on_guest_play_next(&self, _: String, _: String, track_ids: Vec<String>) {
            self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(format!("next {track_ids:?}"));
        }
    }

    #[test]
    fn play_next_routing() {
        // Qodo 4: a request accepted as Play Next reaches the Play Next
        // observer, even with no control observer installed; without one
        // (only while the app is removing it) it is a plain enqueue.
        let rec = Arc::new(Rec::default());
        let ev = |next| LiveEvent::Command(HostCommand { peer: "p".into(), name: "n".into(), cmd: GuestCommand::Enqueue { track_ids: vec!["1".into()] }, next });
        let next_only = Bridge(Arc::clone(&rec) as Arc<dyn LiveObserver>, ControlSlot::default(), Arc::new(std::sync::Mutex::new(Some(Arc::clone(&rec) as Arc<dyn LivePlayNextObserver>))));
        next_only.on_event(ev(true));
        let control_only = Bridge(Arc::clone(&rec) as Arc<dyn LiveObserver>, Arc::new(std::sync::Mutex::new(Some(Arc::clone(&rec) as Arc<dyn LiveControlObserver>))), PlayNextSlot::default());
        control_only.on_event(ev(true));
        control_only.on_event(ev(false));
        let got = rec.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let enq = "cmd Enqueue { track_ids: [\"1\"] }".to_owned();
        assert_eq!(got, vec!["next [\"1\"]".to_owned(), enq.clone(), enq]);
    }
}

/// Validates an invitation without joining (QR scanner feedback).
#[uniffi::export]
pub fn live_is_invite(text: String) -> bool {
    tonearm_core::live::ticket::Ticket::parse(&text).is_ok()
}
