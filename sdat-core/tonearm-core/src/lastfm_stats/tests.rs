use super::*;
use compute::GenrePoint;
use fetch::{CHART_CAP, Key, Scrobble};
use serde_json::json;

const STAR: &str = "https://lastfm-img.freetls.fastly.net/i/u/300x300/2a96cbd8b46e442fc41c2b86b821562f.png";
const COVER: &str = "https://lastfm-img.freetls.fastly.net/i/u/300x300/0f5f92ae2311e6a40427e4303d8c44bd.jpg";

fn entry(artist: &str, name: &str, plays: u32) -> ChartEntry {
    ChartEntry { name: name.into(), artist: artist.into(), plays }
}

fn artists(plays: &[(&str, u32)]) -> Chart {
    Chart { entries: plays.iter().map(|&(n, p)| entry("", n, p)).collect() }
}

#[test]
fn placeholder_star_is_no_image() {
    let sizes = |large: &str| json!([{"size": "small", "#text": "https://lastfm-img.freetls.fastly.net/i/u/34s/x.jpg"}, {"size": "extralarge", "#text": large}]);
    assert_eq!(fetch::image_url(&sizes(COVER)), Some(COVER.to_string()));
    assert_eq!(fetch::image_url(&sizes(STAR)), None);
    assert_eq!(fetch::image_url(&json!([{"size": "small", "#text": COVER}, {"size": "large", "#text": ""}])), Some(COVER.to_string()));
    assert_eq!(fetch::image_url(&json!([])), None);
}

#[test]
fn charts_parse_lists_and_lone_entries() {
    let albums = json!({"weeklyalbumchart": {"album": [
        {"artist": {"mbid": "", "#text": "Mira Lane"}, "name": "Harbour Lights", "playcount": "14", "@attr": {"rank": "1"}},
        {"artist": {"mbid": "", "#text": "Saint Ivory"}, "name": "Glass Hours", "playcount": "9", "@attr": {"rank": "2"}}
    ], "@attr": {"from": "1", "to": "2"}}});
    let chart = fetch::parse_chart(&albums, ChartKind::Album);
    assert_eq!(chart.entries, [entry("Mira Lane", "Harbour Lights", 14), entry("Saint Ivory", "Glass Hours", 9)]);
    assert!(!chart.is_capped());
    let lone = json!({"weeklyartistchart": {"artist": {"name": "Harbour Kids", "playcount": "3"}, "@attr": {}}});
    assert_eq!(fetch::parse_chart(&lone, ChartKind::Artist).entries, [entry("", "Harbour Kids", 3)]);
    let empty = json!({"weeklytrackchart": {"track": [], "@attr": {}}});
    assert_eq!(fetch::parse_chart(&empty, ChartKind::Track), Chart::default());
}

#[test]
fn recent_tracks_mark_the_playing_one() {
    let v = json!({"recenttracks": {"track": [
        {"artist": {"#text": "Nova Reyes"}, "name": "Night Drive", "album": {"#text": "Afterglow"}, "image": [{"size": "extralarge", "#text": COVER}], "@attr": {"nowplaying": "true"}},
        {"artist": {"#text": "The Lanterns"}, "name": "Low Tide", "album": {"#text": ""}, "image": [{"size": "extralarge", "#text": STAR}], "date": {"uts": "1795857963", "#text": ""}}
    ], "@attr": {"total": "421", "totalPages": "3", "page": "1", "perPage": "200"}}});
    let page = fetch::parse_recent(&v);
    assert_eq!((page.total, page.total_pages), (421, 3));
    assert_eq!(page.scrobbles[0], Scrobble { artist: "Nova Reyes".into(), name: "Night Drive".into(), album: "Afterglow".into(), image: Some(COVER.into()), at: None });
    assert_eq!((page.scrobbles[1].at, page.scrobbles[1].image.as_ref()), (Some(1_795_857_963), None));
}

fn played_at(times: &[i64]) -> Vec<Scrobble> {
    times.iter().map(|&t| Scrobble { artist: String::new(), name: String::new(), album: String::new(), image: None, at: Some(t) }).collect()
}

