//! HTTP client for TIDAL (port of `pkg/tidalapi`).
//!
//! Middleware (headers, base
//! URL, default query params), auth strategies (refresh token and `OpenAPI`
//! client credentials), device linking and every endpoint Tonearm uses.
//!
//! All functions are blocking; UI code runs them on a worker thread.

use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::auth::UserCredentials;
use crate::error::{bail, bail_http, Context, CoreError, CoreResult as Result};
use base64::Engine;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::{legacy, openapi};
use crate::sort::{CollectionKey, Order, TrackSort};

pub const CLIENT_VERSION: &str = "2025.12.13";
pub const UNAUTHENTICATED_CLIENT_ID: &str = "txNoH4kkV41MfH25";

fn double_b64(parts: [&str; 2]) -> String {
    let e = &base64::engine::general_purpose::STANDARD;
    let mut first = Vec::new();
    for p in parts {
        first.extend(e.decode(p).unwrap_or_default());
    }
    String::from_utf8(e.decode(first).unwrap_or_default()).unwrap_or_default()
}

pub fn client_id() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| double_b64(["WmxneVNuaGtiVzUw", "V2xkTE1HbDRWQT09"]))
}

pub fn client_secret() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| double_b64(["TVU1dU9VRm1SRUZxZUhKblNrWktZa3RPVjB4bFFY", "bExSMVpIYlVsT2RWaFFVRXhJVmxoQmRuaEJaejA9"]))
}

pub(super) fn http() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| // Go's net/http sends this UA by default; TIDAL's CDN rejects requests without one.
        crate::http::client_builder()
            .user_agent("Go-http-client/1.1")
            .timeout(Duration::from_secs(30))
            .build()
            .expect("failed to build http client"))
}

#[derive(Default)]
struct CachedToken {
    token: String,
    /// Both clocks, expired once either passes: `Instant` stops while an iPhone sleeps
    /// (`CLOCK_UPTIME_RAW`), and the wall clock can be set back.
    expiry: Option<(Instant, SystemTime)>,
    /// Bumped by a reset, so a request started before it can't store its token.
    generation: u64,
}

impl CachedToken {
    fn valid(&self) -> Option<String> {
        match self.expiry {
            Some((mono, wall)) if !self.token.is_empty() && Instant::now() < mono && SystemTime::now() < wall => Some(self.token.clone()),
            _ => None,
        }
    }
}

#[derive(Default)]
struct CachedUserToken {
    cached: CachedToken,
    /// The credentials that own `cached.token`.
    owner: Option<UserCredentials>,
    /// Bumped only by `reset_user_token` (session changes), never by a same-session 401.
    session_generation: u64,
}

impl CachedUserToken {
    fn valid_for(&self, creds: &UserCredentials) -> Option<String> {
        if self.owner.as_ref() != Some(creds) {
            return None;
        }
        self.cached.valid()
    }

    fn clone_for(&self, creds: &UserCredentials) -> CachedToken {
        if self.owner.as_ref() != Some(creds) {
            return CachedToken::default();
        }
        CachedToken { token: self.cached.token.clone(), expiry: self.cached.expiry, generation: 0 }
    }

    fn reset_session(&mut self) {
        self.reset_token();
        self.session_generation += 1;
    }

    fn reset_token(&mut self) {
        self.cached = CachedToken { generation: self.cached.generation + 1, ..CachedToken::default() };
        self.owner = None;
    }
}

/// Shares one in-flight refresh result (success or failure) with concurrent waiters so a timeout
/// never queues up one full timeout per caller.
struct InFlight<T> {
    result: Mutex<Option<T>>,
    done: Condvar,
}

impl<T: Clone> InFlight<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self { result: Mutex::new(None), done: Condvar::new() })
    }

    fn finish(&self, value: T) {
        self.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(value);
        self.done.notify_all();
    }

    fn wait(&self) -> T {
        let mut r = self.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(value) = r.as_ref() {
                return value.clone();
            }
            r = self.done.wait(r).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

#[derive(Default)]
struct TokenState {
    cached: CachedToken,
    in_flight: Option<Arc<InFlight<Result<String>>>>,
}

#[derive(Default)]
struct TokenCache {
    state: Mutex<TokenState>,
}

impl TokenCache {
    const fn new(cached: CachedToken) -> Self {
        Self { state: Mutex::new(TokenState { cached, in_flight: None }) }
    }

    fn reset(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.cached = CachedToken { generation: s.cached.generation + 1, ..CachedToken::default() };
    }
}

type UserFlight = (u64, UserCredentials, Arc<InFlight<Result<Option<String>>>>);

#[derive(Default)]
struct UserTokenState {
    cached: CachedUserToken,
    in_flight: Option<UserFlight>,
}

#[derive(Default)]
struct UserTokenCache {
    state: Mutex<UserTokenState>,
}

impl UserTokenCache {
    const fn new() -> Self {
        Self {
            state: Mutex::new(UserTokenState {
                cached: CachedUserToken {
                    cached: CachedToken { token: String::new(), expiry: None, generation: 0 },
                    owner: None,
                    session_generation: 0,
                },
                in_flight: None,
            }),
        }
    }

    fn reset_session(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.cached.reset_session();
        s.in_flight = None;
    }

    fn reset_token(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.cached.reset_token();
    }
}

static USER_TOKEN: UserTokenCache = UserTokenCache::new();
static OPENAPI_TOKEN: TokenCache = TokenCache::new(CachedToken { token: String::new(), expiry: None, generation: 0 });
enum CountryLookup {
    Found(String),
    RetryAfter(Instant),
}

impl CountryLookup {
    fn cached_code(&self) -> Option<&str> {
        match self {
            Self::Found(code) => Some(code),
            Self::RetryAfter(until) if Instant::now() < *until => Some("WW"),
            Self::RetryAfter(_) => None,
        }
    }
}

struct CountryState {
    lookup: Option<CountryLookup>,
    in_flight: Option<(u64, Arc<InFlight<String>>)>,
    epoch: u64,
}

static COUNTRY: Mutex<CountryState> = Mutex::new(CountryState { lookup: None, in_flight: None, epoch: 0 });

/// Forget the cached user access token (after sign-in/out).
pub fn reset_user_token() {
    USER_TOKEN.reset_session();
    clear_home_feed_cache();
}

/// [`crate::diag::net::send`] that forgets the cached access tokens on a 401, so the next
/// request gets new ones even when both expiry clocks were fooled (a sleep and a clock change).
pub(crate) fn send(rb: RequestBuilder) -> reqwest::Result<Response> {
    let resp = crate::diag::net::send(rb)?;
    if resp.status() == StatusCode::UNAUTHORIZED {
        USER_TOKEN.reset_token();
        OPENAPI_TOKEN.reset();
    }
    Ok(resp)
}

#[derive(Deserialize)]
struct AccessToken {
    access_token: String,
    expires_in: u64,
    #[serde(default)]
    user_id: Option<i64>,
    #[serde(default)]
    user: Option<TokenUser>,
}

impl AccessToken {
    fn user_id(&self) -> Option<String> {
        self.user_id
            .filter(|&id| id > 0)
            .or_else(|| self.user.as_ref().map(|u| u.id).filter(|&id| id > 0))
            .map(|id| id.to_string())
    }
}

fn token_request(form: &[(&str, &str)]) -> reqwest::Result<Response> {
    token_request_with(http(), form)
}

pub(super) fn token_request_with(client: &Client, form: &[(&str, &str)]) -> reqwest::Result<Response> {
    send(client.post(format!("{}/v1/oauth2/token", crate::config::get().auth_base_url())).form(form))
}

fn exchange_token(form: &[(&str, &str)]) -> Result<AccessToken> {
    let resp = token_request(form)?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "failed to get token: {}", resp.status());
    }
    Ok(resp.json()?)
}

fn fetch_access_token_with(cache: &TokenCache, exchange: impl FnOnce() -> Result<AccessToken>) -> Result<String> {
    struct FlightGuard<'a> {
        cache: &'a TokenCache,
        flight: Arc<InFlight<Result<String>>>,
        finished: bool,
    }
    impl Drop for FlightGuard<'_> {
        fn drop(&mut self) {
            if !self.finished {
                let mut s = self.cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.in_flight.as_ref().is_some_and(|f| Arc::ptr_eq(f, &self.flight)) {
                    s.in_flight = None;
                }
                drop(s);
                self.flight.finish(Err(CoreError::Other("token refresh aborted".into())));
            }
        }
    }

    // Release `state` before the (slow) token request.
    let (flight, generation) = {
        let mut s = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(t) = s.cached.valid() {
            return Ok(t);
        }
        if let Some(running) = s.in_flight.as_ref() {
            let running = Arc::clone(running);
            drop(s);
            return running.wait();
        }
        let flight = InFlight::new();
        s.in_flight = Some(Arc::clone(&flight));
        (flight, s.cached.generation)
    };
    let mut guard = FlightGuard { cache, flight: Arc::clone(&flight), finished: false };
    let outcome = exchange().map(|t| {
        let mut s = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.in_flight.as_ref().is_some_and(|f| Arc::ptr_eq(f, &flight)) {
            s.in_flight = None;
        }
        if s.cached.generation == generation {
            let ttl = Duration::from_secs(t.expires_in);
            s.cached = CachedToken { token: t.access_token.clone(), expiry: Some((Instant::now() + ttl, SystemTime::now() + ttl)), generation };
        }
        t.access_token
    });
    if outcome.is_err() {
        let mut s = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.in_flight.as_ref().is_some_and(|f| Arc::ptr_eq(f, &flight)) {
            s.in_flight = None;
        }
    }
    guard.finished = true;
    flight.finish(outcome.clone());
    outcome
}

fn fetch_access_token(cache: &TokenCache, form: &[(&str, &str)]) -> Result<String> {
    fetch_access_token_with(cache, || exchange_token(form))
}

