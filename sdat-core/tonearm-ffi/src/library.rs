//! Discover, Search, My Collection, Album, Playlist and Artist data, plus
//! favourites and "add to playlist".

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tonearm_core::service::{self, Paginator, SearchTarget};
use tonearm_core::{api, discover, explore, genres, model, playlists, state};

use crate::convert::tracks;
use crate::{Album, AlbumOrder, Artist, ArtistOrder, ArtistRef, FavouriteTrack, FfiError, GenreCount, Mix, Playlist, PlaylistOrder, Track, TrackOrder, run};

macro_rules! pager {
    ($(#[$m:meta])* $name:ident, $core:ty, $rec:ty) => {
        $(#[$m])*
        #[derive(Debug, uniffi::Object)]
        pub struct $name(Arc<Mutex<Paginator<$core>>>);

        impl $name {
            pub(crate) fn new(p: Paginator<$core>) -> Arc<Self> {
                Arc::new($name(Arc::new(Mutex::new(p))))
            }
        }

        #[uniffi::export]
        impl $name {
            /// The next page, `None` when there are no more.
            pub async fn next_page(&self) -> Result<Option<Vec<$rec>>, FfiError> {
                let p = Arc::clone(&self.0);
                let page = run(move || {
                    let mut p = p.lock().unwrap_or_else(PoisonError::into_inner);
                    if p.is_consumed() { Ok(None) } else { p.next_page().map(Some) }
                })
                .await?;
                Ok(page.map(|v| v.iter().map(<$rec>::from).collect()))
            }
        }
    };
}

pager!(/** Pages of tracks. */ TrackPager, model::Track, Track);
pager!(/** Pages of albums. */ AlbumPager, model::Album, Album);
pager!(/** Pages of artists. */ ArtistPager, model::ArtistInfo, ArtistRef);
pager!(/** Pages of playlists. */ PlaylistPager, model::Playlist, Playlist);

// ---- Discover

/// Mixes of the home feed (My Mixes, My Daily Discovery, My New Arrivals...).
#[uniffi::export]
pub async fn home_mixes() -> Result<Vec<Mix>, FfiError> {
    Ok(run(discover::get_home_mixes).await?.iter().map(Mix::from).collect())
}

/// Songs of a mix or playlist; without `order`, in its own.
#[uniffi::export(default(order = None))]
pub fn playlist_tracks(id: String, order: Option<TrackOrder>) -> Arc<TrackPager> {
    TrackPager::new(service::get_playlist_tracks(&id, order.map(Into::into)))
}

// ---- Search

#[derive(Debug, Clone, uniffi::Record)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<ArtistRef>,
    pub playlists: Vec<Playlist>,
}

const SEARCH_INCLUDES: [&str; 6] = ["topHits", "topHits.profileArt", "topHits.coverArt", "topHits.albums.coverArt", "topHits.albums.artists", "topHits.artists"];

/// Top hits of each kind (one request, like the desktop search page); use the
/// `search_*` pagers for "see all".
#[uniffi::export]
pub async fn search(query: String) -> Result<SearchResults, FfiError> {
    run(move || {
        let r = api::search(&query, &SEARCH_INCLUDES)?;
        let hits = &r.data.relationships.top_hits.data;
        Ok(SearchResults {
            tracks: r.included.tracks(hits).iter().map(|t| Track::from(&model::track_from_openapi(t))).collect(),
            albums: r.included.albums(hits).iter().map(|a| Album::from(&model::album_from_openapi(a))).collect(),
            artists: r.included.artists(hits).iter().map(|a| ArtistRef::from(&model::artist_from_openapi(a))).collect(),
            playlists: r.included.playlists(hits).iter().map(|p| Playlist::from(&model::playlist_from_openapi(p))).collect(),
        })
    })
    .await
}

#[uniffi::export]
pub fn search_tracks(query: String) -> Arc<TrackPager> {
    TrackPager::new(service::search_tracks(SearchTarget::Query(&query)))
}
#[uniffi::export]
pub fn search_albums(query: String) -> Arc<AlbumPager> {
    AlbumPager::new(service::search_albums(SearchTarget::Query(&query)))
}
#[uniffi::export]
pub fn search_artists(query: String) -> Arc<ArtistPager> {
    ArtistPager::new(service::search_artists(SearchTarget::Query(&query)))
}
#[uniffi::export]
pub fn search_playlists(query: String) -> Arc<PlaylistPager> {
    PlaylistPager::new(service::search_playlists(SearchTarget::Query(&query)))
}

// ---- My Collection

/// The newest favourite songs first; the list with orders and genres is [`favourite_tracks`].
#[uniffi::export]
pub fn collection_tracks() -> Arc<TrackPager> {
    TrackPager::new(service::user_collection_tracks("me"))
}
/// Without `order`, the newest first.
#[uniffi::export(default(order = None))]
pub fn collection_albums(order: Option<AlbumOrder>) -> Arc<AlbumPager> {
    AlbumPager::new(service::user_collection_albums("me", order.map_or_default(Into::into)))
}
/// Without `order`, the newest first.
#[uniffi::export(default(order = None))]
pub fn collection_artists(order: Option<ArtistOrder>) -> Arc<ArtistPager> {
    ArtistPager::new(service::user_collection_artists("me", order.map_or_default(Into::into)))
}
/// Without `order`, the newest first.
#[uniffi::export(default(order = None))]
pub fn collection_playlists(order: Option<PlaylistOrder>) -> Arc<PlaylistPager> {
    PlaylistPager::new(service::user_collection_playlists("me", order.map_or_default(Into::into)))
}

/// Favourite songs with their genres; without `order`, the newest first.
#[uniffi::export(default(order = None))]
pub fn favourite_tracks(order: Option<TrackOrder>) -> Arc<FavouriteTracksPager> {
    Arc::new(FavouriteTracksPager(Arc::new(Mutex::new(FavouriteTracksState {
        pager: service::favourite_tracks("me", order.map_or_default(Into::into)),
        genre_counts: HashMap::new(),
    }))))
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FavouriteTracksPage {
    pub tracks: Vec<FavouriteTrack>,
    /// The genres of this page and the ones before it, the most common first.
    pub genres: Vec<GenreCount>,
}

#[derive(Debug)]
struct FavouriteTracksState {
    pager: Paginator<genres::FavouriteTrack>,
    genre_counts: HashMap<String, genres::GenreCount>,
}

#[derive(Debug, uniffi::Object)]
pub struct FavouriteTracksPager(Arc<Mutex<FavouriteTracksState>>);

#[uniffi::export]
impl FavouriteTracksPager {
    /// The next page, `None` when there are no more.
    pub async fn next_page(&self) -> Result<Option<FavouriteTracksPage>, FfiError> {
        let p = Arc::clone(&self.0);
        run(move || {
            let mut s = p.lock().unwrap_or_else(PoisonError::into_inner);
            if s.pager.is_consumed() {
                return Ok(None);
            }
            let page = s.pager.next_page()?;
            for genre in page.iter().flat_map(|t| &t.genres) {
                s.genre_counts
                    .entry(genre.id.clone())
                    .or_insert_with(|| genres::GenreCount { genre: genre.clone(), tracks: 0 })
                    .tracks += 1;
            }
            let mut sorted: Vec<&genres::GenreCount> = s.genre_counts.values().collect();
            sorted.sort_by(|a, b| (Reverse(a.tracks), &a.genre.name, &a.genre.id).cmp(&(Reverse(b.tracks), &b.genre.name, &b.genre.id)));
            Ok(Some(FavouriteTracksPage {
                tracks: page.iter().map(FavouriteTrack::from).collect(),
                genres: sorted.into_iter().map(GenreCount::from).collect(),
            }))
        })
        .await
    }
}

// ---- Album / Playlist / Artist

#[derive(Debug, Clone, uniffi::Record)]
pub struct AlbumDetail {
    pub album: Album,
    pub tracks: Vec<Track>,
}

#[uniffi::export]
pub async fn track(id: String) -> Result<Track, FfiError> {
    let t = run(move || service::get_track(&id)).await?;
    Ok(tracks(std::slice::from_ref(&t)).remove(0))
}

#[uniffi::export]
pub async fn tracks_by_ids(ids: Vec<String>) -> Result<Vec<Track>, FfiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = run(move || service::get_tracks(&ids)).await?;
    Ok(tracks(&found))
}

#[uniffi::export]
pub async fn album(id: String) -> Result<AlbumDetail, FfiError> {
    let i = id.clone();
    let tracks = run(move || Ok(tracks(&service::get_album_tracks(&i).get_all()?)));
    let album = run(move || Ok(Album::from(&service::get_album(&id)?))).await?;
    Ok(AlbumDetail { album, tracks: tracks.await? })
}

/// Playlist header; songs via [`playlist_tracks`].
#[uniffi::export]
pub async fn playlist(id: String) -> Result<Playlist, FfiError> {
    Ok(Playlist::from(&run(move || service::get_playlist(&id)).await?))
}

#[uniffi::export]
pub async fn artist(id: String) -> Result<Artist, FfiError> {
    Ok(Artist::from(&run(move || service::get_artist(&id)).await?))
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ArtistOverview {
    pub artist: Artist,
    pub top_tracks: Vec<Track>,
    pub albums: Vec<Album>,
}

/// Artist header plus top tracks and albums (artist page and search top result).
#[uniffi::export]
pub async fn artist_overview(id: String) -> Result<ArtistOverview, FfiError> {
    let (a, t, al) = run(move || explore::get_artist_overview(&id)).await?;
    Ok(ArtistOverview { artist: Artist::from(&a), top_tracks: t.iter().map(Track::from).collect(), albums: al.iter().map(Album::from).collect() })
}

/// "Show more" under an artist's top tracks; `shown` are the ids already on screen.
#[uniffi::export]
pub fn artist_top_tracks_pager(id: String, shown: Vec<String>) -> Arc<TopTracksPager> {
    Arc::new(TopTracksPager(Arc::new(Mutex::new(explore::ViewAllTracks::artist_top_tracks(&id, shown)))))
}

#[derive(Debug, uniffi::Object)]
pub struct TopTracksPager(Arc<Mutex<explore::ViewAllTracks>>);

#[uniffi::export]
impl TopTracksPager {
    /// The next `limit` tracks not shown yet, fewer at the end.
    pub async fn next(&self, limit: u32) -> Result<Vec<Track>, FfiError> {
        let p = Arc::clone(&self.0);
        Ok(tracks(&run(move || p.lock().unwrap_or_else(PoisonError::into_inner).next(limit as usize)).await?))
    }

    pub fn is_done(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).is_done()
    }
}

// ---- Favourites and playlists

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FavouriteKind {
    Track,
    Album,
    Artist,
    Playlist,
    Mix,
}

fn cache(k: FavouriteKind) -> &'static state::FavouriteCache {
    match k {
        FavouriteKind::Track => &state::TRACKS,
        FavouriteKind::Album => &state::ALBUMS,
        FavouriteKind::Artist => &state::ARTISTS,
        FavouriteKind::Playlist => &state::PLAYLISTS,
        FavouriteKind::Mix => &state::MIXES,
    }
}

