//! Listen Together on the desktop: glue between the shared core
//! (`tonearm_core::live`, iroh transport) and the `GStreamer` player.
//!
//! The host publishes its queue and playback anchors; guests load the host's
//! track through their own TIDAL session and follow the anchors with the
//! core's drift policy with seeks only: the playback rate is never changed.
//! Only metadata travels.

pub mod state;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::gio::prelude::*;
use tonearm_core::live::drift::{Correction, HOST_JUMP_MS, SEEK_MS};
use tonearm_core::live::net::{LiveEvent, LiveGuest, LiveHost, LiveListener, NetConfig};
use tonearm_core::live::proto::{GuestCommand, ReadyTarget};
use tonearm_core::live::session::{GuestEvent, HostCommand, Refusal, Target};
use tonearm_core::live::queue::QueueItem;
use tonearm_core::live::MAX_QUEUE;

use crate::i18n::tr;
use crate::player::{self, PlaybackStatus, QueueKind};
use crate::signals::{State, CONTINUE};
use crate::{global_signal, settings};
pub use state::{Ended, Phase};

global_signal!(pub fn phase() -> State<Phase> = State::new(Phase::Idle));
// Guest playback control: the host's toggle while hosting, the host's
// permission while listening. Off otherwise.
global_signal!(pub fn guest_control() -> State<bool> = State::new(false));
// The other side is out of reach (see `state::peer_offline`): user playback
// controls pause on both ends. Independent of `guest_control`.
global_signal!(pub fn peer_offline() -> State<bool> = State::new(false));
// Guest: the host's queue after the playing entry, for the queue view.
global_signal!(pub fn guest_up_next() -> State<Vec<crate::model::Track>> = State::new(Vec::new()));
global_signal!(pub fn guest_queue_complete() -> State<bool> = State::new(false));

enum Session {
    Host(Arc<LiveHost>),
    Guest(Arc<LiveGuest>),
}

#[cfg(test)]
type RecordedAnchor = (Option<String>, Duration);

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// Bumped for every new or ended session; stale events are dropped.
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    /// Host: the shared queue as last published, entry id and where that
    /// entry is in the player, in order.
    static PUBLISHED: RefCell<Vec<(String, Slot)>> = const { RefCell::new(Vec::new()) };
    static APPLYING_QUEUE_EDIT: Cell<bool> = const { Cell::new(false) };
    /// Host: last published (status, loading or buffering).
    static LAST_STATUS: Cell<Option<(PlaybackStatus, bool)>> = const { Cell::new(None) };
    /// Guest: track loads started to follow the host.
    static LOADS: RefCell<LoadGate> = RefCell::new(LoadGate::default());
    /// Guest: aligned start of the host's track (see [`StartGate`]).
    static START: RefCell<StartGate> = RefCell::new(StartGate::default());
    /// Guest: pending timer for the aligned start (see [`start_on_time`]).
    static START_TIMER: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
    /// Guest: track that finished naturally on EOS, with its known duration (ms).
    static ENDED_TRACK: RefCell<Option<(String, i64)>> = const { RefCell::new(None) };
    /// Guest: last paused seek destination issued for a track (deduplicates async seeks).
    static LAST_PAUSED_SEEK: RefCell<Option<(String, i64, Option<u64>)>> = const { RefCell::new(None) };
    /// Guest: resolved upcoming tracks for offline tunnel transitions and duration dead-reckoning.
    static TRACK_CACHE: RefCell<HashMap<String, crate::model::Track>> = RefCell::new(HashMap::new());
    static UPCOMING_DESIRED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static UPCOMING_TRACKS: RefCell<std::collections::HashSet<String>> = RefCell::new(std::collections::HashSet::new());
    static UPCOMING_KEY: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static UPCOMING_IN_FLIGHT: RefCell<std::collections::HashSet<String>> = RefCell::new(std::collections::HashSet::new());
    static UPCOMING_GEN: Cell<u64> = const { Cell::new(0) };
    static UPCOMING_FAILED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Guest: what [`guest_up_next`] shows, in shared-queue terms.
    static UP_NEXT: RefCell<UpNext> = RefCell::new(UpNext::default());
    /// Host: track of the last published anchor, to spot a track change.
    static LAST_TRACK: RefCell<Option<String>> = const { RefCell::new(None) };
    static HOOKED: Cell<bool> = const { Cell::new(false) };
    static OUTPUT_DELAY: Cell<i32> = const { Cell::new(0) };
    /// Host: accepted guest batches waiting to be fetched, in arrival order;
    /// a Play Next batch carries the ticket that keeps its place in line.
    static HOST_ENQUEUE: RefCell<VecDeque<GuestBatch>> = const { RefCell::new(VecDeque::new()) };
    static HOST_ENQUEUE_BUSY: Cell<bool> = const { Cell::new(false) };
    /// Guest: enqueue chunks paced against the command budget (`true`: Play Next).
    static OUTBOX: RefCell<Outbox<(GuestCommand, bool)>> = RefCell::new(Outbox::default());
    static OUTBOX_BUSY: Cell<bool> = const { Cell::new(false) };
    /// Host: the core's last report that a joined guest can't be reached.
    static PEERS_UNREACHABLE: Cell<bool> = const { Cell::new(false) };
    /// Host: the player is paused only because a new track waits for the
    /// guests to have it ready (see [`hold_player`]).
    static HELD: Cell<bool> = const { Cell::new(false) };
    static HELD_SEEK: Cell<Option<Duration>> = const { Cell::new(None) };
    #[cfg(test)]
    static TEST_GUEST: Cell<Option<bool>> = const { Cell::new(None) };
    #[cfg(test)]
    static TEST_ANCHORS: RefCell<Option<Vec<RecordedAnchor>>> = const { RefCell::new(None) };
}

/// Guest: [`guest_up_next`] rows, in shared-queue terms.
#[derive(Debug, Default, PartialEq, Eq)]
struct UpNext {
    playing: Option<String>,
    ids: Vec<String>,
}

const OUTPUT_DELAY_KEY: &str = "live-output-delay";
/// Guest: how many entries after the playing one the queue view shows.
const UP_NEXT_ROWS: usize = 30;
const GUEST_TICK: Duration = Duration::from_millis(250);
const HOST_REFRESH: Duration = Duration::from_secs(5);
/// Host: how often a held new track checks whether it may start.
const HOLD_POLL: Duration = Duration::from_millis(50);

fn current_generation() -> u64 {
    GENERATION.with(Cell::get)
}

fn next_generation() -> u64 {
    GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    })
}

fn host() -> Option<Arc<LiveHost>> {
    SESSION.with(|s| match &*s.borrow() {
        Some(Session::Host(h)) => Some(Arc::clone(h)),
        _ => None,
    })
}

fn guest() -> Option<Arc<LiveGuest>> {
    SESSION.with(|s| match &*s.borrow() {
        Some(Session::Guest(g)) => Some(Arc::clone(g)),
        _ => None,
    })
}

pub fn guest_expects_playback() -> bool {
    let track = guest().and_then(|g| g.expected_playing_track(i64::from(output_delay_ms())));
    let Some(track) = track else { return false };
    player::current_track_id().as_deref() == Some(track.as_str())
        || LOADS.with(|loads| loads.borrow().pending.as_ref().is_some_and(|(id, _)| id == &track))
}

// ---------------------------------------------------------------- settings

fn has_delay_key() -> bool {
    settings::player().settings_schema().is_some_and(|s| s.has_key(OUTPUT_DELAY_KEY))
}

/// Extra delay (ms) a guest adds for its audio output (Bluetooth etc.).
/// Falls back to an in-memory value when an older schema is installed.
pub fn output_delay_ms() -> i32 {
    if has_delay_key() { settings::player().int(OUTPUT_DELAY_KEY) } else { OUTPUT_DELAY.with(Cell::get) }
}

pub fn set_output_delay_ms(ms: i32) {
    if has_delay_key() {
        if let Err(e) = settings::player().set_int(OUTPUT_DELAY_KEY, ms) {
            log::warn!("failed to store the Listen Together output delay error={e}");
        }
    } else {
        OUTPUT_DELAY.with(|d| d.set(ms));
    }
}

// ---------------------------------------------------------------- events

#[derive(Debug)]
struct Listener {
    generation: u64,
    tx: async_channel::Sender<(u64, LiveEvent)>,
}

impl LiveListener for Listener {
    fn on_event(&self, ev: LiveEvent) {
        // Called from the transport's threads; hand over to the main loop.
        drop(self.tx.try_send((self.generation, ev)));
    }
}

fn listener(generation: u64) -> Arc<dyn LiveListener> {
    let (tx, rx) = async_channel::unbounded();
    glib::spawn_future_local(async move {
        while let Ok((g, ev)) = rx.recv().await {
            if g == current_generation() {
                on_event(&ev);
            }
        }
    });
    Arc::new(Listener { generation, tx })
}

fn on_event(ev: &LiveEvent) {
    match ev {
        LiveEvent::Command(c) => {
            apply_guest_command(c);
            return;
        }
        LiveEvent::Guest(GuestEvent::ControlChanged(allowed)) if guest().is_some() => {
            if !allowed {
                OUTBOX.with(|o| drop(std::mem::take(&mut *o.borrow_mut())));
            }
            guest_control().set(*allowed);
        }
        LiveEvent::PeersUnreachable(unreachable) if host().is_some() => {
            PEERS_UNREACHABLE.with(|p| p.set(*unreachable));
            refresh_peer_offline();
        }
        _ => {}
    }
    let current = phase().get();
    if let Some(next) = state::apply_event(&current, ev) {
        if let Phase::Ended(e) = &next {
            player::toasts().notify(&state::ended_message(e));
            teardown();
        } else if next == Phase::Idle {
            teardown();
        }
        phase().set(next);
    }
    if guest().is_some() {
        if matches!(ev, LiveEvent::Guest(GuestEvent::Joined { .. })) {
            UPCOMING_FAILED_AT.with(|t| t.set(None));
            LOADS.with(|l| l.borrow_mut().forget_failure());
        }
        if matches!(ev, LiveEvent::Guest(GuestEvent::Joined { .. } | GuestEvent::QueueChanged | GuestEvent::PlaybackChanged)) {
            refresh_upcoming_metadata();
            refresh_up_next();
        }
        guest_tick();
    }
}

/// Name shown to the other side. The login name, not the account's real
/// (GECOS) name: invitations can come from anyone, so joining must not
/// disclose the user's full name.
fn display_name() -> String {
    glib::user_name().to_string_lossy().trim().to_string()
}

/// Keeps [`peer_offline`] in step with the session phase and the OS network.
pub fn init() {
    phase().on_lazy(|_| {
        refresh_peer_offline();
        CONTINUE
    });
    crate::connectivity::online().on_lazy(|_| {
        refresh_peer_offline();
        CONTINUE
    });
}

/// The OS reports a usable network, possibly a new one: Listen Together redials
/// at once instead of waiting out a dial started on the old path, and a host
/// track that failed to load while offline is tried again right away.
pub fn network_changed() {
    if let Some(h) = host() {
        h.network_change();
    }
    if let Some(g) = guest() {
        g.network_change();
        LOADS.with(|l| l.borrow_mut().forget_failure());
        guest_tick();
    }
}