fn fetch_user_access_token(
    cache: &UserTokenCache,
    store: &dyn crate::auth::TokenStore,
    expected_user: Option<&str>,
    exchange: impl FnOnce(&str) -> Result<AccessToken>,
) -> Result<Option<String>> {
    struct FlightGuard<'a> {
        cache: &'a UserTokenCache,
        flight: Arc<InFlight<Result<Option<String>>>>,
        finished: bool,
    }
    impl Drop for FlightGuard<'_> {
        fn drop(&mut self) {
            if !self.finished {
                let mut s = self.cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.in_flight.as_ref().is_some_and(|(_, _, f)| Arc::ptr_eq(f, &self.flight)) {
                    s.in_flight = None;
                }
                drop(s);
                self.flight.finish(Err(CoreError::Other("token refresh aborted".into())));
            }
        }
    }

    // Snapshot the session generation before reading the store, so an account switch
    // (and its `reset_user_token`) before the cache lock cannot pass as the new session.
    let session_gen = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cached.session_generation;

    let Some(creds) = store.credentials() else { return Ok(None) };
    if let Some(expected) = expected_user
        && creds.user_id != expected
    {
        return Err(CoreError::NotSignedIn);
    }

    // Release `state` before the (slow) token request.
    let (flight, cache_gen) = {
        let mut s = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.cached.session_generation != session_gen {
            return Err(CoreError::NotSignedIn);
        }
        if let Some(token) = s.cached.valid_for(&creds) {
            return Ok(Some(token));
        }
        if let Some((fg, fc, running)) = s.in_flight.as_ref()
            && *fg == session_gen
            && *fc == creds
        {
            let running = Arc::clone(running);
            drop(s);
            let res = running.wait();
            if res.is_ok() {
                let still_same_session = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cached.session_generation == session_gen;
                if !still_same_session || store.credentials().as_ref() != Some(&creds) {
                    return Err(CoreError::NotSignedIn);
                }
            }
            return res;
        }
        let flight = InFlight::new();
        s.in_flight = Some((session_gen, creds.clone(), Arc::clone(&flight)));
        (flight, s.cached.cached.generation)
    };
    let mut guard = FlightGuard { cache, flight: Arc::clone(&flight), finished: false };

    let outcome = (|| -> Result<Option<String>> {
        let t = exchange(&creds.refresh_token)?;
        if let Some(token_user_id) = t.user_id()
            && token_user_id != creds.user_id
        {
            return Err(CoreError::NotSignedIn);
        }

        // Re-check credentials before locking the cache (never hold the mutex across store I/O).
        if store.credentials().as_ref() != Some(&creds) {
            return Err(CoreError::NotSignedIn);
        }
        {
            let mut s = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.in_flight.as_ref().is_some_and(|(_, _, f)| Arc::ptr_eq(f, &flight)) {
                s.in_flight = None;
            }
            if s.cached.session_generation != session_gen {
                return Err(CoreError::NotSignedIn);
            }
            if s.cached.cached.generation == cache_gen {
                let ttl = Duration::from_secs(t.expires_in);
                s.cached.cached = CachedToken {
                    token: t.access_token.clone(),
                    expiry: Some((Instant::now() + ttl, SystemTime::now() + ttl)),
                    generation: cache_gen,
                };
                s.cached.owner = Some(creds.clone());
            }
        }
        // Catch a store-updated-before-reset switch that landed between the pre-lock check and
        // acquiring `cache`; `c.owner` is bound to `creds` so a replacement account still can't read it.
        if store.credentials().as_ref() != Some(&creds) {
            return Err(CoreError::NotSignedIn);
        }
        Ok(Some(t.access_token))
    })();

    {
        let mut s = cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.in_flight.as_ref().is_some_and(|(_, _, f)| Arc::ptr_eq(f, &flight)) {
            s.in_flight = None;
        }
    }
    guard.finished = true;
    flight.finish(outcome.clone());
    outcome
}

/// secrets.AuthStrategy: user's refresh token.
fn user_access_token() -> Result<Option<String>> {
    fetch_user_access_token(&USER_TOKEN, crate::auth::tokens(), None, |refresh| exchange_token(&refresh_grant(refresh)))
}

/// auth.OpenAPIClientAuthStrategy: client credentials for openapi.tidal.com.
fn openapi_access_token() -> Result<String> {
    fetch_access_token(&OPENAPI_TOKEN, &[("client_id", client_id()), ("client_secret", client_secret()), ("grant_type", "client_credentials")])
}

pub fn fetch_country_code() -> Result<String> {
    #[derive(Deserialize)]
    struct R {
        #[serde(rename = "countryCode")]
        country_code: String,
    }
    let resp = send(
        http()
            .get(format!("{}/v1/country/context?countryCode=WW&locale=en_US&deviceType=BROWSER", crate::config::get().api_base_url()))
            .header("x-tidal-token", client_id()),
    )?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "unexpected status code: {}", resp.status().as_u16());
    }
    Ok(resp.json::<R>()?.country_code)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    #[serde(default)]
    user_id: u64,
    country_code: String,
}

/// The session behind `token` (authenticated, read-only).
fn session(token: &str) -> Result<Session> {
    let resp = send(
        http()
            .get(format!("{}/v1/sessions", crate::config::get().api_base_url()))
            .header("x-tidal-token", client_id())
            .header("Authorization", format!("Bearer {token}")),
    )?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "unexpected status code: {}", resp.status().as_u16());
    }
    Ok(resp.json()?)
}

/// The account's own country from its session.
fn session_country_code() -> Result<String> {
    let Some(token) = user_access_token()? else { return Err(CoreError::NotSignedIn) };
    Ok(session(&token)?.country_code)
}

/// Country used for requests: the user's preference, else [`automatic_country_code`].
pub fn country_code() -> String {
    crate::country::preferred().unwrap_or_else(automatic_country_code)
}

/// The account's session country, else the IP-based context (Go used only the
/// latter, which can be wrong). Successful lookups are cached until [`reset_country_code`].
pub fn automatic_country_code() -> String {
    struct CountryFlightGuard {
        flight: Arc<InFlight<String>>,
        finished: bool,
    }
    impl Drop for CountryFlightGuard {
        fn drop(&mut self) {
            if !self.finished {
                let mut g = COUNTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if g.in_flight.as_ref().is_some_and(|(_, f)| Arc::ptr_eq(f, &self.flight)) {
                    g.in_flight = None;
                }
                drop(g);
                self.flight.finish("WW".to_owned());
            }
        }
    }

    let lock = || COUNTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (epoch, flight) = {
        let mut g = lock();
        if let Some(c) = g.lookup.as_ref().and_then(CountryLookup::cached_code) {
            return c.to_owned();
        }
        if let Some((fg, running)) = g.in_flight.as_ref()
            && *fg == g.epoch
        {
            let running = Arc::clone(running);
            drop(g);
            return running.wait();
        }
        let flight = InFlight::new();
        let epoch = g.epoch;
        g.in_flight = Some((epoch, Arc::clone(&flight)));
        (epoch, flight)
    };
    let mut guard = CountryFlightGuard { flight: Arc::clone(&flight), finished: false };
    // The network lookup runs without holding COUNTRY, so `reset_country_code`
    // (called on the UI thread at login/logout) never waits on HTTP.
    let c = match session_country_code().or_else(|e| {
        log::debug!("session country unavailable: {e:#}");
        fetch_country_code()
    }) {
        Ok(c) => {
            log::info!("Discovered country code countryCode={c}");
            CountryLookup::Found(c)
        }
        Err(e) => {
            log::warn!("Failed to fetch country code, defaulting to WW: {e}");
            CountryLookup::RetryAfter(Instant::now() + Duration::from_secs(2))
        }
    };
    let code = {
        let mut g = lock();
        if g.in_flight.as_ref().is_some_and(|(_, f)| Arc::ptr_eq(f, &flight)) {
            g.in_flight = None;
        }
        let code = c.cached_code().unwrap_or("WW").to_owned();
        if g.epoch != epoch {
            code
        } else if let Some(CountryLookup::Found(existing)) = g.lookup.as_ref() {
            existing.clone()
        } else {
            g.lookup = Some(c);
            code
        }
    };
    guard.finished = true;
    flight.finish(code.clone());
    code
}

/// Forgets the discovered country (e.g. after login/logout or a preference change).
pub fn reset_country_code() {
    let mut g = COUNTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    g.epoch = g.epoch.wrapping_add(1);
    g.lookup = None;
    g.in_flight = None;
    drop(g);
    clear_home_feed_cache();
}

fn utc_offset() -> String {
    let secs = chrono::Local::now().offset().local_minus_utc();
    let sign = if secs < 0 { '-' } else { '+' };
    let s = secs.abs();
    format!("{}{:02}:{:02}", sign, s / 3600, (s % 3600) / 60)
}

fn locale() -> String {
    let l = crate::i18n::user_locale();
    if l.is_empty() {
        "en_US".into()
    } else {
        l
    }
}

/// Builds a request with the same middleware as Go's `MiddlewareRoundTripper`.
fn request(method: Method, path: &str, query: &[(&str, String)]) -> Result<RequestBuilder> {
    let url = api_url(path, query, &country_code())?;
    let mut auth = user_access_token()?;
    if auth.is_none() && url.as_str().contains(&crate::config::get().openapi_base_url()) {
        auth = Some(openapi_access_token()?);
    }
    Ok(with_client_headers(http().request(method, url), auth.as_deref()))
}

/// `path` on the v1 host, or a full URL, with the middleware's query parameters.
fn api_url(path: &str, query: &[(&str, String)], country: &str) -> Result<reqwest::Url> {
    let url = if path.starts_with("http://") || path.starts_with("https://") {
        path.to_string()
    } else {
        format!("{}{}", crate::config::get().api_base_url(), path)
    };
    let mut url = reqwest::Url::parse(&url).with_context(|| format!("invalid url {url}"))?;
    {
        if url.query().is_some() {
            let existing: Vec<(String, String)> = url
                .query_pairs()
                .filter(|(k, _)| !matches!(k.as_ref(), "deviceType" | "platform" | "countryCode" | "timeOffset" | "locale"))
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let mut q = url.query_pairs_mut();
            q.clear();
            for (k, v) in &existing {
                q.append_pair(k, v);
            }
            for (k, v) in query {
                q.append_pair(k, v);
            }
            q.append_pair("deviceType", "BROWSER");
            q.append_pair("platform", "WEB");
            q.append_pair("countryCode", country);
            q.append_pair("timeOffset", &utc_offset());
            q.append_pair("locale", &locale());
        } else {
            let mut q = url.query_pairs_mut();
            for (k, v) in query {
                q.append_pair(k, v);
            }
            q.append_pair("deviceType", "BROWSER");
            q.append_pair("platform", "WEB");
            q.append_pair("countryCode", country);
            q.append_pair("timeOffset", &utc_offset());
            q.append_pair("locale", &locale());
        }
    };
    Ok(url)
}

fn with_client_headers(rb: RequestBuilder, bearer: Option<&str>) -> RequestBuilder {
    let rb = rb
        .header("x-tidal-client-version", CLIENT_VERSION)
        .header("User-Agent", format!("Tonearm/{CLIENT_VERSION} Mozilla/5.0 (Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0"));
    match bearer {
        Some(t) => rb.header("x-tidal-token", client_id()).header("Authorization", format!("Bearer {t}")),
        None => rb.header("x-tidal-token", UNAUTHENTICATED_CLIENT_ID),
    }
}

fn get_json<T: DeserializeOwned>(path: &str, query: &[(&str, String)]) -> Result<T> {
    decode_json(send(request(Method::GET, path, query)?)?, path)
}

fn get_openapi_json<T: DeserializeOwned>(path: &str, query: &[(&str, String)]) -> Result<T> {
    decode_openapi_json(send(request(Method::GET, path, query)?)?, path)
}

fn decode_json<T: DeserializeOwned>(resp: Response, context: &str) -> Result<T> {
    if resp.status() != StatusCode::OK {
        return Err(read_http_error(resp));
    }
    let bytes = resp.bytes()?;
    openapi::from_slice_lenient(&bytes).with_context(|| format!("decoding {context}"))
}

fn decode_openapi_json<T: DeserializeOwned>(resp: Response, context: &str) -> Result<T> {
    if resp.status() != StatusCode::OK {
        return Err(read_http_error(resp));
    }
    let bytes = resp.bytes()?;
    serde_json::from_slice(&bytes).with_context(|| format!("decoding {context}"))
}

fn read_http_error(resp: Response) -> CoreError {
    let status = resp.status();
    let error = CoreError::http(status.as_u16(), format!("unexpected status code: {}", status.as_u16()));
    if status == StatusCode::BAD_REQUEST
        && let Some(request) = discover_request_details(resp.url())
    {
        let mut body = Vec::new();
        let substatus = resp.take(4096).read_to_end(&mut body).ok().and_then(|_| numeric_error_code(&body));
        return error.context(match substatus {
            Some(code) => format!("{request} tidalErrorCode={code}"),
            None => request,
        });
    }
    error
}

