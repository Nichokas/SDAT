//! Last.fm and TIDAL lookups behind the stats: JSON parsed into small types, and a limit of six requests in flight across
//! all stats calls.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use chrono::Datelike;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::Field::Stored;
use super::store::{self, KEEP_DAYS};
use super::{Range, compute};
use crate::error::{CoreError, CoreResult as Result};
use crate::model::Album;
use crate::scrobbling::lastfm_call;
use crate::service::{self, SearchTarget};

const MAX_IN_FLIGHT: usize = 6;
/// Last.fm's grey star, served for anything without its own picture.
const PLACEHOLDER_IMAGE: &str = "2a96cbd8b46e442fc41c2b86b821562f";
const ERR_NOT_FOUND: i64 = 6;
/// Weekly charts stop at this many entries.
pub const CHART_CAP: usize = 1000;
/// Last.fm has no scrobbles before 2001, so a chart from here covers a user's whole history.
const HISTORY_START: i64 = 1_000_000_000;
pub const RECENT_PAGE: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChartKind {
    Artist,
    Album,
    Track,
}

impl ChartKind {
    pub const ALL: [Self; 3] = [Self::Artist, Self::Album, Self::Track];

    fn method_and_keys(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Artist => ("user.getWeeklyArtistChart", "weeklyartistchart", "artist"),
            Self::Album => ("user.getWeeklyAlbumChart", "weeklyalbumchart", "album"),
            Self::Track => ("user.getWeeklyTrackChart", "weeklytrackchart", "track"),
        }
    }
}

/// An artist, album or track with its plays in a range. `artist` is empty for artists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartEntry {
    pub name: String,
    pub artist: String,
    pub plays: u32,
}

/// Case-insensitive identity of a chart entry.
pub type Key = (String, String);

impl ChartEntry {
    pub fn key(&self) -> Key {
        key(&self.artist, &self.name)
    }
}

pub fn key(artist: &str, name: &str) -> Key {
    (artist.to_lowercase(), name.to_lowercase())
}

/// Most played first, as Last.fm sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chart {
    pub entries: Vec<ChartEntry>,
}

impl Chart {
    /// Whether Last.fm cut the chart off, so an absent entry may still have been played.
    pub fn is_capped(&self) -> bool {
        self.entries.len() >= CHART_CAP
    }

    pub fn plays(&self) -> BTreeMap<Key, u32> {
        self.entries.iter().map(|e| (e.key(), e.plays)).collect()
    }

    pub fn summary(&self) -> ChartSummary {
        let most = self.entries.first().map_or(0, |e| e.plays);
        ChartSummary {
            entries: self.entries.len() as u32,
            plays: (!self.is_capped()).then(|| self.entries.iter().map(|e| e.plays).sum()),
            top: self.entries.iter().take_while(|e| e.plays == most).cloned().collect(),
        }
    }
}