/// What the session's link is doing, for the panel; `None` outside a session.
pub fn connection() -> Option<state::Connection> {
    if let Some(g) = guest() {
        let path = g.path();
        // Between connections the clock estimate belongs to the old one.
        let (clock_offset_ms, clock_rtt_ms) = if path.is_some() { g.clock_stats() } else { (None, None) };
        return Some(state::Connection::Guest { path, clock_offset_ms, clock_rtt_ms, link: g.link() });
    }
    host().map(|h| state::Connection::Host(h.guest_links()))
}

fn refresh_peer_offline() {
    let offline = state::peer_offline(&phase().get(), PEERS_UNREACHABLE.with(Cell::get), crate::connectivity::online().get());
    if peer_offline().get() != offline {
        peer_offline().set(offline);
        if !offline && HOST_ENQUEUE.with(|q| !q.borrow().is_empty()) {
            pump_host_enqueue();
        }
    }
}

/// `true`, with a toast, while the peer is out of reach: user playback
/// controls wait until both devices reconnect.
pub fn refuses_offline() -> bool {
    if !peer_offline().get() {
        return false;
    }
    player::toasts().notify(&tr("Controls are paused until both devices reconnect"));
    true
}

// ---------------------------------------------------------------- lifecycle

/// Host: opens a session and starts publishing the local player.
pub fn start_host() {
    if phase().get().is_active() {
        return;
    }
    let generation = next_generation();
    phase().set(Phase::Starting);
    let l = listener(generation);
    let name = display_name();
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(move || LiveHost::start(name, &NetConfig::default(), l)).await;
        if generation != current_generation() {
            if let Ok(Ok(h)) = r {
                drop(gio::spawn_blocking(move || h.end()));
            }
            return;
        }
        match r {
            Ok(Ok(h)) => {
                let h = Arc::new(h);
                h.set_play_next(true);
                let url = h.ticket_url();
                SESSION.with(|s| *s.borrow_mut() = Some(Session::Host(h)));
                install_hooks();
                guest_control().set(false);
                phase().set(Phase::Hosting { url, guests: Vec::new() });
                publish_queue();
                start_host_refresh(generation);
            }
            Ok(Err(e)) => fail(&format!("{e}")),
            Err(_) => fail("host start panicked"),
        }
    });
}

/// Guest: joins from an `sdat://join/<ticket>` link.
pub fn join(url: &str) {
    match phase().get() {
        p if p.is_host() => {
            player::toasts().notify(&tr("End your session before joining another one"));
            return;
        }
        p if p.is_active() => end(),
        _ => {}
    }
    let generation = next_generation();
    phase().set(Phase::Joining);
    match LiveGuest::join(url, display_name(), &NetConfig::default(), listener(generation)) {
        Ok(g) => {
            // Local "play next" requests made before joining must not reach the host.
            player::invalidate_play_next();
            SESSION.with(|s| *s.borrow_mut() = Some(Session::Guest(Arc::new(g))));
            install_hooks();
            start_guest_tick(generation);
        }
        Err(e) => fail(&format!("{e}")),
    }
}

fn fail(err: &str) {
    log::error!("Listen Together failed error={err}");
    teardown();
    let e = Ended::Failed;
    player::toasts().notify(&state::ended_message(&e));
    phase().set(Phase::Ended(e));
}

/// Ends (host) or leaves (guest) the current session.
pub fn end() {
    match SESSION.with(|s| s.borrow_mut().take()) {
        Some(Session::Host(h)) => drop(gio::spawn_blocking(move || h.end())),
        Some(Session::Guest(g)) => g.leave(),
        None => {}
    }
    teardown();
    phase().set(Phase::Idle);
}

/// Clears an "ended" message.
pub fn dismiss() {
    if matches!(phase().get(), Phase::Ended(_)) {
        phase().set(Phase::Idle);
    }
}

/// Stops everything tied to the current session; bumping the generation
/// also stops its timers and drops its late events.
fn teardown() {
    next_generation();
    player::invalidate_play_next();
    let was_guest = matches!(SESSION.with(|s| s.borrow_mut().take()), Some(Session::Guest(_))) || phase().get().is_guest();
    PUBLISHED.with(RefCell::take);
    UP_NEXT.with(RefCell::take);
    if guest_queue_complete().get() {
        guest_queue_complete().set(false);
    }
    if guest_up_next().with(|t| !t.is_empty()) {
        guest_up_next().set(Vec::new());
    }
    PEERS_UNREACHABLE.with(|p| p.set(false));
    HELD_SEEK.set(None);
    if HELD.with(|h| h.replace(false)) {
        player::play();
    }
    if guest_control().get() {
        guest_control().set(false);
    }
    let loading = LOADS.with(RefCell::take).is_loading();
    LAST_STATUS.with(|l| l.set(None));
    START.with(RefCell::take);
    cancel_start_timer();
    ENDED_TRACK.with(RefCell::take);
    LAST_PAUSED_SEEK.with(RefCell::take);
    TRACK_CACHE.with(|c| c.borrow_mut().clear());
    UPCOMING_DESIRED.with(|d| d.borrow_mut().clear());
    UPCOMING_TRACKS.with(|t| t.borrow_mut().clear());
    UPCOMING_KEY.with(|k| k.borrow_mut().clear());
    UPCOMING_IN_FLIGHT.with(|f| f.borrow_mut().clear());
    UPCOMING_GEN.with(|g| g.set(g.get().wrapping_add(1)));
    UPCOMING_FAILED_AT.with(|t| t.set(None));
    LAST_TRACK.with(RefCell::take);
    if was_guest {
        // A host track still loading would start after we left: the player
        // handles triggers in order, so this stop lands after that load.
        if loading {
            player::stop();
        }
    }
}

// ---------------------------------------------------------------- guest control

/// Host: lets guests play/pause, skip, and add, reorder or remove tracks (off by default).
pub fn set_allow_guest_control(allowed: bool) {
    let Some(h) = host() else { return };
    h.set_guest_control(allowed);
    guest_control().set(h.guest_control());
}

/// Host: applies an accepted guest command through the normal player path;
/// the usual queue and playback publishing then updates every guest.
fn apply_guest_command(c: &HostCommand) {
    let Some(h) = host() else { return };
    if !h.guest_control() {
        return;
    }
    if let GuestCommand::Enqueue { track_ids } = &c.cmd {
        log::info!("applying a Listen Together guest command peer={} cmd={:?}", c.peer, c.cmd);
        // A Play Next takes its place in line now, like the host's own; pumping defers while peer_offline.
        let ticket = c.next.then(player::play_next_ticket);
        HOST_ENQUEUE.with(|q| q.borrow_mut().push_back((current_generation(), track_ids.clone(), ticket)));
        pump_host_enqueue();
        return;
    }
    if peer_offline().get() {
        return;
    }
    log::info!("applying a Listen Together guest command peer={} cmd={:?}", c.peer, c.cmd);
    if matches!(c.cmd, GuestCommand::Play | GuestCommand::Pause) && held_play_pause(c.cmd == GuestCommand::Play) {
        return;
    }
    match &c.cmd {
        GuestCommand::Play => player::play(),
        GuestCommand::Pause => player::pause(),
        GuestCommand::Next => player::next(),
        // `seeked` publishes the new anchor right away.
        GuestCommand::Seek { position_ms } => {
            let _ = player::seek_to_position(Duration::from_millis(u64::try_from(*position_ms).unwrap_or(0)), true);
        }
        GuestCommand::Move { .. } | GuestCommand::Remove { .. } => edit_queue(&c.cmd),
        GuestCommand::Enqueue { .. } | GuestCommand::Unknown => {}
    }
}

/// `true` while the host session that accepted a guest request is still
/// live and still lets guests control playback.
pub(crate) fn guest_request_still_valid(generation: u64) -> bool {
    generation == current_generation() && host().is_some_and(|h| h.guest_control())
}

/// Host: fetches queued guest tracks one at a time, so they land in the
/// order they were sent and a busy guest can't flood the API workers, and
/// drops them once the session ends or control is turned off. Pauses without
/// discarding accepted tracks while a peer is temporarily unreachable.
fn pump_host_enqueue() {
    if peer_offline().get() || HOST_ENQUEUE_BUSY.with(|b| b.replace(true)) {
        return;
    }
    glib::spawn_future_local(async {
        loop {
            if peer_offline().get() {
                break;
            }
            let Some((generation, ids, mut ticket)) = HOST_ENQUEUE.with(|q| q.borrow_mut().pop_front()) else {
                break;
            };
            let mut tracks = Vec::new();
            let mut deferred = false;
            let mut handled_batch = false;
            if ids.len() > 1 {
                if guest_request_still_valid(generation) {
                    let fetch_ids = ids.clone();
                    let res = crate::api::run(move || crate::service::get_tracks(&fetch_ids)).await;
                    if peer_offline().get() {
                        HOST_ENQUEUE.with(|q| q.borrow_mut().push_front((generation, ids, ticket.take())));
                        break;
                    } else {
                        match res {
                            Ok(found) if ticket.is_some() => {
                                tracks = found;
                                handled_batch = true;
                            }
                            Ok(found) if guest_request_still_valid(generation) => {
                                player::add_tracklist_to_user_queue(found);
                                handled_batch = true;
                            }
                            Ok(_) => handled_batch = true,
                            Err(e) => {
                                // Fall back to per-track fetches so one bad ID or transient error doesn't drop the whole batch.
                                log::warn!("batched guest track lookup failed, falling back count={} error={e}", ids.len());
                            }
                        }
                    }
                } else {
                    handled_batch = true;
                }
            }
            if !handled_batch {
                for (idx, id) in ids.iter().enumerate() {
                    if !guest_request_still_valid(generation) {
                        break;
                    }
                    if peer_offline().get() {
                        let rest = if ticket.is_some() { ids.clone() } else { ids[idx..].to_vec() };
                        HOST_ENQUEUE.with(|q| q.borrow_mut().push_front((generation, rest, ticket.take())));
                        deferred = true;
                        break;
                    }
                    let fetch_id = id.clone();
                    let res = crate::api::run(move || crate::service::get_track(&fetch_id)).await;
                    if peer_offline().get() {
                        let rest = if ticket.is_some() { ids.clone() } else { ids[idx..].to_vec() };
                        HOST_ENQUEUE.with(|q| q.borrow_mut().push_front((generation, rest, ticket.take())));
                        deferred = true;
                        break;
                    }
                    match res {
                        Ok(track) if ticket.is_some() => tracks.push(track),
                        Ok(track) if guest_request_still_valid(generation) => player::add_tracklist_to_user_queue(vec![track]),
                        Ok(_) => {}
                        Err(e) => log::warn!("failed to queue a guest track id={id} error={e}"),
                    }
                }
            }
            if deferred {
                break;
            }
            if let Some(ticket) = ticket.take() {
                // Completed even when dropped, so later Play Next requests aren't held up.
                player::complete_play_next(ticket, tracks, Some(generation));
            }
        }
        HOST_ENQUEUE_BUSY.with(|b| b.set(false));
    });
}

