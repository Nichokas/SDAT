use super::*;
use super::super::drift::Correction;
use super::super::proto::{EndReason, ReadyTarget, RejectReason};
use super::super::queue::{OpKind, QueueError, QueueItem};
use super::super::{GUEST_RETRY_NS, HEARTBEAT_NS, HOST_QUIET_NS, HOST_TIMEOUT_NS, JOIN_TIMEOUT_NS, PEER_SILENT_NS, PROTO_VERSION};

const MS: i64 = 1_000_000;
const S: i64 = 1_000 * MS;

#[test]
fn resync_spam_is_rate_limited() {
    let mut h = HostSession::new("Host".into(), 0);
    let secret = h.secret.clone();
    h.on_message("g", Msg::Hello { proto: PROTO_VERSION, secret, name: "G".into(), reports_ready: false }, 0);
    h.queue_op(OpKind::Replace { items: items(3) }).unwrap();
    let snaps = |o: &[Out]| o.iter().filter(|o| matches!(o.msg, Msg::Snapshot(_))).count();
    let mut answered = 0;
    // 100 requests within 100 ms: only the first is answered.
    for i in 0..100 {
        answered += snaps(&h.on_message("g", Msg::Resync { have: u64::MAX }, S + i * MS));
    }
    assert_eq!(answered, 1);
    // A retry after the guest's own gap timeout is answered.
    assert_eq!(snaps(&h.on_message("g", Msg::Resync { have: u64::MAX }, S + GAP_TIMEOUT_NS)), 1);
}

#[test]
fn hello_spam_from_joined_guest_is_rate_limited() {
    let mut h = HostSession::new("Host".into(), 0);
    let secret = h.secret.clone();
    let hello = || Msg::Hello { proto: PROTO_VERSION, secret: secret.clone(), name: "G".into(), reports_ready: false };
    let welcomes = |o: &[Out]| o.iter().filter(|o| matches!(o.msg, Msg::Welcome { .. })).count();
    let mut answered = 0;
    for i in 0..100 {
        answered += welcomes(&h.on_message("g", hello(), i * MS));
    }
    assert_eq!(answered, 1);
    assert_eq!(welcomes(&h.on_message("g", hello(), RESYNC_MIN_NS)), 1, "a reconnect after the limit is welcomed");
}

fn items(n: usize) -> Vec<QueueItem> {
    (0..n).map(|i| QueueItem { item_id: format!("i{i}"), track_id: format!("t{i}") }).collect()
}

/// In-memory link: guest clock = host clock - `skew`, one-way delay `lat`.
struct World {
    host: HostSession,
    guest: GuestSession,
    skew: i64,
    lat: i64,
    events: Vec<GuestEvent>,
}

impl World {
    fn new(skew: i64, lat: i64) -> Self {
        let host = HostSession::new("Host".into(), 100 * S);
        let guest = GuestSession::new(host.secret.clone(), "Guest".into(), 100 * S - skew);
        Self { host, guest, skew, lat, events: Vec::new() }
    }
    /// Delivers guest messages sent at host time `t` and the replies.
    fn send_guest(&mut self, msgs: Vec<Msg>, t: i64) {
        for m in msgs {
            let replies = self.host.on_message("g", m, t + self.lat);
            self.deliver(replies, t + self.lat);
        }
    }
    fn deliver(&mut self, outs: Vec<Out>, t: i64) {
        for o in outs {
            let (back, ev) = self.guest.on_message(o.msg, t + self.lat - self.skew);
            self.events.extend(ev);
            self.send_guest(back, t + self.lat);
        }
    }
    fn guest_tick(&mut self, t: i64) {
        let (m, ev) = self.guest.tick(t - self.skew);
        self.events.extend(ev);
        self.send_guest(m, t);
    }
    fn join(&mut self, t: i64) {
        let h = self.guest.hello();
        self.send_guest(vec![h], t);
    }
}

#[test]
fn dropped_snapshot_request_is_retried() {
    use crate::live::queue::Snapshot;
    let mut w = World::new(0, MS);
    w.join(100 * S);
    let resyncs = |m: &[Msg]| m.iter().filter(|m| matches!(m, Msg::Resync { have: u64::MAX })).count();
    // An unusable snapshot makes the guest ask for a new one; the host
    // drops that request (rate limit), so nothing comes back.
    let t = 101 * S;
    let (out, _) = w.guest.on_message(Msg::Snapshot(Snapshot { version: u64::MAX, items: vec![] }), t);
    assert_eq!(resyncs(&out), 1);
    let (out, _) = w.guest.tick(t + GAP_TIMEOUT_NS / 2);
    assert_eq!(resyncs(&out), 0, "no retry before the timeout");
    let (out, _) = w.guest.tick(t + GAP_TIMEOUT_NS + MS);
    assert_eq!(resyncs(&out), 1, "retried after the timeout");
    // A good snapshot stops the retries.
    let good = w.host.queue.snapshot();
    w.guest.on_message(Msg::Snapshot(good), t + GAP_TIMEOUT_NS + 2 * MS);
    let (out, _) = w.guest.tick(t + 3 * GAP_TIMEOUT_NS);
    assert_eq!(resyncs(&out), 0);
}

#[test]
fn join_snapshot_and_clock_then_target_matches_host() {
    let mut w = World::new(3_600 * S, 25 * MS);
    w.host.queue_op(OpKind::Replace { items: items(5) }).unwrap();
    w.host.set_playback(Some("i1".into()), Some("t1".into()), 10_000, true, 100 * S);
    w.join(101 * S);
    assert!(matches!(w.events[0], GuestEvent::Joined { .. }));
    assert_eq!(w.guest.queue_items(), w.host.queue_items());
    let mut t = 101 * S;
    for _ in 0..10 {
        t += 200 * MS;
        w.guest_tick(t);
    }
    let off = w.guest.clock().offset().expect("calibrated");
    assert!((off - 3_600 * S).abs() < MS, "offset {off}");
    let target = w.guest.target(t - w.skew, 0).unwrap();
    let host_pos = w.host.anchor().position_at(t);
    assert!((target.position_ms - host_pos).abs() <= 1, "{} vs {host_pos}", target.position_ms);
    assert_eq!(target.item_id.as_deref(), Some("i1"));
    // Output latency moves the target ahead.
    assert_eq!(w.guest.target(t - w.skew, 200).unwrap().position_ms, target.position_ms + 200);
}

#[test]
fn rejects_wrong_secret_and_version_and_full() {
    let mut h = HostSession::new("H".into(), 0);
    let r = h.on_message("x", Msg::Hello { proto: 1, secret: "nope".into(), name: "x".into(), reports_ready: false }, 0);
    assert_eq!(r[0].msg, Msg::Reject { reason: RejectReason::BadSecret, proto: PROTO_VERSION });
    let r = h.on_message("x", Msg::Hello { proto: 2, secret: h.secret.clone(), name: "x".into(), reports_ready: false }, 0);
    assert_eq!(r[0].msg, Msg::Reject { reason: RejectReason::IncompatibleVersion, proto: PROTO_VERSION });
    for i in 0..MAX_GUESTS {
        h.on_message(&format!("p{i}"), Msg::Hello { proto: 1, secret: h.secret.clone(), name: "x".into(), reports_ready: false }, 0);
    }
    let r = h.on_message("late", Msg::Hello { proto: 1, secret: h.secret.clone(), name: "x".into(), reports_ready: false }, 0);
    assert_eq!(r[0].msg, Msg::Reject { reason: RejectReason::Full, proto: PROTO_VERSION });
    // Unknown peers cannot ping or resync.
    assert!(h.on_message("stranger", Msg::Ping { id: 0, t0: 0 }, 0).is_empty());
}

#[test]
fn stale_or_duplicate_anchor_ignored() {
    let mut w = World::new(0, MS);
    w.join(0);
    let a1 = w.host.set_playback(Some("i".into()), None, 0, true, S);
    let a2 = w.host.set_playback(Some("j".into()), None, 0, true, 2 * S);
    w.deliver(a2.clone(), 2 * S);
    w.events.clear();
    w.deliver(a1, 2 * S);
    w.deliver(a2, 2 * S);
    assert!(w.events.is_empty());
    assert_eq!(w.guest.anchor().unwrap().item_id.as_deref(), Some("j"));
}

#[test]
fn seek_spam_is_debounced() {
    let mut h = HostSession::new("H".into(), 0);
    assert_eq!(h.set_playback(Some("i".into()), None, 0, true, S).len(), 1);
    assert!(h.set_playback(Some("i".into()), None, 5_000, true, S + 50 * MS).is_empty());
    assert!(h.set_playback(Some("i".into()), None, 9_000, true, S + 100 * MS).is_empty());
    let out = h.tick(S + 300 * MS);
    let Msg::Anchor(a) = &out[0].msg else { panic!("{out:?}") };
    assert_eq!(a.position_ms, 9_000, "only the last seek goes out");
    // A track change is never delayed.
    assert_eq!(h.set_playback(Some("k".into()), None, 0, true, S + 310 * MS).len(), 1);
}

#[test]
fn track_change_without_item_id_is_not_debounced() {
    let mut h = HostSession::new("H".into(), 0);
    assert_eq!(h.set_playback(None, Some("t1".into()), 0, true, S).len(), 1);
    assert_eq!(h.set_playback(None, Some("t2".into()), 0, true, S + MS).len(), 1);
}

#[test]
fn ops_batch_leaving_a_gap_keeps_resync_timer() {
    use super::super::queue::{Op, VersionedOp};
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(3) }).unwrap();
    w.join(0);
    let v = w.guest.queue_items().len();
    assert_eq!(v, 3);
    let have = 1; // snapshot version after one Replace
    let mk = |ver: u64, id: &str| VersionedOp { version: ver, op: Op { op_id: id.into(), kind: OpKind::Remove { item_id: format!("i{}", ver - 2) } } };
    let (_, ev) = w.guest.on_message(Msg::Ops { ops: vec![mk(have + 1, "a"), mk(have + 3, "c")] }, S);
    assert!(ev.contains(&GuestEvent::QueueChanged), "{ev:?}");
    let (out, _) = w.guest.tick(S + GAP_TIMEOUT_NS + 10 * MS);
    assert!(out.iter().any(|m| matches!(m, Msg::Resync { .. })), "{out:?}");
}

#[test]
fn single_op_partial_advance_reports_change() {
    use super::super::queue::{Op, VersionedOp};
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(4) }).unwrap();
    w.join(0);
    let mk = |ver: u64| VersionedOp { version: ver, op: Op { op_id: format!("o{ver}"), kind: OpKind::Remove { item_id: format!("i{}", ver - 2) } } };
    let (_, ev) = w.guest.on_message(Msg::Op(mk(4)), S);
    assert!(!ev.contains(&GuestEvent::QueueChanged));
    let (_, ev) = w.guest.on_message(Msg::Op(mk(2)), S);
    assert!(ev.contains(&GuestEvent::QueueChanged), "{ev:?}");
}

#[test]
fn oversized_catch_up_falls_back_to_snapshot() {
    let mut w = World::new(0, MS);
    w.join(0);
    let big = |p: &str| (0..500).map(|i| QueueItem { item_id: format!("{p}{i:031}"), track_id: format!("{i:09}") }).collect();
    w.host.queue_op(OpKind::Replace { items: big("a") }).unwrap();
    w.host.queue_op(OpKind::Replace { items: big("b") }).unwrap();
    let out = w.host.on_message("g", Msg::Resync { have: 0 }, S);
    assert!(matches!(out[0].msg, Msg::Snapshot(_)), "{:?}", out[0].msg);
    assert!(out.iter().all(|o| super::super::proto::encode(&o.msg).is_ok()));
}

#[test]
fn lost_ops_recovered_by_resync() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(3) }).unwrap();
    w.join(0);
    let lost = w.host.queue_op(OpKind::Remove { item_id: "i0".into() }).unwrap();
    drop(lost);
    let o = w.host.queue_op(OpKind::Clear).unwrap();
    w.deliver(o, S);
    assert_ne!(w.guest.queue_items(), w.host.queue_items());
    w.guest_tick(S + GAP_TIMEOUT_NS + 10 * MS);
    assert_eq!(w.guest.queue_items(), w.host.queue_items());
}

#[test]
fn reconnect_catches_up_and_recalibrates() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(3) }).unwrap();
    w.join(0);
    for i in 1..12 {
        w.guest_tick(i * 200 * MS);
    }
    assert!(w.guest.clock().offset().is_some());
    // Connection drops; host keeps going.
    w.host.peer_disconnected("g");
    w.host.queue_op(OpKind::Remove { item_id: "i1".into() }).unwrap();
    w.host.set_playback(Some("i2".into()), Some("t2".into()), 0, true, 5 * S);
    let msgs = w.guest.on_reconnect(6 * S);
    w.send_guest(msgs, 6 * S);
    assert_eq!(w.guest.queue_items(), w.host.queue_items());
    assert_eq!(w.guest.anchor().unwrap().item_id.as_deref(), Some("i2"));
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    // The clock estimate survives the reconnect: one fresh pong confirms it,
    // instead of a whole new burst, before the host's new track is followed.
    assert!(w.guest.target(6 * S, 0).is_none(), "waits for one fresh sample");
    w.events.clear();
    w.guest_tick(6 * S + 50 * MS);
    let t = w.guest.target(6 * S + 52 * MS, 0).expect("target after the first pong");
    assert_eq!(t.item_id.as_deref(), Some("i2"));
    assert!((t.position_ms - 1_052).abs() <= 5, "pos={}", t.position_ms);
    assert!(w.events.contains(&GuestEvent::PlaybackChanged), "apps re-apply once the clock is confirmed");
}

