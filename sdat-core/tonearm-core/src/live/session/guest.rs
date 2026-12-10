use std::collections::{BTreeMap, HashMap};

use super::super::clock::{ClockSync, Sample};
use super::super::drift::{Correction, DriftController, HOST_JUMP_MS};
use super::super::proto::{Anchor, EndReason, FEATURE_PLAY_NEXT, FEATURE_QUEUE_EDIT, FEATURE_READY, FEATURE_SEEK, GuestCommand, Msg, ReadyTarget, RejectReason};
use super::super::queue::{GuestApply, GuestQueue, QueueItem};
use super::super::{GUEST_RETRY_NS, HOST_QUIET_NS, JOIN_TIMEOUT_NS, MAX_QUEUE, PROTO_VERSION};
use super::{
    BURST_INTERVAL_NS, BURST_PINGS, CMD_BURST, CMD_WINDOW_NS, GAP_TIMEOUT_NS, HELLO_RETRY_NS, PING_INTERVAL_NS, SEEK_MAX_HOLD_NS, SEEK_SETTLE_NS,
    ready_set, valid_command,
};

#[derive(Debug, Clone, PartialEq)]
pub enum GuestPhase {
    Joining,
    Joined,
    Rejected(RejectReason),
    Ended(EndReason),
}

#[derive(Debug, Clone, PartialEq)]
pub enum GuestEvent {
    Joined { host_name: String },
    Rejected(RejectReason),
    QueueChanged,
    PlaybackChanged,
    /// The host allowed or forbade guest playback commands.
    ControlChanged(bool),
    Ended(EndReason),
}

/// The connection to the host as the guest sees it, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Waiting for the first `Welcome`.
    Joining,
    Connected,
    /// Connected again, waiting for the host's `Welcome`.
    Rejoining,
    /// No connection for `down_ms`.
    Reconnecting { down_ms: i64 },
    Ended,
}

/// Guest link diagnostics (see [`GuestSession::link`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestLink {
    pub state: LinkState,
    /// Time since the last message from the host.
    pub heard_ago_ms: i64,
    /// Connections opened again after a drop in this session.
    pub reconnects: u32,
    /// Player position minus the host's (positive: ahead), from the last
    /// drift check; `None` when there was none in the last [`DRIFT_FRESH_NS`].
    pub drift_ms: Option<i64>,
}

/// A drift measurement older than this is not reported (playback paused,
/// or the app stopped checking).
pub const DRIFT_FRESH_NS: i64 = 5_000_000_000;

/// Why a playback request was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not joined, rejoining after a reconnect, no open stream, or the host
    /// quiet past [`HOST_QUIET_NS`].
    Unreachable,
    /// The host does not allow guest playback commands.
    NotAllowed,
    /// Malformed (see [`valid_command`]).
    Invalid,
    /// Over the budget of [`CMD_BURST`] per [`CMD_WINDOW_NS`]; it frees up
    /// within that window.
    Busy,
}

/// A seek waiting for the scrubber to settle; a newer one replaces it.
#[derive(Debug, Clone)]
struct PendingSeek {
    position_ms: i64,
    /// The queue entry and song it was meant for: the host applies a seek to
    /// whatever plays.
    item_id: Option<String>,
    track_id: Option<String>,
    first_ns: i64,
    last_ns: i64,
}

