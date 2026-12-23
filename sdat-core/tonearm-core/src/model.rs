//! Service-independent domain model (port of `pkg/tonearm`).
//!
//! Go used interfaces
//! with one implementation per backend (openapi / v2); here every concept is a
//! concrete struct that both backends convert into.

use std::time::Duration;

use crate::api::{legacy, openapi};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum TrackQuality {
    #[default]
    #[serde(rename = "HI_RES_LOSSLESS")]
    HighResLossless,
    #[serde(rename = "LOSSLESS")]
    Lossless,
    #[serde(rename = "HIGH")]
    High,
    #[serde(rename = "LOW")]
    Lossy,
}

impl TrackQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            TrackQuality::HighResLossless => "HI_RES_LOSSLESS",
            TrackQuality::Lossless => "LOSSLESS",
            TrackQuality::High => "HIGH",
            TrackQuality::Lossy => "LOW",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "HI_RES_LOSSLESS" => TrackQuality::HighResLossless,
            "LOSSLESS" => TrackQuality::Lossless,
            "HIGH" => TrackQuality::High,
            "LOW" => TrackQuality::Lossy,
            _ => return None,
        })
    }
}

/// What a stream fetch asks TIDAL for. With `atmos`, a track that has a Dolby Atmos mix comes as that mix whatever
/// `quality` is; any other track comes as its best stereo tier up to `quality`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamRequest {
    pub quality: TrackQuality,
    pub atmos: bool,
}

