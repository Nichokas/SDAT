//! Scrobbling protocol (port of `internal/features/scrobbling`):
//! `ListenBrainz` payloads and Last.fm signing and calls.
//!
//! Blocking; the front end decides when to send (its listening clock) and runs
//! these on a worker thread.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::diag::net::send;
use crate::error::{CoreError, CoreResult as Result};
use md5::{Digest, Md5};
use serde::Serialize;

use crate::model::Track;

/// Shared HTTP client for the scrobbling services.
///
/// # Panics
/// If the TLS backend cannot be initialised.
pub fn http() -> &'static reqwest::blocking::Client {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    C.get_or_init(|| crate::http::client_builder().user_agent("Go-http-client/1.1").timeout(Duration::from_secs(30)).build().expect("http client"))
}

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Scrobble data captured on the main thread so it can be sent from a worker.
#[derive(Debug, Clone)]
pub struct TrackMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub url: String,
    pub duration: Duration,
}

impl TrackMeta {
    pub fn from_track(t: &Track) -> Self {
        TrackMeta {
            title: t.title().to_string(),
            // Only the main artist, as on iOS and Android: a joined credit counts as its own artist on Last.fm.
            artist: t.artists.first().map_or_default(|a| a.name.clone()),
            album: t.album.as_ref().map_or_default(|a| a.title.clone()),
            url: t.url(),
            duration: t.duration(),
        }
    }
}

/// Tracks of this length or shorter are never scrobbled (Last.fm rule).
const MIN_SCROBBLE_LENGTH: Duration = Duration::from_secs(30);
/// Listening time after which any track is scrobbled.
const MAX_SCROBBLE_THRESHOLD: u64 = 240;

/// Whether the listening time reached the scrobble threshold.
///
/// `listened_secs` is real playback (wall-clock seconds spent in the
/// Playing state; seeks and pauses add nothing). The threshold is half the track or 4 minutes, whichever comes first, and only
/// for tracks longer than 30 seconds.
pub fn should_scrobble(listened_secs: u64, duration: Duration) -> bool {
    duration > MIN_SCROBBLE_LENGTH && (listened_secs * 2 >= duration.as_secs() || listened_secs >= MAX_SCROBBLE_THRESHOLD)
}

// ---------------- ListenBrainz ----------------

#[derive(Serialize)]
struct LbAdditionalInfo {
    media_player: &'static str,
    music_service: &'static str,
    origin_url: String,
    submission_client: &'static str,
    duration_ms: i64,
    isrc: String,
}
#[derive(Serialize)]
struct LbMetadata {
    additional_info: LbAdditionalInfo,
    artist_name: String,
    track_name: String,
}
#[derive(Serialize)]
struct LbPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    listened_at: Option<i64>,
    track_metadata: LbMetadata,
}
#[derive(Serialize)]
struct LbRequest {
    listen_type: &'static str,
    payload: Vec<LbPayload>,
}

pub fn listenbrainz_request(t: &TrackMeta, listened_at: Option<i64>) -> String {
    serde_json::to_string(&LbRequest {
        listen_type: if listened_at.is_some() { "single" } else { "playing_now" },
        payload: vec![LbPayload {
            listened_at,
            track_metadata: LbMetadata {
                additional_info: LbAdditionalInfo {
                    media_player: "Tonearm",
                    music_service: "tidal.com",
                    origin_url: t.url.clone(),
                    submission_client: "Tonearm",
                    duration_ms: t.duration.as_millis() as i64,
                    isrc: String::new(),
                },
                artist_name: t.artist.clone(),
                track_name: t.title.clone(),
            },
        }],
    })
    .unwrap_or_default()
}


/// Identifying User-Agent required by `ListenBrainz` (app name, version, contact).
pub const LISTENBRAINZ_USER_AGENT: &str =
    concat!("Tonearm/", env!("CARGO_PKG_VERSION"), " ( https://codeberg.org/dergs/Tonearm )");

fn lb_http() -> &'static reqwest::blocking::Client {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    C.get_or_init(|| {
        crate::http::client_builder().user_agent(LISTENBRAINZ_USER_AGENT).timeout(Duration::from_secs(30)).build().expect("http client")
    })
}

