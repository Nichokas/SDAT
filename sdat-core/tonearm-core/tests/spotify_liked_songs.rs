//! Importing Liked Songs matches them like a playlist and adds the matches to the
//! favourite tracks one at a time, in order, skipping the ones the favourites already have.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::spotify::{SpotifyPlaylist, SpotifyTrack};
use tonearm_core::spotify_import::{import_liked_songs, LikedSongsReport, Stage};
use tonearm_core::{CoreError, state};

struct Local(String);

impl Config for Local {
    fn api_base_url(&self) -> String { self.0.clone() }
    fn auth_base_url(&self) -> String { self.0.clone() }
    fn openapi_base_url(&self) -> String { self.0.clone() }
}

struct SignedIn;

impl TokenStore for SignedIn {
    fn has_refresh_token(&self) -> bool { true }
    fn credentials(&self) -> Option<UserCredentials> {
        Some(UserCredentials { user_id: self.user_id(), refresh_token: "refresh".into() })
    }
    fn user_id(&self) -> String { "7".into() }
}

fn track(title: &str, artist: &str, secs: u64, isrc: &str) -> SpotifyTrack {
    SpotifyTrack { title: title.into(), artists: vec![artist.into()], duration: Duration::from_secs(secs), isrc: isrc.into() }
}

/// Answers each request by its path and records the favourites added.
fn answer(request_line: &str, body: &str, writes: &Mutex<Vec<String>>) -> (&'static str, &'static str) {
    let path = request_line.split(' ').nth(1).unwrap_or_default();
    if request_line.starts_with("POST /v1/oauth2/token") {
        ("200 OK", r#"{"access_token":"user-token","expires_in":3600}"#)
    } else if path.starts_with("/v1/sessions") {
        ("200 OK", r#"{"countryCode":"ES"}"#)
    } else if path.starts_with("/v2/tracks?filter%5Bisrc%5D=AAA%2CBBB%2CCCC%2CDDD%2CEEE&") {
        // BBB is unknown to TIDAL and CCC cannot be streamed.
        ("200 OK", r#"{"data":[
            {"id":"10","type":"tracks","attributes":{"isrc":"AAA","availability":["STREAM"]}},
            {"id":"30","type":"tracks","attributes":{"isrc":"CCC","availability":[]}},
            {"id":"40","type":"tracks","attributes":{"isrc":"DDD","availability":["STREAM"]}},
            {"id":"50","type":"tracks","attributes":{"isrc":"EEE","availability":["STREAM"]}}]}"#)
    } else if path.starts_with("/v2/searchResults?filter%5Bquery%5D=Second+Song+Band&") {
        ("200 OK", r#"{"data":[{"id":"r","relationships":{"tracks":{"data":[{"id":"20","type":"tracks"}]}}}],"included":[
            {"id":"20","type":"tracks","attributes":{"title":"Second Song (Remastered)","duration":"PT3M21S","availability":["STREAM"]},"relationships":{"artists":{"data":[{"id":"a","type":"artists"}]}}},
            {"id":"a","type":"artists","attributes":{"name":"Band"}}]}"#)
    } else if path.starts_with("/v2/searchResults?") {
        ("200 OK", r#"{"data":[{"id":"r"}]}"#)
    } else if request_line.starts_with("POST /v1/users/7/favorites/tracks?") {
        writes.lock().expect("writes").push(body.to_owned());
        // TIDAL refuses a track it does not offer in the account's country.
        if body.starts_with("trackIds=40&") { ("404 Not Found", r#"{"status":404,"userMessage":"not found"}"#) } else { ("200 OK", "{}") }
    } else {
        ("404 Not Found", "{}")
    }
}

/// The favourite tracks: 10, and each one the import added.
fn favourite_ids(request_line: &str, writes: &Mutex<Vec<String>>) -> Option<String> {
    request_line.starts_with("GET /v1/users/7/favorites/ids?").then(|| {
        let writes = writes.lock().expect("writes");
        let added = writes.iter().filter_map(|w| w.strip_prefix("trackIds=")?.split('&').next()).filter(|id| *id != "40");
        let ids: Vec<String> = std::iter::once("10").chain(added).map(|id| format!(r#""{id}""#)).collect();
        format!(r#"{{"ARTIST":[],"ALBUM":[],"PLAYLIST":[],"TRACK":[{}],"VIDEO":[]}}"#, ids.join(","))
    })
}

#[test]
fn adds_new_matches_in_order_and_keeps_what_a_cancel_added() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock TIDAL");
    assert!(config::install(Box::new(Local(format!("http://{}", listener.local_addr().expect("mock address"))))));
    assert!(auth::install(Box::new(SignedIn)));
    let writes = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&writes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept request");
            let mut request = BufReader::new(&mut stream);
            let mut request_line = String::new();
            request.read_line(&mut request_line).expect("read request line");
            let mut content_length = 0;
            loop {
                let mut header = String::new();
                request.read_line(&mut header).expect("read request header");
                if header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = value.trim().parse().expect("request body size");
                }
            }
            let mut body = vec![0; content_length];
            request.read_exact(&mut body).expect("read request body");
            let (status, answer) = if let Some(ids) = favourite_ids(&request_line, &recorded) {
                ("200 OK", ids)
            } else {
                let (status, answer) = answer(&request_line, &String::from_utf8_lossy(&body), &recorded);
                (status, answer.to_owned())
            };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len())
                .expect("write mock response");
        }
    });

    let source = SpotifyPlaylist {
        name: "Liked Songs".into(),
        tracks: vec![
            track("First Song", "Band", 180, "AAA"),
            track("Second Song - Remastered 2011", "Band", 200, "BBB"),
            track("Third Song", "Band", 240, "CCC"),
            track("Fourth Song", "Band", 210, "DDD"),
            track("Fifth Song", "Band", 190, "EEE"),
            track("Fifth Song - Single", "Band", 190, "EEE"),
        ],
        skipped: 2,
    };
    assert!(!state::TRACKS.contains("20").expect("favourites before the import"));
    let stopped = import_liked_songs(&source, &|_| {}, &|| !writes.lock().expect("writes").is_empty());
    assert!(matches!(stopped, Err(CoreError::Cancelled(_))), "a cancel stops the import: {stopped:?}");
    assert!(state::TRACKS.contains("20").expect("favourites after the cancel"), "a song added before the cancel shows as a favourite");

    let stages = Mutex::new(Vec::new());
    let report = import_liked_songs(&source, &|p| stages.lock().expect("stages").push((p.stage, p.done, p.total)), &|| false).expect("import");

    assert_eq!(report, LikedSongsReport { added: 1, already: 3, missing: vec!["Band – Third Song".into(), "Band – Fourth Song".into()], skipped: 2 });
    assert_eq!(
        *writes.lock().expect("writes"),
        ["trackIds=20&onArtifactNotFound=FAIL", "trackIds=40&onArtifactNotFound=FAIL", "trackIds=50&onArtifactNotFound=FAIL"]
    );
    let stages = stages.into_inner().expect("stages");
    assert_eq!(stages.first(), Some(&(Stage::Matching, 0, 6)));
    assert_eq!(stages.last(), Some(&(Stage::Saving, 2, 2)));
}