/// Where the local player should be.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub item_id: Option<String>,
    pub track_id: Option<String>,
    pub position_ms: i64,
    pub playing: bool,
    pub preparation_revision: Option<u64>,
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools, reason = "independent host capability and state flags")]
pub struct GuestSession {
    secret: String,
    name: String,
    phase: GuestPhase,
    pub host_name: String,
    clock: ClockSync,
    queue: GuestQueue,
    anchor: Option<Anchor>,
    drift: DriftController,
    last_heard_ns: i64,
    /// When `Hello` was last sent while awaiting `Welcome`; `tick` retries it
    /// after [`HELLO_RETRY_NS`].
    hello_sent_ns: Option<i64>,
    next_ping_id: u64,
    pings_sent: u64,
    last_ping_ns: i64,
    outstanding: BTreeMap<u64, i64>,
    gap_since: Option<i64>,
    resync_sent_ns: Option<i64>,
    /// A snapshot was requested and has not arrived; `tick` retries it
    /// (the host may drop a request under [`super::RESYNC_MIN_NS`]).
    need_snapshot: bool,
    /// Whether the host currently accepts our playback commands.
    guest_control: bool,
    /// Our recent command times: the same budget as the host's, so honest
    /// commands are never dropped there and the outgoing queue stays small.
    cmd_times: std::collections::VecDeque<i64>,
    /// Sent by [`Self::tick`] once the seeks stop for [`SEEK_SETTLE_NS`], so a
    /// scrub gesture costs one command of the budget.
    pending_seek: Option<PendingSeek>,
    /// The host advertised [`FEATURE_PLAY_NEXT`].
    host_play_next: bool,
    /// The host advertised [`FEATURE_SEEK`].
    host_seek: bool,
    /// The host advertised [`FEATURE_READY`].
    host_ready: bool,
    /// The host advertised [`FEATURE_QUEUE_EDIT`].
    host_queue_edit: bool,
    ready: Option<Msg>,
    ready_sent: Option<Msg>,
    /// Known track durations (ms), supplied by the client for offline
    /// dead-reckoning through the shared queue when the host goes unreachable.
    track_durations_ms: HashMap<String, i64>,
    /// No pong since the last reconnect: the kept clock estimate still
    /// steers offline playback, but positions for the rejoined session wait
    /// for one fresh sample (a device that slept has a shifted offset).
    clock_unchecked: bool,
    /// When the connection dropped; `None` while one is open.
    down_since_ns: Option<i64>,
    reconnects: u32,
    /// Last drift measurement: (player minus host in ms, when).
    last_drift: Option<(i64, i64)>,
}

impl GuestSession {
    pub fn new(secret: String, name: String, now_ns: i64) -> Self {
        Self {
            secret,
            name,
            phase: GuestPhase::Joining,
            host_name: String::new(),
            clock: ClockSync::new(),
            queue: GuestQueue::new(),
            anchor: None,
            drift: DriftController::new(),
            last_heard_ns: now_ns,
            hello_sent_ns: Some(now_ns),
            next_ping_id: 0,
            pings_sent: 0,
            last_ping_ns: i64::MIN / 2,
            outstanding: BTreeMap::new(),
            gap_since: None,
            resync_sent_ns: None,
            need_snapshot: false,
            guest_control: false,
            cmd_times: std::collections::VecDeque::new(),
            pending_seek: None,
            host_play_next: false,
            host_seek: false,
            host_ready: false,
            host_queue_edit: false,
            ready: None,
            ready_sent: None,
            track_durations_ms: HashMap::new(),
            clock_unchecked: false,
            down_since_ns: None,
            reconnects: 0,
            last_drift: None,
        }
    }

    pub fn phase(&self) -> &GuestPhase {
        &self.phase
    }
    pub fn queue_items(&self) -> &[QueueItem] {
        &self.queue.queue().items
    }
    pub fn anchor(&self) -> Option<&Anchor> {
        self.anchor.as_ref()
    }
    pub fn clock(&self) -> &ClockSync {
        &self.clock
    }
    pub fn last_heard_ns(&self) -> i64 {
        self.last_heard_ns
    }
    pub fn mark_hello_sent(&mut self, now_ns: i64) {
        if self.hello_sent_ns.is_some() {
            self.hello_sent_ns = Some(now_ns);
        }
    }
    pub fn set_seek_only(&mut self, on: bool) {
        self.drift.seek_only = on;
    }

    /// Whether the host allows our playback commands (lock the UI otherwise).
    pub fn guest_control(&self) -> bool {
        self.guest_control
    }