// Use route templates and selected metadata because Discover sends these errors to Sentry.
fn discover_request_details(url: &reqwest::Url) -> Option<String> {
    let path: Vec<_> = url.path_segments()?.collect();
    let route = match path.as_slice() {
        ["v2", "albums", _, "relationships", "items"] => "/v2/albums/{id}/relationships/items",
        ["v2", "playlists", _, "relationships", "items"] => "/v2/playlists/{id}/relationships/items",
        ["v2", "tracks", _, "relationships", "radio"] => "/v2/tracks/{id}/relationships/radio",
        ["v2", "userCollectionTracks", _, "relationships", "items"] => "/v2/userCollectionTracks/{id}/relationships/items",
        ["v2", "artist", _] => "/v2/artist/{id}",
        ["v2", "artists", _] => "/v2/artists/{id}",
        ["v1", "users", _, "favorites", "ids"] => "/v1/users/{id}/favorites/ids",
        _ => return None,
    };
    let mut country = None;
    let mut paginated = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "countryCode" if value.len() == 2 && value.bytes().all(|b| b.is_ascii_uppercase()) => country = Some(value),
            "page[cursor]" => paginated = true,
            _ => {}
        }
    }
    Some(format!("GET {route} countryCode={} paginated={paginated}", country.as_deref().unwrap_or("unknown")))
}

fn numeric_error_code(body: &[u8]) -> Option<u32> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    value["subStatus"].as_u64().and_then(|code| u32::try_from(code).ok())
        .or_else(|| value["errors"][0]["code"].as_str()?.parse().ok())
}

/// Runs a TIDAL request again, after a pause, while TIDAL answers that there were too many.
pub fn patiently<T>(cancelled: &dyn Fn() -> bool, request: impl Fn() -> Result<T>) -> Result<T> {
    const PAUSES_SECS: [u32; 3] = [2, 5, 10];
    const TICK: Duration = Duration::from_millis(250);
    for secs in PAUSES_SECS {
        match request() {
            Err(CoreError::Http { status: 429, .. }) => {
                // Checked after each tick, so a cancel during the pause stops the next request too.
                for _ in 0..secs * 4 {
                    std::thread::sleep(TICK);
                    if cancelled() {
                        return Err(CoreError::Cancelled("cancelled".into()));
                    }
                }
            }
            other => return other,
        }
    }
    request()
}

/// The signed-in user's access token; never the app-only one.
pub(crate) fn user_bearer() -> Result<String> {
    user_access_token()?.ok_or(CoreError::NotSignedIn)
}

/// The access token for `expected_user`, failing with [`CoreError::NotSignedIn`] if
/// another account (or none) is signed in or the session changes mid-refresh.
pub(crate) fn user_bearer_for(expected_user: &str) -> Result<String> {
    fetch_user_access_token(&USER_TOKEN, crate::auth::tokens(), Some(expected_user), |refresh| exchange_token(&refresh_grant(refresh)))?
        .ok_or(CoreError::NotSignedIn)
}

fn cached_user_token_in(cache: &UserTokenCache, store: &dyn crate::auth::TokenStore, expected_user: &str) -> Option<String> {
    let creds = store.credentials()?;
    if creds.user_id != expected_user {
        return None;
    }
    cache.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cached.valid_for(&creds)
}

/// The user access token for `expected_user` if one is cached and valid; never a network call.
pub(crate) fn cached_user_token_for(expected_user: &str) -> Option<String> {
    cached_user_token_in(&USER_TOKEN, crate::auth::tokens(), expected_user)
}

/// JSON:API call to openapi.tidal.com (`path` starts with `/v2/`) with the
/// user's token. `Value::Null` for an empty answer.
pub(crate) fn openapi_call(method: Method, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
    openapi_path(path)?;
    // One token for the whole request: the account cannot change under it.
    openapi_call_with(&user_bearer()?, method, path, body)
}

/// [`openapi_call`] with a token the caller took (and checked) itself.
pub(crate) fn openapi_call_with(token: &str, method: Method, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
    openapi_call_in(token, &country_code(), method, path, body)
}

fn openapi_call_in(token: &str, country: &str, method: Method, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
    openapi_path(path)?;
    let label = method.to_string();
    let sep = if path.contains('?') { '&' } else { '?' };
    let rb = authed(method, &format!("{path}{sep}countryCode={country}"), token);
    jsonapi(rb, &label, path, body)
}

/// [`openapi_call`] with a token taken earlier, for work that outlives the
/// credentials (detaching after a sign-out).
pub(crate) fn openapi_call_as(token: &str, method: Method, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
    openapi_path(path)?;
    let label = method.to_string();
    jsonapi(authed(method, path, token), &label, path, body)
}

fn authed(method: Method, path: &str, token: &str) -> RequestBuilder {
    http().request(method, openapi(path)).bearer_auth(token).header("x-tidal-token", client_id()).header("x-tidal-client-version", CLIENT_VERSION)
}

/// The user token goes to the `OpenAPI` host only.
fn openapi_path(path: &str) -> Result<()> {
    if !path.starts_with("/v2/") {
        bail!("not an OpenAPI path: {path}");
    }
    Ok(())
}

fn jsonapi(rb: RequestBuilder, label: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
    let mut rb = rb.header("Accept", "application/vnd.api+json");
    if let Some(b) = body {
        rb = rb.header("Content-Type", "application/vnd.api+json").body(b.to_string());
    }
    let resp = send(rb)?;
    let status = resp.status();
    let bytes = resp.bytes()?;
    if !status.is_success() {
        let detail = String::from_utf8_lossy(&bytes);
        bail_http!(status.as_u16(), "{label} {path}: {status}: {}", detail.chars().take(300).collect::<String>());
    }
    if bytes.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    serde_json::from_slice(&bytes).with_context(|| format!("decoding {path}"))
}

fn include_q(include: &[&str]) -> Vec<(&'static str, String)> {
    if include.is_empty() {
        vec![]
    } else {
        vec![("include", include.join(","))]
    }
}

fn openapi(path: &str) -> String {
    format!("{}{}", crate::config::get().openapi_base_url(), path)
}

// ---------------- OpenAPI v2 ----------------

pub fn album(id: &str, include: &[&str]) -> Result<openapi::Album> {
    get_openapi_json(&openapi(&format!("/v2/albums/{id}")), &include_q(include))
}
pub fn artist(id: &str, include: &[&str]) -> Result<openapi::Artist> {
    get_openapi_json(&openapi(&format!("/v2/artists/{id}")), &include_q(include))
}
pub fn playlist(id: &str, include: &[&str]) -> Result<openapi::Playlist> {
    get_openapi_json(&openapi(&format!("/v2/playlists/{id}")), &include_q(include))
}
pub fn track(id: &str, include: &[&str]) -> Result<openapi::Track> {
    get_openapi_json(&openapi(&format!("/v2/tracks/{id}")), &include_q(include))
}

/// Most ids TIDAL takes in one [`tracks`] request.
pub const TRACKS_PER_REQUEST: usize = 20;

/// Up to [`TRACKS_PER_REQUEST`] tracks in one request. TIDAL answers in its own order, names a repeated id once and
/// leaves out the ids it does not have.
pub fn tracks(ids: &[String], include: &[&str]) -> Result<openapi::Response<Vec<openapi::TrackData>>> {
    let mut q = vec![("filter[id]", ids.join(","))];
    q.extend(include_q(include));
    get_openapi_json(&openapi("/v2/tracks"), &q)
}

/// GET of a paginated relationship (`.../relationships/<x>`).
pub fn relationship(path: &str, cursor: &str, include: &[&str]) -> Result<openapi::Relationships> {
    get_openapi_json(&openapi(path), &relationship_q(cursor, include))
}

fn relationship_q(cursor: &str, include: &[&str]) -> Vec<(&'static str, String)> {
    let mut q = Vec::new();
    if !cursor.is_empty() {
        q.push(("page[cursor]", cursor.to_string()));
    }
    q.extend(include_q(include));
    q
}

pub fn album_items(id: &str, cursor: &str, include: &[&str]) -> Result<openapi::Relationships> {
    relationship(&format!("/v2/albums/{id}/relationships/items"), cursor, include)
}
/// `None` is the playlist's own order.
pub fn playlist_items(id: &str, order: Option<Order<TrackSort>>, cursor: &str, include: &[&str]) -> Result<openapi::Relationships> {
    let mut q = relationship_q(cursor, include);
    q.extend(order.map(|o| ("sort", o.to_string())));
    get_openapi_json(&openapi(&format!("/v2/playlists/{id}/relationships/items")), &q)
}
pub fn track_radio(id: &str, cursor: &str, include: &[&str]) -> Result<openapi::Relationships> {
    relationship(&format!("/v2/tracks/{id}/relationships/radio"), cursor, include)
}
/// A page of the collection that `K` sorts.
pub fn user_collection_items<K: CollectionKey>(user_id: &str, order: Order<K>, cursor: &str, include: &[&str]) -> Result<openapi::Relationships> {
    let mut q = vec![("sort", order.to_string())];
    q.extend(relationship_q(cursor, include));
    get_openapi_json(&openapi(&format!("/v2/userCollection{}/{user_id}/relationships/items", K::COLLECTION)), &q)
}

fn search_json<T: DeserializeOwned>(path: &str, query: &[(&str, String)], operation: &str) -> Result<T> {
    let resp = send(request(Method::GET, &openapi(path), query)?)?;
    if resp.status() == StatusCode::BAD_REQUEST {
        log::error!("TIDAL search {operation} failed: HTTP 400");
    }
    decode_openapi_json(resp, operation)
}

pub fn search(query: &str, include: &[&str]) -> Result<openapi::SearchResultSingle> {
    let mut q = vec![("filter[query]", query.to_string())];
    q.extend(include_q(include));
    // The endpoint returns `data` as an array (Go: Response[[]SearchResultData]); use its first entry.
    let r: openapi::SearchResult = search_json("/v2/searchResults", &q, "lookup")?;
    Ok(openapi::first_search_result(r))
}

/// Fetches a page using the opaque resource ID returned by [`search`], not the search text.
pub(crate) fn search_relationship(result_id: &str, kind: &str, cursor: &str, include: &[&str]) -> Result<openapi::Relationships> {
    let path = format!("/v2/searchResults/{}/relationships/{kind}", urlencoding::encode(result_id));
    search_json(&path, &relationship_q(cursor, include), kind)
}

/// Query for `GET /v2/trackManifests/{id}`.
pub fn manifest_query(formats: &[&str], manifest_type: &str) -> Vec<(&'static str, String)> {
    vec![
        ("adaptive", "false".into()),
        ("formats", formats.join(",")),
        ("manifestType", manifest_type.into()),
        ("uriScheme", "HTTPS".into()),
        ("usage", "PLAYBACK".into()),
    ]
}

/// MPEG-DASH manifest (desktop, `GStreamer`).
pub fn track_manifest(id: &str, formats: &[&str]) -> Result<openapi::TrackManifest> {
    get_openapi_json(&openapi(&format!("/v2/trackManifests/{id}")), &manifest_query(formats, openapi::MANIFEST_TYPE_MPEG_DASH))
}

