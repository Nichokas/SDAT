//! Host and guest state machines. Pure: the transport feeds them messages and
//! the current monotonic time, and sends whatever they return.

mod guest;
mod host;
#[cfg(test)]
mod tests;

use super::proto::{GuestCommand, Msg};
use super::queue::valid_id;

pub use guest::{DRIFT_FRESH_NS, GuestEvent, GuestLink, GuestPhase, GuestSession, LinkState, Refusal, Target};
pub use host::HostSession;

/// Guests per session in the MVP star topology.
pub const MAX_GUESTS: usize = 8;
/// Host playback changes closer than this are coalesced (seek spam).
pub const DEBOUNCE_NS: i64 = 300_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum To {
    Peer(String),
    All,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Out {
    pub to: To,
    pub msg: Msg,
}

fn to(peer: &str, msg: Msg) -> Out {
    Out { to: To::Peer(peer.to_owned()), msg }
}
/// Whether a catch-up batch fits one frame; otherwise a snapshot is sent.
fn fits_frame(ops: &[super::queue::VersionedOp]) -> bool {
    super::proto::encode(&Msg::Ops { ops: ops.to_vec() }).is_ok()
}
fn all(msg: Msg) -> Out {
    Out { to: To::All, msg }
}

/// Most track ids one `Enqueue` command may carry.
pub const MAX_ENQUEUE: usize = 50;
/// Longest accepted TIDAL track id (digits only).
pub const MAX_TRACK_ID_LEN: usize = 20;
/// Per guest: at most [`CMD_BURST`] commands in any [`CMD_WINDOW_NS`].
pub const CMD_BURST: usize = 5;
pub const CMD_WINDOW_NS: i64 = 2_000_000_000;
/// A guest seek is sent once no newer one came for this long (a scrubber
/// fires many), or after [`SEEK_MAX_HOLD_NS`] of continuous seeking.
pub const SEEK_SETTLE_NS: i64 = 250_000_000;
pub const SEEK_MAX_HOLD_NS: i64 = 1_000_000_000;
/// Accepted commands waiting for the app; older ones are dropped beyond this.
pub const MAX_PENDING_CMDS: usize = 32;

/// A guest command accepted by the host, for the app to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCommand {
    pub peer: String,
    pub name: String,
    pub cmd: GuestCommand,
    /// Guest Play Next: `cmd` is an `Enqueue` whose tracks go right after
    /// the playing one. Insert them at the index from
    /// [`HostSession::play_next_offset`]. Only set when the app enabled it
    /// with [`HostSession::set_play_next`]; otherwise it is a plain enqueue.
    pub next: bool,
}

/// Longest position a guest may ask to seek to (24 h).
pub const MAX_SEEK_MS: i64 = 24 * 3_600_000;

/// Most track ids one [`Msg::Ready`] carries (the loaded track and the next
/// few cached ones).
pub const MAX_READY_TRACKS: usize = 8;
/// Longest a new track waits for guests to have it ready before it starts
/// anyway, so one slow guest cannot stall everyone.
pub const READY_WAIT_NS: i64 = 4_000_000_000;

fn valid_track_id(t: &str) -> bool {
    !t.is_empty() && t.len() <= MAX_TRACK_ID_LEN && t.bytes().all(|b| b.is_ascii_digit())
}

/// Well-formed, distinct track ids, at most [`MAX_READY_TRACKS`].
fn ready_set(track_ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in track_ids {
        if out.len() == MAX_READY_TRACKS {
            break;
        }
        if valid_track_id(&t) && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// Whether `cmd` is well formed: known, for `Enqueue` 1..=[`MAX_ENQUEUE`]
/// TIDAL track ids (ASCII digits, at most [`MAX_TRACK_ID_LEN`]), and for
/// queue edits well-formed entry ids.
pub fn valid_command(cmd: &GuestCommand) -> bool {
    match cmd {
        GuestCommand::Play | GuestCommand::Pause | GuestCommand::Next => true,
        GuestCommand::Enqueue { track_ids } => {
            !track_ids.is_empty() && track_ids.len() <= MAX_ENQUEUE && track_ids.iter().all(|t| valid_track_id(t))
        }
        GuestCommand::Seek { position_ms } => (0..=MAX_SEEK_MS).contains(position_ms),
        GuestCommand::Move { item_id, after } => valid_id(item_id) && after.as_ref().is_none_or(|a| valid_id(a) && a != item_id),
        GuestCommand::Remove { item_id } => valid_id(item_id),
        GuestCommand::Unknown => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestInfo {
    pub peer: String,
    pub name: String,
}

/// Host diagnostics for one guest (see [`HostSession::guest_links`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestLinkInfo {
    pub peer: String,
    pub name: String,
    /// Heard from within [`super::PEER_SILENT_NS`] on an open connection.
    pub reachable: bool,
    pub heard_ago_ms: i64,
}

/// Most entries [`HostSession::replace_queue_entries`] accepts (the app's
/// whole queue; only the first [`super::MAX_QUEUE`] are shared).
pub const MAX_APP_QUEUE: usize = 20_000;

/// Ping burst on join, then one every few seconds.
pub const BURST_PINGS: u64 = 8;
pub const BURST_INTERVAL_NS: i64 = 100_000_000;
pub const PING_INTERVAL_NS: i64 = 3_000_000_000;
/// A queue gap older than this triggers a resync request.
pub const GAP_TIMEOUT_NS: i64 = 2_000_000_000;
/// Minimum time between two answered `Resync`s from one guest. Below
/// [`GAP_TIMEOUT_NS`], so an honest guest's retry is always answered.
pub const RESYNC_MIN_NS: i64 = 500_000_000;
/// How long a guest waits for `Welcome` before retrying `Hello`. Above
/// [`RESYNC_MIN_NS`], so a reconnect whose first `Hello` was rate-limited
/// while the old connection was still open recovers on the next try.
pub const HELLO_RETRY_NS: i64 = 2 * RESYNC_MIN_NS;