    /// The message for a playback request. A seek is held (`Ok(None)`) and
    /// sent by [`Self::tick`] once seeking settles, with the latest position.
    pub fn command(&mut self, cmd: GuestCommand, now_ns: i64) -> Result<Option<Msg>, Refusal> {
        self.check(&cmd, now_ns)?;
        if let GuestCommand::Seek { position_ms } = cmd {
            let first_ns = self.pending_seek.as_ref().map_or(now_ns, |p| p.first_ns);
            let (item_id, track_id) = self.anchor.as_ref().map_or((None, None), |a| (a.item_id.clone(), a.track_id.clone()));
            self.pending_seek = Some(PendingSeek { position_ms, item_id, track_id, first_ns, last_ns: now_ns });
            return Ok(None);
        }
        self.charge(now_ns)?;
        if cmd == GuestCommand::Next {
            self.pending_seek = None;
        }
        Ok(Some(Msg::Command { cmd, next: false }))
    }

    fn check(&self, cmd: &GuestCommand, now_ns: i64) -> Result<(), Refusal> {
        // Until `Welcome` the host drops everything but `Hello` on the new connection.
        let rejoining = self.hello_sent_ns.is_some();
        if self.phase != GuestPhase::Joined || rejoining || self.host_quiet(now_ns) {
            return Err(Refusal::Unreachable);
        }
        if !self.guest_control {
            return Err(Refusal::NotAllowed);
        }
        if !valid_command(cmd) {
            return Err(Refusal::Invalid);
        }
        Ok(())
    }

    /// Takes one command from the budget.
    fn charge(&mut self, now_ns: i64) -> Result<(), Refusal> {
        while self.cmd_times.front().is_some_and(|t| now_ns - t >= CMD_WINDOW_NS) {
            self.cmd_times.pop_front();
        }
        if self.cmd_times.len() >= CMD_BURST {
            return Err(Refusal::Busy);
        }
        self.cmd_times.push_back(now_ns);
        Ok(())
    }

    /// The held seek once seeking settled (or was held [`SEEK_MAX_HOLD_NS`]).
    /// Over the budget it stays held; any other refusal drops it.
    fn flush_seek(&mut self, now_ns: i64) -> Option<Msg> {
        let p = self.pending_seek.as_ref()?;
        let playing = self.anchor.as_ref().map(|a| (a.item_id.as_ref(), a.track_id.as_ref()));
        if playing.unwrap_or((None, None)) != (p.item_id.as_ref(), p.track_id.as_ref()) {
            self.pending_seek = None;
            return None;
        }
        if now_ns - p.last_ns < SEEK_SETTLE_NS && now_ns - p.first_ns < SEEK_MAX_HOLD_NS {
            return None;
        }
        let cmd = GuestCommand::Seek { position_ms: p.position_ms };
        match self.check(&cmd, now_ns).and_then(|()| self.charge(now_ns)) {
            Ok(()) => {
                self.pending_seek = None;
                Some(Msg::Command { cmd, next: false })
            }
            Err(Refusal::Busy) => None,
            Err(_) => {
                self.pending_seek = None;
                None
            }
        }
    }

    /// Whether the host places guest Play Next after the playing track.
    /// When `false`, [`Self::play_next`] falls back to appending.
    pub fn host_supports_play_next(&self) -> bool {
        self.host_play_next
    }

    /// Whether the host applies guest seeks ([`FEATURE_SEEK`]).
    pub fn host_supports_seek(&self) -> bool {
        self.host_seek
    }

    /// Whether the host applies guest queue edits ([`FEATURE_QUEUE_EDIT`]).
    pub fn host_supports_queue_edit(&self) -> bool {
        self.host_queue_edit
    }

    /// Play Next request for `track_ids`, with the same checks as
    /// [`Self::command`]. Hosts without [`FEATURE_PLAY_NEXT`] get a plain
    /// enqueue (the tracks are appended).
    pub fn play_next(&mut self, track_ids: Vec<String>, now_ns: i64) -> Result<Msg, Refusal> {
        let cmd = GuestCommand::Enqueue { track_ids };
        self.check(&cmd, now_ns)?;
        self.charge(now_ns)?;
        Ok(Msg::Command { cmd, next: self.host_play_next })
    }