impl From<TrackQuality> for StreamRequest {
    fn from(quality: TrackQuality) -> Self {
        Self { quality, atmos: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrackFlag(pub u8);
impl TrackFlag {
    pub const NONE: TrackFlag = TrackFlag(0);
    pub const EXPLICIT: u8 = 1;
    pub const AI: u8 = 2;
    pub fn is_ai(self) -> bool {
        self.0 & Self::AI != 0
    }
    pub fn is_explicit(self) -> bool {
        self.0 & Self::EXPLICIT != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceType {
    Album,
    Track,
    Artist,
    Playlist,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cover {
    pub animated: String,
    pub static_: String,
}

impl Cover {
    pub fn new(animated: impl Into<String>, static_: impl Into<String>) -> Self {
        Cover { animated: animated.into(), static_: static_.into() }
    }
    pub fn has_animated(&self) -> bool {
        !self.animated.is_empty()
    }
    pub fn has_static(&self) -> bool {
        !self.static_.is_empty()
    }
}

/// Where a cover comes from. `OpenAPI` objects carry several artwork sizes, legacy
/// ones only image/video IDs.
#[derive(Debug, Clone, Default)]
pub enum CoverSource {
    #[default]
    None,
    Artworks(openapi::Artworks),
    Ids { image: String, video: String },
    Url(String),
}

pub fn image_url(id: &str) -> String {
    format!("{}/images/{}/160x160.jpg", crate::config::get().resources_base_url(), id.replace('-', "/"))
}
/// Square sizes TIDAL serves video covers in.
const VIDEO_SIZES: [i64; 7] = [80, 160, 320, 640, 750, 1080, 1280];

/// The smallest video cover at least `size` wide, or the largest.
pub fn video_url(id: &str, size: i64) -> String {
    let [.., largest] = VIDEO_SIZES;
    let px = VIDEO_SIZES.into_iter().find(|&s| s >= size).unwrap_or(largest);
    format!("{}/videos/{}/{px}x{px}.mp4", crate::config::get().resources_base_url(), id.replace('-', "/"))
}

impl CoverSource {
    fn clamp_size(preferred_size: i32) -> i64 {
        // Go passes math.MaxInt to request the largest file; keep that sentinel.
        if preferred_size == i32::MAX { i64::MAX } else { i64::from(preferred_size.max(0)) }
    }

    pub fn cover(&self, preferred_size: i32) -> Cover {
        let size = Self::clamp_size(preferred_size);
        match self {
            CoverSource::None => Cover::default(),
            CoverSource::Artworks(a) => Cover::new(
                a.at_least(size, openapi::ARTWORK_MEDIA_TYPE_VIDEO),
                a.at_least(size, openapi::ARTWORK_MEDIA_TYPE_IMAGE),
            ),
            CoverSource::Ids { image, video } => Cover::new(
                if video.is_empty() { String::new() } else { video_url(video, size) },
                if image.is_empty() { String::new() } else { image_url(image) },
            ),
            CoverSource::Url(u) => Cover::new("", u.clone()),
        }
    }

    pub fn cover_static(&self, preferred_size: i32) -> String {
        let size = Self::clamp_size(preferred_size);
        match self {
            CoverSource::None => String::new(),
            CoverSource::Artworks(a) => a.at_least(size, openapi::ARTWORK_MEDIA_TYPE_IMAGE),
            CoverSource::Ids { image, .. } => if image.is_empty() { String::new() } else { image_url(image) },
            CoverSource::Url(u) => u.clone(),
        }
    }

    pub fn cover_animated(&self, preferred_size: i32) -> String {
        let size = Self::clamp_size(preferred_size);
        match self {
            CoverSource::None | CoverSource::Url(_) => String::new(),
            CoverSource::Artworks(a) => a.at_least(size, openapi::ARTWORK_MEDIA_TYPE_VIDEO),
            CoverSource::Ids { video, .. } => if video.is_empty() { String::new() } else { video_url(video, size) },
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ArtistInfo {
    pub id: String,
    pub name: String,
    pub cover: CoverSource,
}

impl ArtistInfo {
    pub fn title(&self) -> &str {
        &self.name
    }
    pub fn route(&self) -> String {
        format!("artist/{}", self.id)
    }
    pub fn url(&self) -> String {
        format!("https://tidal.com/artist/{}", self.id)
    }
    pub fn cover(&self, size: i32) -> Cover {
        self.cover.cover(size)
    }
}

pub fn artist_names(a: &[ArtistInfo]) -> Vec<String> {
    a.iter().map(|a| a.name.clone()).collect()
}

#[derive(Debug, Clone, Default)]
pub struct Artist {
    pub info: ArtistInfo,
    pub description: String,
    pub follower_count: i64,
}

#[derive(Debug, Clone, Default)]
pub struct AlbumInfo {
    pub id: String,
    pub title: String,
    pub duration: Duration,
    pub released_at: Option<chrono::NaiveDate>,
    pub cover: CoverSource,
}

impl AlbumInfo {
    pub fn route(&self) -> String {
        format!("album/{}", self.id)
    }
    pub fn url(&self) -> String {
        format!("https://tidal.com/album/{}", self.id)
    }
    pub fn cover(&self, size: i32) -> Cover {
        self.cover.cover(size)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Album {
    pub info: AlbumInfo,
    pub artists: Vec<ArtistInfo>,
    pub count: i64,
}

#[derive(Debug, Clone, Default)]
pub struct PlaylistInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Last modification (`OpenAPI` only).
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
    pub duration: Duration,
    pub cover: CoverSource,
    /// Legacy (v2) playlists never report as mix.
    pub legacy: bool,
}

impl PlaylistInfo {
    pub fn is_mix(&self) -> bool {
        !self.legacy && !self.id.contains('-')
    }
    pub fn route(&self) -> String {
        format!("playlist/{}", self.id)
    }
    pub fn url(&self) -> String {
        if self.is_mix() {
            format!("https://tidal.com/mix/{}", self.id)
        } else {
            format!("https://tidal.com/playlist/{}", self.id)
        }
    }
    pub fn cover(&self, size: i32) -> Cover {
        self.cover.cover(size)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Playlist {
    pub info: PlaylistInfo,
    pub count: i64,
    pub creator: Option<ArtistInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct TrackInfo {
    pub id: String,
    pub title: String,
    pub version: String,
    pub duration: Duration,
    pub flags: TrackFlag,
    pub streamable: bool,
    pub bpm: Option<f64>,
}

impl TrackInfo {
    pub fn url(&self) -> String {
        format!("https://tidal.com/track/{}", self.id)
    }
    /// Port of tonearm.FormatTitle.
    pub fn formatted_title(&self) -> String {
        // Go: the AI marker replaces the version suffix.
        let mut suffix = if self.flags.is_ai() {
            " \u{1F170}".to_owned()
        } else if self.version.is_empty() {
            String::new()
        } else {
            format!(" ({})", self.version)
        };
        if self.flags.is_explicit() {
            suffix.push_str(" \u{1F174}");
        }
        format!("{}{}", self.title, suffix)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Track {
    pub info: TrackInfo,
    pub artists: Vec<ArtistInfo>,
    pub album: Option<AlbumInfo>,
    /// Identifies this occurrence when the track was loaded from a playlist.
    pub playlist_item_id: Option<String>,
}

impl Track {
    pub fn id(&self) -> &str {
        &self.info.id
    }
    pub fn title(&self) -> &str {
        &self.info.title
    }
    pub fn formatted_title(&self) -> String {
        self.info.formatted_title()
    }
    pub fn duration(&self) -> Duration {
        self.info.duration
    }
    pub fn url(&self) -> String {
        self.info.url()
    }
    pub fn cover(&self, size: i32) -> Cover {
        self.album.as_ref().map(|a| a.cover(size)).unwrap_or_default()
    }
    pub fn route(&self) -> String {
        format!("album/{}", self.album.as_ref().map_or("", |a| a.id.as_str()))
    }
    pub fn artist_names(&self) -> Vec<String> {
        artist_names(&self.artists)
    }
}

/// A thing that can be played/navigated to (tonearm.PlaybackSource).
#[derive(Debug, Clone)]
pub enum PlaybackSource {
    Album(AlbumInfo),
    Artist(ArtistInfo),
    Playlist(PlaylistInfo),
    Track(Box<Track>),
    MyTracks,
    /// Any other track list (search results, page modules): its title and route.
    List { title: String, route: String },
}

/// Index in `tracks` to start a list playback at when the row `pos` showing
/// `clicked_id` was activated. Falls back to looking the id up (the list may
/// have changed since), then to the top.
pub fn queue_start(tracks: &[Track], clicked_id: &str, pos: usize) -> usize {
    if tracks.get(pos).is_some_and(|t| t.id() == clicked_id) {
        return pos;
    }
    tracks.iter().position(|t| t.id() == clicked_id).unwrap_or(0)
}

impl PlaybackSource {
    pub fn title(&self) -> String {
        match self {
            PlaybackSource::Album(a) => a.title.clone(),
            PlaybackSource::Artist(a) => a.name.clone(),
            PlaybackSource::Playlist(p) => p.title.clone(),
            PlaybackSource::Track(t) => t.info.title.clone(),
            PlaybackSource::MyTracks => crate::i18n::tr("My Tracks"),
            PlaybackSource::List { title, .. } => title.clone(),
        }
    }
    pub fn route(&self) -> String {
        match self {
            PlaybackSource::Album(a) => a.route(),
            PlaybackSource::Artist(a) => a.route(),
            PlaybackSource::Playlist(p) => p.route(),
            PlaybackSource::Track(t) => t.route(),
            PlaybackSource::MyTracks => "my-collection/tracks".into(),
            PlaybackSource::List { route, .. } => route.clone(),
        }
    }
    pub fn cover(&self, size: i32) -> Cover {
        match self {
            PlaybackSource::Album(a) => a.cover(size),
            PlaybackSource::Artist(a) => a.cover(size),
            PlaybackSource::Playlist(p) => p.cover(size),
            PlaybackSource::Track(t) => t.cover(size),
            // My Tracks: the tidal.com asset answers 403; the UI shows a bundled icon instead.
            PlaybackSource::MyTracks | PlaybackSource::List { .. } => Cover::default(),
        }
    }
    pub fn source_type(&self) -> SourceType {
        match self {
            PlaybackSource::Album(_) => SourceType::Album,
            PlaybackSource::Artist(_) => SourceType::Artist,
            PlaybackSource::Playlist(_) | PlaybackSource::MyTracks | PlaybackSource::List { .. } => SourceType::Playlist,
            PlaybackSource::Track(_) => SourceType::Track,
        }
    }
    pub fn url(&self) -> String {
        match self {
            PlaybackSource::Album(a) => a.url(),
            PlaybackSource::Artist(a) => a.url(),
            PlaybackSource::Playlist(p) => p.url(),
            PlaybackSource::Track(t) => t.url(),
            PlaybackSource::MyTracks => "https://tidal.com/my-collection/tracks".into(),
            PlaybackSource::List { route, .. } => format!("https://tidal.com/{route}"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Normalization {
    pub peak: f64,
    pub gain: f64,
}

// The desktop saves these numbers in its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayGainMode {
    Auto = 0,
    Album = 1,
    Track = 2,
}

impl ReplayGainMode {
    /// Whether the album gain goes before the track gain.
    pub fn prefers_album(self, in_album: bool) -> bool {
        match self {
            ReplayGainMode::Album => true,
            ReplayGainMode::Track => false,
            ReplayGainMode::Auto => in_album,
        }
    }
}

/// Volume (0 to 1) for a player that can only turn a stream down, low enough that its peak does not clip.
pub fn normalized_volume(track: Option<Normalization>, album: Option<Normalization>, mode: ReplayGainMode, in_album: bool) -> f64 {
    let gain = if mode.prefers_album(in_album) { album.or(track) } else { track.or(album) };
    gain.map_or(1.0, |n| {
        let peak_limit = if n.peak.is_finite() && n.peak > 1.0 { n.peak.recip() } else { 1.0 };
        10f64.powf(n.gain / 20.0).min(peak_limit)
    })
}

#[derive(Debug, Clone, Default)]
pub struct TrackManifest {
    pub album_normalization: Option<Normalization>,
    pub track_normalization: Option<Normalization>,
    pub quality: TrackQuality,
    /// Manifest URL: a DASH document or an HLS master playlist.
    pub url: String,
    /// Formats TIDAL actually delivered (`HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES`), or `EAC3_JOC` alone for a Dolby
    /// Atmos mix.
    pub formats: Vec<String>,
}

impl TrackManifest {
    pub fn atmos(&self) -> bool {
        openapi::is_atmos(&self.formats)
    }
}

/// Port of tidalapi.FormatDuration.
pub fn format_duration(d: Duration) -> String {
    let total = d.as_secs();
    let days = total / 86400;
    let rem = total % 86400;
    let (h, m, s) = (rem / 3600, (rem / 60) % 60, rem % 60);
    if days > 0 {
        format!("{days}d {h}:{m:02}:{s:02}")
    } else if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

// ---------------- conversions: OpenAPI ----------------

fn artist_info_from_data(a: &openapi::ArtistData, included: &openapi::IncludedObjects) -> ArtistInfo {
    ArtistInfo {
        id: a.id.clone(),
        name: a.attributes.name.clone(),
        cover: CoverSource::Artworks(included.plain_artworks(&a.relationships.profile_art.data)),
    }
}

fn album_info_from_data(a: &openapi::AlbumData, included: &openapi::IncludedObjects) -> AlbumInfo {
    AlbumInfo {
        id: a.id.clone(),
        title: a.attributes.title.clone(),
        duration: a.attributes.duration,
        released_at: a.attributes.release_date,
        cover: CoverSource::Artworks(included.plain_artworks(&a.relationships.cover_art.data)),
    }
}

pub fn artist_from_openapi(a: &openapi::Artist) -> ArtistInfo {
    artist_info_from_data(&a.data, &a.included)
}

pub fn album_info_from_openapi(a: &openapi::Album) -> AlbumInfo {
    album_info_from_data(&a.data, &a.included)
}

pub fn album_from_openapi(a: &openapi::Album) -> Album {
    Album {
        info: album_info_from_data(&a.data, &a.included),
        artists: a
            .included
            .iter_typed(&a.data.relationships.artists.data, openapi::OBJECT_TYPE_ARTISTS)
            .filter_map(openapi::IncludedObject::as_artist)
            .map(|artist| artist_info_from_data(artist, &a.included))
            .collect(),
        count: a.data.attributes.number_of_items,
    }
}

pub fn playlist_info_from_openapi(p: &openapi::Playlist) -> PlaylistInfo {
    PlaylistInfo {
        id: p.data.id.clone(),
        title: p.data.attributes.name.clone(),
        description: p.data.attributes.description.clone(),
        created_at: p.data.attributes.created_at,
        updated_at: p.data.attributes.last_modified_at,
        duration: p.data.attributes.duration.unwrap_or_default(),
        cover: CoverSource::Artworks(p.included.plain_artworks(&p.data.relationships.cover_art.data)),
        legacy: false,
    }
}

pub fn playlist_from_openapi(p: &openapi::Playlist) -> Playlist {
    Playlist {
        info: playlist_info_from_openapi(p),
        count: p.data.attributes.number_of_items,
        creator: p
            .included
            .iter_typed(&p.data.relationships.owner_profiles.data, openapi::OBJECT_TYPE_ARTISTS)
            .find_map(openapi::IncludedObject::as_artist)
            .map(|artist| artist_info_from_data(artist, &p.included)),
    }
}

pub fn track_info_from_openapi(t: &openapi::Track) -> TrackInfo {
    let a = &t.data.attributes;
    let mut flags = 0;
    if a.ai {
        flags |= TrackFlag::AI;
    }
    if a.explicit {
        flags |= TrackFlag::EXPLICIT;
    }
    TrackInfo {
        id: t.data.id.clone(),
        title: a.title.clone(),
        version: a.version.clone(),
        duration: a.duration,
        flags: TrackFlag(flags),
        streamable: a.availability.iter().any(|x| x == openapi::TRACK_AVAILABILITY_STREAM),
        bpm: (a.bpm > 0.0).then_some(a.bpm),
    }
}

pub fn track_from_openapi(t: &openapi::Track) -> Track {
    Track {
        info: track_info_from_openapi(t),
        artists: t
            .included
            .iter_typed(&t.data.relationships.artists.data, openapi::OBJECT_TYPE_ARTISTS)
            .filter_map(openapi::IncludedObject::as_artist)
            .map(|artist| artist_info_from_data(artist, &t.included))
            .collect(),
        album: t
            .included
            .iter_typed(&t.data.relationships.albums.data, openapi::OBJECT_TYPE_ALBUMS)
            .find_map(openapi::IncludedObject::as_album)
            .map(|album| album_info_from_data(album, &t.included)),
        playlist_item_id: None,
    }
}

pub fn manifest_from_openapi(m: &openapi::TrackManifest) -> TrackManifest {
    let a = &m.data.attributes;
    let norm = |n: &Option<openapi::AudioNormalizationData>| n.as_ref().map(|n| Normalization { peak: f64::from(n.peak_amplitude), gain: f64::from(n.replay_gain) });
    TrackManifest {
        album_normalization: norm(&a.album_audio_normalization_data),
        track_normalization: norm(&a.track_audio_normalization_data),
        quality: openapi::quality_from_formats(&a.formats),
        url: a.uri.clone(),
        formats: a.formats.clone(),
    }
}

// ---------------- conversions: legacy v2 ----------------

pub fn artist_from_v2(a: &legacy::ArtistItemData) -> ArtistInfo {
    ArtistInfo {
        id: a.id.to_string(),
        name: a.name.clone(),
        cover: CoverSource::Ids { image: a.picture.clone(), video: String::new() },
    }
}

pub fn album_from_v2(a: &legacy::AlbumItemData) -> Album {
    Album {
        info: AlbumInfo {
            id: a.id.to_string(),
            title: a.title.clone(),
            duration: Duration::from_secs(a.duration.max(0) as u64),
            released_at: a.release_date,
            cover: CoverSource::Ids { image: a.cover.clone(), video: a.video_cover.clone() },
        },
        artists: a.artists.iter().map(artist_from_v2).collect(),
        count: 0,
    }
}

pub fn playlist_from_v2(p: &legacy::PlaylistItemData) -> Playlist {
    let created_at = chrono::DateTime::parse_from_str(&p.created_at, "%Y-%m-%dT%H:%M:%S%.3f%z").ok().map(|d| d.with_timezone(&chrono::Utc));
    Playlist {
        info: PlaylistInfo {
            id: p.uuid.clone(),
            title: p.title.clone(),
            description: p.description.clone(),
            created_at,
            updated_at: None,
            duration: Duration::from_secs(p.duration.max(0) as u64),
            cover: CoverSource::Ids { image: p.square_image.clone(), video: String::new() },
            legacy: true,
        },
        count: p.number_of_tracks,
        creator: if p.creator.id == 0 {
            None
        } else {
            Some(artist_from_v2(&legacy::ArtistItemData { id: p.creator.id, name: p.creator.name.clone(), picture: p.creator.picture.clone() }))
        },
    }
}

pub fn track_from_v2(t: &legacy::TrackItemData) -> Track {
    let mut flags = 0;
    if t.ai {
        flags |= TrackFlag::AI;
    }
    if t.explicit {
        flags |= TrackFlag::EXPLICIT;
    }
    Track {
        info: TrackInfo {
            id: t.id.to_string(),
            title: t.title.clone(),
            version: t.version.clone(),
            duration: Duration::from_secs(t.duration.max(0) as u64),
            flags: TrackFlag(flags),
            streamable: t.allow_streaming,
            bpm: t.bpm.filter(|b| *b > 0.0),
        },
        artists: t.artists.iter().map(artist_from_v2).collect(),
        album: Some(AlbumInfo {
            id: t.album.id.to_string(),
            title: t.album.title.clone(),
            duration: Duration::ZERO,
            released_at: t.album.release_date,
            cover: CoverSource::Ids { image: t.album.cover.clone(), video: t.album.video_cover.clone() },
        }),
        playlist_item_id: None,
    }
}

pub fn artist_page_from_v2(p: &legacy::ArtistPage) -> Artist {
    let info = match &p.item.data {
        legacy::ItemData::Artist(a) => artist_from_v2(a),
        _ => ArtistInfo::default(),
    };
    Artist { info, description: plain_bio(&p.header.biography.text), follower_count: p.header.followers_amount }
}

/// TIDAL biographies carry `[wimpLink ...]text[/wimpLink]` and `<br/>`; returns plain text.
fn plain_bio(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(['[', '<']) {
        out.push_str(&rest[..i]);
        let close = if rest[i..].starts_with('[') { ']' } else { '>' };
        let tag = tag_end(&rest[i..], close).map(|j| (j, rest[i + 1..i + j].to_ascii_lowercase()));
        if let Some((j, t)) = tag.filter(|(_, t)| is_markup(close, t)) {
            if t.starts_with("br") || t.starts_with("/p") {
                out.push('\n');
            }
            rest = &rest[i + j + 1..];
        } else {
            out.push_str(&rest[i..=i]);
            rest = &rest[i + 1..];
        }
    }
    out.push_str(rest);
    decode_entities(&out).trim().to_string()
}

/// Byte offset of `close`, skipping quoted attribute values such as `title="A > B"`.
fn tag_end(s: &str, close: char) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, _) if c == close => return Some(i),
            _ => {}
        }
    }
    None
}

/// `[...]` is markup only as `wimpLink`; `<...>` is markup when it reads as an HTML tag, so prose like `<3` survives.
fn is_markup(close: char, t: &str) -> bool {
    let name = t.strip_prefix('/').unwrap_or(t);
    let name = &name[..name.find(|c: char| c == '/' || c.is_ascii_whitespace()).unwrap_or(name.len())];
    match close {
        ']' => name == "wimplink",
        _ => name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric()),
    }
}

fn decode_entities(s: &str) -> String {
    const ENTITIES: [(&str, char); 5] = [("&amp;", '&'), ("&quot;", '"'), ("&#39;", '\''), ("&lt;", '<'), ("&gt;", '>')];
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some((e, c)) = ENTITIES.iter().find(|(e, _)| rest.starts_with(e)) {
            out.push(*c);
            rest = &rest[e.len()..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr_(id: &str) -> Track {
        let mut t = Track::default();
        t.info.id = id.into();
        t
    }

    #[test]
    fn list_queue_starts_at_the_clicked_track() {
        let l: Vec<_> = ["a", "b", "c", "d"].map(tr_).into();
        assert_eq!(queue_start(&l, "c", 2), 2);
        // list shifted since the click (e.g. revalidated): find by id
        assert_eq!(queue_start(&l, "b", 3), 1);
        assert_eq!(queue_start(&l, "zz", 1), 0);
        assert_eq!(queue_start(&[], "a", 0), 0);
    }
    #[test]
    fn bio_markup_becomes_plain_text() {
        let b = "Daft Punk is [wimpLink artistId=\"1\"]an organism[/wimpLink].<br/><br/>Masked &amp; robotic.";
        assert_eq!(plain_bio(b), "Daft Punk is an organism.\n\nMasked & robotic.");
    }
    #[test]
    fn bio_keeps_text_that_is_not_markup() {
        assert_eq!(plain_bio("Known as [the Boss], Rock <3 Pop > Jazz."), "Known as [the Boss], Rock <3 Pop > Jazz.");
        assert_eq!(plain_bio("<p>Shows &amp;lt; literally</p>A<br\n/>B"), "Shows &lt; literally\nA\nB");
        assert_eq!(plain_bio("A<BR/>B</P>C"), "A\nB\nC");
        assert_eq!(plain_bio("Led by <em>Stipe</em>, <a href=\"x\">more</a>"), "Led by Stipe, more");
        assert_eq!(plain_bio("<a title=\"A > B\">Artist</a>'s band"), "Artist's band");
    }

    #[test]
    fn artist_page_bio_is_plain_text() {
        let page: legacy::ArtistPage = serde_json::from_str(
            r#"{"header":{"biography":{"text":"[wimpLink artistId=\"50073624\"]R.E.M.[/wimpLink] marked a turn.<br/>Garage &amp; rock."}}}"#,
        )
        .expect("artist page json");
        assert_eq!(artist_page_from_v2(&page).description, "R.E.M. marked a turn.\nGarage & rock.");
    }
    #[test]
    fn durations() {
        assert_eq!(format_duration(Duration::from_secs(65)), "1:05");
        assert_eq!(format_duration(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(format_duration(Duration::from_hours(25)), "1d 1:00:00");
    }
    #[test]
    fn titles() {
        let mut t = TrackInfo { title: "Song".into(), version: "Live".into(), ..Default::default() };
        assert_eq!(t.formatted_title(), "Song (Live)");
        t.flags = TrackFlag(TrackFlag::AI | TrackFlag::EXPLICIT);
        assert_eq!(t.formatted_title(), "Song \u{1F170} \u{1F174}");
    }
    #[test]
    fn bpm_is_none_when_unknown() {
        let v1 = |j: &str| track_from_v2(&serde_json::from_str::<legacy::TrackItemData>(j).unwrap()).info.bpm;
        assert_eq!(v1(r#"{"id":1,"bpm":128}"#), Some(128.0));
        assert_eq!(v1(r#"{"id":1,"bpm":null}"#), None);
        assert_eq!(v1(r#"{"id":1}"#), None);
        let mut t = openapi::Track::default();
        assert_eq!(track_info_from_openapi(&t).bpm, None);
        t.data.attributes.bpm = 94.0;
        assert_eq!(track_info_from_openapi(&t).bpm, Some(94.0));
    }
}

#[cfg(test)]
#[expect(clippy::field_reassign_with_default, reason = "fixtures only set the fields under test")]
mod cover_tests {
    use super::*;
    use crate::api::openapi::{ArtworkData, ArtworkFile, Artworks};

    fn file(px: i64) -> ArtworkFile {
        let mut f = ArtworkFile::default();
        f.href = format!("{px}.jpg");
        f.meta.width = px;
        f.meta.height = px;
        f
    }

    #[test]
    fn max_size_picks_largest_file() {
        let mut a = ArtworkData::default();
        a.attributes.media_type = crate::api::openapi::ARTWORK_MEDIA_TYPE_IMAGE.into();
        a.attributes.files = vec![file(80), file(1280), file(320)];
        let src = CoverSource::Artworks(Artworks(vec![a]));
        assert_eq!(src.cover(i32::MAX).static_, "1280.jpg");
        assert_eq!(src.cover(80).static_, "80.jpg");
        assert_eq!(src.cover(100).static_, "320.jpg");
    }

    #[test]
    fn legacy_video_cover_follows_the_size() {
        let src = CoverSource::Ids { image: String::new(), video: "ab-cd".into() };
        assert!(src.cover(80).animated.ends_with("/videos/ab/cd/80x80.mp4"));
        assert!(src.cover(1000).animated.ends_with("/videos/ab/cd/1080x1080.mp4"));
        assert!(src.cover(i32::MAX).animated.ends_with("/videos/ab/cd/1280x1280.mp4"));
    }
}

#[cfg(test)]
mod normalization_tests {
    use super::{Normalization, ReplayGainMode, normalized_volume};

    const TRACK: Normalization = Normalization { gain: -6.0, peak: 0.9 };
    const ALBUM: Normalization = Normalization { gain: -9.0, peak: 0.98 };

    fn db(volume: f64) -> f64 {
        (20.0 * volume.log10() * 100.0).round() / 100.0
    }

    #[test]
    fn mode_picks_the_gain() {
        use ReplayGainMode::{Album, Auto, Track};
        for (mode, in_album, expected) in
            [(Track, true, -6.0), (Track, false, -6.0), (Album, true, -9.0), (Album, false, -9.0), (Auto, true, -9.0), (Auto, false, -6.0)]
        {
            assert_eq!(db(normalized_volume(Some(TRACK), Some(ALBUM), mode, in_album)), expected, "{mode:?} in_album={in_album}");
        }
    }

    #[test]
    fn a_missing_gain_falls_back_to_the_other_or_unity() {
        assert_eq!(db(normalized_volume(Some(TRACK), None, ReplayGainMode::Album, true)), -6.0);
        assert_eq!(db(normalized_volume(None, Some(ALBUM), ReplayGainMode::Track, false)), -9.0);
        assert_eq!(normalized_volume(None, None, ReplayGainMode::Auto, true), 1.0);
    }

    #[test]
    fn never_boosts_and_keeps_peaks_below_full_scale() {
        let quiet = Normalization { gain: 4.0, peak: 0.5 };
        assert_eq!(normalized_volume(Some(quiet), None, ReplayGainMode::Track, false), 1.0);
        let hot = Normalization { gain: -1.0, peak: 1.25 };
        assert_eq!(normalized_volume(Some(hot), None, ReplayGainMode::Track, false), 0.8);
    }

    #[test]
    fn invalid_peaks_keep_the_selected_gain() {
        for peak in [-1.0, 0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let track = Normalization { gain: -6.02, peak };
            let volume = normalized_volume(Some(track), Some(ALBUM), ReplayGainMode::Track, true);
            assert!((volume - 0.5).abs() < 0.0001, "peak {peak:?} gave volume {volume}, expected about 0.5");
        }
    }
}
