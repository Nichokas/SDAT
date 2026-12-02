use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use tonearm_core::api;
use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::handoff::{Handoff, HandoffEvent, HandoffListener, wait_detached};
use tonearm_core::CoreError;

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

struct SwitchableStore(Arc<Mutex<Option<(String, String)>>>);

impl TokenStore for SwitchableStore {
    fn has_refresh_token(&self) -> bool {
        self.0.lock().expect("store").as_ref().is_some_and(|(_, r)| !r.is_empty())
    }
    fn credentials(&self) -> Option<UserCredentials> {
        let store = self.0.lock().expect("store");
        let (user, refresh) = store.as_ref()?;
        (!refresh.is_empty()).then(|| UserCredentials { user_id: user.clone(), refresh_token: refresh.clone() })
    }
    fn user_id(&self) -> String {
        self.0.lock().expect("store").as_ref().map_or_else(String::new, |(u, _)| u.clone())
    }
}

struct NoopListener;
impl HandoffListener for NoopListener {
    fn on_event(&self, _ev: HandoffEvent) {}
}

struct Request {
    line: String,
    bearer: String,
    body: String,
}

fn read_request(stream: &mut TcpStream) -> Request {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("request line");
    let mut content_length = 0usize;
    let mut bearer = String::new();
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).expect("header"), 0);
        if header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().expect("content-length");
            } else if name.eq_ignore_ascii_case("authorization") {
                bearer = value.trim().strip_prefix("Bearer ").unwrap_or_default().to_owned();
            }
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).expect("body");
    }
    Request { line, bearer, body: String::from_utf8_lossy(&body).into_owned() }
}

fn write_json(stream: &mut TcpStream, body: &str) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("write response");
}