#[test]
fn reconnect_preserves_playback_intent_without_a_timing_target() {
    for playing in [false, true] {
        let mut w = World::new(0, MS);
        w.host.queue_op(OpKind::Replace { items: items(1) }).unwrap();
        w.host.set_playback(Some("i0".into()), Some("t0".into()), 0, playing, 0);
        w.join(0);
        for i in 1..12 {
            w.guest_tick(i * 200 * MS);
        }
        assert!(w.guest.target(3 * S, 0).is_some());

        w.host.peer_disconnected("g");
        let reconnect = w.guest.on_reconnect(4 * S);
        w.send_guest(reconnect, 4 * S);

        assert!(w.guest.target(4 * S, 0).is_none());
        assert_eq!(w.guest.expected_playing_track(4 * S, 0).as_deref(), playing.then_some("t0"));
    }
}

#[test]
fn host_restart_new_epoch_replaces_state() {
    let mut w = World::new(0, MS);
    w.host.set_playback(Some("old".into()), None, 0, true, S);
    w.join(S);
    let secret = w.host.secret.clone();
    w.host = HostSession::new("Host".into(), 50 * S);
    w.host.secret = secret;
    w.host.set_playback(Some("new".into()), None, 0, true, 51 * S);
    let msgs = w.guest.on_reconnect(52 * S);
    w.send_guest(msgs, 52 * S);
    assert_eq!(w.guest.anchor().unwrap().item_id.as_deref(), Some("new"));
}

#[test]
fn host_end_and_host_lost() {
    let mut w = World::new(0, MS);
    w.join(0);
    let o = w.host.end();
    w.deliver(o, S);
    assert_eq!(*w.guest.phase(), GuestPhase::Ended(EndReason::HostEnded));
    assert!(w.events.contains(&GuestEvent::Ended(EndReason::HostEnded)));

    let mut w = World::new(0, MS);
    w.join(0);
    w.guest_tick(GUEST_RETRY_NS - S);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    // Heartbeats keep it alive.
    let hb = w.host.tick(GUEST_RETRY_NS);
    w.deliver(hb, GUEST_RETRY_NS);
    w.guest_tick(GUEST_RETRY_NS + 5 * S);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    // Silence: ended once, with a clear reason.
    let (_, ev) = w.guest.tick(3 * GUEST_RETRY_NS);
    assert_eq!(ev, vec![GuestEvent::Ended(EndReason::HostLost)]);
    let (_, ev) = w.guest.tick(4 * GUEST_RETRY_NS);
    assert!(ev.is_empty());
    assert!(w.guest.on_reconnect(4 * GUEST_RETRY_NS).is_empty());
}

#[test]
fn guest_commands_need_permission() {
    let mut w = World::new(0, MS);
    w.join(0);
    assert!(!w.guest.guest_control());
    assert_eq!(w.guest.command(GuestCommand::Pause, S), Err(Refusal::NotAllowed), "locked by default");
    // A guest sending anyway is ignored and told it is locked.
    let r = w.host.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: false }, S);
    assert_eq!(r, vec![to("g", Msg::Control { guest_control: false })]);
    assert!(w.host.take_commands().is_empty());
    // The host allows it: guests hear about it.
    let o = w.host.set_guest_control(true);
    w.deliver(o, 2 * S);
    assert!(w.events.contains(&GuestEvent::ControlChanged(true)));
    let m = w.guest.command(GuestCommand::Enqueue { track_ids: vec!["123".into()] }, 3 * S).unwrap().unwrap();
    w.send_guest(vec![m], 3 * S);
    let cmds = w.host.take_commands();
    assert_eq!(cmds, vec![HostCommand { peer: "g".into(), name: "Guest".into(), cmd: GuestCommand::Enqueue { track_ids: vec!["123".into()] }, next: false }]);
    // Forbidding again drops what the app has not taken.
    w.host.on_message("g", Msg::Command { cmd: GuestCommand::Play, next: false }, 4 * S);
    let o = w.host.set_guest_control(false);
    assert!(w.host.take_commands().is_empty());
    w.deliver(o, 5 * S);
    assert!(!w.guest.guest_control());
    assert!(w.host.set_guest_control(false).is_empty(), "no change, no broadcast");
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn play_next_needs_permission() {
    let mut w = World::new(0, MS);
    w.host.set_play_next(true);
    w.join(0);
    assert!(w.guest.host_supports_play_next());
    assert_eq!(w.guest.play_next(ids(&["1"]), S), Err(Refusal::NotAllowed), "locked by default");
    let r = w.host.on_message("g", Msg::Command { cmd: GuestCommand::Enqueue { track_ids: ids(&["1"]) }, next: true }, S);
    assert_eq!(r, vec![to("g", Msg::Control { guest_control: false })]);
    assert!(w.host.take_commands().is_empty());
    // Malformed play-next is dropped like a malformed enqueue.
    w.host.set_guest_control(true);
    w.host.on_message("g", Msg::Command { cmd: GuestCommand::Enqueue { track_ids: ids(&["x"]) }, next: true }, 2 * S);
    assert!(w.host.take_commands().is_empty());
}

#[test]
fn play_next_reaches_host_in_order() {
    let mut w = World::new(0, MS);
    w.host.set_play_next(true);
    w.host.set_guest_control(true);
    w.join(0);
    for (i, t) in ["1", "2", "3"].iter().enumerate() {
        let m = w.guest.play_next(ids(&[t]), S + i as i64 * MS).expect("sent");
        assert_eq!(m, Msg::Command { cmd: GuestCommand::Enqueue { track_ids: ids(&[t]) }, next: true });
        w.send_guest(vec![m], S + i as i64 * MS);
    }
    let cmds = w.host.take_commands();
    assert!(cmds.iter().all(|c| c.next));
    assert_eq!(cmds.iter().map(|c| c.cmd.clone()).collect::<Vec<_>>(), ["1", "2", "3"].map(|t| GuestCommand::Enqueue { track_ids: ids(&[t]) }));
}

/// Host with queue `q` playing entry `playing`; returns the entry ids.
fn host_with(q: &[&str], playing: usize) -> (HostSession, Vec<String>) {
    let mut h = HostSession::new("H".into(), 0);
    let (_, e) = h.replace_queue(ids(q)).expect("replace");
    h.set_playback(Some(e[playing].clone()), Some(q[playing].into()), 0, true, 0);
    (h, e)
}

/// What a host app does: insert at the offset after `playing`, then sync.
fn insert_next(h: &mut HostSession, q: &mut Vec<String>, playing: usize, req: &[&str]) -> Vec<String> {
    let at = (playing + 1 + h.play_next_offset(&ids(req))).min(q.len());
    q.splice(at..at, ids(req));
    h.replace_queue(q.clone()).expect("replace").1
}

#[test]
fn replace_keeps_entry_ids() {
    let (mut h, e) = host_with(&["a", "b", "a", "c"], 2);
    let (_, e2) = h.replace_queue(ids(&["a", "b", "x", "a", "c"])).expect("replace");
    assert_eq!((&e2[0], &e2[1], &e2[3], &e2[4]), (&e[0], &e[1], &e[2], &e[3]));
    assert!(!e.contains(&e2[2]), "new entry, new id");
}

#[test]
fn play_next_offsets_keep_request_order() {
    let (mut h, _) = host_with(&["1", "2", "3"], 0);
    let mut q = ids(&["1", "2", "3"]);
    for req in [&["x1", "x2"][..], &["y"], &["z"]] {
        insert_next(&mut h, &mut q, 0, req);
    }
    assert_eq!(q, ids(&["1", "x1", "x2", "y", "z", "2", "3"]));
    // Several requests applied before one sync keep their order too.
    let a = h.play_next_offset(&ids(&["p"]));
    let b = h.play_next_offset(&ids(&["r"]));
    assert_eq!((a, b), (4, 5));
}

#[test]
fn play_next_before_another_copy_of_the_same_track() {
    // [playing, x] + Play Next x -> [playing, x(new), x(old)]; the next
    // request still goes after the inserted x.
    let (mut h, _) = host_with(&["p", "x"], 0);
    let mut q = ids(&["p", "x"]);
    insert_next(&mut h, &mut q, 0, &["x"]);
    insert_next(&mut h, &mut q, 0, &["y"]);
    assert_eq!(q, ids(&["p", "x", "y", "x"]));
}

#[test]
fn multi_track_play_next_before_another_copy() {
    let (mut h, _) = host_with(&["p", "x"], 0);
    let mut q = ids(&["p", "x"]);
    insert_next(&mut h, &mut q, 0, &["x", "y"]);
    insert_next(&mut h, &mut q, 0, &["z"]);
    assert_eq!(q, ids(&["p", "x", "y", "z", "x"]));
}

#[test]
fn play_next_keeps_order_with_nothing_playing() {
    let (mut h, _) = host_with(&["a", "b"], 0);
    h.set_playback(None, None, 0, false, 0);
    let mut q = ids(&["a", "b"]);
    for req in [&["x"][..], &["y"]] {
        let at = h.play_next_offset(&ids(req));
        q.splice(at..at, ids(req));
        h.replace_queue(q.clone()).expect("replace");
    }
    assert_eq!(q, ids(&["x", "y", "a", "b"]));
}

#[test]
fn play_next_tracked_when_the_cap_hides_the_old_copy() {
    let mut full: Vec<&str> = vec!["p", "x", "x"];
    full.resize(super::super::MAX_QUEUE, "f");
    let (mut h, _) = host_with(&full, 0);
    let mut q = ids(&full);
    insert_next(&mut h, &mut q, 0, &["x"]);
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
}

#[test]
fn play_next_past_the_cap_keeps_order() {
    let full: Vec<String> = (0..super::super::MAX_QUEUE).map(|n| format!("t{n}")).collect();
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    let last = full.len() - 1;
    let (mut h, _) = host_with(&refs, last);
    let mut q = full.clone();
    insert_next(&mut h, &mut q, last, &["x"]);
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
}

fn entries(q: &[(&str, &str)]) -> Vec<QueueItem> {
    q.iter().map(|(i, t)| QueueItem { item_id: (*i).into(), track_id: (*t).into() }).collect()
}

/// Exact path: a host with its own entry ids, playing `playing`.
fn exact_host(q: &[(&str, &str)], playing: &str) -> HostSession {
    let mut h = HostSession::new("H".into(), 0);
    h.replace_queue_entries(entries(q)).expect("replace");
    let track = q.iter().find(|(i, _)| *i == playing).map(|(_, t)| (*t).to_owned());
    h.set_playback(Some(playing.into()), track, 0, true, 0);
    h
}

#[test]
fn exact_ids_tell_a_hidden_insert_from_a_removed_one_at_the_cap() {
    // Macroscope: 498 fillers, playing p, ordinary x; Play Next x pushes
    // the ordinary x past the shared cap.
    let fill: Vec<String> = (0..498).map(|n| format!("f{n}")).collect();
    let mut q: Vec<(&str, &str)> = fill.iter().map(|f| (f.as_str(), "f")).collect();
    q.extend([("p", "p"), ("x0", "x")]);
    let mut h = exact_host(&q, "p");
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    let mut with_insert = q.clone();
    with_insert.insert(499, ("n1", "x"));
    h.replace_queue_entries(entries(&with_insert)).expect("replace");
    assert_eq!(h.queue.queue().items.len(), super::super::MAX_QUEUE);
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
    h.run.pending.clear();
    // The host removes the inserted copy: the ordinary x is not a run entry.
    h.replace_queue_entries(entries(&q)).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["z"])), 0);
}

