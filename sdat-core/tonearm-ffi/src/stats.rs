//! Stats tab: a Last.fm user's listening for a calendar week, month or year,
//! and how their Last.fm friends compare. Read-only calls with the app's API
//! key and the user's name; no session key needed.

use crate::FfiError;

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

/// One genre's share of each point of [`StatsDetails::genre_points`], 0 to 1.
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
    /// Share of the period's days with any scrobble.
    Consistency,
    /// Share of scrobbles from artists new to the user.
    DiscoveryRate,
    /// How much the days differ: coefficient of variation of daily scrobbles, capped at 1.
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

/// The slow part of the screen: per-artist and per-album lookups, loaded after the overview.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StatsDetails {
    /// Scrobbles per local hour, 24 values starting at midnight.
    pub hours: Vec<u32>,
    /// True when `hours` comes from a sample of the period's scrobbles, not all of them.
    pub hours_sampled: bool,
    /// Estimated from the average length of the most played tracks.
    pub listening_secs: u64,
    pub previous_listening_secs: u64,
    /// Start of each point of the genre chart, oldest first: 8 weeks, 6 months or 5 years ending with this period.
    pub genre_points: Vec<i64>,
    /// The five biggest genres of this period.
    pub genres: Vec<GenreSeries>,
    pub discoveries: Discoveries,
    pub fingerprint: Vec<FingerprintMetric>,
    /// Oldest first, only decades with scrobbles.
    pub decades: Vec<Decade>,
    pub mainstream: Mainstream,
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

/// `user`: the Last.fm name from [`crate::LastFmSession`].
#[uniffi::export]
pub async fn lastfm_stats_overview(user: String, period: StatsPeriod) -> Result<StatsOverview, FfiError> {
    let _ = (user, period);
    Err(FfiError::Other { detail: "not implemented".into() })
}

#[uniffi::export]
pub async fn lastfm_stats_details(user: String, period: StatsPeriod) -> Result<StatsDetails, FfiError> {
    let _ = (user, period);
    Err(FfiError::Other { detail: "not implemented".into() })
}

#[uniffi::export]
pub async fn lastfm_leaderboard(user: String, period: StatsPeriod) -> Result<Leaderboard, FfiError> {
    let _ = (user, period);
    Err(FfiError::Other { detail: "not implemented".into() })
}
