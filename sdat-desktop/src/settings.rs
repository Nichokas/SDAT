//! Thin typed wrappers around the `GSettings` schemas from
//! `internal/settings/com.nichokas.SDAT.Desktop.gschema.xml` (same keys as the
//! legacy `dev.dergs.Tonearm` schema; see `migrate`).

use gtk::gio;
use gtk::gio::prelude::*;

use crate::model::{ReplayGainMode, TrackQuality};

pub const APP_ID: &str = "com.nichokas.SDAT.Desktop";
/// Settings schema / config dir used before the SDAT rename (read only by `migrate`).
pub const LEGACY_APP_ID: &str = "dev.dergs.Tonearm";
pub const CONFIG_DIR_NAME: &str = "sdat-desktop";
pub const LEGACY_CONFIG_DIR_NAME: &str = "tonearm";

thread_local! {
    static GENERAL: gio::Settings = gio::Settings::new(APP_ID);
    static PLAYBACK: gio::Settings = gio::Settings::new(&format!("{APP_ID}.playback"));
    static PERFORMANCE: gio::Settings = gio::Settings::new(&format!("{APP_ID}.performance"));
    static PLAYER: gio::Settings = gio::Settings::new(&format!("{APP_ID}.player"));
    static SCROBBLING: gio::Settings = gio::Settings::new(&format!("{APP_ID}.scrobbling"));
    static SERVICE_TIDAL: gio::Settings = gio::Settings::new(&format!("{APP_ID}.service.tidal"));
}

pub fn general() -> gio::Settings {
    GENERAL.with(std::clone::Clone::clone)
}
pub fn playback() -> gio::Settings {
    PLAYBACK.with(std::clone::Clone::clone)
}
pub fn performance() -> gio::Settings {
    PERFORMANCE.with(std::clone::Clone::clone)
}
pub fn player() -> gio::Settings {
    PLAYER.with(std::clone::Clone::clone)
}
pub fn scrobbling() -> gio::Settings {
    SCROBBLING.with(std::clone::Clone::clone)
}
pub fn service_tidal() -> gio::Settings {
    SERVICE_TIDAL.with(std::clone::Clone::clone)
}

/// Binds a key the same way the Go code does (`GSettingsBindNoSensitivity`).
pub fn bind(settings: &gio::Settings, key: &str, target: &impl IsA<glib::Object>, property: &str) {
    settings.bind(key, target, property).flags(gio::SettingsBindFlags::DEFAULT | gio::SettingsBindFlags::NO_SENSITIVITY).build();
}

// ---- service.tidal ----

/// The core's view of these settings (`tonearm_core::config`).
#[derive(Debug, Clone, Copy)]
pub struct GSettingsConfig;
impl tonearm_core::config::Config for GSettingsConfig {
    fn api_base_url(&self) -> String {
        api_base_url()
    }
    fn openapi_base_url(&self) -> String {
        openapi_base_url()
    }
    fn resources_base_url(&self) -> String {
        resources_base_url()
    }
    fn auth_base_url(&self) -> String {
        auth_base_url()
    }
    fn audio_quality(&self) -> TrackQuality {
        audio_quality()
    }
    fn config_dir(&self) -> Option<std::path::PathBuf> {
        Some(glib::user_config_dir().join(CONFIG_DIR_NAME))
    }
}

pub fn api_base_url() -> String {
    service_tidal().string("api-baseurl").into()
}
pub fn openapi_base_url() -> String {
    service_tidal().string("openapi-baseurl").into()
}
pub fn resources_base_url() -> String {
    service_tidal().string("resources-baseurl").into()
}
pub fn auth_base_url() -> String {
    service_tidal().string("auth-baseurl").into()
}

// ---- general ----
pub fn should_run_in_background() -> bool {
    general().boolean("allow-running-in-background")
}
pub fn default_page() -> String {
    general().string("default-page").into()
}
/// `GSettings` writes only fail for a read-only or invalid key; log instead of
/// ignoring the error (Go ignored it silently).
fn warn_on_err(key: &str, r: Result<(), glib::BoolError>) {
    if let Err(e) = r {
        log::warn!("failed to write setting {key}: {e}");
    }
}

