//! Decoding a page of TIDAL `OpenAPI` (JSON:API) tracks into the domain model: what every
//! album, playlist, favourites and search list does with each page it fetches.

use std::fmt::Write;
use std::hint::black_box;

use tonearm_core::api::openapi::{self, Relationships};
use tonearm_core::model::{Track, track_from_openapi};

fn main() {
    divan::main();
}

/// Page sizes: one TIDAL page, and a large playlist read in a few pages.
const SIZES: [usize; 2] = [20, 100];

/// A playlist items page with `n` tracks, each with two artists, an album shared by four tracks, and
/// their artworks, the way `items.artists.profileArt` and `items.albums.coverArt` include them.
fn playlist_page(n: usize) -> String {
    let artwork = |id: &str| {
        format!(
            r#"{{"id":"{id}","type":"artworks","attributes":{{"mediaType":"IMAGE","files":[{{"href":"https://resources.tidal.com/images/{id}/1280x1280.jpg","meta":{{"width":1280,"height":1280}}}},{{"href":"https://resources.tidal.com/images/{id}/640x640.jpg","meta":{{"width":640,"height":640}}}},{{"href":"https://resources.tidal.com/images/{id}/320x320.jpg","meta":{{"width":320,"height":320}}}},{{"href":"https://resources.tidal.com/images/{id}/160x160.jpg","meta":{{"width":160,"height":160}}}},{{"href":"https://resources.tidal.com/images/{id}/80x80.jpg","meta":{{"width":80,"height":80}}}}]}}}}"#
        )
    };
    let mut data = Vec::new();
    let mut included = Vec::new();
    for i in 0..n {
        let track = 100_000 + i;
        let album = 200_000 + i / 4;
        // A main artist on every two tracks, and a featured artist of its own on each.
        let (a1, a2) = (300_000 + i / 2, 400_000 + i);
        data.push(format!(
            r#"{{"id":"{track}","type":"tracks","meta":{{"itemId":"item-{i}","addedAt":"2026-10-31T11:40:28.832Z","addedBy":null}}}}"#
        ));
        included.push(format!(
            r#"{{"id":"{track}","type":"tracks","attributes":{{"title":"Song number {i}","version":null,"isrc":"USRC1{track}","duration":"PT3M{s}S","copyright":{{"text":"(p) 2019 Some Label"}},"explicit":{explicit},"key":"Ab","keyScale":"MINOR","bpm":94.0,"popularity":0.8,"accessType":"PUBLIC","availability":["STREAM","DJ"],"mediaTags":["LOSSLESS","HIRES_LOSSLESS"],"toneTags":[],"externalLinks":[{{"href":"https://tidal.com/browse/track/{track}","meta":{{"type":"TIDAL_SHARING"}}}}],"spotlighted":false,"createdAt":"2019-01-17T05:05:30Z"}},"relationships":{{"albums":{{"data":[{{"id":"{album}","type":"albums"}}],"links":{{"self":"/tracks/{track}/relationships/albums"}}}},"artists":{{"data":[{{"id":"{a1}","type":"artists"}},{{"id":"{a2}","type":"artists"}}],"links":{{"self":"/tracks/{track}/relationships/artists"}}}}}}}}"#,
            s = i % 60,
            explicit = i % 3 == 0,
        ));
        // JSON:API lists each included object once, however many tracks point at it.
        if i % 4 == 0 {
            included.push(format!(
                r#"{{"id":"{album}","type":"albums","attributes":{{"title":"Album {album}","barcodeId":"0602{album}","numberOfVolumes":1,"numberOfItems":12,"duration":"PT45M13S","explicit":false,"releaseDate":"2019-01-23","copyright":{{"text":"(c) 2019 Some Label"}},"popularity":0.5,"accessType":"PUBLIC","availability":["STREAM"],"mediaTags":["LOSSLESS"],"type":"ALBUM","albumType":"ALBUM"}},"relationships":{{"coverArt":{{"data":[{{"id":"cover-{album}","type":"artworks"}}],"links":{{"self":"/albums/{album}/relationships/coverArt"}}}}}}}}"#
            ));
            included.push(artwork(&format!("cover-{album}")));
        }
        let new_artists = if i % 2 == 0 { vec![a1, a2] } else { vec![a2] };
        for a in new_artists {
            included.push(format!(
                r#"{{"id":"{a}","type":"artists","attributes":{{"name":"Artist {a}","popularity":0.7,"spotlighted":false,"contributionsEnabled":true,"externalLinks":[]}},"relationships":{{"profileArt":{{"data":[{{"id":"profile-{a}","type":"artworks"}}],"links":{{"self":"/artists/{a}/relationships/profileArt"}}}}}}}}"#
            ));
            included.push(artwork(&format!("profile-{a}")));
        }
    }
    let mut out = String::new();
    write!(
        out,
        r#"{{"data":[{}],"included":[{}],"links":{{"self":"/playlists/p/relationships/items","next":"/playlists/p/relationships/items?page%5Bcursor%5D=abc","meta":{{"nextCursor":"abc"}}}}}}"#,
        data.join(","),
        included.join(",")
    )
    .expect("write to String");
    out
}

fn resolve(r: &Relationships) -> Vec<Track> {
    r.included.tracks(&r.data).iter().map(track_from_openapi).collect()
}

/// Bytes off the wire to a decoded `Relationships` response (null stripping, included index).
#[divan::bench(args = SIZES)]
fn decode_page(bencher: divan::Bencher, n: usize) {
    let page = playlist_page(n);
    bencher.bench(|| openapi::from_slice_lenient::<Relationships>(black_box(page.as_bytes())).expect("page decodes"));
}

/// A decoded response to domain `Track`s with their artists, album and covers.
#[divan::bench(args = SIZES)]
fn resolve_tracks(bencher: divan::Bencher, n: usize) {
    let page: Relationships = openapi::from_slice_lenient(playlist_page(n).as_bytes()).expect("page decodes");
    assert_eq!(resolve(&page).len(), n);
    bencher.bench(|| resolve(black_box(&page)));
}

/// Both steps, as a paginator does for each page.
#[divan::bench(args = SIZES)]
fn decode_and_resolve_page(bencher: divan::Bencher, n: usize) {
    let page = playlist_page(n);
    bencher.bench(|| {
        let r: Relationships = openapi::from_slice_lenient(black_box(page.as_bytes())).expect("page decodes");
        resolve(&r)
    });
}

#[divan::bench]
fn parse_iso8601_duration() -> Option<std::time::Duration> {
    openapi::parse_iso8601_duration(black_box("P1DT2H34M56S"))
}