/// HLS manifest: `attributes.uri` is a master playlist with unencrypted fMP4
/// segments, playable by `AVPlayer` for AAC, FLAC, `FLAC_HIRES` and Dolby Atmos (`EAC3_JOC`).
pub fn track_manifest_hls(id: &str, formats: &[&str]) -> Result<openapi::TrackManifest> {
    get_openapi_json(&openapi(&format!("/v2/trackManifests/{id}")), &manifest_query(formats, openapi::MANIFEST_TYPE_HLS))
}

// ---------------- v1 ----------------

pub fn page_v1(path: &str) -> Result<legacy::Page> {
    get_json(&format!("/v1/pages/{path}"), &[])
}

/// Logged-in user's profile picture: an image id or a full URL. Tries the
/// social profile (`/v2/profiles/{id}`) first, then legacy `GET /v1/users/{id}`.
pub fn user_picture(user_id: &str) -> Result<Option<String>> {
    if let Some(p) = get_json::<serde_json::Value>(&format!("/v2/profiles/{user_id}"), &[]).ok().as_ref().and_then(user_picture_from) {
        return Ok(Some(p));
    }
    let v: serde_json::Value = get_json(&format!("/v1/users/{user_id}"), &[])?;
    Ok(user_picture_from(&v))
}

/// Finds a picture id/URL under `picture`/`profilePicture`/`image` (string or object with `url`/`id`).
pub fn user_picture_from(v: &serde_json::Value) -> Option<String> {
    for key in ["picture", "profilePicture", "image", "imageId"] {
        match v.get(key) {
            Some(serde_json::Value::String(s)) if !s.is_empty() => return Some(s.clone()),
            Some(o @ serde_json::Value::Object(_)) => {
                for k in ["url", "id", "uuid"] {
                    if let Some(s) = o.get(k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                        return Some(s.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    v.get("data").and_then(user_picture_from)
}

/// Largest file TIDAL takes for an artwork.
const MAX_ARTWORK_BYTES: usize = 20_000_000;

/// Where TIDAL wants the bytes of a new artwork: a signed URL on another host.
#[derive(Debug, PartialEq, Eq)]
struct UploadLink {
    href: String,
    method: Method,
    headers: Vec<(String, String)>,
}

#[derive(Debug, PartialEq, Eq)]
enum ArtworkStatus {
    Pending,
    /// Processed; `picture` is the file nearest the size the apps show, once TIDAL lists files.
    Ready { picture: Option<String> },
    Failed(String),
}

fn create_artwork_body(md5_hex: &str, size: usize) -> serde_json::Value {
    serde_json::json!({ "data": { "type": "artworks", "attributes": { "mediaType": "IMAGE", "sourceFile": { "md5Hash": md5_hex, "size": size } } } })
}

fn profile_art_body(artwork_id: &str) -> serde_json::Value {
    serde_json::json!({ "data": [{ "type": "artworks", "id": artwork_id }] })
}

/// The new artwork's id and upload link from the `POST /v2/artworks` answer.
fn upload_link_from(created: &serde_json::Value) -> Result<(String, UploadLink)> {
    let link = &created["data"]["attributes"]["sourceFile"]["uploadLink"];
    let (Some(id), Some(href)) = (created["data"]["id"].as_str(), link["href"].as_str()) else {
        return Err(CoreError::Decode("TIDAL returned no upload link for the picture".into()));
    };
    let headers = link["meta"]["headers"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect();
    let method = Method::from_bytes(link["meta"]["method"].as_str().unwrap_or("PUT").as_bytes()).map_err(|e| CoreError::Decode(format!("upload method: {e}")))?;
    Ok((id.to_owned(), UploadLink { href: href.to_owned(), method, headers }))
}

/// Reads a `GET /v2/artworks/{id}` answer.
fn artwork_status(doc: &serde_json::Value) -> ArtworkStatus {
    let attributes = &doc["data"]["attributes"];
    match attributes["sourceFile"]["status"]["technicalFileStatus"].as_str() {
        Some("OK") => {
            let files = attributes["files"].as_array().into_iter().flatten();
            let nearest = files.filter_map(|f| Some((f["href"].as_str()?, f["meta"]["width"].as_u64()?))).min_by_key(|(_, w)| w.abs_diff(320));
            ArtworkStatus::Ready { picture: nearest.map(|(href, _)| href.to_owned()) }
        }
        Some("UPLOAD_REQUESTED" | "PROCESSING") | None => ArtworkStatus::Pending,
        Some(other) => ArtworkStatus::Failed(format!("TIDAL could not process the picture ({other})")),
    }
}

fn upload_artwork(link: &UploadLink, jpeg: &[u8], md5_base64: &str) -> Result<()> {
    // A signed URL on another host: never send it TIDAL's token.
    let mut rb = http().request(link.method.clone(), &link.href).body(jpeg.to_vec());
    let has = |name: &str| link.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
    if !has("Content-Type") {
        rb = rb.header("Content-Type", "image/jpeg");
    }
    if !has("Content-MD5") {
        rb = rb.header("Content-MD5", md5_base64);
    }
    for (k, v) in &link.headers {
        rb = rb.header(k, v);
    }
    // Not `send`: a 401 from this host says nothing about TIDAL's tokens.
    let resp = crate::diag::net::send(rb)?;
    if !resp.status().is_success() {
        bail_http!(resp.status().as_u16(), "uploading the picture: {}", resp.status());
    }
    Ok(())
}

fn wait_for_artwork(account: &Account, artwork_id: &str) -> Result<Option<String>> {
    const POLLS: usize = 20;
    const FILE_POLLS: usize = 3;
    let mut file_polls = 0;
    for _ in 0..POLLS {
        match artwork_status(&account.openapi_call(&Method::GET, &format!("/v2/artworks/{artwork_id}"), None)?) {
            ArtworkStatus::Ready { picture: Some(p) } => return Ok(Some(p)),
            ArtworkStatus::Ready { picture: None } if file_polls == FILE_POLLS => return Ok(None),
            ArtworkStatus::Ready { picture: None } => file_polls += 1,
            ArtworkStatus::Pending => {}
            ArtworkStatus::Failed(m) => return Err(CoreError::Other(m)),
        }
        std::thread::sleep(Duration::from_millis(800));
    }
    if file_polls > 0 {
        return Ok(None);
    }
    bail!("TIDAL is still processing the picture. Try again in a minute.")
}

/// Makes `jpeg` the signed-in user's profile picture and returns the URL of the processed
/// picture, which the apps show at once because TIDAL's profile answer lags behind.
pub fn set_profile_picture(jpeg: &[u8]) -> Result<Option<String>> {
    use md5::{Digest, Md5};
    if jpeg.is_empty() || jpeg.len() > MAX_ARTWORK_BYTES {
        bail!("Pick a picture smaller than 20 MB.");
    }
    let account = account()?;
    // A TIDAL profile is an artist: the picture belongs to that artist. 403/404: no profile.
    let profile = match account.get_json(&format!("/v2/profiles/{}", account.user_id), &[]) {
        Err(CoreError::Http { status: 403 | 404, .. }) => serde_json::Value::Null,
        profile => profile?,
    };
    let Some(artist_id) = profile["artistId"].as_u64().filter(|&id| id != 0) else {
        bail!("Set up your profile in the TIDAL app first, then change its picture here.");
    };
    let md5 = Md5::digest(jpeg);
    let created = account.openapi_call(&Method::POST, "/v2/artworks", Some(&create_artwork_body(&crate::scrobbling::hex(&md5), jpeg.len())))?;
    let (artwork_id, link) = upload_link_from(&created)?;
    upload_artwork(&link, jpeg, &base64::engine::general_purpose::STANDARD.encode(md5))?;
    let picture = wait_for_artwork(&account, &artwork_id)?;
    account.openapi_call(&Method::PATCH, &format!("/v2/artists/{artist_id}/relationships/profileArt"), Some(&profile_art_body(&artwork_id)))?;
    Ok(picture)
}

/// Returns (list, etag) or None when not modified.
pub fn favourite_ids(user_id: &str, if_none_match: &str) -> Result<Option<(legacy::FavouritesIdLists, String)>> {
    let mut rb = request(Method::GET, &format!("/v1/users/{user_id}/favorites/ids"), &[])?;
    if !if_none_match.is_empty() {
        rb = rb.header("If-None-Match", if_none_match);
    }
    let resp = send(rb)?;
    if resp.status() == StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    if resp.status() != StatusCode::OK {
        return Err(read_http_error(resp));
    }
    let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    Ok(Some((serde_json::from_slice(&resp.bytes()?)?, etag)))
}

/// kind: tracks | albums | playlists | artists
/// Drops cached lists that a favourites change affects.
fn invalidate_favourites(kind: &str) {
    if kind == "tracks" {
        crate::cache::invalidate(crate::cache::FAVOURITE_TRACKS);
    }
}

pub fn favourite_add(account: &Account, kind: &str, id: &str) -> Result<()> {
    invalidate_favourites(kind);
    let field = match kind {
        "tracks" => "trackIds",
        "albums" => "albumIds",
        "playlists" => "uuids",
        _ => "artistIds",
    };
    let resp = account.send(&Method::POST, &format!("/v1/users/{}/favorites/{kind}", account.user_id), &[], |rb| rb.form(&[(field, id), ("onArtifactNotFound", "FAIL")]))?;
    let status = resp.status();
    if status != StatusCode::OK {
        let t = resp.text().unwrap_or_default();
        bail_http!(status.as_u16(), "error while adding {} to favourites: {t}", kind.trim_end_matches('s'));
    }
    Ok(())
}

pub fn favourite_remove(user_id: &str, kind: &str, id: &str) -> Result<()> {
    invalidate_favourites(kind);
    let resp = send(request(Method::DELETE, &format!("/v1/users/{user_id}/favorites/{kind}/{id}"), &[])?)?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "error while removing from favourites: {}", resp.status());
    }
    Ok(())
}

/// A playlist the signed-in user can edit: one it owns or collaborates on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnPlaylist {
    pub id: String,
    pub name: String,
    pub number_of_items: i64,
    /// False for a playlist the user joined: it is someone else's, though the user may edit it.
    pub owned: bool,
}

/// A page of items and the cursor of the next one.
pub type CursorPage<T> = (Vec<T>, Option<String>);

/// Every item of a cursor-paginated list; `page` fetches the page at a cursor (`None` first).
pub fn all_pages<T>(mut page: impl FnMut(Option<String>) -> Result<CursorPage<T>>) -> Result<Vec<T>> {
    const MAX_PAGES: usize = 1000;
    let mut out = Vec::new();
    let mut cursor = None;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..MAX_PAGES {
        let (items, next) = page(cursor.take())?;
        out.extend(items);
        match next {
            Some(c) if seen.insert(c.clone()) => cursor = Some(c),
            Some(_) => bail!("pagination returned a repeated cursor"),
            None => return Ok(out),
        }
    }
    bail!("pagination exceeded {MAX_PAGES} pages")
}

fn cursor_query(cursor: Option<String>) -> Vec<(&'static str, String)> {
    cursor.map(|c| ("page[cursor]", c)).into_iter().collect()
}

fn next_cursor<D>(r: &openapi::Response<D>) -> Option<String> {
    r.links.meta.as_ref().and_then(|m| m.next_cursor.clone()).filter(|c| !c.is_empty())
}

/// Turns a `GET /v2/playlists?filter[owners.id]=me` page into playlists plus the next cursor.
pub fn parse_own_playlists(bytes: &[u8]) -> Result<CursorPage<openapi::PlaylistData>> {
    let r: openapi::Response<Vec<openapi::PlaylistData>> = serde_json::from_slice(bytes).context("decoding playlists")?;
    let next = next_cursor(&r);
    Ok((r.data.into_iter().filter(|p| p.type_ == "playlists" && !p.id.is_empty()).collect(), next))
}

fn playlists_page(account: &Account, filter: &'static str, cursor: Option<String>) -> Result<CursorPage<openapi::PlaylistData>> {
    let mut q = vec![(filter, "me".to_owned())];
    q.extend(cursor_query(cursor));
    let resp = account.send(&Method::GET, &openapi("/v2/playlists"), &q, |rb| rb)?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "unexpected status code: {}", resp.status().as_u16());
    }
    parse_own_playlists(&resp.bytes()?)
}

/// One page of the playlists the account owns (read-only).
pub fn owned_playlists_page(account: &Account, cursor: Option<String>) -> Result<CursorPage<openapi::PlaylistData>> {
    playlists_page(account, "filter[owners.id]", cursor)
}

/// One page of the playlists the account collaborates on, the ones it joined by invite.
pub fn collaborator_playlists_page(account: &Account, cursor: Option<String>) -> Result<CursorPage<openapi::PlaylistData>> {
    playlists_page(account, "filter[collaborators.id]", cursor)
}

/// The owned playlists, then the joined ones the owned list does not repeat.
fn editable_playlists(owned: Vec<openapi::PlaylistData>, joined: Vec<openapi::PlaylistData>) -> Vec<OwnPlaylist> {
    let mut seen = std::collections::HashSet::new();
    owned
        .into_iter()
        .map(|p| (p, true))
        .chain(joined.into_iter().map(|p| (p, false)))
        .filter(|(p, _)| seen.insert(p.id.clone()))
        .map(|(p, owned)| OwnPlaylist { id: p.id, name: p.attributes.name, number_of_items: p.attributes.number_of_items, owned })
        .collect()
}

/// Lists the playlists the signed-in user can edit: the ones it owns, then the ones it collaborates on.
pub fn own_playlists() -> Result<Vec<OwnPlaylist>> {
    let account = account()?;
    let owned = all_pages(|cursor| owned_playlists_page(&account, cursor))?;
    // No owned-only fallback: the apps cache only a complete list, and retry after a failure.
    let joined = all_pages(|cursor| collaborator_playlists_page(&account, cursor))?;
    Ok(editable_playlists(owned, joined))
}

/// One page of the IDs of the tracks in a playlist, in playlist order; videos are left out.
pub fn playlist_track_ids_page(account: &Account, playlist_id: &str, cursor: Option<String>) -> Result<CursorPage<String>> {
    let r: openapi::Relationships = account.get_openapi_json(&openapi(&format!("/v2/playlists/{playlist_id}/relationships/items")), &cursor_query(cursor))?;
    let next = next_cursor(&r);
    Ok((r.data.into_iter().filter(|item| item.type_ == "tracks").map(|item| item.id).collect(), next))
}

/// A v1 favourite and when it was added (UTC, so its text sorts by time).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Favourited {
    pub created: String,
    pub item: serde_json::Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FavouritesPage {
    pub items: Vec<Favourited>,
    pub total_number_of_items: usize,
}

/// Most favourites one [`favourites_page`] returns.
pub const FAVOURITES_PER_PAGE: usize = 100;

/// The account's favourites of `kind` (tracks | albums | playlists | artists) from `offset`.
pub fn favourites_page(account: &Account, kind: &str, offset: usize) -> Result<FavouritesPage> {
    let query = [("limit", FAVOURITES_PER_PAGE.to_string()), ("offset", offset.to_string())];
    account.get_json(&format!("/v1/users/{}/favorites/{kind}", account.user_id), &query)
}

/// JSON:API body for adding tracks to a playlist.
pub fn add_items_body(track_ids: &[&str]) -> serde_json::Value {
    serde_json::json!({ "data": track_ids.iter().map(|id| serde_json::json!({ "type": "tracks", "id": id })).collect::<Vec<_>>() })
}

/// Appends a track to one of the user's playlists.
pub fn playlist_add_track(playlist_id: &str, track_id: &str) -> Result<()> {
    let resp = send(
        request(Method::POST, &openapi(&format!("/v2/playlists/{playlist_id}/relationships/items")), &[])?
            .header("Content-Type", "application/vnd.api+json")
            .body(add_items_body(&[track_id]).to_string()),
    )?;
    crate::cache::invalidate(&crate::cache::playlist_key(playlist_id));
    if !resp.status().is_success() {
        bail_http!(resp.status().as_u16(), "error while adding track to playlist: {}", resp.status().as_u16());
    }
    Ok(())
}

/// An account a run reads from or writes to, held so that every request of the run reaches
/// it even if the user signs out or switches account meanwhile.
pub struct Account {
    refresh_token: String,
    // A run can outlast an access token, so the account renews its own.
    token: TokenCache,
    user_id: String,
    country: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account").field("user_id", &self.user_id).field("country", &self.country).finish_non_exhaustive()
    }
}

impl Account {
    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    /// A refused refresh is the account's, not an item's: the transfer must stop, not count refusals.
    /// Not `NotSignedIn`, which the apps read as the app's own account signing out.
    fn bearer(&self) -> Result<String> {
        fetch_access_token(&self.token, &refresh_grant(&self.refresh_token)).map_err(|e| match e {
            CoreError::Http { status, .. } if (400..500).contains(&status) && status != 429 => {
                CoreError::Other("TIDAL ended the sign-in of an account during the transfer. Run the transfer again to add the rest.".into())
            }
            e => e,
        })
    }

    /// Runs `call` with the account's access token, and once more with a new one when TIDAL
    /// answers 401: a token can expire between the check of its expiry and the request.
    fn with_token<T>(&self, call: impl Fn(&str) -> Result<T>) -> Result<T> {
        match call(&self.bearer()?) {
            Err(CoreError::Http { status: 401, .. }) => {
                self.token.reset();
                call(&self.bearer()?)
            }
            result => result,
        }
    }

    /// A request to `path` on the v1 host, or to a full URL, for this account in its country.
    fn send(&self, method: &Method, path: &str, query: &[(&str, String)], build: impl Fn(RequestBuilder) -> RequestBuilder) -> Result<Response> {
        let url = api_url(path, query, &self.country)?;
        self.with_token(|token| {
            let resp = send(build(with_client_headers(http().request(method.clone(), url.clone()), Some(token))))?;
            if resp.status() == StatusCode::UNAUTHORIZED {
                return Err(read_http_error(resp));
            }
            Ok(resp)
        })
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        decode_json(self.send(&Method::GET, path, query, |rb| rb)?, path)
    }

    fn get_openapi_json<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        decode_openapi_json(self.send(&Method::GET, path, query, |rb| rb)?, path)
    }

    /// Like [`openapi_call`], for this account in its country.
    pub(crate) fn openapi_call(&self, method: &Method, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
        self.with_token(|token| openapi_call_in(token, &self.country, method.clone(), path, body))
    }
}

