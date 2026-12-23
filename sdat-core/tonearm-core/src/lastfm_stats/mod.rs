//! The listening on this device or of a Last.fm user for a calendar week, month or year, and how their Last.fm
//! friends compare.
//!
//! Blocking. Read-only calls with the app's API key and the user's name; no session key. `device` keeps this
//! device's plays, `fetch` talks to Last.fm and TIDAL, `store` keeps their answers, `compute` and `period` are pure.

mod compute;
pub mod device;
pub mod drive;
mod fetch;
mod period;
mod store;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::thread;

use chrono::Datelike;

use crate::error::{CoreError, CoreResult as Result};
use compute::Habits;
use fetch::{Chart, ChartEntry, ChartKind, join, par_map};
use store::now_unix;
pub use store::{forget, generation, open};

/// Whose listening the stats describe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The plays on this device, from [`device`].
    Device,
    /// A Last.fm user's scrobbles.
    LastFm(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodKind {
    Week,
    Month,
    Year,
}

/// `offset` 0 is the current period, 1 the one before. Local time follows `utc_offset_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub kind: PeriodKind,
    pub offset: u32,
    pub utc_offset_secs: i32,
}

impl Period {
    fn previous(self) -> Self {
        Self { offset: self.offset.saturating_add(1), ..self }
    }
}