#[test]
fn cross_account_tokens_stay_isolated_across_api_and_handoff() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    assert!(config::install(Box::new(Local(base))));

    let account = Arc::new(Mutex::new(Some(("user-a".to_owned(), "refresh-a".to_owned()))));
    assert!(auth::install(Box::new(SwitchableStore(Arc::clone(&account)))));

    let (gate_entered_tx, gate_entered_rx) = mpsc::channel();
    let (gate_release_tx, gate_release_rx) = mpsc::channel();
    let gate_armed = Arc::new(AtomicBool::new(false));
    let seen_calls: Arc<Mutex<Vec<(String, String)>>> = Arc::default();

    let server_armed = Arc::clone(&gate_armed);
    let server_calls = Arc::clone(&seen_calls);
    std::thread::spawn(move || {
        let mut stale_issued = false;
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let req = read_request(&mut stream);
            if req.line.starts_with("POST /v1/oauth2/token ") {
                let refresh = req.body.rsplit("refresh_token=").next().unwrap_or_default();
                if refresh == "refresh-a" && server_armed.swap(false, Ordering::SeqCst) {
                    stale_issued = true;
                    gate_entered_tx.send(()).expect("signal gate entered");
                    gate_release_rx.recv().expect("wait gate release");
                    write_json(&mut stream, r#"{"access_token":"tok-a-stale","expires_in":3600}"#);
                    continue;
                }
                let token = match refresh {
                    "refresh-a" => "tok-a",
                    "refresh-b" => "tok-b",
                    other => panic!("unexpected refresh token: {other}"),
                };
                write_json(&mut stream, &format!(r#"{{"access_token":"{token}","expires_in":3600}}"#));
                continue;
            }
            if stale_issued {
                assert_ne!(req.bearer, "tok-a-stale", "stale token reached endpoint: {}", req.line);
            }
            if req.line.starts_with("GET /v1/sessions") {
                write_json(&mut stream, r#"{"countryCode":"US"}"#);
                continue;
            }
            let path = req.line.split_whitespace().nth(1).unwrap_or_default();
            server_calls.lock().expect("calls").push((path.to_owned(), req.bearer));
            if path.starts_with("/v1/users/") && path.contains("/favorites/ids") {
                write_json(&mut stream, r#"{"TRACK":[],"ALBUM":[],"PLAYLIST":[],"ARTIST":[]}"#);
            } else if req.line.starts_with("POST /v2/installations") {
                write_json(&mut stream, r#"{"data":{"id":"inst-1"}}"#);
            } else if path.starts_with("/v2/userPlaybackStates/me/relationships/availablePlayers") {
                write_json(&mut stream, "{}");
            } else if path.starts_with("/v2/userPlaybackStates/me") {
                write_json(
                    &mut stream,
                    r#"{"data":{"id":"s","type":"userPlaybackStates","attributes":{"playbackStatus":"IDLE"},"relationships":{"availablePlayers":{"data":[]},"activePlayer":{"data":null},"playQueue":{"data":null}}}}"#,
                );
            } else {
                panic!("unexpected request: {}", req.line);
            }
        }
    });

    // 1. User A populates the global USER_TOKEN cache.
    api::favourite_ids("user-a", "").expect("user a favourites");
    assert_eq!(seen_calls.lock().expect("calls").last().map(|(_, b)| b.as_str()), Some("tok-a"));

    // 2. Store switches to User B BEFORE session_changed() runs: neither API calls nor Handoff::start
    //    may reuse User A's cached token.
    *account.lock().expect("account") = Some(("user-b".into(), "refresh-b".into()));
    seen_calls.lock().expect("calls").clear();
    api::favourite_ids("user-b", "").expect("user b favourites");
    assert_eq!(seen_calls.lock().expect("calls").last().map(|(_, b)| b.as_str()), Some("tok-b"));

    // Re-populate cache with User A, switch store to User B without session_changed(), and start Handoff.
    *account.lock().expect("account") = Some(("user-a".into(), "refresh-a".into()));
    auth::session_changed();
    api::favourite_ids("user-a", "").expect("user a re-cache");
    *account.lock().expect("account") = Some(("user-b".into(), "refresh-b".into()));
    seen_calls.lock().expect("calls").clear();
    let handoff = Handoff::start("00000000-0000-4000-8000-000000000001", "Test", Arc::new(NoopListener)).expect("handoff start for b");
    handoff.stop();
    assert!(wait_detached(Duration::from_secs(5)), "handoff detached");
    let handoff_calls = seen_calls.lock().expect("calls").clone();
    assert!(!handoff_calls.is_empty());
    assert!(
        handoff_calls.iter().all(|(_, bearer)| bearer == "tok-b"),
        "every handoff call for user-b must use tok-b: {handoff_calls:?}"
    );

    // 3. In-flight refresh for User A is rejected and not cached once session_changed() runs for User B.
    *account.lock().expect("account") = Some(("user-a".into(), "refresh-a".into()));
    // Drop only the cached token (keeping the discovered country) so favourite_ids enters the token refresh directly.
    api::reset_user_token();
    gate_armed.store(true, Ordering::SeqCst);
    seen_calls.lock().expect("calls").clear();

    let in_flight = std::thread::spawn(|| api::favourite_ids("user-a", ""));
    gate_entered_rx.recv_timeout(Duration::from_secs(5)).expect("user-a refresh entered");

    *account.lock().expect("account") = Some(("user-b".into(), "refresh-b".into()));
    auth::session_changed();
    gate_release_tx.send(()).expect("release user-a refresh");

    let res = in_flight.join().expect("join");
    assert!(matches!(res, Err(CoreError::NotSignedIn)), "in-flight refresh across session_changed must fail: {res:?}");

    api::favourite_ids("user-b", "").expect("user b after switch");
    let after_switch = seen_calls.lock().expect("calls").clone();
    assert!(!after_switch.is_empty());
    assert!(
        after_switch.iter().all(|(path, bearer)| path.starts_with("/v1/users/user-b/") && bearer == "tok-b"),
        "user-b must never receive tok-a-stale: {after_switch:?}"
    );
}