    /// Reports the paused target the player has prepared. Call with `None`
    /// before `Hello` to opt into the wait before the player is ready.
    pub fn set_ready_target(&mut self, target: Option<ReadyTarget>, suspended: bool) -> Option<Msg> {
        let track_ids = ready_set(target.iter().map(|t| t.track_id.clone()));
        self.ready = Some(Msg::Ready { track_ids, target, suspended });
        self.ready_msg()
    }

    /// The last [`Msg::Ready`] did not reach the transport; send it again.
    pub fn forget_ready_sent(&mut self) {
        self.ready_sent = None;
    }

    fn ready_msg(&mut self) -> Option<Msg> {
        let rejoining = self.hello_sent_ns.is_some();
        if self.phase != GuestPhase::Joined || rejoining || !self.host_ready || self.ready_sent == self.ready {
            return None;
        }
        let msg = self.ready.clone()?;
        self.ready_sent = Some(msg.clone());
        Some(msg)
    }

    fn set_features(&mut self, features: &[String]) {
        self.host_play_next = features.iter().any(|f| f == FEATURE_PLAY_NEXT);
        self.host_seek = features.iter().any(|f| f == FEATURE_SEEK);
        self.host_ready = features.iter().any(|f| f == FEATURE_READY);
        self.host_queue_edit = features.iter().any(|f| f == FEATURE_QUEUE_EDIT);
    }

    fn set_control(&mut self, allowed: bool, ev: &mut Vec<GuestEvent>) {
        if self.guest_control != allowed {
            self.guest_control = allowed;
            ev.push(GuestEvent::ControlChanged(allowed));
        }
    }

    pub fn hello(&self) -> Msg {
        Msg::Hello { proto: PROTO_VERSION, secret: self.secret.clone(), name: self.name.clone(), reports_ready: self.ready.is_some() }
    }

    /// New connection to the same host (network change, app resumed): the
    /// queue is caught up through `Resync` and a ping burst refreshes the
    /// clock. The estimate itself is kept: the offset between two monotonic
    /// clocks does not depend on the network path, and a real jump (device
    /// sleep) still restarts it on the first pong.
    /// `last_heard_ns` is deliberately kept so repeatedly opening broken
    /// streams cannot extend the session timeout without a real host reply.
    pub fn on_reconnect(&mut self, now_ns: i64) -> Vec<Msg> {
        if matches!(self.phase, GuestPhase::Ended(_) | GuestPhase::Rejected(_)) {
            return Vec::new();
        }
        self.drift.reset();
        self.pings_sent = 0;
        self.outstanding.clear();
        self.clock_unchecked = true;
        self.down_since_ns = None;
        self.reconnects = self.reconnects.saturating_add(1);
        // A seek from before the drop would move everyone unexpectedly later.
        self.pending_seek = None;
        self.hello_sent_ns = Some(now_ns);
        let mut v = vec![self.hello()];
        if self.queue.has_snapshot() {
            v.push(Msg::Resync { have: self.queue.queue().version });
        }
        v
    }

    /// The transport lost its connection to the host (diagnostics only).
    pub fn on_link_down(&mut self, now_ns: i64) {
        self.down_since_ns.get_or_insert(now_ns);
    }

    pub fn link(&self, now_ns: i64) -> GuestLink {
        let state = match (&self.phase, self.down_since_ns) {
            (GuestPhase::Ended(_) | GuestPhase::Rejected(_), _) => LinkState::Ended,
            (GuestPhase::Joining, _) => LinkState::Joining,
            (GuestPhase::Joined, Some(since)) => LinkState::Reconnecting { down_ms: now_ns.saturating_sub(since) / 1_000_000 },
            (GuestPhase::Joined, None) if self.hello_sent_ns.is_some() => LinkState::Rejoining,
            (GuestPhase::Joined, None) => LinkState::Connected,
        };
        GuestLink {
            state,
            heard_ago_ms: now_ns.saturating_sub(self.last_heard_ns) / 1_000_000,
            reconnects: self.reconnects,
            drift_ms: self.last_drift.filter(|(_, at)| now_ns.saturating_sub(*at) <= DRIFT_FRESH_NS).map(|(ms, _)| ms),
        }
    }

