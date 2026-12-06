//! Reading TIDAL's HLS playlists before a track is played or cached.

use std::fmt::Write;
use std::hint::black_box;

use tonearm_core::audio_cache::hls;
use url::Url;

fn main() {
    divan::main();
}

/// Segments: a 4 minute track in 4 s segments, and a long DJ mix.
const SEGMENTS: [usize; 2] = [60, 900];

const BASE: &str = "https://sp-ad-cf.audio.tidal.com/mediatracks/GiQKIGFhYmJjY2RkZWVmZjAwMTEyMjMzNDQ1NTY2Nzc4ODk5/0.m3u8?token=1700000000~ZmFrZXRva2Vu";

fn media_playlist(n: usize) -> String {
    let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4?token=abc\"\n");
    for i in 0..n {
        if i > 0 && i % 300 == 0 {
            out.push_str("#EXT-X-DISCONTINUITY\n");
        }
        writeln!(out, "#EXTINF:4.{:03},\nsegment-{i}.mp4?token=abc", i % 1000).expect("write to String");
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

const MASTER: &str = "#EXTM3U
#EXT-X-VERSION:7
#EXT-X-INDEPENDENT-SEGMENTS
#EXT-X-STREAM-INF:BANDWIDTH=48000,AVERAGE-BANDWIDTH=46000,CODECS=\"mp4a.40.5\"
heaacv1/0.m3u8?token=abc
#EXT-X-STREAM-INF:BANDWIDTH=321000,AVERAGE-BANDWIDTH=320000,CODECS=\"mp4a.40.2\"
aaclc/0.m3u8?token=abc
#EXT-X-STREAM-INF:BANDWIDTH=1411000,AVERAGE-BANDWIDTH=1100000,CODECS=\"flac\"
flac/0.m3u8?token=abc
#EXT-X-STREAM-INF:BANDWIDTH=4608000,AVERAGE-BANDWIDTH=3500000,CODECS=\"flac\"
flac_hires/0.m3u8?token=abc
";

#[divan::bench(args = SEGMENTS)]
fn media(bencher: divan::Bencher, n: usize) {
    let text = media_playlist(n);
    let base = Url::parse(BASE).expect("base URL");
    assert_eq!(hls::media(&text, Some(&base)).expect("playlist parses").segments.len(), n);
    bencher.bench(|| hls::media(black_box(&text), Some(&base)).expect("playlist parses"));
}

#[divan::bench]
fn best_variant(bencher: divan::Bencher) {
    let base = Url::parse(BASE).expect("base URL");
    bencher.bench(|| hls::best_variant(black_box(MASTER), Some(&base)).expect("has variants"));
}

#[divan::bench(args = SEGMENTS)]
fn local_playlist(bencher: divan::Bencher, n: usize) {
    let base = Url::parse(BASE).expect("base URL");
    let segments = hls::media(&media_playlist(n), Some(&base)).expect("playlist parses").segments;
    let sizes: Vec<u64> = (0..=n as u64).map(|i| 180_000 + i * 37 % 20_000).collect();
    bencher.bench(|| hls::local_playlist(black_box("track.mp4"), black_box(&segments), black_box(&sizes)));
}
