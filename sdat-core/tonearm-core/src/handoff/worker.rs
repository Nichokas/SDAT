//! Background worker driving TIDAL handoff: receives app commands and stream
//! notifications, reconciles local playback with the remote state, and handles
//! sends, pulls, rollbacks and arrivals.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::follow::Follower;
use super::mirror::{self, MAX_FUTURE, MAX_HANDOFF_FUTURE, Mirror, Out, Write};
use super::wire;
use super::{ATTACHING, Cmd, Device, HandoffEvent, HandoffListener, LocalPlayback, QueueSource, Repeat, Resume, Upcoming, now_ms, released, stopping_done};
use crate::error::{CoreError, CoreResult as Result};
use crate::model::Track;

/// Reports closer together than this are written as one.
const THROTTLE: Duration = Duration::from_millis(500);
/// Events come in bursts; one read after the last of them.
const SETTLE: Duration = Duration::from_millis(200);
/// TIDAL drops an attachment about 90 s after the last refresh.
const ATTACH_EVERY: Duration = Duration::from_secs(30);
/// State reads while an event stream is down.
const POLL_EVERY: Duration = Duration::from_secs(15);
/// First wait before a failed write or arrival is tried again, and the longest.
const RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_mins(1);
/// A position written this recently by another device, found at the first
/// read with this device active, was a push to it.
const FRESH_PUSH_MS: i64 = 60_000;
/// How far from the resumed position a report may be and still be the resumed playback.
const ACK_MS: i64 = 5_000;
/// How long after taking over a queue the app has to load it.
const TAKEOVER: Duration = Duration::from_secs(10);
/// A failed read of what follows a resumed track is tried again this often.
const FUTURE_RETRY: Duration = Duration::from_secs(2);
const FUTURE_RETRIES: u32 = 2;
/// A resumed track with less left than this could end before what follows it
/// arrives: that is read before the resume is delivered.
const NEAR_END_MS: i64 = 20_000;

/// The caller gave up waiting: change nothing more.
fn past(deadline: Instant) -> Result<()> {
    if Instant::now() > deadline {
        return Err(CoreError::Network("handoff: timed out".into()));
    }
    Ok(())
}

#[derive(Clone)]
struct Arrival {
    source: ArrivalSource,
    seen_at: Instant,
}

impl Arrival {
    fn new(source: ArrivalSource) -> Self {
        Self { source, seen_at: Instant::now() }
    }
}

#[derive(Clone)]
enum ArrivalSource {
    Push(Option<Device>),
    RecoverPull(String),
}

/// Playback just taken over, until the app reports it or `until` passes.
struct Takeover {
    resumed: LocalPlayback,
    /// When the resume was read: a playing report has moved on from its position since.
    read_at: Instant,
    until: Instant,
}

impl Takeover {
    /// `l` is the resumed playback, at about the resumed position (playing on from it).
    fn reported_by(&self, l: &LocalPlayback, now: Instant) -> bool {
        let elapsed = i64::try_from(now.saturating_duration_since(self.read_at).as_millis()).unwrap_or(i64::MAX);
        let near = l.position_ms >= self.resumed.position_ms.saturating_sub(ACK_MS)
            && l.position_ms <= self.resumed.position_ms.saturating_add(elapsed).saturating_add(ACK_MS);
        l.current == self.resumed.current && l.future == self.resumed.future && near
    }
}

/// A resume delivered without what follows its track: the queue it was read
/// from and the track, read next at `at` unless `tail` already holds it.
pub(super) struct Resumed {
    queue: String,
    track: String,
    retries: u32,
    at: Instant,
    tail: Option<Tail>,
}

/// The entries and tracks after a queue's current one, and its revision.
type Tail = (Vec<wire::Entry>, Vec<Track>, String);

fn nothing_to_continue() -> CoreError {
    CoreError::Other("nothing to continue".into())
}

struct Rollback {
    to: String,
    queue: Option<QueueSwap>,
    playing: bool,
    pull_from: Option<QueueStamp>,
}

struct QueueSwap {
    original: String,
    replacement: ReplacementQueue,
}

enum ReplacementQueue {
    Created(String),
    Unconfirmed { observed_empty: Option<String> },
}

struct QueueStamp {
    queue: String,
    revision: String,
    current: Option<wire::Entry>,
    updated_by: Option<String>,
    position_at_ms: Option<i64>,
}

impl QueueStamp {
    fn new(queue: &str, head: &wire::Head) -> Self {
        Self {
            queue: queue.into(),
            revision: head.revision.clone(),
            current: head.current.clone(),
            updated_by: head.updated_by.clone(),
            position_at_ms: head.position_at_ms,
        }
    }

    fn matches(&self, head: &wire::Head) -> bool {
        head.revision == self.revision && head.current == self.current
            && head.updated_by == self.updated_by && head.position_at_ms == self.position_at_ms
    }
}

enum ResumeMode {
    Pull(Instant),
    Push(Option<Instant>),
    RecoverPull { deadline: Option<Instant>, queue: String },
}

impl ResumeMode {
    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Pull(deadline) => Some(*deadline),
            Self::Push(deadline) | Self::RecoverPull { deadline, .. } => *deadline,
        }
    }
}

