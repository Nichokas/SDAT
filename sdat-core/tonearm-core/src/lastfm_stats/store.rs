//! The cached stats answers, and the file that keeps them between launches.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::fetch::{AlbumInfo, ArtistInfo, Chart, ChartKind, ChartSummary, Key, TrackInfo};
use super::{Decade, Discovery, Genres, Listening, Mainstream, Overview, Range};
use crate::error::{CoreError, CoreResult};
#[cfg(not(test))]
pub(super) use crate::scrobbling::now_unix;
#[cfg(test)]
pub(super) use tests::now_unix;

/// Days since 1970.
type Day = u32;

/// How long a cached answer is used, so that listener counts, tags and pictures follow Last.fm and the file on disk
/// stops growing.
pub const KEEP_DAYS: Day = 30;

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

/// Answers used until the day they expire. The file has them as a list of those that have not, because a JSON key can
/// only be a string.
pub struct Memo<K, V>(BTreeMap<K, (Day, V, bool)>);

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord, V> Memo<K, V> {
    fn remove_expired(&mut self, day: Day) {
        self.0.retain(|_, (expires, _, _)| *expires > day);
    }
}

impl<K: Serialize, V: Serialize> Serialize for Memo<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let today = today();
        serializer.collect_seq(self.0.iter().filter(|(_, (expires, _, on_disk))| *expires > today && *on_disk).map(|(k, (expires, v, _))| (k, expires, v)))
    }
}

impl<'de, K: Ord + Deserialize<'de>, V: Deserialize<'de>> Deserialize<'de> for Memo<K, V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (today, entries) = (today(), Vec::<(K, Day, V)>::deserialize(deserializer)?);
        Ok(Self(entries.into_iter().filter(|(_, expires, _)| *expires > today).map(|(k, expires, v)| (k, (expires, v, true))).collect()))
    }
}

type User = String;
/// A whole result of a period that is over.
type Card<V> = Memo<(User, Range), V>;
/// The user, the artist, a period's start, the artist's plays from then to now when a capped chart has them, and its
/// plays in the period.
type PeriodArtist = (User, String, i64, Option<u32>, u32);

/// The cached answers that make up the file.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredCaches {
    pub totals: Memo<(User, Range), u32>,
    pub charts: Memo<(User, ChartKind, Range), Arc<Chart>>,
    pub friend_charts: Memo<(User, ChartKind, Range), ChartSummary>,
    pub artists: Memo<String, Option<ArtistInfo>>,
    pub artist_tags: Memo<String, Vec<String>>,
    pub tracks: Memo<Key, Option<TrackInfo>>,
    pub albums: Memo<Key, Option<AlbumInfo>>,
    pub album_years: Memo<Key, Option<i32>>,
    pub played_before: Memo<PeriodArtist, bool>,
}

#[derive(Default)]
pub struct MemoryCaches {
    pub overviews: Card<Overview>,
    pub listening: Card<Listening>,
    pub genres: Card<Genres>,
    pub discovery: Card<Discovery>,
    pub decades: Card<Vec<Decade>>,
    pub mainstreams: Card<Mainstream>,
}

#[derive(Default)]
struct Caches {
    stored: StoredCaches,
    memory: MemoryCaches,
}

pub type MemoryField<K, V> = fn(&mut MemoryCaches) -> &mut Memo<K, V>;

pub enum Field<K, V> {
    Stored(fn(&mut StoredCaches) -> &mut Memo<K, V>),
    Memory(MemoryField<K, V>),
}

impl<K, V> Field<K, V> {
    fn select<'a>(&self, caches: &'a mut Caches) -> &'a mut Memo<K, V> {
        match self {
            Self::Stored(field) => field(&mut caches.stored),
            Self::Memory(field) => field(&mut caches.memory),
        }
    }
}

impl StoredCaches {
    fn without_mutable_ranges(mut self) -> Self {
        // Older files include answers with a one-day lifetime. This also covers a range
        // that settled after the answer was saved but before the UTC day ended.
        let settled_at_expiry = |end: i64, expires: Day| {
            end + LATE_SCROBBLES <= i64::from(expires.saturating_sub(1)) * 86_400
        };
        self.totals.0.retain(|(_, range), (expires, _, _)| settled_at_expiry(range.to, *expires));
        self.charts.0.retain(|(_, _, range), (expires, _, _)| settled_at_expiry(range.to, *expires));
        self.played_before.0.retain(|(_, _, from, _, _), (expires, _, _)| settled_at_expiry(*from, *expires));
        self
    }
}

