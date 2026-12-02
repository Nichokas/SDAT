//! Start-up injection (Keychain token store, `UserDefaults` config) and the
//! TIDAL device-linking login.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tonearm_core::{api, auth, config};

use crate::{FfiError, Quality, run};

/// Credentials kept by the app (Keychain). Read on every request.
#[uniffi::export(with_foreign)]
pub trait TokenStore: Send + Sync {
    /// TIDAL refresh token, `None` when signed out.
    fn refresh_token(&self) -> Option<String>;
    /// TIDAL user id, `None` when signed out.
    fn user_id(&self) -> Option<String>;
    /// Both fields from the same stored session.
    fn credentials(&self) -> Option<LoginTokens>;
}

/// Settings kept by the app (`UserDefaults`).
#[uniffi::export(with_foreign)]
pub trait AppConfig: Send + Sync {
    /// Default streaming quality.
    fn streaming_quality(&self) -> Quality;
    /// Writable directory for small preference files (Application Support).
    fn config_dir(&self) -> Option<String>;
}

struct Tokens(Arc<dyn TokenStore>);
impl auth::TokenStore for Tokens {
    fn has_refresh_token(&self) -> bool {
        self.0.refresh_token().is_some_and(|t| !t.is_empty())
    }
    fn credentials(&self) -> Option<auth::UserCredentials> {
        self.0.credentials().filter(|t| !t.refresh_token.is_empty()).map(|t| auth::UserCredentials {
            refresh_token: t.refresh_token,
            user_id: t.user_id,
        })
    }
    fn user_id(&self) -> String {
        self.0.user_id().unwrap_or_default()
    }
}

struct Config(Arc<dyn AppConfig>);
impl config::Config for Config {
    fn audio_quality(&self) -> tonearm_core::model::TrackQuality {
        self.0.streaming_quality().into()
    }
    fn config_dir(&self) -> Option<std::path::PathBuf> {
        self.0.config_dir().map(Into::into)
    }
}

/// Installs the app's stores. Call once at launch, before any other call.
#[uniffi::export]
pub fn initialize(tokens: Arc<dyn TokenStore>, config: Arc<dyn AppConfig>) {
    auth::install(Box::new(Tokens(tokens)));
    config::install(Box::new(Config(config)));
}

/// Call after the token store changed (login or logout): drops the cached
/// access token, country, favourites and cached lists.
#[uniffi::export]
pub fn session_changed() {
    auth::session_changed();
}

/// Tokens to store in the Keychain after a successful login.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LoginTokens {
    pub refresh_token: String,
    pub user_id: String,
}

/// A pending device login: show `user_code`, open `verification_url`
/// (link.tidal.com) and `wait()` until the user approves it.
#[derive(Debug, uniffi::Object)]
pub struct DeviceLogin {
    device_code: String,
    interval: i64,
    user_code: String,
    verification_url: String,
    expires_in_secs: i64,
    cancelled: Arc<AtomicBool>,
}

#[uniffi::export]
impl DeviceLogin {
    pub fn user_code(&self) -> String {
        self.user_code.clone()
    }
    /// `https://link.tidal.com/XXXXX` with the code filled in.
    pub fn verification_url(&self) -> String {
        self.verification_url.clone()
    }
    pub fn expires_in_secs(&self) -> i64 {
        self.expires_in_secs
    }
    /// Polls until approved, expired (`Other`) or cancelled (`Cancelled`).
    pub async fn wait(&self) -> Result<LoginTokens, FfiError> {
        let (code, interval, expires, c) = (self.device_code.clone(), self.interval, self.expires_in_secs, Arc::clone(&self.cancelled));
        let r = run(move || api::poll_device_linking_status(&code, interval, expires, &|| c.load(Ordering::SeqCst))).await?;
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(FfiError::Cancelled);
        }
        let user_id = if r.user_id != 0 { r.user_id } else { r.user.id };
        Ok(LoginTokens { refresh_token: r.refresh_token, user_id: user_id.to_string() })
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// Starts a TIDAL device login.
#[uniffi::export]
pub async fn start_device_login() -> Result<Arc<DeviceLogin>, FfiError> {
    let d = run(api::request_device_linking_challenge).await?;
    let uri = if d.verification_uri_complete.is_empty() { d.verification_uri } else { d.verification_uri_complete };
    let verification_url = if uri.starts_with("http") { uri } else { format!("https://{uri}") };
    Ok(Arc::new(DeviceLogin {
        device_code: d.device_code,
        interval: d.interval,
        user_code: d.user_code,
        verification_url,
        expires_in_secs: d.expires_in,
        cancelled: Arc::new(AtomicBool::new(false)),
    }))
}
