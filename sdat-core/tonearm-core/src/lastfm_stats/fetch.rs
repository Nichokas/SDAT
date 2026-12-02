//! Last.fm and TIDAL lookups behind the stats: JSON parsed into small types, caches kept on disk between launches,
//! and a limit of six requests in flight across all stats calls.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, PoisonError};

use chrono::Datelike;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Range, compute};
use crate::error::{CoreError, CoreResult as Result};
use crate::model::Album;
use crate::scrobbling::{lastfm_call, now_unix};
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

// ---------------- caches ----------------

/// Days since 1970.
type Day = u32;

/// How long a cached answer is used, so that listener counts, tags and pictures follow Last.fm and the file on disk
/// stops growing.
const KEEP_DAYS: Day = 30;

/// Last.fm takes scrobbles dated up to about two weeks back, from players that were offline, so a range that ended more
/// recently can still change.
const LATE_SCROBBLES: i64 = 14 * 86_400;

fn today() -> Day {
    (now_unix() / 86_400) as Day
}

/// How many days, today included, answers about `range` hold: none while it runs, and only today while late scrobbles
/// can still reach it.
fn days_for(range: Range) -> Option<Day> {
    let now = now_unix();
    if range.to > now {
        None
    } else if range.to + LATE_SCROBBLES > now {
        Some(1)
    } else {
        Some(KEEP_DAYS)
    }
}

/// A cache whose answers are used until the day they expire. Two threads may fetch the same key at once; the later
/// answer wins.
pub struct Memo<K, V> {
    map: Mutex<BTreeMap<K, (Day, V)>>,
    /// Whether the cache file holds it, so that a new answer needs a save.
    saved: bool,
}

impl<K: Ord, V: Clone> Memo<K, V> {
    /// A cache of this process only.
    pub const fn new() -> Self {
        Self { map: Mutex::new(BTreeMap::new()), saved: false }
    }

    const fn saved() -> Self {
        Self { map: Mutex::new(BTreeMap::new()), saved: true }
    }

    fn map(&self) -> MutexGuard<'_, BTreeMap<K, (Day, V)>> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, k: &K) -> Option<V> {
        let today = today();
        self.map().get(k).filter(|(expires, _)| *expires > today).map(|(_, v)| v.clone())
    }

    /// Keeps `v` for `days`, today included, unless a [`call`] from before a [`forget`] is under way.
    fn insert(&self, k: K, v: V, days: Day) {
        let mut map = self.map();
        // `forget` marks the calls as stale before it takes this lock to clear, so `v` either stops here or is cleared
        // after.
        if calls().stale > 0 {
            return;
        }
        map.insert(k, (today() + days, v));
        if self.saved {
            UNSAVED.store(true, Relaxed);
        }
    }

    fn get_or_try_for(&self, k: K, days: Day, f: impl FnOnce() -> Result<V>) -> Result<V> {
        if let Some(v) = self.get(&k) {
            return Ok(v);
        }
        let v = f()?;
        self.insert(k, v.clone(), days);
        Ok(v)
    }

    fn get_or_try(&self, k: K, f: impl FnOnce() -> Result<V>) -> Result<V> {
        self.get_or_try_for(k, KEEP_DAYS, f)
    }

    /// An answer about `range`, cached for as long as [`days_for`] allows.
    pub fn get_or_try_closed(&self, k: K, range: Range, f: impl FnOnce() -> Result<V>) -> Result<V> {
        match days_for(range) {
            Some(days) => self.get_or_try_for(k, days, f),
            None => f(),
        }
    }

    pub fn clear(&self) {
        self.map().clear();
    }
}

type Entries<K, V> = Vec<(K, Day, V)>;

impl<K: Ord + Clone, V: Clone> Memo<K, V> {
    fn entries(&self) -> Entries<K, V> {
        let today = today();
        self.map().iter().filter(|(_, (expires, _))| *expires > today).map(|(k, (expires, v))| (k.clone(), *expires, v.clone())).collect()
    }

    /// Adds saved entries without replacing what this process fetched meanwhile.
    fn restore(&self, entries: Entries<K, V>) {
        let mut map = self.map();
        for (k, expires, v) in entries {
            map.entry(k).or_insert((expires, v));
        }
    }
}

