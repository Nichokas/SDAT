use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use reqwest::blocking::{RequestBuilder, Response};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetCategory {
    Tidal,
    Images,
    LastFm,
    ListenBrainz,
    Other,
}

impl NetCategory {
    pub const ALL: [Self; 5] = [Self::Tidal, Self::Images, Self::LastFm, Self::ListenBrainz, Self::Other];

    pub fn name(self) -> &'static str {
        match self {
            Self::Tidal => "TIDAL",
            Self::Images => "Images",
            Self::LastFm => "Last.fm",
            Self::ListenBrainz => "ListenBrainz",
            Self::Other => "Other",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Totals of the requests of one category since the process started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetStat {
    pub category: NetCategory,
    pub requests: u64,
    /// Transport errors and HTTP statuses of 400 and above.
    pub failures: u64,
    /// Sum of the `Content-Length` of the responses that sent one, compressed ones left out: decompression drops theirs.
    pub bytes_in: u64,
    /// Time until the response headers arrived, summed over all requests.
    pub total_ms: u64,
    pub max_ms: u64,
    pub last_status: Option<u16>,
}

/// Reachability of the external services based on the latest HTTP attempt per category.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceHealth {
    pub tidal_offline: bool,
    pub lastfm_offline: bool,
    pub listenbrainz_offline: bool,
}

struct Counter {
    requests: AtomicU64,
    failures: AtomicU64,
    bytes_in: AtomicU64,
    total_ms: AtomicU64,
    max_ms: AtomicU64,
    /// 0 until a response arrived.
    last_status: AtomicU32,
    /// True after a transport error or 5xx response until a <500 response or reset.
    unreachable: AtomicBool,
}

static COUNTERS: [Counter; 5] = [const {
    Counter {
        requests: AtomicU64::new(0),
        failures: AtomicU64::new(0),
        bytes_in: AtomicU64::new(0),
        total_ms: AtomicU64::new(0),
        max_ms: AtomicU64::new(0),
        last_status: AtomicU32::new(0),
        unreachable: AtomicBool::new(false),
    }
}; 5];

pub(super) fn classify(host: Option<&str>) -> NetCategory {
    match host {
        Some("resources.tidal.com") => NetCategory::Images,
        Some(h) if h == "tidal.com" || h.ends_with(".tidal.com") => NetCategory::Tidal,
        Some("ws.audioscrobbler.com") => NetCategory::LastFm,
        Some("api.listenbrainz.org") => NetCategory::ListenBrainz,
        _ => NetCategory::Other,
    }
}

type HealthListener = Arc<dyn Fn() + Send + Sync>;

static HEALTH_LISTENER: Mutex<Option<HealthListener>> = Mutex::new(None);

/// Registers a callback invoked (with no lock held) whenever [`service_health`] changes.
pub fn set_service_health_listener(listener: Option<HealthListener>) {
    *HEALTH_LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = listener;
}

fn notify_service_health() {
    let listener = HEALTH_LISTENER.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(listener) = listener {
        listener();
    }
}

const HEALTH_CATEGORIES: [NetCategory; 3] = [NetCategory::Tidal, NetCategory::LastFm, NetCategory::ListenBrainz];

fn record(category: NetCategory, elapsed_ms: u64, outcome: &reqwest::Result<Response>) {
    let c = &COUNTERS[category.index()];
    c.requests.fetch_add(1, Relaxed);
    c.total_ms.fetch_add(elapsed_ms, Relaxed);
    c.max_ms.fetch_max(elapsed_ms, Relaxed);
    let next_unreachable = if let Ok(resp) = outcome {
        let status = resp.status();
        let code = status.as_u16();
        c.last_status.store(u32::from(code), Relaxed);
        if code >= 400 {
            c.failures.fetch_add(1, Relaxed);
        }
        if let Some(len) = resp.content_length() {
            c.bytes_in.fetch_add(len, Relaxed);
        }
        code >= 500
    } else {
        c.failures.fetch_add(1, Relaxed);
        true
    };
    let prev = c.unreachable.swap(next_unreachable, Relaxed);
    if prev != next_unreachable && HEALTH_CATEGORIES.contains(&category) {
        notify_service_health();
    }
}

/// `RequestBuilder::send` that also counts the request under its host's category for the diagnostics report.
/// Every HTTP request of the core and the apps goes through here.
pub fn send(rb: RequestBuilder) -> reqwest::Result<Response> {
    let (client, request) = rb.build_split();
    let request = match request {
        Ok(request) => request,
        Err(e) => {
            // No request was sent. The error knows the URL only when it was the URL that failed.
            log::warn!("HTTP request could not be built: {e}");
            let category = classify(e.url().and_then(reqwest::Url::host_str));
            let outcome = Err(e);
            record(category, 0, &outcome);
            return outcome;
        }
    };
    let category = classify(request.url().host_str());
    let started = Instant::now();
    let outcome = client.execute(request);
    record(category, u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX), &outcome);
    outcome
}

/// The counters are process-wide: tests that send requests hold this, so each sees only its own.
#[cfg(test)]
pub(crate) static SENDING: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn service_health() -> ServiceHealth {
    ServiceHealth {
        tidal_offline: COUNTERS[NetCategory::Tidal.index()].unreachable.load(Relaxed),
        lastfm_offline: COUNTERS[NetCategory::LastFm.index()].unreachable.load(Relaxed),
        listenbrainz_offline: COUNTERS[NetCategory::ListenBrainz.index()].unreachable.load(Relaxed),
    }
}

/// Clears stale offline flags when OS connectivity recovers.
pub fn reset_service_health() {
    let mut changed = false;
    for cat in NetCategory::ALL {
        let was = COUNTERS[cat.index()].unreachable.swap(false, Relaxed);
        if was && HEALTH_CATEGORIES.contains(&cat) {
            changed = true;
        }
    }
    if changed {
        notify_service_health();
    }
}