    fn ended(&mut self, r: EndReason) -> Vec<GuestEvent> {
        if matches!(self.phase, GuestPhase::Ended(_)) {
            return Vec::new();
        }
        self.phase = GuestPhase::Ended(r);
        self.hello_sent_ns = None;
        vec![GuestEvent::Ended(r)]
    }

    fn take_anchor(&mut self, a: Anchor) -> bool {
        let newer = self.anchor.as_ref().is_none_or(|cur| a.is_newer_than(cur));
        if newer {
            match self.anchor.as_ref() {
                // Same song still playing (same entry, or another entry of it:
                // clients keep their player, and desktop regenerates entry ids
                // on queue edits): keep the drift state, unless the position
                // really jumped (host seek, or the next entry of the same song
                // starting over), which is followed at once.
                Some(cur)
                    if a.playing
                        && cur.playing
                        && cur.track_id == a.track_id
                        && (cur.item_id == a.item_id || cur.track_id.is_some()) =>
                {
                    if a.position_ms.abs_diff(cur.position_at(a.host_mono_ns)) > HOST_JUMP_MS.unsigned_abs() {
                        self.drift.host_jumped();
                    }
                }
                // Resumed away from where it paused (a seek and a play coalesced
                // into one anchor, or a paused position published while the
                // track was still loading): the guest's paused player sits at
                // the old spot, so waiting out the settle window would play
                // the wrong part of the song for seconds.
                Some(cur)
                    if a.playing
                        && !cur.playing
                        && cur.track_id.is_some()
                        && cur.track_id == a.track_id
                        && a.position_ms.abs_diff(cur.position_ms) > HOST_JUMP_MS.unsigned_abs() =>
                {
                    self.drift.reset();
                    self.drift.host_jumped();
                }
                _ => self.drift.reset(),
            }
            self.anchor = Some(a);
        }
        newer
    }

    /// `before`: queue version before the update, so a partial advance (one
    /// that still leaves a gap) is reported too.
    fn queue_result(&mut self, r: GuestApply, before: u64, now_ns: i64, out: &mut Vec<Msg>, ev: &mut Vec<GuestEvent>) {
        if !matches!(r, GuestApply::Changed) && self.queue.queue().version != before {
            ev.push(GuestEvent::QueueChanged);
        }
        match r {
            GuestApply::Changed => {
                self.gap_since = None;
                ev.push(GuestEvent::QueueChanged);
            }
            GuestApply::Ignored => {}
            GuestApply::Gap { .. } => {
                self.gap_since.get_or_insert(now_ns);
            }
            GuestApply::NeedSnapshot => {
                self.gap_since = None;
                self.need_snapshot = true;
                // Version 0 is never in the log: forces a snapshot.
                out.push(Msg::Resync { have: u64::MAX });
                self.resync_sent_ns = Some(now_ns);
            }
        }
    }