#[test]
fn exact_ids_ignore_other_copies_and_keep_order() {
    let q = [("a", "p"), ("b", "x"), ("c", "x")];
    let mut h = exact_host(&q, "a");
    // Qodo 1: an existing copy of the requested track is never the run.
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    h.replace_queue_entries(entries(&q)).expect("replace");
    assert!(h.run.items.is_empty());
    h.replace_queue_entries(entries(&[("a", "p"), ("n1", "x"), ("b", "x"), ("c", "x")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
    h.replace_queue_entries(entries(&[("a", "p"), ("n1", "x"), ("n2", "y"), ("b", "x"), ("c", "x")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["z"])), 2);
    h.run.pending.clear();
    // Removing the inserted x keeps only y in the run.
    h.replace_queue_entries(entries(&[("a", "p"), ("n2", "y"), ("b", "x"), ("c", "x")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["w"])), 1);
}

#[test]
fn exact_ids_restart_on_another_copy_of_the_playing_track() {
    // Qodo 2: playing another copy of the same track is another entry.
    let q = [("a", "p"), ("b", "p")];
    let mut h = exact_host(&q, "a");
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    h.replace_queue_entries(entries(&[("a", "p"), ("n1", "x"), ("b", "p")])).expect("replace");
    h.set_playback(Some("b".into()), Some("p".into()), 0, true, 0);
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
}

#[test]
fn exact_ids_nothing_playing_and_failed_update() {
    // Qodo 3: nothing playing inserts at the front, in order.
    let mut h = HostSession::new("H".into(), 0);
    h.replace_queue_entries(entries(&[("a", "a")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    // A rejected update changes nothing.
    let bad = h.replace_queue_entries(entries(&[("n1", "x"), ("n1", "a")])).err();
    assert_eq!(bad, Some(QueueError::DuplicateItem("n1".into())));
    h.replace_queue_entries(entries(&[("n1", "x"), ("a", "a")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
}

#[test]
fn direct_queue_ops_invalidate_the_app_queue() {
    let mut h = exact_host(&[("a", "p"), ("b", "x")], "a");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
    h.replace_queue_entries(entries(&[("a", "p"), ("n1", "y"), ("b", "x")])).expect("replace");
    h.queue_op(OpKind::Remove { item_id: "n1".into() }).expect("remove");
    assert_eq!(h.play_next_offset(&ids(&["z"])), 0);
}

#[test]
fn exact_partial_updates_keep_later_requests_pending() {
    let mut h = exact_host(&[("a", "p"), ("b", "q")], "a");
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
    h.replace_queue_entries(entries(&[("a", "p"), ("n1", "x"), ("b", "q")])).expect("replace");
    h.replace_queue_entries(entries(&[("a", "p"), ("n1", "x"), ("n2", "y"), ("b", "q")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["z"])), 2);
}

#[test]
fn moved_away_play_next_does_not_rejoin_the_run() {
    let (mut h, _) = host_with(&["p", "a", "b"], 0);
    let mut q = ids(&["p", "a", "b"]);
    insert_next(&mut h, &mut q, 0, &["x"]);
    h.replace_queue(ids(&["p", "a", "b", "x"])).expect("move away");
    h.replace_queue(ids(&["p", "x", "a", "b"])).expect("move back");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
}

#[test]
fn playing_duplicate_keeps_its_identity() {
    let (mut h, e) = host_with(&["a", "a"], 1);
    let (_, kept) = h.replace_queue(ids(&["a"])).expect("replace");
    assert_eq!(kept, vec![e[1].clone()]);
}

#[test]
fn playing_entry_outweighs_run_tie_breaks() {
    let (mut h, e) = host_with(&["a", "b", "c", "d", "a", "b", "c", "d"], 4);
    h.run.items = e[5..].to_vec();
    let (_, kept) = h.replace_queue(ids(&["a", "b", "c", "d"])).expect("replace");
    assert!(kept.contains(&e[4]));
}

#[test]
fn exact_updates_retire_overflow() {
    let mut h = exact_host(&[("a", "p")], "a");
    h.run.hidden = 10;
    h.replace_queue_entries(entries(&[("a", "p")])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
}

#[test]
fn rejected_fallback_replace_keeps_the_exact_run() {
    let mut h = exact_host(&[("a", "p"), ("b", "q")], "a");
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    h.replace_queue(vec![String::new()]).expect_err("invalid track");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
}

#[test]
fn capped_duplicate_insert_keeps_the_original_id() {
    let mut full: Vec<String> = vec!["p".into(), "x".into()];
    full.extend((0..super::super::MAX_QUEUE - 2).map(|n| format!("o{n}")));
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    let (mut h, _) = host_with(&refs, 0);
    let original = h.queue.queue().items[1].item_id.clone();
    let mut q = full.clone();
    insert_next(&mut h, &mut q, 0, &["x"]);
    let items = &h.queue.queue().items;
    assert_eq!(items[2].item_id, original);
    assert_ne!(items[1].item_id, original);
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
}

#[test]
fn unchanged_capped_refresh_does_not_bind_an_existing_copy() {
    let mut full: Vec<String> = vec!["p".into(), "x".into()];
    full.extend((0..super::super::MAX_QUEUE - 2).map(|n| format!("o{n}")));
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    let (mut h, _) = host_with(&refs, 0);
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    h.replace_queue(full.clone()).expect("unchanged");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
}

#[test]
fn multi_track_play_next_at_the_cap_keeps_order() {
    let mut full: Vec<String> = (0..497).map(|n| format!("f{n}")).collect();
    full.extend(["p", "x", "x"].map(String::from));
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    let (mut h, _) = host_with(&refs, 497);
    let mut q = full.clone();
    insert_next(&mut h, &mut q, 497, &["x", "y"]);
    assert_eq!(h.play_next_offset(&ids(&["z"])), 2);
}

#[test]
fn batch_at_the_cap_shifted_by_earlier_tracks_keeps_order() {
    let mut full: Vec<String> = (0..495).map(|n| format!("f{n}")).collect();
    full.extend(["p", "a", "x", "q", "r"].map(String::from));
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    let (mut h, _) = host_with(&refs, 495);
    let mut q = full.clone();
    insert_next(&mut h, &mut q, 495, &["n", "x", "y"]);
    assert_eq!(h.play_next_offset(&ids(&["z"])), 3);
}

#[test]
fn pending_requests_stay_bounded() {
    let (mut h, _) = host_with(&["p"], 0);
    let n = MAX_APP_QUEUE + 10;
    for k in 0..n {
        assert_eq!(h.play_next_offset(&ids(&["x"])), k);
    }
    assert_eq!(h.run.pending.len(), MAX_APP_QUEUE);
    assert_eq!(h.play_next_offset(&ids(&["y"])), n);
}

#[test]
fn inferring_path_still_works_after_exact_updates() {
    let mut h = exact_host(&[("a", "p"), ("b", "x")], "a");
    let (_, e) = h.replace_queue(ids(&["p", "x"])).expect("replace");
    assert_eq!(e, ids(&["a", "b"]));
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
}

#[test]
fn pending_play_next_is_dropped_without_a_playing_entry() {
    let (mut h, _) = host_with(&["a", "b"], 0);
    h.set_playback(None, None, 0, false, 0);
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    h.replace_queue(ids(&["x", "a", "b"])).expect("replace");
    h.replace_queue(ids(&["a", "b"])).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
}

#[test]
fn failed_replace_keeps_the_pending_play_next() {
    let (mut h, _) = host_with(&["p", "b"], 0);
    let mut q = ids(&["p", "b"]);
    assert_eq!(h.play_next_offset(&ids(&["x"])), 0);
    let failed = h.replace_queue(ids(&["p", "x", ""])).err();
    assert!(failed.is_some());
    q.insert(1, "x".into());
    h.replace_queue(q.clone()).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 1);
}

#[test]
fn play_next_ignores_another_copy_of_a_removed_track() {
    // Qodo 1: [playing, inserted X, existing X] -> remove the inserted X.
    let (mut h, _) = host_with(&["p", "x"], 0);
    let mut q = ids(&["p", "x"]);
    insert_next(&mut h, &mut q, 0, &["x"]);
    assert_eq!(q, ids(&["p", "x", "x"]));
    q.remove(1);
    h.replace_queue(q.clone()).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0, "right after the playing entry, not after the old copy");
    // Removing through a non-refresh op is exact.
    let (mut h, _) = host_with(&["p", "x"], 0);
    let mut q = ids(&["p", "x"]);
    let e = insert_next(&mut h, &mut q, 0, &["x"]);
    h.queue_op(OpKind::Remove { item_id: e[1].clone() }).expect("remove");
    assert_eq!(h.play_next_offset(&ids(&["y"])), 0);
}

#[test]
fn play_next_restarts_on_another_copy_of_the_same_track() {
    // Qodo 2: [a, x, a]: run after the first a, then the second a plays.
    let (mut h, _) = host_with(&["a", "x", "a"], 0);
    let mut q = ids(&["a", "x", "a"]);
    let e = insert_next(&mut h, &mut q, 0, &["n"]);
    assert_eq!(q, ids(&["a", "n", "x", "a"]));
    h.set_playback(Some(e[3].clone()), Some("a".into()), 0, true, S);
    assert_eq!(h.play_next_offset(&ids(&["m"])), 0, "fresh run");
    // A plain refresh does not restart the run (ids survive).
    let (mut h, _) = host_with(&["a", "b"], 0);
    let mut q = ids(&["a", "b"]);
    insert_next(&mut h, &mut q, 0, &["n"]);
    h.replace_queue(q.clone()).expect("replace");
    assert_eq!(h.play_next_offset(&ids(&["m"])), 1);
}

#[test]
fn play_next_keeps_order_when_the_playing_entry_is_unknown() {
    // Qodo 3: nothing playing (or playing entry past the queue cap).
    let mut h = HostSession::new("H".into(), 0);
    h.replace_queue(ids(&["a", "b"])).expect("replace");
    let offs: Vec<usize> = (0..3).map(|i| h.play_next_offset(&ids(&[&i.to_string()]))).collect();
    assert_eq!(offs, vec![0, 1, 2]);
}

#[test]
fn play_next_keeps_the_playing_copy_of_a_repeated_track() {
    let (mut h, _) = host_with(&["a", "b", "a", "c"], 2);
    let mut q = ids(&["a", "b", "a", "c"]);
    h.replace_queue(q.clone()).expect("plain refresh first");
    insert_next(&mut h, &mut q, 2, &["x"]);
    insert_next(&mut h, &mut q, 2, &["y"]);
    assert_eq!(q, ids(&["a", "b", "a", "x", "y", "c"]));
}

#[test]
fn joined_guests_learn_play_next_changes() {
    // Qodo 5: the capability changes after the guest joined.
    let mut w = World::new(0, MS);
    w.host.set_guest_control(true);
    w.join(0);
    assert!(!w.guest.host_supports_play_next());
    let o = w.host.set_play_next(true);
    w.deliver(o, S);
    assert!(w.guest.host_supports_play_next());
    assert!(w.host.set_play_next(true).is_empty(), "no change, no broadcast");
    let o = w.host.set_play_next(false);
    w.deliver(o, 2 * S);
    assert!(!w.guest.host_supports_play_next());
    // Older guests ignore the new message.
    assert_eq!(super::super::proto::decode(br#"{"t":"features","features":["play_next"]}"#).expect("decode"), Msg::Features { features: ids(&["play_next"]) });
}

#[test]
fn play_next_falls_back_to_append() {
    // A host that does not advertise the feature (older host, or an app
    // that has not opted in): the guest sends a plain enqueue.
    let mut w = World::new(0, MS);
    w.host.set_guest_control(true);
    w.join(0);
    assert!(!w.guest.host_supports_play_next());
    let m = w.guest.play_next(ids(&["1"]), S).expect("sent");
    assert_eq!(m, Msg::Command { cmd: GuestCommand::Enqueue { track_ids: ids(&["1"]) }, next: false });
    // And a host app that has not opted in never sees `next`.
    w.host.on_message("g", Msg::Command { cmd: GuestCommand::Enqueue { track_ids: ids(&["1"]) }, next: true }, 2 * S);
    w.host.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: true }, 3 * S);
    assert!(w.host.take_commands().iter().all(|c| !c.next));
}

#[test]
fn late_joiner_learns_permission_from_welcome() {
    let mut w = World::new(0, MS);
    w.host.set_guest_control(true);
    w.join(0);
    assert!(w.guest.guest_control());
    assert!(w.events.contains(&GuestEvent::ControlChanged(true)));
}

#[test]
fn queue_edits_reach_the_host_for_shared_entries_only() {
    let mut w = World::new(0, MS);
    w.host.set_guest_control(true);
    let (out, entry) = w.host.replace_queue(ids(&["1", "2", "3"])).expect("replace");
    w.deliver(out, 0);
    let out = w.host.set_playback(Some(entry[0].clone()), Some("1".into()), 0, true, 0);
    w.deliver(out, 0);
    w.join(0);
    assert!(w.guest.host_supports_queue_edit());
    let edits = [
        GuestCommand::Move { item_id: entry[2].clone(), after: Some(entry[0].clone()) },
        GuestCommand::Move { item_id: entry[1].clone(), after: None },
        GuestCommand::Remove { item_id: entry[2].clone() },
        // The playing entry stays put, and unknown entries are stale.
        GuestCommand::Remove { item_id: entry[0].clone() },
        GuestCommand::Move { item_id: entry[0].clone(), after: Some(entry[2].clone()) },
        GuestCommand::Move { item_id: entry[1].clone(), after: Some("gone".into()) },
        GuestCommand::Remove { item_id: "gone".into() },
    ];
    for (i, cmd) in edits.iter().enumerate() {
        // Within the guest's command budget and before the host goes quiet.
        let t = i as i64 * CMD_WINDOW_NS / 4;
        let m = w.guest.command(cmd.clone(), t).expect("sent").expect("not held");
        w.send_guest(vec![m], t);
    }
    let got: Vec<GuestCommand> = w.host.take_commands().into_iter().map(|c| c.cmd).collect();
    assert_eq!(got, edits[..3]);
    // An older host's Welcome has no features: the guest hides queue edits.
    w.guest.on_message(Msg::Features { features: vec![] }, 100 * S);
    assert!(!w.guest.host_supports_queue_edit());
}

#[test]
fn a_guest_moved_entry_keeps_its_id() {
    let mut w = World::new(0, MS);
    w.host.set_guest_control(true);
    let (out, entry) = w.host.replace_queue(ids(&["1", "2", "3", "4"])).expect("replace");
    w.deliver(out, 0);
    let out = w.host.set_playback(Some(entry[0].clone()), Some("1".into()), 0, true, 0);
    w.deliver(out, 0);
    w.join(0);
    let first = GuestCommand::Move { item_id: entry[1].clone(), after: Some(entry[3].clone()) };
    w.host.on_message("g", Msg::Command { cmd: first.clone(), next: false }, S);
    assert_eq!(w.host.take_commands().len(), 1);
    // The app applies it and republishes; the update has not reached the guest.
    let (_, moved) = w.host.replace_queue_after_edit(ids(&["1", "3", "4", "2"]), &first).expect("replace");
    assert_eq!(moved, [entry[0].clone(), entry[2].clone(), entry[3].clone(), entry[1].clone()]);
    let again = GuestCommand::Move { item_id: entry[1].clone(), after: Some(entry[0].clone()) };
    w.host.on_message("g", Msg::Command { cmd: again.clone(), next: false }, S + MS);
    assert_eq!(w.host.take_commands().into_iter().map(|c| c.cmd).collect::<Vec<_>>(), [again]);
}

/// Host playing the first of `q` with guest control on: the entry ids.
fn editable_host(q: &[&str]) -> (HostSession, Vec<String>) {
    let (mut h, e) = host_with(q, 0);
    let secret = h.secret.clone();
    h.on_message("g", Msg::Hello { proto: PROTO_VERSION, secret, name: "G".into(), reports_ready: false }, 0);
    h.set_guest_control(true);
    (h, e)
}

/// The app applied guest `cmd` and republished `q`: the new entry ids.
fn applied(h: &mut HostSession, cmd: GuestCommand, q: &[&str], t: i64) -> Vec<String> {
    h.on_message("g", Msg::Command { cmd, next: false }, t);
    let edit = h.take_commands().pop().expect("accepted queue edit");
    h.replace_queue_after_edit(ids(q), &edit.cmd).expect("replace").1
}

#[test]
fn applied_guest_edits_keep_every_id() {
    // A move back past its neighbour keeps the neighbour's id too.
    let (mut h, e) = editable_host(&["1", "2", "3", "4"]);
    let got = applied(&mut h, GuestCommand::Move { item_id: e[2].clone(), after: None }, &["1", "3", "2", "4"], S);
    assert_eq!(got, [&e[0], &e[2], &e[1], &e[3]].map(String::clone));
    let got = applied(&mut h, GuestCommand::Remove { item_id: e[1].clone() }, &["1", "3", "4"], S + MS);
    assert_eq!(got, [&e[0], &e[2], &e[3]].map(String::clone));

    let (mut h, e) = editable_host(&["1", "2", "2", "3"]);
    let got = applied(&mut h, GuestCommand::Move { item_id: e[1].clone(), after: Some(e[2].clone()) }, &["1", "2", "2", "3"], S);
    assert_eq!(got, [&e[0], &e[2], &e[1], &e[3]].map(String::clone));
    let got = applied(&mut h, GuestCommand::Remove { item_id: e[2].clone() }, &["1", "2", "3"], S + MS);
    assert_eq!(got, [&e[0], &e[1], &e[3]].map(String::clone));
}

#[test]
fn guest_removal_keeps_visible_duplicates_when_the_queue_uncovers_a_track() {
    use crate::live::MAX_QUEUE;

    let (mut h, entries) = editable_host(&["1"; MAX_QUEUE]);
    let mut tracks = vec!["1"; MAX_QUEUE - 1];
    tracks.push("2");
    let published = applied(&mut h, GuestCommand::Remove { item_id: entries[1].clone() }, &tracks, S);
    assert_eq!(published[0], entries[0]);
    assert_eq!(&published[1..MAX_QUEUE - 1], &entries[2..]);
    assert!(!entries.contains(&published[MAX_QUEUE - 1]));
}

#[test]
fn malformed_commands_rejected() {
    let mut h = HostSession::new("H".into(), 0);
    let secret = h.secret.clone();
    h.on_message("g", Msg::Hello { proto: PROTO_VERSION, secret, name: "G".into(), reports_ready: false }, 0);
    h.set_guest_control(true);
    let bad = [
        GuestCommand::Unknown,
        GuestCommand::Enqueue { track_ids: vec![] },
        GuestCommand::Enqueue { track_ids: vec!["12a".into()] },
        GuestCommand::Enqueue { track_ids: vec!["\"\n".into()] },
        GuestCommand::Enqueue { track_ids: vec!["1".repeat(MAX_TRACK_ID_LEN + 1)] },
        GuestCommand::Enqueue { track_ids: vec!["1".into(); MAX_ENQUEUE + 1] },
        GuestCommand::Seek { position_ms: -1 },
        GuestCommand::Seek { position_ms: MAX_SEEK_MS + 1 },
        GuestCommand::Move { item_id: String::new(), after: None },
        GuestCommand::Move { item_id: "a".into(), after: Some("a".into()) },
        GuestCommand::Move { item_id: "a".into(), after: Some("\"\n".into()) },
        GuestCommand::Remove { item_id: "x".repeat(41) },
    ];
    for (i, c) in bad.into_iter().enumerate() {
        h.on_message("g", Msg::Command { cmd: c, next: false }, i as i64 * CMD_WINDOW_NS);
    }
    assert!(h.take_commands().is_empty());
    // Strangers cannot send commands at all.
    h.on_message("x", Msg::Command { cmd: GuestCommand::Play, next: false }, 100 * S);
    assert!(h.take_commands().is_empty());
    h.on_message("g", Msg::Command { cmd: GuestCommand::Enqueue { track_ids: vec!["1".into(); MAX_ENQUEUE] }, next: false }, 100 * S);
    assert_eq!(h.take_commands().len(), 1);
}

#[test]
fn rejoining_does_not_refill_the_budget() {
    let mut h = HostSession::new("H".into(), 0);
    let secret = h.secret.clone();
    let hello = |s: &str| Msg::Hello { proto: PROTO_VERSION, secret: s.into(), name: "G".into(), reports_ready: false };
    h.on_message("g", hello(&secret), 0);
    h.set_guest_control(true);
    for i in 0..CMD_BURST as i64 {
        h.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: false }, S + i * MS);
    }
    h.on_message("g", Msg::Bye, S + 10 * MS);
    h.on_message("g", hello(&secret), S + RESYNC_MIN_NS + 20 * MS);
    h.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: false }, S + RESYNC_MIN_NS + 30 * MS);
    h.peer_disconnected("g");
    h.on_message("g", hello(&secret), S + 2 * RESYNC_MIN_NS + 40 * MS);
    h.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: false }, S + 2 * RESYNC_MIN_NS + 50 * MS);
    assert_eq!(h.take_commands().len(), CMD_BURST);
}

#[test]
fn guest_limits_its_own_commands() {
    let mut w = World::new(0, MS);
    w.host.set_guest_control(true);
    w.join(0);
    let sent = (0..100).filter(|i| w.guest.command(GuestCommand::Next, S + i * MS).is_ok()).count();
    assert_eq!(sent, CMD_BURST);
    assert!(w.guest.command(GuestCommand::Next, S + CMD_WINDOW_NS).is_ok());
}

fn seeks_sent(w: &mut World, t: i64) -> Vec<i64> {
    let (out, _) = w.guest.tick(t);
    let seeks = out.iter().filter_map(|m| match m {
        Msg::Command { cmd: GuestCommand::Seek { position_ms }, .. } => Some(*position_ms),
        _ => None,
    });
    let seeks = seeks.collect();
    w.send_guest(out, t);
    seeks
}

#[test]
fn scrub_burst_costs_one_command() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(0);
    let _ = w.host.take_commands();
    // A system scrubber fires a burst of seeks in the same millisecond.
    for p in [5_000, 4_000, 3_000, 2_000, 1_000, 0] {
        assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: p }, S), Ok(None));
    }
    assert!(seeks_sent(&mut w, S + SEEK_SETTLE_NS - MS).is_empty(), "held while seeking may continue");
    assert_eq!(seeks_sent(&mut w, S + SEEK_SETTLE_NS), vec![0], "only the latest position goes out");
    assert!(seeks_sent(&mut w, S + 2 * SEEK_SETTLE_NS).is_empty());
    let cmds = w.host.take_commands();
    assert_eq!(cmds.iter().map(|c| c.cmd.clone()).collect::<Vec<_>>(), vec![GuestCommand::Seek { position_ms: 0 }]);
    // The rest of the budget is left for other commands.
    let left = (0..CMD_BURST).filter(|_| w.guest.command(GuestCommand::Next, S + SEEK_SETTLE_NS + MS).is_ok()).count();
    assert_eq!(left, CMD_BURST - 1);
}

