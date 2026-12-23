//! Stats from the plays on this device: every play that reached the scrobble threshold, kept in a file.
//!
//! With Google Drive connected ([`super::drive`]), the plays of the user's other devices count too. No Last.fm; only the
//! decades ask TIDAL for release years.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use super::fetch::{self, Chart, ChartEntry, Key, Scrobble, par_map};
use super::store::now_unix;
use super::{ALL_TIME_ARTISTS, Bucket, Count, DECADE_ALBUMS, Decade, Discoveries, Discovery, Item, Listening, Overview, Period, Range, TOP_ITEMS, bar_ranges, compute, range_of, top};
use crate::error::{CoreError, CoreResult as Result};

/// One counted play. `at` is when it started, in Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Play {
    pub at: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_picture_url: Option<String>,
}

impl Play {
    /// The title a play is counted under: a version, such as a remaster, is a track of its own.
    pub fn title(title: &str, version: &str) -> String {
        if version.is_empty() { title.to_string() } else { format!("{title} ({version})") }
    }

    /// Names as scrobbles carry them: the main artist only, the version after the title.
    pub fn from_track(t: &crate::model::Track, at: i64) -> Self {
        const COVER: i32 = 320;
        let artist = t.artists.first();
        Self {
            at,
            title: Self::title(&t.info.title, &t.info.version),
            artist: artist.map_or_default(|a| a.name.clone()),
            album: t.album.as_ref().map_or_default(|a| a.title.clone()),
            duration_secs: u32::try_from(t.info.duration.as_secs()).unwrap_or(u32::MAX),
            cover_url: t.album.as_ref().map(|a| a.cover(COVER).static_).filter(|u| !u.is_empty()),
            artist_picture_url: artist.map(|a| a.cover(COVER).static_).filter(|u| !u.is_empty()),
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    path: Option<PathBuf>,
    /// This device's plays, oldest first; read from the file on first use.
    plays: Option<Vec<Play>>,
    /// The file ends in a line cut short by a crash, so the next line starts on a new one.
    torn: bool,
    /// The plays in the copies of the Google Drive files; read on first use after a sync changed them.
    synced: Option<Vec<Play>>,
}

/// Counts the times the copies of the Google Drive files were deleted, so a sync from before writes none back. Changes
/// only with the history locked; apart from it, so that reading it never waits for a file.
pub(super) static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(super) static HISTORY: Mutex<History> = Mutex::new(History { path: None, plays: None, torn: false, synced: None });

pub(super) fn lock(history: &Mutex<History>) -> MutexGuard<'_, History> {
    history.lock().unwrap_or_else(PoisonError::into_inner)
}

fn history() -> MutexGuard<'static, History> {
    lock(&HISTORY)
}