#[test]
fn clock_buckets_by_local_hour_and_scales_a_sample() {
    // 23:30 UTC is 00:30 in Madrid, 18:30 in New York; the playing track has no time and is left out.
    let mut scrobbles = played_at(&[23 * 3600 + 1800, 23 * 3600 + 1900, 9 * 3600]);
    scrobbles.push(Scrobble { at: None, ..scrobbles[0].clone() });
    let madrid = compute::hours(&scrobbles, 3600, 3);
    assert_eq!((madrid.len(), madrid[0], madrid[10], madrid.iter().sum::<u32>()), (24, 2, 1, 3));
    assert_eq!(compute::hours(&scrobbles, -5 * 3600, 3)[18], 2);
    // Three sampled scrobbles out of 300 stand for 100 each.
    let sampled = compute::hours(&scrobbles, 0, 300);
    assert_eq!((sampled[23], sampled[9]), (200, 100));
}

#[test]
fn bars_count_the_scrobbles_from_their_start_up_to_their_end() {
    let days = [Range { from: 0, to: 86_400 }, Range { from: 86_400, to: 172_800 }, Range { from: 172_800, to: 259_200 }];
    let mut scrobbles = played_at(&[0, 86_399, 86_400, 100_000, 300_000]);
    scrobbles.push(Scrobble { at: None, ..scrobbles[0].clone() });
    assert_eq!(compute::bar_counts(&days, &scrobbles), [2, 2, 0]);
}

#[test]
fn clock_reads_every_page_or_ten_spread_ones() {
    assert_eq!(compute::clock_pages(0), (vec![], false));
    assert_eq!(compute::clock_pages(4), (vec![1, 2, 3, 4], false));
    assert!(!compute::clock_pages(10).1);
    let (pages, sampled) = compute::clock_pages(100);
    assert!(sampled);
    assert_eq!(pages, [1, 12, 23, 34, 45, 56, 67, 78, 89, 100]);
}

#[test]
fn listening_time_uses_the_mean_known_length_of_a_play() {
    // Three plays of a 200 s track and one of a 400 s one; the track of unknown length is left out.
    let mean = compute::mean_duration(&[(3, 200), (5, 0), (1, 400)]);
    assert_eq!(mean, Some(250.0));
    assert_eq!((compute::listening_secs(10, mean), compute::listening_secs(3, mean)), (2500, 750));
    assert_eq!(compute::listening_secs(10, compute::mean_duration(&[(4, 0)])), 0);
    assert_eq!(compute::mean_duration(&[]), None);
}

fn tags(t: &[&str]) -> Vec<String> {
    t.iter().map(|&t| t.to_string()).collect()
}

#[test]
fn genre_shares_weigh_three_real_tags_by_plays() {
    let earlier: GenrePoint = vec![(10, tags(&["Indie", "dream pop", "2010s"]))];
    let this: GenrePoint = vec![
        (30, tags(&["indie", "seen live", "90s", "1994", "folk", "synthpop"])),
        (10, tags(&["Dream Pop", "indie", "shoegaze", "ambient"])),
    ];
    let series = compute::genres(&[earlier, this]);
    let names: Vec<&str> = series.iter().map(|g| g.name.as_str()).collect();
    // Weights now: indie 40, folk 30, synthpop 30, dream pop 10, shoegaze 10 (ambient is the fourth tag); total 120.
    assert_eq!(names, ["indie", "folk", "synthpop", "dream pop", "shoegaze"]);
    assert_eq!(series[0].shares, [0.5, 40.0 / 120.0]);
    assert_eq!(series[3].shares, [0.5, 10.0 / 120.0]);
    assert_eq!(series[1].shares, [0.0, 0.25]);
    assert_eq!(compute::genres(&[]), []);
}

#[test]
fn discoveries_are_what_the_history_lacks() {
    let candidates = [entry("", "Mira Lane", 20), entry("", "Wren Okafor", 14), entry("", "Saint Ivory", 3)];
    let history = artists(&[("mira lane", 400)]);
    let new: Vec<&str> = compute::new_entries(&candidates, &history, None).iter().map(|e| e.name.as_str()).collect();
    assert_eq!(new, ["Wren Okafor", "Saint Ivory"]);
    assert_eq!(compute::share(new.len(), candidates.len()), 2.0 / 3.0);
}