#[test]
fn continuous_seeking_is_sent_once_per_hold() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(0);
    let mut sent = Vec::new();
    let mut t = S;
    while t < S + 3 * SEEK_MAX_HOLD_NS {
        assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: t / MS }, t), Ok(None));
        sent.extend(seeks_sent(&mut w, t));
        t += 50 * MS;
    }
    assert_eq!(sent, vec![2_000, 3_050], "one per hold while the finger moves");
    // Letting go sends where it stopped.
    assert_eq!(seeks_sent(&mut w, t + SEEK_SETTLE_NS), vec![(t - 50 * MS) / MS]);
}

#[test]
fn seek_over_budget_waits_for_room_instead_of_failing() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(0);
    for i in 0..CMD_BURST as i64 {
        assert!(w.guest.command(GuestCommand::Next, S + i * MS).is_ok());
    }
    assert_eq!(w.guest.command(GuestCommand::Next, S + 10 * MS), Err(Refusal::Busy));
    // The seek is accepted and sent once the budget has room.
    assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: 7_000 }, S + 10 * MS), Ok(None));
    assert!(seeks_sent(&mut w, S + SEEK_MAX_HOLD_NS).is_empty());
    assert_eq!(seeks_sent(&mut w, S + CMD_WINDOW_NS), vec![7_000]);
}

#[test]
fn held_seek_is_dropped_by_a_reconnect() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(0);
    assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: 7_000 }, S), Ok(None));
    let msgs = w.guest.on_reconnect(S + MS);
    w.send_guest(msgs, S + MS);
    assert!(seeks_sent(&mut w, S + SEEK_MAX_HOLD_NS).is_empty());
}

#[test]
fn held_seek_never_lands_on_another_song() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(0);
    let o = w.host.set_playback(Some("i1".into()), Some("1".into()), 0, true, S);
    w.deliver(o, S);
    // Next right after scrubbing: the position belonged to the old song.
    assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: 120_000 }, S + MS), Ok(None));
    assert!(w.guest.command(GuestCommand::Next, S + 2 * MS).is_ok());
    assert!(seeks_sent(&mut w, S + SEEK_MAX_HOLD_NS).is_empty());
    // The song changes under a held seek (host skip, natural end).
    let t = S + 2 * SEEK_MAX_HOLD_NS;
    assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: 60_000 }, t), Ok(None));
    let o = w.host.set_playback(Some("i2".into()), Some("2".into()), 0, true, t + MS);
    w.deliver(o, t + MS);
    assert!(seeks_sent(&mut w, t + SEEK_MAX_HOLD_NS).is_empty());
    // Another entry of the same song starts (queued twice).
    let t = t + 2 * SEEK_MAX_HOLD_NS;
    assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: 90_000 }, t), Ok(None));
    let o = w.host.set_playback(Some("i3".into()), Some("2".into()), 0, true, t + MS);
    w.deliver(o, t + MS);
    assert!(seeks_sent(&mut w, t + SEEK_MAX_HOLD_NS).is_empty());
    // Same entry: still sent.
    let t = t + 2 * SEEK_MAX_HOLD_NS;
    assert_eq!(w.guest.command(GuestCommand::Seek { position_ms: 30_000 }, t), Ok(None));
    assert_eq!(seeks_sent(&mut w, t + SEEK_SETTLE_NS), vec![30_000]);
}

#[test]
fn refusals_say_why() {
    let mut w = World::new(0, MS);
    assert_eq!(w.guest.command(GuestCommand::Play, 0), Err(Refusal::Unreachable), "not joined yet");
    w.join(0);
    assert_eq!(w.guest.command(GuestCommand::Play, S), Err(Refusal::NotAllowed));
    let o = w.host.set_guest_control(true);
    w.deliver(o, S);
    assert_eq!(w.guest.command(GuestCommand::Enqueue { track_ids: vec!["x".into()] }, S), Err(Refusal::Invalid));
    for i in 0..CMD_BURST as i64 {
        assert!(w.guest.command(GuestCommand::Play, S + i * MS).is_ok());
    }
    assert_eq!(w.guest.command(GuestCommand::Play, S + 10 * MS), Err(Refusal::Busy), "over budget, not unreachable");
    assert_eq!(w.guest.play_next(vec!["1".into()], S + 10 * MS), Err(Refusal::Busy));
    assert_eq!(w.guest.command(GuestCommand::Play, S + CMD_WINDOW_NS), Ok(Some(Msg::Command { cmd: GuestCommand::Play, next: false })));
}

#[test]
fn command_flood_is_rate_limited() {
    let mut h = HostSession::new("H".into(), 0);
    let secret = h.secret.clone();
    h.on_message("g", Msg::Hello { proto: PROTO_VERSION, secret, name: "G".into(), reports_ready: false }, 0);
    h.set_guest_control(true);
    for i in 0..1_000 {
        h.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: false }, S + i * MS);
    }
    assert_eq!(h.take_commands().len(), CMD_BURST);
    h.on_message("g", Msg::Command { cmd: GuestCommand::Next, next: false }, S + CMD_WINDOW_NS);
    assert_eq!(h.take_commands().len(), 1, "budget refills");
    // Even when the app never drains, pending commands stay bounded.
    for i in 0..1_000 {
        h.on_message("g", Msg::Command { cmd: GuestCommand::Play, next: false }, 10 * S + i * CMD_WINDOW_NS);
    }
    assert_eq!(h.take_commands().len(), MAX_PENDING_CMDS);
}

#[test]
fn paused_target_is_fixed_and_no_correction() {
    let mut w = World::new(0, MS);
    w.join(0);
    for i in 1..12 {
        w.guest_tick(i * 200 * MS);
    }
    let o = w.host.set_playback(Some("i".into()), None, 42_000, false, 3 * S);
    w.deliver(o, 3 * S);
    assert_eq!(w.guest.target(60 * S, 300).unwrap().position_ms, 42_000);
    assert_eq!(w.guest.correction(60 * S, 0, 0), Correction::None);
}

/// Joined guest following "i"/"t" from host 0 ms at host 3 s, with the
/// local clock 7 s behind the host. Returns local time for host time `h`.
fn following(item: &str) -> (World, impl Fn(i64) -> i64) {
    let mut w = World::new(7 * S, 10 * MS);
    w.join(0);
    for i in 1..12 {
        w.guest_tick(i * 200 * MS);
    }
    let o = w.host.set_playback(Some(item.into()), Some("t".into()), 0, true, 3 * S);
    w.deliver(o, 3 * S);
    (w, |h| h - 7 * S)
}

#[test]
fn host_seek_on_same_track_is_followed_despite_cooldown() {
    use crate::live::drift::SETTLE_NS;
    let (mut w, local) = following("i");
    assert_eq!(w.guest.correction(local(13 * S), 0, 0), Correction::None); // settle starts
    let t = local(13 * S) + SETTLE_NS; // host at 15_000
    assert_eq!(w.guest.correction(t, 0, 0), Correction::Seek(15_000));
    // One second later the host seeks to 100 s on the same entry.
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 100_000, true, 19 * S);
    w.deliver(o, 19 * S);
    assert_eq!(w.guest.correction(local(19 * S), 0, 16_000), Correction::Seek(100_000));
}

#[test]
fn same_song_next_entry_is_followed_at_once() {
    let (mut w, local) = following("i");
    // Host moves early to another entry of the same song, from 0.
    let o = w.host.set_playback(Some("j".into()), Some("t".into()), 0, true, 60 * S);
    w.deliver(o, 60 * S);
    // The guest still plays the old entry at 57 s: seek now, no settle.
    assert_eq!(w.guest.correction(local(60 * S), 0, 57_000), Correction::Seek(0));
}