/// The plays in `bytes`, one JSON object per line. Skips lines it cannot read.
pub(super) fn parse(bytes: &[u8]) -> Vec<Play> {
    // Lossy: a line cut inside a character must not cost the lines before it.
    String::from_utf8_lossy(bytes).lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Oldest first, each play once: the same play can be in this device's file and in its copy from Google Drive.
pub(super) fn merged(mut plays: Vec<Play>) -> Vec<Play> {
    fn key(p: &Play) -> (i64, &str, &str) {
        (p.at, &p.title, &p.artist)
    }
    plays.sort_by(|a, b| key(a).cmp(&key(b)));
    plays.dedup_by(|a, b| key(a) == key(b));
    plays
}

impl History {
    #[cfg(test)]
    pub(super) fn at(path: PathBuf) -> Self {
        Self { path: Some(path), ..Self::default() }
    }

    /// Where the copies of the Google Drive files are kept; `None` before [`open`].
    pub(super) fn synced_dir(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|p| p.with_extension("synced"))
    }

    /// Changes the copies of the Google Drive files, unless they were deleted since `generation`.
    pub(super) fn change_synced(&mut self, generation: u64, change: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<()> {
        let Some(dir) = self.synced_dir().filter(|_| GENERATION.load(Relaxed) == generation) else {
            return Err(CoreError::Cancelled("stats sync stopped".into()));
        };
        self.synced = None;
        fs::create_dir_all(&dir)?;
        Ok(change(&dir)?)
    }

    pub(super) fn forget_synced(&mut self) {
        GENERATION.fetch_add(1, Relaxed);
        // Empty rather than unread, so files that cannot be deleted do not come back.
        self.synced = Some(vec![]);
        if let Some(dir) = self.synced_dir()
            && let Err(e) = fs::remove_dir_all(dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("could not delete the synced stats: {e}");
        }
    }

    fn synced(&mut self) -> &Vec<Play> {
        if self.synced.is_none() {
            let files = self.synced_dir().and_then(|d| fs::read_dir(d).ok()).into_iter().flatten().flatten();
            self.synced = Some(files.filter_map(|f| fs::read(f.path()).ok()).flat_map(|b| parse(&b)).collect());
        }
        self.synced.get_or_insert_default()
    }

    /// This device's plays and, with Google Drive connected, those of the user's other devices.
    pub(super) fn all(&mut self) -> Vec<Play> {
        let mut all = self.synced().clone();
        all.extend_from_slice(self.plays());
        merged(all)
    }

    pub(super) fn plays(&mut self) -> &mut Vec<Play> {
        if self.plays.is_none() {
            let bytes = self.path.as_ref().and_then(|p| fs::read(p).ok()).unwrap_or_default();
            self.torn = bytes.last().is_some_and(|&b| b != b'\n');
            let mut plays = parse(&bytes);
            plays.sort_by_key(|p| p.at);
            self.plays = Some(plays);
        }
        self.plays.get_or_insert_default()
    }
}

/// Keeps the plays in `path`, a file in the app's data directory. Call once at startup; later calls do nothing.
pub fn open(path: PathBuf) {
    let mut h = history();
    if h.path.is_none() {
        h.path = Some(path);
    }
}

/// Forgets every play and deletes the files, for "Erase all app data". What Google Drive has stays there.
pub fn forget() {
    let mut h = history();
    h.forget_synced();
    h.plays = Some(vec![]);
    h.torn = false;
    if let Some(path) = &h.path
        && let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("could not delete the device stats: {e}");
    }
}

/// Adds a play that reached the scrobble threshold, whatever scrobbling is set to.
pub fn record(play: Play) {
    history().record(play);
}

impl History {
    pub(super) fn record(&mut self, play: Play) {
        let line = serde_json::to_string(&play).unwrap_or_default();
        let plays = self.plays();
        let i = plays.partition_point(|p| p.at <= play.at);
        plays.insert(i, play);
        let Some(path) = &self.path else { return };
        let line = if std::mem::take(&mut self.torn) { format!("\n{line}\n") } else { format!("{line}\n") };
        let written = path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes()));
        if let Err(e) = written {
            // It may have written part of the line.
            self.torn = true;
            log::warn!("could not save a play to the device stats: {e}");
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Artist,
    Album,
    Track,
}

fn entry_of(p: &Play, kind: Kind) -> ChartEntry {
    let (name, artist) = match kind {
        Kind::Artist => (&p.artist, ""),
        Kind::Album => (&p.album, p.artist.as_str()),
        Kind::Track => (&p.title, p.artist.as_str()),
    };
    ChartEntry { name: name.clone(), artist: artist.to_string(), plays: 1 }
}

fn image_of(p: &Play, kind: Kind) -> Option<&String> {
    match kind {
        Kind::Artist => p.artist_picture_url.as_ref(),
        Kind::Album | Kind::Track => p.cover_url.as_ref(),
    }
}

