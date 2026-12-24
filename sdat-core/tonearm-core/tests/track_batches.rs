//! Resolving many tracks takes one request per 20, and keeps the order asked for.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::service;

struct Local(String);

impl Config for Local {
    fn api_base_url(&self) -> String {
        self.0.clone()
    }
    fn auth_base_url(&self) -> String {
        self.0.clone()
    }
    fn openapi_base_url(&self) -> String {
        self.0.clone()
    }
}

struct SignedIn;

impl TokenStore for SignedIn {
    fn has_refresh_token(&self) -> bool {
        true
    }
    fn credentials(&self) -> Option<UserCredentials> {
        Some(UserCredentials { user_id: self.user_id(), refresh_token: "refresh".into() })
    }
    fn user_id(&self) -> String {
        "7".into()
    }
}

/// As TIDAL does: sorted by id, each track once, unknown ids (here the ones ending in 9) left out.
fn tracks_page(ids: &str) -> String {
    let mut ids: Vec<&str> = ids.split(',').filter(|id| !id.ends_with('9')).collect();
    ids.sort_unstable();
    ids.dedup();
    let data: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"id":"{id}","type":"tracks","attributes":{{"title":"Song {id}"}},"relationships":{{"albums":{{"data":[{{"id":"a{id}","type":"albums"}}]}}}}}}"#))
        .collect();
    let included: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"a{id}","type":"albums","attributes":{{"title":"Album {id}"}}}}"#)).collect();
    format!(r#"{{"data":[{}],"included":[{}]}}"#, data.join(","), included.join(","))
}

#[test]
fn tracks_come_back_in_the_order_asked_for() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let base = format!("http://{}", listener.local_addr().expect("local addr"));
    assert!(config::install(Box::new(Local(base))));
    assert!(auth::install(Box::new(SignedIn)));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("request line");
            let mut header = String::new();
            while reader.read_line(&mut header).expect("header") > 2 {
                header.clear();
            }
            let url = url::Url::parse(&format!("http://tidal{}", line.split(' ').nth(1).unwrap_or_default())).expect("request URL");
            let body = match url.path() {
                "/v2/tracks" => {
                    let ids = url.query_pairs().find(|(k, _)| k == "filter[id]").expect("ids").1.into_owned();
                    seen.lock().expect("asked").push(ids.split(',').count());
                    tracks_page(&ids)
                }
                "/v1/sessions" => r#"{"countryCode":"ES"}"#.into(),
                _ => r#"{"access_token":"token","expires_in":3600}"#.into(),
            };
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).expect("response");
        }
    });

    let wanted: Vec<String> = (100..125).rev().chain([120]).map(|id| id.to_string()).collect();
    let got = service::get_tracks(&wanted).expect("tracks");

    let expected: Vec<String> = wanted.iter().filter(|id| !id.ends_with('9')).cloned().collect();
    assert_eq!(got.iter().map(|t| t.id().to_owned()).collect::<Vec<_>>(), expected);
    assert!(got.iter().all(|t| t.album.as_ref().is_some_and(|a| a.title == format!("Album {}", t.id()))), "each track keeps its own album");
    let mut sizes = asked.lock().expect("asked").clone();
    sizes.sort_unstable();
    assert_eq!(sizes, [6, 20]);
}