pub fn set_default_page(p: &str) {
    warn_on_err("default-page", general().set_string("default-page", p));
}
pub fn should_hide_secret_service_warning() -> bool {
    general().boolean("hide-secret-service-warning")
}
pub fn set_hide_secret_service_warning(v: bool) {
    warn_on_err("hide-secret-service-warning", general().set_boolean("hide-secret-service-warning", v));
}
/// This install's key as a player of the account, created on first use.
/// `None` when it cannot be kept (older installed schema, failed write): a
/// new key on every start would add a new device to the account each time.
pub fn handoff_installation_key() -> Option<String> {
    const KEY: &str = "handoff-installation-key";
    let s = general();
    if !s.settings_schema().is_some_and(|s| s.has_key(KEY)) {
        log::warn!("the installed settings schema has no {KEY}; handoff is off");
        return None;
    }
    let key: String = s.string(KEY).into();
    if !key.is_empty() {
        return Some(key);
    }
    let key = tonearm_core::handoff::new_installation_key();
    match s.set_string(KEY, &key) {
        Ok(()) => Some(key),
        Err(e) => {
            log::warn!("failed to store the handoff installation key error={e}");
            None
        }
    }
}
/// Whether errors and crashes may be sent to the developer. `Unset` until the first-launch prompt is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    Unset,
    Allowed,
    Denied,
}

impl Consent {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::Allowed => "allowed",
            Self::Denied => "denied",
        }
    }
}

const CRASH_REPORTS: &str = "crash-reports";

/// An older installed schema has no such key, and reading a missing key aborts the process.
pub fn crash_reports_supported() -> bool {
    general().settings_schema().is_some_and(|s| s.has_key(CRASH_REPORTS))
}
pub fn crash_reports() -> Consent {
    if !crash_reports_supported() {
        return Consent::Unset;
    }
    match general().string(CRASH_REPORTS).as_str() {
        "allowed" => Consent::Allowed,
        "denied" => Consent::Denied,
        _ => Consent::Unset,
    }
}
pub fn set_crash_reports(c: Consent) {
    if crash_reports_supported() {
        warn_on_err(CRASH_REPORTS, general().set_string(CRASH_REPORTS, c.as_str()));
    }
}
fn has_sort_order(key: &str) -> bool {
    general().settings_schema().is_some_and(|s| s.has_key(key))
}
/// Empty for a list's default order, or when an older installed schema has no such key.
pub fn sort_order(key: &str) -> String {
    if has_sort_order(key) { general().string(key).into() } else { String::new() }
}
pub fn set_sort_order(key: &str, order: &str) {
    if has_sort_order(key) {
        warn_on_err(key, general().set_string(key, order));
    }
}
pub fn window_width() -> i32 {
    general().int("window-width")
}
pub fn window_height() -> i32 {
    general().int("window-height")
}
pub fn set_window_size(w: i32, h: i32) {
    warn_on_err("window-width", general().set_int("window-width", w));
    warn_on_err("window-height", general().set_int("window-height", h));
}

// ---- performance ----
pub fn allow_mediacard_images() -> bool {
    performance().boolean("allow-mediacard-images")
}
pub fn allow_shortcut_images() -> bool {
    performance().boolean("allow-shortcuts-images")
}
pub fn allow_tracklist_images() -> bool {
    performance().boolean("allow-tracklist-images")
}
pub fn should_cache_images() -> bool {
    performance().boolean("cache-images")
}
pub fn max_router_history_size() -> i32 {
    performance().int("max-router-history-size")
}

const AUDIO_CACHE_LIMIT: &str = "audio-cache-limit";

fn has_audio_cache_limit() -> bool {
    performance().settings_schema().is_some_and(|s| s.has_key(AUDIO_CACHE_LIMIT))
}
/// Bytes; 0 is off. The default when an older installed schema has no such key.
pub fn audio_cache_limit() -> u64 {
    if has_audio_cache_limit() { performance().uint64(AUDIO_CACHE_LIMIT) } else { tonearm_core::audio_cache::LIMIT_DEFAULT }
}
pub fn set_audio_cache_limit(bytes: u64) {
    if has_audio_cache_limit() {
        warn_on_err(AUDIO_CACHE_LIMIT, performance().set_uint64(AUDIO_CACHE_LIMIT, bytes));
    }
}