type User = String;
static TOTALS: Memo<(User, Range), u32> = Memo::saved();
static CHARTS: Memo<(User, ChartKind, Range), Arc<Chart>> = Memo::saved();
static ARTISTS: Memo<String, Option<ArtistInfo>> = Memo::saved();
static ARTIST_TAGS: Memo<String, Vec<String>> = Memo::saved();
static TRACKS: Memo<Key, Option<TrackInfo>> = Memo::saved();
static ALBUMS: Memo<Key, Option<AlbumInfo>> = Memo::saved();
static ALBUM_YEARS: Memo<Key, Option<i32>> = Memo::saved();
/// The user, the artist, a period's start, the artist's plays from then to now when a capped chart has them, and its
/// plays in the period.
type PeriodArtist = (User, String, i64, Option<u32>, u32);
static PLAYED_BEFORE: Memo<PeriodArtist, bool> = Memo::saved();

/// The caches above as one file. A launch would otherwise fetch them all again: most of a cold load's requests.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    totals: Entries<(User, Range), u32>,
    charts: Entries<(User, ChartKind, Range), Arc<Chart>>,
    artists: Entries<String, Option<ArtistInfo>>,
    artist_tags: Entries<String, Vec<String>>,
    tracks: Entries<Key, Option<TrackInfo>>,
    albums: Entries<Key, Option<AlbumInfo>>,
    album_years: Entries<Key, Option<i32>>,
    played_before: Entries<PeriodArtist, bool>,
}

impl Saved {
    fn take() -> Self {
        Self {
            totals: TOTALS.entries(),
            charts: CHARTS.entries(),
            artists: ARTISTS.entries(),
            artist_tags: ARTIST_TAGS.entries(),
            tracks: TRACKS.entries(),
            albums: ALBUMS.entries(),
            album_years: ALBUM_YEARS.entries(),
            played_before: PLAYED_BEFORE.entries(),
        }
    }

    fn restore(self) {
        TOTALS.restore(self.totals);
        CHARTS.restore(self.charts);
        ARTISTS.restore(self.artists);
        ARTIST_TAGS.restore(self.artist_tags);
        TRACKS.restore(self.tracks);
        ALBUMS.restore(self.albums);
        ALBUM_YEARS.restore(self.album_years);
        PLAYED_BEFORE.restore(self.played_before);
    }
}

/// The file the caches are saved in. Its lock also orders saving and forgetting.
enum File {
    /// Before [`open`] has read it. `forgotten` when [`forget`] ran meanwhile, so the read drops the account it found.
    Unread { forgotten: bool },
    Read(PathBuf),
}

static FILE: Mutex<File> = Mutex::new(File::Unread { forgotten: false });
static OPEN: Once = Once::new();
static UNSAVED: AtomicBool = AtomicBool::new(false);

/// The stats calls under way. A `stale` one began before the last [`forget`] and still fetches for the previous account,
/// so nothing is cached until it ends. Which thread belongs to which call is unknown: a call spreads over many.
struct Calls {
    forgets: u64,
    current: u32,
    stale: u32,
}

impl Calls {
    /// Returns what [`Self::end`] takes.
    const fn start(&mut self) -> u64 {
        self.current += 1;
        self.forgets
    }

    const fn end(&mut self, started: u64) {
        if started == self.forgets {
            self.current -= 1;
        } else {
            self.stale -= 1;
        }
    }

    const fn forget(&mut self) {
        self.stale += self.current;
        self.current = 0;
        self.forgets += 1;
    }
}

static CALLS: Mutex<Calls> = Mutex::new(Calls { forgets: 0, current: 0, stale: 0 });

fn calls() -> MutexGuard<'static, Calls> {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the call in [`Drop`], so a panic does not leave it stale and stop caching for good.
struct Call(u64);

impl Drop for Call {
    fn drop(&mut self) {
        calls().end(self.0);
    }
}

/// Runs `f` as one stats call, then saves what it fetched, which helps the next launch even when `f` failed part of the
/// way.
pub fn call<V>(f: impl FnOnce() -> Result<V>) -> Result<V> {
    let v = {
        let _call = Call(calls().start());
        f()
    };
    save();
    v
}

fn file() -> MutexGuard<'static, File> {
    FILE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where [`save`] writes before it renames.
fn temporary(path: &Path) -> PathBuf {
    path.with_extension("tmp")
}

/// Deletes the cache file and what a save that never got to its rename left.
fn delete(path: &Path) {
    for path in [path, &temporary(path)] {
        if let Err(e) = fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::info!("Last.fm stats: could not delete the cache: {e}");
        }
    }
}

