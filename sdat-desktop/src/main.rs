//! Tonearm, an unofficial GTK4 / libadwaita client for TIDAL.
//!
//! Rust port of the Go application; the UI, features and TIDAL integration
//! mirror the original one-to-one.

// Without it a release build opens a console window next to the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod cache;
mod connectivity;
mod diagnostics;
mod handoff;
mod imgutil;
mod link;
mod live;
mod player;
mod router;
mod scrobbling;
mod secrets;
mod service;
mod migrate;
mod settings;
#[cfg(unix)]
mod tray;
mod ui;

use tonearm_core::{country, i18n, model, signals, state};
pub(crate) use tonearm_core::global_signal;

use adw::prelude::*;
use gtk::gio;

static ICONS: &[u8] = include_bytes!("../internal/icons/icons.gresource");
static STYLES: &[u8] = include_bytes!("../internal/styles/styles.gresource");

pub(crate) fn register_resources() {
    for data in [ICONS, STYLES] {
        let r = gio::Resource::from_data(&glib::Bytes::from_static(data)).expect("Failed to create resources");
        gio::resources_register(&r);
    }
}

/// Falls back to the schema compiled at build time when it is not installed.
///
/// This must run before anything touches `gio::SettingsSchemaSource::default()`:
/// `GLib` reads `GSETTINGS_SCHEMA_DIR` once, when the default source is first built.
/// `GSETTINGS_SCHEMA_DIR` is searched in addition to the installed schemas, and the
/// build-time directory only exists on the machine that built the binary, so packaged
/// installs are unaffected.
pub(crate) fn ensure_schema() {
    let dir = env!("TONEARM_SCHEMA_DIR");
    if std::env::var_os("GSETTINGS_SCHEMA_DIR").is_none() && std::path::Path::new(dir).join("gschemas.compiled").is_file() {
        // SAFETY: single threaded at this point (before GTK and any worker starts).
        unsafe { std::env::set_var("GSETTINGS_SCHEMA_DIR", dir) };
    }
}

fn should_background_on_close(allowed: bool, playback: player::PlaybackState) -> bool {
    allowed && (playback.loading || playback.status == player::PlaybackStatus::Playing)
}

fn on_activate(app: &adw::Application) {
    if let Some(window) = ui::window::window() {
        window.set_visible(true);
        window.present();
        return;
    }
    let window = ui::window::new_window(app);
    window.present();
    #[cfg(unix)]
    let tray_available = tray::install(&window);
    window.connect_close_request(move |w| {
        if !should_background_on_close(settings::should_run_in_background(), player::playback_state_changed().get()) {
            return glib::Propagation::Proceed;
        }
        #[cfg(unix)]
        if tray_available.get() {
            w.set_visible(false);
            return glib::Propagation::Stop;
        }
        w.minimize();
        glib::Propagation::Stop
    });
    if let Some(err) = secrets::healthcheck() {
        log::error!("Secret service health check failed title={} fatal={}", err.title, err.fatal);
        ui::window::present_secret_service_error(&window, &err);
    }
    ui::diagnostics::ask_consent_once(&window);
}

fn main() -> glib::ExitCode {
    tonearm_core::diag::init(Some(glib::user_config_dir().join(settings::CONFIG_DIR_NAME)), Some(diagnostics::sink()));
    // One level for everything: per-crate directives are ignored, and debug or trace means our own crates.
    if let Ok(value) = std::env::var("RUST_LOG") {
        match value.trim().parse::<log::LevelFilter>() {
            Ok(level) => log::set_max_level(level),
            Err(_) => log::warn!("RUST_LOG={value} ignored: only one level for everything, such as debug, is supported"),
        }
    }
    ensure_schema();
    migrate::run();
    diagnostics::apply();
    tonearm_core::config::install(Box::new(settings::GSettingsConfig));
    tonearm_core::auth::install(Box::new(secrets::KeyringTokens));
    tonearm_core::lastfm_stats::open(glib::user_cache_dir().join(settings::CONFIG_DIR_NAME).join("lastfm-stats.json"));

    register_resources();
    let app = adw::Application::new(Some(settings::APP_ID), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
    // Bundled icons/styles still live under the original resource prefix; GTK would
    // otherwise derive it from the new app ID and miss them.
    app.set_resource_base_path(Some("/dev/dergs/Tonearm"));
    app.connect_startup(|_| {
        connectivity::init();
        live::init();
        ui::components::tracklist_header::init();
        ui::components::sidebar::player_view::init();
        ui::components::sidebar::lyrics::init();
        ui::routes::register();
        if let Err(e) = player::init() {
            log::error!("failed to initialise the player error={e:#}");
        }
        #[cfg(unix)]
        player::mpris::init();
        #[cfg(windows)]
        player::smtc::init();
        scrobbling::init();
        handoff::init();
    });
    app.connect_shutdown(|_| {
        player::shutdown();
        handoff::stop();
        // Detach before the process ends, or other devices list this one for 90 s.
        tonearm_core::handoff::wait_detached(std::time::Duration::from_secs(2));
        diagnostics::close();
    });
    app.connect_activate(on_activate);
    app.connect_command_line(|app, cmd| {
        let args = cmd.arguments();
        app.activate();
        if args.len() == 2 {
            let url = args[1].to_string_lossy().to_string();
            match link::classify(&url) {
                link::Arg::Join(link) => live::join(&link),
                link::Arg::JoinPlaylist(link) => match ui::window::window() {
                    Some(window) if state::signed_in_changed().get() => ui::components::join_playlist::present(&window, &link),
                    _ => {
                        player::toasts().notify(&i18n::tr("Sign in to join this playlist"));
                    }
                },
                link::Arg::BadLink(e) => {
                    log::warn!("ignoring link error={e}");
                    let text = if e.needs_update() {
                        "Update SDAT to open this link"
                    } else if matches!(e, tonearm_core::link::LinkError::Invitation(_)) {
                        "This invitation link is not valid"
                    } else {
                        "This link is not valid"
                    };
                    player::toasts().notify(&i18n::tr(text));
                }
                link::Arg::Play(id) => {
                    if !live::guest_refuses() {
                        glib::spawn_future_local(async move {
                            if let Err(e) = player::play_track_id(&id).await {
                                log::error!("failed to play track error={e:#}");
                                player::toasts().notify(&i18n::tr("This track could not be played"));
                            }
                        });
                    }
                }
                link::Arg::Route(route) => router::navigate(&route),
            }
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}

#[cfg(test)]
mod tests {
    use super::player::{PlaybackState, PlaybackStatus};
    use super::should_background_on_close;

    #[test]
    fn closing_keeps_only_active_playback_in_the_background() {
        let stopped = PlaybackState::default();
        let paused = PlaybackState { status: PlaybackStatus::Paused, ..stopped };
        let playing = PlaybackState { status: PlaybackStatus::Playing, ..stopped };

        assert!(!should_background_on_close(true, stopped));
        assert!(!should_background_on_close(true, paused));
        assert!(should_background_on_close(true, playing));
        assert!(should_background_on_close(true, PlaybackState { loading: true, ..stopped }));
        assert!(should_background_on_close(true, PlaybackState { buffering: true, ..playing }));
        assert!(!should_background_on_close(false, playing));
    }
}
