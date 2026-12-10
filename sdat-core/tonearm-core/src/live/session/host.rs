use std::collections::BTreeMap;

use super::super::proto::{Anchor, EndReason, FEATURE_PLAY_NEXT, FEATURE_QUEUE_EDIT, FEATURE_READY, FEATURE_SEEK, GuestCommand, Msg, ReadyTarget, RejectReason};
use super::super::queue::{Accepted, HostQueue, Op, OpKind, Queue, QueueError, QueueItem};
use super::super::{HEARTBEAT_NS, HOST_TIMEOUT_NS, PEER_SILENT_NS, PROTO_VERSION, new_id};
use super::{
    CMD_BURST, CMD_WINDOW_NS, DEBOUNCE_NS, GuestInfo, GuestLinkInfo, HostCommand, MAX_APP_QUEUE, MAX_GUESTS, MAX_PENDING_CMDS, Out, RESYNC_MIN_NS,
    all, fits_frame, ready_set, to, valid_command,
};

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools, reason = "independent host state flags")]
pub struct HostSession {
    pub session_id: String,
    pub secret: String,
    pub name: String,
    epoch: u64,
    pub(super) queue: HostQueue,
    anchor: Anchor,
    pending_anchor: bool,
    last_anchor_sent_ns: i64,
    last_heartbeat_ns: i64,
    guests: BTreeMap<String, GuestInfo>,
    /// Last monotonic time each connected guest sent a message.
    peer_last_heard_ns: BTreeMap<String, i64>,
    /// Guests whose transport dropped without `Bye`, kept during reconnect
    /// grace up to [`HOST_TIMEOUT_NS`]: (last heard, name).
    grace_peers: BTreeMap<String, (i64, String)>,
    /// Last answered `Resync` per guest (see [`RESYNC_MIN_NS`]).
    last_resync_ns: BTreeMap<String, i64>,
    /// Guests may send playback commands. Off by default.
    guest_control: bool,
    /// Recent command times per guest (rate limit).
    cmd_times: BTreeMap<String, std::collections::VecDeque<i64>>,
    pending_cmds: std::collections::VecDeque<HostCommand>,
    /// The app can insert guest Play Next tracks after the playing one.
    play_next: bool,
    /// The current Play Next run, see [`Self::play_next_offset`].
    pub(super) run: PlayNextRun,
    /// The app's whole queue with its own entry ids, when it uses
    /// [`Self::replace_queue_entries`]; `None` on the inferring path.
    app_queue: Option<Vec<QueueItem>>,
    ready: BTreeMap<String, GuestReady>,
    /// Whether the anchor's track was published playing since it became
    /// the anchor's. Until then, playing it first waits for the guests (see
    /// [`Self::playback_held`]).
    started: bool,
    host_ready: bool,
    skip_guest_wait: bool,
}

#[derive(Debug)]
enum GuestReady {
    Target { target: Option<ReadyTarget>, suspended: bool },
    LegacyTracks(Vec<String>),
}

/// Guest Play Next tracks inserted after one playing entry, by identity.
#[derive(Debug, Default)]
pub(super) struct PlayNextRun {
    /// Playing entry the run belongs to.
    after: Option<String>,
    /// Entry ids of inserted tracks, in insertion order.
    pub(super) items: Vec<String>,
    /// Track ids handed out and not yet seen in a queue update, in order
    /// (at most [`MAX_APP_QUEUE`]).
    pub(super) pending: Vec<String>,
    /// Handed-out tracks past `pending`'s bound: they only count for offsets.
    pub(super) hidden: usize,
}

impl PlayNextRun {
    fn offset(&self) -> usize {
        self.items.len() + self.pending.len() + self.hidden
    }

    /// Keeps `pending` bounded; the overflow is only counted.
    fn set_pending(&mut self, pending: Vec<String>) {
        self.pending = pending;
        if self.pending.len() > MAX_APP_QUEUE {
            self.hidden += self.pending.len() - MAX_APP_QUEUE;
            self.pending.truncate(MAX_APP_QUEUE);
        }
    }

    fn add_pending(&mut self, track_ids: &[String]) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(track_ids);
        self.set_pending(pending);
    }
}

/// Whether `new` is `old` with the `batch` of tracks inserted at `at` and
/// the overflow pushed past the cap (and not simply `old` unchanged).
fn shifted_by_insert(old: &[&str], new: &[String], at: usize, batch: &[String]) -> bool {
    let len = new.len();
    let vis = batch.len().min(len.saturating_sub(at));
    let same = |n: &[String], o: &[&str]| n.len() == o.len() && n.iter().zip(o).all(|(a, b)| a == b);
    old.len() == len && vis > 0 && new[at..at + vis] == batch[..vis] && same(&new[at + vis..], &old[at..len - vis]) && !same(&new[at..], &old[at..])
}

