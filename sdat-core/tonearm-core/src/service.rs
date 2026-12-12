//! Port of `internal/services/tidal`: maps API responses to the domain model.

use crate::error::{CoreError, CoreResult as Result};

use crate::api::{self, openapi};
use crate::genres::{FavouriteTrack, resolve_favourite_tracks};
use crate::sort::{AlbumSort, ArtistSort, CollectionKey, Order, PlaylistSort, TrackSort};
use crate::model::{Track, track_from_openapi, Album, album_from_openapi, AlbumInfo, album_info_from_openapi, Artist, artist_page_from_v2, ArtistInfo, artist_from_openapi, Playlist, playlist_from_openapi, PlaylistInfo, playlist_info_from_openapi, StreamRequest, TrackManifest, manifest_from_openapi};

type PageFn = Box<dyn FnMut(&str) -> Result<openapi::Relationships> + Send + Sync>;
type ResolveFn<T> = Box<dyn Fn(&openapi::Relationships) -> Vec<T> + Send + Sync>;

pub struct PageStream<T> {
    fetch: PageFn,
    resolve: ResolveFn<T>,
    pages: api::Pagination,
}

impl<T> std::fmt::Debug for PageStream<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageStream").field("consumed", &self.pages.is_consumed()).finish_non_exhaustive()
    }
}

impl<T> PageStream<T> {
    pub fn next_page(&mut self) -> Result<Option<Vec<T>>> {
        self.pages.next_page(|cursor| {
            let response = (self.fetch)(cursor)?;
            let items = (self.resolve)(&response);
            Ok((items, response.links.meta.and_then(|meta| meta.next_cursor)))
        })
    }

    pub fn next_nonempty_page(&mut self) -> Result<Option<Vec<T>>> {
        const MAX_REQUESTS: usize = 8;
        for _ in 0..MAX_REQUESTS {
            let Some(items) = self.next_page()? else { return Ok(None) };
            if !items.is_empty() {
                return Ok(Some(items));
            }
        }
        if self.pages.is_consumed() {
            return Ok(None);
        }
        Err(CoreError::Other("No available items in eight pages. Retry to continue.".into()))
    }
}

#[derive(Debug)]
pub struct Paginator<T> {
    stream: PageStream<T>,
    items: Vec<T>,
}

impl<T: Clone> Paginator<T> {
    pub fn new(fetch: PageFn, resolve: ResolveFn<T>) -> Self {
        Self { stream: PageStream { fetch, resolve, pages: api::Pagination::new() }, items: Vec::new() }
    }
    pub fn into_stream(self) -> PageStream<T> {
        self.stream
    }
    pub fn is_consumed(&self) -> bool {
        self.stream.pages.is_consumed()
    }
    pub fn next_page(&mut self) -> Result<Vec<T>> {
        let items = self.stream.next_page()?.ok_or_else(|| CoreError::Other("no more pages".into()))?;
        self.items.extend_from_slice(&items);
        Ok(items)
    }
    /// Items fetched so far.
    pub fn items(&self) -> &[T] {
        &self.items
    }
    pub fn get_all(&mut self) -> Result<Vec<T>> {
        while let Some(items) = self.stream.next_page()? {
            self.items.extend(items);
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
            let mut track = r.included.tracks(std::slice::from_ref(item)).first().map(track_from_openapi)?;
            track.playlist_item_id = item.meta.as_ref().and_then(|meta| meta.get("itemId")?.as_str()).filter(|id| !id.is_empty()).map(str::to_owned);
            Some(track)
        })
        .collect()
}

const TRACK_INCLUDES: [&str; 2] = ["items.artists.profileArt", "items.albums.coverArt"];

pub fn get_album(id: &str) -> Result<Album> {
    Ok(album_from_openapi(&api::album(id, &["artists.profileArt", "coverArt"])?))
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
    Ok(playlist_from_openapi(&api::playlist(id, &["coverArt", "ownerProfiles.profileArt"])?))
}
pub fn get_playlist_info(id: &str) -> Result<PlaylistInfo> {
    Ok(playlist_info_from_openapi(&api::playlist(id, &["coverArt"])?))
}
/// `None` is the playlist's own order.
pub fn get_playlist_tracks(id: &str, order: Option<Order<TrackSort>>) -> Paginator<Track> {
    let id = id.to_string();
    Paginator::new(Box::new(move |c| api::playlist_items(&id, order, c, &TRACK_INCLUDES)), Box::new(resolve_playlist_tracks))
}