/// Session generation, track ids and, for a Play Next, its reserved ticket.
type GuestBatch = (u64, Vec<String>, Option<player::PlayNextTicket>);

/// Guest commands waiting for room in the command budget, tagged with the
/// session they belong to.
#[derive(Debug)]
pub struct Outbox<T> {
    items: VecDeque<(u64, T)>,
    failures: u32,
}

impl<T> Default for Outbox<T> {
    fn default() -> Self {
        Self { items: VecDeque::new(), failures: 0 }
    }
}

/// What the outbox needs next.
#[derive(Debug, PartialEq, Eq)]
pub enum Pump {
    /// Everything was sent (or belonged to an old session).
    Empty,
    /// The head could not be sent yet; try again after a short wait.
    Wait,
    /// The host stayed unreachable; the rest was dropped.
    GaveUp,
    /// The host took away guest control; the rest was dropped.
    Refused,
}

/// Retries for one item while the host is unreachable, `OUTBOX_RETRY` apart
/// (about 10 s). A full command budget is waited out without counting.
pub const OUTBOX_RETRIES: u32 = 20;
const OUTBOX_RETRY: Duration = Duration::from_millis(500);

impl<T: Clone> Outbox<T> {
    pub fn push(&mut self, generation: u64, item: T) {
        self.items.push_back((generation, item));
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Sends items in order until one is refused; stale items are skipped.
    pub fn pump(&mut self, generation: u64, mut send: impl FnMut(T) -> Result<(), Refusal>) -> Pump {
        while let Some((g, item)) = self.items.front().cloned() {
            if g != generation {
                self.items.pop_front();
                continue;
            }
            match send(item) {
                Ok(()) | Err(Refusal::Invalid) => {}
                Err(Refusal::Busy) => return Pump::Wait,
                Err(Refusal::NotAllowed) => {
                    self.items.clear();
                    self.failures = 0;
                    return Pump::Refused;
                }
                Err(Refusal::Unreachable) => {
                    self.failures += 1;
                    if self.failures >= OUTBOX_RETRIES {
                        self.items.clear();
                        self.failures = 0;
                        return Pump::GaveUp;
                    }
                    return Pump::Wait;
                }
            }
            self.failures = 0;
            self.items.pop_front();
        }
        Pump::Empty
    }
}

fn pump_outbox() {
    if OUTBOX_BUSY.with(|b| b.replace(true)) {
        return;
    }
    glib::spawn_future_local(async {
        loop {
            // A dead zone does not use up the retries: the requests wait for the reconnect.
            if peer_offline().get() && guest().is_some() && OUTBOX.with(|o| !o.borrow().is_empty()) {
                glib::timeout_future(OUTBOX_RETRY).await;
                continue;
            }
            let generation = current_generation();
            let g = guest();
            let step = OUTBOX.with(|o| {
                o.borrow_mut().pump(generation, |(cmd, next)| {
                    let g = g.as_ref().ok_or(Refusal::Unreachable)?;
                    if !guest_control().get() {
                        return Err(Refusal::NotAllowed);
                    }
                    match cmd {
                        GuestCommand::Enqueue { track_ids } if next => g.send_play_next(track_ids),
                        cmd => g.send_command(cmd),
                    }
                })
            });
            match step {
                Pump::Empty => break,
                Pump::Wait => glib::timeout_future(OUTBOX_RETRY).await,
                Pump::GaveUp => {
                    if guest().is_some() {
                        player::toasts().notify(&tr("Could not reach the host, try again in a moment"));
                    }
                    break;
                }
                Pump::Refused => {
                    if guest().is_some() {
                        player::toasts().notify(&tr("The host controls playback"));
                    }
                    break;
                }
            }
        }
        OUTBOX_BUSY.with(|b| b.set(false));
    });
}

/// What a user action does while listening to someone else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Not a guest: act locally.
    Local,
    /// Send this to the host.
    Send(GuestCommand),
    /// A guest cannot do this now.
    Locked,
}

/// Pure routing of a guest's play/pause: with permission it asks the host
/// for the opposite of the host's state.
pub fn route_play_pause(is_guest: bool, allowed: bool, host_playing: bool) -> Route {
    match (is_guest, allowed) {
        (false, _) => Route::Local,
        (true, false) => Route::Locked,
        (true, true) => Route::Send(if host_playing { GuestCommand::Pause } else { GuestCommand::Play }),
    }
}

pub fn route(is_guest: bool, allowed: bool, cmd: GuestCommand) -> Route {
    match (is_guest, allowed) {
        (false, _) => Route::Local,
        (true, false) => Route::Locked,
        (true, true) => Route::Send(cmd),
    }
}

/// Runs a routed action; returns `true` when it was handled here (sent or
/// refused), `false` when the caller should act locally.
fn run(r: Route) -> bool {
    match r {
        Route::Local => false,
        Route::Locked => {
            player::toasts().notify(&tr("The host controls playback"));
            true
        }
        Route::Send(cmd) => {
            send(cmd);
            true
        }
    }
}

/// Sends `cmd` to the host; `false`, with a toast, when it was refused.
fn send(cmd: GuestCommand) -> bool {
    match guest().map_or(Err(Refusal::Unreachable), |g| g.send_command(cmd)) {
        Ok(()) => return true,
        Err(Refusal::Invalid) => {}
        Err(Refusal::Unreachable) => player::toasts().notify(&tr("Could not reach the host, try again in a moment")),
        Err(Refusal::NotAllowed) => player::toasts().notify(&tr("The host controls playback")),
        Err(Refusal::Busy) => player::toasts().notify(&tr("Too many requests, try again in a moment")),
    }
    false
}

#[cfg(test)]
pub(crate) fn set_test_guest(v: Option<bool>) {
    TEST_GUEST.with(|g| g.set(v));
}

pub(crate) fn is_guest() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_GUEST.with(Cell::get) {
        return v;
    }
    guest().is_some()
}

/// Records that the guest's local copy finished naturally on EOS so ticks do
/// not reload the finishing song while the host is still in its last seconds.
pub fn on_guest_eos() {
    if let Some(id) = player::current_track_id() {
        let dur = ms(player::playback_state_changed().get().duration);
        ENDED_TRACK.with(|e| *e.borrow_mut() = Some((id, dur)));
    }
}

/// Do not reload an ended guest copy while the host is still finishing the
/// last seconds of the same song within drift tolerance.
const END_GUARD_MS: i64 = 5_000;

/// The player stopped `track` on an error; returns whether to tell the user.
/// A guest counts it as a failed load, so the next tick does not reload the
/// host's track (and fail again) at once.
pub fn playback_failed(track: Option<&str>) -> bool {
    match track {
        Some(t) if is_guest() => LOADS.with(|l| l.borrow_mut().failed(t, Instant::now())),
        _ => true,
    }
}

/// UI play/pause. Guests ask the host (or are refused).
pub fn user_play_pause() {
    if refuses_offline() {
        return;
    }
    if start_held_playback() {
        return;
    }
    let playing = guest().and_then(|g| g.target(0)).is_some_and(|t| t.playing);
    if !run(route_play_pause(is_guest(), guest_control().get(), playing)) {
        player::play_pause();
    }
}

pub fn user_play() {
    if refuses_offline() {
        return;
    }
    if start_held_playback() {
        return;
    }
    if !run(route(is_guest(), guest_control().get(), GuestCommand::Play)) {
        player::play();
    }
}

pub fn user_pause() {
    if refuses_offline() {
        return;
    }
    if held_play_pause(false) {
        return;
    }
    if !run(route(is_guest(), guest_control().get(), GuestCommand::Pause)) {
        player::pause();
    }
}

pub fn user_next() {
    if refuses_offline() {
        return;
    }
    if !run(route(is_guest(), guest_control().get(), GuestCommand::Next)) {
        player::next();
    }
}

/// UI seek. Guests with control ask the host (it moves everyone at once);
/// `true` when handled here, `false` when the caller should seek locally.
pub fn user_seek(to: Duration) -> bool {
    if refuses_offline() {
        return true;
    }
    let ms = i64::try_from(to.as_millis()).unwrap_or(i64::MAX);
    if is_guest() && guest_control().get() && !guest().is_some_and(|g| g.host_supports_seek()) {
        player::toasts().notify(&tr("The host's app is too old to seek for everyone"));
        return true;
    }
    run(route(is_guest(), guest_control().get(), GuestCommand::Seek { position_ms: ms }))
}

/// Guest: the session and the track the host is playing now, to check a
/// delayed request still applies.
pub fn host_track() -> Option<(u64, String)> {
    let track = guest().and_then(|g| g.target(0)).and_then(|t| t.track_id)?;
    Some((current_generation(), track))
}

/// UI relative seek (`offset_ms`). For guests it is relative to the host's
/// position, not the local one (which may differ by the accepted drift).
#[cfg(unix)]
pub fn user_seek_by(offset_ms: i64) -> bool {
    if refuses_offline() {
        return true;
    }
    if !is_guest() {
        return false;
    }
    let Some(t) = guest().and_then(|g| g.target(0)) else {
        // Nothing playing on the host yet: nothing to seek (still refused
        // for guests without control).
        return guest_control().get() || run(Route::Locked);
    };
    user_seek(Duration::from_millis(u64::try_from(t.position_ms.saturating_add(offset_ms)).unwrap_or(0)))
}

/// Actions guests can never take (previous, stop, shuffle, repeat), and
/// nobody takes while the peer is out of reach: `true` when refused.
pub fn guest_refuses() -> bool {
    refuses_offline() || (is_guest() && run(Route::Locked))
}

/// UI "add to queue". Guests send the track ids to the host in chunks the
/// protocol accepts; `false` means act locally.
pub fn user_enqueue(track_ids: &[String]) -> bool {
    refuses_offline() || send_enqueue(track_ids, false)
}

/// UI "play next". Like [`user_enqueue`], but the host plays the tracks
/// after the current one; a host without Play Next appends them instead.
pub fn user_play_next(track_ids: &[String]) -> bool {
    if refuses_offline() {
        return true;
    }
    if is_guest() && guest_control().get() && !guest().is_some_and(|g| g.host_supports_play_next()) {
        player::toasts().notify(&tr("The host's app is too old for Play Next, added to the end of the queue"));
    }
    send_enqueue(track_ids, true)
}

fn send_enqueue(track_ids: &[String], next: bool) -> bool {
    if !is_guest() {
        return false;
    }
    if !guest_control().get() {
        return run(Route::Locked);
    }
    // Chunks wait for room in the command budget instead of being dropped.
    let generation = current_generation();
    OUTBOX.with(|o| {
        let mut o = o.borrow_mut();
        for chunk in track_ids.chunks(tonearm_core::live::session::MAX_ENQUEUE) {
            o.push(generation, (GuestCommand::Enqueue { track_ids: chunk.to_vec() }, next));
        }
    });
    pump_outbox();
    true
}

/// Guest: the Move for up-next row `src` dragged to `dst` (its index after
/// taking it out of `ids`). Dropped first, it follows the playing entry.
pub fn up_next_move(ids: &[String], playing: Option<&str>, src: usize, dst: usize) -> Option<GuestCommand> {
    if src >= ids.len() {
        return None;
    }
    let mut rest = ids.to_vec();
    let item_id = rest.remove(src);
    let after = match dst.min(rest.len()) {
        0 => playing.map(str::to_string),
        d => Some(rest[d - 1].clone()),
    };
    Some(GuestCommand::Move { item_id, after })
}

