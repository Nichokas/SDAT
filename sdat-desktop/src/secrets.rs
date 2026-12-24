//! Secret storage under the service `com.nichokas.SDAT.Desktop`: libsecret (Secret Service / XDG portal)
//! on Unix, the Credential Manager on Windows. Sign-ins stored under the legacy `dev.dergs.Tonearm`
//! schema are copied over by `migrate` on first start.

use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;

#[cfg(windows)]
#[path = "secrets/credential_manager.rs"]
mod store;
#[cfg(unix)]
#[path = "secrets/secret_service.rs"]
mod store;

pub(crate) use store::lookup as lookup_in;

pub(crate) fn store_in(schema: &str, key: &str, label: &str, value: &str) -> Result<(), store::Error> {
    store::store(schema, key, label, value)?;
    if schema == crate::settings::APP_ID && key == REFRESH_TOKEN_KEY {
        cache_token(value);
    }
    Ok(())
}

pub(crate) const REFRESH_TOKEN_KEY: &str = "refresh_token";

#[derive(Clone)]
struct CachedToken {
    refresh_token: String,
    user_id: String,
}

/// Session-scoped RAM cache of the refresh token and its derived `uid`,
/// avoiding a synchronous libsecret D-Bus round-trip on every API request and UI row bind.
static TOKEN_CACHE: RwLock<Option<CachedToken>> = RwLock::new(None);

fn cache_token(refresh_token: &str) {
    let entry = CachedToken {
        user_id: user_id_from_token(refresh_token),
        refresh_token: refresh_token.to_owned(),
    };
    *TOKEN_CACHE.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(entry);
}

fn read_cached_token() -> CachedToken {
    if let Some(entry) = TOKEN_CACHE.read().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
        return entry.clone();
    }
    match lookup(REFRESH_TOKEN_KEY) {
        Ok(Some(refresh_token)) if !refresh_token.is_empty() => {
            let entry = CachedToken {
                user_id: user_id_from_token(&refresh_token),
                refresh_token,
            };
            let mut guard = TOKEN_CACHE.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = guard.as_ref() {
                existing.clone()
            } else {
                *guard = Some(entry.clone());
                entry
            }
        }
        Ok(_) => CachedToken { refresh_token: String::new(), user_id: String::new() },
        Err(e) => {
            log::error!("error reading refresh token from keyring: {e}");
            CachedToken { refresh_token: String::new(), user_id: String::new() }
        }
    }
}

static SESSION: Session = Session { gate: RwLock::new(()), generation: AtomicU64::new(0) };

struct Session {
    gate: RwLock<()>,
    generation: AtomicU64,
}

impl Session {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn run<T>(&self, generation: u64, operation: impl FnOnce() -> tonearm_core::CoreResult<T>) -> tonearm_core::CoreResult<Option<T>> {
        let _guard = self.gate.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        if generation != self.generation() {
            return Ok(None);
        }
        operation().map(Some)
    }

    fn change(&self, edit: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
        let _guard = self.gate.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        edit()?;
        self.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }
}

pub(crate) fn session_generation() -> u64 {
    SESSION.generation()
}

#[cfg(test)]
pub(crate) fn bump_session_for_test() {
    let _ = SESSION.change(|| Ok(()));
}

/// Tests that change the session, or need it not to change, take turns.
#[cfg(test)]
pub(crate) fn session_for_test() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn with_session<T>(
    generation: u64,
    operation: impl FnOnce() -> tonearm_core::CoreResult<T>,
) -> tonearm_core::CoreResult<Option<T>> {
    SESSION.run(generation, operation)
}

pub(crate) fn change_session(refresh_token: Option<&str>) -> anyhow::Result<()> {
    SESSION.change(|| {
        match refresh_token {
            Some(token) => set_refresh_token(token)?,
            None => delete_refresh_token()?,
        }
        tonearm_core::auth::session_changed();
        Ok(())
    })
}

#[derive(Debug, Clone)]
pub struct ServiceError {
    pub title: String,
    pub body: String,
    pub fatal: bool,
}

fn lookup(key: &str) -> Result<Option<String>, store::Error> {
    store::lookup(crate::settings::APP_ID, key)
}

pub fn healthcheck() -> Option<ServiceError> {
    store::healthcheck()
}

pub fn has_refresh_token() -> bool {
    !read_cached_token().refresh_token.is_empty()
}

fn set_refresh_token(token: &str) -> anyhow::Result<()> {
    store::store(crate::settings::APP_ID, REFRESH_TOKEN_KEY, "SDAT TIDAL Refresh Token", token)?;
    cache_token(token);
    Ok(())
}

fn delete_refresh_token() -> anyhow::Result<()> {
    store::clear(crate::settings::APP_ID, REFRESH_TOKEN_KEY).map_err(|e| {
        log::error!("error deleting refresh token from keyring: {e}");
        anyhow::anyhow!(e)
    })?;
    cache_token("");
    Ok(())
}

/// Extracts the `uid` claim from the refresh token JWT.
pub fn user_id_from_token(token: &str) -> String {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return String::new();
    }
    let Ok(payload) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(parts[1].trim_end_matches('=')) else {
        return String::new();
    };
    #[derive(serde::Deserialize)]
    #[expect(clippy::items_after_statements, reason = "local payload type kept next to its only use")]
    struct Claims {
        uid: i64,
    }
    match serde_json::from_slice::<Claims>(&payload) {
        Ok(c) => c.uid.to_string(),
        Err(_) => String::new(),
    }
}

pub fn user_id() -> String {
    read_cached_token().user_id
}

#[cfg(test)]
mod tests {
    use super::{AtomicU64, RwLock, Session};

    #[test]
    fn queued_write_cannot_run_after_session_change() {
        let session = Session { gate: RwLock::new(()), generation: AtomicU64::new(0) };
        let before = session.generation();
        session.change(|| Ok(())).unwrap();
        let stale: Option<()> = session.run(before, || panic!("write reached the replacement account")).unwrap();
        assert_eq!(stale, None);
        assert_eq!(session.run(session.generation(), || Ok("saved")).unwrap(), Some("saved"));
    }

    #[test]
    fn jwt_uid() {
        // header.{"uid":12345}.sig
        let payload = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, br#"{"uid":12345}"#);
        assert_eq!(super::user_id_from_token(&format!("x.{payload}.y")), "12345");
        assert_eq!(super::user_id_from_token("garbage"), "");
    }
}

#[cfg(test)]
mod live_tests {
    /// Runs the same dummy-key lookup as the startup health check against the real session bus.
    #[test]
    #[ignore = "needs a session secret service"]
    fn healthcheck_live() {
        let r = super::healthcheck();
        eprintln!("healthcheck: {:?}", r.as_ref().map(|e| &e.title));
        assert!(r.is_none());
    }
}

/// The core's view of the keyring (`tonearm_core::auth`).
#[derive(Debug, Clone, Copy)]
pub struct KeyringTokens;
impl tonearm_core::auth::TokenStore for KeyringTokens {
    fn has_refresh_token(&self) -> bool {
        has_refresh_token()
    }
    fn credentials(&self) -> Option<tonearm_core::auth::UserCredentials> {
        let cached = read_cached_token();
        (!cached.refresh_token.is_empty()).then_some(tonearm_core::auth::UserCredentials {
            user_id: cached.user_id,
            refresh_token: cached.refresh_token,
        })
    }
    fn user_id(&self) -> String {
        user_id()
    }
}
