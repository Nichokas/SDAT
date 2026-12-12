//! The genres of the user's favourite tracks, to show only one kind of music.

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::api::openapi;
use crate::model::{Track, track_from_openapi};

/// A kind of music, with the name TIDAL gives it in English.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Genre {
    pub id: String,
    pub name: String,
}

/// A favourite track and its genres, often several: "Hip Hop/Rap" and "Hip Hop".
#[derive(Debug, Clone)]
pub struct FavouriteTrack {
    pub track: Track,
    pub genres: Vec<Genre>,
}

/// How many tracks have a genre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreCount {
    pub genre: Genre,
    pub tracks: usize,
}

#[derive(Debug, Default)]
pub struct GenreTally(HashMap<String, GenreCount>);

impl GenreTally {
    pub fn add(&mut self, tracks: &[FavouriteTrack]) {
        for genre in tracks.iter().flat_map(|track| &track.genres) {
            if let Some(count) = self.0.get_mut(&genre.id) {
                count.tracks += 1;
            } else {
                self.0.insert(genre.id.clone(), GenreCount { genre: genre.clone(), tracks: 1 });
            }
        }
    }

    pub fn ranked(&self) -> Vec<&GenreCount> {
        let mut counts: Vec<_> = self.0.values().collect();
        counts.sort_unstable_by_key(|count| (Reverse(count.tracks), &count.genre.name, &count.genre.id));
        counts
    }
}

pub(crate) fn resolve_favourite_tracks(page: &openapi::Relationships) -> Vec<FavouriteTrack> {
    page.included.tracks(&page.data).iter().map(|t| FavouriteTrack { track: track_from_openapi(t), genres: genres_of(t) }).collect()
}

fn genres_of(track: &openapi::Track) -> Vec<Genre> {
    let mut genres: Vec<Genre> = Vec::new();
    for found in track.included.plain_genres(&track.data.relationships.genres.data) {
        let genre = Genre { id: found.id, name: found.attributes.genre_name };
        if !genre.name.is_empty() && !genres.contains(&genre) {
            genres.push(genre);
        }
    }
    genres
}

#[cfg(test)]
mod live {
    use super::*;
    use crate::service::{self, FAVOURITE_TRACK_INCLUDES, Paginator, SearchTarget};
    use crate::sort::{Order, SortDirection, TrackSort};

    #[test]
    #[ignore = "network"]
    fn a_public_playlist_has_genres_and_orders() {
        let found = service::search_playlists(SearchTarget::Query("rock classics")).next_page().expect("search");
        let id = found[0].info.id.clone();
        let playlist = id.clone();
        let mut pages = Paginator::new(
            Box::new(move |cursor| crate::api::playlist_items(&playlist, None, cursor, &FAVOURITE_TRACK_INCLUDES)),
            Box::new(resolve_favourite_tracks),
        );
        let loaded = pages.next_page().expect("songs with genres");
        let mut tally = GenreTally::default();
        tally.add(&loaded);
        let genres = tally.ranked();
        let with_genres = loaded.iter().filter(|t| !t.genres.is_empty()).count();
        eprintln!("{with_genres} of {} tracks have genres: {:?}", loaded.len(), genres.iter().map(|c| (&c.genre.name, c.tracks)).collect::<Vec<_>>());
        assert!(!loaded.is_empty() && with_genres * 10 >= loaded.len() * 9, "TIDAL leaves genres out");
        assert_eq!(genres[0].genre.name, "Rock");

        let page = |by, direction| {
            let page = service::get_playlist_tracks(&id, Some(Order { by, direction })).next_page().expect("songs in order");
            assert!(!page.is_empty());
            page
        };
        for by in [TrackSort::AddedAt, TrackSort::Title, TrackSort::Artist, TrackSort::Album, TrackSort::Duration] {
            let (first, last) = (page(by, SortDirection::Ascending), page(by, SortDirection::Descending));
            assert!(!crate::cache::same_ids(&first, &last), "{by:?}");
        }
        // In total: TIDAL puts some songs, such as Atmos mixes, where their length does not belong.
        let seconds = |direction| page(TrackSort::Duration, direction).iter().map(|t| t.duration().as_secs()).sum::<u64>();
        assert!(seconds(SortDirection::Ascending) < seconds(SortDirection::Descending));
    }
}