pub fn can_edit_shared_queue() -> bool {
    guest_control().get() && guest().is_some_and(|g| g.host_supports_queue_edit())
}

fn send_queue_edit(cmd: GuestCommand) {
    if guest_queue_complete().get() {
        run(route(is_guest(), can_edit_shared_queue(), cmd));
    }
}

/// Guest queue view: takes row `pos` out of the host's queue.
pub fn user_remove_up_next(pos: usize) {
    if refuses_offline() {
        return;
    }
    let Some(item_id) = UP_NEXT.with(|u| u.borrow().ids.get(pos).cloned()) else { return };
    send_queue_edit(GuestCommand::Remove { item_id });
}

/// Guest queue view: row `src` was dragged to `dst` (its index after taking it out).
pub fn user_move_up_next(src: usize, dst: usize) {
    let cmd = UP_NEXT.with(|u| {
        let u = u.borrow();
        up_next_move(&u.ids, u.playing.as_deref(), src, dst)
    });
    if !refuses_offline() && let Some(cmd) = cmd {
        send_queue_edit(cmd);
    }
    // The widget already moved the row. Show the host's order until it publishes the edit.
    guest_up_next().notify(|t| t);
}

// ---------------------------------------------------------------- host

/// Where a shared-queue entry is in the host's player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Current,
    /// Index in the user queue.
    User(usize),
    /// Index in the base queue.
    Base(usize),
}

/// Tracks shared with guests and where each is: current track first, then
/// the user queue and the rest of the playing list. Ids outside the
/// protocol's rule (≤ 40 bytes, `[A-Za-z0-9-_:.]`) are left out, and the
/// list is capped.
pub fn shared_entries(current: Option<&str>, user: &[String], base: &[String]) -> Vec<(Slot, String)> {
    current
        .into_iter()
        .map(|c| (Slot::Current, c.to_string()))
        .chain(user.iter().enumerate().map(|(i, id)| (Slot::User(i), id.clone())))
        .chain(base.iter().enumerate().map(|(i, id)| (Slot::Base(i), id.clone())))
        .filter(|(_, id)| QueueItem { item_id: "x".into(), track_id: id.clone() }.is_valid())
        .take(MAX_QUEUE)
        .collect()
}

/// A guest queue edit in terms of the host's player queues.
#[derive(Debug, PartialEq, Eq)]
pub enum QueueEdit {
    Remove(QueueKind, usize),
    /// Within one queue; the destination is the index after taking the entry out.
    Move(QueueKind, usize, usize),
    /// Out of one queue into the other, at that index.
    Transfer((QueueKind, usize), (QueueKind, usize)),
}

/// Maps a guest's Move/Remove onto `published` (the shared queue as just
/// published). `None` when an entry is gone, the playing entry would move,
/// or nothing changes. A move lands right after `after` (`None`: the front,
/// which is still after the playing entry); that is in the user queue up to
/// its end, in the base queue past it.
pub fn queue_edit(published: &[(String, Slot)], cmd: &GuestCommand) -> Option<QueueEdit> {
    let slot = |id: &str| published.iter().find(|(i, _)| i == id).map(|(_, s)| *s);
    let entry = |id: &str| match slot(id)? {
        Slot::Current => None,
        Slot::User(i) => Some((QueueKind::User, i)),
        Slot::Base(i) => Some((QueueKind::Base, i)),
    };
    match cmd {
        GuestCommand::Remove { item_id } => entry(item_id).map(|(k, i)| QueueEdit::Remove(k, i)),
        GuestCommand::Move { item_id, after } => {
            let (from_kind, from) = entry(item_id)?;
            let (to_kind, to) = match after.as_deref().map(slot) {
                None | Some(Some(Slot::Current)) => (QueueKind::User, 0),
                Some(Some(Slot::User(i))) => (QueueKind::User, i + 1),
                Some(Some(Slot::Base(i))) => (QueueKind::Base, i + 1),
                Some(None) => return None,
            };
            if from_kind != to_kind {
                return Some(QueueEdit::Transfer((from_kind, from), (to_kind, to)));
            }
            let to = if from < to { to - 1 } else { to };
            (from != to).then_some(QueueEdit::Move(from_kind, from, to))
        }
        _ => None,
    }
}

fn ids(tracks: &[crate::model::Track]) -> Vec<String> {
    tracks.iter().map(|t| t.id().to_string()).collect()
}

fn publish_queue() {
    publish_queue_at(None);
}

fn publish_queue_at(seek_target: Option<Duration>) {
    if !APPLYING_QUEUE_EDIT.get() {
        share_queue(None);
        publish_playback_at(seek_target);
    }
}

/// Host: shares the player's queue and remembers the entry ids it got.
fn share_queue(edit: Option<&GuestCommand>) {
    let Some(h) = host() else { return };
    let current = player::current_track_id();
    let user = player::user_queue().entries().with(|t| ids(t));
    let base = player::base_queue().entries().with(|t| ids(t));
    let shared = shared_entries(current.as_deref(), &user, &base);
    let tracks = shared.iter().map(|(_, id)| id.clone()).collect();
    let result = match edit {
        Some(edit) => h.replace_queue_after_edit(tracks, edit),
        None => h.replace_queue(tracks),
    };
    match result {
        Ok(item_ids) => PUBLISHED.with(|p| *p.borrow_mut() = item_ids.into_iter().zip(shared.into_iter().map(|(slot, _)| slot)).collect()),
        Err(e) => log::warn!("failed to share the queue error={e}"),
    }
}

/// Host: applies a guest's Move or Remove to the player's queues.
fn edit_queue(cmd: &GuestCommand) {
    // The guest named entries of the last published queue: line them up
    // with the player's queues as they are now.
    share_queue(None);
    let Some(edit) = PUBLISHED.with(|p| queue_edit(&p.borrow(), cmd)) else { return };
    APPLYING_QUEUE_EDIT.set(true);
    let result = match edit {
        QueueEdit::Remove(QueueKind::User, i) => player::remove_from_user_queue(i),
        QueueEdit::Remove(QueueKind::Base, i) => player::base_queue().remove_at(i),
        QueueEdit::Move(QueueKind::User, from, to) => {
            player::user_queue_moved(from, to);
            Ok(())
        }
        QueueEdit::Move(QueueKind::Base, from, to) => {
            player::base_queue().move_entry(from, to);
            Ok(())
        }
        QueueEdit::Transfer((kind, from), (_, to)) => player::move_between_queues(kind, from, to),
    };
    APPLYING_QUEUE_EDIT.set(false);
    match result {
        Ok(()) => share_queue(Some(cmd)),
        Err(e) => log::warn!("failed to apply a guest queue edit error={e}"),
    }
    publish_playback();
}

fn publish_playback() {
    publish_playback_at(None);
}

fn published_position(seek_target: Option<Duration>, track_changed: bool, queried: Option<Duration>, fallback: Duration) -> Duration {
    if let Some(target) = seek_target {
        target
    } else if track_changed {
        Duration::ZERO
    } else {
        queried.unwrap_or(fallback)
    }
}