    /// Handles a host message. Returns messages to send and events for the UI.
    pub fn on_message(&mut self, msg: Msg, now_ns: i64) -> (Vec<Msg>, Vec<GuestEvent>) {
        let mut out = Vec::new();
        let mut ev = Vec::new();
        // Ignore pre-Welcome messages before refreshing `last_heard_ns`, so
        // heartbeats cannot keep a connection waiting on `Hello` alive.
        let allowed = match self.phase {
            GuestPhase::Joining => matches!(msg, Msg::Welcome { .. } | Msg::Reject { .. }),
            GuestPhase::Joined if self.hello_sent_ns.is_some() => {
                matches!(msg, Msg::Welcome { .. } | Msg::Reject { .. } | Msg::End { .. })
            }
            GuestPhase::Joined => true,
            GuestPhase::Ended(_) | GuestPhase::Rejected(_) => false,
        };
        if !allowed {
            return (out, ev);
        }
        self.last_heard_ns = now_ns;
        match msg {
            Msg::Welcome { proto, host_name, snapshot, anchor, guest_control, features, .. } => {
                if proto != PROTO_VERSION {
                    self.phase = GuestPhase::Rejected(RejectReason::IncompatibleVersion);
                    self.hello_sent_ns = None;
                    ev.push(GuestEvent::Rejected(RejectReason::IncompatibleVersion));
                    return (out, ev);
                }
                let joining = self.phase == GuestPhase::Joining || self.hello_sent_ns.is_some();
                self.phase = GuestPhase::Joined;
                self.hello_sent_ns = None;
                self.host_name.clone_from(&host_name);
                // A different host epoch means the host restarted: start over.
                let host_restarted = self.anchor.as_ref().is_some_and(|a| a.epoch != anchor.epoch);
                if host_restarted {
                    self.queue = GuestQueue::new();
                    self.anchor = None;
                    self.clock.reset();
                }
                // The snapshot below answers any request still pending from before a drop.
                self.need_snapshot = false;
                self.resync_sent_ns = None;
                let before = self.queue.queue().version;
                let r = self.queue.apply_snapshot(snapshot);
                self.queue_result(r, before, now_ns, &mut out, &mut ev);
                if self.take_anchor(anchor) {
                    ev.push(GuestEvent::PlaybackChanged);
                }
                self.set_control(guest_control, &mut ev);
                self.set_features(&features);
                if let Some(Msg::Ready { suspended, .. }) = self.ready {
                    // Every accepted Hello clears readiness, including a retry on this stream.
                    self.ready_sent = None;
                    if joining || host_restarted {
                        out.extend(self.set_ready_target(None, suspended));
                    } else {
                        out.extend(self.ready_msg());
                    }
                }
                if joining {
                    ev.insert(0, GuestEvent::Joined { host_name });
                }
            }
            Msg::Reject { reason, .. } => {
                self.phase = GuestPhase::Rejected(reason);
                self.hello_sent_ns = None;
                ev.push(GuestEvent::Rejected(reason));
            }
            Msg::Pong { id, t0, t1, t2 } => {
                if self.outstanding.remove(&id) == Some(t0) {
                    let was_calibrated = self.clock.offset().is_some();
                    let was_usable = was_calibrated && !self.clock_unchecked;
                    if self.clock.add(Sample { t0, t1, t2, t3: now_ns }) {
                        self.clock_unchecked = false;
                    }
                    let now_calibrated = self.clock.offset().is_some();
                    if was_calibrated && !now_calibrated {
                        // Clock jumped: restart the burst.
                        self.pings_sent = u64::try_from(self.clock.sample_count()).unwrap_or(0);
                        self.last_ping_ns = now_ns.saturating_sub(BURST_INTERVAL_NS);
                    } else if !was_usable && now_calibrated && !self.clock_unchecked && self.anchor.is_some() {
                        ev.push(GuestEvent::PlaybackChanged);
                    }
                }
            }
            Msg::Anchor(a) => {
                if self.take_anchor(a) {
                    ev.push(GuestEvent::PlaybackChanged);
                }
            }
            Msg::Op(op) => {
                let before = self.queue.queue().version;
                let r = self.queue.apply(op);
                self.queue_result(r, before, now_ns, &mut out, &mut ev);
            }
            Msg::Ops { ops } => {
                let before = self.queue.queue().version;
                let mut last = GuestApply::Ignored;
                for op in ops {
                    last = self.queue.apply(op);
                    if last == GuestApply::NeedSnapshot {
                        break;
                    }
                }
                self.resync_sent_ns = None;
                let r = if last == GuestApply::NeedSnapshot {
                    GuestApply::NeedSnapshot
                } else if self.queue.has_pending() {
                    GuestApply::Gap { have: self.queue.queue().version }
                } else if self.queue.queue().version != before {
                    GuestApply::Changed
                } else {
                    last
                };
                self.queue_result(r, before, now_ns, &mut out, &mut ev);
            }
            Msg::Snapshot(s) => {
                self.resync_sent_ns = None;
                self.need_snapshot = false;
                let before = self.queue.queue().version;
                let r = self.queue.apply_snapshot(s);
                self.queue_result(r, before, now_ns, &mut out, &mut ev);
            }
            Msg::End { reason } => ev.extend(self.ended(reason)),
            Msg::Control { guest_control } => self.set_control(guest_control, &mut ev),
            Msg::Features { features } => {
                self.set_features(&features);
                out.extend(self.ready_msg());
            }
            Msg::Heartbeat { .. } | Msg::Hello { .. } | Msg::Ping { .. } | Msg::Resync { .. } | Msg::Command { .. } | Msg::Ready { .. } | Msg::Bye | Msg::Unknown => {}
        }
        (out, ev)
    }