impl Caches {
    fn remove_expired(&mut self, day: Day) {
        self.stored.totals.remove_expired(day);
        self.stored.charts.remove_expired(day);
        self.stored.friend_charts.remove_expired(day);
        self.stored.artists.remove_expired(day);
        self.stored.artist_tags.remove_expired(day);
        self.stored.tracks.remove_expired(day);
        self.stored.albums.remove_expired(day);
        self.stored.album_years.remove_expired(day);
        self.stored.played_before.remove_expired(day);
        self.memory.overviews.remove_expired(day);
        self.memory.listening.remove_expired(day);
        self.memory.genres.remove_expired(day);
        self.memory.discovery.remove_expired(day);
        self.memory.decades.remove_expired(day);
        self.memory.mainstreams.remove_expired(day);
    }
}

/// The stats calls under way. A `stale` one began before the last [`forget`] and still fetches for the previous account,
/// so nothing is cached until it ends. Which thread belongs to which call is unknown: a call spreads over many.
struct Calls {
    forgets: u64,
    current: u32,
    stale: u32,
}

impl Calls {
    const fn start(&mut self, generation: u64) -> bool {
        if generation != self.forgets {
            return false;
        }
        self.current += 1;
        true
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

struct Store {
    path: Option<PathBuf>,
    /// `None` until an answer is first looked up or kept, which reads the file.
    caches: Option<Caches>,
    last_pruned: Option<Day>,
    calls: Calls,
    /// Whether a stored answer came in since the last save.
    unsaved: bool,
}

impl Store {
    const fn new() -> Self {
        Self { path: None, caches: None, last_pruned: None, calls: Calls { forgets: 0, current: 0, stale: 0 }, unsaved: false }
    }

    fn caches(&mut self) -> &mut Caches {
        let path = self.path.as_deref();
        self.caches.get_or_insert_with(|| Caches { stored: path.map_or_default(read), memory: MemoryCaches::default() })
    }

    fn save(&mut self) {
        let day = today();
        if self.last_pruned != Some(day)
            && let Some(caches) = &mut self.caches
        {
            caches.remove_expired(day);
            self.last_pruned = Some(day);
        }
        let (Some(path), Some(caches), true) = (&self.path, &self.caches, self.unsaved) else { return };
        match write(path, &caches.stored) {
            Ok(()) => self.unsaved = false,
            Err(e) => log::info!("Last.fm stats: could not save the cache: {e}"),
        }
    }
}

/// The one lock of the caches and their file, so that reading, saving and forgetting never overlap. Never held while
/// something is fetched.
static STORE: Mutex<Store> = Mutex::new(Store::new());

fn store() -> MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read(path: &Path) -> StoredCaches {
    fs::read(path)
        .and_then(|bytes| Ok(serde_json::from_slice::<StoredCaches>(&bytes)?.without_mutable_ranges()))
        .inspect_err(|e| {
            if e.kind() != ErrorKind::NotFound {
                log::info!("Last.fm stats: ignoring an unreadable cache: {e}");
            }
        })
        .unwrap_or_default()
}

/// Where [`write`] writes before it renames.
fn temporary(path: &Path) -> PathBuf {
    path.with_extension("tmp")
}

fn write(path: &Path, caches: &StoredCaches) -> io::Result<()> {
    let tmp = temporary(path);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&tmp, serde_json::to_vec(caches)?)?;
    fs::rename(&tmp, path)
}

/// Deletes the cache file and what a save that never got to its rename left.
fn delete(path: &Path) {
    for path in [path, &temporary(path)] {
        if let Err(e) = fs::remove_file(path)
            && e.kind() != ErrorKind::NotFound
        {
            log::info!("Last.fm stats: could not delete the cache: {e}");
        }
    }
}

/// Keeps the caches in `path` between launches. Later calls do nothing.
pub fn open(path: PathBuf) {
    let mut store = store();
    if store.path.is_some() {
        return;
    }
    // Answers from before this call, or a sign-out, take the place of the file's.
    if store.caches.is_some() {
        delete(&path);
    }
    store.path = Some(path);
}

/// Forgets every answer and deletes the file, as a sign-out forgets the account.
pub fn forget() {
    let mut store = store();
    store.calls.forget();
    store.caches = Some(Caches::default());
    store.unsaved = false;
    if let Some(path) = &store.path {
        delete(path);
    }
}

/// Capture before scheduling a stats load so it cannot start in a different account session.
pub fn generation() -> u64 {
    store().calls.forgets
}

/// Ends the call in [`Drop`], so a panic does not leave it stale and stop caching for good.
struct Call(u64);

impl Drop for Call {
    fn drop(&mut self) {
        store().calls.end(self.0);
    }
}

/// Runs `f` as one stats call, then saves what it fetched, which helps the next launch even when `f` failed part of the
/// way.
pub fn call<V>(generation: u64, f: impl FnOnce() -> CoreResult<V>) -> CoreResult<V> {
    if !store().calls.start(generation) {
        return Err(CoreError::Cancelled("account changed while loading Last.fm stats".into()));
    }
    let v = {
        let _call = Call(generation);
        f()
    };
    store().save();
    v
}

pub fn get<K: Ord, V: Clone>(memo: &Field<K, V>, k: &K) -> Option<V> {
    memo.select(store().caches()).0.get(k).filter(|(expires, _, _)| *expires > today()).map(|(_, v, _)| v.clone())
}

/// Keeps `v` for `days`, today included, unless a [`call`] from before a [`forget`] is under way.
pub fn insert<K: Ord, V>(memo: Field<K, V>, k: K, v: V, days: Day) {
    let mut store = store();
    if store.calls.stale == 0 {
        // Answers subject to late scrobbles expire at midnight, and a relaunch fetches them again.
        let on_disk = days != 1;
        memo.select(store.caches()).0.insert(k, (today() + days, v, on_disk));
        store.unsaved |= on_disk && matches!(memo, Field::Stored(_));
    }
}

/// Two threads may fetch the same key at once; the later answer wins.
fn get_or_try_for<K: Ord, V: Clone>(memo: Field<K, V>, k: K, days: Day, f: impl FnOnce() -> CoreResult<V>) -> CoreResult<V> {
    if let Some(v) = get(&memo, &k) {
        return Ok(v);
    }
    let v = f()?;
    insert(memo, k, v.clone(), days);
    Ok(v)
}

pub fn get_or_try<K: Ord, V: Clone>(memo: Field<K, V>, k: K, f: impl FnOnce() -> CoreResult<V>) -> CoreResult<V> {
    get_or_try_for(memo, k, KEEP_DAYS, f)
}

/// An answer about `range`, cached for as long as [`days_for`] allows.
pub fn get_or_try_closed<K: Ord, V: Clone>(memo: Field<K, V>, k: K, range: Range, f: impl FnOnce() -> CoreResult<V>) -> CoreResult<V> {
    match days_for(range) {
        Some(days) => get_or_try_for(memo, k, days, f),
        None => f(),
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering::Relaxed};

    use serde_json::{Value, json};

    use super::Field::Stored;
    use super::*;
    use crate::error::CoreError;
    use crate::lastfm_stats::fetch::{self, ChartEntry};
    use crate::lastfm_stats::{Period, PeriodKind, leaderboard, mainstream, lastfm_overview};

    type Fake = Arc<dyn Fn(&str, &[(&str, String)]) -> Value + Send + Sync>;
    static FAKE: Mutex<Option<Fake>> = Mutex::new(None);
    static NOW: AtomicI64 = AtomicI64::new(0);

    pub fn now_unix() -> i64 {
        match NOW.load(Relaxed) {
            0 => crate::scrobbling::now_unix(),
            now => now,
        }
    }

    fn set_fake(fake: Option<Fake>) {
        *FAKE.lock().unwrap_or_else(PoisonError::into_inner) = fake;
    }

    /// The running test's Last.fm, instead of the real one.
    pub fn fake_answer(method: &str, params: &[(&str, String)]) -> Option<Value> {
        let fake = FAKE.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
        Some(fake(method, params))
    }

    /// One test at a time: the store is the process's.
    fn alone() -> MutexGuard<'static, ()> {
        static ALONE: Mutex<()> = Mutex::new(());
        ALONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An app with a fake Last.fm and its own cache directory, launched but not `open`ed.
    struct App {
        dir: PathBuf,
        _alone: MutexGuard<'static, ()>,
    }

    impl App {
        fn closed(lastfm: impl Fn(&str, &[(&str, String)]) -> Value + Send + Sync + 'static) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let alone = alone();
            let dir = std::env::temp_dir().join(format!("tonearm-lastfm-stats-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
            fs::create_dir_all(&dir).expect("create the cache directory");
            set_fake(Some(Arc::new(lastfm)));
            *store() = Store::new();
            Self { dir, _alone: alone }
        }

        fn new(lastfm: impl Fn(&str, &[(&str, String)]) -> Value + Send + Sync + 'static) -> Self {
            let app = Self::closed(lastfm);
            open(app.file());
            app
        }

        /// The next launch: what was only in memory is gone.
        fn relaunch(&self) {
            *store() = Store::new();
            open(self.file());
        }

        fn file(&self) -> PathBuf {
            self.dir.join("lastfm-stats.json")
        }

        fn saved(&self) -> String {
            fs::read_to_string(self.file()).expect("the cache file")
        }

        fn left(&self) -> Vec<std::ffi::OsString> {
            fs::read_dir(&self.dir).expect("list the cache directory").map(|f| f.expect("an entry").file_name()).collect()
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            set_fake(None);
            *store() = Store::new();
            NOW.store(0, Relaxed);
            let _ = fs::remove_dir_all(&self.dir);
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
    const LONG_AGO: Period = Period { kind: PeriodKind::Month, offset: 3, utc_offset_secs: 0 };
    const WEDNESDAY_NOON: i64 = 1_796_212_800; // December 2, 2026 at 12:00 UTC.

    #[test]
    fn recently_closed_week_counts_should_agree_after_relaunch() {
        let count = Arc::new(AtomicUsize::new(1));
        let answers = Arc::clone(&count);
        let app = App::new(move |method, _| {
            let n = answers.load(Relaxed);
            match method {
                "user.getWeeklyArtistChart" => {
                    let artists: Vec<_> = (0..n).map(|i| json!({"name": format!("Artist {i}"), "playcount": "1"})).collect();
                    json!({"weeklyartistchart": {"artist": artists}})
                }
                "user.getRecentTracks" => json!({"recenttracks": {"@attr": {"total": n, "totalPages": 1}}}),
                "user.getInfo" => json!({"user": {"name": "maya"}}),
                _ => json!({}),
            }
        });
        NOW.store(WEDNESDAY_NOON, Relaxed);
        let last_week = THIS_WEEK.previous();
        let before = lastfm_overview(generation(), "maya", last_week).expect("first overview");
        assert_eq!((before.scrobbles.value, before.artists.value), (1, 1));
        assert_eq!((before.scrobbles.previous, before.artists.previous), (1, 1));
        count.store(2, Relaxed);
        app.relaunch();
        let after = lastfm_overview(generation(), "maya", last_week).expect("fresh overview");
        let board = leaderboard(generation(), "maya", last_week).expect("fresh leaderboard");
        assert_eq!((after.scrobbles.value, after.artists.value, board.entries[0].scrobbles), (2, 2, 2));
        assert_eq!((after.scrobbles.previous, after.artists.previous), (2, 2));
    }

    #[test]
    fn a_range_that_settles_before_relaunch_is_fetched_once_more() {
        let calls = AtomicUsize::new(0);
        let app = App::new(move |_, _| json!({"recenttracks": {"@attr": {"total": calls.fetch_add(1, Relaxed) + 1}}}));
        let to = WEDNESDAY_NOON - LATE_SCROBBLES;
        let range = Range { from: to - 86_400, to };
        let total = || call(generation(), || fetch::total("maya", range)).expect("total");

        NOW.store(WEDNESDAY_NOON - 1, Relaxed);
        assert_eq!(total(), 1);
        NOW.store(WEDNESDAY_NOON, Relaxed);
        assert_eq!(total(), 1);

        app.relaunch();
        assert_eq!(total(), 2);
        app.relaunch();
        assert_eq!(total(), 2);
    }

    /// What the next account finds: its own answers in the file, and nothing of the previous one there or in memory.
    fn assert_nothing_left_for_the_next_account(app: &App) {
        assert_eq!(get(&Stored(|c| &mut c.artists), &"mira lane".to_string()), None);
        mainstream(generation(), "leo", LONG_AGO).expect("the next account's mainstream");
        assert!(app.saved().contains("leo"));
        assert!(!app.saved().contains("mira lane"), "{}", app.saved());
    }

    #[test]
    fn an_overview_that_outlasts_a_sign_out_leaves_nothing_for_the_next_account() {
        let app = App::new(one_artist(forget));
        lastfm_overview(generation(), "maya", THIS_WEEK).expect("overview");
        assert_nothing_left_for_the_next_account(&app);
    }

    #[test]
    fn a_section_queued_before_sign_out_never_fetches_or_recreates_the_cache() {
        let lastfm = one_artist(|| ());
        let calls = Arc::new(AtomicUsize::new(0));
        let app = App::new({
            let calls = Arc::clone(&calls);
            move |method, params| {
                calls.fetch_add(1, Relaxed);
                lastfm(method, params)
            }
        });
        let old_generation = generation();
        lastfm_overview(old_generation, "maya", LONG_AGO).expect("old account overview");
        assert!(app.saved().contains("maya"));

        let queued = Barrier::new(2);
        std::thread::scope(|s| {
            let worker = s.spawn(|| {
                queued.wait();
                mainstream(old_generation, "maya", LONG_AGO)
            });
            forget();
            calls.store(0, Relaxed);
            queued.wait();
            assert!(matches!(worker.join().expect("stats worker"), Err(CoreError::Cancelled(_))));
        });
        assert_eq!(calls.load(Relaxed), 0);
        assert!(app.left().is_empty());

        mainstream(generation(), "leo", LONG_AGO).expect("new account mainstream");
        let saved = app.saved();
        assert!(saved.contains("leo"));
        assert!(!saved.contains("maya"), "{saved}");
    }

    #[test]
    fn a_sign_out_forgets_the_cards() {
        static CHARTS: AtomicUsize = AtomicUsize::new(0);
        let _app = App::new(|method, _| {
            CHARTS.fetch_add(usize::from(method == "user.getWeeklyArtistChart"), Relaxed);
            json!({})
        });
        let charts = || {
            lastfm_overview(generation(), "maya", LONG_AGO).expect("overview");
            CHARTS.swap(0, Relaxed)
        };
        assert_eq!([charts(), charts()], [2, 0]);
        forget();
        assert_eq!(charts(), 2);
    }

    #[test]
    fn a_sign_out_before_the_file_is_read_deletes_it() {
        let app = App::new(one_artist(|| ()));
        lastfm_overview(generation(), "maya", THIS_WEEK).expect("overview");
        app.relaunch();
        forget();
        assert_eq!(app.left(), Vec::<std::ffi::OsString>::new());
        assert_nothing_left_for_the_next_account(&app);
    }

    #[test]
    fn a_sign_out_before_open_deletes_the_file() {
        let app = App::new(one_artist(|| ()));
        lastfm_overview(generation(), "maya", THIS_WEEK).expect("overview");
        *store() = Store::new();
        forget();
        open(app.file());
        assert_eq!(app.left(), Vec::<std::ffi::OsString>::new());
        assert_nothing_left_for_the_next_account(&app);
    }

    #[test]
    fn a_sign_out_during_a_save_leaves_no_file() {
        let app = App::new(|_, _| json!({}));
        let entry = |i: usize| ChartEntry { name: format!("Track {i}"), artist: "Mira Lane".into(), plays: 1 };
        let chart = Arc::new(fetch::Chart { entries: (0..5000).map(entry).collect() });
        for round in 0..20 {
            insert(Stored(|c| &mut c.charts), ("maya".into(), ChartKind::Track, Range { from: 0, to: 1 }), Arc::clone(&chart), KEEP_DAYS);
            let called = Barrier::new(2);
            std::thread::scope(|s| {
                let saving = s.spawn(|| {
                    call(generation(), || {
                        called.wait();
                        Ok(())
                    })
                });
                called.wait();
                // The save has begun once it holds the store.
                while !saving.is_finished() && STORE.try_lock().is_ok() {}
                forget();
            });
            assert_eq!(app.left(), Vec::<std::ffi::OsString>::new(), "round {round}");
        }
    }

    #[test]
    fn a_sign_out_deletes_what_a_killed_save_left() {
        let app = App::new(one_artist(|| ()));
        lastfm_overview(generation(), "maya", THIS_WEEK).expect("overview");
        fs::copy(app.file(), app.file().with_extension("tmp")).expect("a save killed before its rename");
        forget();
        assert_eq!(app.left(), Vec::<std::ffi::OsString>::new());
    }

    #[test]
    fn nothing_is_cached_until_every_call_from_before_a_sign_out_ends() {
        let _app = App::new(|_, _| json!({}));
        let kept = |name: &str| {
            insert(Stored(|c| &mut c.artists), name.to_string(), None, KEEP_DAYS);
            get(&Stored(|c| &mut c.artists), &name.to_string()).is_some()
        };
        call(generation(), || {
            call(generation(), || {
                assert!(kept("before the sign-out"));
                forget();
                Ok(())
            })?;
            assert!(!kept("one of two old calls has ended"));
            // A call that the next account's sign-out makes old too.
            call(generation(), || {
                forget();
                Ok(())
            })?;
            assert!(!kept("the first old call is still under way"));
            Ok(())
        })
        .expect("the calls");
        assert!(kept("every old call has ended"));
        let panicked = std::thread::spawn(|| {
            call(generation(), || -> CoreResult<()> {
                forget();
                panic!("a call that panics")
            })
        });
        panicked.join().expect_err("the call panics");
        assert!(kept("the old call that panicked has ended"));
    }

    #[test]
    fn an_overview_saves_the_artists_it_looked_up() {
        let app = App::new(one_artist(|| ()));
        lastfm_overview(generation(), "maya", THIS_WEEK).expect("overview");
        assert!(app.saved().contains("mira lane"), "{}", app.saved());
    }

    #[test]
    fn rebuilding_a_finished_card_keeps_the_cache_file() {
        let app = App::new(one_artist(|| ()));
        let card = mainstream(generation(), "maya", LONG_AGO).expect("mainstream");
        // JSON permits trailing whitespace, which a save would remove.
        let original = format!("{}\n", app.saved());
        fs::write(app.file(), &original).expect("mark the cache file");
        app.relaunch();
        set_fake(Some(Arc::new(|method, params| panic!("{method} {params:?} was fetched again"))));
        assert_eq!(mainstream(generation(), "maya", LONG_AGO).expect("rebuild mainstream"), card);
        assert_eq!(app.saved(), original, "rebuilding the card rewrote the cache file");
    }

    #[test]
    fn a_failed_call_saves_a_stored_answer_followed_by_a_memory_only_answer() {
        let app = App::new(one_artist(|| ()));
        let result = call(generation(), || {
            fetch::artist("Mira Lane")?;
            insert(Field::Memory(|c| &mut c.decades), ("maya".into(), FIRST_VERSION_RANGE), vec![], KEEP_DAYS);
            Err::<(), _>(CoreError::Other("later lookup failed".into()))
        });
        assert!(matches!(result, Err(CoreError::Other(message)) if message == "later lookup failed"));
        assert!(app.saved().contains("mira lane"));
    }

    /// Written by the first version that kept the stats on disk, with the expiry days moved to the year 2243.
    const FIRST_VERSION: &str = r#"{"totals":[[["maya",{"from":1700000000,"to":1700604800}],99999,31]],"charts":[[["maya","Album",{"from":1700000000,"to":1700604800}],99999,{"entries":[{"name":"Harbour Lights","artist":"Mira Lane","plays":14}]}]],"artists":[["mira lane",99999,{"listeners":900,"image":"https://lastfm.example/cover.jpg"}]],"artist_tags":[["mira lane",99999,["dream pop"]]],"tracks":[[["mira lane","low tide"],99999,{"duration_secs":201,"image":null}]],"albums":[[["mira lane","harbour lights"],99999,{"image":"https://lastfm.example/cover.jpg","tags":["90s"]}]],"album_years":[[["mira lane","harbour lights"],99999,1997]],"played_before":[[["maya","nova reyes",1700000000,null,5],99999,true]]}"#;
    const FIRST_VERSION_RANGE: Range = Range { from: 1_700_000_000, to: 1_700_604_800 };

    #[test]
    fn a_file_from_the_first_version_is_read_and_kept() {
        let app = App::new(|method, params| panic!("{method} {params:?} was fetched again"));
        fs::write(app.file(), FIRST_VERSION).expect("write the file");
        // Once from that version's file and once from the file saved over it.
        for _ in 0..2 {
            app.relaunch();
            let image = Some("https://lastfm.example/cover.jpg".to_string());
            assert_eq!(fetch::total("Maya", FIRST_VERSION_RANGE).expect("total"), 31);
            let chart = fetch::chart("Maya", ChartKind::Album, FIRST_VERSION_RANGE).expect("chart");
            assert_eq!(chart.entries, [ChartEntry { name: "Harbour Lights".into(), artist: "Mira Lane".into(), plays: 14 }]);
            assert_eq!(fetch::artist("Mira Lane").expect("artist"), Some(ArtistInfo { listeners: 900, image: image.clone() }));
            assert_eq!(fetch::artist_tags("Mira Lane").expect("tags"), ["dream pop"]);
            assert_eq!(fetch::track("Mira Lane", "Low Tide").expect("track"), Some(TrackInfo { duration_secs: 201, image: None }));
            assert_eq!(fetch::album("Mira Lane", "Harbour Lights").expect("album"), Some(AlbumInfo { image, tags: vec!["90s".into()] }));
            assert_eq!(fetch::album_year("Mira Lane", "Harbour Lights"), Some(1997));
            assert!(fetch::played_before("Maya", "Nova Reyes", FIRST_VERSION_RANGE.from, None, 5).expect("played before"));
            fs::remove_file(app.file()).expect("remove the file");
            call(generation(), || {
                insert(Stored(|c| &mut c.artist_tags), "new".into(), vec![], KEEP_DAYS);
                Ok(())
            })
            .expect("a call that saves");
        }
    }

    #[test]
    fn an_unknown_or_broken_file_is_ignored() {
        let app = App::new(|_, _| artist_info(40));
        for file in ["", "{", "[]", "null", "\u{0}", r#"{"totals": 5}"#, r#"{"a_later_cache": [1]}"#, &FIRST_VERSION[..FIRST_VERSION.len() / 2]] {
            fs::write(app.file(), file).expect("write the file");
            app.relaunch();
            let listeners = call(generation(), || fetch::artist("Mira Lane")).expect("artist").map(|a| a.listeners);
            assert_eq!(listeners, Some(900), "{file}");
            assert!(app.saved().contains("mira lane"), "{file}");
        }
        fs::write(app.file(), FIRST_VERSION.replacen('{', r#"{"a_later_cache": [1], "#, 1)).expect("write the file");
        app.relaunch();
        assert_eq!(fetch::total("maya", FIRST_VERSION_RANGE).expect("total"), 31);
    }

    #[test]
    fn the_file_never_replaces_what_was_fetched() {
        let app = App::closed(|_, _| artist_info(40));
        let old = FIRST_VERSION.replace(r#""listeners":900"#, r#""listeners":7"#);
        let listeners = || get(&Stored(|c| &mut c.artists), &"mira lane".to_string()).flatten().map(|a| a.listeners);

        fs::write(app.file(), &old).expect("write the file");
        call(generation(), || fetch::artist("Mira Lane")).expect("a call from before open");
        open(app.file());
        assert_eq!(listeners(), Some(900));

        fs::write(app.file(), &old).expect("write the file");
        app.relaunch();
        assert_eq!(listeners(), Some(7));
        call(generation(), || fetch::artist_plays("maya", "Mira Lane")).expect("a call that fetches the artist again");
        assert_eq!(listeners(), Some(900));
        app.relaunch();
        assert_eq!(listeners(), Some(900));
    }

    #[test]
    fn an_answer_is_used_until_it_expires_and_then_left_out_of_the_file_and_memory() {
        let app = App::new(|_, _| artist_info(40));
        let days = |expires: Day| format!(r#"{{"artist_tags": [["expired", {}, ["old"]], ["kept", {expires}, ["pop"]]]}}"#, expires - 1);
        fs::write(app.file(), days(today() + 1)).expect("write the file");
        app.relaunch();
        let tags = |name: &str| get(&Stored(|c| &mut c.artist_tags), &name.to_string());
        assert_eq!([tags("expired"), tags("kept")], [None, Some(vec!["pop".to_string()])]);
        assert_eq!(store().caches().stored.artist_tags.0.len(), 1);
        // A day goes by.
        store().caches().stored.artist_tags.0.values_mut().for_each(|(expires, _, _)| *expires -= 1);
        assert_eq!(tags("kept"), None);
        call(generation(), || fetch::artist("Mira Lane")).expect("a call that saves");
        assert!(app.saved().contains("mira lane") && !app.saved().contains("kept"), "{}", app.saved());
        assert_eq!(store().caches().stored.artist_tags.0.len(), 0);
    }

    #[test]
    fn a_stats_call_releases_expired_answers_without_a_cache_file() {
        let app = App::closed(|_, _| json!({}));
        let chart = Arc::new(Chart { entries: vec![ChartEntry { name: "Glass Hours".into(), artist: "Saint Ivory".into(), plays: 9 }] });
        let weak = Arc::downgrade(&chart);
        insert(Field::Stored(|c| &mut c.friend_charts), ("noor".into(), ChartKind::Track, FIRST_VERSION_RANGE), chart.summary(), 1);
        insert(Field::Stored(|c| &mut c.charts), ("maya".into(), ChartKind::Track, FIRST_VERSION_RANGE), chart, 1);
        insert(Field::Memory(|c| &mut c.decades), ("maya".into(), FIRST_VERSION_RANGE), vec![], 1);
        insert(Field::Stored(|c| &mut c.artist_tags), "saint ivory".into(), vec!["pop".into()], KEEP_DAYS);
        // A day goes by.
        store().caches().stored.friend_charts.0.values_mut().for_each(|(expires, _, _)| *expires -= 1);
        store().caches().stored.charts.0.values_mut().for_each(|(expires, _, _)| *expires -= 1);
        store().caches().memory.decades.0.values_mut().for_each(|(expires, _, _)| *expires -= 1);

        mainstream(generation(), "maya", LONG_AGO).expect("an unrelated stats call");

        assert_eq!(weak.strong_count(), 0, "expired chart owners");
        assert_eq!(store().caches().stored.friend_charts.0.len(), 0);
        assert_eq!(store().caches().memory.decades.0.len(), 0);
        assert_eq!(get(&Field::Stored(|c| &mut c.artist_tags), &"saint ivory".into()), Some(vec!["pop".into()]));
        assert!(app.left().is_empty());
    }

    #[test]
    fn a_late_scrobble_changes_a_recent_periods_played_before_the_next_day() {
        static ALL_TIME: AtomicUsize = AtomicUsize::new(5);
        let _app = App::new(|_, _| artist_info(ALL_TIME.load(Relaxed) as u32));
        let played_before = |days_ago: i64| fetch::played_before("maya", "Mira Lane", now_unix() / 86_400 * 86_400 - days_ago * 86_400, Some(5), 5).expect("played before");
        assert_eq!([played_before(3), played_before(40)], [false, false]);
        ALL_TIME.store(6, Relaxed);
        // A day goes by.
        store().caches().stored.played_before.0.values_mut().for_each(|(expires, _, _)| *expires -= 1);
        assert_eq!([played_before(3), played_before(40)], [true, false]);
    }

    #[test]
    fn a_range_is_kept_only_today_while_late_scrobbles_can_reach_it() {
        let _alone = alone();
        let now = now_unix();
        let ended = |ago: i64| days_for(Range { from: now - ago - 7 * 86_400, to: now - ago });
        let running = days_for(Range { from: now - 86_400, to: now + 86_400 });
        assert_eq!([running, ended(86_400), ended(LATE_SCROBBLES + 1)], [None, Some(1), Some(KEEP_DAYS)]);
    }

    #[test]
    fn a_past_leaderboard_needs_no_friends_charts_after_a_relaunch() {
        static FRIEND_CHARTS: AtomicUsize = AtomicUsize::new(0);
        let app = App::new(|method, params| {
            let is = |user: &str| params.iter().any(|(_, v)| v == user);
            match method {
                "user.getFriends" => json!({"friends": {"user": [{"name": "noor"}, {"name": "theo"}]}}),
                "user.getInfo" => json!({"user": {"name": "maya"}}),
                "user.getRecentTracks" if is("theo") => json!({"recenttracks": {"@attr": {"total": "1500"}}}),
                "user.getWeeklyArtistChart" if is("maya") => json!({"weeklyartistchart": {"artist": [{"name": "Mira Lane", "playcount": "5"}]}}),
                "user.getWeeklyTrackChart" if is("maya") => json!({"weeklytrackchart": {"track": [{"name": "Low Tide", "artist": {"#text": "Mira Lane"}, "playcount": "3"}]}}),
                "user.getWeeklyArtistChart" if is("theo") => {
                    FRIEND_CHARTS.fetch_add(1, Relaxed);
                    let artists: Vec<_> = (0..fetch::CHART_CAP).map(|i| json!({"name": format!("Artist {i}"), "playcount": (fetch::CHART_CAP - i).to_string()})).collect();
                    json!({"weeklyartistchart": {"artist": artists}})
                }
                "user.getWeeklyArtistChart" => {
                    FRIEND_CHARTS.fetch_add(1, Relaxed);
                    json!({"weeklyartistchart": {"artist": [{"name": "Mira Lane", "playcount": "9"}, {"name": "Saint Ivory", "playcount": "2"}]}})
                }
                "user.getWeeklyTrackChart" => {
                    FRIEND_CHARTS.fetch_add(1, Relaxed);
                    let track = |name: &str, plays: &str| json!({"name": name, "artist": {"#text": "Mira Lane"}, "playcount": plays});
                    json!({"weeklytrackchart": {"track": [track("Glass Hours", "4"), track("Low Tide", "4"), track("Paper Lanterns", "1")]}})
                }
                _ => json!({}),
            }
        });
        let board = leaderboard(generation(), "maya", LONG_AGO).expect("leaderboard");
        assert_eq!(board.entries.iter().map(|e| (e.name.as_str(), e.scrobbles, e.artists)).collect::<Vec<_>>(), [("theo", 1500, 1000), ("noor", 11, 2), ("maya", 5, 1)]);
        let matches: Vec<_> = board.matches.iter().map(|m| (m.friend.as_str(), m.name.as_str())).collect();
        assert_eq!(matches, [("noor", "Mira Lane"), ("theo", "Low Tide"), ("noor", "Low Tide")]);
        assert_eq!(FRIEND_CHARTS.load(Relaxed), 4);
        assert!(!app.saved().contains("Saint Ivory") && !app.saved().contains("Paper Lanterns"), "{}", app.saved());

        // Once from the first launch's file and once from the file saved over it.
        for _ in 0..2 {
            app.relaunch();
            assert_eq!(leaderboard(generation(), "maya", LONG_AGO).expect("leaderboard"), board);
            assert_eq!(FRIEND_CHARTS.load(Relaxed), 4);
            fs::remove_file(app.file()).expect("remove the file");
            call(generation(), || {
                insert(Stored(|c| &mut c.artist_tags), "new".into(), vec![], KEEP_DAYS);
                Ok(())
            })
            .expect("a call that saves");
        }
    }
}