/// The run entries right after `start` in `items`, in queue order.
fn contiguous_run(items: &[QueueItem], start: usize, run: &[String]) -> Vec<String> {
    let run: std::collections::HashSet<&str> = run.iter().map(String::as_str).collect();
    items[start..].iter().take_while(|i| run.contains(i.item_id.as_str())).map(|i| i.item_id.clone()).collect()
}

/// Entry ids for a queue replaced by `new` track ids: entries kept from
/// `old` (a longest common subsequence of tracks, in order) keep their id,
/// the rest get fresh ones. The flag tells whether the id is new. When the
/// match is ambiguous (two copies of a track, one removed), entries in
/// `prefer_drop` (guest Play Next entries) are the ones taken as removed, so
/// a removed Play Next never borrows the identity of another copy, and the
/// `playing` entry is the copy kept.
fn stable_ids(old: &[QueueItem], new: &[String], prefer_drop: &[String], playing: Option<&str>) -> Vec<(String, bool)> {
    let (old_len, new_len) = (old.len(), new.len());
    // Weight of keeping old[oi]: every match counts the same (longest
    // subsequence first); keeping the playing entry, then a non-run entry,
    // breaks ties.
    let drop: std::collections::HashSet<&str> = prefer_drop.iter().map(String::as_str).collect();
    let weights: Vec<u32> = old
        .iter()
        .map(|i| {
            // A match (2048) outweighs every tie-break together; keeping the
            // playing entry (1024) outweighs all non-run bonuses (1 each,
            // at most 500).
            2048 + if Some(i.item_id.as_str()) == playing {
                1024
            } else {
                u32::from(!drop.contains(i.item_id.as_str()))
            }
        })
        .collect();
    let weight = |oi: usize| weights[oi];
    // best[oi][ni]: best weight for old[oi..] and new[ni..]. At most 501 x 501.
    let mut best = vec![vec![0u32; new_len + 1]; old_len + 1];
    for oi in (0..old_len).rev() {
        for ni in (0..new_len).rev() {
            let keep = if old[oi].track_id == new[ni] { best[oi + 1][ni + 1] + weight(oi) } else { 0 };
            best[oi][ni] = keep.max(best[oi + 1][ni]).max(best[oi][ni + 1]);
        }
    }
    let mut out = Vec::with_capacity(new_len);
    let (mut oi, mut ni) = (0, 0);
    while ni < new_len {
        if oi < old_len && old[oi].track_id == new[ni] && best[oi][ni] == best[oi + 1][ni + 1] + weight(oi) {
            out.push((old[oi].item_id.clone(), false));
            oi += 1;
            ni += 1;
        } else if oi < old_len && best[oi][ni] == best[oi + 1][ni] {
            oi += 1;
        } else {
            out.push((new_id(), true));
            ni += 1;
        }
    }
    out
}

impl HostSession {
    pub fn new(name: String, now_ns: i64) -> Self {
        Self {
            session_id: new_id(),
            secret: new_id(),
            name: match name.char_indices().nth(40) {
                Some((cut, _)) => name[..cut].to_owned(),
                None => name,
            },
            // Distinct per run so a restarted host always wins over stale state.
            epoch: u64::try_from(now_ns.max(0)).unwrap_or(0) ^ u64::from(rand::random::<u32>()) | 1,
            queue: HostQueue::new(),
            anchor: Anchor { epoch: 0, seq: 0, queue_version: 0, item_id: None, track_id: None, position_ms: 0, host_mono_ns: now_ns, playing: false, preparing: false },
            pending_anchor: false,
            last_anchor_sent_ns: i64::MIN / 2,
            last_heartbeat_ns: now_ns,
            guests: BTreeMap::new(),
            peer_last_heard_ns: BTreeMap::new(),
            grace_peers: BTreeMap::new(),
            last_resync_ns: BTreeMap::new(),
            guest_control: false,
            cmd_times: BTreeMap::new(),
            pending_cmds: std::collections::VecDeque::new(),
            play_next: false,
            run: PlayNextRun::default(),
            app_queue: None,
            ready: BTreeMap::new(),
            started: false,
            host_ready: true,
            skip_guest_wait: false,
        }
        .with_epoch()
    }

    fn with_epoch(mut self) -> Self {
        self.anchor.epoch = self.epoch;
        self
    }

    pub fn guests(&self) -> Vec<GuestInfo> {
        self.guests.values().cloned().collect()
    }

    pub fn has_guest(&self, peer: &str) -> bool {
        self.guests.contains_key(peer)
    }

    pub fn anchor(&self) -> &Anchor {
        &self.anchor
    }

    pub fn queue_items(&self) -> &[QueueItem] {
        &self.queue.queue().items
    }

    pub fn guest_control(&self) -> bool {
        self.guest_control
    }

    /// Allows or forbids guest playback commands and tells every guest.
    /// Forbidding also drops commands not yet taken by the app.
    pub fn set_guest_control(&mut self, allowed: bool) -> Vec<Out> {
        if allowed == self.guest_control {
            return Vec::new();
        }
        self.guest_control = allowed;
        if !allowed {
            self.pending_cmds.clear();
        }
        vec![all(Msg::Control { guest_control: allowed })]
    }

