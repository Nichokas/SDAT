//! Wire messages. JSON, length-prefixed (u32 big endian). Unknown fields are
//! ignored and unknown message types decode to [`Msg::Unknown`], so minor
//! protocol additions stay compatible.

use serde::{Deserialize, Serialize};

use super::MAX_FRAME;
use super::queue::{Snapshot, VersionedOp};

/// Host playback state at one instant of the host's monotonic clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    /// Host incarnation; a newer epoch always wins.
    pub epoch: u64,
    /// Increases with every playback change.
    pub seq: u64,
    pub queue_version: u64,
    /// Queue entry playing (`None`: nothing).
    pub item_id: Option<String>,
    pub track_id: Option<String>,
    pub position_ms: i64,
    /// Host monotonic time at which `position_ms` was true.
    pub host_mono_ns: i64,
    pub playing: bool,
    /// Guests must prepare this paused anchor before normal playback can start.
    #[serde(default, skip_serializing_if = "is_false")]
    pub preparing: bool,
}

impl Anchor {
    /// Host position (ms) at host time `host_now_ns`.
    pub fn position_at(&self, host_now_ns: i64) -> i64 {
        if self.playing {
            // Saturating: anchors come from the network.
            self.position_ms.saturating_add(host_now_ns.saturating_sub(self.host_mono_ns).max(0) / 1_000_000)
        } else {
            self.position_ms
        }
    }

    pub fn is_newer_than(&self, other: &Anchor) -> bool {
        (self.epoch, self.seq) > (other.epoch, other.seq)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    IncompatibleVersion,
    BadSecret,
    Full,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// The host closed the session.
    HostEnded,
    /// Nothing heard from the host for too long.
    HostLost,
    /// The guest left.
    Left,
    /// Local only: the guest never got in (host down, or a stale link).
    Unreachable,
    #[serde(other)]
    Other,
}

/// Playback request a guest sends to the host. Only honoured while the host
/// allows guest control; the host applies it through its own player and the
/// usual anchor/queue broadcast tells everybody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "c", rename_all = "snake_case")]
pub enum GuestCommand {
    Play,
    Pause,
    Next,
    /// Append TIDAL track ids (each listener resolves them with their own account).
    Enqueue { track_ids: Vec<String> },
    /// Move the shared playback to this position (ms) in the current track.
    /// Hosts that predate it decode it as `Unknown` and ignore it.
    Seek { position_ms: i64 },
    /// Move a queue entry right after `after` (`None`: the front of the
    /// queue). Only sent to hosts advertising [`FEATURE_QUEUE_EDIT`].
    Move { item_id: String, after: Option<String> },
    /// Take a queue entry out. Only sent to hosts advertising
    /// [`FEATURE_QUEUE_EDIT`].
    Remove { item_id: String },
    #[serde(other)]
    Unknown,
}

/// Host capability: applies [`GuestCommand::Seek`]. Older hosts ignore it.
pub const FEATURE_SEEK: &str = "seek";

/// Host capability: honours `next` on [`Msg::Command`] (guest Play Next).
pub const FEATURE_PLAY_NEXT: &str = "play_next";

/// Host capability: applies [`GuestCommand::Move`] and [`GuestCommand::Remove`].
pub const FEATURE_QUEUE_EDIT: &str = "queue_edit";

/// Host capability: reads [`Msg::Ready`] and starts a new track once its
/// guests have it ready. Guests send `Ready` only to hosts advertising it.
pub const FEATURE_READY: &str = "ready";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyTarget {
    pub track_id: String,
    pub revision: Option<u64>,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde skip_serializing_if signature")]
fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    // guest -> host
    Hello {
        proto: u32,
        secret: String,
        name: String,
        /// This guest reports readiness, even if it has nothing prepared yet.
        #[serde(default, skip_serializing_if = "is_false")]
        reports_ready: bool,
    },
    Ping { id: u64, t0: i64 },
    /// Guest has queue `have`; host answers with `Ops` or `Snapshot`.
    Resync { have: u64 },
    /// Playback request (ignored by hosts that do not allow guest control,
    /// and by older hosts, which decode it as [`Msg::Unknown`]).
    Command {
        cmd: GuestCommand,
        /// With [`GuestCommand::Enqueue`]: insert right after the playing
        /// track (and after earlier play-next tracks) instead of appending.
        /// Older hosts ignore the field and append, so it degrades safely.
        /// Only sent to hosts advertising [`FEATURE_PLAY_NEXT`].
        #[serde(default, skip_serializing_if = "is_false")]
        next: bool,
    },
    Bye,
    Ready {
        /// Track IDs for older hosts. Older guests can include cached tracks.
        track_ids: Vec<String>,
        /// The paused target the player has prepared, for guests that opted in at `Hello`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ReadyTarget>,
        #[serde(default, skip_serializing_if = "is_false")]
        suspended: bool,
    },
    // host -> guest
    Welcome {
        proto: u32,
        session_id: String,
        host_name: String,
        snapshot: Snapshot,
        anchor: Anchor,
        /// Whether guests may send [`Msg::Command`]. Absent from older hosts.
        #[serde(default)]
        guest_control: bool,
        /// Optional capabilities of this host (e.g. [`FEATURE_PLAY_NEXT`]).
        /// Absent from older hosts; unknown entries are ignored.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    Reject { reason: RejectReason, proto: u32 },
    Pong { id: u64, t0: i64, t1: i64, t2: i64 },
    Anchor(Anchor),
    Op(VersionedOp),
    Ops { ops: Vec<VersionedOp> },
    Snapshot(Snapshot),
    Heartbeat { host_mono_ns: i64 },
    End { reason: EndReason },
    /// The host changed whether guests may control playback.
    Control { guest_control: bool },
    /// The host's capabilities changed (see `Welcome::features`). Older
    /// guests decode it as [`Msg::Unknown`] and ignore it.
    Features { features: Vec<String> },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("message too large")]
    TooLarge,
    #[error("bad message: {0}")]
    Bad(String),
}

/// Encodes one framed message.
pub fn encode(m: &Msg) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(m).map_err(|e| FrameError::Bad(e.to_string()))?;
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge);
    }
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&u32::try_from(body.len()).expect("< MAX_FRAME").to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Length of the frame announced by a 4-byte header.
pub fn frame_len(header: [u8; 4]) -> Result<usize, FrameError> {
    let n = u32::from_be_bytes(header) as usize;
    if n > MAX_FRAME { Err(FrameError::TooLarge) } else { Ok(n) }
}