fn recording_anchors() -> bool {
    #[cfg(test)]
    {
        TEST_ANCHORS.with(|a| a.borrow().is_some())
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// `seek_target`: the position a seek (or fresh track start / repeat) just
/// asked for; the pipeline may still report the previous position.
fn publish_playback_at(seek_target: Option<Duration>) {
    publish(seek_target, false);
}

pub(crate) fn seek_while_held(position: Duration, seek: impl FnOnce() -> bool) -> bool {
    if !HELD.get() {
        return seek();
    }
    let previous = HELD_SEEK.replace(Some(position));
    publish_playback();
    let accepted = seek();
    if !accepted {
        HELD_SEEK.set(previous);
        publish_playback();
    }
    confirm_held_seek();
    accepted
}

pub(crate) fn confirm_held_seek() {
    // An AsyncDone can be from an earlier transition. Check the current preroll.
    if HELD_SEEK.get().is_some() && let Some(position) = player::prerolled_position() {
        HELD_SEEK.set(None);
        publish_playback_at(Some(position));
    }
}

/// `paused`: published paused whatever the player reports, as a queued pause
/// has not reached it yet.
fn publish(seek_target: Option<Duration>, paused: bool) {
    let h = host();
    let recording = recording_anchors();
    if h.is_none() && !recording {
        return;
    }
    let ps = player::playback_state_changed().get();
    LAST_STATUS.with(|l| l.set(Some((ps.status, ps.loading || ps.buffering))));
    // A held player still means to play (see `HostSession::playback_held`).
    let playing = !paused && (ps.status == PlaybackStatus::Playing && !ps.loading && !ps.buffering || HELD.with(Cell::get));
    let item = PUBLISHED.with(|p| p.borrow().first().filter(|(_, slot)| *slot == Slot::Current).map(|(id, _)| id.clone()));
    let track = if item.is_some() || recording { player::current_track_id() } else { None };
    let changed = LAST_TRACK.with(|l| {
        let mut l = l.borrow_mut();
        let changed = track_change_position_is_stale(l.as_deref(), track.as_deref());
        if track.is_some() {
            l.clone_from(&track);
        }
        changed
    });
    let pending_seek = HELD_SEEK.get();
    let pos = published_position(pending_seek.or(seek_target), changed, player::position(), ps.position);
    #[cfg(test)]
    TEST_ANCHORS.with(|a| {
        if let Some(list) = a.borrow_mut().as_mut() {
            list.push((track.clone(), pos));
        }
    });
    if let Some(h) = h {
        let host_ready = pending_seek.is_none() && !ps.loading && !ps.buffering;
        h.set_playback_with_readiness(item, track, i64::try_from(pos.as_millis()).unwrap_or(i64::MAX), playing, host_ready);
        if h.playback_held() {
            hold_player(ps.status == PlaybackStatus::Playing);
        }
    }
}

/// Host: pauses the player while a new track waits for the guests to have
/// it ready, then plays it for everyone at once.
fn hold_player(local_playing: bool) {
    if HELD.with(|h| h.replace(true)) {
        // A replacement track (Next while held) stays paused too.
        if local_playing {
            player::pause();
        }
        return;
    }
    player::pause();
    let generation = current_generation();
    glib::timeout_add_local(HOLD_POLL, move || {
        if generation != current_generation() || !HELD.with(Cell::get) {
            return glib::ControlFlow::Break;
        }
        if host().is_some_and(|h| h.playback_held()) {
            return glib::ControlFlow::Continue;
        }
        HELD.with(|h| h.set(false));
        player::play();
        glib::ControlFlow::Break
    });
}

/// Host: playback paused from outside Listen Together (a handoff to another
/// device) while a new track waited for the guests: the wait ends without
/// its automatic start.
pub fn end_hold_paused() {
    held_play_pause(false);
}

/// Host: a play or pause asked while the player is held. A pause ends the
/// wait and keeps the player paused; a play is what the release does
/// anyway. Returns whether it was handled here.
fn held_play_pause(play: bool) -> bool {
    if host().is_none() || !HELD.with(Cell::get) {
        return false;
    }
    if !play {
        HELD.with(|h| h.set(false));
        // A real pause: a replacement track still loading (Next while held)
        // would otherwise start on its own.
        player::pause();
        publish(None, true);
    }
    true
}

fn start_held_playback() -> bool {
    if let Some(h) = host().filter(|_| HELD.with(Cell::get)) {
        h.start_held_playback();
        return true;
    }
    false
}

/// Host: whether the position read right at a track change still belongs to
/// the previous track. On a gapless switch `GStreamer` posts stream-start (and
/// `track_changed` fires) while the sink still reports the old track's
/// position; publishing it made guests start the new song mid-way and jump
/// back to 0:00 on the next anchor. A new track always starts at 0.
pub fn track_change_position_is_stale(last: Option<&str>, now: Option<&str>) -> bool {
    matches!((last, now), (Some(a), Some(b)) if a != b)
}

fn start_host_refresh(generation: u64) {
    glib::timeout_add_local(HOST_REFRESH, move || {
        if generation != current_generation() {
            return glib::ControlFlow::Break;
        }
        publish_playback();
        glib::ControlFlow::Continue
    });
}

/// Player subscriptions, installed once; they only act while hosting.
fn install_hooks() {
    if HOOKED.with(|h| h.replace(true)) {
        return;
    }
    player::track_changed().on_lazy(|ev| {
        HELD_SEEK.set(None);
        publish_queue_at(ev.is_some().then_some(Duration::ZERO));
        CONTINUE
    });
    player::track_repeated().on(|_| {
        HELD_SEEK.set(None);
        publish_playback_at(Some(Duration::ZERO));
        CONTINUE
    });
    player::user_queue().entries().on_lazy(|_| {
        publish_queue();
        CONTINUE
    });
    player::base_queue().entries().on_lazy(|_| {
        publish_queue();
        CONTINUE
    });
    player::playback_state_changed().on_lazy(|ps| {
        // Position updates fire often; only status changes are anchors.
        if host().is_some() && LAST_STATUS.with(Cell::get) != Some((ps.status, ps.loading || ps.buffering)) {
            publish_playback();
        }
        CONTINUE
    });
    player::seeked().on(|to| {
        publish_playback_at(Some(*to));
        CONTINUE
    });
}

// ---------------------------------------------------------------- guest

fn start_guest_tick(generation: u64) {
    glib::timeout_add_local(GUEST_TICK, move || {
        if generation != current_generation() {
            return glib::ControlFlow::Break;
        }
        guest_tick();
        glib::ControlFlow::Continue
    });
}

fn ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// While paused, guests only seek when they are clearly elsewhere.
pub fn paused_needs_seek(target_ms: i64, actual_ms: i64) -> bool {
    (target_ms - actual_ms).abs() > SEEK_MS
}

fn paused_target_needs_seek(target: &Target, actual_ms: i64) -> bool {
    if target.preparation_revision.is_some() {
        (target.position_ms - actual_ms).abs() > 50
    } else {
        paused_needs_seek(target.position_ms, actual_ms)
    }
}

/// How long a track the guest's account could not play is left alone.
const RETRY_FAILED: Duration = Duration::from_secs(15);
/// A started load that has not reached the player after this long is
/// treated as failed.
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
/// The same while the player reports it is still fetching a stream.
const LOAD_TIMEOUT_STREAMING: Duration = Duration::from_mins(1);

/// Guest: which host tracks are being loaded or failed recently, so a tick
/// never starts a second load of the same track and an unavailable track is
/// not retried (and toasted) every tick.
#[derive(Debug, Default)]
pub struct LoadGate {
    pending: Option<(String, Instant)>,
    /// Bumped by every started load; a result belongs to the current
    /// attempt only if it still carries this number.
    attempt: u64,
    failed: Option<(String, Instant)>,
}

impl LoadGate {
    /// Whether a load of `track` should start now.
    #[cfg(test)]
    pub fn begin(&mut self, track: &str, now: Instant) -> bool {
        self.begin_while(track, now, false)
    }
    /// Like [`Self::begin`]; `player_loading`: the player is fetching a
    /// stream, so our own pending load gets [`LOAD_TIMEOUT_STREAMING`]
    /// before it counts as failed (a stuck stream still times out).
    pub fn begin_while(&mut self, track: &str, now: Instant, player_loading: bool) -> bool {
        if let Some((t, at)) = &self.pending
            && t == track
        {
            let limit = if player_loading { LOAD_TIMEOUT_STREAMING } else { LOAD_TIMEOUT };
            if now.duration_since(*at) < limit {
                return false;
            }
            // The metadata loaded but the player never got the track (e.g.
            // its stream request failed): count it as a failure so it is
            // retried after RETRY_FAILED instead of never.
            self.failed(track, now);
            return false;
        }
        if let Some((t, at)) = &self.failed
            && t == track
            && now.duration_since(*at) < RETRY_FAILED
        {
            return false;
        }
        self.pending = Some((track.to_string(), now));
        self.attempt += 1;
        true
    }
    /// The number of the load started by the last successful [`Self::begin`].
    pub fn attempt(&self) -> u64 {
        self.attempt
    }
    /// Whether `attempt` is still the pending load of `track`: late or
    /// superseded results must not start playback.
    pub fn is_current(&self, track: &str, attempt: u64) -> bool {
        self.attempt == attempt && self.pending.as_ref().is_some_and(|(t, _)| t == track)
    }
    /// Whether a host track load is in flight.
    pub fn is_loading(&self) -> bool {
        self.pending.is_some()
    }
    /// The player now has the host's track.
    pub fn loaded(&mut self) {
        self.pending = None;
        self.failed = None;
    }
    /// A load ended without playing (failed or superseded).
    /// Returns true on the first failure of this track (worth a toast).
    pub fn failed(&mut self, track: &str, now: Instant) -> bool {
        if self.pending.as_ref().is_some_and(|(t, _)| t == track) {
            self.pending = None;
        }
        let first = self.failed.as_ref().is_none_or(|(t, _)| t != track);
        self.failed = Some((track.to_string(), now));
        first
    }
    /// The network came back or the session rejoined: a track that failed
    /// offline may load now, so it is not held back for [`RETRY_FAILED`].
    pub fn forget_failure(&mut self) {
        self.failed = None;
    }
    /// A load was dropped because the host moved on.
    pub fn abandon(&mut self, track: &str) {
        if self.pending.as_ref().is_some_and(|(t, _)| t == track) {
            self.pending = None;
        }
    }
}

/// The guest starts the host's track this far ahead of the host, paused,
/// then plays when the host gets there: the buffer fills meanwhile, so the
/// start is clean and lands on the host's position (same as iOS).
pub const START_LEAD_MS: i64 = 3_000;
/// Give up aligning after this long and just play (drift handles the rest).
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// Re-aim when the host ended up this far past the aimed point (it seeked).
const START_MISSED_MS: i64 = 2_000;
const START_RETRIES: u32 = 3;

/// What an aligned start needs from the player this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartStep {
    /// Nothing to align (not starting, or done): normal following.
    Follow,
    /// Keep waiting, paused.
    Wait,
    /// Seek the paused player here (ms).
    Seek(i64),
    /// Start playing now.
    Play,
}

/// Guest: aligned start of a newly loaded host track (join or track change).
#[derive(Debug, Default)]
pub struct StartGate {
    /// Track being aligned, the point aimed at, when it first became loaded, retries used.
    active: Option<(String, Option<i64>, Option<Instant>, u32)>,
}

fn clamp_start_ms(pos_ms: i64, duration_ms: Option<i64>) -> i64 {
    let pos = pos_ms.max(0);
    match duration_ms {
        Some(d) if d > 0 => pos.min((d - 1_000).max(0)),
        _ => pos,
    }
}

impl StartGate {
    pub fn begin(&mut self, track: &str) {
        self.active = Some((track.to_string(), None, None, 0));
    }
    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }
    /// How long until the host reaches the aimed point (`None`: not aimed
    /// yet, or already there).
    pub fn due_in(&self, target_ms: i64) -> Option<Duration> {
        let (_, aim, ..) = self.active.as_ref()?;
        u64::try_from(aim.as_ref()?.saturating_sub(target_ms)).ok().filter(|ms| *ms > 0).map(Duration::from_millis)
    }
    /// `target_ms`/`host_playing`: the host now; `loaded`: manifest/stream
    /// ready to seek (`!ps.loading`); `ready`: loaded and not buffering.
    #[allow(clippy::too_many_arguments, reason = "pure state step with explicit inputs for deterministic tests")]
    pub fn step(
        &mut self,
        track: &str,
        target_ms: i64,
        duration_ms: Option<i64>,
        host_playing: bool,
        loaded: bool,
        ready: bool,
        now: Instant,
    ) -> StartStep {
        let Some((t, aim, since, retries)) = self.active.as_mut() else { return StartStep::Follow };
        if t != track || !host_playing {
            // Another track, or the host paused: the paused path takes over.
            self.active = None;
            return StartStep::Follow;
        }
        if !loaded {
            return StartStep::Wait;
        }
        let started = *since.get_or_insert(now);
        if now.duration_since(started) > START_TIMEOUT {
            self.active = None;
            return StartStep::Play;
        }
        let Some(a) = *aim else {
            // Seek as soon as the stream is loaded instead of filling the
            // buffer twice (once at 0:00 and again after the seek).
            let to = clamp_start_ms(target_ms.max(0).saturating_add(START_LEAD_MS), duration_ms);
            return StartStep::Seek(to);
        };
        if !ready {
            return StartStep::Wait;
        }
        // The host seeked (forwards past the aim, or backwards before where
        // it was when we aimed): aim again from where it is now.
        let missed = target_ms > a.saturating_add(START_MISSED_MS) || target_ms < a.saturating_sub(START_LEAD_MS + START_MISSED_MS);
        if missed && *retries < START_RETRIES {
            let to = clamp_start_ms(target_ms.max(0).saturating_add(START_LEAD_MS), duration_ms);
            return StartStep::Seek(to);
        }
        if target_ms >= a || missed {
            self.active = None;
            return StartStep::Play;
        }
        StartStep::Wait
    }

    /// Commits `to` as the aimed position once the pipeline accepted the seek.
    pub fn confirm_seek(&mut self, to: i64) {
        if let Some((_, aim, _, retries)) = self.active.as_mut() {
            if aim.is_some() {
                *retries += 1;
            }
            *aim = Some(to);
        }
    }
}

/// Next track ids in the host's shared queue after the playing item, for background cache fills.
pub fn upcoming_track_ids(limit: usize) -> Vec<String> {
    let Some(g) = guest() else { return Vec::new() };
    let entries = g.queue();
    let playing = g.target(0).and_then(|t| t.item_id);
    let start = playing.as_deref().and_then(|p| entries.iter().position(|e| e.item_id == p)).map_or(1, |i| i + 1);
    entries.into_iter().skip(start).take(limit).map(|e| e.track_id).collect()
}