/// Most played first, ties by name. Albums without a name are left out.
fn chart(plays: &[Play], kind: Kind) -> Chart {
    let mut by_key: BTreeMap<Key, ChartEntry> = BTreeMap::new();
    for p in plays {
        let e = entry_of(p, kind);
        if e.name.is_empty() {
            continue;
        }
        by_key.entry(e.key()).and_modify(|c| c.plays += 1).or_insert(e);
    }
    let mut entries: Vec<_> = by_key.into_values().collect();
    entries.sort_by(|a, b| b.plays.cmp(&a.plays).then_with(|| a.key().cmp(&b.key())));
    Chart { entries }
}

/// The latest picture each entry was played with.
fn images(plays: &[Play], kind: Kind) -> BTreeMap<Key, String> {
    plays.iter().filter_map(|p| Some((entry_of(p, kind).key(), image_of(p, kind)?.clone()))).collect()
}

fn items(chart: &Chart, images: &BTreeMap<Key, String>) -> Vec<Item> {
    top(chart, TOP_ITEMS).iter().map(|e| Item { name: e.name.clone(), artist: e.artist.clone(), plays: e.plays, image_url: images.get(&e.key()).cloned(), all_time_plays: None }).collect()
}

fn scrobbles(plays: &[Play]) -> Vec<Scrobble> {
    plays.iter().map(|p| Scrobble { artist: p.artist.clone(), name: p.title.clone(), album: p.album.clone(), image: None, at: Some(p.at) }).collect()
}

fn counted(ranges: &[Range], plays: &[Play]) -> Vec<Bucket> {
    ranges.iter().zip(compute::bar_counts(ranges, &scrobbles(plays))).map(|(b, n)| Bucket { from: b.from, scrobbles: n }).collect()
}

fn count(plays: &[Play], previous: &[Play], kind: Kind) -> Count {
    Count { value: chart(plays, kind).entries.len() as u32, previous: chart(previous, kind).entries.len() as u32 }
}

fn len(plays: &[Play]) -> u32 {
    plays.len() as u32
}

fn overview_of(all: &[Play], period: Period, now: i64) -> Result<Overview> {
    let (range, previous_range) = (range_of(period, now)?, range_of(period.previous(), now)?);
    let (plays, previous) = (within(all, range), within(all, previous_range));
    let mut top_artists = items(&chart(&plays, Kind::Artist), &images(all, Kind::Artist));
    let all_time = chart(all, Kind::Artist).plays();
    for a in top_artists.iter_mut().take(ALL_TIME_ARTISTS) {
        a.all_time_plays = all_time.get(&fetch::key("", &a.name)).copied();
    }
    Ok(Overview {
        range,
        previous_range,
        scrobbles: Count { value: len(&plays), previous: len(&previous) },
        artists: count(&plays, &previous, Kind::Artist),
        albums: count(&plays, &previous, Kind::Album),
        tracks: count(&plays, &previous, Kind::Track),
        buckets: counted(&bar_ranges(period, now)?, &plays),
        top_artists,
        top_albums: items(&chart(&plays, Kind::Album), &images(all, Kind::Album)),
        top_tracks: items(&chart(&plays, Kind::Track), &images(all, Kind::Track)),
    })
}

fn listening_of(all: &[Play], period: Period, now: i64) -> Result<Listening> {
    let (range, previous_range) = (range_of(period, now)?, range_of(period.previous(), now)?);
    let plays = within(all, range);
    let secs = |r: Range| within(all, r).iter().map(|p| u64::from(p.duration_secs)).sum();
    Ok(Listening {
        hours: compute::hours(&scrobbles(&plays), period.utc_offset_secs, len(&plays)),
        hours_sampled: false,
        listening_secs: secs(range),
        previous_listening_secs: secs(previous_range),
    })
}

/// Each new entry of `chart`: never played before `from`.
fn new_entries<'a>(all: &[Play], chart: &'a Chart, kind: Kind, from: i64) -> Vec<&'a ChartEntry> {
    let before: BTreeSet<Key> = all.iter().take_while(|p| p.at < from).map(|p| entry_of(p, kind).key()).collect();
    chart.entries.iter().filter(|e| !before.contains(&e.key())).collect()
}