/// What the leaderboard uses of a chart. A whole chart of every friend would take megabytes on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartSummary {
    pub entries: u32,
    /// `None` when Last.fm cut the chart off.
    pub plays: Option<u32>,
    /// The most played entry and those tied with it.
    pub top: Vec<ChartEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scrobble {
    pub artist: String,
    pub name: String,
    pub album: String,
    pub image: Option<String>,
    /// `None` for the track playing now.
    pub at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentPage {
    pub total: u32,
    pub total_pages: u32,
    pub scrobbles: Vec<Scrobble>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistInfo {
    pub listeners: u64,
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackInfo {
    pub duration_secs: u32,
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumInfo {
    pub image: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub image: Option<String>,
}

// ---------------- parsing ----------------

/// Last.fm sends a one-element list as a bare object.
fn list(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => vec![v],
        _ => vec![],
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(_) => v.get("#text").or_else(|| v.get("name")).map_or_default(text),
        _ => String::new(),
    }
}

fn num(v: &Value) -> u64 {
    match v {
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => v.as_u64().unwrap_or(0),
    }
}

fn count(v: &Value) -> u32 {
    u32::try_from(num(v)).unwrap_or(u32::MAX)
}

/// The largest picture, `None` when Last.fm only has its placeholder.
pub fn image_url(images: &Value) -> Option<String> {
    let url = list(images).into_iter().map(|i| text(&i["#text"])).rfind(|u| !u.is_empty())?;
    (!url.contains(PLACEHOLDER_IMAGE)).then_some(url)
}

pub fn parse_chart(v: &Value, kind: ChartKind) -> Chart {
    let (_, root, item) = kind.method_and_keys();
    let entries = list(&v[root][item])
        .into_iter()
        .map(|e| ChartEntry {
            name: text(&e["name"]),
            artist: if kind == ChartKind::Artist { String::new() } else { text(&e["artist"]) },
            plays: count(&e["playcount"]),
        })
        .collect();
    Chart { entries }
}

pub fn parse_recent(v: &Value) -> RecentPage {
    let r = &v["recenttracks"];
    let scrobbles = list(&r["track"])
        .into_iter()
        .map(|t| Scrobble {
            artist: text(&t["artist"]),
            name: text(&t["name"]),
            album: text(&t["album"]),
            image: image_url(&t["image"]),
            at: (t["@attr"]["nowplaying"] != "true").then(|| num(&t["date"]["uts"]) as i64),
        })
        .collect();
    RecentPage { total: count(&r["@attr"]["total"]), total_pages: count(&r["@attr"]["totalPages"]), scrobbles }
}

/// The artist and, when asked with `username`, the user's plays of it across their whole history.
fn parse_artist(v: &Value) -> (ArtistInfo, u32) {
    let a = &v["artist"];
    (ArtistInfo { listeners: num(&a["stats"]["listeners"]), image: image_url(&a["image"]) }, count(&a["stats"]["userplaycount"]))
}

fn parse_track(v: &Value) -> TrackInfo {
    let t = &v["track"];
    TrackInfo { duration_secs: (num(&t["duration"]) / 1000) as u32, image: image_url(&t["album"]["image"]) }
}

fn tag_names(tags: &Value) -> Vec<String> {
    list(tags).into_iter().map(|t| text(&t["name"])).filter(|t| !t.is_empty()).collect()
}

fn parse_album(v: &Value) -> AlbumInfo {
    let a = &v["album"];
    AlbumInfo { image: image_url(&a["image"]), tags: tag_names(&a["tags"]["tag"]) }
}

fn parse_friends(v: &Value) -> Vec<Profile> {
    list(&v["friends"]["user"]).into_iter().map(|u| Profile { name: text(&u["name"]), image: image_url(&u["image"]) }).collect()
}

// ---------------- concurrency ----------------

static IN_FLIGHT: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Runs `f` once fewer than six stats requests are in flight.
fn limited<T>(f: impl FnOnce() -> T) -> T {
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            *IN_FLIGHT.0.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
            IN_FLIGHT.1.notify_one();
        }
    }
    let (lock, cv) = &IN_FLIGHT;
    *cv.wait_while(lock.lock().unwrap_or_else(PoisonError::into_inner), |n| *n >= MAX_IN_FLIGHT).unwrap_or_else(PoisonError::into_inner) += 1;
    let _slot = Slot;
    f()
}

/// `items.iter().map(f)` on up to six scoped threads, in order.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let out: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..MAX_IN_FLIGHT.min(items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    let Some(item) = items.get(i) else { break };
                    *out[i].lock().unwrap_or_else(PoisonError::into_inner) = Some(f(item));
                }
            });
        }
    });
    out.into_iter().filter_map(|m| m.into_inner().unwrap_or_else(PoisonError::into_inner)).collect()
}

/// Joins a scoped thread, passing its panic on.
pub fn join<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

// ---------------- calls ----------------