const ONE_TRACK_INCLUDES: [&str; 2] = ["albums.coverArt", "artists.profileArt"];

pub fn get_track(id: &str) -> Result<Track> {
    Ok(track_from_openapi(&api::track(id, &ONE_TRACK_INCLUDES)?))
}

/// The tracks with these ids, in this order, without the ones TIDAL does not have.
pub fn get_tracks(ids: &[String]) -> Result<Vec<Track>> {
    let mut found = std::collections::HashMap::new();
    for chunk in ids.chunks(api::TRACKS_PER_REQUEST) {
        let page = api::tracks(chunk, &ONE_TRACK_INCLUDES)?;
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
    if let Some(l) = t.included.plain_lyrics(&t.data.relationships.lyrics.data).first() {
        if !l.attributes.lrc_text.is_empty() {
            return Ok(Some(Lyrics { text: l.attributes.lrc_text.clone(), synced: true }));
        } else if !l.attributes.text.is_empty() {
            return Ok(Some(Lyrics { text: l.attributes.text.clone(), synced: false }));
        }
    }
    Ok(None)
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

/// Favourite tracks with their genres; [`crate::genres::GenreTally`] counts the ones loaded so far.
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
    fn a_mobile_list_reaches_playable_tracks_after_an_unavailable_page() {
        let mut stream = Paginator::new(
            Box::new(|cursor| {
                let page = match cursor {
                    "" => r#"{"data":[{"id":"1","type":"tracks"}],"links":{"meta":{"nextCursor":"more"}}}"#,
                    "more" => r#"{"data":[{"id":"2","type":"tracks"}],"included":[{"id":"2","type":"tracks"}]}"#,
                    _ => panic!("unexpected cursor"),
                };
                Ok(serde_json::from_str(page)?)
            }),
            Box::new(resolve_playlist_tracks),
        ).into_stream();
        let tracks = stream.next_nonempty_page().unwrap().expect("first visible page");
        assert_eq!(tracks.iter().map(Track::id).collect::<Vec<_>>(), ["2"]);
        assert!(stream.next_nonempty_page().unwrap().is_none());
    }

    #[test]
    fn a_long_gap_pauses_the_mobile_list_without_losing_its_place() {
        let mut stream = Paginator::new(
            Box::new(|cursor| {
                let index = if cursor.is_empty() { 0 } else { cursor.parse::<usize>().unwrap() };
                let mut page = openapi::Relationships::default();
                if index < 8 {
                    page.links.meta = Some(openapi::LinksMeta { next_cursor: Some((index + 1).to_string()) });
                } else {
                    page.links.self_ = "song".into();
                }
                Ok(page)
            }),
            Box::new(|page| page.links.self_.split_whitespace().map(str::to_owned).collect()),
        ).into_stream();
        assert!(stream.next_nonempty_page().is_err());
        assert_eq!(stream.next_nonempty_page().unwrap().unwrap(), ["song"]);
        assert!(stream.next_nonempty_page().unwrap().is_none());
    }

    #[test]
    fn cursor_cycle_rejects_the_page_and_preserves_the_retry_position() {
        let mut replies = [("", "one"), ("one", "two"), ("two", "one"), ("two", "")].into_iter();
        let mut pager = Paginator::new(
            Box::new(move |cursor| {
                let (expected, next) = replies.next().expect("no more requests");
                assert_eq!(cursor, expected);
                let mut page = openapi::Relationships::default();
                page.links.meta = Some(openapi::LinksMeta { next_cursor: Some(next.to_owned()) });
                Ok(page)
            }),
            Box::new(|_| vec!["same song"]),
        );
        assert!(matches!(pager.get_all(), Err(CoreError::RepeatedCursor)));
        assert_eq!(pager.items(), ["same song"; 2]);
        assert_eq!(pager.get_all().unwrap(), ["same song"; 3]);
    }

    #[test]
    fn removes_selected_playlist_occurrence() {
        let mut pager = Paginator::new(
            Box::new(|cursor| {
                let page = if cursor.is_empty() {
                    r#"{
                        "data":[{"id":"A","type":"tracks","meta":{"itemId":"a1"}},{"id":"B","type":"tracks"}],
                        "included":[{"id":"A","type":"tracks"},{"id":"B","type":"tracks"}],
                        "links":{"meta":{"nextCursor":"END_REACHED"}}
                    }"#
                } else {
                    assert_eq!(cursor, "END_REACHED");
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
}