#[test]
fn hosts_advertise_seek() {
    let mut w = World::new(0, 10 * MS);
    w.join(0);
    assert!(w.guest.host_supports_seek());
    // An older host's Welcome has no features: seeking is unsupported.
    w.guest.on_message(Msg::Features { features: vec![] }, S);
    assert!(!w.guest.host_supports_seek());
}

#[test]
fn small_host_seek_is_followed_at_once() {
    let (mut w, local) = following("i");
    assert_eq!(w.guest.correction(local(13 * S), 0, 10_000), Correction::None); // settle starts
    // Host seeks 2 s ahead (below the drift tolerance) inside the settle
    // window: the guest follows right away instead of waiting.
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 13_000, true, 14 * S);
    w.deliver(o, 14 * S);
    assert_eq!(w.guest.correction(local(14 * S), 0, 11_000), Correction::Seek(13_000));
}

#[test]
fn resume_away_from_the_paused_position_is_followed_at_once() {
    let (mut w, local) = following("i");
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 200_000, false, 5 * S);
    w.deliver(o, 5 * S);
    // The guest parked at 200 s; the host starts playing from 0.
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 0, true, 6 * S);
    w.deliver(o, 6 * S);
    assert_eq!(w.guest.correction(local(6 * S + 250 * MS), 0, 200_250), Correction::Seek(250));
}

#[test]
fn resume_at_the_paused_position_settles_as_usual() {
    let (mut w, local) = following("i");
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 20_000, false, 5 * S);
    w.deliver(o, 5 * S);
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 20_000, true, 9 * S);
    w.deliver(o, 9 * S);
    // A guest that is still buffering reports a fake error: no seek.
    assert_eq!(w.guest.correction(local(10 * S), 0, 16_000), Correction::None);
}

#[test]
fn extreme_anchor_positions_do_not_panic() {
    let (mut w, local) = following("i");
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), i64::MIN, true, 3 * S + 1);
    w.deliver(o, 3 * S + 1);
    let _ = w.guest.correction(local(4 * S), 0, i64::MAX);
}

#[test]
fn anchors_without_track_id_keep_drift_state() {
    use crate::live::drift::SETTLE_NS;
    let mut w = World::new(7 * S, 10 * MS);
    w.join(0);
    for i in 1..12 {
        w.guest_tick(i * 200 * MS);
    }
    let o = w.host.set_playback(Some("i".into()), None, 0, true, 3 * S);
    w.deliver(o, 3 * S);
    assert_eq!(w.guest.correction(3 * S - 7 * S, 0, 0), Correction::None); // settle starts
    for h in 4..9 {
        let o = w.host.set_playback(Some("i".into()), None, (h - 3) * 1_000, true, h * S);
        w.deliver(o, h * S);
    }
    let t = 3 * S - 7 * S + SETTLE_NS; // host at 5_000
    assert_eq!(w.guest.correction(t, 0, 0), Correction::Seek(5_000));
}

#[test]
fn regenerated_entry_id_without_jump_keeps_settling() {
    let (mut w, local) = following("i");
    assert_eq!(w.guest.correction(local(13 * S), 0, 0), Correction::None); // settle starts
    // Queue edit: same song, new entry id, normal progress.
    let o = w.host.set_playback(Some("k".into()), Some("t".into()), 11_000, true, 14 * S);
    w.deliver(o, 14 * S);
    assert_eq!(w.guest.correction(local(15 * S), 0, 0), Correction::None);
}

#[test]
fn regular_anchor_is_not_a_host_jump() {
    let (mut w, local) = following("i");
    assert_eq!(w.guest.correction(local(13 * S), 0, 0), Correction::None); // settle starts
    // Periodic anchor with normal progress: settle still applies.
    let o = w.host.set_playback(Some("i".into()), Some("t".into()), 11_100, true, 14 * S);
    w.deliver(o, 14 * S);
    assert_eq!(w.guest.correction(local(15 * S), 0, 0), Correction::None);
}

#[test]
fn drift_correction_uses_host_time() {
    use crate::live::drift::SETTLE_NS;
    let mut w = World::new(7 * S, 10 * MS);
    w.join(0);
    for i in 1..12 {
        w.guest_tick(i * 200 * MS);
    }
    let o = w.host.set_playback(Some("i".into()), None, 0, true, 3 * S);
    w.deliver(o, 3 * S);
    let local = 13 * S - 7 * S; // host time 13 s => host at 10_000 ms
    // The first measurement opens the settle window: nothing until it ends.
    assert_eq!(w.guest.correction(local, 0, 5_000), Correction::None);
    let later = local + SETTLE_NS; // host at 15_000 ms
    assert_eq!(w.guest.correction(later, 0, 14_900), Correction::None, "small error, never a rate change");
    assert_eq!(w.guest.correction(later, 0, 12_000), Correction::None, "within tolerance");
    assert_eq!(w.guest.correction(later + 10 * MS, 0, 5_000), Correction::Seek(15_010));
}

#[test]
fn worst_case_welcome_and_snapshot_fit_frame() {
    use crate::live::queue::MAX_ID_LEN;
    use crate::live::MAX_QUEUE;
    let mut h = HostSession::new("\u{0}".repeat(500), 0);
    let items: Vec<QueueItem> = (0..MAX_QUEUE)
        .map(|i| QueueItem { item_id: format!("{i:0>MAX_ID_LEN$}"), track_id: "9".repeat(MAX_ID_LEN) })
        .collect();
    h.queue_op(OpKind::Replace { items }).unwrap();
    h.set_playback(Some("x".repeat(MAX_ID_LEN)), Some("y".repeat(MAX_ID_LEN)), i64::MAX, true, 0);
    let w = h.on_message("p", Msg::Hello { proto: PROTO_VERSION, secret: h.secret.clone(), name: "g".into(), reports_ready: false }, 0);
    assert!(matches!(&w[0].msg, Msg::Welcome { .. }));
    crate::live::proto::encode(&w[0].msg).unwrap();
    for o in &h.on_message("p", Msg::Resync { have: 0 }, 0) {
        crate::live::proto::encode(&o.msg).unwrap();
    }
    // Oversized or escaping ids are rejected on ingest.
    let bad = vec![QueueItem { item_id: "a".repeat(MAX_ID_LEN + 1), track_id: "t".into() }];
    assert_eq!(h.queue_op(OpKind::Replace { items: bad }), Err(QueueError::InvalidItem));
    let bad = vec![QueueItem { item_id: "a\"b".into(), track_id: "t".into() }];
    assert_eq!(h.queue_op(OpKind::Replace { items: bad }), Err(QueueError::InvalidItem));
}

#[test]
fn rate_limited_reconnecting_hello_retries_and_joins() {
    let mut h = HostSession::new("Host".into(), 0);
    let mut g = GuestSession::new(h.secret.clone(), "Guest".into(), 0);
    // First connection's Hello reached the host, but its Welcome was lost.
    let w1 = h.on_message("g", g.hello(), 0);
    assert!(matches!(w1.as_slice(), [Out { msg: Msg::Welcome { .. }, .. }]));
    assert_eq!(*g.phase(), GuestPhase::Joining);

    // Guest reconnects within RESYNC_MIN_NS while the old connection is still open:
    // host drops the Hello silently.
    let t_reconn = 100 * MS;
    let msgs = g.on_reconnect(t_reconn);
    for m in msgs {
        assert!(h.on_message("g", m, t_reconn).is_empty(), "rate-limited Hello is dropped");
    }
    assert_eq!(*g.phase(), GuestPhase::Joining);

    // Even if heartbeats arrive while Joining, they are ignored and do not prevent retry.
    let (out, ev) = g.on_message(Msg::Heartbeat { host_mono_ns: t_reconn + 200 * MS }, t_reconn + 200 * MS);
    assert!(out.is_empty() && ev.is_empty());

    // No retry before HELLO_RETRY_NS.
    let (out, ev) = g.tick(t_reconn + HELLO_RETRY_NS - MS);
    assert!(out.is_empty() && ev.is_empty());

    // At HELLO_RETRY_NS (> RESYNC_MIN_NS) the guest retries Hello and gets welcomed.
    let (mut out, ev) = g.tick(t_reconn + HELLO_RETRY_NS);
    assert!(ev.is_empty());
    assert_eq!(out.len(), 1);
    let retry = out.pop().expect("retry hello");
    assert!(matches!(retry, Msg::Hello { .. }));

    let mut replies = h.on_message("g", retry, t_reconn + HELLO_RETRY_NS);
    assert_eq!(replies.len(), 1);
    let welcome = replies.pop().expect("welcome").msg;
    assert!(matches!(welcome, Msg::Welcome { .. }));

    let (_, ev) = g.on_message(welcome, t_reconn + HELLO_RETRY_NS + MS);
    assert_eq!(*g.phase(), GuestPhase::Joined);
    assert!(matches!(ev.first(), Some(GuestEvent::Joined { host_name }) if host_name == "Host"));

    // After Welcome, normal ping burst begins on the next tick.
    let (out, _) = g.tick(t_reconn + HELLO_RETRY_NS + 2 * MS);
    assert!(out.iter().any(|m| matches!(m, Msg::Ping { .. })), "{out:?}");
}

#[test]
fn pre_join_heartbeats_do_not_prevent_host_timeout() {
    let mut g = GuestSession::new("sec".into(), "Guest".into(), 0);
    let mut retries = 0;
    let mut t = 0;
    while t < JOIN_TIMEOUT_NS {
        t += 500 * MS;
        if t % HEARTBEAT_NS == 0 {
            let (out, ev) = g.on_message(Msg::Heartbeat { host_mono_ns: t }, t);
            assert!(out.is_empty() && ev.is_empty());
        }
        let (out, ev) = g.tick(t);
        assert!(ev.is_empty(), "must not time out before JOIN_TIMEOUT_NS at {t}");
        retries += out.iter().filter(|m| matches!(m, Msg::Hello { .. })).count();
    }
    assert!(retries > 0, "guest retried Hello while Joining");
    assert_eq!(*g.phase(), GuestPhase::Joining);

    // One more tick past JOIN_TIMEOUT_NS ends cleanly despite the heartbeats.
    let (out, ev) = g.tick(JOIN_TIMEOUT_NS + MS);
    assert!(out.is_empty());
    assert_eq!(ev, vec![GuestEvent::Ended(EndReason::Unreachable)], "never joined, so nothing was lost");
    assert_eq!(*g.phase(), GuestPhase::Ended(EndReason::Unreachable));
    assert!(g.tick(JOIN_TIMEOUT_NS + 2 * HELLO_RETRY_NS).0.is_empty());
}

#[test]
fn joined_guest_rate_limited_reconnect_retries_hello_without_burning_ping_burst() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(2) }).expect("replace");
    w.join(10 * S);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    w.events.clear();

    // Guest reconnects within RESYNC_MIN_NS while the old connection is still in host.guests.
    let t_reconn = 10 * S + 100 * MS;
    let msgs = w.guest.on_reconnect(t_reconn);
    for m in msgs {
        assert!(w.host.on_message("g", m, t_reconn).is_empty(), "rate-limited");
    }

    // Before HELLO_RETRY_NS, ticks neither retry Hello nor burn the ping burst.
    for i in 1..=6 {
        let (out, ev) = w.guest.tick(t_reconn + i * BURST_INTERVAL_NS);
        assert!(out.is_empty() && ev.is_empty(), "unexpected output before Welcome: {out:?}");
    }
    // Stray heartbeats do not prevent timeout or clear the retry wait.
    let (out, ev) = w.guest.on_message(Msg::Heartbeat { host_mono_ns: t_reconn + 500 * MS }, t_reconn + 500 * MS);
    assert!(out.is_empty() && ev.is_empty());

    // At HELLO_RETRY_NS, Hello is retried, host sends Welcome, Joined is emitted to exit Reconnecting, and ping burst runs.
    w.guest_tick(t_reconn + HELLO_RETRY_NS);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    assert!(matches!(w.events.first(), Some(GuestEvent::Joined { host_name }) if host_name == "Host"));

    for i in 1..=BURST_PINGS as i64 {
        w.guest_tick(t_reconn + HELLO_RETRY_NS + i * BURST_INTERVAL_NS);
    }
    assert!(w.guest.clock().offset().is_some(), "full ping burst recalibrated the clock");
}

#[test]
fn bye_and_immediate_hello_is_rate_limited() {
    let mut h = HostSession::new("Host".into(), 0);
    let hello = Msg::Hello { proto: PROTO_VERSION, secret: h.secret.clone(), name: "G".into(), reports_ready: false };
    let first = h.on_message("g", hello.clone(), S);
    assert!(matches!(first.as_slice(), [Out { msg: Msg::Welcome { .. }, .. }]));

    // Bye followed immediately by Hello within RESYNC_MIN_NS must not produce another snapshot.
    h.on_message("g", Msg::Bye, S + 10 * MS);
    assert!(h.on_message("g", hello.clone(), S + 20 * MS).is_empty());

    // Once RESYNC_MIN_NS passes, Hello is welcomed again.
    let after = h.on_message("g", hello, S + RESYNC_MIN_NS);
    assert!(matches!(after.as_slice(), [Out { msg: Msg::Welcome { .. }, .. }]));
}

#[test]
fn reconnect_welcome_emits_joined_once() {
    let mut w = World::new(0, MS);
    w.join(S);
    w.events.clear();

    let msgs = w.guest.on_reconnect(2 * S);
    w.send_guest(msgs, 2 * S);
    assert_eq!(w.events.iter().filter(|e| matches!(e, GuestEvent::Joined { .. })).count(), 1);

    // An unsolicited duplicate Welcome while already Joined does not emit Joined again.
    w.events.clear();
    let dup = w.host.on_message("g", w.guest.hello(), 4 * S);
    w.deliver(dup, 4 * S);
    assert!(!w.events.iter().any(|e| matches!(e, GuestEvent::Joined { .. })));
}