/// Earliest instant the next `ListenBrainz` request may go out, from the
/// `X-RateLimit-*` headers. The mutex also serialises requests (no parallel bursts).
static LB_NEXT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Seconds to wait before the next request, per the rate-limit headers.
fn lb_wait_secs(status: u16, remaining: Option<u64>, reset_in: Option<u64>) -> Option<u64> {
    (status == 429 || remaining == Some(0)).then(|| reset_in.unwrap_or(10).max(1))
}

fn header_u64(r: &reqwest::blocking::Response, name: &str) -> Option<u64> {
    r.headers().get(name)?.to_str().ok()?.trim().parse().ok()
}

pub fn listenbrainz_send(url: &str, token: &str, body: &str) {
    let endpoint = format!("{}/1/submit-listens", url.trim().trim_end_matches('/'));
    let mut next = LB_NEXT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut r = Err(None);
    for _ in 0..2 {
        if let Some(t) = *next {
            std::thread::sleep(t.saturating_duration_since(std::time::Instant::now()));
        }
        let resp = send(
            lb_http()
                .post(&endpoint)
                .header("Authorization", format!("Token {token}"))
                .header("Content-Type", "application/json")
                .body(body.to_owned()),
        );
        let Ok(resp) = resp else {
            r = Err(resp.err());
            break;
        };
        let reset = header_u64(&resp, "X-RateLimit-Reset-In").or_else(|| header_u64(&resp, "Retry-After"));
        let wait = lb_wait_secs(resp.status().as_u16(), header_u64(&resp, "X-RateLimit-Remaining"), reset);
        *next = wait.map(|w| std::time::Instant::now() + Duration::from_secs(w));
        let limited = resp.status().as_u16() == 429;
        r = Ok(resp);
        if !limited {
            break;
        }
        log::warn!("listenbrainz rate limited, retrying in {}s", wait.unwrap_or(0));
    }
    let r = r.map_err(|e| e.map_or_else(|| "no response".to_string(), |e| e.to_string()));
    match r {
        Err(e) => log::warn!("failed to send request to listenbrainz: {e}"),
        Ok(r) if !r.status().is_success() => {
            let s = r.status();
            log::warn!("listenbrainz returned non-200 status code status={s}");
        }
        _ => {}
    }
}

// ---------------- Last.fm ----------------

// The release workflows set these from repository secrets, so the key stays out of the repo.
const LASTFM_API_KEY: &str = match option_env!("SDAT_LASTFM_API_KEY") {
    Some(k) => k,
    None => "",
};
const LASTFM_SECRET: &str = match option_env!("SDAT_LASTFM_SECRET") {
    Some(s) => s,
    None => "",
};
const LASTFM_API: &str = "https://ws.audioscrobbler.com/2.0/";
const LASTFM_ERR_UNAUTHORIZED_TOKEN: i64 = 14;
/// The session key was revoked or belongs to another API key.
pub const LASTFM_ERR_INVALID_SESSION: i64 = 9;

pub fn lastfm_signature(params: &BTreeMap<String, String>) -> String {
    let mut s = String::new();
    for (k, v) in params {
        if k == "format" || k == "callback" {
            continue;
        }
        s.push_str(k);
        s.push_str(v);
    }
    s.push_str(LASTFM_SECRET);
    hex(&Md5::digest(s.as_bytes()))
}

/// Lower-case hex encoding without per-byte allocations.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}


pub fn lastfm_call(method: &str, extra: &[(&str, String)], post: bool, sign: bool) -> Result<serde_json::Value> {
    if LASTFM_API_KEY.is_empty() || LASTFM_SECRET.is_empty() {
        return Err(CoreError::Other("this build has no Last.fm API key".into()));
    }
    let mut p: BTreeMap<String, String> = BTreeMap::new();
    p.insert("method".into(), method.into());
    p.insert("api_key".into(), LASTFM_API_KEY.into());
    for (k, v) in extra {
        p.insert((*k).into(), v.clone());
    }
    if sign {
        let sig = lastfm_signature(&p);
        p.insert("api_sig".into(), sig);
    }
    p.insert("format".into(), "json".into());
    retrying(
        || {
            lastfm_turn();
            let resp = if post {
                send(http().post(LASTFM_API).form(&p))?
            } else {
                let qs: Vec<String> = p.iter().map(|(k, v)| format!("{k}={}", urlencoding::encode(v))).collect();
                send(http().get(format!("{LASTFM_API}?{}", qs.join("&"))))?
            };
            let v: serde_json::Value = resp.json()?;
            if let Some(code) = v.get("error").and_then(serde_json::Value::as_i64) {
                return Err(CoreError::LastFm { code, message: v.get("message").and_then(|m| m.as_str()).unwrap_or_default().to_string() });
            }
            Ok(v)
        },
        lastfm_hold,
    )
}

