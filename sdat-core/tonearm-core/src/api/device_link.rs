//! TIDAL device-linking login flow.

use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::error::{CoreError, CoreResult as Result, bail, bail_http};

use super::client::{client_id, client_secret, http, send, token_request_with};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct DeviceLinkingChallenge {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: i64,
    #[serde(default = "default_device_poll_interval")]
    pub interval: i64,
}

const fn default_device_poll_interval() -> i64 {
    5
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct TokenUser {
    #[serde(alias = "userId")]
    pub id: i64,
    pub email: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(rename = "clientName")]
    pub client_name: String,
    pub expires_in: i64,
    pub refresh_token: String,
    pub scope: String,
    pub token_type: String,
    pub user: TokenUser,
    pub user_id: i64,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct TokenError {
    status: i64,
    error: String,
    sub_status: i64,
    error_description: String,
}

const SCOPE: &str = "r_usr w_usr w_sub";
pub(crate) const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

pub fn request_device_linking_challenge() -> Result<DeviceLinkingChallenge> {
    let resp = send(
        http()
            .post(format!("{}/v1/oauth2/device_authorization", crate::config::get().auth_base_url()))
            .form(&[("client_id", client_id()), ("scope", SCOPE)]),
    )?;
    if resp.status() != StatusCode::OK {
        bail_http!(resp.status().as_u16(), "failed to get token: {}", resp.status());
    }
    Ok(resp.json()?)
}

/// Polls until the user approves the code, it expires (`expires_in` seconds) or `cancelled` returns true.
pub fn poll_device_linking_status(device_code: &str, interval: i64, expires_in: i64, cancelled: &dyn Fn() -> bool) -> Result<TokenResponse> {
    let form = [
        ("client_id", client_id()),
        ("client_secret", client_secret()),
        ("device_code", device_code),
        ("grant_type", DEVICE_CODE_GRANT),
        ("scope", SCOPE),
    ];
    poll_device_code(|client| token_request_with(client, &form), interval, expires_in, cancelled)
}

/// Sends `request`, a token request for a device code of any OAuth server, until the user approves the code, it
/// expires (`expires_in` seconds) or `cancelled` returns true.
pub(crate) fn poll_device_code<T: DeserializeOwned>(request: impl Fn(&Client) -> reqwest::Result<Response>, interval: i64, expires_in: i64, cancelled: &dyn Fn() -> bool) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(expires_in.max(1) as u64);
    // The user is in the browser meanwhile, so the app is in the background: the OS may kill an idle
    // keep-alive socket or hold back data for a while. Every poll opens a fresh connection with a
    // bounded timeout, and failed sends are retried until the code itself expires.
    let client = crate::http::client_builder()
        .user_agent("Go-http-client/1.1")
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()?;
    // Sleeps in small steps so cancellation is responsive.
    let mut interval = Duration::from_secs(interval.max(1) as u64);
    let pause = |interval| {
        let now = Instant::now();
        let until = now + deadline.saturating_duration_since(now).min(interval);
        while Instant::now() < until {
            if cancelled() {
                return Err(CoreError::Cancelled("linking canceled".into()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    };
    loop {
        if cancelled() {
            return Err(CoreError::Cancelled("linking canceled".into()));
        }
        if Instant::now() >= deadline {
            bail!("linking session expired");
        }
        let resp = match request(&client) {
            Ok(r) => r,
            Err(e) if !(e.is_status() || e.is_redirect() || e.is_builder()) => {
                log::warn!("device login poll failed, retrying: {e}");
                pause(interval)?;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if resp.status() != StatusCode::OK {
            let e: TokenError = resp.json()?;
            match e.error.as_str() {
                "authorization_pending" => {
                    pause(interval)?;
                    continue;
                }
                "slow_down" => {
                    interval = interval.saturating_add(Duration::from_secs(5));
                    pause(interval)?;
                    continue;
                }
                "expired_token" => bail!("linking session expired"),
                _ => return Err(CoreError::Other(e.error_description)),
            }
        }
        return Ok(resp.json()?);
    }
}