    /// Declares that the app applies guest Play Next ([`HostCommand::next`]).
    /// Off by default, so apps that do not handle it keep getting plain
    /// enqueues. Advertised as [`FEATURE_PLAY_NEXT`] in the `Welcome`, and
    /// to guests already joined with a `Features` message.
    pub fn set_play_next(&mut self, enabled: bool) -> Vec<Out> {
        if enabled == self.play_next {
            return Vec::new();
        }
        self.play_next = enabled;
        vec![all(Msg::Features { features: self.features() })]
    }

    pub fn play_next(&self) -> bool {
        self.play_next
    }

    fn features(&self) -> Vec<String> {
        let mut f = vec![FEATURE_SEEK.to_owned(), FEATURE_READY.to_owned(), FEATURE_QUEUE_EDIT.to_owned()];
        if self.play_next {
            f.push(FEATURE_PLAY_NEXT.to_owned());
        }
        f
    }

    /// Where to insert play-next `track_ids`: this many entries after the
    /// playing one (insert at `index_of_playing + 1 + offset`, clamped to the
    /// queue length). Several Play Next requests keep their request order
    /// and all stay ahead of the rest of the queue.
    ///
    /// The run is tracked by entry identity: the next [`Self::replace_queue`]
    /// binds the handed-out tracks to the new entries found at those slots,
    /// and entry ids survive refreshes. Play-next entries the host removed or
    /// moved away stop counting; other copies of the same track never count.
    /// The run restarts when another entry starts playing.
    pub fn play_next_offset(&mut self, track_ids: &[String]) -> usize {
        self.sync_run();
        if let Some(app) = &self.app_queue {
            // Exact: the run is the run entries right after the playing one
            // in the app's whole queue.
            self.run.items = match self.anchor_start(app) {
                Some(p) => contiguous_run(app, p, &self.run.items),
                None => Vec::new(),
            };
            let offset = self.run.offset();
            self.run.add_pending(track_ids);
            return offset;
        }
        let items = &self.queue.queue().items;
        self.run.items = if let Some(p) = self.run_start() {
            // The run entries still right after the playing one.
            contiguous_run(items, p, &self.run.items)
        } else {
            // Playing entry past the queue cap:
            // keep counting the run so requests still keep their order.
            let present: std::collections::HashSet<&str> = items.iter().map(|i| i.item_id.as_str()).collect();
            self.run.items.iter().filter(|r| present.contains(r.as_str())).cloned().collect()
        };
        let offset = self.run.offset();
        self.run.add_pending(track_ids);
        offset
    }

    /// Where Play Next inserts in the shared queue: after the playing entry,
    /// or the front when nothing plays; `None` when the playing entry is
    /// outside the shared queue.
    fn run_start(&self) -> Option<usize> {
        match &self.anchor.item_id {
            None => Some(0),
            Some(id) => self.queue.queue().items.iter().position(|i| &i.item_id == id).map(|p| p + 1),
        }
    }

    /// Insertion point after the playing entry in `items` (front when
    /// nothing plays); `None` when the playing entry is not in `items`.
    fn anchor_start(&self, items: &[QueueItem]) -> Option<usize> {
        match &self.anchor.item_id {
            None => Some(0),
            Some(id) => items.iter().position(|i| &i.item_id == id).map(|p| p + 1),
        }
    }

    /// Replaces the shared queue from the app's whole queue, with the app's
    /// own stable entry ids (at most [`MAX_APP_QUEUE`]; the first
    /// [`super::super::MAX_QUEUE`] are shared). Identity is exact: no diffing, and
    /// entries past the shared cap still count, so a Play Next insertion is
    /// told apart from an existing copy of the same track even at the cap.
    /// Pass the playing entry's id to [`Self::set_playback`].
    pub fn replace_queue_entries(&mut self, entries: Vec<QueueItem>) -> Result<Vec<Out>, QueueError> {
        if entries.len() > MAX_APP_QUEUE {
            return Err(QueueError::Full);
        }
        let mut seen = std::collections::HashSet::new();
        for e in &entries {
            if !e.is_valid() {
                return Err(QueueError::InvalidItem);
            }
            if !seen.insert(e.item_id.as_str()) {
                return Err(QueueError::DuplicateItem(e.item_id.clone()));
            }
        }
        self.sync_run();
        let known: std::collections::HashSet<&str> = match &self.app_queue {
            Some(app) => app.iter().map(|i| i.item_id.as_str()).collect(),
            None => self.queue.queue().items.iter().map(|i| i.item_id.as_str()).collect(),
        };
        // Bind handed-out tracks to entries the app added right after the
        // playing entry and the run; an entry the app already had never
        // joins the run.
        // Requests the app has not published yet stay pending.
        let mut run = Vec::new();
        let mut bound = 0;
        if let Some(start) = self.anchor_start(&entries) {
            run = contiguous_run(&entries, start, &self.run.items);
            let next = entries[start + run.len()..].iter().zip(&self.run.pending);
            for (e, t) in next.take_while(|(e, t)| &e.track_id == *t && !known.contains(e.item_id.as_str())) {
                debug_assert_eq!(&e.track_id, t);
                run.push(e.item_id.clone());
                bound += 1;
            }
        }
        let rest = self.run.pending[bound..].to_vec();
        let shared = entries.iter().take(super::super::MAX_QUEUE).cloned().collect();
        let out = self.apply_shared(OpKind::Replace { items: shared })?;
        self.run.items = run;
        // The whole queue is known here: uncounted overflow cannot be told
        // apart from dropped requests any more, so it is retired.
        self.run.hidden = 0;
        self.run.set_pending(rest);
        self.app_queue = Some(entries);
        Ok(out)
    }