// ---- playback ----
pub fn replay_gain_mode_strings() -> Vec<String> {
    vec![crate::i18n::tr("Auto"), crate::i18n::tr("Album"), crate::i18n::tr("Track")]
}

pub fn allow_autoplay() -> bool {
    playback().boolean("allow-autoplay")
}
pub fn replay_gain_mode() -> ReplayGainMode {
    match playback().int("replay-gain-mode") {
        1 => ReplayGainMode::Album,
        2 => ReplayGainMode::Track,
        _ => ReplayGainMode::Auto,
    }
}
pub fn set_replay_gain_mode(m: ReplayGainMode) {
    warn_on_err("replay-gain-mode", playback().set_int("replay-gain-mode", m as i32));
}
pub const BIT_PERFECT: &str = "bit-perfect";

/// An older installed schema has no such key, and reading a missing key aborts the process.
pub fn bit_perfect_supported() -> bool {
    playback().settings_schema().is_some_and(|s| s.has_key(BIT_PERFECT))
}
pub fn bit_perfect() -> bool {
    bit_perfect_supported() && playback().boolean(BIT_PERFECT)
}

// ---- player ----
pub fn audio_quality() -> TrackQuality {
    let q: String = player().string("audio-quality").into();
    TrackQuality::parse(&q).unwrap_or_else(|| {
        log::error!("configured audio quality was invalid, defaulting to maximum configured={q}");
        TrackQuality::HighResLossless
    })
}
pub fn set_audio_quality(q: TrackQuality) {
    warn_on_err("audio-quality", player().set_string("audio-quality", q.as_str()));
}
pub fn volume() -> f64 {
    player().double("volume")
}
pub fn set_volume(v: f64) {
    warn_on_err("volume", player().set_double("volume", v));
}

// ---- scrobbling ----
pub fn enable_listenbrainz() -> bool {
    scrobbling().boolean("enable-listenbrainz")
}
pub fn listenbrainz_token() -> String {
    scrobbling().string("listenbrainz-token").into()
}
pub fn listenbrainz_url() -> String {
    scrobbling().string("listenbrainz-url").into()
}
pub fn enable_lastfm() -> bool {
    scrobbling().boolean("enable-lastfm")
}
pub fn lastfm_token() -> String {
    scrobbling().string("lastfm-token").into()
}
pub fn set_lastfm_token(t: &str) {
    warn_on_err("lastfm-token", scrobbling().set_string("lastfm-token", t));
}
pub const LASTFM_USER: &str = "lastfm-user";
pub const STATS_FROM_LASTFM: &str = "stats-from-lastfm";

/// An older installed schema may lack the newer keys.
pub fn has_scrobbling_key(key: &str) -> bool {
    scrobbling().settings_schema().is_some_and(|s| s.has_key(key))
}
/// Empty when unknown or when an older installed schema has no such key.
pub fn lastfm_user() -> String {
    if has_scrobbling_key(LASTFM_USER) { scrobbling().string(LASTFM_USER).into() } else { String::new() }
}
pub fn set_lastfm_user(u: &str) {
    if has_scrobbling_key(LASTFM_USER) {
        warn_on_err(LASTFM_USER, scrobbling().set_string(LASTFM_USER, u));
    }
}
pub fn stats_from_lastfm() -> bool {
    has_scrobbling_key(STATS_FROM_LASTFM) && scrobbling().boolean(STATS_FROM_LASTFM)
}

/// Calls `cb` immediately and again every time `key` changes (main thread only).
pub fn connect_changed(settings: &gio::Settings, key: &'static str, cb: impl Fn(&gio::Settings) + 'static) -> glib::SignalHandlerId {
    cb(settings);
    settings.connect_changed(Some(key), move |s, _| cb(s))
}
