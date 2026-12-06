//! The desktop player's queue of the playing list: every change republishes the upcoming tracks to the queue view.

use std::hint::black_box;
use std::time::Duration;

use tonearm_core::api::openapi::{ArtworkAttributes, ArtworkData, ArtworkFile, ArtworkFileMeta, Artworks};
use tonearm_core::model::{AlbumInfo, ArtistInfo, CoverSource, Track, TrackInfo};
use tonearm_core::playqueue::DurableQueue;

fn main() {
    divan::main();
}

/// Upcoming tracks: an album, and a long playlist or favourites played in full.
const SIZES: [usize; 2] = [20, 2000];

/// One page of a list loaded while it plays.
const PAGE: usize = 100;

/// The five sizes TIDAL lists for each cover.
fn artworks(id: &str) -> CoverSource {
    let files = [1280, 640, 320, 160, 80]
        .into_iter()
        .map(|px| ArtworkFile { href: format!("https://resources.tidal.com/images/{id}/{px}x{px}.jpg"), meta: ArtworkFileMeta { width: px, height: px } })
        .collect();
    CoverSource::Artworks(Artworks(vec![ArtworkData { id: id.into(), type_: "artworks".into(), attributes: ArtworkAttributes { files, media_type: "IMAGE".into() } }]))
}

fn tracks(n: usize, from: usize) -> Vec<Track> {
    (from..from + n)
        .map(|i| {
            let artist = |a: usize| ArtistInfo { id: a.to_string(), name: format!("Artist {a}"), cover: artworks(&format!("profile-{a}")) };
            let album = 200_000 + i / 12;
            Track {
                info: TrackInfo { id: (100_000 + i).to_string(), title: format!("Song number {i}"), duration: Duration::from_secs(180 + i as u64 % 60), streamable: true, ..TrackInfo::default() },
                artists: vec![artist(300_000 + i / 12), artist(400_000 + i)],
                album: Some(AlbumInfo { id: album.to_string(), title: format!("Album {album}"), cover: artworks(&format!("cover-{album}")), ..AlbumInfo::default() }),
                playlist_item_id: Some(format!("item-{i}")),
            }
        })
        .collect()
}

fn queue_of(tracks: Vec<Track>) -> DurableQueue {
    let queue = DurableQueue::default();
    queue.set(tracks);
    queue
}

/// Moving on to the next track, as at the end of each one.
#[divan::bench(args = SIZES)]
fn pop(bencher: divan::Bencher, n: usize) {
    let list = tracks(n, 0);
    bencher.with_inputs(|| queue_of(list.clone())).bench_local_refs(|queue| queue.pop().expect("queue has tracks"));
}

/// Turning shuffle on.
#[divan::bench(args = SIZES)]
fn shuffle(bencher: divan::Bencher, n: usize) {
    let list = tracks(n, 0);
    bencher.with_inputs(|| queue_of(list.clone())).bench_local_refs(|queue| queue.shuffle(black_box(""), &[]));
}

/// Appending the next page of the playing list, skipping tracks already in it.
#[divan::bench(args = SIZES)]
fn extend_page(bencher: divan::Bencher, n: usize) {
    let (list, page) = (tracks(n, 0), tracks(PAGE, n));
    bencher.with_inputs(|| queue_of(list.clone())).bench_local_refs(|queue| queue.extend(black_box(&page)));
}
