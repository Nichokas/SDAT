//! Listen Together: shared listening sessions.
//!
//! Every listener plays through their own TIDAL account; only metadata
//! (track ids, queue, position, play state) travels between devices.
//! The host is authoritative: it orders every change with a sequence number
//! and guests follow. This module is transport-agnostic and fully
//! deterministic (time is always passed in), so the desktop app and the iOS
//! app share exactly the same protocol and sync rules.
//!
//! All times are monotonic nanoseconds (never wall clock). Each side uses its
//! own monotonic base; the guest maps host time with [`clock::ClockSync`].

#![allow(clippy::missing_panics_doc, reason = "expects guard invariants checked just before")]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "nanosecond values stay far below 2^52")]

pub mod clock;
pub mod drift;
#[cfg(feature = "live-net")]
pub mod net;
pub mod proto;
pub mod queue;
pub mod session;
pub mod ticket;

/// Bumped on incompatible protocol changes. Peers with another major version
/// are rejected with [`proto::RejectReason::IncompatibleVersion`].
pub const PROTO_VERSION: u32 = 1;
/// QUIC ALPN of the protocol.
pub const ALPN: &[u8] = b"sdat-live/1";
/// Maximum queue length shared in a session.
pub const MAX_QUEUE: usize = 500;
/// Maximum size of one encoded message.
pub const MAX_FRAME: usize = 64 * 1024;
/// Host heartbeat period, silent-stream reconnect trigger, peer-silence threshold, and give-up timeouts.
pub const HEARTBEAT_NS: i64 = 2_000_000_000;
pub const SILENT_RECONNECT_NS: i64 = 5_000_000_000;
/// Host considers a joined guest unreachable after this long without any message (> 2x guest ping interval).
pub const PEER_SILENT_NS: i64 = 7_000_000_000;
/// Guest: no host message for this long (1.5 heartbeats) means the link is probably down.
///
/// Commands are then refused instead of vanishing into a dead stream, and
/// offline playback may move on to the next track.
pub const HOST_QUIET_NS: i64 = 3_000_000_000;
pub const JOIN_TIMEOUT_NS: i64 = 15_000_000_000;
/// Host: how long a silent or dropped guest is kept (and counts as unreachable).
pub const HOST_TIMEOUT_NS: i64 = 120_000_000_000;
/// Guest: how long a joined guest keeps reconnecting before giving up.
///
/// Longer than [`HOST_TIMEOUT_NS`]: a guest back from a long dead zone is
/// welcomed again (a fresh `Hello` after the host forgot it) and resyncs.
pub const GUEST_RETRY_NS: i64 = 600_000_000_000;

/// How many of the host's upcoming tracks a guest keeps whole in its audio cache.
pub const GUEST_FILL_AHEAD: usize = 3;

/// Tracks a guest downloads whole into its audio cache, most urgent first.
///
/// The `playing` one comes first: its stream buffers only about a minute ahead, so a dead zone would cut it off
/// mid-song. The next [`GUEST_FILL_AHEAD`] of `upcoming` follow. Callers skip the ones already on disk.
pub fn guest_fills(playing: Option<&str>, upcoming: &[String]) -> Vec<String> {
    let mut out: Vec<String> = playing.map(str::to_owned).into_iter().collect();
    for id in upcoming.iter().take(GUEST_FILL_AHEAD) {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// Random 128-bit id as 32 hex chars (queue entries, ops, sessions).
pub fn new_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Process-wide monotonic clock in nanoseconds (shared base for every caller in
/// this process, including Swift through the FFI).
pub fn mono_now_ns() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static BASE: OnceLock<Instant> = OnceLock::new();
    i64::try_from(BASE.get_or_init(Instant::now).elapsed().as_nanos()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_guest_fills_the_playing_track_before_the_next_ones() {
        assert_eq!(guest_fills(Some("now"), &ids(&["a", "b", "c", "d"])), ids(&["now", "a", "b", "c"]));
        assert_eq!(guest_fills(None, &ids(&["a", "b"])), ids(&["a", "b"]));
        // The same song queued again is one file.
        assert_eq!(guest_fills(Some("a"), &ids(&["a", "b", "b"])), ids(&["a", "b"]));
    }
}