fn refresh_grant(refresh_token: &str) -> [(&'static str, &str); 4] {
    [("client_id", client_id()), ("client_secret", client_secret()), ("grant_type", "refresh_token"), ("refresh_token", refresh_token)]
}

/// The account signed in now.
pub fn account() -> Result<Account> {
    let creds = crate::auth::tokens().credentials().ok_or(CoreError::NotSignedIn)?;
    match user_bearer_for(&creds.user_id) {
        Ok(_) => {}
        Err(CoreError::NotSignedIn) if crate::auth::tokens().has_refresh_token() => {
            return Err(CoreError::Other("The signed-in account changed. Try again.".into()));
        }
        Err(e) => return Err(e),
    }
    let token = {
        let s = USER_TOKEN.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.cached.clone_for(&creds)
    };
    let country = country_code();
    // The token request can outlast a sign-out or an account switch, and its token would
    // then belong to another user than `user_id`.
    if crate::auth::tokens().credentials().as_ref() != Some(&creds) {
        return Err(CoreError::Other("The signed-in account changed. Try again.".into()));
    }
    Ok(Account { refresh_token: creds.refresh_token, token: TokenCache::new(token), user_id: creds.user_id, country })
}

/// Another TIDAL account, signed in with its refresh token for this run only: neither
/// the token nor its access token is stored.
pub fn linked_account(refresh_token: &str) -> Result<Account> {
    let account = Account { refresh_token: refresh_token.to_owned(), token: TokenCache::default(), user_id: String::new(), country: String::new() };
    let session = account.with_token(session)?;
    if session.user_id == 0 {
        return Err(CoreError::Decode("TIDAL returned no user for the other account".into()));
    }
    Ok(Account { user_id: session.user_id.to_string(), country: session.country_code, ..account })
}

/// Most tracks TIDAL takes in one [`playlist_add_tracks`] request.
pub const PLAYLIST_TRACKS_PER_REQUEST: usize = 50;

/// Appends up to [`PLAYLIST_TRACKS_PER_REQUEST`] tracks, in order, to one of the account's
/// playlists, including those it already has.
pub fn playlist_add_tracks(account: &Account, playlist_id: &str, track_ids: &[&str]) -> Result<()> {
    let mut body = add_items_body(track_ids);
    body["meta"] = serde_json::json!({ "onDuplicates": "ADD" });
    let added = account.openapi_call(&Method::POST, &format!("/v2/playlists/{playlist_id}/relationships/items"), Some(&body));
    crate::cache::invalidate(&crate::cache::playlist_key(playlist_id));
    added.map(drop)
}

/// JSON:API body for creating a private playlist.
pub fn create_playlist_body(name: &str, description: &str) -> serde_json::Value {
    serde_json::json!({ "data": { "type": "playlists", "attributes": { "name": name, "description": description, "accessType": "UNLISTED" } } })
}

/// Creates an empty private playlist owned by the account and returns its ID.
pub fn playlist_create(account: &Account, name: &str, description: &str) -> Result<String> {
    let created = account.openapi_call(&Method::POST, "/v2/playlists", Some(&create_playlist_body(name, description)))?;
    match created["data"]["id"].as_str() {
        Some(id) if !id.is_empty() => Ok(id.to_owned()),
        _ => Err(CoreError::Decode("TIDAL returned no ID for the new playlist".into())),
    }
}

/// Most ISRCs TIDAL takes in one [`tracks_by_isrc`] request.
pub const ISRCS_PER_REQUEST: usize = 20;

/// Catalogue tracks with any of up to [`ISRCS_PER_REQUEST`] ISRCs; an unknown ISRC has none.
///
/// TIDAL answers several ISRCs with one track each on a single page, and one ISRC with
/// every track that has it, in pages.
pub fn tracks_by_isrc(isrcs: &[&str]) -> Result<Vec<openapi::TrackData>> {
    const MAX_PAGES: usize = 3;
    let mut out = Vec::new();
    let mut cursor = String::new();
    for _ in 0..MAX_PAGES {
        let mut q = vec![("filter[isrc]", isrcs.join(","))];
        if !cursor.is_empty() {
            q.push(("page[cursor]", cursor));
        }
        let page: openapi::Response<Vec<openapi::TrackData>> = get_openapi_json(&openapi("/v2/tracks"), &q)?;
        out.extend(page.data);
        match page.links.meta.and_then(|m| m.next_cursor).filter(|c| !c.is_empty()) {
            Some(next) => cursor = next,
            None => break,
        }
    }
    Ok(out)
}

/// JSON:API identifier of one occurrence of a track in a playlist, which can hold the track twice.
pub(crate) fn playlist_item(track_id: &str, item_id: &str) -> Result<serde_json::Value> {
    if item_id.is_empty() {
        bail!("missing playlist item ID");
    }
    Ok(serde_json::json!({ "type": "tracks", "id": track_id, "meta": { "itemId": item_id } }))
}

/// Removes a track occurrence identified by the playlist relationship's `meta.itemId`.
pub fn playlist_remove_item(playlist_id: &str, track_id: &str, item_id: &str) -> Result<()> {
    let body = serde_json::json!({ "data": [playlist_item(track_id, item_id)?] });
    let resp = send(
        request(Method::DELETE, &openapi(&format!("/v2/playlists/{playlist_id}/relationships/items")), &[])?
            .header("Content-Type", "application/vnd.api+json")
            .body(body.to_string()),
    )?;
    crate::cache::invalidate(&crate::cache::playlist_key(playlist_id));
    if !resp.status().is_success() {
        bail_http!(resp.status().as_u16(), "error while removing track from playlist: {}", resp.status().as_u16());
    }
    Ok(())
}

#[cfg(test)]
mod playlist_tests {
    use super::*;

    #[test]
    fn reads_user_picture() {
        assert_eq!(user_picture_from(&serde_json::json!({"id":1,"picture":"ab-cd"})).as_deref(), Some("ab-cd"));
        assert_eq!(user_picture_from(&serde_json::json!({"id":1,"picture":null})), None);
    }

    #[test]
    fn profile_picture_request_bodies() {
        assert_eq!(create_artwork_body("ab12", 7).to_string(), r#"{"data":{"attributes":{"mediaType":"IMAGE","sourceFile":{"md5Hash":"ab12","size":7}},"type":"artworks"}}"#);
        assert_eq!(profile_art_body("9").to_string(), r#"{"data":[{"id":"9","type":"artworks"}]}"#);
    }

    #[test]
    fn reads_upload_link() {
        let created = |link: serde_json::Value| serde_json::json!({"data":{"id":"9","attributes":{"sourceFile":{"uploadLink":link}}}});
        let with_meta = created(serde_json::json!({"href":"https://up/x","meta":{"method":"POST","headers":{"x-amz-acl":"private"}}}));
        assert_eq!(upload_link_from(&with_meta).unwrap(), ("9".into(), UploadLink { href: "https://up/x".into(), method: Method::POST, headers: vec![("x-amz-acl".into(), "private".into())] }));
        let bare = created(serde_json::json!({"href":"https://up/x"}));
        assert_eq!(upload_link_from(&bare).unwrap().1, UploadLink { href: "https://up/x".into(), method: Method::PUT, headers: vec![] });
        assert!(upload_link_from(&serde_json::json!({"data":{"id":"9"}})).is_err());
    }

    #[test]
    fn reads_artwork_status() {
        let doc = |status: &str, files: serde_json::Value| serde_json::json!({"data":{"attributes":{"sourceFile":{"status":{"technicalFileStatus":status}},"files":files}}});
        assert_eq!(artwork_status(&doc("PROCESSING", serde_json::json!([]))), ArtworkStatus::Pending);
        assert_eq!(artwork_status(&serde_json::json!({"data":{"attributes":{}}})), ArtworkStatus::Pending);
        let files = serde_json::json!([{"href":"a","meta":{"width":1080,"height":1080}},{"href":"b","meta":{"width":320,"height":320}},{"href":"c","meta":{"width":160,"height":160}}]);
        assert_eq!(artwork_status(&doc("OK", files)), ArtworkStatus::Ready { picture: Some("b".into()) });
        assert_eq!(artwork_status(&doc("OK", serde_json::json!([]))), ArtworkStatus::Ready { picture: None });
        assert_eq!(artwork_status(&doc("FAILED", serde_json::json!([]))), ArtworkStatus::Failed("TIDAL could not process the picture (FAILED)".into()));
    }

    #[test]
    fn parses_owned_playlists_and_cursor() {
        let json = br#"{"data":[
            {"id":"aaaa-1","type":"playlists","attributes":{"name":"Road trip","numberOfItems":12,"accessType":"PUBLIC","description":null}},
            {"id":"bbbb-2","type":"playlists","attributes":{"name":"Focus","numberOfItems":0}}],
            "links":{"self":"/playlists?filter[owners.id]=me","next":"/playlists?page[cursor]=xyz","meta":{"nextCursor":"xyz"}}}"#;
        let (list, next) = parse_own_playlists(json).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].id.as_str(), list[0].attributes.name.as_str(), list[0].attributes.number_of_items), ("aaaa-1", "Road trip", 12));
        assert_eq!(list[1].attributes.number_of_items, 0);
        assert_eq!(next.as_deref(), Some("xyz"));
    }

    #[test]
    fn last_page_has_no_cursor() {
        let (list, next) = parse_own_playlists(br#"{"data":[],"links":{"self":"/playlists"}}"#).unwrap();
        assert!(list.is_empty());
        assert!(next.is_none());
    }

    #[test]
    fn editable_playlists_list_owned_first_without_repeats() {
        let playlist = |id: &str, name: &str| openapi::PlaylistData { id: id.into(), attributes: openapi::PlaylistAttributes { name: name.into(), ..Default::default() }, ..Default::default() };
        let all = editable_playlists(vec![playlist("a", "Mine"), playlist("b", "Also mine")], vec![playlist("c", "Joined"), playlist("a", "Mine, as collaborator")]);
        assert_eq!(all.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.owned)).collect::<Vec<_>>(), [("a", "Mine", true), ("b", "Also mine", true), ("c", "Joined", false)]);
    }

    #[test]
    fn add_body_is_jsonapi_track_list() {
        assert_eq!(add_items_body(&["123"]).to_string(), r#"{"data":[{"id":"123","type":"tracks"}]}"#);
    }
}