fn within(all: &[Play], r: Range) -> Vec<Play> {
    all.iter().filter(|p| r.from <= p.at && p.at < r.to).cloned().collect()
}

fn habits(all: &[Play], period: Period, now: i64) -> Result<compute::Habits> {
    let range = range_of(period, now)?;
    let plays = within(all, range);
    let artists = chart(&plays, Kind::Artist);
    Ok(compute::Habits {
        buckets: counted(&bar_ranges(period, now)?, &plays).into_iter().filter(|b| b.from <= now).map(|b| b.scrobbles).collect(),
        scrobbles: len(&plays),
        new_artist_plays: new_entries(all, &artists, Kind::Artist, range.from).iter().map(|a| a.plays).sum(),
        top5_artist_plays: top(&artists, 5).iter().map(|a| a.plays).sum(),
        unique_tracks: chart(&plays, Kind::Track).entries.len() as u32,
    })
}

fn discovery_of(all: &[Play], period: Period, now: i64) -> Result<Discovery> {
    let range = range_of(period, now)?;
    let plays = within(all, range);
    let [artists, albums, tracks] = [Kind::Artist, Kind::Album, Kind::Track].map(|k| chart(&plays, k));
    let new = |c: &Chart, k| new_entries(all, c, k, range.from).len();
    let new_artists = new_entries(all, &artists, Kind::Artist, range.from);
    let pictures = images(all, Kind::Artist);
    let discoveries = Discoveries {
        new_artists: compute::share(new_artists.len(), artists.entries.len()),
        new_albums: compute::share(new(&albums, Kind::Album), albums.entries.len()),
        new_tracks: compute::share(new(&tracks, Kind::Track), tracks.entries.len()),
        top_new_artist: new_artists.first().map(|a| Item { name: a.name.clone(), artist: String::new(), plays: a.plays, image_url: pictures.get(&a.key()).cloned(), all_time_plays: None }),
    };
    let fingerprint = compute::fingerprint(&habits(all, period, now)?, &habits(all, period.previous(), now)?);
    Ok(Discovery { discoveries, fingerprint })
}

fn all_plays() -> Vec<Play> {
    history().all()
}

pub fn overview(period: Period) -> Result<Overview> {
    overview_of(&all_plays(), period, now_unix())
}

pub fn listening(period: Period) -> Result<Listening> {
    listening_of(&all_plays(), period, now_unix())
}

pub fn discovery(period: Period) -> Result<Discovery> {
    discovery_of(&all_plays(), period, now_unix())
}