/// Last.fm allows five requests a second per IP, averaged over five minutes.
const LASTFM_PER_SECOND: usize = 5;
struct LastFmPace {
    /// When the latest requests went out or may go out, oldest first, at most `LASTFM_PER_SECOND` of them.
    sent: VecDeque<Instant>,
    /// The end of the latest hold.
    held_until: Option<Instant>,
}

static LASTFM_PACE: Mutex<LastFmPace> = Mutex::new(LastFmPace { sent: VecDeque::new(), held_until: None });

fn lastfm_pace() -> std::sync::MutexGuard<'static, LastFmPace> {
    LASTFM_PACE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits until this request is no more than the fifth in any second, across all threads, and past any hold.
fn lastfm_turn() {
    loop {
        let at = {
            let sent = &mut lastfm_pace().sent;
            let now = Instant::now();
            let at = if sent.len() < LASTFM_PER_SECOND { now } else { sent.pop_front().map_or(now, |t| now.max(t + Duration::from_secs(1))) };
            sent.push_back(at);
            at
        };
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
        // A hold that began while this request waited postpones it too, to a new turn after the hold.
        if lastfm_pace().held_until.is_none_or(|h| h <= at) {
            return;
        }
    }
}

/// Holds every Last.fm request back for `delay`, not just the one that is retried.
fn lastfm_hold(delay: Duration) {
    let mut pace = lastfm_pace();
    let now = Instant::now();
    pace.held_until = pace.held_until.max(Some(now + delay));
    let until = now + delay.saturating_sub(Duration::from_secs(1));
    pace.sent.iter_mut().for_each(|t| *t = (*t).max(until));
    pace.sent.resize(LASTFM_PER_SECOND, until);
}

const LASTFM_RATE_LIMITED: i64 = 29;
/// Last.fm errors that ask to try again: operation failed (8), temporarily unavailable (16), rate limit exceeded (29).
const LASTFM_RETRY_CODES: [i64; 3] = [8, 16, LASTFM_RATE_LIMITED];

/// Runs `call`, and twice more after `hold` when Last.fm asks to try again. A rate limit waits longer, since Last.fm
/// averages it over minutes.
fn retrying<T>(mut call: impl FnMut() -> Result<T>, hold: impl Fn(Duration)) -> Result<T> {
    for attempt in 0..2 {
        match call() {
            Err(CoreError::LastFm { code, .. }) if LASTFM_RETRY_CODES.contains(&code) => {
                let delay = Duration::from_secs(if code == LASTFM_RATE_LIMITED { 10 } else { 1 } << attempt);
                log::warn!("Last.fm error {code}, retrying in {}s", delay.as_secs());
                hold(delay);
            }
            r => return r,
        }
    }
    call()
}


pub fn lastfm_auth_url(token: &str) -> String {
    format!("https://www.last.fm/api/auth/?api_key={LASTFM_API_KEY}&token={token}")
}

pub fn lastfm_get_token() -> Result<String> {
    let v = lastfm_call("auth.getToken", &[], false, true)?;
    v.get("token").and_then(|t| t.as_str()).map(String::from).ok_or_else(|| CoreError::Decode("missing token".into()))
}

/// A Last.fm session from `auth.getSession`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastFmSession {
    pub key: String,
    pub name: String,
}

fn lastfm_session(v: &serde_json::Value) -> Option<LastFmSession> {
    let field = |f: &str| v.pointer(&format!("/session/{f}")).and_then(|x| x.as_str()).map(String::from);
    Some(LastFmSession { key: field("key")?, name: field("name").unwrap_or_default() })
}

