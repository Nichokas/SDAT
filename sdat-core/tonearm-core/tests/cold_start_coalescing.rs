use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::time::{Duration, Instant};

use tonearm_core::api;
use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};

struct Local(String);
impl Config for Local {
    fn api_base_url(&self) -> String {
        self.0.clone()
    }
    fn openapi_base_url(&self) -> String {
        self.0.clone()
    }
    fn auth_base_url(&self) -> String {
        self.0.clone()
    }
}

struct FixedStore;
impl TokenStore for FixedStore {
    fn has_refresh_token(&self) -> bool {
        true
    }
    fn credentials(&self) -> Option<UserCredentials> {
        Some(UserCredentials { user_id: "user-1".into(), refresh_token: "refresh-1".into() })
    }
    fn user_id(&self) -> String {
        "user-1".into()
    }
}

fn read_request_line(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("request line");
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        assert_ne!(reader.read_line(&mut h).expect("header"), 0);
        if h == "\r\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse().expect("content-length");
        }
    }
    if len > 0 {
        reader.read_exact(&mut vec![0u8; len]).expect("body");
    }
    line
}

fn write_json(stream: &mut TcpStream, body: &str) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("write");
}

#[test]
fn concurrent_cold_start_requests_coalesce_token_and_country_lookups() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    assert!(config::install(Box::new(Local(base))));
    assert!(auth::install(Box::new(FixedStore)));

    let token_calls = Arc::new(AtomicUsize::new(0));
    let session_calls = Arc::new(AtomicUsize::new(0));
    let album_calls = Arc::new(AtomicUsize::new(0));
    let gate_next_session = Arc::new(AtomicBool::new(false));
    let (session_entered_tx, session_entered_rx) = mpsc::channel();
    let (session_release_tx, session_release_rx) = mpsc::channel();
    let session_release_rx = Arc::new(std::sync::Mutex::new(session_release_rx));

    let (tc, sc, ac, gate, entered_tx, release_rx) = (
        Arc::clone(&token_calls),
        Arc::clone(&session_calls),
        Arc::clone(&album_calls),
        Arc::clone(&gate_next_session),
        session_entered_tx,
        Arc::clone(&session_release_rx),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (tc, sc, ac, gate, entered_tx, release_rx) = (
                Arc::clone(&tc),
                Arc::clone(&sc),
                Arc::clone(&ac),
                Arc::clone(&gate),
                entered_tx.clone(),
                Arc::clone(&release_rx),
            );
            std::thread::spawn(move || {
                let mut stream = stream;
                let line = read_request_line(&mut stream);
                if line.starts_with("POST /v1/oauth2/token ") {
                    tc.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(40));
                    write_json(&mut stream, r#"{"access_token":"tok-1","expires_in":3600}"#);
                } else if line.starts_with("GET /v1/sessions") {
                    sc.fetch_add(1, Ordering::SeqCst);
                    if gate.swap(false, Ordering::SeqCst) {
                        entered_tx.send(()).expect("signal gated session");
                        release_rx.lock().expect("release lock").recv().expect("release gated session");
                        write_json(&mut stream, r#"{"countryCode":"DE"}"#);
                    } else {
                        std::thread::sleep(Duration::from_millis(40));
                        write_json(&mut stream, r#"{"countryCode":"ES"}"#);
                    }
                } else if line.starts_with("GET /v2/albums/") {
                    ac.fetch_add(1, Ordering::SeqCst);
                    assert!(line.contains("countryCode=ES"), "missing discovered country: {line}");
                    write_json(&mut stream, r#"{"data":{"id":"1","type":"albums","attributes":{"title":"A"}}}"#);
                } else {
                    panic!("unexpected request: {line}");
                }
            });
        }
    });

    api::reset_user_token();
    api::reset_country_code();
    let barrier = Arc::new(Barrier::new(5));
    std::thread::scope(|s| {
        for i in 0..5 {
            let b = Arc::clone(&barrier);
            s.spawn(move || {
                b.wait();
                let album = api::album(&i.to_string(), &[]).expect("album");
                assert_eq!(album.data.attributes.title, "A");
            });
        }
    });

    assert_eq!(token_calls.load(Ordering::SeqCst), 1, "concurrent cold requests must share one token refresh");
    assert_eq!(session_calls.load(Ordering::SeqCst), 1, "concurrent cold requests must share one country lookup");
    assert_eq!(album_calls.load(Ordering::SeqCst), 5);

    // After reset_country_code(), a new lookup must not wait for a previous session's hanging lookup.
    api::reset_country_code();
    gate_next_session.store(true, Ordering::SeqCst);
    let old_lookup = std::thread::spawn(api::automatic_country_code);
    session_entered_rx.recv_timeout(Duration::from_secs(5)).expect("old lookup entered");
    api::reset_country_code();
    let started = Instant::now();
    assert_eq!(api::automatic_country_code(), "ES");
    assert!(started.elapsed() < Duration::from_secs(1), "new session lookup waited on old session");
    session_release_tx.send(()).expect("release old lookup");
    assert_eq!(old_lookup.join().expect("old lookup"), "DE");
    // The stale lookup must not overwrite the new session's cached country.
    assert_eq!(api::automatic_country_code(), "ES");
}
