//! Port of `internal/services/tidal`: maps API responses to the domain model.

use crate::error::{bail, CoreError, CoreResult as Result};

use crate::api::{self, openapi};
use crate::genres::{FavouriteTrack, resolve_favourite_tracks};
use crate::sort::{AlbumSort, ArtistSort, CollectionKey, Order, PlaylistSort, TrackSort};
use crate::model::{Track, track_from_openapi, Album, album_from_openapi, AlbumInfo, album_info_from_openapi, Artist, artist_page_from_v2, ArtistInfo, artist_from_openapi, Playlist, playlist_from_openapi, PlaylistInfo, playlist_info_from_openapi, StreamRequest, TrackManifest, manifest_from_openapi};

pub const CURSOR_END: &str = "END_REACHED";

type PageFn = Box<dyn FnMut(&str) -> Result<openapi::Relationships> + Send + Sync>;
type ResolveFn<T> = Box<dyn Fn(&openapi::Relationships) -> Vec<T> + Send + Sync>;

/// Cursor based paginator (paginatorOpenAPI). Blocking; share it behind
/// `Arc<Mutex<_>>` to use it from worker threads.
pub struct Paginator<T> {
    fetch: PageFn,
    resolve: ResolveFn<T>,
    cursor: String,
    items: Vec<T>,
    fixed: bool,
}

impl<T> std::fmt::Debug for Paginator<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Paginator").field("cursor", &self.cursor).field("items", &self.items.len()).field("fixed", &self.fixed).finish_non_exhaustive()
    }
}

impl<T: Clone> Paginator<T> {
    pub fn new(fetch: PageFn, resolve: ResolveFn<T>) -> Self {
        Paginator { fetch, resolve, cursor: String::new(), items: vec![], fixed: false }
    }
    pub fn is_consumed(&self) -> bool {
        self.cursor == CURSOR_END
    }
    pub fn next_page(&mut self) -> Result<Vec<T>> {
        if self.fixed {
            return Ok(self.items.clone());
        }
        if self.is_consumed() {
            bail!("no more pages");
        }
        let resp = (self.fetch)(&self.cursor)?;
        let res = (self.resolve)(&resp);
        self.cursor = resp.links.meta.as_ref().and_then(|m| m.next_cursor.clone()).unwrap_or_else(|| CURSOR_END.into());
        self.items.extend(res.iter().cloned());
        Ok(res)
    }
    /// Items fetched so far.
    pub fn items(&self) -> &[T] {
        &self.items
    }
    pub fn get_all(&mut self) -> Result<Vec<T>> {
        while !self.is_consumed() {
            self.next_page()?;
        }
        Ok(self.items.clone())
    }
}

pub type SharedPaginator<T> = std::sync::Arc<std::sync::Mutex<Paginator<T>>>;

pub fn shared<T>(p: Paginator<T>) -> SharedPaginator<T> {
    std::sync::Arc::new(std::sync::Mutex::new(p))
}



fn resolve_tracks(r: &openapi::Relationships) -> Vec<Track> {
    r.included.tracks(&r.data).iter().map(track_from_openapi).collect()
}

fn resolve_playlist_tracks(r: &openapi::Relationships) -> Vec<Track> {
    r.data
        .iter()
        .filter_map(|item| {
            let mut track = track_from_openapi(&r.included.track(item)?);
            track.playlist_item_id = item.meta.as_ref().and_then(|meta| meta.get("itemId")?.as_str()).filter(|id| !id.is_empty()).map(str::to_owned);
            Some(track)
        })
        .collect()
}

const TRACK_INCLUDES: [&str; 2] = ["items.artists", "items.albums.coverArt"];