/// Unix seconds, `from` inclusive, `to` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Range {
    pub from: i64,
    pub to: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    pub value: u32,
    pub previous: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub from: i64,
    pub scrobbles: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    /// Empty for artists.
    pub artist: String,
    pub plays: u32,
    pub image_url: Option<String>,
    pub all_time_plays: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overview {
    pub range: Range,
    pub previous_range: Range,
    pub scrobbles: Count,
    pub artists: Count,
    pub albums: Count,
    pub tracks: Count,
    pub buckets: Vec<Bucket>,
    pub top_artists: Vec<Item>,
    pub top_albums: Vec<Item>,
    pub top_tracks: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenreSeries {
    pub name: String,
    pub shares: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Discoveries {
    pub new_artists: f32,
    pub new_albums: f32,
    pub new_tracks: f32,
    pub top_new_artist: Option<Item>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FingerprintKind {
    Consistency,
    DiscoveryRate,
    Variance,
    Concentration,
    ReplayRate,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FingerprintMetric {
    pub kind: FingerprintKind,
    pub value: f32,
    pub previous: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decade {
    pub start_year: u16,
    pub scrobbles: u32,
    pub top_album: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mainstream {
    pub score: f32,
    pub previous: Option<f32>,
    pub most_obscure_artist: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listening {
    pub hours: Vec<u32>,
    pub hours_sampled: bool,
    pub listening_secs: u64,
    pub previous_listening_secs: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Genres {
    pub points: Vec<i64>,
    pub series: Vec<GenreSeries>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Discovery {
    pub discoveries: Discoveries,
    pub fingerprint: Vec<FingerprintMetric>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendStats {
    pub name: String,
    pub image_url: Option<String>,
    pub is_you: bool,
    pub scrobbles: u32,
    pub artists: u32,
    pub rank: u32,
    pub previous_rank: u32,
    pub top_artist: Option<String>,
    pub now_playing: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    TopArtist,
    TopTrack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicalMatch {
    pub friend: String,
    pub kind: MatchKind,
    pub name: String,
    pub artist: String,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaderboard {
    pub range: Range,
    pub entries: Vec<FriendStats>,
    pub matches: Vec<MusicalMatch>,
}

const TOP_ITEMS: usize = 50;
const ALL_TIME_ARTISTS: usize = 5;
/// Top albums and tracks whose picture is looked up when the period's latest scrobbles did not carry one.
const IMAGE_LOOKUPS: usize = 10;
const DURATION_TRACKS: usize = 30;
const GENRE_ARTISTS: usize = 20;
/// Most played artists checked with `artist.getInfo` when the history chart is capped; the rest count as new, like
/// absent albums and tracks.
const DISCOVERY_LOOKUPS: usize = 100;
const DECADE_ALBUMS: usize = 30;
const MAINSTREAM_ARTISTS: usize = 20;
const MATCHED_FRIENDS: usize = 5;

fn out_of_range() -> CoreError {
    CoreError::Other("period out of range".into())
}

fn range_of(period: Period, now: i64) -> Result<Range> {
    period::range(period, now).ok_or_else(out_of_range)
}

fn cached<V: Clone>(card: store::MemoryField<(String, Range), V>, user: &str, range: Range, f: impl FnOnce() -> Result<V>) -> Result<V> {
    store::get_or_try_closed(store::Field::Memory(card), (user.to_lowercase(), range), range, f)
}

fn top(chart: &Chart, n: usize) -> &[ChartEntry] {
    &chart.entries[..chart.entries.len().min(n)]
}

fn item(e: &ChartEntry, image_url: Option<String>, all_time_plays: Option<u32>) -> Item {
    Item { name: e.name.clone(), artist: e.artist.clone(), plays: e.plays, image_url, all_time_plays }
}

fn len(chart: &Chart) -> u32 {
    chart.entries.len() as u32
}

/// `range` cut off at `now`, so that pages read one after another describe the same scrobbles while new ones arrive.
fn so_far(range: Range, now: i64) -> Range {
    Range { to: range.to.min(now), ..range }
}

fn bar_ranges(period: Period, now: i64) -> Result<Vec<Range>> {
    period::buckets(period, now).ok_or_else(out_of_range)
}

/// Scrobbles of each bar that has started; later bars are 0 without a request.
fn bucket_totals(user: &str, ranges: &[Range], now: i64) -> Result<Vec<Bucket>> {
    let started: Vec<_> = ranges.iter().copied().filter(|b| b.from <= now).collect();
    let mut totals = par_map(&started, |b| fetch::total(user, *b)).into_iter();
    ranges.iter().map(|b| Ok(Bucket { from: b.from, scrobbles: if b.from <= now { totals.next().transpose()?.unwrap_or(0) } else { 0 } })).collect()
}

fn counted(ranges: &[Range], scrobbles: &[fetch::Scrobble]) -> Vec<Bucket> {
    ranges.iter().zip(compute::bar_counts(ranges, scrobbles)).map(|(b, n)| Bucket { from: b.from, scrobbles: n }).collect()
}

/// The bars of `period`, counted from the range's scrobbles when they fit on fewer pages than there are bars, else
/// one total per bar. `page_one` is the range's first page when the caller already has it.
fn bars(user: &str, period: Period, now: i64, total: u32, page_one: Option<&[fetch::Scrobble]>) -> Result<Vec<Bucket>> {
    let (range, ranges) = (so_far(range_of(period, now)?, now), bar_ranges(period, now)?);
    let pages = total.div_ceil(fetch::RECENT_PAGE);
    if pages as usize >= ranges.iter().filter(|b| b.from <= now).count() {
        return bucket_totals(user, &ranges, now);
    }
    let first = if page_one.is_some() { 2 } else { 1 };
    let rest = par_map(&(first..=pages).collect::<Vec<_>>(), |&p| fetch::recent(user, range, p, fetch::RECENT_PAGE));
    let mut scrobbles = page_one.unwrap_or_default().to_vec();
    for page in rest {
        scrobbles.extend(page?.scrobbles);
    }
    Ok(counted(&ranges, &scrobbles))
}

/// Album and track pictures from the scrobbles that carried one.
fn scrobble_images(scrobbles: &[fetch::Scrobble]) -> (BTreeMap<fetch::Key, String>, BTreeMap<fetch::Key, String>) {
    let (mut albums, mut tracks) = (BTreeMap::new(), BTreeMap::new());
    for s in scrobbles {
        if let Some(img) = &s.image {
            albums.entry(fetch::key(&s.artist, &s.album)).or_insert_with(|| img.clone());
            tracks.entry(fetch::key(&s.artist, &s.name)).or_insert_with(|| img.clone());
        }
    }
    (albums, tracks)
}

/// A picture or another extra the screen can do without, `None` when its lookup fails.
fn optional<T>(r: Result<Option<T>>) -> Option<T> {
    r.unwrap_or_else(|e| {
        log::info!("Last.fm stats: an optional lookup failed: {e}");
        None
    })
}

/// Top items with pictures: the scrobbles' first, then `lookup` for the first few without one.
fn with_images(chart: &Chart, known: &BTreeMap<fetch::Key, String>, lookup: impl Fn(&ChartEntry) -> Result<Option<String>> + Sync) -> Vec<Item> {
    let entries = top(chart, TOP_ITEMS);
    let looked_up = par_map(&entries[..entries.len().min(IMAGE_LOOKUPS)], |e| if known.contains_key(&e.key()) { None } else { optional(lookup(e)) });
    entries.iter().enumerate().map(|(i, e)| item(e, known.get(&e.key()).cloned().or_else(|| looked_up.get(i).cloned().flatten()), None)).collect()
}

/// The overview of `period`: totals, the period chart and the top lists, in about two rounds of requests.
fn lastfm_overview(generation: u64, user: &str, period: Period) -> Result<Overview> {
    store::call(generation, || {
        let now = now_unix();
        let range = range_of(period, now)?;
        let previous_range = range_of(period.previous(), now)?;
        let mut overview = cached(|c| &mut c.overviews, user, range, || {
            let (recent, previous_total, charts, previous_charts) = thread::scope(|s| {
                let previous_total = s.spawn(|| fetch::total(user, previous_range));
                let charts = ChartKind::ALL.map(|k| s.spawn(move || fetch::chart(user, k, range)));
                let previous_charts = ChartKind::ALL.map(|k| s.spawn(move || fetch::chart(user, k, previous_range)));
                let recent = fetch::recent(user, so_far(range, now), 1, fetch::RECENT_PAGE);
                (recent, join(previous_total), charts.map(join), previous_charts.map(join))
            });
            let recent = recent?;
            let [artists, albums, tracks] = charts;
            let (artists, albums, tracks) = (artists?, albums?, tracks?);
            let [previous_artists, previous_albums, previous_tracks] = previous_charts;
            let count = |c: &Chart, p: Result<Arc<Chart>>| -> Result<Count> { Ok(Count { value: len(c), previous: len(p?.as_ref()) }) };
            let (album_images, track_images) = scrobble_images(&recent.scrobbles);
            let (buckets, top_albums, top_tracks) = thread::scope(|s| {
                let buckets = s.spawn(|| bars(user, period, now, recent.total, Some(&recent.scrobbles)));
                let top_albums = s.spawn(|| with_images(&albums, &album_images, |e| Ok(fetch::album(&e.artist, &e.name)?.and_then(|a| a.image))));
                let top_tracks = with_images(&tracks, &track_images, |e| Ok(fetch::track(&e.artist, &e.name)?.and_then(|t| t.image)));
                (join(buckets), join(top_albums), top_tracks)
            });
            Ok(Overview {
                range,
                previous_range,
                scrobbles: Count { value: recent.total, previous: previous_total? },
                artists: count(&artists, previous_artists)?,
                albums: count(&albums, previous_albums)?,
                tracks: count(&tracks, previous_tracks)?,
                buckets: buckets?,
                top_artists: top(&artists, TOP_ITEMS).iter().map(|e| item(e, None, None)).collect(),
                top_albums,
                top_tracks,
            })
        })?;
        // Outside the cache: all-time plays grow with every scrobble, even for a period that is over.
        let n = overview.top_artists.len().min(ALL_TIME_ARTISTS);
        let infos = par_map(&overview.top_artists[..n], |a| optional(fetch::artist_plays(user, &a.name)));
        for (a, info) in overview.top_artists.iter_mut().zip(infos) {
            if let Some((info, plays)) = info {
                (a.image_url, a.all_time_plays) = (info.image, Some(plays));
            }
        }
        Ok(overview)
    })
}

/// Scrobbles per local hour from all of the range's scrobbles, or from 10 pages spread across them, with whether
/// they were sampled and the range's total.
fn clock(user: &str, range: Range, utc_offset_secs: i32) -> Result<(Vec<u32>, bool, u32)> {
    let first = fetch::recent(user, range, 1, fetch::RECENT_PAGE)?;
    let (pages, sampled) = compute::clock_pages(first.total_pages);
    let rest = par_map(&pages[1.min(pages.len())..], |&p| fetch::recent(user, range, p, fetch::RECENT_PAGE));
    let mut scrobbles = first.scrobbles;
    for page in rest {
        scrobbles.extend(page?.scrobbles);
    }
    Ok((compute::hours(&scrobbles, utc_offset_secs, first.total), sampled, first.total))
}

/// The artists of `chart`, the artist chart of `range`, that are new to the user before it, checking a capped
/// history with `artist.getInfo`.
fn new_artists<'a>(user: &str, chart: &'a Chart, range: Range, now: i64) -> Result<Vec<&'a ChartEntry>> {
    let (candidates, from) = (chart.entries.as_slice(), range.from);
    let history = fetch::history_chart(user, ChartKind::Artist, from)?;
    let absent = compute::new_entries(candidates, &history);
    if !history.is_capped() {
        return Ok(absent);
    }
    let fresh;
    // A range that has not ended already is the chart from `from` to now.
    let since = if range.to > now {
        chart
    } else {
        fresh = fetch::fresh_chart(user, ChartKind::Artist, Range { from, to: now })?;
        &fresh
    };
    let since = since.plays();
    let played_before = par_map(&absent[..absent.len().min(DISCOVERY_LOOKUPS)], |a| {
        Ok(fetch::played_before(user, &a.name, from, since.get(&a.key()).copied(), a.plays)?.then(|| a.key()))
    })
    .into_iter()
    .filter_map(Result::transpose)
    .collect::<Result<BTreeSet<_>>>()?;
    Ok(absent.into_iter().filter(|a| !played_before.contains(&a.key())).collect())
}

fn discoveries(user: &str, range: Range, now: i64, charts: [&Chart; 3]) -> Result<(Discoveries, u32)> {
    let artist_chart = charts[0];
    let [artists, albums, tracks] = charts.map(|c| c.entries.as_slice());
    let (new, new_albums, new_tracks) = thread::scope(|s| {
        let new_albums = s.spawn(|| fetch::history_chart(user, ChartKind::Album, range.from).map(|h| compute::new_entries(albums, &h).len()));
        let new_tracks = s.spawn(|| fetch::history_chart(user, ChartKind::Track, range.from).map(|h| compute::new_entries(tracks, &h).len()));
        (new_artists(user, artist_chart, range, now), join(new_albums), join(new_tracks))
    });
    let new = new?;
    let top_new_artist = new.first().map(|a| item(a, optional(fetch::artist(&a.name)).and_then(|i| i.image), None));
    let d = Discoveries {
        new_artists: compute::share(new.len(), artists.len()),
        new_albums: compute::share(new_albums?, albums.len()),
        new_tracks: compute::share(new_tracks?, tracks.len()),
        top_new_artist,
    };
    Ok((d, new.iter().map(|a| a.plays).sum()))
}

/// Plays of the previous period's top artists that were new then, the same way as for this period.
fn previous_new_artist_plays(user: &str, previous: Range, chart: &Chart, now: i64) -> Result<u32> {
    Ok(new_artists(user, chart, previous, now)?.iter().map(|a| a.plays).sum())
}

/// The score and, for this period, the artist with the fewest listeners.
fn mainstream_of(artists: &Chart) -> Result<(Option<f32>, Option<String>)> {
    let artists = top(artists, MAINSTREAM_ARTISTS);
    let infos = par_map(artists, |a| fetch::artist(&a.name)).into_iter().collect::<Result<Vec<_>>>()?;
    let known: Vec<(&ChartEntry, u64)> = artists.iter().zip(infos).filter_map(|(a, i)| Some((a, i?.listeners))).collect();
    let score = compute::mainstream_score(&known.iter().map(|&(a, l)| (a.plays, l)).collect::<Vec<_>>());
    Ok((score, known.iter().min_by_key(|(_, l)| *l).map(|(a, _)| a.name.clone())))
}

fn mean_duration(tracks: &Chart) -> Result<Option<f64>> {
    let tracks = top(tracks, DURATION_TRACKS);
    let infos = par_map(tracks, |t| fetch::track(&t.artist, &t.name)).into_iter().collect::<Result<Vec<_>>>()?;
    Ok(compute::mean_duration(&tracks.iter().zip(infos).filter_map(|(t, i)| Some((t.plays, i?.duration_secs))).collect::<Vec<_>>()))
}

fn top5_plays(artists: &Chart) -> u32 {
    top(artists, 5).iter().map(|a| a.plays).sum()
}

/// The busiest hours and the listening time, the first cards below the overview.
fn lastfm_listening(generation: u64, user: &str, period: Period) -> Result<Listening> {
    store::call(generation, || {
        let now = now_unix();
        let range = range_of(period, now)?;
        let previous_range = range_of(period.previous(), now)?;
        cached(|c| &mut c.listening, user, range, || {
            let (clock, tracks, previous_scrobbles) = thread::scope(|s| {
                let tracks = s.spawn(|| fetch::chart(user, ChartKind::Track, range));
                let previous_scrobbles = s.spawn(|| fetch::total(user, previous_range));
                (clock(user, so_far(range, now), period.utc_offset_secs), join(tracks), join(previous_scrobbles))
            });
            let (hours, hours_sampled, scrobbles) = clock?;
            let duration = mean_duration(tracks?.as_ref())?;
            // This period's mean, as the spec asks, unless it has no plays to take one from.
            let previous_duration = match duration {
                Some(d) => Some(d),
                None => mean_duration(fetch::chart(user, ChartKind::Track, previous_range)?.as_ref())?,
            };
            Ok(Listening {
                hours,
                hours_sampled,
                listening_secs: compute::listening_secs(scrobbles, duration),
                previous_listening_secs: compute::listening_secs(previous_scrobbles?, previous_duration),
            })
        })
    })
}

pub fn genres(generation: u64, user: &str, period: Period) -> Result<Genres> {
    store::call(generation, || {
        let now = now_unix();
        cached(|c| &mut c.genres, user, range_of(period, now)?, || {
            let ranges = period::genre_periods(period).into_iter().map(|p| range_of(p, now)).collect::<Result<Vec<_>>>()?;
            let charts = par_map(&ranges, |r| fetch::chart(user, ChartKind::Artist, *r)).into_iter().collect::<Result<Vec<_>>>()?;
            let artists = charts
                .iter()
                .map(|c| par_map(top(c, GENRE_ARTISTS), |a| Ok((a.plays, fetch::artist_tags(&a.name)?))).into_iter().collect())
                .collect::<Result<Vec<_>>>()?;
            Ok(Genres { points: ranges.iter().map(|r| r.from).collect(), series: compute::genres(&artists) })
        })
    })
}

/// What was new to the user and the fingerprint, which counts the plays of those new artists.
fn lastfm_discovery(generation: u64, user: &str, period: Period) -> Result<Discovery> {
    store::call(generation, || {
        let now = now_unix();
        let range = range_of(period, now)?;
        let previous = period.previous();
        let previous_range = range_of(previous, now)?;
        cached(|c| &mut c.discovery, user, range, || {
            let (scrobbles, previous_scrobbles, charts, previous_artists, previous_tracks) = thread::scope(|s| {
                // The whole range, which is not cached while it runs; cut off at now it would look closed.
                let scrobbles = s.spawn(|| fetch::total(user, range));
                let previous_scrobbles = s.spawn(|| fetch::total(user, previous_range));
                let charts = ChartKind::ALL.map(|k| s.spawn(move || fetch::chart(user, k, range)));
                let previous_artists = s.spawn(|| fetch::chart(user, ChartKind::Artist, previous_range));
                let previous_tracks = fetch::chart(user, ChartKind::Track, previous_range);
                (join(scrobbles), join(previous_scrobbles), charts.map(join), join(previous_artists), previous_tracks)
            });
            let (scrobbles, previous_scrobbles) = (scrobbles?, previous_scrobbles?);
            let [artists, albums, tracks] = charts;
            let (artists, albums, tracks) = (artists?, albums?, tracks?);
            let (previous_artists, previous_tracks) = (previous_artists?, previous_tracks?);
            let (buckets, previous_buckets, lookups) = thread::scope(|s| {
                let buckets = s.spawn(|| bars(user, period, now, scrobbles, None));
                let previous_buckets = s.spawn(|| bars(user, previous, now, previous_scrobbles, None));
                let lookups = discoveries(user, range, now, [&artists, &albums, &tracks])
                    .and_then(|d| Ok((d, previous_new_artist_plays(user, previous_range, &previous_artists, now)?)));
                (join(buckets), join(previous_buckets), lookups)
            });
            let ((discoveries, new_artist_plays), previous_new) = lookups?;
            let started = |b: Vec<Bucket>| b.into_iter().filter(|b| b.from <= now).map(|b| b.scrobbles).collect();
            let this = Habits { buckets: started(buckets?), scrobbles, new_artist_plays, top5_artist_plays: top5_plays(&artists), unique_tracks: len(&tracks) };
            let before = Habits {
                buckets: started(previous_buckets?),
                scrobbles: previous_scrobbles,
                new_artist_plays: previous_new,
                top5_artist_plays: top5_plays(&previous_artists),
                unique_tracks: len(&previous_tracks),
            };
            Ok(Discovery { discoveries, fingerprint: compute::fingerprint(&this, &before) })
        })
    })
}

/// Oldest first, only decades with scrobbles.
fn lastfm_decades(generation: u64, user: &str, period: Period) -> Result<Vec<Decade>> {
    store::call(generation, || {
        let now = now_unix();
        let range = range_of(period, now)?;
        let this_year = chrono::DateTime::from_timestamp(now + i64::from(period.utc_offset_secs), 0).map_or(2000, |d| d.year());
        cached(|c| &mut c.decades, user, range, || {
            let albums = fetch::chart(user, ChartKind::Album, range)?;
            let albums = top(&albums, DECADE_ALBUMS);
            let years = par_map(albums, |a| match fetch::album_year(&a.artist, &a.name) {
                Some(year) => Ok(Some(year)),
                None => Ok(fetch::album(&a.artist, &a.name)?.and_then(|i| i.tags.iter().find_map(|t| compute::decade_of_tag(&t.to_lowercase(), this_year)))),
            });
            let years = years.into_iter().collect::<Result<Vec<_>>>()?;
            Ok(compute::decades(&albums.iter().zip(years).collect::<Vec<_>>()))
        })
    })
}

pub fn mainstream(generation: u64, user: &str, period: Period) -> Result<Mainstream> {
    store::call(generation, || {
        let now = now_unix();
        let range = range_of(period, now)?;
        let previous_range = range_of(period.previous(), now)?;
        cached(|c| &mut c.mainstreams, user, range, || {
            let (artists, previous_artists) = thread::scope(|s| {
                let previous = s.spawn(|| fetch::chart(user, ChartKind::Artist, previous_range));
                (fetch::chart(user, ChartKind::Artist, range), join(previous))
            });
            let (score, most_obscure_artist) = mainstream_of(artists?.as_ref())?;
            let (previous, _) = mainstream_of(previous_artists?.as_ref())?;
            Ok(Mainstream { score: score.unwrap_or(0.0), previous, most_obscure_artist })
        })
    })
}

/// The overview of `period`: totals, the period chart and the top lists.
pub fn overview(generation: u64, source: &Source, period: Period) -> Result<Overview> {
    match source {
        Source::Device => device::overview(period),
        Source::LastFm(user) => lastfm_overview(generation, user, period),
    }
}

/// The busiest hours and the listening time, the first cards below the overview.
pub fn listening(generation: u64, source: &Source, period: Period) -> Result<Listening> {
    match source {
        Source::Device => device::listening(period),
        Source::LastFm(user) => lastfm_listening(generation, user, period),
    }
}

/// What was new to the user and the fingerprint, which counts the plays of those new artists.
pub fn discovery(generation: u64, source: &Source, period: Period) -> Result<Discovery> {
    match source {
        Source::Device => device::discovery(period),
        Source::LastFm(user) => lastfm_discovery(generation, user, period),
    }
}

/// Oldest first, only decades with scrobbles.
pub fn decades(generation: u64, source: &Source, period: Period) -> Result<Vec<Decade>> {
    match source {
        Source::Device => device::decades(period),
        Source::LastFm(user) => lastfm_decades(generation, user, period),
    }
}

struct Person {
    name: String,
    image_url: Option<String>,
    is_you: bool,
}

/// Last.fm's answers for a deleted user (6) and a private profile (17).
const ERR_INVALID_PARAMETERS: i64 = 6;
const ERR_LOGIN_REQUIRED: i64 = 17;

/// A friend's period, `None` when Last.fm refuses it (a private or deleted profile); other errors fail the board.
fn person_stats(p: &Person, range: Range, previous: Range) -> Result<Option<(FriendStats, u32)>> {
    let stats = || -> Result<(FriendStats, u32)> {
        let artists = if p.is_you { fetch::chart(&p.name, ChartKind::Artist, range)?.summary() } else { fetch::friend_chart(&p.name, ChartKind::Artist, range)? };
        // The chart's plays add up to the recent-tracks total unless Last.fm cut the chart off.
        let scrobbles = artists.plays.map_or_else(|| fetch::total(&p.name, range), Ok)?;
        let stats = FriendStats {
            name: p.name.clone(),
            image_url: p.image_url.clone(),
            is_you: p.is_you,
            scrobbles,
            artists: artists.entries,
            rank: 0,
            previous_rank: 0,
            top_artist: artists.top.first().map(|a| a.name.clone()),
            now_playing: fetch::now_playing(&p.name)?,
        };
        Ok((stats, fetch::total(&p.name, previous)?))
    };
    match stats() {
        Err(CoreError::LastFm { code: code @ (ERR_INVALID_PARAMETERS | ERR_LOGIN_REQUIRED), message }) if !p.is_you => {
            log::info!("skipping a Last.fm friend: error {code}: {message}");
            Ok(None)
        }
        r => r.map(Some),
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Friends whose top artist is the user's, and the top five friends whose most played track is the user's.
fn matches(user: &str, you: &FriendStats, entries: &[FriendStats], range: Range) -> Result<Vec<MusicalMatch>> {
    let friends: Vec<&FriendStats> = entries.iter().filter(|e| !e.is_you).collect();
    let mut out = vec![];
    if let Some(artist) = &you.top_artist {
        let fans: Vec<_> = friends.iter().filter(|f| f.top_artist.as_deref().is_some_and(|a| same(a, artist))).collect();
        if !fans.is_empty() {
            let image_url = optional(fetch::artist(artist)).and_then(|i| i.image);
            out.extend(fans.iter().map(|f| MusicalMatch { friend: f.name.clone(), kind: MatchKind::TopArtist, name: artist.clone(), artist: String::new(), image_url: image_url.clone() }));
        }
    }
    let your_track = fetch::chart(user, ChartKind::Track, range)?.entries.first().cloned();
    if let Some(track) = your_track {
        let top_friends = &friends[..friends.len().min(MATCHED_FRIENDS)];
        let charts = par_map(top_friends, |f| fetch::friend_chart(&f.name, ChartKind::Track, range)).into_iter().collect::<Result<Vec<_>>>()?;
        let shared: Vec<&&FriendStats> = top_friends
            .iter()
            .zip(&charts)
            .filter(|(_, c)| c.top.iter().any(|t| t.key() == track.key()))
            .map(|(f, _)| f)
            .collect();
        if !shared.is_empty() {
            let image_url = optional(fetch::track(&track.artist, &track.name)).and_then(|t| t.image);
            out.extend(shared.iter().map(|f| MusicalMatch { friend: f.name.clone(), kind: MatchKind::TopTrack, name: track.name.clone(), artist: track.artist.clone(), image_url: image_url.clone() }));
        }
    }
    Ok(out)
}

/// The user and up to 50 friends, ranked by scrobbles in `period`. Not cached: who is listening now changes.
pub fn leaderboard(generation: u64, user: &str, period: Period) -> Result<Leaderboard> {
    store::call(generation, || {
        let now = now_unix();
        let range = range_of(period, now)?;
        let previous = range_of(period.previous(), now)?;
        let (you, friends) = thread::scope(|s| {
            let you = s.spawn(|| fetch::profile(user));
            (join(you), fetch::friends(user))
        });
        // Only the picture and the name's spelling come from here, so a refusal must not cost the whole leaderboard.
        let you = match you {
            Err(CoreError::LastFm { .. }) => fetch::Profile { name: user.to_string(), image: None },
            r => r?,
        };
        let people: Vec<Person> = std::iter::once(Person { name: you.name, image_url: you.image, is_you: true })
            .chain(friends?.into_iter().map(|f| Person { name: f.name, image_url: f.image, is_you: false }))
            .collect();
        let rows = par_map(&people, |p| person_stats(p, range, previous)).into_iter().filter_map(Result::transpose).collect::<Result<Vec<_>>>()?;
        let entries = compute::ranked(rows);
        let matches = match entries.iter().find(|e| e.is_you) {
            Some(you) => matches(user, you, &entries, range)?,
            None => vec![],
        };
        Ok(Leaderboard { range, entries, matches })
    })
}