/// Oldest first, only decades with plays. Release years come from TIDAL; albums it does not find are left out.
pub fn decades(period: Period) -> Result<Vec<Decade>> {
    let plays = within(&all_plays(), range_of(period, now_unix())?);
    let albums = chart(&plays, Kind::Album);
    let albums = top(&albums, DECADE_ALBUMS);
    // Through a stats call, so the years found are saved with the Last.fm stats cache.
    super::store::call(super::store::generation(), || {
        let years = par_map(albums, |a| fetch::album_year(&a.artist, &a.name));
        Ok(compute::decades(&albums.iter().zip(years).collect::<Vec<_>>()))
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::lastfm_stats::{FingerprintKind, PeriodKind};

    pub const DAY: i64 = 86_400;
    /// Monday 2026-12-07 00:00 UTC.
    pub const MONDAY: i64 = 1_796_601_600;
    const NOW: i64 = MONDAY + 3 * DAY + 12 * 3600;
    const THIS_WEEK: Period = Period { kind: PeriodKind::Week, offset: 0, utc_offset_secs: 0 };

    pub fn play(at: i64, artist: &str, album: &str, title: &str) -> Play {
        Play {
            at,
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration_secs: 200,
            cover_url: Some(format!("cover:{album}")),
            artist_picture_url: Some(format!("picture:{artist}")),
        }
    }

    fn history() -> Vec<Play> {
        vec![
            // The week before.
            play(MONDAY - 2 * DAY, "Mira Lane", "Harbour Lights", "Tide"),
            // This week.
            play(MONDAY + 3600, "Mira Lane", "Harbour Lights", "Tide"),
            play(MONDAY + 7200, "mira lane", "Harbour Lights", "Tide"),
            play(MONDAY + DAY + 3600, "Saint Ivory", "Glass Hours", "Pane"),
            play(MONDAY + 2 * DAY + 3600, "Mira Lane", "Harbour Lights", "Shore"),
        ]
    }

    #[test]
    fn overview_counts_this_devices_plays() {
        let o = overview_of(&history(), THIS_WEEK, NOW).expect("overview");
        assert_eq!(o.range, Range { from: MONDAY, to: MONDAY + 7 * DAY });
        assert_eq!(o.scrobbles, Count { value: 4, previous: 1 });
        assert_eq!(o.artists, Count { value: 2, previous: 1 });
        assert_eq!(o.albums, Count { value: 2, previous: 1 });
        assert_eq!(o.tracks, Count { value: 3, previous: 1 });
        assert_eq!(o.buckets.iter().map(|b| b.scrobbles).collect::<Vec<_>>(), [2, 1, 1, 0, 0, 0, 0]);
        let top = &o.top_artists[0];
        assert_eq!((top.name.as_str(), top.plays, top.all_time_plays), ("Mira Lane", 3, Some(4)));
        assert_eq!(top.image_url.as_deref(), Some("picture:Mira Lane"));
        assert_eq!(o.top_tracks[0].name, "Tide");
        assert_eq!(o.top_albums[0].image_url.as_deref(), Some("cover:Harbour Lights"));
    }

    #[test]
    fn listening_adds_up_each_plays_length() {
        let l = listening_of(&history(), THIS_WEEK, NOW).expect("listening");
        assert_eq!((l.listening_secs, l.previous_listening_secs, l.hours_sampled), (800, 200, false));
        assert_eq!((l.hours[1], l.hours[2]), (3, 1));
    }

    #[test]
    fn discoveries_are_new_to_this_device() {
        let d = discovery_of(&history(), THIS_WEEK, NOW).expect("discovery");
        assert_eq!((d.discoveries.new_artists, d.discoveries.new_albums), (0.5, 0.5));
        assert!((d.discoveries.new_tracks - 2.0 / 3.0).abs() < 1e-6);
        assert_eq!(d.discoveries.top_new_artist.map(|a| a.name), Some("Saint Ivory".into()));
        let rate = d.fingerprint.iter().find(|m| m.kind == FingerprintKind::DiscoveryRate).expect("rate");
        // One play of four came from a new artist; the week before, its only play was new.
        assert_eq!((rate.value, rate.previous), (25.0, 100.0));
    }

    #[test]
    fn plays_survive_a_relaunch_and_a_torn_line() {
        let path = std::env::temp_dir().join(format!("sdat-plays-{}.jsonl", std::process::id()));
        let line = serde_json::to_string(&play(MONDAY, "Mira Lane", "Harbour Lights", "Tide")).expect("json");
        // Cut off inside "é", so the file does not end in valid UTF-8.
        let mut bytes = format!("{line}\n{{\"at\": 12, \"title\": \"é").into_bytes();
        bytes.pop();
        fs::write(&path, bytes).expect("write");
        let mut h = History { path: Some(path.clone()), ..History::default() };
        h.record(play(MONDAY - DAY, "Saint Ivory", "Glass Hours", "Pane"));
        let mut again = History { path: Some(path.clone()), ..History::default() };
        let titles: Vec<_> = again.plays().iter().map(|p| p.title.clone()).collect();
        let _ = fs::remove_file(&path);
        assert_eq!(titles, ["Pane", "Tide"]);
    }
}
