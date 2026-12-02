//! A transfer signs in the other account with its refresh token, reads both libraries each
//! with its own token and country, and writes only what the destination lacks, oldest first.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tonearm_core::api;
use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::library_transfer::{transfer, Direction, Report, Stage};
use tonearm_core::CoreError;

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

struct Request {
    line: String,
    bearer: String,
    body: String,
}

impl Request {
    fn is(&self, method: &str, path: &str) -> bool {
        self.line.starts_with(&format!("{method} {path}"))
    }
}

const EMPTY: &str = r#"{"items":[],"totalNumberOfItems":0}"#;

/// The other account's first access token is already expired, as it would be after a long run.
static EXPIRED_ISSUED: AtomicBool = AtomicBool::new(false);

/// The other account is user 8 in DE, the signed-in one user 7 in ES.
fn answer(r: &Request, writes: &Mutex<Vec<String>>) -> (&'static str, &'static str) {
    let record = |w: String| writes.lock().expect("writes").push(w);
    if r.is("POST", "/v1/oauth2/token") {
        return match r.body.rsplit("refresh_token=").next() {
            Some("other-refresh") if !EXPIRED_ISSUED.swap(true, Ordering::SeqCst) => ("200 OK", r#"{"access_token":"expired-token","expires_in":3600}"#),
            Some("other-refresh") => ("200 OK", r#"{"access_token":"other-token","expires_in":3600}"#),
            Some("same-refresh") => ("200 OK", r#"{"access_token":"same-token","expires_in":3600}"#),
            Some("refresh") => ("200 OK", r#"{"access_token":"user-token","expires_in":3600}"#),
            _ => ("400 Bad Request", r#"{"error":"invalid_grant"}"#),
        };
    }
    if r.bearer == "expired-token" {
        return ("401 Unauthorized", "{}");
    }
    if r.is("GET", "/v1/sessions") {
        return match r.bearer.as_str() {
            "other-token" => ("200 OK", r#"{"userId":8,"countryCode":"DE"}"#),
            _ => ("200 OK", r#"{"userId":7,"countryCode":"ES"}"#),
        };
    }
    let account = match (r.bearer.as_str(), r.line.contains("countryCode=DE"), r.line.contains("countryCode=ES")) {
        ("other-token", true, _) => 8,
        ("user-token", _, true) => 7,
        _ => {
            record(format!("wrong account: {} {}", r.bearer, r.line));
            return ("401 Unauthorized", "{}");
        }
    };
    match account {
        8 if r.is("GET", "/v1/users/8/favorites/tracks?") => ("200 OK", r#"{"totalNumberOfItems":3,"items":[
            {"created":"2021-05-02T10:00:00.000+0000","item":{"id":2,"title":"Second","artists":[{"name":"Band"}]}},
            {"created":"2020-01-01T10:00:00.000+0000","item":{"id":1,"title":"First","artists":[{"name":"Band"}]}},
            {"created":"2022-03-03T10:00:00.000+0000","item":{"id":3,"title":"Locked","artist":{"name":"Band"}}}]}"#),
        8 if r.is("GET", "/v1/users/8/favorites/albums?") => ("200 OK", r#"{"totalNumberOfItems":1,"items":[{"created":"2020-01-01T10:00:00.000+0000","item":{"id":10,"title":"Album"}}]}"#),
        8 if r.is("GET", "/v1/users/8/favorites/playlists?") => ("200 OK", r#"{"totalNumberOfItems":3,"items":[
            {"created":"2020-01-01T10:00:00.000+0000","item":{"uuid":"own-1","title":"Road trip","creator":{"id":8}}},
            {"created":"2020-02-01T10:00:00.000+0000","item":{"uuid":"fav-1","title":"Theirs","creator":{"id":99}}},
            {"created":"2020-03-01T10:00:00.000+0000","item":{"uuid":"mine-1","title":"Mine","creator":{"id":7}}}]}"#),
        8 if r.is("GET", "/v2/playlists?") => ("200 OK", r#"{"data":[{"id":"own-1","type":"playlists","attributes":{"name":"Road trip","description":"Summer","numberOfItems":3}}],"links":{"self":"/playlists"}}"#),
        8 if r.is("GET", "/v2/playlists/own-1/relationships/items?") => ("200 OK", r#"{"data":[{"id":"100","type":"tracks"},{"id":"v","type":"videos"},{"id":"101","type":"tracks"}],"links":{"self":"/items"}}"#),
        7 if r.is("GET", "/v1/users/7/favorites/tracks?") => ("200 OK", r#"{"totalNumberOfItems":1,"items":[{"created":"2023-01-01T10:00:00.000+0000","item":{"id":2,"title":"Second"}}]}"#),
        _ if r.is("GET", &format!("/v1/users/{account}/favorites/")) => ("200 OK", EMPTY),
        7 if r.is("GET", "/v2/playlists?") => ("200 OK", r#"{"data":[],"links":{"self":"/playlists"}}"#),
        7 if r.is("POST", "/v1/users/7/favorites/") => {
            record(format!("favourite {}", r.body));
            if r.body.starts_with("trackIds=3&") { ("404 Not Found", r#"{"userMessage":"not available"}"#) } else { ("200 OK", "{}") }
        }
        7 if r.is("POST", "/v2/playlists?") => {
            record(format!("create {}", r.body));
            ("201 Created", r#"{"data":{"id":"new-1","type":"playlists"}}"#)
        }
        7 if r.is("POST", "/v2/playlists/new-1/relationships/items?") => {
            record(format!("add {}", r.body));
            ("200 OK", r#"{"data":[]}"#)
        }
        _ => {
            record(format!("unexpected {}", r.line.trim()));
            ("404 Not Found", "{}")
        }
    }
}

fn serve(listener: &TcpListener, writes: &Mutex<Vec<String>>) {
    for stream in listener.incoming() {
        let mut stream = stream.expect("accept request");
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read request line");
        let (mut content_length, mut bearer) = (0, String::new());
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("read request header");
            if header == "\r\n" {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().expect("request body size");
                } else if name.eq_ignore_ascii_case("authorization") {
                    value.trim().trim_start_matches("Bearer ").clone_into(&mut bearer);
                }
            }
        }
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).expect("read request body");
        let request = Request { line, bearer, body: String::from_utf8_lossy(&body).into_owned() };
        let (status, answer) = answer(&request, writes);
        write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).expect("write mock response");
    }
}

#[test]
fn imports_what_the_signed_in_account_lacks() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock TIDAL");
    assert!(config::install(Box::new(Local(format!("http://{}", listener.local_addr().expect("mock address"))))));
    assert!(auth::install(Box::new(SignedIn)));
    let writes = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&writes);
    std::thread::spawn(move || serve(&listener, &recorded));

    assert!(matches!(api::linked_account("bad-refresh"), Err(CoreError::Other(_))));
    let same = api::linked_account("same-refresh").expect("link the signed-in account");
    let e = transfer(&same, Direction::Import, &|_| {}, &|| false).expect_err("the signed-in account is no other account");
    assert!(e.to_string().contains("signed in with"), "{e}");

    let other = api::linked_account("other-refresh").expect("link the other account");
    assert_eq!(other.user_id(), "8");
    let stages = Mutex::new(Vec::new());
    let report = transfer(&other, Direction::Import, &|p| stages.lock().expect("stages").push((p.stage, p.done, p.total)), &|| false).expect("transfer");

    assert_eq!(report, Report { tracks: 1, albums: 1, artists: 0, playlists: 2, playlist_tracks: 2, already: 1, failed: vec!["Band – Locked".into()] });
    assert_eq!(
        *writes.lock().expect("writes"),
        [
            "favourite trackIds=1&onArtifactNotFound=FAIL",
            "favourite trackIds=3&onArtifactNotFound=FAIL",
            "favourite albumIds=10&onArtifactNotFound=FAIL",
            "favourite uuids=fav-1&onArtifactNotFound=FAIL",
            r#"create {"data":{"attributes":{"accessType":"UNLISTED","description":"Summer","name":"Road trip"},"type":"playlists"}}"#,
            r#"add {"data":[{"id":"100","type":"tracks"},{"id":"101","type":"tracks"}],"meta":{"onDuplicates":"ADD"}}"#,
        ]
    );
    let stages = stages.into_inner().expect("stages");
    assert_eq!(stages.first(), Some(&(Stage::Reading, 0, 0)));
    assert_eq!(stages.last(), Some(&(Stage::Saving, 7, 7)));

    writes.lock().expect("writes").clear();
    let e = transfer(&other, Direction::Import, &|_| {}, &|| true).expect_err("cancelled before the first request");
    assert!(matches!(e, CoreError::Cancelled(_)), "{e}");
    assert!(writes.lock().expect("writes").is_empty());
}
