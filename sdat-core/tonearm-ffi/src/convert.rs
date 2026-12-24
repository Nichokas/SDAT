//! Records shared by the screens and their conversion from core models.

use tonearm_core::discover::MixRef;
use tonearm_core::{genres, model};

/// Cover sizes: list rows / grids and the player / headers.
const SMALL: i32 = 320;
const LARGE: i32 = 1280;
/// Largest artist picture TIDAL serves (artists: 160/320/480/750; 1280 is 403).
const ARTIST_LARGE: i32 = 750;
/// Animated album covers: sharp on a phone-wide cover, at about half the bytes of the 1280 file.
const VIDEO: i32 = 1080;

fn opt(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// Streaming quality tiers shown in the quality menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Quality {
    /// AAC (`HEAACV1`, `AACLC`).
    Aac,
    /// CD: 16-bit FLAC.
    Cd,
    /// `HiFi`: Hi-Res FLAC (`FLAC_HIRES`).
    HiFi,
}

impl From<Quality> for model::TrackQuality {
    fn from(q: Quality) -> Self {
        match q {
            Quality::Aac => Self::High,
            Quality::Cd => Self::Lossless,
            Quality::HiFi => Self::HighResLossless,
        }
    }
}

/// What a stream or cache fill asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StreamRequest {
    pub quality: Quality,
    /// A track with a Dolby Atmos mix comes as that mix (`EAC3_JOC`) whatever `quality` is; any other track comes
    /// at `quality` or below.
    pub atmos: bool,
}

impl From<StreamRequest> for model::StreamRequest {
    fn from(r: StreamRequest) -> Self {
        Self { quality: r.quality.into(), atmos: r.atmos }
    }
}

impl From<model::TrackQuality> for Quality {
    fn from(q: model::TrackQuality) -> Self {
        match q {
            model::TrackQuality::HighResLossless => Self::HiFi,
            model::TrackQuality::Lossless => Self::Cd,
            model::TrackQuality::High | model::TrackQuality::Lossy => Self::Aac,
        }
    }
}

#[derive(Debug, Clone, Default, uniffi::Record, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ArtistRef {
    pub id: String,
    pub name: String,
    pub picture_url: Option<String>,
}

impl From<&model::ArtistInfo> for ArtistRef {
    fn from(a: &model::ArtistInfo) -> Self {
        ArtistRef { id: a.id.clone(), name: a.name.clone(), picture_url: opt(a.cover.cover_static(SMALL)) }
    }
}

#[derive(Debug, Clone, Default, uniffi::Record, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AlbumRef {
    pub id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub cover_url_large: Option<String>,
    /// Looping, silent MP4 that some albums have in place of a still cover.
    #[uniffi(default = None)]
    pub cover_video_url: Option<String>,
}

impl From<&model::AlbumInfo> for AlbumRef {
    fn from(a: &model::AlbumInfo) -> Self {
        AlbumRef {
            id: a.id.clone(),
            title: a.title.clone(),
            cover_url: opt(a.cover.cover_static(SMALL)),
            cover_url_large: opt(a.cover.cover_static(LARGE)),
            cover_video_url: opt(a.cover.cover_animated(VIDEO)),
        }
    }
}

#[derive(Debug, Clone, Default, uniffi::Record, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Track {
    pub id: String,
    pub title: String,
    /// "(Remastered)" etc., empty if none.
    pub version: String,
    pub duration_secs: u32,
    pub explicit: bool,
    pub streamable: bool,
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    #[uniffi(default = None)]
    pub bpm: Option<f64>,
    #[uniffi(default = None)]
    pub playlist_item_id: Option<String>,
}

impl From<&model::Track> for Track {
    fn from(t: &model::Track) -> Self {
        Track {
            id: t.info.id.clone(),
            title: t.info.title.clone(),
            version: t.info.version.clone(),
            duration_secs: u32::try_from(t.info.duration.as_secs()).unwrap_or(u32::MAX),
            explicit: t.info.flags.is_explicit(),
            streamable: t.info.streamable,
            artists: t.artists.iter().map(ArtistRef::from).collect(),
            album: t.album.as_ref().map(AlbumRef::from),
            bpm: t.info.bpm,
            playlist_item_id: t.playlist_item_id.clone(),
        }
    }
}