#[test]
fn ops_batch_with_trailing_duplicate_preserves_remaining_gap() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(1) }).expect("v1");
    w.join(S);
    assert_eq!(w.guest.queue_items().len(), 1);

    // Produce versions 2, 3, 4, 5 on the host.
    let op2 = match &w.host.queue_op(OpKind::Insert { after: Some("i0".into()), items: vec![QueueItem { item_id: "i2".into(), track_id: "t2".into() }] }).expect("v2")[0].msg {
        Msg::Op(op) => op.clone(),
        other => panic!("expected op, got {other:?}"),
    };
    let op3 = match &w.host.queue_op(OpKind::Insert { after: Some("i2".into()), items: vec![QueueItem { item_id: "i3".into(), track_id: "t3".into() }] }).expect("v3")[0].msg {
        Msg::Op(op) => op.clone(),
        other => panic!("expected op, got {other:?}"),
    };
    let _op4 = w.host.queue_op(OpKind::Insert { after: Some("i3".into()), items: vec![QueueItem { item_id: "i4".into(), track_id: "t4".into() }] }).expect("v4");
    let op5 = match &w.host.queue_op(OpKind::Insert { after: Some("i4".into()), items: vec![QueueItem { item_id: "i5".into(), track_id: "t5".into() }] }).expect("v5")[0].msg {
        Msg::Op(op) => op.clone(),
        other => panic!("expected op, got {other:?}"),
    };

    // Buffer 3 and 5 with 2 and 4 missing.
    let _ = w.guest.on_message(Msg::Op(op3.clone()), 2 * S);
    let _ = w.guest.on_message(Msg::Op(op5), 2 * S + MS);

    // Receive Ops [2, 3]: op2 applies 2 and drains 3 (returning Gap because 5 is still buffered);
    // trailing duplicate op3 returns Ignored, which must NOT clear the gap for missing version 4.
    let (_, ev) = w.guest.on_message(Msg::Ops { ops: vec![op2, op3] }, 3 * S);
    assert!(ev.contains(&GuestEvent::QueueChanged));
    assert_eq!(w.guest.queue_items().len(), 3);

    // After GAP_TIMEOUT_NS the guest must still request Resync { have: 3 } for missing version 4.
    let (out, _) = w.guest.tick(3 * S + GAP_TIMEOUT_NS + MS);
    assert!(out.contains(&Msg::Resync { have: 3 }), "expected resync for remaining gap, got {out:?}");
}

#[test]
fn repeated_reconnects_without_host_reply_still_time_out() {
    let mut w = World::new(0, MS);
    w.join(0);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);

    // Repeatedly opening broken streams without receiving Welcome must not
    // push out the silence deadline forever.
    let mut t = 0;
    while t + 5 * S <= GUEST_RETRY_NS {
        t += 5 * S;
        let msgs = w.guest.on_reconnect(t);
        assert!(!msgs.is_empty());
        assert!(w.guest.check_timeout(t).is_empty());
    }
    let ev = w.guest.check_timeout(GUEST_RETRY_NS + 10 * MS);
    assert_eq!(ev, vec![GuestEvent::Ended(EndReason::HostLost)]);
    assert_eq!(*w.guest.phase(), GuestPhase::Ended(EndReason::HostLost));
}

#[test]
fn joined_session_survives_tunnel_and_recovers() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(2) }).expect("replace");
    w.join(0);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);

    // 60 s dead zone (well beyond JOIN_TIMEOUT_NS, inside HOST_TIMEOUT_NS).
    assert!(w.guest.check_timeout(60 * S).is_empty());
    let msgs = w.guest.on_reconnect(60 * S);
    w.send_guest(msgs, 60 * S);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    assert!(w.guest.check_timeout(60 * S + HOST_TIMEOUT_NS - S).is_empty());
}

#[test]
fn check_timeout_does_not_consume_hello_retry_timer() {
    let mut g = GuestSession::new("sec".into(), "Guest".into(), 0);
    g.mark_hello_sent(S);
    // Polling check_timeout past HELLO_RETRY_NS while dialing must not advance hello_sent_ns.
    assert!(g.check_timeout(S + HELLO_RETRY_NS).is_empty());
    let (out, ev) = g.tick(S + HELLO_RETRY_NS);
    assert!(ev.is_empty());
    assert!(out.iter().any(|m| matches!(m, Msg::Hello { .. })), "expected Hello retry, got {out:?}");
    assert_eq!(g.check_timeout(JOIN_TIMEOUT_NS + MS), vec![GuestEvent::Ended(EndReason::Unreachable)]);
}

#[test]
fn clock_jump_mid_session_recalibrates_fast_and_notifies() {
    let mut w = World::new(0, 10 * MS);
    w.host.set_playback(Some("i0".into()), Some("t0".into()), 5_000, true, 100 * S);
    w.join(100 * S);
    let mut t = 100 * S;
    for _ in 0..=BURST_PINGS {
        t += BURST_INTERVAL_NS;
        w.guest_tick(t);
    }
    assert!(w.guest.clock().offset().is_some(), "calibrated initially");

    // Simulate a 1 s monotonic clock step (phone sleep/wake or route change)
    // after the initial ping burst is spent.
    w.skew += S;
    w.events.clear();
    t += PING_INTERVAL_NS + S;
    w.guest_tick(t);
    assert!(w.guest.clock().offset().is_none(), "jump reset the filter");
    // A jump-invalidated clock must not fall back to the stale offset even if silent.
    assert!(w.guest.target(t - w.skew + super::super::SILENT_RECONNECT_NS, 0).is_none());

    // Recalibration must complete via the fast burst (< 1 s), not 9 s, and
    // emit PlaybackChanged once the target is usable again.
    let jump_at = t;
    while w.guest.clock().offset().is_none() && t - jump_at < S {
        t += 50 * MS;
        w.guest_tick(t);
    }
    assert!(w.guest.clock().offset().is_some(), "expected fast recalibration within 1 s");
    assert!(w.events.contains(&GuestEvent::PlaybackChanged), "expected PlaybackChanged on calibration: {:?}", w.events);
}

#[test]
fn dead_reckoning_advances_queue_offline_and_stops_at_end() {
    use super::super::SILENT_RECONNECT_NS;
    let mut w = World::new(0, 10 * MS);
    w.host.queue_op(OpKind::Replace { items: items(3) }).expect("replace");
    w.host.set_playback(Some("i0".into()), Some("t0".into()), 15_000, true, 100 * S);
    w.join(100 * S);
    let mut t = 100 * S;
    for _ in 0..=BURST_PINGS {
        t += BURST_INTERVAL_NS;
        w.guest_tick(t);
    }
    w.guest.set_track_durations([("t0".into(), 20_000), ("t1".into(), 30_000), ("t2".into(), 25_000)]);

    // While still connected (< SILENT_RECONNECT_NS since last message), target does NOT jump ahead.
    let heard = w.guest.last_heard_ns();
    // Anchor was at 100s -> 15_000ms. At 105.5s, 20_500ms elapsed on t0, but if we just heard from host at 105s, stay on t0.
    let _ = w.guest.on_message(Msg::Heartbeat { host_mono_ns: 105 * S }, 105 * S);
    let connected = w.guest.target(105 * S + 500 * MS, 0).expect("target");
    assert_eq!(connected.item_id.as_deref(), Some("i0"));
    assert_eq!(connected.track_id.as_deref(), Some("t0"));

    // Inside a tunnel (>= SILENT_RECONNECT_NS without host messages):
    // At 100s + 10s = 110s -> 15s + 10s = 25s total -> 5s into t1 ("i1").
    assert!(110 * S - heard >= SILENT_RECONNECT_NS);
    let t1 = w.guest.target(110 * S, 0).expect("t1");
    assert_eq!(t1.item_id.as_deref(), Some("i1"));
    assert_eq!(t1.track_id.as_deref(), Some("t1"));
    assert!((t1.position_ms - 5_000).abs() <= 20, "pos={}", t1.position_ms);
    assert!(t1.playing);

    // At 100s + 40s = 140s -> 15s + 40s = 55s total -> 5s into t2 ("i2").
    let t2 = w.guest.target(140 * S, 0).expect("t2");
    assert_eq!(t2.item_id.as_deref(), Some("i2"));
    assert_eq!(t2.track_id.as_deref(), Some("t2"));
    assert!((t2.position_ms - 5_000).abs() <= 20, "pos={}", t2.position_ms);
    assert!(t2.playing);

    // Past the end of the shared queue: pauses cleanly at the end of t2.
    let end = w.guest.target(170 * S, 0).expect("end");
    assert_eq!(end.item_id.as_deref(), Some("i2"));
    assert_eq!(end.position_ms, 25_000);
    assert!(!end.playing);
}

#[test]
fn dead_reckoning_survives_partial_reconnect_and_requires_exact_item_id() {
    let mut w = World::new(0, 10 * MS);
    w.host.queue_op(OpKind::Replace { items: items(3) }).expect("replace");
    w.host.set_playback(Some("i0".into()), Some("t0".into()), 15_000, true, 100 * S);
    w.join(100 * S);
    let mut t = 100 * S;
    for _ in 0..=BURST_PINGS {
        t += BURST_INTERVAL_NS;
        w.guest_tick(t);
    }
    w.guest.set_track_durations([("t0".into(), 20_000), ("t1".into(), 30_000)]);

    // Partial reconnect without receiving pongs: offline
    // dead-reckoning still advances to t1 using the last calibrated offset.
    let _ = w.guest.on_reconnect(108 * S);
    assert!(w.guest.clock().offset().is_some());
    let t1 = w.guest.target(110 * S, 0).expect("target during partial reconnect");
    assert_eq!(t1.item_id.as_deref(), Some("i1"));
    assert_eq!(t1.track_id.as_deref(), Some("t1"));
    assert!((t1.position_ms - 5_000).abs() <= 20);

    // If the anchored item_id was removed from the queue (even if another copy
    // of the same track appears later), do not skip intervening entries.
    let mut w2 = World::new(0, 10 * MS);
    w2.host
        .queue_op(OpKind::Replace {
            items: vec![
                QueueItem { item_id: "a".into(), track_id: "t0".into() },
                QueueItem { item_id: "b".into(), track_id: "t1".into() },
                QueueItem { item_id: "c".into(), track_id: "t0".into() },
            ],
        })
        .expect("replace");
    w2.host.set_playback(Some("a".into()), Some("t0".into()), 15_000, true, 100 * S);
    w2.join(100 * S);
    let mut t2 = 100 * S;
    for _ in 0..=BURST_PINGS {
        t2 += BURST_INTERVAL_NS;
        w2.guest_tick(t2);
    }
    let rm = w2.host.queue_op(OpKind::Remove { item_id: "a".into() }).expect("rm");
    w2.deliver(rm, t2 + MS);
    w2.guest.set_track_durations([("t0".into(), 20_000), ("t1".into(), 30_000)]);
    let stayed = w2.guest.target(110 * S, 0).expect("stayed");
    assert_eq!(stayed.item_id.as_deref(), Some("a"));
    assert_eq!(stayed.track_id.as_deref(), Some("t0"));
}

#[test]
fn replace_queue_unchanged_emits_no_op() {
    let mut h = HostSession::new("Host".into(), 0);
    let (outs1, ids1) = h.replace_queue(vec!["1".into(), "2".into()]).expect("first");
    assert_eq!(outs1.len(), 1);
    let (outs2, ids2) = h.replace_queue(vec!["1".into(), "2".into()]).expect("second");
    assert!(outs2.is_empty(), "unchanged queue must not broadcast");
    assert_eq!(ids1, ids2);
}

#[test]
fn host_peers_unreachable_tracks_silence_drop_grace_and_clean_bye() {
    use super::super::{HOST_TIMEOUT_NS, PEER_SILENT_NS, PROTO_VERSION};
    let mut h = HostSession::new("Host".into(), 0);
    let secret = h.secret.clone();

    // Waiting for a guest before anyone joins never locks host controls.
    assert!(!h.peers_unreachable(100 * S));

    // Guest joins and is reachable.
    let hello = Msg::Hello { proto: PROTO_VERSION, secret: secret.clone(), name: "Bob".into(), reports_ready: false };
    let outs = h.on_message("p1", hello.clone(), 100 * S);
    assert!(outs.iter().any(|o| matches!(o.msg, Msg::Welcome { .. })));
    assert!(!h.peers_unreachable(100 * S));
    assert!(!h.peers_unreachable(100 * S + PEER_SILENT_NS - MS));

    // Silence past PEER_SILENT_NS marks the peer unreachable; a Ping clears it.
    assert!(h.peers_unreachable(100 * S + PEER_SILENT_NS));
    let _ = h.on_message("p1", Msg::Ping { id: 1, t0: 0 }, 100 * S + PEER_SILENT_NS + MS);
    assert!(!h.peers_unreachable(100 * S + PEER_SILENT_NS + 2 * MS));

    // Unexpected transport drop keeps host locked during reconnect grace.
    let drop_at = 110 * S;
    h.peer_dropped("p1", drop_at);
    assert!(h.guests().is_empty());
    assert!(h.peers_unreachable(drop_at + S));

    // Reconnecting clears reconnect grace immediately.
    let _ = h.on_message("p1", hello.clone(), drop_at + 5 * S);
    assert!(!h.peers_unreachable(drop_at + 5 * S));

    // Voluntary Bye leaves cleanly without locking host controls.
    let _ = h.on_message("p1", Msg::Bye, drop_at + 6 * S);
    assert!(!h.peers_unreachable(drop_at + 6 * S));

    // If a dropped guest never returns past HOST_TIMEOUT_NS, tick expires grace and unlocks.
    let _ = h.on_message("p1", hello.clone(), 200 * S);
    h.peer_dropped("p1", 200 * S);
    assert!(h.peers_unreachable(200 * S + HOST_TIMEOUT_NS));
    let _ = h.tick(200 * S + HOST_TIMEOUT_NS + S);
    assert!(!h.peers_unreachable(200 * S + HOST_TIMEOUT_NS + S));

    // A connected guest that stops speaking past HOST_TIMEOUT_NS also expires on tick and unlocks.
    let _ = h.on_message("p1", hello, 400 * S);
    assert!(h.peers_unreachable(400 * S + PEER_SILENT_NS));
    let _ = h.tick(400 * S + HOST_TIMEOUT_NS + S);
    assert!(h.guests().is_empty());
    assert!(!h.peers_unreachable(400 * S + HOST_TIMEOUT_NS + S));
}