pub(super) struct Worker {
    mirror: Mirror,
    /// The signed-in user at start: after an account switch nothing more is
    /// read or written with the new account's credentials.
    account: String,
    listener: Arc<dyn HandoffListener>,
    devices: Arc<Mutex<Vec<Device>>>,
    tx: Sender<Cmd>,
    streams: Vec<Follower>,
    last_local: Option<LocalPlayback>,
    /// When `last_local` was reported.
    last_local_at: Instant,
    /// When the last report is due to be written.
    pending: Option<Instant>,
    /// Wait before writing again after a failed write.
    backoff: Duration,
    /// When TIDAL's state is read next.
    dirty: Option<Instant>,
    /// After taking over a queue: other reports meanwhile are the old local
    /// playback, and would overwrite the queue.
    awaiting: Option<Takeover>,
    /// What follows the last resumed track, read before the next command.
    pub(super) future_due: Option<Resumed>,
    /// The last report held back by `awaiting`, written once it ends.
    held: Option<(LocalPlayback, Instant)>,
    /// The track that played here when a takeover began.
    before_takeover: Option<String>,
    /// A failed pull or send to undo once the account can be read.
    rollback: Option<Rollback>,
    /// The report from before a send whose outcome is unknown, until a state read tells.
    quarantined: Option<(LocalPlayback, Instant)>,
    /// The track that send was about, to tell a new local start from the old report.
    quarantine_track: Option<String>,
    /// The track sent away by the last successful send, until the app pauses.
    sent: Option<String>,
    /// This device was made active but its queue could not be read yet.
    arrival: Option<Arrival>,
    /// Installation names, for devices that are no longer attached.
    names: HashMap<String, String>,
}

impl Worker {
    pub(super) fn new(
        me: String,
        account: String,
        listener: Arc<dyn HandoffListener>,
        devices: Arc<Mutex<Vec<Device>>>,
        tx: Sender<Cmd>,
        dirty: Option<Instant>,
    ) -> Self {
        Self {
            mirror: Mirror::new(me),
            account,
            listener,
            devices,
            tx,
            streams: Vec::new(),
            last_local: None,
            last_local_at: Instant::now(),
            pending: None,
            backoff: RETRY,
            dirty,
            awaiting: None,
            future_due: None,
            held: None,
            before_takeover: None,
            rollback: None,
            quarantined: None,
            quarantine_track: None,
            sent: None,
            arrival: None,
            names: HashMap::new(),
        }
    }