fn get(method: &str, params: &[(&str, String)]) -> Result<Value> {
    #[cfg(test)]
    if let Some(answer) = store::tests::fake_answer(method, params) {
        return Ok(answer);
    }
    limited(|| lastfm_call(method, params, false, false))
}

fn found<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(CoreError::LastFm { code: ERR_NOT_FOUND, .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

fn range_params(user: &str, range: Range) -> Vec<(&'static str, String)> {
    vec![("user", user.to_string()), ("from", range.from.to_string()), ("to", range.to.to_string())]
}

/// Scrobbles in `range`.
pub fn total(user: &str, range: Range) -> Result<u32> {
    store::get_or_try_closed(Stored(|c| &mut c.totals), (user.to_lowercase(), range), range, || Ok(recent(user, range, 1, 1)?.total))
}

pub fn recent(user: &str, range: Range, page: u32, limit: u32) -> Result<RecentPage> {
    let mut p = range_params(user, range);
    p.extend([("page", page.to_string()), ("limit", limit.to_string())]);
    Ok(parse_recent(&get("user.getRecentTracks", &p)?))
}

pub fn chart(user: &str, kind: ChartKind, range: Range) -> Result<Arc<Chart>> {
    store::get_or_try_closed(Stored(|c| &mut c.charts), (user.to_lowercase(), kind, range), range, || Ok(Arc::new(fresh_chart(user, kind, range)?)))
}

pub fn friend_chart(friend: &str, kind: ChartKind, range: Range) -> Result<ChartSummary> {
    store::get_or_try_closed(Stored(|c| &mut c.friend_charts), (friend.to_lowercase(), kind, range), range, || Ok(fresh_chart(friend, kind, range)?.summary()))
}

/// Not cached, for a range that ends now and would never be asked for again.
pub fn fresh_chart(user: &str, kind: ChartKind, range: Range) -> Result<Chart> {
    let (method, _, _) = kind.method_and_keys();
    Ok(parse_chart(&get(method, &range_params(user, range))?, kind))
}

/// Everything the user played before `to`.
pub fn history_chart(user: &str, kind: ChartKind, to: i64) -> Result<Arc<Chart>> {
    chart(user, kind, Range { from: HISTORY_START, to })
}

/// "Artist – Track" while the user is listening.
pub fn now_playing(user: &str) -> Result<Option<String>> {
    let v = get("user.getRecentTracks", &[("user", user.to_string()), ("limit", "1".into())])?;
    Ok(parse_recent(&v).scrobbles.into_iter().find(|s| s.at.is_none()).map(|s| format!("{} \u{2013} {}", s.artist, s.name)))
}

/// Last.fm answers a user without friends with "no such page".
pub fn friends(user: &str) -> Result<Vec<Profile>> {
    Ok(found(get("user.getFriends", &[("user", user.to_string()), ("limit", "50".into())]))?.map_or_default(|v| parse_friends(&v)))
}

/// `user.getInfo` without a session key, so it needs no Last.fm Pro.
pub fn profile(user: &str) -> Result<Profile> {
    let v = get("user.getInfo", &[("user", user.to_string())])?;
    Ok(Profile { name: Some(text(&v["user"]["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| user.to_string()), image: image_url(&v["user"]["image"]) })
}

/// `None` when Last.fm does not know the artist.
pub fn artist(name: &str) -> Result<Option<ArtistInfo>> {
    store::get_or_try(Stored(|c| &mut c.artists), name.to_lowercase(), || Ok(found(get("artist.getInfo", &[("artist", name.to_string())]))?.map(|v| parse_artist(&v).0)))
}

/// The artist and the user's plays of it across their whole history. The count grows with every scrobble, so only
/// the artist is cached.
pub fn artist_plays(user: &str, name: &str) -> Result<Option<(ArtistInfo, u32)>> {
    let r = found(get("artist.getInfo", &[("artist", name.to_string()), ("username", user.to_string())]))?.map(|v| parse_artist(&v));
    if let Some((info, _)) = &r {
        store::insert(Stored(|c| &mut c.artists), name.to_lowercase(), Some(info.clone()), KEEP_DAYS);
    }
    Ok(r)
}

/// [`compute::played_before`] for `user` and `artist` in a period from `from`, with the all-time plays fetched. Cached by
/// the other inputs: with `since` known a later all-time count gives the same answer, and without it the count has only
/// gained plays after the period. Only a late scrobble from before `from` can change it, so it is cached as an answer
/// about that time.
pub fn played_before(user: &str, artist: &str, from: i64, since: Option<u32>, plays: u32) -> Result<bool> {
    let before = Range { from: HISTORY_START, to: from };
    store::get_or_try_closed(Stored(|c| &mut c.played_before), (user.to_lowercase(), artist.to_lowercase(), from, since, plays), before, || {
        Ok(artist_plays(user, artist)?.is_some_and(|(_, all_time)| compute::played_before(all_time, since, plays)))
    })
}

/// Most used first; empty when Last.fm does not know the artist.
pub fn artist_tags(name: &str) -> Result<Vec<String>> {
    store::get_or_try(Stored(|c| &mut c.artist_tags), name.to_lowercase(), || {
        Ok(found(get("artist.getTopTags", &[("artist", name.to_string())]))?.map_or_default(|v| tag_names(&v["toptags"]["tag"])))
    })
}

pub fn track(artist: &str, name: &str) -> Result<Option<TrackInfo>> {
    store::get_or_try(Stored(|c| &mut c.tracks), key(artist, name), || {
        found(get("track.getInfo", &[("artist", artist.to_string()), ("track", name.to_string())]).map(|v| parse_track(&v)))
    })
}

pub fn album(artist: &str, name: &str) -> Result<Option<AlbumInfo>> {
    store::get_or_try(Stored(|c| &mut c.albums), key(artist, name), || {
        found(get("album.getInfo", &[("artist", artist.to_string()), ("album", name.to_string())]).map(|v| parse_album(&v)))
    })
}

/// A title without an edition suffix such as " (Deluxe Edition)", " [Live]" or " - Remastered 2011".
fn base_title(title: &str) -> String {
    let t = title.to_lowercase();
    let end = [" (", " [", " - "].iter().filter_map(|s| t.find(s)).min().unwrap_or(t.len());
    t[..end].trim().to_string()
}

/// The release year of the first hit by `artist` with the title `name`, or with it editions aside when none has it
/// exactly: stripping alone would take "Weezer (Blue Album)" for "Weezer (Green Album)".
pub fn release_year(hits: &[Album], artist: &str, name: &str) -> Option<i32> {
    let artist = artist.to_lowercase();
    let by_artist: Vec<&Album> = hits.iter().filter(|a| a.artists.iter().any(|x| x.name.to_lowercase() == artist)).collect();
    let (exact, base) = (name.to_lowercase(), base_title(name));
    by_artist
        .iter()
        .find(|a| a.info.title.to_lowercase() == exact)
        .or_else(|| by_artist.iter().find(|a| base_title(&a.info.title) == base))
        .and_then(|a| a.info.released_at)
        .map(|d| d.year())
}

/// The release year from TIDAL. Not cached when TIDAL fails (no session, network), so the next call tries again.
pub fn album_year(artist: &str, name: &str) -> Option<i32> {
    let k = key(artist, name);
    if let Some(year) = store::get(&Stored(|c| &mut c.album_years), &k) {
        return year;
    }
    match limited(|| service::search_albums_metadata(SearchTarget::Query(&format!("{artist} {name}"))).next_page()) {
        Ok(hits) => {
            let year = release_year(&hits, artist, name);
            store::insert(Stored(|c| &mut c.album_years), k, year, KEEP_DAYS);
            year
        }
        Err(e) => {
            log::debug!("TIDAL album search failed: {e}");
            None
        }
    }
}