/// A genre of the favourite songs loaded so far. Its name is TIDAL's, in English.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GenreCount {
    pub id: String,
    pub name: String,
    pub track_count: u32,
}

impl From<&genres::GenreCount> for GenreCount {
    fn from(c: &genres::GenreCount) -> Self {
        GenreCount { id: c.genre.id.clone(), name: c.genre.name.clone(), track_count: u32::try_from(c.tracks).unwrap_or(u32::MAX) }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FavouriteTrack {
    pub track: Track,
    /// Every genre the song has: it belongs under each of them.
    pub genre_ids: Vec<String>,
}

impl From<&genres::FavouriteTrack> for FavouriteTrack {
    fn from(f: &genres::FavouriteTrack) -> Self {
        FavouriteTrack { track: Track::from(&f.track), genre_ids: f.genres.iter().map(|g| g.id.clone()).collect() }
    }
}

pub(crate) fn tracks(v: &[model::Track]) -> Vec<Track> {
    v.iter().map(Track::from).collect()
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub cover_url: Option<String>,
    pub cover_url_large: Option<String>,
    pub cover_video_url: Option<String>,
    /// `YYYY-MM-DD`.
    pub release_date: Option<String>,
    pub track_count: u32,
    pub duration_secs: u32,
}

impl From<&model::Album> for Album {
    fn from(a: &model::Album) -> Self {
        Album {
            id: a.info.id.clone(),
            title: a.info.title.clone(),
            artists: a.artists.iter().map(ArtistRef::from).collect(),
            cover_url: opt(a.info.cover.cover_static(SMALL)),
            cover_url_large: opt(a.info.cover.cover_static(LARGE)),
            cover_video_url: opt(a.info.cover.cover_animated(VIDEO)),
            release_date: a.info.released_at.map(|d| d.to_string()),
            track_count: u32::try_from(a.count).unwrap_or(0),
            duration_secs: u32::try_from(a.info.duration.as_secs()).unwrap_or(u32::MAX),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    /// Empty if none.
    pub description: String,
    /// TIDAL mixes and radios are read-only playlists.
    pub is_mix: bool,
    pub creator: Option<String>,
    pub cover_url: Option<String>,
    pub cover_url_large: Option<String>,
    pub track_count: u32,
    pub duration_secs: u32,
    /// Unix seconds of the last modification ("Updated today").
    pub updated_at: Option<i64>,
}

impl From<&model::Playlist> for Playlist {
    fn from(p: &model::Playlist) -> Self {
        Playlist {
            id: p.info.id.clone(),
            title: p.info.title.clone(),
            description: p.info.description.clone(),
            is_mix: p.info.is_mix(),
            creator: p.creator.as_ref().map(|c| c.name.clone()),
            cover_url: opt(p.info.cover.cover_static(SMALL)),
            cover_url_large: opt(p.info.cover.cover_static(LARGE)),
            track_count: u32::try_from(p.count).unwrap_or(0),
            duration_secs: u32::try_from(p.info.duration.as_secs()).unwrap_or(u32::MAX),
            updated_at: p.info.updated_at.or(p.info.created_at).map(|d| d.timestamp()),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub picture_url: Option<String>,
    pub bio: String,
    pub followers: i64,
}

impl From<&model::Artist> for Artist {
    fn from(a: &model::Artist) -> Self {
        Artist {
            id: a.info.id.clone(),
            name: a.info.name.clone(),
            picture_url: opt(a.info.cover.cover_static(ARTIST_LARGE)),
            bio: a.description.clone(),
            followers: a.follower_count,
        }
    }
}

/// A TIDAL mix of the home feed (Discover sources).
#[derive(Debug, Clone, uniffi::Record)]
pub struct Mix {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub image_url: Option<String>,
}

impl From<&MixRef> for Mix {
    fn from(m: &MixRef) -> Self {
        Mix { id: m.id.clone(), title: m.title.clone(), subtitle: m.subtitle.clone(), image_url: opt(m.image_url.clone()) }
    }
}

impl From<&Mix> for MixRef {
    fn from(m: &Mix) -> Self {
        MixRef { id: m.id.clone(), title: m.title.clone(), subtitle: m.subtitle.clone(), image_url: m.image_url.clone().unwrap_or_default() }
    }
}
