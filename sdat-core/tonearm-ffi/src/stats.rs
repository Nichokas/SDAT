//! Stats tab: the listening on this device, or a Last.fm user's, for a
//! calendar week, month or year, and how their Last.fm friends compare.
//! Last.fm calls are read-only, with the app's API key and the user's name;
//! no session key needed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tonearm_core::lastfm_stats as s;

use crate::{FfiError, Track, run};

/// Whose listening the overview, listening, discovery and decades describe. Genres, the mainstream score and the
/// leaderboard need Last.fm.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum StatsSource {
    /// Every play on this device that reached the scrobble threshold, from [`stats_record_play`], and those of the
    /// user's other devices that [`stats_drive_sync`] fetched.
    Device,
    /// `user`: the Last.fm name from [`crate::LastFmSession`].
    LastFm { user: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum StatsPeriodKind {
    /// Monday 00:00 to the next Monday 00:00, local time.
    Week,
    /// The calendar month, local time.
    Month,
    /// The calendar year, local time.
    Year,
}

/// Which period to show: `offset` 0 is the current one, 1 the one before, and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StatsPeriod {
    pub kind: StatsPeriodKind,
    pub offset: u32,
    /// The device's UTC offset in seconds, so periods and hours follow local time.
    pub utc_offset_secs: i32,
}

/// Unix seconds, `from` inclusive, `to` exclusive. The apps format the dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StatsRange {
    pub from: i64,
    pub to: i64,
}

/// A count in this period and in the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StatsCount {
    pub value: u32,
    pub previous: u32,
}

/// Scrobbles in one bar of the period chart: a day for a week or month, a month for a year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StatsBucket {
    pub from: i64,
    pub scrobbles: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StatsItem {
    pub name: String,
    /// Empty for artists.
    pub artist: String,
    pub plays: u32,
    /// Last.fm's image, `None` when it only has its grey star placeholder.
    pub image_url: Option<String>,
    /// The user's plays of this artist across their whole history; only on the top artists.
    pub all_time_plays: Option<u32>,
}

/// The fast part of the screen: one round of Last.fm calls.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StatsOverview {
    pub range: StatsRange,
    pub previous_range: StatsRange,
    pub scrobbles: StatsCount,
    pub artists: StatsCount,
    pub albums: StatsCount,
    pub tracks: StatsCount,
    pub buckets: Vec<StatsBucket>,
    /// Most played first, at most 50 each.
    pub top_artists: Vec<StatsItem>,
    pub top_albums: Vec<StatsItem>,
    pub top_tracks: Vec<StatsItem>,
}