    /// Starts a new run when another entry is playing.
    fn sync_run(&mut self) {
        if self.run.after != self.anchor.item_id {
            self.run = PlayNextRun { after: self.anchor.item_id.clone(), ..PlayNextRun::default() };
        }
    }

    /// Replaces the shared queue with `track_ids` (at most
    /// [`super::super::MAX_QUEUE`]); returns the entry id of each track. Entries
    /// that stay keep their id, so the playing entry and the Play Next run
    /// survive refreshes.
    pub fn replace_queue(&mut self, track_ids: Vec<String>) -> Result<(Vec<Out>, Vec<String>), QueueError> {
        self.replace_queue_with_edit(track_ids, None)
    }

    /// Publishes the player's queue immediately after it applied a guest edit.
    /// The edit identifies occurrences even when their track ids are identical.
    pub fn replace_queue_after_edit(&mut self, track_ids: Vec<String>, edit: &GuestCommand) -> Result<(Vec<Out>, Vec<String>), QueueError> {
        self.replace_queue_with_edit(track_ids, Some(edit))
    }

    fn replace_queue_with_edit(&mut self, track_ids: Vec<String>, edit: Option<&GuestCommand>) -> Result<(Vec<Out>, Vec<String>), QueueError> {
        self.sync_run();
        let track_ids: Vec<String> = track_ids.into_iter().take(super::super::MAX_QUEUE).collect();
        let old = self.queue.queue();
        let replayed = edit.and_then(|edit| self.replay_queue_edit(edit, &track_ids));
        if self.app_queue.is_none()
            && self.run.pending.is_empty()
            && replayed.as_ref().is_none_or(|q| q.items == old.items)
            && old.items.len() == track_ids.len()
            && old.items.iter().zip(&track_ids).all(|(item, id)| &item.track_id == id)
        {
            let ids = old.items.iter().map(|i| i.item_id.clone()).collect();
            return Ok((Vec::new(), ids));
        }
        // Back to inferring: the run's ids are the app's, start over. The
        // old run comes back if the queue rejects the replacement.
        let saved = self.app_queue.is_some().then(|| std::mem::replace(&mut self.run, PlayNextRun { after: self.anchor.item_id.clone(), ..PlayNextRun::default() }));
        let old_tracks: Vec<&str> = old.items.iter().map(|i| i.track_id.as_str()).collect();
        let exact_edit = replayed.is_some();
        let mut ids = match replayed {
            Some(q) => q.items.into_iter()
                .map(|i| (i.item_id, false))
                .chain(std::iter::repeat_with(|| (new_id(), true)))
                .take(track_ids.len())
                .collect(),
            None => stable_ids(&old.items, &track_ids, &self.run.items, self.anchor.item_id.as_deref()),
        };
        let capped = ids.len() == super::super::MAX_QUEUE;
        // Bind handed-out tracks to the entries right after the playing one
        // and the run. Pending requests inside the shared queue are consumed
        // by every replace (they landed now or the app dropped them); the run
        // only changes once the queue accepted the replacement.
        let mut run = self.run.items.clone();
        // Requests that would land past the cap stay pending: the app still
        // has them, the shared queue just cannot show them.
        let mut beyond_cap = Vec::new();
        // Nothing playing: Play Next goes to the front of the queue.
        let start = match &self.anchor.item_id {
            None => Some(0),
            Some(id) => ids.iter().position(|(i, _)| i == id).map(|p| p + 1),
        };
        if let Some(start) = start {
            // Run entries moved away from the playing one stop counting.
            let kept: std::collections::HashSet<&str> = run.iter().map(String::as_str).collect();
            let contiguous: Vec<String> = ids[start..].iter().take_while(|(i, _)| kept.contains(i.as_str())).map(|(i, _)| i.clone()).collect();
            run = contiguous;
            let first = start + run.len();
            let batch = &self.run.pending;
            let inferred = !exact_edit && capped && !batch.is_empty() && shifted_by_insert(&old_tracks, &track_ids, first, batch);
            if inferred {
                // The whole batch landed at the cap and pushed old entries
                // out of view: bind the visible part, keep the rest pending.
                let vis = batch.len().min(ids.len() - first);
                for j in first..first + vis {
                    // Same swap as below: an inserted copy that took an old
                    // id gives it back to the later copy that got a fresh one.
                    let fresh = if ids[j].1 { None } else { (j + 1..ids.len()).find(|&k| ids[k].1 && track_ids[k] == track_ids[j]) };
                    if let Some(k) = fresh {
                        ids.swap(j, k);
                    }
                }
                run.extend(ids[first..first + vis].iter().map(|(i, _)| i.clone()));
                beyond_cap = batch[vis..].to_vec();
            }
            for (n, t) in batch.iter().enumerate().filter(|_| !inferred) {
                let j = first + n;
                if j >= ids.len() {
                    if capped {
                        beyond_cap = self.run.pending[n..].to_vec();
                    }
                    break;
                }
                if &track_ids[j] != t {
                    break;
                }
                if !ids[j].1 {
                    if exact_edit {
                        break;
                    }
                    // Inserted before another copy of the same track: the
                    // diff gave the old id to this copy. The old entry is the
                    // nearest later copy that got a fresh id, so they swap.
                    let fresh = (j + 1..ids.len()).find(|&k| ids[k].1 && &track_ids[k] == t);
                    match fresh {
                        Some(k) => ids.swap(j, k),
                        None => break,
                    }
                }
                run.push(ids[j].0.clone());
            }
        } else if capped {
            // The playing entry itself is past the cap.
            beyond_cap.clone_from(&self.run.pending);
        }
        let items: Vec<QueueItem> = ids.iter().zip(&track_ids).map(|((item_id, _), t)| QueueItem { item_id: item_id.clone(), track_id: t.clone() }).collect();
        let out = match self.queue_op(OpKind::Replace { items }) {
            Ok(out) => out,
            Err(e) => {
                if let Some(saved) = saved {
                    self.run = saved;
                }
                return Err(e);
            }
        };
        self.run.items = run;
        if !capped {
            self.run.hidden = 0;
        }
        self.run.set_pending(beyond_cap);
        Ok((out, ids.into_iter().map(|(id, _)| id).collect()))
    }