pub fn decode(body: &[u8]) -> Result<Msg, FrameError> {
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge);
    }
    serde_json::from_slice(body).map_err(|e| FrameError::Bad(e.to_string()))
}

#[cfg(test)]
#[allow(clippy::assertions_on_result_states, reason = "tests")]
mod tests {
    use super::*;
    use crate::live::queue::QueueItem;

    fn anchor() -> Anchor {
        Anchor { epoch: 1, seq: 2, queue_version: 3, item_id: Some("i".into()), track_id: Some("123".into()), position_ms: 1_000, host_mono_ns: 5_000_000_000, playing: true, preparing: false }
    }

    #[test]
    fn frame_round_trip() {
        let m = Msg::Anchor(anchor());
        let f = encode(&m).unwrap();
        let n = frame_len(f[..4].try_into().unwrap()).unwrap();
        assert_eq!(decode(&f[4..4 + n]).unwrap(), m);
    }

    #[test]
    fn unknown_type_and_fields_tolerated() {
        assert_eq!(decode(br#"{"t":"reaction","emoji":"x"}"#).unwrap(), Msg::Unknown);
        assert_eq!(decode(br#"{"t":"ping","id":1,"t0":2,"future":true}"#).unwrap(), Msg::Ping { id: 1, t0: 2 });
        assert!(decode(b"not json").is_err());
    }

    #[test]
    fn full_queue_fits_in_a_frame() {
        let items = (0..crate::live::MAX_QUEUE).map(|_| QueueItem { item_id: crate::live::new_id(), track_id: "123456789".into() }).collect();
        let m = Msg::Snapshot(Snapshot { version: 1, items });
        assert!(encode(&m).is_ok());
    }

    #[test]
    fn guest_control_is_backward_compatible() {
        // A Welcome from an older host has no `guest_control`: locked.
        let a = serde_json::to_value(anchor()).unwrap();
        let old = serde_json::json!({"t":"welcome","proto":1,"session_id":"s","host_name":"h","snapshot":{"version":0,"items":[]},"anchor":a});
        let Msg::Welcome { guest_control, .. } = decode(old.to_string().as_bytes()).unwrap() else { panic!() };
        assert!(!guest_control);
        // Commands round-trip; unknown commands do not break decoding.
        let m = Msg::Command { cmd: GuestCommand::Enqueue { track_ids: vec!["1".into()] }, next: false };
        let f = encode(&m).unwrap();
        assert_eq!(decode(&f[4..]).unwrap(), m);
        assert_eq!(decode(br#"{"t":"command","cmd":{"c":"shuffle"}}"#).unwrap(), Msg::Command { cmd: GuestCommand::Unknown, next: false });
        assert_eq!(decode(br#"{"t":"control","guest_control":true}"#).unwrap(), Msg::Control { guest_control: true });
    }

    #[test]
    fn seek_command_round_trip() {
        let m = Msg::Command { cmd: GuestCommand::Seek { position_ms: 42_000 }, next: false };
        let f = encode(&m).unwrap();
        assert_eq!(serde_json::to_value(&m).unwrap(), serde_json::json!({"t":"command","cmd":{"c":"seek","position_ms":42000}}));
        assert_eq!(decode(&f[4..]).unwrap(), m);
    }

    #[test]
    fn play_next_round_trip_and_compat() {
        #[derive(serde::Deserialize, Debug, PartialEq)]
        #[serde(tag = "t", rename_all = "snake_case")]
        enum OldMsg {
            Command { cmd: GuestCommand },
        }
        let m = Msg::Command { cmd: GuestCommand::Enqueue { track_ids: vec!["1".into(), "2".into()] }, next: true };
        let f = encode(&m).expect("test");
        assert_eq!(decode(&f[4..]).expect("test"), m);
        // Plain enqueue keeps the old wire shape, so older hosts see no change.
        let plain = Msg::Command { cmd: GuestCommand::Enqueue { track_ids: vec!["1".into()] }, next: false };
        assert_eq!(serde_json::to_value(&plain).expect("test"), serde_json::json!({"t":"command","cmd":{"c":"enqueue","track_ids":["1"]}}));
        // Queue edits from a newer guest reach an older host as Unknown.
        let mv = serde_json::json!({"t":"command","cmd":{"c":"move","item_id":"a","after":null}});
        assert_eq!(decode(mv.to_string().as_bytes()).unwrap(), Msg::Command { cmd: GuestCommand::Move { item_id: "a".into(), after: None }, next: false });
        // A play-next decoded by an older host is just an enqueue (unknown field ignored).
        let old: OldMsg = serde_json::from_slice(&f[4..]).expect("test");
        assert_eq!(old, OldMsg::Command { cmd: GuestCommand::Enqueue { track_ids: vec!["1".into(), "2".into()] } });
        // Features round-trip; older Welcomes have none.
        let a = serde_json::to_value(anchor()).expect("test");
        let w = serde_json::json!({"t":"welcome","proto":1,"session_id":"s","host_name":"h","snapshot":{"version":0,"items":[]},"anchor":a,"features":["play_next","later"]});
        let Msg::Welcome { features, .. } = decode(w.to_string().as_bytes()).expect("test") else { panic!() };
        assert_eq!(features, vec![FEATURE_PLAY_NEXT.to_owned(), "later".to_owned()]);
    }

    #[test]
    fn ready_round_trip_and_compat() {
        let legacy = br#"{"t":"hello","proto":1,"secret":"s","name":"G"}"#;
        assert!(matches!(decode(legacy).expect("legacy hello"), Msg::Hello { reports_ready: false, .. }));
        let hello = Msg::Hello { proto: 1, secret: "s".into(), name: "G".into(), reports_ready: true };
        assert_eq!(decode(&encode(&hello).expect("hello")[4..]).expect("hello"), hello);
        let m = Msg::Ready { track_ids: vec!["1".into(), "2".into()], target: None, suspended: false };
        let f = encode(&m).expect("test");
        assert_eq!(serde_json::to_value(&m).expect("test"), serde_json::json!({"t":"ready","track_ids":["1","2"]}));
        assert_eq!(decode(&f[4..]).expect("test"), m);
        let target = ReadyTarget { track_id: "1".into(), revision: Some(2) };
        let scoped = Msg::Ready { track_ids: vec!["1".into()], target: Some(target), suspended: false };
        assert_eq!(decode(&encode(&scoped).expect("test")[4..]).expect("test"), scoped);
        // An older host, whose `Msg` has no `Ready`, decodes it as unknown.
        #[derive(serde::Deserialize, Debug, PartialEq)]
        #[serde(tag = "t", rename_all = "snake_case")]
        enum OldMsg {
            Bye,
            #[serde(other)]
            Unknown,
        }
        assert_eq!(serde_json::from_slice::<OldMsg>(&f[4..]).expect("test"), OldMsg::Unknown);
    }

    #[test]
    fn oversized_rejected() {
        assert_eq!(frame_len((MAX_FRAME as u32 + 1).to_be_bytes()), Err(FrameError::TooLarge));
    }

    #[test]
    fn position_extrapolation() {
        let a = anchor();
        assert_eq!(a.position_at(6_000_000_000), 2_000);
        assert_eq!(a.position_at(4_000_000_000), 1_000, "never runs backwards");
        let p = Anchor { playing: false, ..a };
        assert_eq!(p.position_at(60_000_000_000), 1_000);
    }

    #[test]
    fn hostile_anchor_does_not_overflow() {
        let a = Anchor { epoch: 0, seq: 0, queue_version: 0, item_id: None, track_id: None, position_ms: i64::MAX, host_mono_ns: i64::MIN, playing: true, preparing: false };
        assert_eq!(a.position_at(i64::MAX), i64::MAX);
    }
}
