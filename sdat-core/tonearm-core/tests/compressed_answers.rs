//! The core asks TIDAL for compressed answers and reads them.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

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

/// gzip of `{"data":{"id":"1","type":"tracks","attributes":{"title":"Compressed"}}}`.
#[rustfmt::skip]
const TRACK_GZIP: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x03, 0xab, 0x56, 0x4a, 0x49, 0x2c, 0x49, 0x54, 0xb2, 0xaa, 0x56, 0xca, 0x4c, 0x51, 0xb2, 0x52, 0x32, 0x54, 0xd2, 0x51, 0x2a, 0xa9, 0x2c, 0x48, 0x05, 0x32, 0x4b, 0x8a, 0x12, 0x93, 0xb3, 0x8b, 0x81, 0xfc, 0xc4, 0x92, 0x92, 0xa2, 0xcc, 0xa4, 0xd2, 0x92, 0xd4, 0x62, 0x90, 0xb2, 0x92, 0xcc, 0x92, 0x1c, 0x90, 0xb4, 0x73, 0x7e, 0x6e, 0x41, 0x51, 0x6a, 0x71, 0x71, 0x6a, 0x8a, 0x52, 0x6d, 0x6d, 0x2d, 0x00, 0x51, 0x4e, 0xf2, 0x5d, 0x47, 0x00, 0x00, 0x00,
];

#[test]
fn a_gzip_answer_is_asked_for_and_decoded() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let base = format!("http://{}", listener.local_addr().expect("local addr"));
    assert!(config::install(Box::new(Local(base))));
    assert!(auth::install(Box::new(SignedIn)));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("request line");
            let mut accepts_gzip = false;
            let mut header = String::new();
            while reader.read_line(&mut header).expect("header") > 2 {
                accepts_gzip |= header.to_ascii_lowercase().starts_with("accept-encoding:") && header.contains("gzip");
                header.clear();
            }
            let path = line.split(' ').nth(1).unwrap_or_default();
            let (encoding, body): (&str, &[u8]) = if path.starts_with("/v2/tracks/1?") {
                if accepts_gzip { ("Content-Encoding: gzip\r\n", TRACK_GZIP) } else { ("", br#"{"data":{"id":"1","type":"tracks","attributes":{"title":"Plain"}}}"#) }
            } else if path.starts_with("/v1/sessions") {
                ("", br#"{"countryCode":"ES"}"#)
            } else {
                ("", br#"{"access_token":"token","expires_in":3600}"#)
            };
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{encoding}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).expect("head");
            stream.write_all(body).expect("body");
        }
    });

    assert_eq!(service::get_track("1").expect("track").title(), "Compressed");
}