/// Reads the caches an earlier launch saved in `path` on the returned thread, and saves them there from then on. Later
/// calls do nothing.
pub fn open(path: PathBuf) -> Option<std::thread::JoinHandle<()>> {
    let mut reading = None;
    OPEN.call_once(|| {
        reading = Some(std::thread::spawn(move || {
            let saved = match fs::read(&path) {
                Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)
                    .inspect_err(|e| log::info!("Last.fm stats: ignoring an unreadable cache: {e}"))
                    .ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    log::info!("Last.fm stats: could not read the cache: {e}");
                    None
                }
            };
            let mut file = file();
            match (&*file, saved) {
                (File::Unread { forgotten: true }, _) => delete(&path),
                (_, Some(saved)) => saved.restore(),
                (_, None) => {}
            }
            // Only now, so that no save replaces the file before its entries are back. What came in meanwhile is saved
            // below.
            *file = File::Read(path);
            drop(file);
            save();
        }));
    });
    reading
}

/// Forgets the caches and deletes their file, as a sign-out forgets the account.
pub fn forget() {
    let mut file = file();
    calls().forget();
    TOTALS.clear();
    CHARTS.clear();
    ARTISTS.clear();
    ARTIST_TAGS.clear();
    TRACKS.clear();
    ALBUMS.clear();
    ALBUM_YEARS.clear();
    PLAYED_BEFORE.clear();
    UNSAVED.store(false, Relaxed);
    match &mut *file {
        File::Unread { forgotten } => *forgotten = true,
        File::Read(path) => delete(path),
    }
}

/// Writes the caches to the file given to [`open`] when anything new came in since the last save.
pub fn save() {
    let file = file();
    let File::Read(path) = &*file else { return };
    if !UNSAVED.swap(false, Relaxed) {
        return;
    }
    let tmp = temporary(path);
    let written = serde_json::to_vec(&Saved::take()).map_err(std::io::Error::from).and_then(|bytes| {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, path)
    });
    if let Err(e) = written {
        log::info!("Last.fm stats: could not save the cache: {e}");
        UNSAVED.store(true, Relaxed);
    }
}

// ---------------- calls ----------------