#[uniffi::export]
pub async fn is_favourite(kind: FavouriteKind, id: String) -> Result<bool, FfiError> {
    run(move || cache(kind).contains(&id)).await
}

#[uniffi::export]
pub async fn set_favourite(kind: FavouriteKind, id: String, favourite: bool) -> Result<(), FfiError> {
    run(move || if favourite { cache(kind).add(&id) } else { cache(kind).remove(&id) }).await
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct OwnPlaylist {
    pub id: String,
    pub name: String,
    pub track_count: i64,
    /// False for a playlist the user joined as a collaborator.
    pub owned: bool,
}

impl From<api::OwnPlaylist> for OwnPlaylist {
    fn from(p: api::OwnPlaylist) -> Self {
        OwnPlaylist { id: p.id, name: p.name, track_count: p.number_of_items, owned: p.owned }
    }
}

/// The playlists the user can edit, its own then those it joined as a collaborator (targets of "Add to playlist").
#[uniffi::export]
pub async fn own_playlists() -> Result<Vec<OwnPlaylist>, FfiError> {
    Ok(run(api::own_playlists).await?.into_iter().map(OwnPlaylist::from).collect())
}

/// Creates an empty private playlist.
#[uniffi::export]
pub async fn create_playlist(name: String, description: String) -> Result<OwnPlaylist, FfiError> {
    Ok(run(move || playlists::create(&name, &description)).await?.into())
}

/// Renames a playlist the user owns; without `description`, its description stays.
#[uniffi::export]
pub async fn update_playlist(playlist_id: String, name: String, description: Option<String>) -> Result<(), FfiError> {
    run(move || playlists::update(&playlist_id, &name, description.as_deref())).await
}

/// Deletes a playlist the user owns.
#[uniffi::export]
pub async fn delete_playlist(playlist_id: String) -> Result<(), FfiError> {
    run(move || playlists::delete(&playlist_id)).await
}

/// Moves one occurrence of a song, named by its `playlist_item_id`, to just before the
/// occurrence `before_item_id`, or to the end without one.
#[uniffi::export]
pub async fn move_in_playlist(playlist_id: String, track_id: String, item_id: String, before_item_id: Option<String>) -> Result<(), FfiError> {
    run(move || playlists::move_item(&playlist_id, &track_id, &item_id, before_item_id.as_deref())).await
}

#[uniffi::export]
pub async fn add_to_playlist(playlist_id: String, track_id: String) -> Result<(), FfiError> {
    run(move || api::playlist_add_track(&playlist_id, &track_id)).await
}

/// URL of the logged-in user's TIDAL profile picture (None when not set).
#[uniffi::export]
pub async fn profile_picture_url() -> Result<Option<String>, FfiError> {
    run(|| {
        let uid = tonearm_core::auth::tokens().user_id();
        Ok(api::user_picture(&uid)?.map(|id| if id.starts_with("http") { id } else { model::image_url(&id).replace("160x160.jpg", "320x320.png") }))
    })
    .await
}

/// Makes `jpeg` the user's TIDAL profile picture; returns the new picture's URL when TIDAL lists one.
#[uniffi::export]
pub async fn set_profile_picture(jpeg: Vec<u8>) -> Result<Option<String>, FfiError> {
    run(move || api::set_profile_picture(&jpeg)).await
}

/// Removes the selected track occurrence from one of the user's playlists.
#[uniffi::export]
pub async fn remove_from_playlist(playlist_id: String, track_id: String, item_id: String) -> Result<(), FfiError> {
    run(move || api::playlist_remove_item(&playlist_id, &track_id, &item_id)).await
}

// ---- Recents and Explore

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RecentKind {
    Album,
    Playlist,
    Artist,
    Mix,
}

/// A recently played item (home feed), shown as a cover tile.
#[derive(Debug, Clone, uniffi::Record)]
pub struct RecentItem {
    pub kind: RecentKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
}

impl From<&explore::RecentItem> for RecentItem {
    fn from(r: &explore::RecentItem) -> Self {
        match r {
            explore::RecentItem::Album(a) => {
                let a = Album::from(a);
                RecentItem { kind: RecentKind::Album, subtitle: a.artists.iter().map(|x| x.name.clone()).collect::<Vec<_>>().join(", "), id: a.id, title: a.title, cover_url: a.cover_url_large.or(a.cover_url) }
            }
            explore::RecentItem::Playlist(p) => {
                let p = Playlist::from(p);
                RecentItem { kind: RecentKind::Playlist, subtitle: p.creator.clone().unwrap_or_default(), id: p.id, title: p.title, cover_url: p.cover_url_large.or(p.cover_url) }
            }
            explore::RecentItem::Artist(a) => {
                let a = ArtistRef::from(a);
                RecentItem { kind: RecentKind::Artist, subtitle: String::new(), id: a.id, title: a.name, cover_url: a.picture_url }
            }
            explore::RecentItem::Mix { id, title, subtitle, image_url } => RecentItem {
                kind: RecentKind::Mix,
                id: id.clone(),
                title: title.clone(),
                subtitle: subtitle.clone(),
                cover_url: (!image_url.is_empty()).then(|| image_url.clone()),
            },
        }
    }
}

/// What TIDAL lists as recently played on the home feed.
#[uniffi::export]
pub async fn recents() -> Result<Vec<RecentItem>, FfiError> {
    Ok(run(explore::get_home_recents).await?.iter().map(RecentItem::from).collect())
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PageLink {
    pub title: String,
    pub path: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ExploreSection {
    pub title: String,
    pub links: Vec<PageLink>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
    pub artists: Vec<ArtistRef>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ExplorePage {
    pub title: String,
    pub sections: Vec<ExploreSection>,
}

/// An Explore page: `explore` (genres, moods, decades) or a linked `path`.
#[uniffi::export]
pub async fn explore_page(path: String) -> Result<ExplorePage, FfiError> {
    let p = run(move || explore::get_explore_page(&path)).await?;
    Ok(ExplorePage {
        title: p.title,
        sections: p
            .sections
            .iter()
            .map(|s| ExploreSection {
                title: s.title.clone(),
                links: s.links.iter().map(|l| PageLink { title: l.title.clone(), path: l.path.clone() }).collect(),
                albums: s.albums.iter().map(Album::from).collect(),
                playlists: s.playlists.iter().map(Playlist::from).collect(),
                artists: s.artists.iter().map(ArtistRef::from).collect(),
                tracks: tracks(&s.tracks),
            })
            .collect(),
    })
}