pub fn get_album(id: &str) -> Result<Album> {
    Ok(album_from_openapi(&api::album(id, &["artists", "coverArt"])?))
}
pub fn get_album_info(id: &str) -> Result<AlbumInfo> {
    Ok(album_info_from_openapi(&api::album(id, &["coverArt"])?))
}
pub fn get_album_tracks(id: &str) -> Paginator<Track> {
    let id = id.to_string();
    Paginator::new(Box::new(move |c| api::album_items(&id, c, &TRACK_INCLUDES)), Box::new(resolve_tracks))
}
pub fn get_artist(id: &str) -> Result<Artist> {
    Ok(artist_page_from_v2(&api::artist_page(id)?))
}
pub fn get_artist_info(id: &str) -> Result<ArtistInfo> {
    Ok(artist_from_openapi(&api::artist(id, &["profileArt"])?))
}
pub fn get_playlist(id: &str) -> Result<Playlist> {
    Ok(playlist_from_openapi(&api::playlist(id, &["coverArt", "ownerProfiles"])?))
}
pub fn get_playlist_info(id: &str) -> Result<PlaylistInfo> {
    Ok(playlist_info_from_openapi(&api::playlist(id, &["coverArt"])?))
}
/// `None` is the playlist's own order.
pub fn get_playlist_tracks(id: &str, order: Option<Order<TrackSort>>) -> Paginator<Track> {
    let id = id.to_string();
    Paginator::new(Box::new(move |c| api::playlist_items(&id, order, c, &TRACK_INCLUDES)), Box::new(resolve_playlist_tracks))
}

const ONE_TRACK_INCLUDES: [&str; 2] = ["albums.coverArt", "artists"];

pub fn get_track(id: &str) -> Result<Track> {
    Ok(track_from_openapi(&api::track(id, &ONE_TRACK_INCLUDES)?))
}

const TRACK_BATCH_CONCURRENCY: usize = 4;

/// The tracks with these ids, in this order, without the ones TIDAL does not have.
pub fn get_tracks(ids: &[String]) -> Result<Vec<Track>> {
    let chunks: Vec<&[String]> = ids.chunks(api::TRACKS_PER_REQUEST).collect();
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    let pages = if chunks.len() == 1 {
        vec![api::tracks(chunks[0], &ONE_TRACK_INCLUDES)?]
    } else {
        type BatchSlot = std::sync::Mutex<Option<Result<openapi::Response<Vec<openapi::TrackData>>>>>;
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = chunks.len().min(TRACK_BATCH_CONCURRENCY);
        let results: Vec<BatchSlot> = (0..chunks.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= chunks.len() {
                            break;
                        }
                        let res = api::tracks(chunks[i], &ONE_TRACK_INCLUDES);
                        *results[i].lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(res);
                    }
                });
            }
        });
        let mut pages = Vec::with_capacity(chunks.len());
        for slot in results {
            let res = slot.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(r) = res {
                pages.push(r?);
            }
        }
        pages
    };
    let mut found = std::collections::HashMap::with_capacity(ids.len());
    for page in pages {
        for data in page.data {
            let track = openapi::Track { data, included: page.included.clone(), links: openapi::Links::default() };
            found.insert(track.data.id.clone(), track_from_openapi(&track));
        }
    }
    Ok(ids.iter().filter_map(|id| found.get(id).cloned()).collect())
}
pub fn get_track_manifest(id: &str) -> Result<TrackManifest> {
    let formats = openapi::manifest_formats(crate::config::get().audio_quality().into());
    Ok(manifest_from_openapi(&api::track_manifest(id, &formats)?))
}
/// Lyrics of a track: synced LRC text when available, else plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lyrics {
    pub text: String,
    /// `text` is LRC (`[mm:ss.xx] line`).
    pub synced: bool,
}

pub fn get_lyrics(id: &str) -> Result<Option<Lyrics>> {
    let t = api::track(id, &["lyrics"])?;
    Ok(t.included.plain_lyrics(&t.data.relationships.lyrics.data).first().and_then(|l| lyrics_from_openapi(&l.attributes)))
}