fn get(method: &str, params: &[(&str, String)]) -> Result<Value> {
    #[cfg(test)]
    if let Some(answer) = tests::fake_answer(method, params) {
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
    TOTALS.get_or_try_closed((user.to_lowercase(), range), range, || Ok(recent(user, range, 1, 1)?.total))
}

pub fn recent(user: &str, range: Range, page: u32, limit: u32) -> Result<RecentPage> {
    let mut p = range_params(user, range);
    p.extend([("page", page.to_string()), ("limit", limit.to_string())]);
    Ok(parse_recent(&get("user.getRecentTracks", &p)?))
}

pub fn chart(user: &str, kind: ChartKind, range: Range) -> Result<Arc<Chart>> {
    CHARTS.get_or_try_closed((user.to_lowercase(), kind, range), range, || Ok(Arc::new(fresh_chart(user, kind, range)?)))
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
    ARTISTS.get_or_try(name.to_lowercase(), || Ok(found(get("artist.getInfo", &[("artist", name.to_string())]))?.map(|v| parse_artist(&v).0)))
}

/// The artist and the user's plays of it across their whole history. The count grows with every scrobble, so only
/// the artist is cached.
pub fn artist_plays(user: &str, name: &str) -> Result<Option<(ArtistInfo, u32)>> {
    let r = found(get("artist.getInfo", &[("artist", name.to_string()), ("username", user.to_string())]))?.map(|v| parse_artist(&v));
    if let Some((info, _)) = &r {
        ARTISTS.insert(name.to_lowercase(), Some(info.clone()), KEEP_DAYS);
    }
    Ok(r)
}

/// [`compute::played_before`] for `user` and `artist` in a period from `from`, with the all-time plays fetched. Cached by
/// the other inputs: with `since` known a later all-time count gives the same answer, and without it the count has only
/// gained plays after the period. Only a late scrobble from before `from` can change it, so it is cached as an answer
/// about that time.
pub fn played_before(user: &str, artist: &str, from: i64, since: Option<u32>, plays: u32) -> Result<bool> {
    let before = Range { from: HISTORY_START, to: from };
    PLAYED_BEFORE.get_or_try_closed((user.to_lowercase(), artist.to_lowercase(), from, since, plays), before, || {
        Ok(artist_plays(user, artist)?.is_some_and(|(_, all_time)| compute::played_before(all_time, since, plays)))
    })
}

/// Most used first; empty when Last.fm does not know the artist.
pub fn artist_tags(name: &str) -> Result<Vec<String>> {
    ARTIST_TAGS.get_or_try(name.to_lowercase(), || {
        Ok(found(get("artist.getTopTags", &[("artist", name.to_string())]))?.map_or_default(|v| tag_names(&v["toptags"]["tag"])))
    })
}

pub fn track(artist: &str, name: &str) -> Result<Option<TrackInfo>> {
    TRACKS.get_or_try(key(artist, name), || {
        found(get("track.getInfo", &[("artist", artist.to_string()), ("track", name.to_string())]).map(|v| parse_track(&v)))
    })
}

pub fn album(artist: &str, name: &str) -> Result<Option<AlbumInfo>> {
    ALBUMS.get_or_try(key(artist, name), || {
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
    if let Some(year) = ALBUM_YEARS.get(&k) {
        return year;
    }
    match limited(|| service::search_albums(SearchTarget::Query(&format!("{artist} {name}"))).next_page()) {
        Ok(hits) => {
            let year = release_year(&hits, artist, name);
            ALBUM_YEARS.insert(k, year, KEEP_DAYS);
            year
        }
        Err(e) => {
            log::debug!("TIDAL album search failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use serde_json::json;

    use super::*;
    use crate::lastfm_stats::{Period, PeriodKind, mainstream, overview};

    type Fake = Arc<dyn Fn(&str, &[(&str, String)]) -> Value + Send + Sync>;
    static FAKE: Mutex<Option<Fake>> = Mutex::new(None);

    /// The running test's Last.fm, instead of the real one.
    pub fn fake_answer(method: &str, params: &[(&str, String)]) -> Option<Value> {
        let fake = FAKE.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
        Some(fake(method, params))
    }

    /// One test at a time: the caches and the calls that stop them caching are the process's.
    fn alone() -> MutexGuard<'static, ()> {
        static ALONE: Mutex<()> = Mutex::new(());
        ALONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A signed-in app with a fake Last.fm and a cache file.
    struct App {
        file: &'static PathBuf,
        _alone: MutexGuard<'static, ()>,
    }

    impl App {
        fn new(lastfm: impl Fn(&str, &[(&str, String)]) -> Value + Send + Sync + 'static) -> Self {
            static CACHE: OnceLock<PathBuf> = OnceLock::new();
            let alone = alone();
            let file = CACHE.get_or_init(|| {
                let path = std::env::temp_dir().join(format!("tonearm-lastfm-stats-{}", std::process::id())).join("lastfm-stats.json");
                open(path.clone()).expect("the first open").join().expect("read the cache");
                path
            });
            *FAKE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(lastfm));
            Self { file, _alone: alone }
        }

        fn saved(&self) -> String {
            fs::read_to_string(self.file).expect("the cache file")
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            *FAKE.lock().unwrap_or_else(PoisonError::into_inner) = None;
            forget();
            if let Some(dir) = self.file.parent() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    fn artist_info(plays: u32) -> Value {
        json!({"artist": {"name": "Mira Lane", "stats": {"listeners": "900", "userplaycount": plays.to_string()}}})
    }

    /// A user whose only artist is Mira Lane; `on_artist` runs while their plays of it are looked up.
    fn one_artist(on_artist: impl Fn() + Send + Sync + 'static) -> impl Fn(&str, &[(&str, String)]) -> Value + Send + Sync + 'static {
        move |method, params| {
            let maya = params.iter().any(|(_, v)| v == "maya");
            match method {
                "user.getWeeklyArtistChart" if maya => json!({"weeklyartistchart": {"artist": [{"name": "Mira Lane", "playcount": "5"}]}}),
                "artist.getInfo" => {
                    on_artist();
                    artist_info(40)
                }
                _ => json!({}),
            }
        }
    }

    const THIS_WEEK: Period = Period { kind: PeriodKind::Week, offset: 0, utc_offset_secs: 0 };

    #[test]
    fn an_overview_that_outlasts_a_sign_out_leaves_nothing_for_the_next_account() {
        let app = App::new(one_artist(forget));
        overview("maya", THIS_WEEK).expect("overview");
        mainstream("leo", THIS_WEEK).expect("the next account's mainstream");
        assert!(app.saved().contains("leo"));
        assert!(!app.saved().contains("mira lane"), "{}", app.saved());
    }

    #[test]
    fn an_overview_saves_the_artists_it_looked_up() {
        let app = App::new(one_artist(|| ()));
        overview("maya", THIS_WEEK).expect("overview");
        assert!(app.saved().contains("mira lane"), "{}", app.saved());
    }

    #[test]
    fn a_late_scrobble_changes_a_recent_periods_played_before_the_next_day() {
        static ALL_TIME: AtomicUsize = AtomicUsize::new(5);
        let _app = App::new(|_, _| artist_info(ALL_TIME.load(Relaxed) as u32));
        let played_before = |days_ago: i64| played_before("maya", "Mira Lane", now_unix() / 86_400 * 86_400 - days_ago * 86_400, Some(5), 5).expect("played before");
        assert_eq!([played_before(3), played_before(40)], [false, false]);
        ALL_TIME.store(6, Relaxed);
        // A day goes by.
        PLAYED_BEFORE.map().values_mut().for_each(|(expires, _)| *expires -= 1);
        assert_eq!([played_before(3), played_before(40)], [true, false]);
    }

    #[test]
    fn a_sign_out_deletes_what_a_killed_save_left() {
        let app = App::new(one_artist(|| ()));
        overview("maya", THIS_WEEK).expect("overview");
        let dir = app.file.parent().expect("the cache directory");
        fs::copy(app.file, app.file.with_extension("tmp")).expect("a save killed before its rename");
        forget();
        let left: Vec<_> = fs::read_dir(dir).expect("list the cache directory").map(|f| f.expect("an entry").file_name()).collect();
        assert_eq!(left, Vec::<std::ffi::OsString>::new());
    }

    #[test]
    fn a_cached_answer_lasts_until_it_expires_and_restoring_keeps_newer_answers() {
        let _alone = alone();
        let memo: Memo<String, u32> = Memo::new();
        let today = today();
        memo.restore(vec![("expired".into(), today, 1), ("kept".into(), today + 1, 2), ("fetched".into(), today + 1, 3)]);
        memo.insert("fetched".into(), 4, 1);
        memo.restore(vec![("fetched".into(), today + 1, 5)]);
        assert_eq!([memo.get(&"expired".into()), memo.get(&"kept".into()), memo.get(&"fetched".into())], [None, Some(2), Some(4)]);
        assert_eq!(memo.entries().iter().map(|(k, _, v)| (k.as_str(), *v)).collect::<Vec<_>>(), [("fetched", 4), ("kept", 2)]);
    }

    #[test]
    fn calls_from_before_a_sign_out_stop_caching_until_they_end() {
        let mut calls = Calls { forgets: 0, current: 0, stale: 0 };
        let (old, other_old) = (calls.start(), calls.start());
        calls.forget();
        let new = calls.start();
        calls.forget();
        calls.end(old);
        let stale_after_one_ended = calls.stale;
        calls.end(other_old);
        calls.end(new);
        assert_eq!((stale_after_one_ended, calls.stale, calls.current), (2, 0, 0));
    }

    #[test]
    fn a_range_is_kept_only_today_while_late_scrobbles_can_reach_it() {
        let now = now_unix();
        let ended = |ago: i64| days_for(Range { from: now - ago - 7 * 86_400, to: now - ago });
        let running = days_for(Range { from: now - 86_400, to: now + 86_400 });
        assert_eq!([running, ended(86_400), ended(LATE_SCROBBLES + 1)], [None, Some(1), Some(KEEP_DAYS)]);
    }

    #[test]
    fn the_saved_file_reads_back() {
        let range = Range { from: 1_700_000_000, to: 1_700_604_800 };
        let chart = Arc::new(Chart { entries: vec![ChartEntry { name: "Harbour Lights".into(), artist: "Mira Lane".into(), plays: 14 }] });
        let saved = Saved {
            charts: vec![(("maya".into(), ChartKind::Album, range), today(), Arc::clone(&chart))],
            tracks: vec![(key("Mira Lane", "Low Tide"), today(), Some(TrackInfo { duration_secs: 201, image: None }))],
            played_before: vec![(("maya".into(), "nova reyes".into(), range.from, None, 5), today(), true)],
            ..Saved::default()
        };
        let back: Saved = serde_json::from_slice(&serde_json::to_vec(&saved).expect("serialize")).expect("parse");
        assert_eq!(back.charts[0].2, chart);
        assert_eq!(back.tracks, saved.tracks);
        assert_eq!(back.played_before, saved.played_before);
        // A file from a version with other caches still reads.
        serde_json::from_str::<Saved>(r#"{"totals": [], "a_later_cache": []}"#).expect("read a file with another cache");
    }
}