#[test]
fn a_capped_history_checks_all_time_plays() {
    let candidates = [entry("", "Wren Okafor", 14), entry("", "Saint Ivory", 3), entry("", "Nova Reyes", 5), entry("", "The Lanterns", 2)];
    let mut history = artists(&[]);
    history.entries = (0..CHART_CAP).map(|i| entry("", &format!("Old Band {i}"), 1)).collect();
    assert!(history.is_capped());
    let since = artists(&[("Wren Okafor", 14), ("Saint Ivory", 3), ("Nova Reyes", 6)]);
    // Saint Ivory had 8 plays before the period; Wren Okafor's and Nova Reyes's all come from it; The Lanterns is unknown.
    let all_time: BTreeMap<Key, u32> = [("Wren Okafor", 14), ("Saint Ivory", 11), ("Nova Reyes", 6)].iter().map(|&(n, p)| (fetch::key("", n), p)).collect();
    let new: Vec<&str> = compute::new_entries(&candidates, &history, Some(CappedCheck { all_time: &all_time, since: &since })).iter().map(|e| e.name.as_str()).collect();
    assert_eq!(new, ["Wren Okafor", "Nova Reyes", "The Lanterns"]);
    // A capped chart since the period's start that leaves Wren Okafor out still counts the period's own plays.
    let mut since = artists(&[]);
    since.entries = (0..CHART_CAP).map(|i| entry("", &format!("Other Band {i}"), 20)).collect();
    let new: Vec<&str> = compute::new_entries(&candidates, &history, Some(CappedCheck { all_time: &all_time, since: &since })).iter().map(|e| e.name.as_str()).collect();
    assert_eq!(new, ["Wren Okafor", "The Lanterns"]);
    // Albums and tracks absent from a capped history count as new.
    assert_eq!(compute::new_entries(&candidates, &history, None).len(), 4);
}

fn value(metrics: &[FingerprintMetric], kind: FingerprintKind) -> (f32, f32) {
    metrics.iter().find(|m| m.kind == kind).map_or((-1.0, -1.0), |m| (m.value, m.previous))
}

#[test]
fn fingerprint_compares_with_the_previous_period() {
    let this = Habits { buckets: vec![10, 0, 30, 0], scrobbles: 40, new_artist_plays: 10, top5_artist_plays: 30, unique_tracks: 30 };
    let previous = Habits { buckets: vec![5, 5, 5, 5, 5, 5, 5], scrobbles: 35, new_artist_plays: 0, top5_artist_plays: 35, unique_tracks: 35 };
    let f = compute::fingerprint(&this, &previous);
    assert_eq!(f.iter().map(|m| m.kind).collect::<Vec<_>>(), [
        FingerprintKind::Consistency,
        FingerprintKind::DiscoveryRate,
        FingerprintKind::Variance,
        FingerprintKind::Concentration,
        FingerprintKind::ReplayRate
    ]);
    assert_eq!(value(&f, FingerprintKind::Consistency), (50.0, 100.0));
    assert_eq!(value(&f, FingerprintKind::DiscoveryRate), (25.0, 0.0));
    // Buckets 10, 0, 30, 0: mean 10, standard deviation sqrt(150) = 12.2, so the variation caps at 1.
    assert_eq!(value(&f, FingerprintKind::Variance), (100.0, 0.0));
    assert_eq!(value(&f, FingerprintKind::Concentration), (75.0, 100.0));
    assert_eq!(value(&f, FingerprintKind::ReplayRate), (25.0, 0.0));
    let steady = Habits { buckets: vec![10, 20], ..Habits::default() };
    assert!((value(&compute::fingerprint(&steady, &Habits::default()), FingerprintKind::Variance).0 - 100.0 / 3.0).abs() < 1e-3);
    assert!(compute::fingerprint(&Habits::default(), &Habits::default()).iter().all(|m| m.value == 0.0));
}