/// The plain text also stands in for LRC text without a single timed line.
fn lyrics_from_openapi(l: &openapi::LyricsAttributes) -> Option<Lyrics> {
    if !crate::lyrics::parse_lrc(&l.lrc_text).is_empty() {
        Some(Lyrics { text: l.lrc_text.clone(), synced: true })
    } else if !l.text.trim().is_empty() {
        Some(Lyrics { text: l.text.trim().to_owned(), synced: false })
    } else {
        None
    }
}

/// HLS manifest for `request` (for `AVPlayer`; it cannot read DASH).
pub fn get_track_manifest_hls(id: &str, request: StreamRequest) -> Result<TrackManifest> {
    let formats = openapi::manifest_formats(request);
    Ok(manifest_from_openapi(&api::track_manifest_hls(id, &formats)?))
}
pub fn get_track_radio(id: &str) -> Result<Option<PlaylistInfo>> {
    let r = api::track_radio(id, "", &["radio"])?;
    Ok(r.included.playlists(&r.data).first().map(playlist_info_from_openapi))
}

fn collection<T: Clone + 'static, K: CollectionKey + Send + Sync + 'static>(
    user_id: &str,
    order: Order<K>,
    include: &'static [&'static str],
    resolve: fn(&openapi::Relationships) -> Vec<T>,
) -> Paginator<T> {
    let user_id = user_id.to_string();
    Paginator::new(Box::new(move |c| api::user_collection_items(&user_id, order, c, include)), Box::new(resolve))
}

/// Newest favourites first.
pub fn user_collection_tracks(user_id: &str) -> Paginator<Track> {
    collection(user_id, Order::<TrackSort>::default(), &["items.artists", "items.albums.coverArt"], resolve_tracks)
}

pub(crate) const FAVOURITE_TRACK_INCLUDES: [&str; 3] = ["items.artists", "items.albums.coverArt", "items.genres"];

/// Favourite tracks with their genres; [`crate::genres::tally`] counts the ones loaded so far.
pub fn favourite_tracks(user_id: &str, order: Order<TrackSort>) -> Paginator<FavouriteTrack> {
    collection(user_id, order, &FAVOURITE_TRACK_INCLUDES, resolve_favourite_tracks)
}

pub fn user_collection_albums(user_id: &str, order: Order<AlbumSort>) -> Paginator<Album> {
    collection(user_id, order, &["items.coverArt", "items.artists"], |r| r.included.albums(&r.data).iter().map(album_from_openapi).collect())
}

pub fn user_collection_artists(user_id: &str, order: Order<ArtistSort>) -> Paginator<ArtistInfo> {
    collection(user_id, order, &["items.profileArt"], |r| r.included.artists(&r.data).iter().map(artist_from_openapi).collect())
}

pub fn user_collection_playlists(user_id: &str, order: Order<PlaylistSort>) -> Paginator<Playlist> {
    collection(user_id, order, &["items.coverArt", "items.ownerProfiles"], |r| {
        r.included.playlists(&r.data).iter().map(playlist_from_openapi).collect()
    })
}

/// The text to look up, or a search result ID already returned by TIDAL.
#[derive(Debug)]
pub enum SearchTarget<'a> {
    Query(&'a str),
    ResultId(&'a str),
}

fn search_paginator<T: Clone + 'static>(
    target: SearchTarget<'_>,
    kind: &'static str,
    include: &'static [&'static str],
    resolve: fn(&openapi::Relationships) -> Vec<T>,
) -> Paginator<T> {
    let (query, mut result_id) = match target {
        SearchTarget::Query(query) => (Some(query.to_owned()), String::new()),
        SearchTarget::ResultId(id) => (None, id.to_owned()),
    };
    let fetch = move |cursor: &str| {
        if result_id.is_empty() {
            if let Some(query) = &query {
                result_id = api::search(query, &[])?.data.id;
            }
            if result_id.is_empty() {
                return Err(CoreError::Decode("TIDAL search returned no resource ID".into()));
            }
        }
        api::search_relationship(&result_id, kind, cursor, include)
    };
    Paginator::new(Box::new(fetch), Box::new(resolve))
}