    /// Whether a guest queue edit names entries of the shared queue, and
    /// leaves the playing entry where it is: moving or removing it is what
    /// Next is for. Other commands always pass.
    fn edits_shared_queue(&self, cmd: &GuestCommand) -> bool {
        let items = &self.queue.queue().items;
        let known = |id: &str| items.iter().any(|i| i.item_id == id);
        let movable = |id: &str| known(id) && self.anchor.item_id.as_deref() != Some(id);
        match cmd {
            GuestCommand::Move { item_id, after } => movable(item_id) && after.as_deref().is_none_or(known),
            GuestCommand::Remove { item_id } => movable(item_id),
            _ => true,
        }
    }

    fn replay_queue_edit(&self, edit: &GuestCommand, track_ids: &[String]) -> Option<Queue> {
        if !self.edits_shared_queue(edit) {
            return None;
        }
        let old = self.queue.queue();
        let op = match edit {
            GuestCommand::Move { item_id, after } => OpKind::Move {
                item_id: item_id.clone(),
                after: after.as_ref().or(self.anchor.item_id.as_ref()).cloned(),
            },
            GuestCommand::Remove { item_id } => OpKind::Remove { item_id: item_id.clone() },
            _ => return None,
        };
        let mut edited = old.clone();
        edited.apply_kind(&op).ok()?;
        // A removal at the cap can uncover one previously unshared entry.
        let new_tail = old.items.len() == super::super::MAX_QUEUE && matches!(op, OpKind::Remove { .. });
        let matches = (edited.items.len() == track_ids.len() || new_tail && edited.items.len() + 1 == track_ids.len())
            && edited.items.iter().zip(track_ids).all(|(item, id)| &item.track_id == id);
        matches.then_some(edited)
    }

    /// Accepted guest commands, oldest first. The app applies them through
    /// its normal playback path, which then broadcasts the new state.
    pub fn take_commands(&mut self) -> Vec<HostCommand> {
        self.pending_cmds.drain(..).collect()
    }

    /// Records a command attempt; `false` when `peer` is over its budget.
    /// The budget outlives `Bye` and reconnects, so leaving and rejoining
    /// does not refill it; idle entries are pruned to bound the map.
    fn within_budget(&mut self, peer: &str, now_ns: i64) -> bool {
        if self.cmd_times.len() > 4 * MAX_GUESTS {
            self.cmd_times.retain(|_, t| t.back().is_some_and(|last| now_ns - last < CMD_WINDOW_NS));
        }
        let times = self.cmd_times.entry(peer.to_owned()).or_default();
        while times.front().is_some_and(|t| now_ns - t >= CMD_WINDOW_NS) {
            times.pop_front();
        }
        if times.len() >= CMD_BURST {
            return false;
        }
        times.push_back(now_ns);
        true
    }