#[test]
fn mainstream_maps_listeners_on_a_log_scale() {
    let score = |artists: &[(u32, u64)]| compute::mainstream_score(artists);
    assert_eq!(score(&[(5, 1_000)]), Some(0.0));
    assert_eq!(score(&[(5, 10)]), Some(0.0));
    assert_eq!(score(&[(5, 900_000_000)]), Some(100.0));
    let mid = score(&[(1, 1_000), (1, 10_000_000)]).unwrap_or(-1.0);
    assert!((mid - 1.0 / 3.7 * 200.0).abs() < 1e-3, "{mid}");
    assert!((score(&[(3, 100_000), (0, 10)]).unwrap_or(-1.0) - 2.0 / 3.7 * 100.0).abs() < 1e-3);
    assert_eq!(score(&[]), None);
    assert_eq!(score(&[(0, 5_000)]), None);
}

#[test]
fn decade_tags_and_buckets() {
    assert_eq!(["90s", "1990s", "80's", "00s", "20s", "30s", "1994", "rock", "s"].map(|t| compute::decade_of_tag(t, 2026)), [
        Some(1990),
        Some(1990),
        Some(1980),
        Some(2000),
        Some(2020),
        Some(1930),
        None,
        None,
        None
    ]);
    let (a, b, c) = (entry("Mira Lane", "Harbour Lights", 9), entry("Saint Ivory", "Glass Hours", 12), entry("Nova Reyes", "Afterglow", 4));
    let d = compute::decades(&[(&b, Some(2023)), (&a, Some(2021)), (&c, Some(1994)), (&entry("Kai", "Untagged", 50), None)]);
    assert_eq!(d, [
        Decade { start_year: 1990, scrobbles: 4, top_album: "Afterglow".into() },
        Decade { start_year: 2020, scrobbles: 21, top_album: "Glass Hours".into() }
    ]);
}

#[test]
fn release_year_needs_the_album_title_not_just_the_artist() {
    let album = |artist: &str, title: &str, year: i32| crate::model::Album {
        info: crate::model::AlbumInfo { title: title.into(), released_at: chrono::NaiveDate::from_ymd_opt(year, 5, 1), ..Default::default() },
        artists: vec![crate::model::ArtistInfo { name: artist.into(), ..Default::default() }],
        count: 10,
    };
    let hits = [album("Mira Lane", "Glass Hours", 2024), album("Saint Ivory", "Harbour Lights", 2001), album("Mira Lane", "Harbour Lights (Deluxe Edition)", 1998)];
    assert_eq!(fetch::release_year(&hits, "mira lane", "Harbour Lights - Remastered 2011"), Some(1998));
    assert_eq!(fetch::release_year(&hits, "Mira Lane", "Night Drive"), None);
    let hits = [album("Harbour Kids", "Harbour Kids (Blue Album)", 1994), album("Harbour Kids", "Harbour Kids (Green Album)", 2001)];
    assert_eq!(fetch::release_year(&hits, "Harbour Kids", "harbour kids (green album)"), Some(2001));
    assert_eq!(fetch::release_year(&hits, "Harbour Kids", "Harbour Kids (Red Album)"), Some(1994));
    let hits = [album("Nova Reyes", "Ölfus", 2015)];
    assert_eq!(fetch::release_year(&hits, "NOVA REYES", "ÖLFUS"), Some(2015));
    let hits = [album("Öra", "Ölfus", 2015)];
    assert_eq!(fetch::release_year(&hits, "ÖRA", "Ölfus"), Some(2015));
}

fn friend(name: &str, scrobbles: u32) -> FriendStats {
    FriendStats { name: name.into(), image_url: None, is_you: name == "Wren", scrobbles, artists: 0, rank: 0, previous_rank: 0, top_artist: None, now_playing: None }
}

#[test]
fn leaderboard_ranks_by_scrobbles_then_name() {
    let people = vec![(friend("Sam", 120), 40), (friend("Wren", 300), 90), (friend("maya", 120), 200), (friend("Leo", 50), 90)];
    let ranked: Vec<(String, u32, u32)> = compute::ranked(people).into_iter().map(|f| (f.name, f.rank, f.previous_rank)).collect();
    // Before: Maya 200, then Leo and Wren tied on 90 (Leo first by name), then Sam.
    assert_eq!(ranked, [("Wren".into(), 1, 3), ("maya".into(), 2, 1), ("Sam".into(), 3, 4), ("Leo".into(), 4, 2)]);
}