pub fn search_tracks(target: SearchTarget<'_>) -> Paginator<Track> {
    search_paginator(target, "tracks", &["tracks.artists", "tracks.albums.coverArt"], resolve_tracks)
}
pub fn search_albums(target: SearchTarget<'_>) -> Paginator<Album> {
    search_paginator(target, "albums", &["albums.coverArt", "albums.artists"], |r| r.included.albums(&r.data).iter().map(album_from_openapi).collect())
}
/// Album search without cover artworks (for lookups that only read metadata such as release year).
pub(crate) fn search_albums_metadata(target: SearchTarget<'_>) -> Paginator<Album> {
    search_paginator(target, "albums", &["albums.artists"], |r| r.included.albums(&r.data).iter().map(album_from_openapi).collect())
}
pub fn search_artists(target: SearchTarget<'_>) -> Paginator<ArtistInfo> {
    search_paginator(target, "artists", &["artists.profileArt"], |r| r.included.artists(&r.data).iter().map(artist_from_openapi).collect())
}
pub fn search_playlists(target: SearchTarget<'_>) -> Paginator<Playlist> {
    search_paginator(target, "playlists", &["playlists.coverArt"], |r| {
        r.included.playlists(&r.data).iter().map(playlist_from_openapi).collect()
    })
}

#[cfg(test)]
mod playlist_tests {
    use super::*;

    #[test]
    fn removes_selected_playlist_occurrence() {
        let mut pager = Paginator::new(
            Box::new(|cursor| {
                let page = if cursor.is_empty() {
                    r#"{
                        "data":[{"id":"A","type":"tracks","meta":{"itemId":"a1"}},{"id":"B","type":"tracks"}],
                        "included":[{"id":"A","type":"tracks"},{"id":"B","type":"tracks"}],
                        "links":{"meta":{"nextCursor":"next"}}
                    }"#
                } else {
                    r#"{
                        "data":[
                            {"id":"missing","type":"tracks","meta":{"itemId":"unavailable"}},
                            {"id":"A","type":"tracks","meta":{"itemId":"a2"}},
                            {"id":"C","type":"tracks","meta":{"itemId":"c1"}}
                        ],
                        "included":[{"id":"A","type":"tracks"},{"id":"C","type":"tracks"}],
                        "links":{}
                    }"#
                };
                Ok(serde_json::from_str(page)?)
            }),
            Box::new(resolve_playlist_tracks),
        );
        let tracks = pager.get_all().unwrap();
        let item_ids: Vec<_> = tracks.iter().map(|track| track.playlist_item_id.as_deref()).collect();
        assert_eq!(item_ids, [Some("a1"), None, Some("a2"), Some("c1")]);

        let selected = tracks[2].playlist_item_id.as_deref();
        let remaining: Vec<_> = tracks.iter().filter(|track| track.playlist_item_id.as_deref() != selected).map(Track::id).collect();
        assert_eq!(remaining, ["A", "B", "C"]);
    }

    #[test]
    fn lyrics_fall_back_to_plain_text() {
        let lyrics = |lrc: &str, text: &str| {
            super::lyrics_from_openapi(&crate::api::openapi::LyricsAttributes { lrc_text: lrc.into(), text: text.into(), ..Default::default() })
        };
        let found = |text: &str, synced| Some(super::Lyrics { text: text.into(), synced });
        assert_eq!(lyrics("[00:01.00] One", "One"), found("[00:01.00] One", true));
        assert_eq!(lyrics("One\nTwo", "One\nTwo\n"), found("One\nTwo", false));
        assert_eq!(lyrics("", "One"), found("One", false));
        assert_eq!(lyrics("[00:01.00]", " \n"), None);
    }
}