    /// Records a snapshot/resync response time while bounding the map for departed peers.
    fn record_resync(&mut self, peer: &str, now_ns: i64) {
        if self.last_resync_ns.len() > 4 * MAX_GUESTS {
            self.last_resync_ns.retain(|_, t| now_ns - *t < RESYNC_MIN_NS);
        }
        self.last_resync_ns.insert(peer.to_owned(), now_ns);
    }

    pub fn on_message(&mut self, peer: &str, msg: Msg, now_ns: i64) -> Vec<Out> {
        match msg {
            Msg::Hello { proto, secret, name, reports_ready } => {
                if proto != PROTO_VERSION {
                    return vec![to(peer, Msg::Reject { reason: RejectReason::IncompatibleVersion, proto: PROTO_VERSION })];
                }
                if secret != self.secret {
                    return vec![to(peer, Msg::Reject { reason: RejectReason::BadSecret, proto: PROTO_VERSION })];
                }
                // Rate-limit repeated Hellos across reconnects and Bye/Hello cycles too,
                // so a peer cannot force full snapshot clones in a tight loop.
                if self.last_resync_ns.get(peer).is_some_and(|t| now_ns - t < RESYNC_MIN_NS) {
                    return Vec::new();
                }
                if !self.guests.contains_key(peer) && self.guests.len() >= MAX_GUESTS {
                    return vec![to(peer, Msg::Reject { reason: RejectReason::Full, proto: PROTO_VERSION })];
                }
                let name: String = name.chars().take(40).collect();
                self.record_resync(peer, now_ns);
                self.guests.insert(peer.to_owned(), GuestInfo { peer: peer.to_owned(), name });
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                self.grace_peers.remove(peer);
                // A new connection announces its ready tracks afresh.
                if reports_ready {
                    self.ready.insert(peer.to_owned(), GuestReady::Target { target: None, suspended: false });
                } else {
                    self.ready.remove(peer);
                }
                let mut anchor = self.anchor.clone();
                anchor.position_ms = anchor.position_at(now_ns);
                anchor.host_mono_ns = now_ns;
                vec![to(
                    peer,
                    Msg::Welcome {
                        proto: PROTO_VERSION,
                        session_id: self.session_id.clone(),
                        host_name: self.name.clone(),
                        snapshot: self.queue.snapshot(),
                        anchor,
                        guest_control: self.guest_control,
                        features: self.features(),
                    },
                )]
            }
            _ if !self.guests.contains_key(peer) => Vec::new(), // must say Hello first
            Msg::Ping { id, t0 } => {
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                vec![to(peer, Msg::Pong { id, t0, t1: now_ns, t2: now_ns })]
            }
            // At most one answer per guest per RESYNC_MIN_NS: a guest asking
            // for full snapshots in a loop cannot make the host buffer them.
            Msg::Resync { .. } if self.last_resync_ns.get(peer).is_some_and(|t| now_ns - t < RESYNC_MIN_NS) => {
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                Vec::new()
            }
            Msg::Resync { have } => {
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                self.record_resync(peer, now_ns);
                match self.queue.ops_since(have).filter(|ops| fits_frame(ops)) {
                Some(ops) => {
                    let mut v = vec![to(peer, Msg::Ops { ops })];
                    v.push(to(peer, Msg::Anchor(self.anchor.clone())));
                    v
                }
                None => vec![to(peer, Msg::Snapshot(self.queue.snapshot())), to(peer, Msg::Anchor(self.anchor.clone()))],
                }
            }
            // Forbidden: tell the guest so a stale UI locks its controls.
            Msg::Command { .. } if !self.guest_control => {
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                if self.within_budget(peer, now_ns) { vec![to(peer, Msg::Control { guest_control: false })] } else { Vec::new() }
            }
            Msg::Command { cmd, next } => {
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                if self.within_budget(peer, now_ns) && valid_command(&cmd) && self.edits_shared_queue(&cmd) {
                    // `next` only means something on an enqueue the app can place.
                    let next = next && self.play_next && matches!(cmd, GuestCommand::Enqueue { .. });
                    if self.pending_cmds.len() >= MAX_PENDING_CMDS {
                        self.pending_cmds.pop_front();
                    }
                    let name = self.guests.get(peer).map(|g| g.name.clone()).unwrap_or_default();
                    self.pending_cmds.push_back(HostCommand { peer: peer.to_owned(), name, cmd, next });
                }
                Vec::new()
            }
            Msg::Ready { track_ids, target, suspended } => {
                self.peer_last_heard_ns.insert(peer.to_owned(), now_ns);
                let ready = if matches!(self.ready.get(peer), Some(GuestReady::Target { .. })) {
                    GuestReady::Target { target, suspended }
                } else {
                    GuestReady::LegacyTracks(ready_set(track_ids))
                };
                self.ready.insert(peer.to_owned(), ready);
                self.release_if_ready(now_ns)
            }
            Msg::Bye => {
                self.guests.remove(peer);
                self.peer_last_heard_ns.remove(peer);
                self.grace_peers.remove(peer);
                self.ready.remove(peer);
                Vec::new()
            }
            // Guests cannot send host messages.
            _ => Vec::new(),
        }
    }