// ---------------- v2 (legacy) ----------------

pub fn artist_page(id: &str) -> Result<legacy::ArtistPage> {
    get_json(&format!("/v2/artist/{id}"), &[])
}

const HOME_FEED_TTL: Duration = Duration::from_secs(60);

type HomeFeedFlight = (u64, String, String, Arc<InFlight<Result<legacy::Page2>>>);

#[derive(Default)]
struct HomeFeedCache {
    cached: Option<(String, String, Instant, legacy::Page2)>,
    in_flight: Option<HomeFeedFlight>,
    epoch: u64,
}

static HOME_FEED: Mutex<HomeFeedCache> = Mutex::new(HomeFeedCache { cached: None, in_flight: None, epoch: 0 });

pub fn clear_home_feed_cache() {
    let mut g = HOME_FEED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    g.epoch = g.epoch.wrapping_add(1);
    g.cached = None;
    g.in_flight = None;
}

pub fn home_feed_static() -> Result<legacy::Page2> {
    struct FlightGuard {
        flight: Arc<InFlight<Result<legacy::Page2>>>,
        finished: bool,
    }
    impl Drop for FlightGuard {
        fn drop(&mut self) {
            if !self.finished {
                let mut g = HOME_FEED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if g.in_flight.as_ref().is_some_and(|(_, _, _, f)| Arc::ptr_eq(f, &self.flight)) {
                    g.in_flight = None;
                }
                drop(g);
                self.flight.finish(Err(CoreError::Other("home feed fetch aborted".into())));
            }
        }
    }

    let user = crate::auth::tokens().user_id();
    let country = country_code();
    let (flight, epoch) = {
        let mut g = HOME_FEED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((u, c, at, page)) = &g.cached
            && *u == user
            && *c == country
            && at.elapsed() < HOME_FEED_TTL
        {
            return Ok(page.clone());
        }
        if let Some((_, u, c, running)) = &g.in_flight
            && *u == user
            && *c == country
        {
            let running = Arc::clone(running);
            drop(g);
            return running.wait();
        }
        let flight = InFlight::new();
        g.in_flight = Some((g.epoch, user.clone(), country.clone(), Arc::clone(&flight)));
        (flight, g.epoch)
    };
    let mut guard = FlightGuard { flight: Arc::clone(&flight), finished: false };
    let res: Result<legacy::Page2> = get_json("/v2/home/feed/static", &[]);
    {
        let mut g = HOME_FEED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.in_flight.as_ref().is_some_and(|(_, _, _, f)| Arc::ptr_eq(f, &flight)) {
            g.in_flight = None;
        }
        if let Ok(page) = &res
            && g.epoch == epoch
        {
            g.cached = Some((user, country, Instant::now(), page.clone()));
        }
    }
    guard.finished = true;
    flight.finish(res.clone());
    res
}

/// Items of a home row's "view all" page (`items` either at the top level or in its first row).
pub fn view_all_items(path: &str, offset: usize, limit: usize) -> Result<Vec<legacy::Item2>> {
    let path = if path.starts_with("http") || path.starts_with('/') { path.to_string() } else { format!("/v2/{path}") };
    let v: serde_json::Value = get_json(&path, &[("offset", offset.to_string()), ("limit", limit.to_string())])?;
    let items = v.get("items").cloned().unwrap_or_default();
    let list = match items.as_array().and_then(|a| a.first()) {
        Some(first) if first.get("data").is_none() && first.get("items").is_some() => first["items"].clone(),
        _ => items,
    };
    Ok(serde_json::from_value(list).unwrap_or_default())
}

pub fn feed_activities(user_id: &str) -> Result<Vec<legacy::Activity>> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct R {
        activities: Option<Vec<legacy::Activity>>,
    }
    let r: R = get_json("/v2/feed/activities", &[("userId", user_id.into())])?;
    Ok(r.activities.unwrap_or_default())
}

pub fn feed_seen(user_id: &str) -> Result<()> {
    let resp = send(request(Method::PUT, "/v2/feed/activities/seen", &[("userId", user_id.into())])?)?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "unexpected status code: {}", resp.status().as_u16());
    }
    Ok(())
}

pub fn favourite_mix_add(id: &str) -> Result<()> {
    let resp = send(request(Method::PUT, "/v2/favorites/mixes/add", &[])?.form(&[("mixIds", id), ("onArtifactNotFound", "FAIL")]))?;
    if resp.status() != StatusCode::OK {
        bail!("error while adding mix to favourites: {}", resp.text().unwrap_or_default());
    }
    Ok(())
}

pub fn favourite_mix_remove(id: &str) -> Result<()> {
    let resp = send(request(Method::PUT, "/v2/favorites/mixes/remove", &[("mixIds", id.into())])?)?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "error while removing mix from favourites: {}", resp.status());
    }
    Ok(())
}

