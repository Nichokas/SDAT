//! Favourite tracks come with their genres, and the genres of the pages loaded so far are counted.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};
use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::genres::{FavouriteTrack, GenreTally};
use tonearm_core::service;
use tonearm_core::sort::{Order, SortDirection, TrackSort};

struct Local(String);

impl Config for Local {
    fn api_base_url(&self) -> String { self.0.clone() }
    fn auth_base_url(&self) -> String { self.0.clone() }
    fn openapi_base_url(&self) -> String { self.0.clone() }
}

struct SignedIn;

impl TokenStore for SignedIn {
    fn has_refresh_token(&self) -> bool { true }
    fn credentials(&self) -> Option<UserCredentials> { Some(UserCredentials { user_id: self.user_id(), refresh_token: "refresh".into() }) }
    fn user_id(&self) -> String { "7".into() }
}

fn track(id: &str, genres: &[&str]) -> Value {
    let genres: Vec<Value> = genres.iter().map(|id| json!({ "id": id, "type": "genres" })).collect();
    json!({ "id": id, "type": "tracks", "attributes": { "title": format!("Song {id}") }, "relationships": {
        "artists": { "data": [{ "id": "25", "type": "artists" }] }, "genres": { "data": genres } } })
}

fn genre(id: &str, name: &str) -> Value {
    json!({ "id": id, "type": "genres", "attributes": { "genreName": name } })
}

/// A page of the collection; like TIDAL, it carries the genres only when asked to include them.
fn page(url: &url::Url) -> Value {
    let query = |key| url.query_pairs().find(|(k, _)| k == key).map_or_default(|(_, v)| v.into_owned());
    let (tracks, genres, next) = if query("page[cursor]").is_empty() {
        // Track 1 is included twice, and its genre 25 shares its ID with an artist.
        (
            vec![track("1", &["6", "25"]), track("1", &["6", "25"]), track("2", &["2"]), track("3", &[])],
            vec![genre("6", "Hip Hop/Rap"), genre("25", "Hip Hop"), genre("2", "Rock")],
            json!({ "meta": { "nextCursor": "20" } }),
        )
    } else {
        // Genre 99 is not included, so it has no name.
        (vec![track("4", &["2", "99"]), track("5", &["2"])], vec![genre("2", "Rock")], json!({}))
    };
    let mut ids: Vec<&Value> = tracks.iter().map(|t| &t["id"]).collect();
    ids.dedup();
    let data: Vec<Value> = ids.into_iter().map(|id| json!({ "id": id, "type": "tracks" })).collect();
    let mut included = vec![json!({ "id": "25", "type": "artists", "attributes": { "name": "Band" } })];
    if query("include").split(',').any(|i| i == "items.genres") {
        included.extend(genres);
    }
    included.extend(tracks);
    json!({ "data": data, "included": included, "links": next })
}

fn serve(mut stream: TcpStream) {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read request line");
    let mut header = String::new();
    while header != "\r\n" {
        header.clear();
        reader.read_line(&mut header).expect("read request header");
    }
    let url = url::Url::parse("http://tidal").and_then(|base| base.join(line.split(' ').nth(1).unwrap_or_default())).expect("request URL");
    let (status, answer) = match url.path() {
        "/v1/oauth2/token" => ("200 OK", json!({ "access_token": "user-token", "expires_in": 3600 })),
        "/v1/sessions" => ("200 OK", json!({ "userId": 7, "countryCode": "ES" })),
        "/v2/userCollectionTracks/me/relationships/items" if url.query_pairs().any(|(k, v)| k == "sort" && v == "artists.name") => ("200 OK", page(&url)),
        _ => ("404 Not Found", json!({})),
    };
    let answer = answer.to_string();
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).expect("write mock response");
}

fn genre_names(tracks: &[FavouriteTrack]) -> Vec<(&str, Vec<&str>)> {
    tracks.iter().map(|t| (t.track.id(), t.genres.iter().map(|g| g.name.as_str()).collect())).collect()
}

fn chips(counts: &GenreTally) -> Vec<(&str, &str, usize)> {
    counts.ranked().into_iter().map(|count| (count.genre.id.as_str(), count.genre.name.as_str(), count.tracks)).collect()
}

#[test]
fn genres_are_counted_over_the_pages_loaded_so_far() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock TIDAL");
    assert!(config::install(Box::new(Local(format!("http://{}", listener.local_addr().expect("mock address"))))));
    assert!(auth::install(Box::new(SignedIn)));
    std::thread::spawn(move || listener.incoming().for_each(|stream| serve(stream.expect("accept request"))));
    let mut pages = service::favourite_tracks("me", Order { by: TrackSort::Artist, direction: SortDirection::Ascending }).into_stream();
    let mut genres = GenreTally::default();
    assert!(chips(&genres).is_empty());

    let first = pages.next_page().unwrap().expect("first page");
    assert_eq!(genre_names(&first), [("1", vec!["Hip Hop/Rap", "Hip Hop"]), ("2", vec!["Rock"]), ("3", vec![])]);
    assert_eq!(first[0].track.title(), "Song 1");
    genres.add(&first);
    assert_eq!(chips(&genres), [("25", "Hip Hop", 1), ("6", "Hip Hop/Rap", 1), ("2", "Rock", 1)]);

    let second = pages.next_page().unwrap().expect("second page");
    assert_eq!(genre_names(&second), [("4", vec!["Rock"]), ("5", vec!["Rock"])]);
    genres.add(&second);
    assert_eq!(chips(&genres), [("2", "Rock", 3), ("25", "Hip Hop", 1), ("6", "Hip Hop/Rap", 1)]);
    assert!(pages.next_page().unwrap().is_none());
}