/// One genre's share of each point of [`StatsGenres::points`], 0 to 1.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GenreSeries {
    pub name: String,
    pub shares: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Discoveries {
    /// Shares of this period's artists, albums and tracks the user had never played before, 0 to 1.
    pub new_artists: f32,
    pub new_albums: f32,
    pub new_tracks: f32,
    pub top_new_artist: Option<StatsItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FingerprintKind {
    /// Share of the period's days with any scrobble; for a year, share of its months.
    Consistency,
    /// Share of scrobbles from artists new to the user.
    DiscoveryRate,
    /// How much the days differ: coefficient of variation of daily scrobbles, capped at 1. For a year, of monthly
    /// scrobbles.
    Variance,
    /// Share of scrobbles from the five most played artists.
    Concentration,
    /// Share of scrobbles that repeat a track already played in the period.
    ReplayRate,
}

/// Values are 0 to 100. Last.fm publishes no averages, so the comparison is the previous period.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct FingerprintMetric {
    pub kind: FingerprintKind,
    pub value: f32,
    pub previous: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Decade {
    /// 1990 for the 1990s.
    pub start_year: u16,
    pub scrobbles: u32,
    pub top_album: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Mainstream {
    /// 0 is obscure, 100 mainstream: the plays-weighted Last.fm listener count of the top artists, on a log scale.
    pub score: f32,
    pub previous: Option<f32>,
    pub most_obscure_artist: Option<String>,
}

/// The cards below the overview load one by one, top to bottom, each from its own call.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StatsListening {
    /// Scrobbles per local hour, 24 values starting at midnight.
    pub hours: Vec<u32>,
    /// True when `hours` comes from a sample of the period's scrobbles, not all of them.
    pub hours_sampled: bool,
    /// Estimated from the average length of the most played tracks.
    pub listening_secs: u64,
    pub previous_listening_secs: u64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StatsGenres {
    /// Start of each point of the genre chart, oldest first: 8 weeks, 6 months or 5 years ending with this period.
    pub points: Vec<i64>,
    /// The five biggest genres of this period.
    pub series: Vec<GenreSeries>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StatsDiscovery {
    pub discoveries: Discoveries,
    pub fingerprint: Vec<FingerprintMetric>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FriendStats {
    pub name: String,
    pub image_url: Option<String>,
    pub is_you: bool,
    pub scrobbles: u32,
    pub artists: u32,
    /// 1-based ranks by scrobbles in this period and the previous one.
    pub rank: u32,
    pub previous_rank: u32,
    pub top_artist: Option<String>,
    /// "Artist – Track" while they are listening.
    pub now_playing: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MatchKind {
    TopArtist,
    TopTrack,
}

/// Something the user and a friend share in this period.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MusicalMatch {
    pub friend: String,
    pub kind: MatchKind,
    pub name: String,
    pub artist: String,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Leaderboard {
    pub range: StatsRange,
    /// The user and up to 50 friends, ordered by rank.
    pub entries: Vec<FriendStats>,
    pub matches: Vec<MusicalMatch>,
}

/// Keeps the stats lookups in `path`, a file in an OS cache directory, for the next launch.
///
/// Call once at startup, before the first stats call, which reads the file.
#[uniffi::export]
pub fn lastfm_stats_open(path: String) {
    s::open(path.into());
}

/// Keeps this device's plays in `path`, a file in the app's data directory (not a cache: it is the only copy).
///
/// Call once at startup, before the first play is recorded.
#[uniffi::export]
pub fn stats_history_open(path: String) {
    s::device::open(path.into());
}

/// Forgets this device's plays and deletes their file, for "Erase all app data".
#[uniffi::export]
pub fn stats_history_forget() {
    s::device::forget();
}

/// Records a play for the device stats when it reaches the scrobble threshold, whether or not scrobbling is on.
/// `started_at`: Unix seconds.
#[uniffi::export]
pub async fn stats_record_play(track: Track, started_at: i64) {
    let artist = track.artists.first();
    let play = s::device::Play {
        at: started_at,
        title: s::device::Play::title(&track.title, &track.version),
        artist: artist.map_or_default(|a| a.name.clone()),
        album: track.album.as_ref().map_or_default(|a| a.title.clone()),
        duration_secs: track.duration_secs,
        cover_url: track.album.as_ref().and_then(|a| a.cover_url.clone()),
        artist_picture_url: artist.and_then(|a| a.picture_url.clone()),
    };
    blocking::unblock(move || s::device::record(play)).await;
}

/// Whether this build can sync the device stats through Google Drive; without the client ID, hide the setting.
#[uniffi::export]
pub fn stats_drive_available() -> bool {
    s::drive::available()
}

/// A pending Google Drive sign-in: show `user_code`, open `verification_url`, where the user types it, and `wait()`.
#[derive(Debug, uniffi::Object)]
pub struct DriveLogin {
    challenge: s::drive::Challenge,
    cancelled: Arc<AtomicBool>,
}

#[uniffi::export]
impl DriveLogin {
    pub fn user_code(&self) -> String {
        self.challenge.user_code.clone()
    }
    pub fn verification_url(&self) -> String {
        self.challenge.verification_url.clone()
    }
    /// Polls until approved, expired (`Other`) or cancelled (`Cancelled`). Keep the result, the connection for
    /// [`stats_drive_sync`], in the secret store.
    pub async fn wait(&self) -> Result<String, FfiError> {
        let (challenge, cancelled) = (self.challenge.clone(), Arc::clone(&self.cancelled));
        run(move || s::drive::finish(&challenge, &|| cancelled.load(Ordering::SeqCst))).await
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

#[uniffi::export]
pub async fn stats_drive_connect() -> Result<Arc<DriveLogin>, FfiError> {
    let challenge = run(s::drive::begin).await?;
    Ok(Arc::new(DriveLogin { challenge, cancelled: Arc::default() }))
}

/// Capture before reading the connection for [`stats_drive_sync`]: disconnecting after that stops the sync.
#[uniffi::export]
pub fn stats_drive_generation() -> u64 {
    s::drive::generation()
}

/// Uploads this device's new plays and fetches the other devices'. Call after [`stats_record_play`] and when the stats
/// open. True when the device stats may have changed: load them again.
///
/// `NotSignedIn` when Google no longer accepts the connection: delete it and call [`stats_drive_forget`].
#[uniffi::export]
pub async fn stats_drive_sync(generation: u64, connection: String) -> Result<bool, FfiError> {
    run(move || s::drive::sync(generation, &connection)).await
}

/// Deletes the other devices' plays from this one when the user disconnects Google Drive. Delete the connection first.
/// What Google Drive has stays there.
#[uniffi::export]
pub fn stats_drive_forget() {
    s::drive::forget();
}

/// Clears the cached stats when the Last.fm account is disconnected.
#[uniffi::export]
pub fn lastfm_stats_forget() {
    s::forget();
}

/// Capture before queuing a page load and use for all of its sections.
#[uniffi::export]
pub fn lastfm_stats_generation() -> u64 {
    s::generation()
}

#[uniffi::export]
pub async fn stats_overview(generation: u64, source: StatsSource, period: StatsPeriod) -> Result<StatsOverview, FfiError> {
    run(move || s::overview(generation, &source.into(), period.into()).map(Into::into)).await
}

#[uniffi::export]
pub async fn stats_listening(generation: u64, source: StatsSource, period: StatsPeriod) -> Result<StatsListening, FfiError> {
    run(move || s::listening(generation, &source.into(), period.into()).map(Into::into)).await
}

/// `user`: the Last.fm name from [`crate::LastFmSession`].
#[uniffi::export]
pub async fn lastfm_stats_genres(generation: u64, user: String, period: StatsPeriod) -> Result<StatsGenres, FfiError> {
    run(move || s::genres(generation, &user, period.into()).map(Into::into)).await
}

#[uniffi::export]
pub async fn stats_discovery(generation: u64, source: StatsSource, period: StatsPeriod) -> Result<StatsDiscovery, FfiError> {
    run(move || s::discovery(generation, &source.into(), period.into()).map(Into::into)).await
}

/// Oldest first, only decades with scrobbles.
#[uniffi::export]
pub async fn stats_decades(generation: u64, source: StatsSource, period: StatsPeriod) -> Result<Vec<Decade>, FfiError> {
    run(move || s::decades(generation, &source.into(), period.into()).map(map)).await
}

#[uniffi::export]
pub async fn lastfm_stats_mainstream(generation: u64, user: String, period: StatsPeriod) -> Result<Mainstream, FfiError> {
    run(move || s::mainstream(generation, &user, period.into()).map(Into::into)).await
}

#[uniffi::export]
pub async fn lastfm_leaderboard(generation: u64, user: String, period: StatsPeriod) -> Result<Leaderboard, FfiError> {
    run(move || s::leaderboard(generation, &user, period.into()).map(Into::into)).await
}

fn map<A, B: From<A>>(v: Vec<A>) -> Vec<B> {
    v.into_iter().map(Into::into).collect()
}

impl From<StatsSource> for s::Source {
    fn from(source: StatsSource) -> Self {
        match source {
            StatsSource::Device => Self::Device,
            StatsSource::LastFm { user } => Self::LastFm(user),
        }
    }
}

impl From<StatsPeriod> for s::Period {
    fn from(p: StatsPeriod) -> Self {
        let kind = match p.kind {
            StatsPeriodKind::Week => s::PeriodKind::Week,
            StatsPeriodKind::Month => s::PeriodKind::Month,
            StatsPeriodKind::Year => s::PeriodKind::Year,
        };
        Self { kind, offset: p.offset, utc_offset_secs: p.utc_offset_secs }
    }
}

impl From<s::Range> for StatsRange {
    fn from(r: s::Range) -> Self {
        Self { from: r.from, to: r.to }
    }
}

impl From<s::Count> for StatsCount {
    fn from(c: s::Count) -> Self {
        Self { value: c.value, previous: c.previous }
    }
}

impl From<s::Bucket> for StatsBucket {
    fn from(b: s::Bucket) -> Self {
        Self { from: b.from, scrobbles: b.scrobbles }
    }
}

impl From<s::Item> for StatsItem {
    fn from(i: s::Item) -> Self {
        Self { name: i.name, artist: i.artist, plays: i.plays, image_url: i.image_url, all_time_plays: i.all_time_plays }
    }
}

impl From<s::Overview> for StatsOverview {
    fn from(o: s::Overview) -> Self {
        Self {
            range: o.range.into(),
            previous_range: o.previous_range.into(),
            scrobbles: o.scrobbles.into(),
            artists: o.artists.into(),
            albums: o.albums.into(),
            tracks: o.tracks.into(),
            buckets: map(o.buckets),
            top_artists: map(o.top_artists),
            top_albums: map(o.top_albums),
            top_tracks: map(o.top_tracks),
        }
    }
}

impl From<s::GenreSeries> for GenreSeries {
    fn from(g: s::GenreSeries) -> Self {
        Self { name: g.name, shares: g.shares }
    }
}

impl From<s::Discoveries> for Discoveries {
    fn from(d: s::Discoveries) -> Self {
        Self { new_artists: d.new_artists, new_albums: d.new_albums, new_tracks: d.new_tracks, top_new_artist: d.top_new_artist.map(Into::into) }
    }
}

impl From<s::FingerprintMetric> for FingerprintMetric {
    fn from(m: s::FingerprintMetric) -> Self {
        let kind = match m.kind {
            s::FingerprintKind::Consistency => FingerprintKind::Consistency,
            s::FingerprintKind::DiscoveryRate => FingerprintKind::DiscoveryRate,
            s::FingerprintKind::Variance => FingerprintKind::Variance,
            s::FingerprintKind::Concentration => FingerprintKind::Concentration,
            s::FingerprintKind::ReplayRate => FingerprintKind::ReplayRate,
        };
        Self { kind, value: m.value, previous: m.previous }
    }
}

impl From<s::Decade> for Decade {
    fn from(d: s::Decade) -> Self {
        Self { start_year: d.start_year, scrobbles: d.scrobbles, top_album: d.top_album }
    }
}

impl From<s::Mainstream> for Mainstream {
    fn from(m: s::Mainstream) -> Self {
        Self { score: m.score, previous: m.previous, most_obscure_artist: m.most_obscure_artist }
    }
}

impl From<s::Listening> for StatsListening {
    fn from(l: s::Listening) -> Self {
        Self { hours: l.hours, hours_sampled: l.hours_sampled, listening_secs: l.listening_secs, previous_listening_secs: l.previous_listening_secs }
    }
}

impl From<s::Genres> for StatsGenres {
    fn from(g: s::Genres) -> Self {
        Self { points: g.points, series: map(g.series) }
    }
}

impl From<s::Discovery> for StatsDiscovery {
    fn from(d: s::Discovery) -> Self {
        Self { discoveries: d.discoveries.into(), fingerprint: map(d.fingerprint) }
    }
}

impl From<s::FriendStats> for FriendStats {
    fn from(f: s::FriendStats) -> Self {
        Self {
            name: f.name,
            image_url: f.image_url,
            is_you: f.is_you,
            scrobbles: f.scrobbles,
            artists: f.artists,
            rank: f.rank,
            previous_rank: f.previous_rank,
            top_artist: f.top_artist,
            now_playing: f.now_playing,
        }
    }
}

impl From<s::MusicalMatch> for MusicalMatch {
    fn from(m: s::MusicalMatch) -> Self {
        let kind = match m.kind {
            s::MatchKind::TopArtist => MatchKind::TopArtist,
            s::MatchKind::TopTrack => MatchKind::TopTrack,
        };
        Self { friend: m.friend, kind, name: m.name, artist: m.artist, image_url: m.image_url }
    }
}

impl From<s::Leaderboard> for Leaderboard {
    fn from(l: s::Leaderboard) -> Self {
        Self { range: l.range.into(), entries: map(l.entries), matches: map(l.matches) }
    }
}