pub(super) fn snapshot() -> Vec<NetStat> {
    NetCategory::ALL
        .into_iter()
        .map(|category| {
            let c = &COUNTERS[category.index()];
            NetStat {
                category,
                requests: c.requests.load(Relaxed),
                failures: c.failures.load(Relaxed),
                bytes_in: c.bytes_in.load(Relaxed),
                total_ms: c.total_ms.load(Relaxed),
                max_ms: c.max_ms.load(Relaxed),
                last_status: u16::try_from(c.last_status.load(Relaxed)).ok().filter(|s| *s != 0),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn hosts_map_to_their_category() {
        for h in ["tidal.com", "api.tidal.com", "openapi.tidal.com", "auth.tidal.com", "login.tidal.com"] {
            assert_eq!(classify(Some(h)), NetCategory::Tidal, "{h}");
        }
        assert_eq!(classify(Some("resources.tidal.com")), NetCategory::Images);
        assert_eq!(classify(Some("ws.audioscrobbler.com")), NetCategory::LastFm);
        assert_eq!(classify(Some("api.listenbrainz.org")), NetCategory::ListenBrainz);
        assert_eq!(classify(Some("example.com")), NetCategory::Other);
        assert_eq!(classify(Some("eviltidal.com")), NetCategory::Other);
        assert_eq!(classify(Some("evil-api.tidal.com.example.com")), NetCategory::Other);
        assert_eq!(classify(None), NetCategory::Other);
    }

    fn serve_once(status_line: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf);
            let reply = format!("HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            sock.write_all(reply.as_bytes()).expect("write");
        });
        format!("http://{addr}/")
    }

    fn other() -> NetStat {
        snapshot().into_iter().find(|s| s.category == NetCategory::Other).expect("Other row")
    }

    #[test]
    fn sending_counts_requests_failures_bytes_and_status() {
        let _sending = SENDING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = other();
        let client = reqwest::blocking::Client::new();

        let ok = send(client.get(serve_once("200 OK", "hello"))).expect("ok response");
        assert_eq!(ok.status().as_u16(), 200);
        let mid = other();
        assert_eq!(mid.requests, before.requests + 1);
        assert_eq!(mid.failures, before.failures);
        assert_eq!(mid.bytes_in, before.bytes_in + 5);
        assert_eq!(mid.last_status, Some(200));

        send(client.get(serve_once("503 Service Unavailable", ""))).expect("503 is still a response");
        let after_503 = other();
        assert_eq!(after_503.requests, before.requests + 2);
        assert_eq!(after_503.failures, before.failures + 1);
        assert_eq!(after_503.last_status, Some(503));

        let dead = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/", dead.local_addr().expect("addr"));
        drop(dead);
        send(client.get(url)).expect_err("nothing listens");
        let end = other();
        assert_eq!(end.requests, before.requests + 3);
        assert_eq!(end.failures, before.failures + 2);
        assert_eq!(end.last_status, Some(503), "a transport error keeps the last status");
    }

    #[test]
    fn service_health_tracks_5xx_transport_errors_and_reset() {
        let _sending = SENDING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_service_health();
        assert_eq!(service_health(), ServiceHealth::default());

        struct ClearListener;
        impl Drop for ClearListener {
            fn drop(&mut self) {
                set_service_health_listener(None);
            }
        }
        let _clear = ClearListener;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_cb = Arc::clone(&seen);
        set_service_health_listener(Some(Arc::new(move || seen_cb.lock().expect("seen").push(service_health()))));

        let client = reqwest::blocking::Client::new();

        let ok = client.get(serve_once("200 OK", "")).send();
        record(NetCategory::Tidal, 1, &ok);
        assert!(!service_health().tidal_offline);

        // 4xx still proves the service is reachable on the network.
        let forbidden = client.get(serve_once("403 Forbidden", "")).send();
        record(NetCategory::Tidal, 1, &forbidden);
        assert!(!service_health().tidal_offline);
        assert!(seen.lock().expect("seen").is_empty(), "unchanged health does not notify");

        // 5xx marks the service offline and notifies once.
        let err503 = client.get(serve_once("503 Service Unavailable", "")).send();
        record(NetCategory::LastFm, 1, &err503);
        let err503_again = client.get(serve_once("503 Service Unavailable", "")).send();
        record(NetCategory::LastFm, 1, &err503_again);
        assert!(service_health().lastfm_offline);
        assert!(!service_health().tidal_offline);

        // Transport error marks the service offline.
        let dead = TcpListener::bind("127.0.0.1:0").expect("bind");
        let dead_url = format!("http://{}/", dead.local_addr().expect("addr"));
        drop(dead);
        let transport_err = client.get(dead_url).send();
        record(NetCategory::ListenBrainz, 1, &transport_err);
        assert!(service_health().listenbrainz_offline);

        // A <500 response clears that category without touching others.
        let recovered = client.get(serve_once("200 OK", "")).send();
        record(NetCategory::LastFm, 1, &recovered);
        assert!(!service_health().lastfm_offline);
        assert!(service_health().listenbrainz_offline);

        // OS-level reconnect reset clears every category.
        reset_service_health();
        assert_eq!(service_health(), ServiceHealth::default());
        reset_service_health();

        assert_eq!(
            *seen.lock().expect("seen"),
            vec![
                ServiceHealth { tidal_offline: false, lastfm_offline: true, listenbrainz_offline: false },
                ServiceHealth { tidal_offline: false, lastfm_offline: true, listenbrainz_offline: true },
                ServiceHealth { tidal_offline: false, lastfm_offline: false, listenbrainz_offline: true },
                ServiceHealth::default(),
            ]
        );
    }
}