    fn timeout_ns(&self) -> i64 {
        if self.phase == GuestPhase::Joining { JOIN_TIMEOUT_NS } else { GUEST_RETRY_NS }
    }

    /// No host message (heartbeats included) for [`HOST_QUIET_NS`]: the link is probably down.
    fn host_quiet(&self, now_ns: i64) -> bool {
        now_ns.saturating_sub(self.last_heard_ns) >= HOST_QUIET_NS
    }

    /// Checks only the host silence deadline without sending or mutating retry
    /// timers (safe to call while dialing with no active stream).
    pub fn check_timeout(&mut self, now_ns: i64) -> Vec<GuestEvent> {
        if matches!(self.phase, GuestPhase::Ended(_) | GuestPhase::Rejected(_)) {
            return Vec::new();
        }
        if now_ns - self.last_heard_ns > self.timeout_ns() {
            let never_joined = self.phase == GuestPhase::Joining;
            return self.ended(if never_joined { EndReason::Unreachable } else { EndReason::HostLost });
        }
        Vec::new()
    }

    /// Call about every 50-250 ms. Retries `Hello`, sends pings and resyncs, detects a lost host.
    pub fn tick(&mut self, now_ns: i64) -> (Vec<Msg>, Vec<GuestEvent>) {
        let mut out = Vec::new();
        let ev = self.check_timeout(now_ns);
        if !ev.is_empty() {
            return (out, ev);
        }
        match self.phase {
            GuestPhase::Ended(_) | GuestPhase::Rejected(_) => return (out, ev),
            GuestPhase::Joining | GuestPhase::Joined => {}
        }
        if let Some(sent_ns) = self.hello_sent_ns {
            if now_ns - sent_ns >= HELLO_RETRY_NS {
                self.hello_sent_ns = Some(now_ns);
                out.push(self.hello());
            }
            return (out, ev);
        }
        if self.phase == GuestPhase::Joined {
            out.extend(self.flush_seek(now_ns));
            let interval = if self.pings_sent < BURST_PINGS || self.clock.offset().is_none() {
                BURST_INTERVAL_NS
            } else {
                PING_INTERVAL_NS
            };
            if now_ns - self.last_ping_ns >= interval {
                let id = self.next_ping_id;
                self.next_ping_id += 1;
                self.pings_sent += 1;
                self.last_ping_ns = now_ns;
                self.outstanding.insert(id, now_ns);
                // Lost pongs must not pile up.
                while self.outstanding.len() > 16 {
                    self.outstanding.pop_first();
                }
                out.push(Msg::Ping { id, t0: now_ns });
            }
            if let Some(since) = self.gap_since
                && now_ns - since > GAP_TIMEOUT_NS
                && self.resync_sent_ns.is_none_or(|t| now_ns - t > GAP_TIMEOUT_NS)
            {
                out.push(Msg::Resync { have: self.queue.queue().version });
                self.resync_sent_ns = Some(now_ns);
            } else if self.need_snapshot && self.resync_sent_ns.is_none_or(|t| now_ns - t > GAP_TIMEOUT_NS) {
                out.push(Msg::Resync { have: u64::MAX });
                self.resync_sent_ns = Some(now_ns);
            }
        }
        (out, ev)
    }