fn record_durations(g: &LiveGuest, tracks: &[crate::model::Track]) {
    let durs: Vec<(String, i64)> = tracks
        .iter()
        .filter_map(|t| {
            let ms = i64::try_from(t.duration().as_millis()).ok()?;
            (ms > 0).then(|| (t.id().to_string(), ms))
        })
        .collect();
    if !durs.is_empty() {
        g.set_track_durations(durs);
    }
}

const UPCOMING_RETRY: Duration = Duration::from_secs(5);

fn refresh_upcoming_metadata() {
    let Some(g) = guest() else { return };
    let entries = g.queue();
    let playing = g.target(0).and_then(|t| t.item_id);
    let start = playing.as_deref().and_then(|p| entries.iter().position(|e| e.item_id == p)).unwrap_or(0);
    let window: Vec<_> = entries.into_iter().skip(start).take(UP_NEXT_ROWS + 1).collect();
    let key: Vec<String> = window.iter().map(|e| e.item_id.clone()).collect();
    let window_changed = UPCOMING_DESIRED.with(|d| {
        let mut d = d.borrow_mut();
        if *d == key {
            false
        } else {
            d.clone_from(&key);
            true
        }
    });
    if window_changed {
        UPCOMING_GEN.with(|g| g.set(g.get().wrapping_add(1)));
        UPCOMING_TRACKS.with(|t| {
            let mut t = t.borrow_mut();
            t.clear();
            t.extend(window.iter().map(|e| e.track_id.clone()));
        });
    }
    if UPCOMING_KEY.with(|k| *k.borrow() == key) {
        return;
    }
    let mut missing = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut known = Vec::new();
    let mut any_in_flight = false;
    TRACK_CACHE.with(|c| {
        let c = c.borrow();
        UPCOMING_IN_FLIGHT.with(|f| {
            let f = f.borrow();
            for e in &window {
                if let Some(t) = c.get(&e.track_id) {
                    known.push(t.clone());
                } else if f.contains(&e.track_id) {
                    any_in_flight = true;
                } else if seen.insert(e.track_id.clone()) {
                    missing.push(e.track_id.clone());
                }
            }
        });
    });
    record_durations(&g, &known);
    if missing.is_empty() {
        if !any_in_flight {
            UPCOMING_KEY.with(|k| k.borrow_mut().clone_from(&key));
            UPCOMING_FAILED_AT.with(|t| t.set(None));
        }
        return;
    }
    if UPCOMING_FAILED_AT.with(Cell::get).is_some_and(|at| at.elapsed() < UPCOMING_RETRY) {
        return;
    }
    let req_gen = UPCOMING_GEN.with(Cell::get);
    let sent = missing.clone();
    UPCOMING_IN_FLIGHT.with(|f| f.borrow_mut().extend(sent.iter().cloned()));
    let generation = current_generation();
    glib::spawn_future_local(async move {
        let res = crate::api::run(move || crate::service::get_tracks(&missing)).await;
        if generation != current_generation() {
            return;
        }
        UPCOMING_IN_FLIGHT.with(|f| {
            let mut f = f.borrow_mut();
            for id in &sent {
                f.remove(id);
            }
        });
        let latest = UPCOMING_GEN.with(Cell::get) == req_gen && UPCOMING_DESIRED.with(|d| *d.borrow() == key);
        match res {
            Ok(fetched) => {
                if let Some(g) = guest() {
                    record_durations(&g, &fetched);
                }
                let complete = fetched.len() == sent.len();
                TRACK_CACHE.with(|c| {
                    let mut c = c.borrow_mut();
                    if latest && c.len() > 200 {
                        UPCOMING_TRACKS.with(|keep| {
                            let keep = keep.borrow();
                            c.retain(|id, _| keep.contains(id));
                        });
                    }
                    for t in fetched {
                        c.insert(t.id().to_string(), t);
                    }
                });
                refresh_up_next();
                if latest {
                    if complete && !any_in_flight {
                        UPCOMING_KEY.with(|k| *k.borrow_mut() = key);
                        UPCOMING_FAILED_AT.with(|t| t.set(None));
                    } else if !complete {
                        UPCOMING_FAILED_AT.with(|t| t.set(Some(Instant::now())));
                    }
                }
            }
            Err(_) if latest => {
                UPCOMING_FAILED_AT.with(|t| t.set(Some(Instant::now())));
            }
            Err(_) => {}
        }
    });
}

/// Guest: rebuilds [`guest_up_next`] from the host's queue as metadata arrives.
fn refresh_up_next() {
    let Some(g) = guest() else { return };
    let entries = g.queue();
    let playing = g.target(0).and_then(|t| t.item_id);
    let start = playing.as_deref().and_then(|p| entries.iter().position(|e| e.item_id == p)).map_or(0, |i| i + 1);
    let next = &entries[start..];
    let (built, tracks, complete) = TRACK_CACHE.with(|c| guest_queue_rows(playing, next, &c.borrow()));
    if !complete && guest_queue_complete().get() {
        guest_queue_complete().set(false);
    }
    let changed = UP_NEXT.with(|u| {
        let mut u = u.borrow_mut();
        if *u == built {
            return false;
        }
        *u = built;
        true
    });
    if changed {
        guest_up_next().set(tracks);
    }
    if complete && !guest_queue_complete().get() {
        guest_queue_complete().set(true);
    }
}

fn guest_queue_rows(
    playing: Option<String>,
    entries: &[QueueItem],
    cache: &HashMap<String, crate::model::Track>,
) -> (UpNext, Vec<crate::model::Track>, bool) {
    let (ids, tracks): (Vec<_>, Vec<_>) = entries.iter().take(UP_NEXT_ROWS)
        .filter_map(|entry| cache.get(&entry.track_id).map(|track| (entry.item_id.clone(), track.clone())))
        .unzip();
    let complete = ids.len() == entries.len().min(UP_NEXT_ROWS);
    (UpNext { playing, ids }, tracks, complete)
}

/// Fetches the host's track with the guest's own TIDAL session, then plays it
/// only if the same session still wants it, honouring the host's pause.
fn load_host_track(track: String, attempt: u64) {
    let generation = current_generation();
    let cached = TRACK_CACHE.with(|c| c.borrow().get(&track).cloned());
    glib::spawn_future_local(async move {
        let r = match cached {
            Some(t) => Ok(t),
            None => {
                let id = track.clone();
                crate::api::run(move || crate::service::get_track(&id)).await
            }
        };
        if generation != current_generation() {
            return; // session ended or changed meanwhile; teardown reset the gate
        }
        if !LOADS.with(|l| l.borrow().is_current(&track, attempt)) {
            return; // timed out and retried, or superseded: a newer attempt owns it
        }
        let latency = i64::from(output_delay_ms());
        let want = guest().and_then(|g| g.target(latency));
        if want.as_ref().and_then(|t| t.track_id.as_deref()) != Some(track.as_str()) {
            LOADS.with(|l| l.borrow_mut().abandon(&track));
            return;
        }
        match r {
            Ok(t) => {
                if let Some(g) = guest() {
                    record_durations(&g, std::slice::from_ref(&t));
                }
                TRACK_CACHE.with(|c| {
                    c.borrow_mut().insert(t.id().to_string(), t.clone());
                });
                // Start playbin directly in Paused so cached tracks never chirp,
                // and queue Pause so the state machine sets `pause_on_start`
                // and lands in Paused on StreamStart.
                player::statemachine::start_paused(t.id());
                player::play_track(t);
                player::pause();
                if want.is_some_and(|t| t.playing) {
                    START.with(|s| s.borrow_mut().begin(&track));
                }
            }
            Err(e) => {
                log::error!("failed to load the host's track error={e:#}");
                if LOADS.with(|l| l.borrow_mut().failed(&track, Instant::now())) {
                    player::toasts().notify(&tr("Could not play the host's track with your account"));
                }
            }
        }
    });
}

/// Guest: ticks again when the host reaches the aimed point. The periodic
/// tick alone starts up to `GUEST_TICK` late, and an error that small is
/// never corrected, so the guest stayed behind for the whole track.
fn start_on_time(wait: Duration) {
    cancel_start_timer();
    let generation = current_generation();
    let id = glib::timeout_add_local_once(wait, move || {
        // Taken first: removing the id of a fired one-shot source panics.
        START_TIMER.with(RefCell::take);
        if generation == current_generation() {
            guest_tick();
        }
    });
    START_TIMER.with(|t| *t.borrow_mut() = Some(id));
}

fn cancel_start_timer() {
    if let Some(id) = START_TIMER.with(RefCell::take) {
        id.remove();
    }
}

fn guest_tick() {
    let Some(g) = guest() else { return };
    let latency = i64::from(output_delay_ms());
    let target = g.target(latency);
    if let Some(t) = &target {
        follow_host(&g, t, latency);
    }
    let ready = target.filter(|t| !t.playing).and_then(|t| {
        let ps = player::playback_state_changed().get();
        let prepared = ps.status == PlaybackStatus::Paused
            && !ps.loading
            && !ps.buffering
            && player::current_track_id() == t.track_id
            && player::prerolled_position().is_some_and(|p| !paused_target_needs_seek(&t, ms(p)));
        let track_id = t.track_id?;
        prepared.then_some(ReadyTarget { track_id, revision: t.preparation_revision })
    });
    g.set_ready_target(ready, false);
}