    pub(super) fn run(&mut self, rx: &Receiver<Cmd>) {
        wire::bind_to(self.account.clone());
        let mut next_attach = Instant::now() + ATTACH_EVERY;
        let mut next_poll = Instant::now() + POLL_EVERY;
        loop {
            if self.future_due.as_ref().is_some_and(|r| r.at <= Instant::now())
                && let Some(r) = self.future_due.take()
            {
                self.read_future(r);
            }
            let wake = [self.pending, self.awaiting.as_ref().map(|t| t.until), self.future_due.as_ref().map(|r| r.at), self.dirty, Some(next_attach), Some(next_poll)]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or(next_poll);
            match rx.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                Ok(Cmd::Report(l, at)) => self.reported(l, at),
                Ok(Cmd::Changed) => {
                    self.dirty.get_or_insert_with(|| Instant::now() + SETTLE);
                }
                Ok(Cmd::SendTo(id, deadline, reply)) => {
                    // The pending report stays scheduled: a send that fails early must not drop it.
                    let _ = reply.send(self.send_to(&id, deadline));
                }
                Ok(Cmd::ContinueHere(deadline, reply)) => {
                    // A successful continue drops the pending report; a failed one keeps it.
                    let _ = reply.send(self.continue_here(deadline));
                }
                Ok(Cmd::Stop(token)) => {
                    if self.pending.is_some() {
                        self.write_local(false);
                    }
                    self.streams.clear();
                    // Another live instance of this installation still uses the attachment.
                    let serial = ATTACHING.lock().unwrap_or_else(PoisonError::into_inner);
                    if released(self.mirror.me())
                        && let Err(e) = wire::detach(self.mirror.me(), token.as_deref())
                    {
                        log::info!("handoff: detach failed error={e}");
                    }
                    drop(serial);
                    stopping_done();
                    return;
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if self.awaiting.as_ref().is_some_and(|t| t.until <= now) {
                self.awaiting = None;
                let before = self.before_takeover.take();
                // Only a track started here since then counts: the old playback is dropped.
                if let Some((l, at)) = self.held.take().filter(|(l, _)| l.current.is_some() && l.current != before) {
                    self.reported(l, at);
                }
            }
            if self.pending.is_some_and(|p| p <= now) {
                self.pending = None;
                self.write_local(false);
            }
            if self.dirty.is_some_and(|d| d <= now) {
                self.dirty = None;
                if let Err(e) = self.refresh() {
                    log::info!("handoff: state read failed, retrying error={e}");
                    self.dirty.get_or_insert_with(|| Instant::now() + RETRY);
                }
            }
            if next_attach <= now {
                next_attach = now + ATTACH_EVERY;
                if self.same_account()
                    && let Err(e) = wire::attach(self.mirror.me())
                {
                    log::info!("handoff: attach failed error={e}");
                }
            }
            if next_poll <= now {
                next_poll = now + POLL_EVERY;
                if (self.streams.is_empty() || self.streams.iter().any(Follower::is_down))
                    && let Err(e) = self.refresh()
                {
                    log::info!("handoff: state read failed, retrying error={e}");
                    self.dirty.get_or_insert_with(|| Instant::now() + RETRY);
                }
            }
        }
    }

    /// `at`: when `l` was reported, which a playing position counts from.
    pub(super) fn reported(&mut self, l: LocalPlayback, at: Instant) {
        // While an unknown send outcome is unresolved, a newer report replaces the
        // held-back one and waits with it: nothing claims before ownership is read.
        if self.quarantined.is_some() {
            self.quarantined = Some((l, at));
            return;
        }
        // After a send: another track playing here is a new start, which claims back.
        if let Some(sent) = &self.sent {
            if !l.playing {
                self.sent = None;
            } else if l.current.as_ref() != Some(sent) {
                self.sent = None;
                self.mirror.reset_start();
            }
        }
        if let Some(t) = &self.awaiting {
            // Keep current-only reports held while the resumed queue's tail is still pending or retrying,
            // so a transient tail read failure cannot flush a current-only write and invalidate the adoption.
            let waiting_for_tail = self.future_due.as_ref().is_some_and(|r| t.resumed.current.as_ref() == Some(&r.track));
            if waiting_for_tail || !t.reported_by(&l, Instant::now()) {
                self.held = Some((l, at));
                return;
            }
            self.awaiting = None;
            self.held = None;
            self.before_takeover = None;
        }
        // A pause and a play within one throttle window must both be seen:
        // starting to play is what claims the active player.
        if self.pending.is_some() && self.last_local.as_ref().is_some_and(|p| p.playing != l.playing) {
            self.pending = None;
            self.write_local(false);
        }
        self.last_local = Some(l);
        self.last_local_at = at;
        self.pending.get_or_insert_with(|| Instant::now() + THROTTLE);
    }

    fn emit(&self, ev: HandoffEvent) {
        if let HandoffEvent::Devices(d) = &ev {
            d.clone_into(&mut self.devices.lock().unwrap_or_else(PoisonError::into_inner));
        }
        self.listener.on_event(ev);
    }

    fn follow(&mut self, urls: &[Option<String>]) {
        let urls: Vec<String> = urls.iter().flatten().cloned().collect();
        self.streams.retain(|s| urls.contains(&s.url) && !s.is_dead());
        for u in urls {
            if !self.streams.iter().any(|s| s.url == u) {
                self.streams.push(Follower::spawn(u, self.account.clone(), self.tx.clone()));
            }
        }
    }

    /// A write made only while the account is still the one this worker started with.
    fn checked<T>(&self, write: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.same_account() {
            return Err(CoreError::NotSignedIn);
        }
        write()
    }

    fn same_account(&self) -> bool {
        crate::auth::tokens().user_id() == self.account
    }

    fn observe_owner(&mut self, state: &wire::State) {
        if let Some(event) = self.mirror.moved(state) {
            self.emit(event);
        } else if self.mirror.state().active != state.active {
            self.mirror.claimed(state.active.clone());
        }
    }

    pub(super) fn refresh(&mut self) -> Result<()> {
        let read = self.refresh_state()?;
        if let Some(resume) = self.receive_arrival(read, None)? {
            self.emit(HandoffEvent::Arrived(resume));
        }
        Ok(())
    }

    fn refresh_state(&mut self) -> Result<(wire::State, Option<wire::Head>)> {
        if !self.same_account() {
            return Err(CoreError::NotSignedIn);
        }
        let mut state = wire::state()?;
        if let Some(mut rollback) = self.rollback.take() {
            let idle = self.last_local.as_ref().is_none_or(|l| !l.playing);
            match self.settle_rollback(&mut rollback, &mut state, idle) {
                Ok(true) => state = wire::state()?,
                Ok(false) => {}
                Err(e) => {
                    self.rollback = Some(rollback);
                    return Err(e);
                }
            }
        }
        // Told before the queue read, so this device pauses one call sooner. Not while
        // a send's outcome is unsettled: a track started here since then keeps playing.
        if self.quarantined.is_none()
            && let Some(ev) = self.mirror.moved(&state)
        {
            self.emit(ev);
        }
        let head = state.queue_id.as_deref().map(wire::head_with_track).transpose()?;
        // Settled only by a complete read (the head too): a failed read keeps the report held.
        if let Some((l, at)) = self.quarantined.take() {
            let sent = self.quarantine_track.take();
            if state.active.as_deref() == Some(self.mirror.me()) {
                // Still the active player after an unknown send outcome: its playback is written
                // again, with the time it was reported so a playing position moves on from there.
                self.mirror.claimed(state.active.clone());
                self.last_local = Some(l);
                self.last_local_at = at;
                self.mirror.force_position();
                self.pending.get_or_insert_with(Instant::now);
            } else if state.active.is_none() {
                // Nobody took it: the send failed, and playback stays here. Playing claims
                // again (and writes its status); a paused report writes nothing.
                if l.playing {
                    self.mirror.reset_start();
                }
                self.last_local = Some(l);
                self.last_local_at = at;
                self.pending.get_or_insert_with(Instant::now);
            } else if !l.playing {
                // Paused here since the send: nothing to hold back, and a later play is a start.
            } else if !(l.current.is_some() && l.current != sent) {
                // The send went through: the old playback here stops once the move
                // arrives, and its reports until then claim nothing.
                self.sent = sent;
                self.mirror.still_playing();
            } else {
                // The send went through, but the user started another track here since:
                // that start claims playback, and isn't paused by the move.
                if let Some(a) = state.active.as_deref() {
                    self.mirror.released_to(a);
                }
                self.mirror.reset_start();
                self.last_local = Some(l);
                self.last_local_at = at;
                self.pending.get_or_insert_with(Instant::now);
            }
        }
        self.follow(&[state.stream.clone(), head.as_ref().and_then(|h| h.stream.clone())]);
        for p in &state.players {
            self.names.insert(p.id.clone(), p.name.clone());
        }
        let by = head.as_ref().and_then(|h| h.updated_by.clone()).map(|id| {
            let name = self.names.entry(id.clone()).or_insert_with(|| wire::installation_name(&id).unwrap_or_default()).clone();
            Device { id, name }
        });
        // Sent here between this start's attach and its first read: that read
        // has no earlier state to tell the change from. A recent position
        // written by another device is a push; an old one is a stale selection.
        let me = self.mirror.me();
        let fresh_push = !self.mirror.has_fetched()
            && state.active.as_deref() == Some(me)
            && head.as_ref().is_some_and(|h| {
                h.updated_by.as_deref().is_some_and(|u| u != me) && h.position_at_ms.is_some_and(|at| (0..FRESH_PUSH_MS).contains(&(now_ms() - at)))
            });
        if fresh_push {
            self.arrival.get_or_insert_with(|| Arrival::new(ArrivalSource::Push(by.clone())));
        }
        let read = (state.clone(), head.clone());
        for o in self.mirror.fetched(state, head, by.clone()) {
            match o {
                Out::Event(ev) => self.emit(*ev),
                Out::Arrive => {
                    let arrival = self.arrival.get_or_insert_with(|| Arrival::new(ArrivalSource::Push(None)));
                    if !matches!(&arrival.source, ArrivalSource::RecoverPull(queue) if read.0.queue_id.as_ref() == Some(queue)) {
                        arrival.source = ArrivalSource::Push(by.clone());
                    }
                }
            }
        }
        if !self.mirror.is_active() {
            self.arrival = None;
        }
        Ok(read)
    }

    fn receive_arrival(&mut self, (state, head): (wire::State, Option<wire::Head>), deadline: Option<Instant>) -> Result<Option<Resume>> {
        let Some(arrival) = self.arrival.clone() else { return Ok(None) };
        let (mode, from) = match arrival.source {
            ArrivalSource::Push(from) => (ResumeMode::Push(deadline), from),
            ArrivalSource::RecoverPull(queue) => (ResumeMode::RecoverPull { deadline, queue }, None),
        };
        // The queue read may span another claim: only a device still active plays.
        let result = wire::state().and_then(|now| {
            if now.active.as_deref() != Some(self.mirror.me()) {
                self.observe_owner(&now);
                return Ok(None);
            }
            self.resume(mode, from, state.queue_id.zip(head), now)
        });
        if let Err(e) = &result {
            log::warn!("handoff: arrived queue unreadable, retrying error={e}");
            self.dirty.get_or_insert_with(|| Instant::now() + RETRY);
        } else {
            // A missing current track is terminal, so a local report can write again.
            self.arrival = None;
            if matches!(&result, Ok(None)) {
                let newer = self.last_local.take().map(|local| (local, self.last_local_at))
                    .into_iter().chain(self.held.take())
                    .filter(|(_, at)| *at > arrival.seen_at)
                    .max_by_key(|(_, at)| *at);
                self.pending = newer.as_ref().map(|_| Instant::now());
                if let Some((local, at)) = newer {
                    self.last_local = Some(local);
                    self.last_local_at = at;
                }
                self.awaiting = None;
                self.before_takeover = None;
                self.future_due = None;
            }
        }
        result
    }

    /// Makes this device the active player; an error if TIDAL picked another.
    fn claim(&mut self) -> Result<()> {
        let me = self.mirror.me().to_string();
        let active = self.checked(|| wire::set_active(&me))?;
        if active.as_deref() != Some(self.mirror.me()) {
            return Err(CoreError::Other("TIDAL did not make this device active".into()));
        }
        self.mirror.claimed(active);
        Ok(())
    }

    /// Reads the current track for playing it here, from the device that wrote
    /// it; what follows it is read after the resume is delivered. `selected` is
    /// the selected queue and its head, read before `state`: the first round.
    fn resume(&mut self, mode: ResumeMode, from: Option<Device>, selected: Option<(String, wire::Head)>, state: wire::State) -> Result<Option<Resume>> {
        let Some((mut queue, head)) = selected else { return Ok(None) };
        let mut read = Some((head, state));
        let mut rollback = None;
        let mut status;
        let mut claimed = false;
        let pull = matches!(mode, ResumeMode::Pull(_));
        // Read the selected queue's head, then the state, until it is still the
        // selection, before the claim and once more after it.
        let mut rounds = 0;
        let (head, current, track) = loop {
            rounds += 1;
            let read = read.take().map_or_else(|| wire::head_with_track(&queue).and_then(|h| Ok((h, wire::state()?))), Ok);
            let (head, now) = match read {
                Ok(r) => r,
                Err(e) => return Err(self.undo_claim(rollback, e)),
            };
            if (claimed || !pull) && now.active.as_deref() != Some(self.mirror.me()) {
                self.dirty.get_or_insert_with(Instant::now);
                return Err(CoreError::Other("another device took over playback".into()));
            }
            if !pull && now.queue_id.is_none() {
                return Ok(None);
            }
            if now.queue_id.as_deref() != Some(queue.as_str()) {
                let Some(next) = now.queue_id.filter(|_| rounds < 4) else {
                    return Err(self.undo_claim(rollback, CoreError::Network("the queue changed while it was read".into())));
                };
                self.mirror.queue_created(next.clone());
                queue = next;
                continue;
            }
            let (Some(current), Some(track)) = (head.current.clone(), head.track.clone()) else {
                if claimed {
                    return Err(self.undo_claim(rollback, nothing_to_continue()));
                }
                return Ok(None);
            };
            status = now.status;
            match &mode {
                ResumeMode::Pull(deadline) if !claimed => {
                    past(*deadline)?;
                    rollback = now.active.filter(|a| a != self.mirror.me()).map(|to| Rollback {
                        to,
                        queue: None,
                        playing: false,
                        pull_from: Some(QueueStamp::new(&queue, &head)),
                    });
                    // A failed claim may still have reached TIDAL: undo it if it did.
                    if let Err(e) = self.claim() {
                        return Err(self.undo_claim(rollback, e));
                    }
                    claimed = true;
                }
                _ => break (head, current, track),
            }
        };
        if let Some(deadline) = mode.deadline()
            && let Err(e) = past(deadline)
        {
            return Err(self.undo_claim(rollback, e));
        }
        let duration = i64::try_from(track.duration().as_millis()).unwrap_or(i64::MAX);
        // A pull can advance during recovery; a push writes its exact position.
        let advance = pull || matches!(&mode, ResumeMode::RecoverPull { queue: recovered, .. } if recovered == &queue);
        let playing = advance && status == wire::Status::Playing;
        let now = now_ms();
        let position_ms = mirror::position_now(head.position_ms.unwrap_or(0), head.position_at_ms.unwrap_or(now), now, playing, duration);
        // Nothing follows it until that is read: the app plays the current track alone first.
        let resumed = LocalPlayback { current: Some(track.id().to_string()), position_ms, ..LocalPlayback::default() };
        self.mirror.adopt(current, &head, position_ms, now);
        // A report from before this would overwrite the queue just taken over.
        self.pending = None;
        // What played here before: if it still is when the wait ends, it is old playback, not a choice.
        self.before_takeover = self.last_local.take().and_then(|l| l.current);
        self.held = None;
        let read_at = Instant::now();
        self.awaiting = Some(Takeover { resumed, read_at, until: read_at + TAKEOVER });
        let tail = (duration.saturating_sub(position_ms) < NEAR_END_MS)
            .then(|| Self::read_tail(&queue).inspect_err(|e| log::info!("handoff: reading what follows a track near its end failed error={e}")).ok())
            .flatten();
        self.future_due = Some(Resumed { queue, track: track.id().to_string(), retries: 0, at: read_at, tail });
        let from = from
            .or_else(|| head.updated_by.as_deref().and_then(|id| self.mirror.device(id)))
            .unwrap_or_else(|| Device { id: head.updated_by.clone().unwrap_or_default(), name: String::new() });
        Ok(Some(Resume { from, current: track, position_ms, repeat: head.repeat, discover: head.source == QueueSource::Discover }))
    }

    /// Releases a held takeover report once tail reading has ended and no tracks will be appended.
    fn release_held_takeover(&mut self) {
        if let Some(t) = &self.awaiting
            && self.held.as_ref().is_some_and(|(l, _)| t.reported_by(l, Instant::now()))
            && let Some((l, at)) = self.held.take()
        {
            self.reported(l, at);
        }
    }

    /// Reads what follows a resumed track and tells the app, also when that is
    /// nothing. A failed read is tried again a little later; after the last
    /// try the track plays alone and TIDAL's queue is left as it is.
    pub(super) fn read_future(&mut self, mut r: Resumed) {
        let nothing = |current: String| HandoffEvent::Upcoming(Upcoming { current, tracks: Vec::new() });
        match r.tail.take().map_or_else(|| Self::read_tail(&r.queue), Ok) {
            Ok((_, tracks, _)) if tracks.is_empty() => {
                self.emit(nothing(r.track));
                self.release_held_takeover();
            }
            Ok((entries, tracks, revision)) => {
                // The queue was rewritten since, here or elsewhere: what follows is no longer the resume's.
                if !self.mirror.holds_adoption(&revision) {
                    log::info!("handoff: the resumed queue changed before what follows was read");
                    self.emit(nothing(r.track));
                    self.release_held_takeover();
                    return;
                }
                // Taken into the mirror only while the app's report of the track alone is held back: one
                // already taken would plan a rewrite to that track. Without it, the app's append rewrites them.
                if let Some(t) = self.awaiting.as_mut().filter(|t| t.resumed.current.as_ref() == Some(&r.track)) {
                    self.mirror.adopted_future(&revision, entries);
                    t.resumed.future = tracks.iter().map(|t| t.id().to_string()).collect();
                    // The app needs the time to append them.
                    t.until = Instant::now() + TAKEOVER;
                }
                self.emit(HandoffEvent::Upcoming(Upcoming { current: r.track, tracks }));
            }
            Err(e) if r.retries < FUTURE_RETRIES => {
                log::info!("handoff: reading what follows the resumed track failed, retrying error={e}");
                r.retries += 1;
                r.at = Instant::now() + FUTURE_RETRY;
                if let Some(t) = self.awaiting.as_mut().filter(|t| t.resumed.current.as_ref() == Some(&r.track)) {
                    t.until = r.at + TAKEOVER;
                }
                self.future_due = Some(r);
            }
            Err(e) => {
                log::warn!("handoff: gave up reading what follows the resumed track error={e}");
                self.emit(nothing(r.track));
                self.release_held_takeover();
            }
        }
    }

    /// What follows the current entry of `queue`, from reads that agree on its revision.
    fn read_tail(queue: &str) -> Result<Tail> {
        let head = wire::head(queue)?;
        let (entries, tracks) = wire::future_tracks(queue, MAX_HANDOFF_FUTURE)?;
        if wire::head(queue)?.revision != head.revision {
            return Err(CoreError::Network("the queue changed while what follows was read".into()));
        }
        // Under repeat-one, TIDAL exposes the current occurrence instead of the tail.
        if head.repeat == Repeat::One && let [entry] = entries.as_slice() && head.current.as_ref() == Some(entry) {
            return Ok((Vec::new(), Vec::new(), head.revision));
        }
        Ok((entries, tracks, head.revision))
    }

    /// Restores the queue and active player displaced by a failed transfer.
    /// Returns whether the state needs to be read again.
    fn settle_rollback(&mut self, rollback: &mut Rollback, state: &mut wire::State, idle: bool) -> Result<bool> {
        let already_back = state.active.as_deref() == Some(&rollback.to);
        if !already_back && (!idle || (state.active.is_some() && state.active.as_deref() != Some(self.mirror.me()))) {
            return Ok(false);
        }
        if !already_back && let Some(stamp) = &rollback.pull_from {
            let head = state.queue_id.as_deref()
                .filter(|queue| *queue == stamp.queue)
                .map(wire::head)
                .transpose()?;
            let unchanged = head.as_ref().is_some_and(|head| stamp.matches(head));
            let current = wire::state()?;
            let same_owner = state.active == current.active && state.queue_id == current.queue_id;
            *state = current;
            if !unchanged || !same_owner {
                // A seek before our claim and a push during recovery can leave
                // the same state. If playback is here, finish receiving it.
                if state.active.as_deref() == Some(self.mirror.me())
                    && let Some(queue) = &state.queue_id
                {
                    // A position-only write or a change of owner may be a push.
                    let recovering_pull = self.mirror.is_active() && same_owner && head.as_ref().is_some_and(|head| {
                        head.revision != stamp.revision && head.current == stamp.current
                            && head.updated_by.as_deref() == Some(&rollback.to)
                    });
                    self.arrival.get_or_insert_with(|| {
                        let source = if recovering_pull { ArrivalSource::RecoverPull(queue.clone()) } else { ArrivalSource::Push(None) };
                        Arrival::new(source)
                    });
                }
                return Ok(false);
            }
        }
        let mut restored_queue = false;
        if let Some(swap) = &mut rollback.queue {
            let Some(selected) = &state.queue_id else { return Ok(false) };
            if selected != &swap.original {
                match &mut swap.replacement {
                    ReplacementQueue::Created(replacement) if selected != replacement => return Ok(false),
                    ReplacementQueue::Created(_) => {}
                    ReplacementQueue::Unconfirmed { observed_empty } => {
                        // A lost creation reply leaves no ID. Creation can only account
                        // for an empty selection while this device still owns playback.
                        if state.active.as_deref() != Some(self.mirror.me()) || observed_empty.as_ref().is_some_and(|id| id != selected) {
                            return Ok(false);
                        }
                        if wire::head(selected)?.current.is_some() || !wire::future_entries(selected, 1)?.is_empty() {
                            self.arrival.get_or_insert_with(|| Arrival::new(ArrivalSource::Push(None)));
                            return Ok(false);
                        }
                        let current = wire::state()?;
                        if state.active != current.active || state.queue_id != current.queue_id {
                            *state = current;
                            if state.active.as_deref() == Some(self.mirror.me()) {
                                self.arrival.get_or_insert_with(|| Arrival::new(ArrivalSource::Push(None)));
                            }
                            return Ok(false);
                        }
                        *observed_empty = Some(selected.clone());
                    }
                }
                self.checked(|| wire::select_queue(&swap.original))?;
                self.mirror.queue_created(swap.original.clone());
                restored_queue = true;
            }
        }
        if already_back {
            self.restore_playing(rollback.playing)?;
            return Ok(restored_queue || rollback.playing);
        }
        state.active = self.checked(|| wire::set_active(&rollback.to))?;
        self.mirror.claimed(state.active.clone());
        if state.active.as_deref() != Some(&rollback.to) {
            return Err(CoreError::Other("the other device is not available yet".into()));
        }
        self.restore_playing(rollback.playing)?;
        Ok(true)
    }

    fn restore_playing(&mut self, playing: bool) -> Result<()> {
        if playing {
            self.checked(|| wire::set_status(true))?;
            self.mirror.status_written(true);
        }
        Ok(())
    }

    fn undo_send(&mut self, claimed: bool, before: Option<String>, queue: Option<QueueSwap>, playing: bool, e: CoreError) -> CoreError {
        if !claimed {
            if self.restore_playing(playing).is_err() {
                self.pending.get_or_insert_with(|| Instant::now() + RETRY);
            }
            return e;
        }
        self.undo_claim(before.map(|to| Rollback { to, queue, playing, pull_from: None }), e)
    }

    fn undo_claim(&mut self, rollback: Option<Rollback>, e: CoreError) -> CoreError {
        let Some(mut rollback) = rollback else { return e };
        let restored = self.checked(wire::state).and_then(|mut state| {
            let result = self.settle_rollback(&mut rollback, &mut state, true);
            if state.active.as_deref() != Some(self.mirror.me()) {
                self.observe_owner(&state);
                if self.last_local.take().is_some_and(|l| l.playing) {
                    self.mirror.still_playing();
                }
                self.pending = None;
            }
            result
        });
        if restored.is_err() {
            self.rollback = Some(rollback);
            // Playback from before the pull is not a reason to keep it; a report after this one is.
            self.last_local = None;
            self.pending = None;
            self.dirty.get_or_insert_with(|| Instant::now() + RETRY);
        } else if self.arrival.is_some() {
            self.dirty.get_or_insert_with(Instant::now);
        }
        e
    }

    pub(super) fn continue_here(&mut self, deadline: Instant) -> Result<Resume> {
        let read = self.refresh_state().inspect_err(|_| {
            self.dirty.get_or_insert_with(|| Instant::now() + RETRY);
        })?;
        if self.arrival.is_some() {
            return self.receive_arrival(read, Some(deadline))?.ok_or_else(nothing_to_continue);
        }
        let (state, head) = read;
        let from = state.active.as_deref().filter(|a| *a != self.mirror.me()).and_then(|a| self.mirror.device(a));
        self.resume(ResumeMode::Pull(deadline), from, state.queue_id.clone().zip(head), state)?.ok_or_else(nothing_to_continue)
    }

    pub(super) fn send_to(&mut self, id: &str, deadline: Instant) -> Result<()> {
        if !self.same_account() {
            return Err(CoreError::NotSignedIn);
        }
        // Only before the first write: once started, the send runs to an answer.
        past(deadline)?;
        // Who owns playback and which queue is selected, as of now, not as last seen.
        self.refresh()?;
        // That read may have used up the time the caller waits: change nothing after it.
        past(deadline)?;
        // Playback just taken over is not loaded here yet: what reports would send is the old one.
        if self.awaiting.is_some() {
            return Err(CoreError::Other("still taking over playback".into()));
        }
        if self.last_local.as_ref().is_none_or(|l| l.current.is_none()) {
            return Err(CoreError::Other("nothing playing".into()));
        }
        // The player this claim displaces, handed back if the send fails before the hand-over.
        let before = self.mirror.state().active.clone().filter(|a| a != self.mirror.me());
        let claimed = self.mirror.state().active.as_deref() != Some(self.mirror.me());
        // Its queue stays as it was: this device writes into a queue of its own.
        let their_queue = self.mirror.queue_id().map(str::to_string).filter(|_| before.is_some());
        // And the playing status, restored if the send fails: that player's, or this
        // device's own when it was already the active player.
        let local_playing = self.last_local.as_ref().is_some_and(|l| l.playing);
        let playing = if before.is_some() { self.mirror.state().status == wire::Status::Playing } else { local_playing };
        // A failed claim may still have reached TIDAL: undo it if it did.
        if claimed && let Err(e) = self.claim() {
            return Err(self.undo_send(claimed, before, None, playing, e));
        }
        let queue_swap = if let Some(original) = their_queue {
            let mut swap = QueueSwap { original, replacement: ReplacementQueue::Unconfirmed { observed_empty: None } };
            let replacement = match self.checked(wire::post_queue) {
                Ok(q) => q,
                Err(e) => return Err(self.undo_send(claimed, before, Some(swap), playing, e)),
            };
            swap.replacement = ReplacementQueue::Created(replacement.clone());
            // The server can select the new queue even if the reply is lost.
            if let Err(e) = self.checked(|| wire::select_queue(&replacement)) {
                return Err(self.undo_send(claimed, before, Some(swap), playing, e));
            }
            self.mirror.queue_created(replacement);
            Some(swap)
        } else {
            None
        };
        if !self.write_local(true) {
            let e = CoreError::Other("could not write the queue".into());
            return Err(self.undo_send(claimed, before, queue_swap, playing, e));
        }
        // Paused before the target owns the state, so this write cannot land after its own.
        if let Err(e) = self.checked(|| wire::set_status(false)) {
            return Err(self.undo_send(claimed, before, queue_swap, playing, e));
        }
        self.mirror.status_written(false);
        // A failed call leaves the outcome unknown: read who is active now.
        let active = match self.checked(|| wire::set_active(id)) {
            Ok(a) => Ok(a),
            Err(e) => self.checked(wire::state).map(|s| s.active).map_err(|_unread| e),
        };
        let me = self.mirror.me().to_string();
        match active {
            Ok(Some(a)) if a == id => {}
            // An unattached target leaves no active player: hand playback back to
            // the device this send took it from, if any.
            Ok(a) if before.is_some() && (a.is_none() || a.as_deref() == Some(me.as_str())) => {
                let e = CoreError::Other("the device is not available".into());
                return Err(self.undo_send(claimed, before, queue_swap, playing, e));
            }
            // Otherwise take it back here and undo the pause.
            Ok(a) if a.is_none() || a.as_deref() == Some(me.as_str()) => {
                if self.claim().and_then(|()| self.restore_playing(local_playing)).is_err() {
                    self.ownership_unknown();
                }
                return Err(CoreError::Other("the device is not available".into()));
            }
            // A third device claimed meanwhile: it keeps playback, and the next
            // read reports the move so this device pauses.
            Ok(_) => {
                // Nothing more is written from here as the active player, and the
                // report from before the send must not claim playback back.
                self.ownership_unknown();
                self.pending = None;
                // Reports of this playback until the move pauses it claim nothing.
                self.sent = self.last_local.take().and_then(|l| l.current);
                self.mirror.still_playing();
                return Err(CoreError::Other("another device took over playback".into()));
            }
            // The target may have it or not: the next read tells, and a move pauses here.
            // The report from before the send waits for that read: written again if this
            // device turns out to be still active, dropped otherwise.
            Err(e) => {
                self.ownership_unknown();
                self.pending = None;
                self.quarantine_track = self.last_local.as_ref().and_then(|l| l.current.clone());
                self.quarantined = self.last_local.take().map(|l| (l, self.last_local_at));
                return Err(e);
            }
        }
        self.mirror.released_to(id);
        self.sent = self.last_local.as_ref().and_then(|l| l.current.clone());
        Ok(())
    }

    /// Who is active is unknown: nothing is written as the active player until
    /// a read settles it, and playing here claims first.
    fn ownership_unknown(&mut self) {
        self.mirror.ownership_unknown();
        self.dirty.get_or_insert_with(Instant::now);
    }

    /// Writes the last report; `sending` (right before a hand-over) also writes
    /// its position. `false` on failure, and then it is tried again later.
    pub(super) fn write_local(&mut self, sending: bool) -> bool {
        let Some(local) = self.last_local.clone() else { return true };
        if !self.same_account() {
            return false;
        }
        // A failed pull still holds playback it is about to hand back: nothing
        // from here is written over the source's queue until that is settled.
        // The same while playback sent here is still being read: the old local
        // playback must not overwrite the queue that arrived.
        if self.rollback.is_some() || self.arrival.is_some() {
            self.pending.get_or_insert_with(|| Instant::now() + RETRY);
            return false;
        }
        if sending {
            self.mirror.force_position();
        }
        // Written later than reported (throttle, retries): where it plays now.
        let mut local = local;
        if local.playing {
            local.position_ms += i64::try_from(self.last_local_at.elapsed().as_millis()).unwrap_or(0);
        }
        let writes = self.mirror.plan(&local, now_ms());
        match self.apply(writes, &local, Instant::now(), sending) {
            Ok(()) => {
                self.backoff = RETRY;
                true
            }
            Err(e) => {
                log::warn!("handoff: write failed, retrying in {}s error={e}", self.backoff.as_secs());
                self.mirror.write_failed();
                self.pending.get_or_insert_with(|| Instant::now() + self.backoff);
                self.backoff = (self.backoff * 2).min(MAX_RETRY);
                false
            }
        }
    }

    /// `planned`: when `local`'s position was true; a playing position moves on
    /// by the time the writes before it took. `sending`: the queue is handed
    /// over right after, so only a rewritten queue's current entry is read back.
    fn apply(&mut self, writes: Vec<Write>, local: &LocalPlayback, planned: Instant, sending: bool) -> Result<()> {
        let me = self.mirror.me().to_string();
        for w in writes {
            // A sign-in to another account during the batch ends it.
            if !self.same_account() {
                return Err(CoreError::NotSignedIn);
            }
            match w {
                Write::Claim => self.claim()?,
                Write::NewQueue => self.mirror.queue_created(wire::create_queue()?),
                Write::Queue(tracks) => {
                    let q = self.queue()?;
                    let repeat = local.queue_repeat();
                    let source = local.queue_source();
                    let batch = wire::rewrite(&q, &tracks, repeat, source)?;
                    let head = wire::head(&q)?;
                    let mut entries: Vec<wire::Entry> = head.current.into_iter().collect();
                    if !sending {
                        entries.extend(wire::future_entries(&q, MAX_FUTURE)?);
                    }
                    self.mirror.queue_written(tracks, entries, batch, head.revision, repeat, source);
                }
                Write::Append { batch, tracks, capped } => {
                    let q = self.queue()?;
                    let rev = wire::append(&q, &tracks, &batch, local.queue_source())?;
                    self.mirror.appended(tracks, capped, wire::future_entries(&q, MAX_FUTURE)?, rev);
                }
                Write::Repeat(r) => {
                    let rev = wire::set_repeat(&self.queue()?, r)?;
                    self.mirror.repeat_written(r, rev);
                }
                Write::Current { index, position_ms } => {
                    let e = self.mirror.entry(index).ok_or_else(|| CoreError::Other("queue entry missing".into()))?;
                    let q = self.queue()?;
                    if sending && let Some((batch, tracks)) = self.mirror.take_send_extension(index, local) {
                        wire::append(&q, &tracks, &batch, QueueSource::Fixed)?;
                    }
                    let position_ms = if local.playing { position_ms + i64::try_from(planned.elapsed().as_millis()).unwrap_or(0) } else { position_ms };
                    let rev = wire::set_current(&q, &e, position_ms, &me)?;
                    self.mirror.current_written(index, position_ms, local.playing, now_ms(), rev);
                }
                Write::Status { playing } => {
                    wire::set_status(playing)?;
                    self.mirror.status_written(playing);
                }
            }
        }
        Ok(())
    }

    fn queue(&self) -> Result<String> {
        self.mirror.queue_id().map(str::to_string).ok_or_else(|| CoreError::Other("no queue".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback(current: &str, future: &[&str], position_ms: i64) -> LocalPlayback {
        LocalPlayback { current: Some(current.into()), future: future.iter().map(|t| (*t).to_string()).collect(), position_ms, playing: true, repeat: Repeat::Off, ..LocalPlayback::default() }
    }

    #[test]
    fn a_takeover_counts_the_position_from_the_resume_read() {
        let read_at = Instant::now();
        let now = read_at + Duration::from_secs(12);
        // The wait restarted when what follows arrived, 10 s after the read.
        let t = Takeover { resumed: playback("1", &["2", "3"], 10_000), read_at, until: read_at + Duration::from_secs(10) + TAKEOVER };
        assert!(t.reported_by(&playback("1", &["2", "3"], 22_000), now));
        assert!(!t.reported_by(&playback("1", &["2", "3"], 40_000), now));
        assert!(!t.reported_by(&playback("1", &["2", "3"], 2_000), now));
    }

    #[test]
    fn a_takeover_waits_for_what_follows() {
        let read_at = Instant::now();
        let mut t = Takeover { resumed: playback("1", &[], 10_000), read_at, until: read_at + TAKEOVER };
        // Before the future is read, the current track alone is the resumed playback.
        assert!(t.reported_by(&playback("1", &[], 10_000), read_at));
        t.resumed.future = vec!["2".into()];
        assert!(!t.reported_by(&playback("1", &[], 10_000), read_at));
        assert!(t.reported_by(&playback("1", &["2"], 10_000), read_at));
        assert!(!t.reported_by(&playback("9", &["2"], 10_000), read_at));
    }
}
