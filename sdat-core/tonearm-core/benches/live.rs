//! Listen Together: the shared queue the host keeps and the frames it sends to every guest.

use std::hint::black_box;

use tonearm_core::live::proto::{self, Anchor, Msg};
use tonearm_core::live::queue::{GuestQueue, HostQueue, Op, OpKind, QueueItem};

fn main() {
    divan::main();
}

/// Queue lengths: an album, and the largest queue a session accepts (`MAX_QUEUE`).
const SIZES: [usize; 2] = [50, tonearm_core::live::MAX_QUEUE];

fn items(n: usize, prefix: &str) -> Vec<QueueItem> {
    (0..n).map(|i| QueueItem { item_id: format!("{prefix}-{i:08x}-4c1f-9a2b"), track_id: format!("{}", 100_000_000 + i * 7919) }).collect()
}

fn host_with(n: usize) -> HostQueue {
    let mut host = HostQueue::new();
    host.apply(Op { op_id: "replace".into(), kind: OpKind::Replace { items: items(n, "item") } }).expect("replace applies");
    host
}

fn welcome(n: usize) -> Msg {
    Msg::Welcome {
        proto: 1,
        session_id: "session-6f1d2c".into(),
        host_name: "Living room".into(),
        snapshot: host_with(n).snapshot(),
        anchor: Anchor { epoch: 1, seq: 42, queue_version: 1, item_id: Some("item-00000000-4c1f-9a2b".into()), track_id: Some("100000000".into()), position_ms: 61_250, host_mono_ns: 5_000_000_000, playing: true, preparing: false },
        guest_control: true,
        features: vec!["play_next".into()],
    }
}

/// Encoding the `Welcome` a joining guest gets, which carries the whole queue.
#[divan::bench(args = SIZES)]
fn encode_welcome(bencher: divan::Bencher, n: usize) {
    let msg = welcome(n);
    bencher.bench(|| proto::encode(black_box(&msg)).expect("fits in a frame"));
}

/// Decoding that `Welcome` on the guest.
#[divan::bench(args = SIZES)]
fn decode_welcome(bencher: divan::Bencher, n: usize) {
    let frame = proto::encode(&welcome(n)).expect("fits in a frame");
    let body = &frame[4..];
    bencher.bench(|| proto::decode(black_box(body)).expect("decodes"));
}

/// The host validating and applying a guest's "play next" insert into a full queue.
#[divan::bench(args = SIZES)]
fn host_insert(bencher: divan::Bencher, n: usize) {
    let host = host_with(n - 10);
    let after = Some(format!("item-{:08x}-4c1f-9a2b", 3));
    bencher.with_inputs(|| host.clone()).bench_local_refs(|host| {
        host.apply(Op { op_id: "insert".into(), kind: OpKind::Insert { after: after.clone(), items: items(10, "new") } }).expect("insert applies")
    });
}

/// A guest checking and loading a snapshot of the host's queue.
#[divan::bench(args = SIZES)]
fn guest_apply_snapshot(bencher: divan::Bencher, n: usize) {
    let snapshot = host_with(n).snapshot();
    bencher
        .with_inputs(|| (GuestQueue::new(), snapshot.clone()))
        .bench_local_values(|(mut guest, snapshot)| {
            guest.apply_snapshot(snapshot);
            guest
        });
}