#[test]
fn quiet_host_refuses_commands_instead_of_losing_them() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(100 * S);
    let heard = w.guest.last_heard_ns();
    assert!(w.guest.command(GuestCommand::Pause, heard + HOST_QUIET_NS - MS).is_ok());
    // The link went quiet: the app hears "not sent" instead of a command lost in a dead stream.
    assert_eq!(w.guest.command(GuestCommand::Pause, heard + HOST_QUIET_NS), Err(Refusal::Unreachable));
    assert_eq!(w.guest.play_next(vec!["1".into()], heard + HOST_QUIET_NS), Err(Refusal::Unreachable));
    // A heartbeat brings it back.
    let _ = w.guest.on_message(Msg::Heartbeat { host_mono_ns: heard + HOST_QUIET_NS + S }, heard + HOST_QUIET_NS + S);
    assert!(w.guest.command(GuestCommand::Play, heard + HOST_QUIET_NS + S).is_ok());
}

#[test]
fn commands_wait_for_the_welcome_after_a_reconnect() {
    let mut w = World::new(0, MS);
    let _ = w.host.set_guest_control(true);
    w.join(100 * S);
    let msgs = w.guest.on_reconnect(101 * S);
    // The host ignores everything but Hello on the new connection until it welcomes it.
    assert_eq!(w.guest.command(GuestCommand::Next, 101 * S), Err(Refusal::Unreachable));
    w.send_guest(msgs, 101 * S);
    assert!(w.guest.command(GuestCommand::Next, 101 * S + 2 * MS).is_ok());
}

#[test]
fn guest_back_after_the_host_forgot_it_is_welcomed_again() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(3) }).expect("replace");
    w.join(0);
    // Five minutes in a dead zone: the host forgets the guest after HOST_TIMEOUT_NS,
    // the guest keeps trying.
    let back = 300 * S;
    let _ = w.host.tick(HOST_TIMEOUT_NS + S);
    assert!(w.host.guests().is_empty());
    w.host.queue_op(OpKind::Remove { item_id: "i0".into() }).expect("remove");
    w.host.set_playback(Some("i2".into()), Some("t2".into()), 0, true, back - S);
    assert!(w.guest.check_timeout(back).is_empty());
    let msgs = w.guest.on_reconnect(back);
    w.send_guest(msgs, back);
    assert_eq!(*w.guest.phase(), GuestPhase::Joined);
    assert_eq!(w.host.guests().len(), 1);
    assert_eq!(w.guest.queue_items(), w.host.queue_items());
    assert_eq!(w.guest.anchor().and_then(|a| a.item_id.as_deref()), Some("i2"));
}

#[test]
fn welcome_answers_a_snapshot_request_pending_from_before_the_drop() {
    use crate::live::queue::Snapshot;
    let mut w = World::new(0, MS);
    w.join(100 * S);
    let t = 101 * S;
    let (out, _) = w.guest.on_message(Msg::Snapshot(Snapshot { version: u64::MAX, items: vec![] }), t);
    assert!(out.contains(&Msg::Resync { have: u64::MAX }));
    // The connection drops before the snapshot arrives; the rejoin's Welcome carries one.
    let msgs = w.guest.on_reconnect(t + S);
    w.send_guest(msgs, t + S);
    let (out, _) = w.guest.tick(t + S + 2 * GAP_TIMEOUT_NS);
    assert!(!out.contains(&Msg::Resync { have: u64::MAX }), "no second snapshot request: {out:?}");
}

#[test]
fn offline_playback_moves_on_at_the_track_end_without_waiting_for_the_reconnect_deadline() {
    let mut w = World::new(0, 10 * MS);
    w.host.queue_op(OpKind::Replace { items: items(2) }).expect("replace");
    w.host.set_playback(Some("i0".into()), Some("t0".into()), 15_000, true, 100 * S);
    w.join(100 * S);
    let mut t = 100 * S;
    for _ in 0..=BURST_PINGS {
        t += BURST_INTERVAL_NS;
        w.guest_tick(t);
    }
    w.guest.set_track_durations([("t0".into(), 20_000), ("t1".into(), 30_000)]);
    let _ = w.guest.on_message(Msg::Heartbeat { host_mono_ns: 105 * S }, 105 * S);
    // The link dies right after that heartbeat; t0 ends at 105 s. One missed
    // heartbeat later the guest is already on t1 instead of sitting in silence.
    let at = 105 * S + HOST_QUIET_NS;
    let next = w.guest.target(at, 0).expect("target");
    assert_eq!(next.item_id.as_deref(), Some("i1"));
    assert!((next.position_ms - 3_000).abs() <= 20, "pos={}", next.position_ms);
}

#[test]
fn clock_shifted_by_device_sleep_is_not_used_after_the_rejoin() {
    let mut w = World::new(0, 10 * MS);
    w.host.set_playback(Some("i0".into()), Some("t0".into()), 5_000, true, 100 * S);
    w.join(100 * S);
    let mut t = 100 * S;
    for _ in 0..=BURST_PINGS {
        t += BURST_INTERVAL_NS;
        w.guest_tick(t);
    }
    assert!(w.guest.clock().offset().is_some());
    // The guest's monotonic clock stood still for 60 s of device sleep.
    w.skew += 60 * S;
    t += 60 * S;
    let msgs = w.guest.on_reconnect(t - w.skew);
    w.send_guest(msgs, t);
    assert!(w.guest.target(t - w.skew, 0).is_none(), "no position from the stale offset after Welcome");
    // The first pong exposes the jump; positions come back once recalibrated.
    while w.guest.clock().offset().is_none() || w.guest.target(t - w.skew, 0).is_none() {
        t += 50 * MS;
        w.guest_tick(t);
        assert!(t < 200 * S, "recalibrates");
    }
    let target = w.guest.target(t - w.skew, 0).expect("target");
    let host_pos = w.host.anchor().position_at(t);
    assert!((target.position_ms - host_pos).abs() <= 20, "{} vs {host_pos}", target.position_ms);
}

#[test]
fn guest_link_follows_drops_rejoins_and_counts_reconnects() {
    let mut w = World::new(0, MS);
    assert_eq!(w.guest.link(100 * S).state, LinkState::Joining);
    w.host.queue_op(OpKind::Replace { items: items(2) }).unwrap();
    w.join(100 * S);
    let l = w.guest.link(100 * S + 500 * MS);
    assert_eq!((l.state, l.reconnects), (LinkState::Connected, 0));
    assert_eq!(l.heard_ago_ms, 498, "since the Welcome, delivered at +2 ms");

    // Dropped: reconnecting, counted from the first drop only.
    w.guest.on_link_down(110 * S);
    w.guest.on_link_down(111 * S);
    assert_eq!(w.guest.link(113 * S).state, LinkState::Reconnecting { down_ms: 3_000 });

    // A new connection waits for the Welcome, then is connected again.
    let msgs = w.guest.on_reconnect(114 * S);
    let l = w.guest.link(114 * S);
    assert_eq!((l.state, l.reconnects), (LinkState::Rejoining, 1));
    w.send_guest(msgs, 114 * S);
    let l = w.guest.link(114 * S + 10 * MS);
    assert_eq!((l.state, l.reconnects, l.heard_ago_ms), (LinkState::Connected, 1, 8));

    w.guest.on_link_down(120 * S);
    let msgs = w.guest.on_reconnect(121 * S);
    w.send_guest(msgs, 121 * S);
    assert_eq!(w.guest.link(122 * S).reconnects, 2);

    w.guest.leave();
    assert_eq!(w.guest.link(123 * S).state, LinkState::Ended);
}

#[test]
fn guest_link_reports_recent_drift_only() {
    let mut w = World::new(0, MS);
    w.host.queue_op(OpKind::Replace { items: items(2) }).unwrap();
    w.host.set_playback(Some("i0".into()), Some("t0".into()), 0, true, 100 * S);
    w.join(100 * S);
    let mut t = 100 * S;
    for _ in 0..10 {
        t += 200 * MS;
        w.guest_tick(t);
    }
    assert_eq!(w.guest.link(t).drift_ms, None, "no check yet");
    let host_ms = w.guest.target(t, 0).unwrap().position_ms;
    w.guest.correction(t, 0, host_ms + 250);
    assert_eq!(w.guest.link(t + S).drift_ms, Some(250));
    w.guest.correction(t + S, 0, host_ms + 1_000 - 400);
    assert_eq!(w.guest.link(t + S).drift_ms, Some(-400), "player behind the host");
    assert_eq!(w.guest.link(t + S + DRIFT_FRESH_NS + MS).drift_ms, None, "stale");
}

#[test]
fn host_guest_links_show_silence_and_dropped_guests() {
    use super::super::PEER_SILENT_NS;
    let mut h = HostSession::new("Host".into(), 0);
    let hello = |name: &str| Msg::Hello { proto: PROTO_VERSION, secret: h.secret.clone(), name: name.into(), reports_ready: false };
    let (bob, ann) = (hello("Bob"), hello("Ann"));
    h.on_message("p1", bob, 100 * S);
    h.on_message("p2", ann, 100 * S);
    let link = |h: &HostSession, t: i64, peer: &str| h.guest_links(t).into_iter().find(|g| g.peer == peer).unwrap();
    assert_eq!(link(&h, 101 * S, "p1"), GuestLinkInfo { peer: "p1".into(), name: "Bob".into(), reachable: true, heard_ago_ms: 1_000 });

    // Silent past PEER_SILENT_NS: unreachable; a ping makes it reachable again.
    let t = 100 * S + PEER_SILENT_NS;
    assert!(!link(&h, t, "p1").reachable);
    h.on_message("p1", Msg::Ping { id: 1, t0: 0 }, t);
    assert_eq!((link(&h, t, "p1").reachable, link(&h, t, "p1").heard_ago_ms), (true, 0));

    // Dropped without Bye: still listed, by name, until grace expires.
    h.peer_dropped("p2", 110 * S);
    assert_eq!(link(&h, 112 * S, "p2"), GuestLinkInfo { peer: "p2".into(), name: "Ann".into(), reachable: false, heard_ago_ms: 12_000 });
    h.tick(100 * S + HOST_TIMEOUT_NS + S);
    assert!(h.guest_links(100 * S + HOST_TIMEOUT_NS + S).iter().all(|g| g.peer != "p2"));

    // A clean Bye removes the guest.
    h.on_message("p1", Msg::Bye, t + S);
    assert!(h.guest_links(t + S).is_empty());
}

// ------------------------------------------------- new tracks wait for guests

fn hello_from(h: &mut HostSession, peer: &str, t: i64) {
    let secret = h.secret.clone();
    h.on_message(peer, Msg::Hello { proto: PROTO_VERSION, secret, name: peer.into(), reports_ready: false }, t);
}

fn ready_from(h: &mut HostSession, peer: &str, tracks: &[&str], t: i64) -> Vec<Out> {
    h.on_message(peer, Msg::Ready { track_ids: tracks.iter().map(|s| (*s).to_owned()).collect(), target: None, suspended: false }, t)
}

fn prepared(track: &str, revision: u64) -> ReadyTarget {
    ReadyTarget { track_id: track.into(), revision: Some(revision) }
}

fn ready_at(target: ReadyTarget) -> Msg {
    Msg::Ready { track_ids: vec![target.track_id.clone()], target: Some(target), suspended: false }
}

fn sent_anchor(o: &[Out]) -> Option<super::super::proto::Anchor> {
    o.iter().rev().find_map(|o| if let Msg::Anchor(a) = &o.msg { Some(a.clone()) } else { None })
}

/// A host playing track "1" with guests "a" and "b" (both report ready
/// tracks) and "old" (an older app that never does).
fn host_with_ready_guests() -> HostSession {
    let mut h = HostSession::new("H".into(), 0);
    for p in ["a", "b", "old"] {
        hello_from(&mut h, p, S);
    }
    ready_from(&mut h, "a", &["1"], S);
    ready_from(&mut h, "b", &["1"], S);
    h.set_playback(Some("i1".into()), Some("1".into()), 0, true, S);
    assert!(!h.playback_held(), "guests had the first track ready");
    h
}

#[test]
fn new_track_starts_once_reachable_guests_have_it_ready() {
    let mut h = host_with_ready_guests();
    let t = 2 * S;
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 120, true, t)).expect("published");
    assert!(h.playback_held());
    assert!(!a.playing, "guests load the new track paused");
    assert_eq!((a.item_id.as_deref(), a.position_ms), (Some("i2"), 120));
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 300, true, t + 100 * MS)).expect("updated pause position");
    assert!(!a.playing && a.position_ms == 300);
    assert!(ready_from(&mut h, "a", &["2", "3"], t + 400 * MS).is_empty(), "b is not ready yet");
    assert!(h.playback_held());
    let a = sent_anchor(&ready_from(&mut h, "b", &["2"], t + 900 * MS)).expect("released");
    assert!(!h.playback_held(), "the older guest is never waited for");
    assert!(a.playing);
    assert_eq!((a.position_ms, a.host_mono_ns), (300, t + 900 * MS), "starts where the host held, now");
}

#[test]
fn slow_reachable_guest_keeps_the_new_track_paused_until_ready() {
    let mut h = host_with_ready_guests();
    let t = 2 * S;
    h.set_playback(Some("i2".into()), Some("2".into()), 0, true, t);
    ready_from(&mut h, "a", &["2"], t + 200 * MS);
    // b keeps talking (pings) but never gets the track ready.
    h.on_message("b", Msg::Ping { id: 1, t0: 0 }, t + 5 * S);
    assert!(sent_anchor(&h.tick(t + 6 * S)).is_none(), "a reachable guest is still loading");
    assert!(h.playback_held());
    let a = sent_anchor(&ready_from(&mut h, "b", &["2"], t + 6 * S)).expect("released after b was ready");
    assert!(a.playing && !h.playback_held());
    assert_eq!(a.position_ms, 0);
}