/// Exchanges an authorised token for a session. `Ok(None)` while still unauthorised.
pub fn lastfm_get_session(token: &str) -> Result<Option<LastFmSession>> {
    match lastfm_call("auth.getSession", &[("token", token.to_string())], false, true) {
        Ok(v) => Ok(lastfm_session(&v)),
        Err(CoreError::LastFm { code: LASTFM_ERR_UNAUTHORIZED_TOKEN, .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Name of the logged in user (`user.getInfo` with the session key).
/// Since December 2026 `user.getInfo` works only while the API key's owner has Last.fm Pro,
/// so scrobbling must never depend on it.
pub fn lastfm_self_name(sk: &str) -> Result<String> {
    if sk.is_empty() {
        return Err(CoreError::NotSignedIn);
    }
    let v = lastfm_call("user.getInfo", &[("sk", sk.to_string())], false, true)?;
    v.pointer("/user/name").and_then(|n| n.as_str()).map(String::from).ok_or_else(|| CoreError::Decode("missing user".into()))
}

pub fn lastfm_track_params(t: &TrackMeta, sk: &str) -> Vec<(&'static str, String)> {
    let mut v = vec![("artist", t.artist.clone()), ("track", t.title.clone()), ("sk", sk.to_string())];
    if !t.album.is_empty() {
        v.push(("album", t.album.clone()));
    }
    if t.duration.as_secs() > 0 {
        v.push(("duration", t.duration.as_secs().to_string()));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_carries_key_and_name() {
        let v = serde_json::json!({"session": {"name": "alice", "key": "sk1", "subscriber": 0}});
        assert_eq!(lastfm_session(&v), Some(LastFmSession { key: "sk1".into(), name: "alice".into() }));
        assert_eq!(lastfm_session(&serde_json::json!({"session": {"name": "alice"}})), None);
    }

    #[test]
    fn scrobbles_the_first_artist_only() {
        let artist = |name: &str| crate::model::ArtistInfo { name: name.into(), ..Default::default() };
        let t = Track { artists: vec![artist("A"), artist("B")], ..Default::default() };
        assert_eq!(TrackMeta::from_track(&t).artist, "A");
    }

    fn meta() -> TrackMeta {
        TrackMeta { title: "T".into(), artist: "A, B".into(), album: "Al".into(), url: "https://tidal.com/track/1".into(), duration: Duration::from_secs(200) }
    }

    #[test]
    fn threshold() {
        assert!(!should_scrobble(99, Duration::from_secs(200)));
        assert!(should_scrobble(100, Duration::from_secs(200)));
        assert!(should_scrobble(240, Duration::from_hours(1)));
        assert!(!should_scrobble(239, Duration::from_hours(1)));
        // 50% vs 4 minutes: whichever comes first.
        assert!(should_scrobble(150, Duration::from_mins(5)));
        assert!(!should_scrobble(149, Duration::from_mins(5)));
        assert!(should_scrobble(240, Duration::from_mins(10)));
        assert!(!should_scrobble(239, Duration::from_mins(10)));
    }

    #[test]
    fn short_or_unknown_tracks_never_scrobble() {
        assert!(!should_scrobble(30, Duration::from_secs(30)));
        assert!(!should_scrobble(1000, Duration::from_secs(29)));
        assert!(!should_scrobble(1000, Duration::ZERO));
        assert!(should_scrobble(16, Duration::from_secs(31)));
        assert!(!should_scrobble(15, Duration::from_secs(31)));
    }

    #[test]
    fn listenbrainz_rate_limit() {
        assert_eq!(lb_wait_secs(200, Some(5), Some(3)), None);
        assert_eq!(lb_wait_secs(200, Some(0), Some(3)), Some(3));
        assert_eq!(lb_wait_secs(429, None, None), Some(10));
        assert!(LISTENBRAINZ_USER_AGENT.starts_with("Tonearm/") && LISTENBRAINZ_USER_AGENT.contains("codeberg.org"));
    }

    #[test]
    fn listenbrainz_payload() {
        let v: serde_json::Value = serde_json::from_str(&listenbrainz_request(&meta(), None)).expect("JSON");
        assert_eq!(v["listen_type"], "playing_now");
        assert!(v["payload"][0].get("listened_at").is_none());
        assert_eq!(v["payload"][0]["track_metadata"]["artist_name"], "A, B");
        assert_eq!(v["payload"][0]["track_metadata"]["additional_info"]["duration_ms"], 200_000);
        let v: serde_json::Value = serde_json::from_str(&listenbrainz_request(&meta(), Some(5))).expect("JSON");
        assert_eq!(v["listen_type"], "single");
        assert_eq!(v["payload"][0]["listened_at"], 5);
    }

    #[test]
    fn lastfm_retries_only_transient_errors_twice() {
        let lastfm = |code| Err::<(), _>(CoreError::LastFm { code, message: String::new() });
        for (code, waits) in [(8, [1, 2]), (16, [1, 2]), (29, [10, 20])] {
            let mut calls = 0;
            let slept = std::cell::RefCell::new(vec![]);
            let r = retrying(
                || {
                    calls += 1;
                    lastfm(code)
                },
                |d| slept.borrow_mut().push(d.as_secs()),
            );
            assert_eq!(r, lastfm(code));
            assert_eq!((calls, slept.into_inner()), (3, waits.to_vec()));
        }
        let mut calls = 0;
        let r = retrying(
            || {
                calls += 1;
                if calls == 1 { lastfm(29) } else { Ok(()) }
            },
            drop,
        );
        assert_eq!((r, calls), (Ok(()), 2));
        let mut calls = 0;
        let r = retrying(
            || {
                calls += 1;
                lastfm(6)
            },
            drop,
        );
        assert_eq!((r, calls), (lastfm(6), 1));
    }

    #[test]
    fn lastfm_sends_at_most_five_requests_a_second() {
        let started = Instant::now();
        for _ in 0..=LASTFM_PER_SECOND {
            lastfm_turn();
        }
        assert!(started.elapsed() >= Duration::from_millis(990), "the sixth waited {:?}", started.elapsed());
    }

    #[test]
    fn a_hold_also_postpones_a_request_already_waiting_for_its_turn() {
        let started = Instant::now();
        for _ in 0..LASTFM_PER_SECOND {
            lastfm_turn();
        }
        let waiting = std::thread::spawn(lastfm_turn);
        std::thread::sleep(Duration::from_millis(200));
        lastfm_hold(Duration::from_secs(2));
        waiting.join().expect("turn");
        assert!(started.elapsed() >= Duration::from_millis(2190), "waited {:?}", started.elapsed());
    }

    #[test]
    fn a_hold_keeps_the_next_lastfm_request_back() {
        let started = Instant::now();
        lastfm_hold(Duration::from_millis(1500));
        lastfm_turn();
        assert!(started.elapsed() >= Duration::from_millis(1490), "waited {:?}", started.elapsed());
    }

    #[test]
    fn lastfm_sig() {
        let mut p = BTreeMap::new();
        p.insert("method".to_string(), "auth.getToken".to_string());
        p.insert("api_key".to_string(), LASTFM_API_KEY.to_string());
        p.insert("format".to_string(), "json".to_string());
        let expected = hex(&Md5::digest(format!("api_key{LASTFM_API_KEY}methodauth.getToken{LASTFM_SECRET}").as_bytes()));
        assert_eq!(lastfm_signature(&p), expected);
    }

    #[test]
    fn listenbrainz_send_strips_trailing_slashes() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let _sending = crate::diag::net::SENDING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let mut lines = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(&mut sock);
                let mut req_line = String::new();
                reader.read_line(&mut req_line).expect("read request line");
                let mut content_length = 0usize;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).expect("read header");
                    if header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        content_length = value.trim().parse().expect("content-length");
                    }
                }
                if content_length > 0 {
                    reader.read_exact(&mut vec![0; content_length]).expect("read body");
                }
                sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("write");
                lines.push(req_line);
            }
            lines
        });

        listenbrainz_send(&format!("http://{addr}/"), "tok", "{}");
        listenbrainz_send(&format!(" http://{addr}/// "), "tok", "{}");

        let lines = server.join().expect("server");
        assert_eq!(lines, ["POST /1/submit-listens HTTP/1.1\r\n", "POST /1/submit-listens HTTP/1.1\r\n"]);
    }
}