pub fn favourite_mix_ids(cursor: &str, if_none_match: &str) -> Result<(legacy::FavouritesIds, String)> {
    let mut q = vec![("limit", "50".to_string())];
    if !cursor.is_empty() {
        q.push(("cursor", cursor.into()));
    }
    let mut rb = request(Method::GET, "/v2/favorites/mixes/ids", &q)?;
    if !if_none_match.is_empty() {
        rb = rb.header("If-None-Match", if_none_match);
    }
    let resp = send(rb)?;
    if resp.status() != StatusCode::OK {
        bail!("error while retrieving favourite mix IDs: {}", resp.text().unwrap_or_default());
    }
    let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    Ok((openapi::from_slice_lenient(&resp.bytes()?)?, etag))
}

pub use super::device_link::{
    DeviceLinkingChallenge, TokenResponse, TokenUser, poll_device_linking_status, request_device_linking_challenge,
};

#[cfg(test)]
mod tests {
    #[test]
    fn patiently_sends_nothing_after_a_cancel_during_its_pause() {
        let sent = std::cell::Cell::new(0);
        let r: super::Result<()> = super::patiently(&|| sent.get() > 0, || {
            sent.set(sent.get() + 1);
            Err(super::CoreError::http(429u16, "too many"))
        });
        assert!(matches!(r, Err(super::CoreError::Cancelled(_))), "{r:?}");
        assert_eq!(sent.get(), 1);
    }

    #[test]
    fn discover_error_details_include_only_safe_request_metadata() {
        let url = reqwest::Url::parse(
            "https://openapi.tidal.com/v2/userCollectionTracks/private-account/relationships/items?countryCode=ES&page%5Bcursor%5D=opaque&token=secret",
        )
        .unwrap();
        assert_eq!(
            super::discover_request_details(&url).as_deref(),
            Some("GET /v2/userCollectionTracks/{id}/relationships/items countryCode=ES paginated=true"),
        );
        for route in ["artist", "artists"] {
            let url = url.join(&format!("/v2/{route}/private-id?countryCode=ES")).unwrap();
            assert_eq!(
                super::discover_request_details(&url).unwrap(),
                format!("GET /v2/{route}/{{id}} countryCode=ES paginated=false"),
            );
        }
        assert_eq!(super::numeric_error_code(br#"{"subStatus":1001,"userMessage":"private"}"#), Some(1001));
        assert_eq!(super::numeric_error_code(br#"{"errors":[{"code":"123","detail":"private"}]}"#), Some(123));
        assert_eq!(super::numeric_error_code(br#"{"errors":[{"code":"private"}]}"#), None);
    }

    #[test]
    fn client_credentials_decode() {
        assert_eq!(super::client_id().len(), 16);
        assert!(!super::client_secret().is_empty());
    }

    #[test]
    fn unauthorized_response_forgets_the_cached_token() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let _ = sock.read(&mut [0u8; 1024]);
            sock.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("write");
        });
        let _sending = crate::diag::net::SENDING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let far = std::time::Duration::from_secs(3600);
        let creds = super::UserCredentials { user_id: "user-a".into(), refresh_token: "refresh-a".into() };
        super::USER_TOKEN.state.lock().expect("lock").cached = super::CachedUserToken {
            cached: super::CachedToken {
                token: "stale".into(),
                expiry: Some((std::time::Instant::now() + far, std::time::SystemTime::now() + far)),
                generation: 0,
            },
            owner: Some(creds.clone()),
            session_generation: 0,
        };
        assert_eq!(super::USER_TOKEN.state.lock().expect("lock").cached.valid_for(&creds).as_deref(), Some("stale"));
        let resp = super::send(super::http().get(format!("http://{addr}/"))).expect("send");
        assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED);
        let after = super::USER_TOKEN.state.lock().expect("lock");
        assert_eq!(after.cached.valid_for(&creds), None, "a 401 drops the token so the next request refreshes");
        assert_eq!(after.cached.session_generation, 0, "a 401 must not bump session_generation");
    }

    struct MemStore {
        session: std::sync::Mutex<super::UserCredentials>,
        snapshot_reads: std::sync::atomic::AtomicUsize,
    }

    impl MemStore {
        fn new(user: &str, refresh: &str) -> Self {
            Self {
                session: std::sync::Mutex::new(super::UserCredentials { user_id: user.into(), refresh_token: refresh.into() }),
                snapshot_reads: std::sync::atomic::AtomicUsize::new(0),
            }
        }
        fn switch(&self, user: &str, refresh: &str) {
            *self.session.lock().expect("store") = super::UserCredentials { user_id: user.into(), refresh_token: refresh.into() };
        }
    }

    impl crate::auth::TokenStore for MemStore {
        fn has_refresh_token(&self) -> bool {
            panic!("the token cache should read a paired snapshot")
        }
        fn credentials(&self) -> Option<super::UserCredentials> {
            self.snapshot_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let session = self.session.lock().expect("store");
            (!session.refresh_token.is_empty()).then(|| session.clone())
        }
        fn user_id(&self) -> String {
            panic!("the token cache should read a paired snapshot")
        }
    }

    fn access(token: &str) -> super::Result<super::AccessToken> {
        Ok(super::AccessToken { access_token: token.into(), expires_in: 3600, user_id: None, user: None })
    }

    #[test]
    fn generation_bump_rejects_in_flight_token() {
        let cache = super::UserTokenCache::default();
        let store = MemStore::new("user-a", "refresh-a");

        let result = super::fetch_user_access_token(&cache, &store, None, |refresh| {
            assert_eq!(refresh, "refresh-a");
            // Simulate session_changed() / reset_user_token() running while the refresh is in flight.
            cache.reset_session();
            access("stale-token-a")
        });

        assert!(matches!(result, Err(super::CoreError::NotSignedIn)), "expected NotSignedIn, got {result:?}");
        let creds_a = super::UserCredentials { user_id: "user-a".into(), refresh_token: "refresh-a".into() };
        assert_eq!(cache.state.lock().expect("cache").cached.valid_for(&creds_a), None, "stale token must not be cached");
    }

    #[test]
    fn account_switch_between_credential_read_and_cache_lock_cannot_poison_new_account() {
        struct RacingStore<'a> {
            inner: MemStore,
            cache: &'a super::UserTokenCache,
        }

        impl crate::auth::TokenStore for RacingStore<'_> {
            fn has_refresh_token(&self) -> bool {
                self.inner.has_refresh_token()
            }
            fn user_id(&self) -> String {
                self.inner.user_id()
            }
            fn credentials(&self) -> Option<super::UserCredentials> {
                let snapshot = self.inner.credentials();
                self.inner.switch("user-b", "refresh-b");
                self.cache.reset_session();
                snapshot
            }
        }

        let cache = super::UserTokenCache::default();
        let store = RacingStore { inner: MemStore::new("user-a", "refresh-a"), cache: &cache };

        let result = super::fetch_user_access_token(&cache, &store, None, |_| {
            panic!("must not exchange stale refresh token after session generation moved");
        });
        assert!(matches!(result, Err(super::CoreError::NotSignedIn)), "expected NotSignedIn, got {result:?}");

        // User B must obtain its own token and never observe User A's.
        let tok_b = super::fetch_user_access_token(&cache, &store.inner, Some("user-b"), |refresh| {
            assert_eq!(refresh, "refresh-b");
            access("token-b")
        })
        .expect("user b refresh");
        assert_eq!(tok_b.as_deref(), Some("token-b"));
    }

    #[test]
    fn account_switch_during_exchange_without_reset_cannot_poison_new_account() {
        let cache = super::UserTokenCache::default();
        let store = MemStore::new("user-a", "refresh-a");

        let result = super::fetch_user_access_token(&cache, &store, None, |refresh| {
            assert_eq!(refresh, "refresh-a");
            // Store switches A -> B while refresh is in flight, before session_changed() runs.
            store.switch("user-b", "refresh-b");
            access("token-a")
        });
        assert!(matches!(result, Err(super::CoreError::NotSignedIn)), "expected NotSignedIn, got {result:?}");

        let tok_b = super::fetch_user_access_token(&cache, &store, Some("user-b"), |refresh| {
            assert_eq!(refresh, "refresh-b");
            access("token-b")
        })
        .expect("user b refresh");
        assert_eq!(tok_b.as_deref(), Some("token-b"));
    }

    #[test]
    fn store_updated_before_reset_never_reuses_previous_accounts_cached_token() {
        let cache = super::UserTokenCache::default();
        let store = MemStore::new("user-a", "refresh-a");

        let tok_a = super::fetch_user_access_token(&cache, &store, Some("user-a"), |refresh| {
            assert_eq!(refresh, "refresh-a");
            access("token-a")
        })
        .expect("user a refresh");
        assert_eq!(tok_a.as_deref(), Some("token-a"));
        let reads = store.snapshot_reads.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(super::cached_user_token_in(&cache, &store, "user-a").as_deref(), Some("token-a"));
        assert_eq!(store.snapshot_reads.load(std::sync::atomic::Ordering::Relaxed), reads + 1);

        // Store is updated to User B BEFORE reset_user_token() / session_changed() runs.
        store.switch("user-b", "refresh-b");

        assert_eq!(super::cached_user_token_in(&cache, &store, "user-a"), None);
        assert_eq!(super::cached_user_token_in(&cache, &store, "user-b"), None);

        // A worker bound to User A must be rejected without touching the network.
        let bound_a = super::fetch_user_access_token(&cache, &store, Some("user-a"), |_| {
            panic!("bound worker for old account must not exchange credentials");
        });
        assert!(matches!(bound_a, Err(super::CoreError::NotSignedIn)), "expected NotSignedIn, got {bound_a:?}");

        // User B must miss User A's cached token and refresh with refresh-b.
        let tok_b = super::fetch_user_access_token(&cache, &store, Some("user-b"), |refresh| {
            assert_eq!(refresh, "refresh-b");
            access("token-b")
        })
        .expect("user b refresh");
        assert_eq!(tok_b.as_deref(), Some("token-b"));

        // Rotating refresh_token for the same user_id also invalidates the cached entry.
        store.switch("user-b", "refresh-b-2");
        assert_eq!(super::cached_user_token_in(&cache, &store, "user-b"), None);
        let tok_b2 = super::fetch_user_access_token(&cache, &store, Some("user-b"), |refresh| {
            assert_eq!(refresh, "refresh-b-2");
            access("token-b-2")
        })
        .expect("user b rotated refresh");
        assert_eq!(tok_b2.as_deref(), Some("token-b-2"));
    }

    #[test]
    fn same_account_401_during_refresh_still_returns_fresh_token_without_caching() {
        let cache = super::UserTokenCache::default();
        let store = MemStore::new("user-a", "refresh-a");

        let tok = super::fetch_user_access_token(&cache, &store, Some("user-a"), |refresh| {
            assert_eq!(refresh, "refresh-a");
            // Another request on the same account got 401 and cleared the cache, without ending the session.
            cache.reset_token();
            access("fresh-token-a")
        })
        .expect("same-account 401 must not look like sign-out");
        assert_eq!(tok.as_deref(), Some("fresh-token-a"));

        let creds_a = super::UserCredentials { user_id: "user-a".into(), refresh_token: "refresh-a".into() };
        assert_eq!(cache.state.lock().expect("cache").cached.valid_for(&creds_a), None, "token racing a 401 is not cached");

        let next = super::fetch_user_access_token(&cache, &store, Some("user-a"), |_| access("cached-token-a")).expect("next refresh");
        assert_eq!(next.as_deref(), Some("cached-token-a"));
        assert_eq!(cache.state.lock().expect("cache").cached.valid_for(&creds_a).as_deref(), Some("cached-token-a"));
    }