#[test]
fn unreachable_guests_are_not_waited_for() {
    let mut h = host_with_ready_guests();
    // b dropped (tunnel): only a counts.
    h.peer_dropped("b", 2 * S);
    h.set_playback(Some("i2".into()), Some("2".into()), 0, true, 3 * S);
    assert!(h.playback_held());
    assert!(sent_anchor(&ready_from(&mut h, "a", &["2"], 3 * S + 300 * MS)).is_some_and(|a| a.playing));
    // a goes silent while holding the next track: released once it counts
    // as unreachable.
    let t = 3 * S + 7 * S;
    h.on_message("a", Msg::Ping { id: 1, t0: 0 }, t - 5 * S);
    h.set_playback(Some("i3".into()), Some("3".into()), 0, true, t);
    assert!(h.playback_held());
    let silent_at = t - 5 * S + PEER_SILENT_NS;
    assert!(sent_anchor(&h.tick(silent_at - MS)).is_none());
    assert!(sent_anchor(&h.tick(silent_at)).is_some_and(|a| a.playing));
    // A track starting while a is already silent does not wait at all.
    assert!(sent_anchor(&h.set_playback(Some("i4".into()), Some("4".into()), 0, true, silent_at + S)).is_some_and(|a| a.playing));
    assert!(!h.playback_held());
}

#[test]
fn legacy_cached_track_reports_remain_compatible() {
    let mut h = host_with_ready_guests();
    ready_from(&mut h, "a", &["1", "2"], 2 * S);
    ready_from(&mut h, "b", &["1", "2"], 2 * S);
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 0, true, 3 * S)).expect("published");
    assert!(a.playing && !h.playback_held());
}

#[test]
fn pausing_cancels_the_hold_and_resuming_waits_if_the_track_never_started() {
    let mut h = host_with_ready_guests();
    // Loading the next track (reported paused) does not hold; guests start loading it.
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 0, false, 2 * S)).expect("published");
    assert!(!a.playing && !h.playback_held());
    // It starts playing: now it waits.
    h.set_playback(Some("i2".into()), Some("2".into()), 50, true, 2 * S + 400 * MS);
    assert!(h.playback_held());
    // The user pauses while it waits: the hold ends, guests stay paused.
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 50, false, 3 * S)).expect("published");
    assert!(!a.playing && !h.playback_held());
    // Resumed while b still lacks it: the first start still waits.
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 50, true, 3 * S + 500 * MS)).expect("published");
    assert!(!a.playing && h.playback_held());
    // Back on the first track: pause, resume and seek never wait.
    ready_from(&mut h, "a", &["1"], 4 * S);
    ready_from(&mut h, "b", &["1"], 4 * S);
    h.set_playback(Some("i1".into()), Some("1".into()), 0, true, 5 * S);
    assert!(!h.playback_held());
    ready_from(&mut h, "a", &["2"], 6 * S);
    h.set_playback(Some("i1".into()), Some("1".into()), 10_000, false, 7 * S);
    let a = sent_anchor(&h.set_playback(Some("i1".into()), Some("1".into()), 30_000, true, 8 * S)).expect("published");
    assert!(a.playing && !h.playback_held(), "a lacks track 1 now, but it already started");
}

#[test]
fn expired_guest_forgets_its_ready_tracks() {
    let mut h = host_with_ready_guests();
    assert_eq!(h.ready_peers(), 2);
    // a and b fall silent with no transport callback; the timeout drops them.
    h.tick(S + HOST_TIMEOUT_NS + S);
    assert_eq!(h.ready_peers(), 0);
}

#[test]
fn reconnected_guest_must_announce_ready_tracks_again() {
    let mut h = host_with_ready_guests();
    ready_from(&mut h, "b", &["1", "2"], 2 * S);
    let mut b = GuestSession::new(h.secret.clone(), "b".into(), 2 * S);
    assert!(b.set_ready_target(None, false).is_none());
    h.on_message("b", b.hello(), 2 * S);
    ready_from(&mut h, "a", &["2"], 2 * S);
    let a = sent_anchor(&h.set_playback(Some("i2".into()), Some("2".into()), 0, true, 3 * S)).expect("published");
    assert!(!a.playing && h.playback_held());
    let out = h.on_message("b", ready_at(prepared("2", a.seq)), 3 * S + MS);
    assert!(sent_anchor(&out).is_some_and(|a| a.playing && a.position_ms == 0));
}

#[test]
fn readiness_matches_the_paused_entry_and_position() {
    let mut h = HostSession::new("H".into(), 0);
    let mut g = GuestSession::new(h.secret.clone(), "G".into(), S);
    assert!(g.set_ready_target(None, false).is_none());
    h.on_message("g", g.hello(), S);
    let first = sent_anchor(&h.set_playback(Some("first".into()), Some("1".into()), 0, true, S)).expect("first entry");
    h.on_message("g", ready_at(prepared("1", first.seq)), S);
    let a = sent_anchor(&h.set_playback(Some("second".into()), Some("1".into()), 0, true, 2 * S)).expect("second entry");
    assert!(!a.playing, "the first copy's ready report cannot start the second copy");

    let seek = sent_anchor(&h.set_playback(Some("second".into()), Some("1".into()), 3_000, true, 3 * S)).expect("new paused position");
    assert!(!seek.playing && seek.position_ms == 3_000);
    assert!(h.on_message("g", ready_at(prepared("1", a.seq)), 3 * S).is_empty());
    let returned = sent_anchor(&h.set_playback(Some("second".into()), Some("1".into()), 0, true, 4 * S)).expect("returned to start");
    assert!(h.on_message("g", ready_at(prepared("1", a.seq)), 4 * S).is_empty());
    assert!(h.on_message("g", ready_at(prepared("1", seek.seq)), 4 * S).is_empty());
    let a = sent_anchor(&h.on_message("g", ready_at(prepared("1", returned.seq)), 5 * S)).expect("released after fresh readiness");
    assert!(a.playing && a.position_ms == 0);
}

#[test]
fn a_held_seek_waits_for_the_host_to_confirm_where_it_landed() {
    for landed_ms in [400, 450] {
        let mut h = HostSession::new("H".into(), 0);
        let mut g = GuestSession::new(h.secret.clone(), "G".into(), S);
        assert!(g.set_ready_target(None, false).is_none());
        h.on_message("g", g.hello(), S);
        h.set_playback(Some("i1".into()), Some("1".into()), 0, true, S);

        let seek = h.set_playback_with_readiness(Some("i1".into()), Some("1".into()), 400, true, false, 2 * S);
        let a = sent_anchor(&seek).expect("guests can prepare the requested position");
        assert!(!a.playing && a.position_ms == 400);
        assert!(h.on_message("g", ready_at(prepared("1", a.seq)), 3 * S).is_empty());
        assert!(h.playback_held());

        let landed = h.set_playback_with_readiness(Some("i1".into()), Some("1".into()), landed_ms, true, true, 4 * S);
        let mut a = sent_anchor(&landed).expect("host confirmed its position");
        if landed_ms != 400 {
            assert!(!a.playing && h.playback_held());
            a = sent_anchor(&h.on_message("g", ready_at(prepared("1", a.seq)), 5 * S)).expect("guest prepared the landed position");
        }
        assert!(a.playing && a.position_ms == landed_ms && !h.playback_held());
    }
}

#[test]
fn suspended_guest_does_not_block_playback_and_host_can_start_a_held_track() {
    let mut h = HostSession::new("H".into(), 0);
    let mut g = GuestSession::new(h.secret.clone(), "G".into(), S);
    assert!(g.set_ready_target(None, false).is_none());
    h.on_message("g", g.hello(), S);
    h.set_playback(Some("i1".into()), Some("1".into()), 0, true, S);
    assert!(h.playback_held());
    let suspended = Msg::Ready { track_ids: vec![], target: None, suspended: true };
    let a = sent_anchor(&h.on_message("g", suspended, 2 * S)).expect("guest is suspended");
    assert!(a.playing && !h.playback_held());

    ready_from(&mut h, "g", &[], 3 * S);
    h.set_playback_with_readiness(Some("i2".into()), Some("2".into()), 0, true, false, 3 * S);
    assert!(h.playback_held());
    assert!(h.start_held_playback(4 * S).is_empty(), "Play bypasses guests once the host is ready");
    let ready = h.set_playback_with_readiness(Some("i2".into()), Some("2".into()), 0, true, true, 5 * S);
    let a = sent_anchor(&ready).expect("host finished preparing after pressing Play");
    assert!(a.playing && a.position_ms == 0 && !h.playback_held());
    assert!(h.start_held_playback(5 * S).is_empty());
}

#[test]
fn a_retried_welcome_resends_current_guest_readiness() {
    for suspended in [false, true] {
        let mut w = World::new(0, 20 * MS);
        w.host.set_playback_with_readiness(Some("i1".into()), Some("1".into()), 0, true, false, 100 * S);
        assert!(w.guest.set_ready_target(None, false).is_none());
        let first = w.host.on_message("g", w.guest.hello(), 100 * S);

        // The retry gets to the host while the first Welcome is still in flight.
        let t = 100 * S + HELLO_RETRY_NS;
        let (out, _) = w.guest.tick(t);
        let retry = out.into_iter().find(|m| matches!(m, Msg::Hello { .. })).expect("retried Hello");
        let mut second = w.host.on_message("g", retry, t + w.lat);
        w.deliver(first, t + w.lat);

        let anchor = w.guest.anchor().expect("held anchor from the first Welcome");
        assert!(anchor.preparing);
        let target = (!suspended).then(|| prepared("1", anchor.seq));
        let report = w.guest.set_ready_target(target, suspended).expect("readiness report");
        w.send_guest(vec![report.clone()], t + S);

        let (out, _) = w.guest.on_message(second.remove(0).msg, t + 2 * S);
        assert!(out.contains(&report), "the duplicate Welcome resends the current report");
    }
}

#[test]
fn reconnect_preserves_guest_suspension() {
    let mut w = World::new(0, MS);
    assert!(w.guest.set_ready_target(None, false).is_none());
    w.join(100 * S);
    let suspended = Msg::Ready { track_ids: vec![], target: None, suspended: true };
    assert_eq!(w.guest.set_ready_target(None, true), Some(suspended.clone()));

    let mut reconnect = w.guest.on_reconnect(102 * S);
    let mut welcome = w.host.on_message("g", reconnect.remove(0), 102 * S + MS);
    let (out, _) = w.guest.on_message(welcome.remove(0).msg, 102 * S + 2 * MS);
    assert!(out.contains(&suspended));
}

#[test]
fn guest_reports_ready_tracks_to_hosts_that_read_them() {
    use super::super::proto::FEATURE_READY;
    let mut h = HostSession::new("H".into(), 0);
    let mut g = GuestSession::new(h.secret.clone(), "G".into(), 0);
    let welcome = |h: &mut HostSession, g: &mut GuestSession, t: i64| {
        let out = h.on_message("g", g.hello(), t);
        g.on_message(out[0].msg.clone(), t).0
    };
    let empty = Msg::Ready { track_ids: vec![], target: None, suspended: false };
    let first = prepared("1", 1);
    assert!(g.set_ready_target(None, false).is_none(), "not joined yet");
    assert!(welcome(&mut h, &mut g, S).contains(&empty));
    assert_eq!(g.set_ready_target(Some(first.clone()), false), Some(ready_at(first.clone())));
    assert!(g.set_ready_target(Some(first.clone()), false).is_none(), "already reported");
    // Rejoining sends an empty report until the player checks the new target.
    g.on_reconnect(2 * S);
    assert!(g.set_ready_target(Some(first.clone()), false).is_none());
    assert!(welcome(&mut h, &mut g, 3 * S).contains(&empty));
    assert_eq!(g.set_ready_target(Some(first.clone()), false), Some(ready_at(first.clone())));
    // A host without the feature never gets one.
    let mut old = GuestSession::new("s".into(), "G".into(), 0);
    let mut w = h.on_message("x", Msg::Hello { proto: PROTO_VERSION, secret: h.secret.clone(), name: "x".into(), reports_ready: false }, 9 * S).remove(0).msg;
    if let Msg::Welcome { features, .. } = &mut w {
        assert!(features.iter().any(|f| f == FEATURE_READY));
        features.retain(|f| f != FEATURE_READY);
    }
    old.on_message(w, 9 * S);
    assert_eq!(old.phase(), &GuestPhase::Joined);
    assert!(old.set_ready_target(Some(first), false).is_none());
}

#[test]
fn guest_that_loads_the_new_track_releases_the_host() {
    let mut w = World::new(0, 20 * MS);
    let tracks: Vec<QueueItem> = (1..=3).map(|i| QueueItem { item_id: format!("i{i}"), track_id: i.to_string() }).collect();
    w.host.queue_op(OpKind::Replace { items: tracks }).unwrap();
    assert!(w.guest.set_ready_target(None, false).is_none());
    // The host starts loading another track after receiving Hello, while
    // Welcome (and therefore the first Ready) is still in flight.
    let welcome = w.host.on_message("g", w.guest.hello(), 100 * S);
    let t = 101 * S;
    let outs = w.host.set_playback(Some("i2".into()), Some("2".into()), 0, true, t);
    assert!(w.host.playback_held());
    w.deliver(welcome, 100 * S);
    w.deliver(outs, t);
    assert!(!w.guest.anchor().expect("anchor").playing);
    // The guest's player loaded track 2.
    let msg = w.guest.set_ready_target(Some(prepared("2", w.host.anchor().seq)), false).expect("sent");
    w.send_guest(vec![msg], t + 500 * MS);
    assert!(!w.host.playback_held());
    assert!(w.guest.anchor().expect("anchor").playing, "the release reached the guest");
}