/// Moves the local player towards the host's anchor.
fn follow_host(g: &LiveGuest, t: &Target, latency: i64) {
    let ps = player::playback_state_changed().get();
    let local_playing = ps.status == PlaybackStatus::Playing;
    let Some(track) = t.track_id.as_deref() else {
        cancel_start_timer();
        if local_playing {
            player::pause();
        }
        return;
    };
    if player::current_track_id().as_deref() != Some(track) {
        cancel_start_timer();
        // Our copy ended slightly ahead of the host within drift tolerance: wait for the next track.
        if player::current_track_id().is_none()
            && ENDED_TRACK.with(|e| {
                e.borrow()
                    .as_ref()
                    .is_some_and(|(id, dur)| id == track && *dur > 0 && t.position_ms > 0 && t.position_ms >= dur - END_GUARD_MS.min(*dur / 2))
            })
        {
            return;
        }
        if local_playing {
            player::pause();
        }
        LAST_PAUSED_SEEK.with(RefCell::take);
        let started = LOADS.with(|l| {
            let mut l = l.borrow_mut();
            l.begin_while(track, Instant::now(), ps.loading).then(|| l.attempt())
        });
        if let Some(attempt) = started {
            load_host_track(track.to_owned(), attempt);
        }
        return;
    }
    ENDED_TRACK.with(RefCell::take);
    LOADS.with(|l| l.borrow_mut().loaded());
    if !t.playing && player::reload_paused_stream() {
        LAST_PAUSED_SEEK.with(RefCell::take);
        return;
    }
    let duration_ms = Some(ms(ps.duration)).filter(|&d| d > 0);
    let step = START.with(|s| s.borrow_mut().step(track, t.position_ms, duration_ms, t.playing, !ps.loading, !ps.loading && !ps.buffering, Instant::now()));
    if step != StartStep::Wait {
        cancel_start_timer();
    }
    match step {
        StartStep::Follow => {}
        StartStep::Wait => {
            if local_playing {
                player::pause();
            }
            if let Some(wait) = START.with(|s| s.borrow().due_in(t.position_ms)).filter(|w| *w < GUEST_TICK) {
                start_on_time(wait);
            }
            return;
        }
        StartStep::Seek(to) => {
            if local_playing {
                player::pause();
            }
            if player::seek_to_position(Duration::from_millis(u64::try_from(to).unwrap_or(0)), true) {
                START.with(|s| s.borrow_mut().confirm_seek(to));
            }
            return;
        }
        StartStep::Play => {
            player::play();
            return;
        }
    }
    if ps.loading {
        return;
    }
    if ps.buffering {
        // Only seeking and resuming wait for the buffer; a host pause applies now.
        if !t.playing && local_playing {
            player::pause();
        }
        return;
    }
    let actual = player::position().map(ms);
    if t.playing != local_playing {
        if t.playing {
            LAST_PAUSED_SEEK.with(RefCell::take);
            // Resuming away from the host (it seeked while paused): move
            // first, so the old spot is never heard; ignore small jitter so
            // phone hosts' polling delay does not flush the buffer.
            if actual.is_some_and(|a| (t.position_ms - a).abs() > HOST_JUMP_MS) {
                let _ = player::seek_to_position(Duration::from_millis(u64::try_from(t.position_ms.max(0)).unwrap_or(0)), true);
            }
            player::play();
        } else {
            player::pause();
        }
        return;
    }
    let Some(actual) = actual else { return };
    if !t.playing {
        let already_sought = LAST_PAUSED_SEEK.with(|s| {
            s.borrow().as_ref().is_some_and(|(id, pos, revision)| {
                id == track && *revision == t.preparation_revision && !paused_target_needs_seek(t, *pos)
            })
        });
        if !already_sought && paused_target_needs_seek(t, actual) && player::seek_to_position(Duration::from_millis(u64::try_from(t.position_ms.max(0)).unwrap_or(0)), true) {
            LAST_PAUSED_SEEK.with(|s| *s.borrow_mut() = Some((track.to_owned(), t.position_ms, t.preparation_revision)));
        }
        return;
    }
    LAST_PAUSED_SEEK.with(RefCell::take);
    match g.correction(latency, actual) {
        // Core's policy: drift up to `TOLERANCE_MS` (a few seconds) is
        // deliberately left alone, larger errors and host seeks come as
        // `Seek`. The playback speed is never changed; core no longer emits
        // `Rate`, and it would be ignored here anyway.
        Correction::None | Correction::Rate(_) => {}
        Correction::Seek(to) => {
            let _ = player::seek_to_position(Duration::from_millis(u64::try_from(to.max(0)).unwrap_or(0)), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_cannot_edit_across_a_track_with_missing_metadata() {
        let entries: Vec<_> = ["1", "2", "3"].map(|id| QueueItem { item_id: id.into(), track_id: id.into() }).into();
        let mut cache = HashMap::from([
            ("1".into(), crate::model::Track::default()),
            ("3".into(), crate::model::Track::default()),
        ]);
        let (rows, _, complete) = guest_queue_rows(None, &entries, &cache);
        assert_eq!(rows.ids, ["1", "3"]);
        assert!(!complete);
        cache.insert("2".into(), crate::model::Track::default());
        let (rows, _, complete) = guest_queue_rows(None, &entries, &cache);
        assert_eq!(rows.ids, ["1", "2", "3"]);
        assert!(complete);
    }

    #[test]
    fn track_change_publishes_zero() {
        assert!(track_change_position_is_stale(Some("1"), Some("2")));
        assert!(!track_change_position_is_stale(Some("1"), Some("1")));
        // Starting to host mid-song keeps the real position.
        assert!(!track_change_position_is_stale(None, Some("1")));
        assert!(!track_change_position_is_stale(Some("1"), None));
    }

    #[test]
    fn aligned_start_waits_for_the_host() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut g = StartGate::default();
        assert_eq!(g.step("t", 0, Some(200_000), true, true, true, t0), StartStep::Follow);
        g.begin("t");
        // Joining an iOS host already at 42 s: waits while loading, then seeks
        // immediately once loaded (even while still buffering) and waits for ready.
        assert_eq!(g.step("t", 42_000, Some(200_000), true, false, false, t0), StartStep::Wait);
        assert_eq!(g.step("t", 42_500, Some(200_000), true, true, false, at(1)), StartStep::Seek(45_500));
        g.confirm_seek(45_500);
        assert_eq!(g.step("t", 43_500, Some(200_000), true, true, false, at(2)), StartStep::Wait);
        assert_eq!(g.step("t", 43_500, Some(200_000), true, true, true, at(2)), StartStep::Wait);
        assert_eq!(g.due_in(43_500), Some(Duration::from_secs(2)));
        assert_eq!(g.due_in(45_400), Some(Duration::from_millis(100)));
        assert_eq!(g.due_in(45_500), None);
        assert_eq!(g.step("t", 45_500, Some(200_000), true, true, true, at(3)), StartStep::Play);
        assert!(!g.is_active());
        assert_eq!(g.step("t", 46_000, Some(200_000), true, true, true, at(4)), StartStep::Follow);
    }

    #[test]
    fn aligned_start_clamps_near_eof_and_waits_for_slow_manifest() {
        let t0 = Instant::now();
        let mut g = StartGate::default();
        g.begin("t");
        // 16 s manifest fetch before loaded: timeout starts only once loaded,
        // so the first loaded tick still positions the guest via Seek.
        assert_eq!(g.step("t", 90_000, Some(200_000), true, false, false, t0), StartStep::Wait);
        assert_eq!(g.step("t", 106_000, Some(200_000), true, true, false, t0 + Duration::from_secs(16)), StartStep::Seek(109_000));

        // Joining in the last 3 s of a 200 s track clamps to duration - 1 s.
        let mut g = StartGate::default();
        g.begin("t");
        assert_eq!(g.step("t", 198_500, Some(200_000), true, true, false, t0), StartStep::Seek(199_000));
        g.confirm_seek(199_000);
        assert_eq!(g.step("t", 199_000, Some(200_000), true, true, true, t0 + Duration::from_millis(500)), StartStep::Play);
    }

    #[test]
    fn aligned_start_reaims_after_a_host_seek_and_times_out() {
        let t0 = Instant::now();
        let mut g = StartGate::default();
        g.begin("t");
        assert_eq!(g.step("t", 0, None, true, true, true, t0), StartStep::Seek(START_LEAD_MS));
        g.confirm_seek(START_LEAD_MS);
        assert_eq!(g.step("t", 90_000, None, true, true, true, t0), StartStep::Seek(90_000 + START_LEAD_MS));
        g.confirm_seek(90_000 + START_LEAD_MS);
        assert_eq!(g.step("t", 91_000, None, true, true, false, t0 + START_TIMEOUT + Duration::from_secs(1)), StartStep::Play);
        // Backwards host seek re-aims too; extreme positions do not overflow.
        let mut g = StartGate::default();
        g.begin("t");
        assert_eq!(g.step("t", 90_000, None, true, true, true, t0), StartStep::Seek(93_000));
        g.confirm_seek(93_000);
        assert_eq!(g.step("t", 10_000, None, true, true, true, t0), StartStep::Seek(13_000));
        g.confirm_seek(13_000);
        let mut g = StartGate::default();
        g.begin("t");
        assert_eq!(g.step("t", i64::MAX, None, true, true, true, t0), StartStep::Seek(i64::MAX));
    }

    #[test]
    fn aligned_start_retries_when_seek_fails() {
        let t0 = Instant::now();
        let mut g = StartGate::default();
        g.begin("t");
        // Pipeline refused the seek: aim is not committed and next tick retries.
        assert_eq!(g.step("t", 40_000, None, true, true, true, t0), StartStep::Seek(43_000));
        assert_eq!(g.due_in(40_000), None);
        assert_eq!(g.step("t", 40_250, None, true, true, true, t0 + GUEST_TICK), StartStep::Seek(43_250));
        g.confirm_seek(43_250);
        assert_eq!(g.step("t", 41_000, None, true, true, true, t0 + Duration::from_secs(1)), StartStep::Wait);

        // Failed re-aim seek does not burn retries or commit the new aim.
        assert_eq!(g.step("t", 90_000, None, true, true, true, t0 + Duration::from_secs(2)), StartStep::Seek(93_000));
        assert_eq!(g.step("t", 90_250, None, true, true, true, t0 + Duration::from_secs(2) + GUEST_TICK), StartStep::Seek(93_250));
        g.confirm_seek(93_250);
        assert_eq!(g.step("t", 93_250, None, true, true, true, t0 + Duration::from_secs(5)), StartStep::Play);
    }

    #[test]
    fn host_hooks_publish_zero_on_same_id_track_change_and_repeat() {
        install_hooks();
        TEST_ANCHORS.with(|a| *a.borrow_mut() = Some(Vec::new()));
        LAST_TRACK.with(|l| *l.borrow_mut() = Some("42".into()));
        player::playback_state_changed().set(player::PlaybackState {
            status: PlaybackStatus::Playing,
            position: Duration::from_secs(195),
            ..Default::default()
        });

        let mut t = crate::model::Track::default();
        t.info.id = "42".into();
        // Consecutive identical track ID must publish 0:00, not stale 195 s.
        player::track_changed().set(Some(player::statemachine::TrackChangedEvent { track: t.clone(), skip_history: true }));
        // Gapless repeat-one must also publish 0:00.
        player::track_repeated().notify(&t);

        let recorded = TEST_ANCHORS.with(|a| a.borrow_mut().take()).unwrap_or_default();
        assert_eq!(recorded, vec![(Some("42".into()), Duration::ZERO), (Some("42".into()), Duration::ZERO)]);
        player::track_changed().set(None);
    }

    #[test]
    fn refused_held_seek_republishes_the_previous_position() {
        let current = Duration::from_secs(1);
        let pending = Duration::from_secs(2);
        let refused = Duration::from_secs(3);
        player::playback_state_changed().set(player::PlaybackState {
            status: PlaybackStatus::Paused,
            position: current,
            ..Default::default()
        });
        HELD.set(true);
        for previous in [None, Some(pending)] {
            HELD_SEEK.set(previous);
            TEST_ANCHORS.with(|a| *a.borrow_mut() = Some(Vec::new()));
            assert!(!seek_while_held(refused, || false));
            let recorded = TEST_ANCHORS.with(|a| a.borrow_mut().take()).unwrap_or_default();
            assert_eq!(recorded, vec![(None, refused), (None, previous.unwrap_or(current))]);
        }
        HELD_SEEK.set(None);
        HELD.set(false);
        player::playback_state_changed().set(player::PlaybackState::default());
    }

    #[test]
    fn aligned_start_yields_to_pause_and_track_change() {
        let t0 = Instant::now();
        let mut g = StartGate::default();
        g.begin("t");
        assert_eq!(g.step("u", 0, None, true, true, true, t0), StartStep::Follow);
        g.begin("t");
        assert_eq!(g.step("t", 0, None, false, true, true, t0), StartStep::Follow);
    }

    #[test]
    fn guest_actions_follow_the_host_permission() {
        assert_eq!(route(false, false, GuestCommand::Next), Route::Local, "not a guest: local player");
        assert_eq!(route(true, false, GuestCommand::Next), Route::Locked, "locked by default");
        assert_eq!(route(true, true, GuestCommand::Next), Route::Send(GuestCommand::Next));
        assert_eq!(route_play_pause(true, true, true), Route::Send(GuestCommand::Pause));
        assert_eq!(route_play_pause(true, true, false), Route::Send(GuestCommand::Play));
        assert_eq!(route_play_pause(true, false, true), Route::Locked);
        assert_eq!(route_play_pause(false, false, true), Route::Local);
    }

    #[test]
    fn outbox_waits_for_budget_and_keeps_order() {
        let mut o = Outbox::default();
        for i in 0..6 {
            o.push(1, i);
        }
        let mut sent = Vec::new();
        let mut budget = 5;
        let send = |i: i32, budget: &mut i32, sent: &mut Vec<i32>| {
            if *budget == 0 {
                return Err(Refusal::Busy);
            }
            *budget -= 1;
            sent.push(i);
            Ok(())
        };
        assert_eq!(o.pump(1, |i| send(i, &mut budget, &mut sent)), Pump::Wait, "sixth chunk waits");
        for _ in 0..OUTBOX_RETRIES {
            assert_eq!(o.pump(1, |i| send(i, &mut budget, &mut sent)), Pump::Wait, "a full budget is not a failure");
        }
        budget = 5;
        assert_eq!(o.pump(1, |i| send(i, &mut budget, &mut sent)), Pump::Empty);
        assert_eq!(sent, vec![0, 1, 2, 3, 4, 5], "nothing dropped, order kept");
    }

    #[test]
    fn outbox_drops_old_sessions_and_gives_up() {
        let mut o = Outbox::default();
        o.push(1, "old");
        o.push(2, "new");
        let mut sent = Vec::new();
        assert_eq!(o.pump(2, |i| { sent.push(i); Ok(()) }), Pump::Empty);
        assert_eq!(sent, vec!["new"]);
        o.push(2, "x");
        for _ in 1..OUTBOX_RETRIES {
            assert_eq!(o.pump(2, |_| Err(Refusal::Unreachable)), Pump::Wait);
        }
        assert_eq!(o.pump(2, |_| Err(Refusal::Unreachable)), Pump::GaveUp);
        assert_eq!(o.pump(2, |_| Ok(())), Pump::Empty, "cleared after giving up");
        o.push(2, "y");
        assert_eq!(o.pump(2, |_| Err(Refusal::NotAllowed)), Pump::Refused);
        assert!(o.is_empty());
    }

    fn v(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    fn shared_track_ids(current: Option<&str>, user: &[String], base: &[String]) -> Vec<String> {
        shared_entries(current, user, base).into_iter().map(|(_, id)| id).collect()
    }

    #[test]
    fn current_track_goes_first() {
        assert_eq!(shared_track_ids(Some("1"), &v(&["2"]), &v(&["3", "4"])), v(&["1", "2", "3", "4"]));
        assert_eq!(shared_track_ids(None, &[], &v(&["3"])), v(&["3"]));
    }

    #[test]
    fn invalid_ids_are_skipped() {
        let long = "9".repeat(41);
        assert_eq!(shared_track_ids(Some("a b"), &v(&[&long, "ok-1"]), &v(&["é"])), v(&["ok-1"]));
        // Entries keep their place in the player's queues.
        assert_eq!(shared_entries(None, &v(&["é", "1"]), &v(&["é", "2"])), vec![(Slot::User(1), "1".into()), (Slot::Base(1), "2".into())]);
    }

    #[test]
    fn queue_is_capped() {
        let base: Vec<String> = (0..MAX_QUEUE + 10).map(|i| i.to_string()).collect();
        assert_eq!(shared_track_ids(Some("x"), &[], &base).len(), MAX_QUEUE);
    }

    /// Published `c` (current), `u0 u1` (user queue), `b0 b1 b2` (base queue).
    fn published() -> Vec<(String, Slot)> {
        let slots = [Slot::Current, Slot::User(0), Slot::User(1), Slot::Base(0), Slot::Base(1), Slot::Base(2)];
        ["c", "u0", "u1", "b0", "b1", "b2"].into_iter().map(String::from).zip(slots).collect()
    }

    fn mv(item: &str, after: Option<&str>) -> GuestCommand {
        GuestCommand::Move { item_id: item.into(), after: after.map(Into::into) }
    }

    #[test]
    fn guest_removes_map_to_the_player_queues() {
        let p = published();
        let rm = |id: &str| queue_edit(&p, &GuestCommand::Remove { item_id: id.into() });
        assert_eq!(rm("u1"), Some(QueueEdit::Remove(QueueKind::User, 1)));
        assert_eq!(rm("b2"), Some(QueueEdit::Remove(QueueKind::Base, 2)));
        assert_eq!(rm("c"), None, "the playing entry stays");
        assert_eq!(rm("gone"), None);
        assert_eq!(queue_edit(&p, &GuestCommand::Next), None);
    }

    #[test]
    fn guest_moves_within_a_queue() {
        let p = published();
        // Indices are after taking the entry out, as the drag paths expect.
        assert_eq!(queue_edit(&p, &mv("u1", None)), Some(QueueEdit::Move(QueueKind::User, 1, 0)));
        assert_eq!(queue_edit(&p, &mv("u1", Some("c"))), Some(QueueEdit::Move(QueueKind::User, 1, 0)));
        assert_eq!(queue_edit(&p, &mv("u0", Some("u1"))), Some(QueueEdit::Move(QueueKind::User, 0, 1)));
        assert_eq!(queue_edit(&p, &mv("b0", Some("b2"))), Some(QueueEdit::Move(QueueKind::Base, 0, 2)));
        assert_eq!(queue_edit(&p, &mv("b2", Some("b0"))), Some(QueueEdit::Move(QueueKind::Base, 2, 1)));
        assert_eq!(queue_edit(&p, &mv("b1", Some("b0"))), None, "already there");
        assert_eq!(queue_edit(&p, &mv("c", Some("b0"))), None, "the playing entry stays");
        assert_eq!(queue_edit(&p, &mv("b1", Some("gone"))), None, "stale target");
    }

    #[test]
    fn guest_moves_across_queues() {
        let p = published();
        // Right after the last user entry is still the user queue.
        assert_eq!(queue_edit(&p, &mv("b1", Some("u1"))), Some(QueueEdit::Transfer((QueueKind::Base, 1), (QueueKind::User, 2))));
        assert_eq!(queue_edit(&p, &mv("b2", None)), Some(QueueEdit::Transfer((QueueKind::Base, 2), (QueueKind::User, 0))));
        assert_eq!(queue_edit(&p, &mv("u0", Some("b0"))), Some(QueueEdit::Transfer((QueueKind::User, 0), (QueueKind::Base, 1))));
        assert_eq!(queue_edit(&p, &mv("u1", Some("b2"))), Some(QueueEdit::Transfer((QueueKind::User, 1), (QueueKind::Base, 3))));
        // Empty user queue: the front still means the user queue.
        let p: Vec<_> = [("c", Slot::Current), ("b0", Slot::Base(0)), ("b1", Slot::Base(1))].into_iter().map(|(i, s)| (i.to_string(), s)).collect();
        assert_eq!(queue_edit(&p, &mv("b1", Some("c"))), Some(QueueEdit::Transfer((QueueKind::Base, 1), (QueueKind::User, 0))));
    }

    #[test]
    fn guest_drag_names_the_row_it_now_follows() {
        let ids = v(&["a", "b", "c"]);
        assert_eq!(up_next_move(&ids, Some("p"), 2, 0), Some(mv("c", Some("p"))), "to the top: after the playing entry");
        assert_eq!(up_next_move(&ids, None, 2, 0), Some(mv("c", None)));
        assert_eq!(up_next_move(&ids, Some("p"), 0, 2), Some(mv("a", Some("c"))));
        assert_eq!(up_next_move(&ids, Some("p"), 0, 1), Some(mv("a", Some("b"))));
        assert_eq!(up_next_move(&ids, Some("p"), 2, 1), Some(mv("c", Some("a"))));
        assert_eq!(up_next_move(&ids, Some("p"), 3, 0), None);
    }

    #[test]
    fn load_gate_starts_each_track_once() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        assert!(!g.begin("1", now));
        assert!(g.begin("2", now), "a new host track starts its own load");
        g.loaded();
        assert!(g.begin("2", now));
    }

    #[test]
    fn load_gate_backs_off_failed_tracks() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        assert!(g.failed("1", now), "first failure is reported");
        assert!(!g.begin("1", now + Duration::from_secs(1)));
        assert!(g.begin("1", now + RETRY_FAILED));
        assert!(!g.failed("1", now + RETRY_FAILED), "repeated failure is not reported again");
        assert!(g.begin("2", now), "other tracks are not blocked");
    }

    #[test]
    fn track_that_failed_offline_loads_again_once_the_network_is_back() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        g.failed("1", now);
        assert!(!g.begin("1", now + Duration::from_secs(1)), "backs off while offline");
        g.forget_failure();
        assert!(g.begin("1", now + Duration::from_secs(1)), "retried at once after the reconnect");
    }

    #[test]
    fn load_that_never_reaches_the_player_is_retried() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        assert!(g.is_loading());
        assert!(!g.begin("1", now + LOAD_TIMEOUT - Duration::from_secs(1)), "still loading");
        assert!(!g.begin("1", now + LOAD_TIMEOUT), "timed out: backs off first");
        assert!(!g.is_loading());
        assert!(g.begin("1", now + LOAD_TIMEOUT + RETRY_FAILED), "then retried");
    }

    #[test]
    fn late_result_of_a_timed_out_attempt_is_rejected() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        let first = g.attempt();
        assert!(g.is_current("1", first));
        assert!(!g.begin("1", now + LOAD_TIMEOUT));
        assert!(!g.is_current("1", first), "timed out");
        assert!(g.begin("1", now + LOAD_TIMEOUT + RETRY_FAILED));
        assert!(!g.is_current("1", first), "the retry owns the track now");
        assert!(g.is_current("1", g.attempt()));
    }

    #[test]
    fn streaming_load_gets_longer_but_still_times_out() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        assert!(!g.begin_while("1", now + LOAD_TIMEOUT, true));
        assert!(g.is_loading(), "a stream still loading is not timed out at LOAD_TIMEOUT");
        assert!(!g.begin_while("1", now + LOAD_TIMEOUT_STREAMING, true));
        assert!(!g.is_loading(), "a stuck stream eventually counts as failed");
        assert!(g.begin_while("2", now, true), "another track is never blocked by the player loading");
    }

    #[test]
    fn abandoned_load_can_restart() {
        let now = Instant::now();
        let mut g = LoadGate::default();
        assert!(g.begin("1", now));
        g.abandon("1");
        assert!(g.begin("1", now));
    }

    #[test]
    fn paused_seek_threshold() {
        assert!(!paused_needs_seek(10_000, 10_000 - SEEK_MS));
        assert!(paused_needs_seek(10_000, 10_000 - SEEK_MS - 1));
        assert!(paused_needs_seek(0, 5_000));
    }
}