    #[test]
    fn token_response_for_other_account_is_rejected_and_not_cached() {
        let cache = super::UserTokenCache::default();
        // Simulate a torn/mixed credential pair where user_id is 100 but the refresh token belongs to 200.
        let store = MemStore::new("100", "refresh-200");
        let creds = super::UserCredentials { user_id: "100".into(), refresh_token: "refresh-200".into() };

        let err_top = super::fetch_user_access_token(&cache, &store, Some("100"), |_| {
            Ok(super::AccessToken { access_token: "token-200".into(), expires_in: 3600, user_id: Some(200), user: None })
        });
        assert!(matches!(err_top, Err(crate::error::CoreError::NotSignedIn)));
        assert_eq!(cache.state.lock().expect("cache").cached.valid_for(&creds), None);

        let err_nested = super::fetch_user_access_token(&cache, &store, Some("100"), |_| {
            Ok(super::AccessToken {
                access_token: "token-200".into(),
                expires_in: 3600,
                user_id: None,
                user: Some(super::TokenUser { id: 200, email: String::new() }),
            })
        });
        assert!(matches!(err_nested, Err(crate::error::CoreError::NotSignedIn)));
        assert_eq!(cache.state.lock().expect("cache").cached.valid_for(&creds), None);

        let ok = super::fetch_user_access_token(&cache, &store, Some("100"), |_| {
            Ok(super::AccessToken { access_token: "token-100".into(), expires_in: 3600, user_id: Some(100), user: None })
        })
        .expect("matching account token");
        assert_eq!(ok.as_deref(), Some("token-100"));
        assert_eq!(cache.state.lock().expect("cache").cached.valid_for(&creds).as_deref(), Some("token-100"));
    }

    fn wait_until(mut ready: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if ready() {
                return true;
            }
            std::thread::yield_now();
        }
        ready()
    }

    fn run_within(f: impl FnOnce() + Send + 'static) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            f();
            let _ = tx.send(());
        });
        let done = rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
        if done {
            handle.join().expect("worker");
        }
        done
    }

    #[test]
    fn concurrent_token_refreshes_coalesce_without_blocking_reset() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let user_cache = Arc::new(super::UserTokenCache::default());
        let store = Arc::new(MemStore::new("user-a", "refresh-a"));
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let first = {
            let (cache, store, calls) = (Arc::clone(&user_cache), Arc::clone(&store), Arc::clone(&calls));
            std::thread::spawn(move || {
                super::fetch_user_access_token(&cache, store.as_ref(), Some("user-a"), |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    entered_tx.send(()).expect("entered");
                    release_rx.recv().expect("release");
                    access("tok-shared")
                })
            })
        };
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("first entered exchange");

        // A second 401 on the same account while the first refresh runs must neither block nor detach the flight.
        let reset_done = {
            let cache = Arc::clone(&user_cache);
            run_within(move || cache.reset_token())
        };
        if !reset_done {
            let _ = release_tx.send(());
            panic!("reset_token blocked on an in-flight user refresh");
        }

        let mut waiters = Vec::new();
        for _ in 0..4 {
            let (cache, store, calls) = (Arc::clone(&user_cache), Arc::clone(&store), Arc::clone(&calls));
            waiters.push(std::thread::spawn(move || {
                super::fetch_user_access_token(&cache, store.as_ref(), Some("user-a"), |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    access("unexpected-second-exchange")
                })
            }));
        }
        // Leader holds 3 refs (in_flight + local + guard); wait until every follower holds a ref too.
        let joined = wait_until(|| {
            user_cache.state.try_lock().ok().is_some_and(|s| s.in_flight.as_ref().is_some_and(|(_, _, f)| Arc::strong_count(f) >= 3 + waiters.len()))
        });

        release_tx.send(()).expect("release");
        assert!(joined, "followers did not join the active user token flight before deadline");
        assert_eq!(first.join().expect("first").expect("first ok").as_deref(), Some("tok-shared"));
        for w in waiters {
            assert_eq!(w.join().expect("waiter").expect("waiter ok").as_deref(), Some("tok-shared"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "concurrent misses and 401 bursts must share one refresh");

        // Same coalescing for client-credentials / account tokens (including a mid-flight 401 reset).
        let app_cache = Arc::new(super::TokenCache::default());
        let app_calls = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let lead = {
            let (c, n) = (Arc::clone(&app_cache), Arc::clone(&app_calls));
            std::thread::spawn(move || {
                super::fetch_access_token_with(&c, || {
                    n.fetch_add(1, Ordering::SeqCst);
                    tx.send(()).expect("lead entered");
                    rel_rx.recv().expect("lead release");
                    access("app-tok")
                })
            })
        };
        rx.recv_timeout(Duration::from_secs(5)).expect("lead entered");
        let app_reset_done = {
            let cache = Arc::clone(&app_cache);
            run_within(move || cache.reset())
        };
        if !app_reset_done {
            let _ = rel_tx.send(());
            panic!("TokenCache::reset blocked on an in-flight app refresh");
        }
        let follow = {
            let (c, n) = (Arc::clone(&app_cache), Arc::clone(&app_calls));
            std::thread::spawn(move || {
                super::fetch_access_token_with(&c, || {
                    n.fetch_add(1, Ordering::SeqCst);
                    access("unexpected")
                })
            })
        };
        let joined = wait_until(|| app_cache.state.try_lock().ok().is_some_and(|s| s.in_flight.as_ref().is_some_and(|f| Arc::strong_count(f) >= 4)));
        rel_tx.send(()).expect("release lead");
        assert!(joined, "follower did not join the active app token flight before deadline");
        assert_eq!(lead.join().expect("lead").expect("lead ok"), "app-tok");
        assert_eq!(follow.join().expect("follow").expect("follow ok"), "app-tok");
        assert_eq!(app_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn concurrent_failing_token_refreshes_share_the_error_and_retry_later() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let user_cache = Arc::new(super::UserTokenCache::default());
        let store = Arc::new(MemStore::new("user-a", "refresh-a"));
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let lead = {
            let (c, s, n) = (Arc::clone(&user_cache), Arc::clone(&store), Arc::clone(&calls));
            std::thread::spawn(move || {
                super::fetch_user_access_token(&c, s.as_ref(), Some("user-a"), |_| {
                    n.fetch_add(1, Ordering::SeqCst);
                    entered_tx.send(()).expect("entered");
                    release_rx.recv().expect("release");
                    Err(super::CoreError::Network("timed out".into()))
                })
            })
        };
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("entered");
        let mut waiters = Vec::new();
        for _ in 0..3 {
            let (c, s, n) = (Arc::clone(&user_cache), Arc::clone(&store), Arc::clone(&calls));
            waiters.push(std::thread::spawn(move || {
                super::fetch_user_access_token(&c, s.as_ref(), Some("user-a"), |_| {
                    n.fetch_add(1, Ordering::SeqCst);
                    access("unexpected-retry")
                })
            }));
        }
        let joined = wait_until(|| {
            user_cache.state.try_lock().ok().is_some_and(|s| s.in_flight.as_ref().is_some_and(|(_, _, f)| Arc::strong_count(f) >= 3 + waiters.len()))
        });
        release_tx.send(()).expect("release");
        assert!(joined, "followers did not join the failing user token flight before deadline");

        assert!(matches!(lead.join().expect("lead"), Err(super::CoreError::Network(_))));
        for w in waiters {
            assert!(matches!(w.join().expect("waiter"), Err(super::CoreError::Network(_))));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "waiters must receive the shared failure without retrying serially");

        // A later call after the failure retries fresh and succeeds.
        let retry = super::fetch_user_access_token(&user_cache, store.as_ref(), Some("user-a"), |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            access("recovered")
        })
        .expect("retry ok");
        assert_eq!(retry.as_deref(), Some("recovered"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Same error sharing for TokenCache.
        let app_cache = Arc::new(super::TokenCache::default());
        let app_calls = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let app_lead = {
            let (c, n) = (Arc::clone(&app_cache), Arc::clone(&app_calls));
            std::thread::spawn(move || {
                super::fetch_access_token_with(&c, || {
                    n.fetch_add(1, Ordering::SeqCst);
                    tx.send(()).expect("app entered");
                    rel_rx.recv().expect("app release");
                    Err(super::CoreError::Network("timed out".into()))
                })
            })
        };
        rx.recv_timeout(Duration::from_secs(5)).expect("app entered");
        let app_wait = {
            let (c, n) = (Arc::clone(&app_cache), Arc::clone(&app_calls));
            std::thread::spawn(move || {
                super::fetch_access_token_with(&c, || {
                    n.fetch_add(1, Ordering::SeqCst);
                    access("unexpected")
                })
            })
        };
        let joined = wait_until(|| app_cache.state.try_lock().ok().is_some_and(|s| s.in_flight.as_ref().is_some_and(|f| Arc::strong_count(f) >= 4)));
        rel_tx.send(()).expect("app release");
        assert!(joined, "follower did not join the failing app token flight before deadline");
        assert!(matches!(app_lead.join().expect("lead"), Err(super::CoreError::Network(_))));
        assert!(matches!(app_wait.join().expect("wait"), Err(super::CoreError::Network(_))));
        assert_eq!(app_calls.load(Ordering::SeqCst), 1);
        assert_eq!(super::fetch_access_token_with(&app_cache, || access("ok")).expect("retry"), "ok");
    }
}

#[cfg(test)]
mod net_tests {
    #[test]
    #[ignore = "network"]
    fn country_code_live() {
        let r = crate::diag::net::send(
            super::http()
                .get(format!("{}/v1/country/context?countryCode=WW&locale=en_US&deviceType=BROWSER", crate::config::get().api_base_url()))
                .header("x-tidal-token", super::client_id()),
        )
        .unwrap();
        eprintln!("status {} url {}", r.status(), r.url());
        eprintln!("{}", r.text().unwrap());
    }
}


#[cfg(test)]
mod search_live {
    #[test]
    #[ignore = "network"]
    fn search_live() {
        let r = super::search("franz ferdinand", &["topHits", "topHits.coverArt", "topHits.profileArt", "topHits.albums.coverArt", "topHits.albums.artists", "topHits.artists"]).unwrap();
        let hits = &r.data.relationships.top_hits.data;
        let (ar, al, pl, tr) = (r.included.artists(hits).len(), r.included.albums(hits).len(), r.included.playlists(hits).len(), r.included.tracks(hits).len());
        let mut c = std::collections::BTreeMap::new();
        for o in r.included.iter() { *c.entry(o.type_.clone()).or_insert(0) += 1; }
        let mut h = std::collections::BTreeMap::new();
        for o in hits { *h.entry(o.type_.clone()).or_insert(0) += 1; }
        eprintln!("included {c:?} hits {h:?}");
        eprintln!("artists {ar} albums {al} playlists {pl} tracks {tr}");
        assert!(ar > 0 && al > 0 && tr > 0);
        // "View All" pages use the search result id, like Go.
        for kind in ["tracks", "albums", "artists", "playlists"] {
            let rel = super::search_relationship(&r.data.id, kind, "", &[]).unwrap();
            eprintln!("view all {kind}: {} items, next={}", rel.data.len(), rel.links.next.is_some());
        }
    }
}