    pub fn peer_disconnected(&mut self, peer: &str) {
        self.guests.remove(peer);
        self.peer_last_heard_ns.remove(peer);
        self.grace_peers.remove(peer);
        self.ready.remove(peer);
    }

    /// Transport dropped without `Bye`: move the guest into reconnect grace
    /// so host controls lock while the peer is unreachable in a tunnel, then
    /// expire after [`HOST_TIMEOUT_NS`] if it does not come back.
    pub fn peer_dropped(&mut self, peer: &str, now_ns: i64) {
        if let Some(g) = self.guests.remove(peer) {
            let last = self.peer_last_heard_ns.remove(peer).unwrap_or(now_ns);
            self.grace_peers.insert(peer.to_owned(), (last, g.name));
        }
        self.ready.remove(peer);
    }

    /// True when at least one active guest cannot currently be reached
    /// (went silent past [`PEER_SILENT_NS`] or dropped without `Bye` within
    /// the reconnect grace window). False when no guests have joined or all
    /// guests left cleanly via `Bye`.
    pub fn peers_unreachable(&self, now_ns: i64) -> bool {
        if self.grace_peers.values().any(|(t, _)| now_ns.saturating_sub(*t) <= HOST_TIMEOUT_NS) {
            return true;
        }
        self.guests.keys().any(|p| {
            self.peer_last_heard_ns.get(p).is_some_and(|t| {
                let silent = now_ns.saturating_sub(*t);
                silent >= PEER_SILENT_NS && silent <= HOST_TIMEOUT_NS
            })
        })
    }

    /// Every joined guest and every dropped one still in reconnect grace,
    /// with how long ago it was last heard (diagnostics).
    pub fn guest_links(&self, now_ns: i64) -> Vec<GuestLinkInfo> {
        let ago = |t: i64| now_ns.saturating_sub(t) / 1_000_000;
        let joined = self.guests.values().map(|g| {
            let heard = self.peer_last_heard_ns.get(&g.peer).copied().unwrap_or(now_ns);
            GuestLinkInfo { peer: g.peer.clone(), name: g.name.clone(), reachable: now_ns.saturating_sub(heard) < PEER_SILENT_NS, heard_ago_ms: ago(heard) }
        });
        let dropped = self.grace_peers.iter().map(|(peer, (t, name))| GuestLinkInfo { peer: peer.clone(), name: name.clone(), reachable: false, heard_ago_ms: ago(*t) });
        joined.chain(dropped).collect()
    }

    /// Whether a new track is waiting for reachable guests to be ready.
    /// While held, report the user's intent in [`Self::set_playback`]:
    /// `playing: true` keeps waiting and `playing: false` cancels the hold.
    pub fn playback_held(&self) -> bool {
        self.anchor.preparing
    }

    #[cfg(test)]
    pub(super) fn ready_peers(&self) -> usize {
        self.ready.len()
    }

    /// Joined guests that announced ready tracks, are reachable, and cannot
    /// start `track` right away. Unreachable guests are never waited for.
    fn waits_for(&self, track: &str, revision: Option<u64>, now_ns: i64) -> bool {
        self.ready.iter().any(|(peer, ready)| {
            let prepared = match ready {
                GuestReady::Target { target, suspended } => {
                    *suspended || (revision.is_some() && target.as_ref().is_some_and(|t| t.revision == revision && t.track_id == track))
                }
                GuestReady::LegacyTracks(tracks) => tracks.iter().any(|t| t == track),
            };
            !prepared && self.peer_last_heard_ns.get(peer).is_some_and(|t| now_ns.saturating_sub(*t) < PEER_SILENT_NS)
        })
    }

    /// Starts the held track once the host is ready and the guest wait is over.
    fn release_if_ready(&mut self, now_ns: i64) -> Vec<Out> {
        if !self.playback_held() || !self.host_ready {
            return Vec::new();
        }
        if !self.skip_guest_wait && self.anchor.track_id.as_deref().is_some_and(|t| self.waits_for(t, Some(self.anchor.seq), now_ns)) {
            return Vec::new();
        }
        self.skip_guest_wait = false;
        self.anchor.preparing = false;
        self.started = true;
        self.anchor.seq += 1;
        self.anchor.queue_version = self.queue.queue().version;
        self.anchor.host_mono_ns = now_ns;
        self.anchor.playing = true;
        self.flush_anchor(now_ns)
    }