fn lastfm_requests() -> u64 {
    crate::diag::stats().net.iter().find(|n| n.category == crate::diag::NetCategory::LastFm).map_or(0, |n| n.requests)
}

/// Times each call against the real API, cold and then cached:
/// `cargo test -p tonearm-core --lib lastfm_stats::tests::live -- --ignored --nocapture`.
/// `LASTFM_STATS_USER` picks the user (default `rj`), `LASTFM_STATS_KINDS` the periods (default `week,month,year`);
/// run one kind per process for cold numbers that share no cache.
#[test]
#[ignore = "calls the real Last.fm API"]
fn live() {
    let user = std::env::var("LASTFM_STATS_USER").unwrap_or_else(|_| "rj".into());
    let kinds = std::env::var("LASTFM_STATS_KINDS").unwrap_or_else(|_| "week,month,year".into());
    for kind in kinds.split(',') {
        let kind = match kind.trim() {
            "week" => PeriodKind::Week,
            "month" => PeriodKind::Month,
            "year" => PeriodKind::Year,
            other => panic!("unknown period kind {other}"),
        };
        let period = Period { kind, offset: 0, utc_offset_secs: 0 };
        for pass in ["cold", "cached"] {
            let timed = |name: &str, f: &dyn Fn() -> String| {
                let (calls, started) = (lastfm_requests(), std::time::Instant::now());
                let summary = f();
                println!("{user} {kind:?} {pass} {name}: {:.1} s, {} Last.fm calls; {summary}", started.elapsed().as_secs_f64(), lastfm_requests() - calls);
            };
            timed("overview", &|| {
                let o = overview(&user, period).expect("overview");
                let names = |items: &[Item]| items.iter().take(3).map(|i| format!("{} ({}, {:?}, img {})", i.name, i.plays, i.all_time_plays, i.image_url.is_some())).collect::<Vec<_>>();
                format!(
                    "scrobbles {:?}, artists {:?}, albums {:?}, tracks {:?}, buckets {:?}, artists {:?}, albums {:?}, tracks {:?}",
                    o.scrobbles,
                    o.artists,
                    o.albums,
                    o.tracks,
                    o.buckets.iter().map(|b| b.scrobbles).collect::<Vec<_>>(),
                    names(&o.top_artists),
                    names(&o.top_albums),
                    names(&o.top_tracks)
                )
            });
            timed("listening", &|| format!("{:?}", listening(&user, period).expect("listening")));
            timed("genres", &|| {
                let g = genres(&user, period).expect("genres");
                format!("{:?}", g.series.iter().map(|g| (g.name.as_str(), g.shares.iter().map(|s| (s * 100.0).round()).collect::<Vec<_>>())).collect::<Vec<_>>())
            });
            timed("discovery", &|| {
                let d = discovery(&user, period).expect("discovery");
                format!("{:?}, fingerprint {:?}", d.discoveries, d.fingerprint.iter().map(|f| (f.kind, f.value.round(), f.previous.round())).collect::<Vec<_>>())
            });
            timed("decades", &|| format!("{:?}", decades(&user, period).expect("decades")));
            timed("mainstream", &|| format!("{:?}", mainstream(&user, period).expect("mainstream")));
            timed("leaderboard", &|| {
                let l = leaderboard(&user, period).expect("leaderboard");
                format!(
                    "{} entries, top {:?}, you {:?}, matches {:?}",
                    l.entries.len(),
                    l.entries.iter().take(3).map(|e| (e.rank, e.previous_rank, e.scrobbles, e.artists)).collect::<Vec<_>>(),
                    l.entries.iter().find(|e| e.is_you).map(|e| (e.rank, e.scrobbles, e.top_artist.clone(), e.now_playing.clone())),
                    l.matches.iter().map(|m| (m.kind, m.name.as_str())).collect::<Vec<_>>()
                )
            });
        }
    }
}