    /// Records known track durations (ms) so [`Self::target`] can advance
    /// through the shared queue while the host is unreachable (e.g. a tunnel).
    pub fn set_track_durations(&mut self, durations: impl IntoIterator<Item = (String, i64)>) {
        for (id, ms) in durations {
            if ms > 0 {
                self.track_durations_ms.insert(id, ms);
            }
        }
        if self.track_durations_ms.len() > MAX_QUEUE * 2 {
            let mut keep: std::collections::HashSet<&str> = self.queue.queue().items.iter().map(|i| i.track_id.as_str()).collect();
            if let Some(tid) = self.anchor.as_ref().and_then(|a| a.track_id.as_deref()) {
                keep.insert(tid);
            }
            let keep: std::collections::HashSet<String> = keep.into_iter().map(str::to_owned).collect();
            self.track_durations_ms.retain(|k, _| keep.contains(k));
        }
    }

    /// Where the player should be now (`latency_ms`: output delay the
    /// player's position leaves out, i.e. the user's manual offset; `GStreamer`
    /// and `AVPlayer` positions already are what is heard). `None` until the
    /// clock is calibrated.
    ///
    /// While the host is quiet past [`HOST_QUIET_NS`] and playing, advances
    /// through the shared queue using known track durations so cached
    /// upcoming tracks keep playing in sync through tunnels.
    pub fn target(&self, now_ns: i64, latency_ms: i64) -> Option<Target> {
        let a = self.anchor.as_ref()?;
        if self.clock_unchecked && !self.host_quiet(now_ns) {
            return None;
        }
        let host_now = self.clock.to_host(now_ns)?;
        let mut pos = a.position_at(host_now).saturating_add(if a.playing { latency_ms } else { 0 }).max(0);
        if a.playing && self.host_quiet(now_ns) {
            let items = &self.queue.queue().items;
            let start = match a.item_id.as_deref() {
                Some(id) => items.iter().position(|i| i.item_id == id),
                None => a.track_id.as_deref().and_then(|tid| items.iter().position(|i| i.track_id == tid)),
            };
            if let Some(mut idx) = start {
                while let Some(dur) = self.track_durations_ms.get(&items[idx].track_id).copied().filter(|&d| d > 0) {
                    if pos < dur {
                        break;
                    }
                    if idx + 1 >= items.len() {
                        return Some(Target {
                            item_id: Some(items[idx].item_id.clone()),
                            track_id: Some(items[idx].track_id.clone()),
                            position_ms: dur,
                            playing: false,
                            preparation_revision: None,
                        });
                    }
                    pos -= dur;
                    idx += 1;
                }
                return Some(Target {
                    item_id: Some(items[idx].item_id.clone()),
                    track_id: Some(items[idx].track_id.clone()),
                    position_ms: pos,
                    playing: true,
                    preparation_revision: None,
                });
            }
        }
        Some(Target {
            item_id: a.item_id.clone(),
            track_id: a.track_id.clone(),
            position_ms: pos,
            playing: a.playing,
            preparation_revision: a.preparing.then_some(a.seq),
        })
    }

    /// The track expected to play, even while the clock cannot place it on the timeline.
    #[cfg(any(test, feature = "live-net"))]
    pub(crate) fn expected_playing_track(&self, now_ns: i64, latency_ms: i64) -> Option<String> {
        if self.phase != GuestPhase::Joined {
            return None;
        }
        match self.target(now_ns, latency_ms) {
            Some(target) if target.playing => target.track_id,
            Some(_) => None,
            None => self.anchor().filter(|anchor| anchor.playing)?.track_id.clone(),
        }
    }

    /// Drift correction for a player at `actual_ms` playing the target item.
    pub fn correction(&mut self, now_ns: i64, latency_ms: i64, actual_ms: i64) -> Correction {
        match self.target(now_ns, latency_ms) {
            Some(t) if t.playing => {
                self.last_drift = Some((actual_ms.saturating_sub(t.position_ms), now_ns));
                self.drift.decide(t.position_ms, actual_ms, now_ns)
            }
            _ => Correction::None,
        }
    }

    pub fn leave(&mut self) -> Vec<Msg> {
        self.ended(EndReason::Left);
        vec![Msg::Bye]
    }
}