    /// Ends the guest wait when the host explicitly presses Play.
    pub fn start_held_playback(&mut self, now_ns: i64) -> Vec<Out> {
        if !self.playback_held() {
            return Vec::new();
        }
        self.skip_guest_wait = true;
        self.release_if_ready(now_ns)
    }

    /// Host player state changed (play, pause, seek, new track). Coalesced
    /// within [`DEBOUNCE_NS`]; the rest goes out on [`Self::tick`].
    ///
    /// The first `playing` report of another track does not start it for
    /// the guests: while a reachable guest that sends [`Msg::Ready`] cannot
    /// start it yet, it is published paused and [`Self::playback_held`]
    /// tells the app to wait.
    pub fn set_playback(&mut self, item_id: Option<String>, track_id: Option<String>, position_ms: i64, playing: bool, now_ns: i64) -> Vec<Out> {
        self.set_playback_with_readiness(item_id, track_id, position_ms, playing, true, now_ns)
    }

    /// `host_ready` is false while the host is still preparing the reported position.
    pub fn set_playback_with_readiness(&mut self, item_id: Option<String>, track_id: Option<String>, position_ms: i64, playing: bool, host_ready: bool, now_ns: i64) -> Vec<Out> {
        self.host_ready = host_ready;
        let track_changed = item_id != self.anchor.item_id || track_id != self.anchor.track_id;
        let position_ms = position_ms.max(0);
        let still_held = self.playback_held() && !track_changed && playing;
        if still_held && position_ms == self.anchor.position_ms {
            return self.release_if_ready(now_ns);
        }
        if !still_held {
            self.skip_guest_wait = false;
        }
        if track_changed {
            self.started = false;
        }
        let held = still_held || (playing && track_id.as_deref().is_some_and(|t| !host_ready || (!self.started && self.waits_for(t, None, now_ns))));
        if playing && !held {
            self.started = true;
        }
        self.anchor = Anchor {
            epoch: self.epoch,
            seq: self.anchor.seq + 1,
            queue_version: self.queue.queue().version,
            item_id,
            track_id,
            position_ms,
            host_mono_ns: now_ns,
            playing: playing && !held,
            preparing: held,
        };
        self.sync_run();
        if track_changed || held || now_ns - self.last_anchor_sent_ns >= DEBOUNCE_NS {
            self.flush_anchor(now_ns)
        } else {
            self.pending_anchor = true;
            Vec::new()
        }
    }

    fn flush_anchor(&mut self, now_ns: i64) -> Vec<Out> {
        self.pending_anchor = false;
        self.last_anchor_sent_ns = now_ns;
        vec![all(Msg::Anchor(self.anchor.clone()))]
    }

    /// Changes the shared queue (host only in the MVP). The app's whole
    /// queue from [`Self::replace_queue_entries`] no longer matches after a
    /// direct change, so Play Next falls back to the shared queue (by entry
    /// id) until the next `replace_queue_entries`.
    pub fn queue_op(&mut self, kind: OpKind) -> Result<Vec<Out>, QueueError> {
        let out = self.apply_shared(kind)?;
        self.app_queue = None;
        Ok(out)
    }

    fn apply_shared(&mut self, kind: OpKind) -> Result<Vec<Out>, QueueError> {
        match self.queue.apply(Op { op_id: new_id(), kind })? {
            Accepted::New(v) => Ok(vec![all(Msg::Op(v))]),
            Accepted::Duplicate => Ok(Vec::new()),
        }
    }

    /// Call about every 250 ms: heartbeats, debounced anchors, and silent/grace peer expiry.
    pub fn tick(&mut self, now_ns: i64) -> Vec<Out> {
        self.grace_peers.retain(|_, (t, _)| now_ns.saturating_sub(*t) <= HOST_TIMEOUT_NS);
        let expired: Vec<String> = self
            .peer_last_heard_ns
            .iter()
            .filter_map(|(p, t)| (now_ns.saturating_sub(*t) > HOST_TIMEOUT_NS).then(|| p.clone()))
            .collect();
        for p in expired {
            self.guests.remove(&p);
            self.peer_last_heard_ns.remove(&p);
            self.ready.remove(&p);
        }
        let mut out = self.release_if_ready(now_ns);
        if self.pending_anchor && now_ns - self.last_anchor_sent_ns >= DEBOUNCE_NS {
            out.extend(self.flush_anchor(now_ns));
        }
        if now_ns - self.last_heartbeat_ns >= HEARTBEAT_NS {
            self.last_heartbeat_ns = now_ns;
            out.push(all(Msg::Heartbeat { host_mono_ns: now_ns }));
        }
        out
    }

    pub fn end(&mut self) -> Vec<Out> {
        self.guests.clear();
        self.peer_last_heard_ns.clear();
        self.grace_peers.clear();
        self.pending_cmds.clear();
        self.ready.clear();
        self.anchor.preparing = false;
        vec![all(Msg::End { reason: EndReason::HostEnded })]
    }
}
