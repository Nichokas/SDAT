//! The Google Drive connection that shares the device stats between the user's devices.
use tonearm_core::CoreError;
use tonearm_core::lastfm_stats::drive;
pub use tonearm_core::lastfm_stats::drive::{Challenge, available, begin, finish};
use tonearm_core::signals::State;

use crate::i18n::tr;
use crate::{api, diagnostics, player, secrets};

// Whether the keyring has a connection. Also notifies, unchanged, when a sync changed the stats.
crate::global_signal!(pub fn connected() -> State<bool> = State::new(false));

pub fn init() {
    glib::spawn_future_local(async {
        match api::run(secrets::drive_connection).await {
            Ok(Some(_)) => connected().set(true),
            Ok(None) => {}
            Err(e) => log::error!("error reading the Google Drive connection from the keyring: {e:#}"),
        }
    });
}

/// Keeps the connection and starts the first sync. An error means the keyring could not save it.
pub async fn connect(connection: String) -> anyhow::Result<()> {
    api::run(move || secrets::set_drive_connection(&connection)).await?;
    connected().set(true);
    start_sync();
    Ok(())
}

pub async fn disconnect() -> anyhow::Result<()> {
    api::run(|| secrets::delete_drive_connection().map(|()| drive::forget())).await?;
    connected().set(false);
    Ok(())
}

pub fn start_sync() {
    gtk::gio::spawn_blocking(sync);
}

/// Does nothing without a connection. Blocks; [`connected`] tells when the stats changed.
pub fn sync() {
    if !available() {
        return;
    }
    let generation = drive::generation();
    let connection = match secrets::drive_connection() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => return log::error!("error reading the Google Drive connection from the keyring: {e}"),
    };
    match drive::sync(generation, &connection) {
        Ok(true) => glib::MainContext::default().invoke(|| connected().notify(|c| c)),
        Ok(false) => {}
        // Google's refusal, not TIDAL's: the TIDAL session stays.
        Err(CoreError::NotSignedIn) => drop_refused(&connection),
        Err(CoreError::Cancelled(why)) => log::debug!("{why}"),
        Err(e) => {
            let e = e.into();
            log::log!(diagnostics::warn_on_network(&e), "stats sync failed error={e:#}");
        }
    }
}

fn drop_refused(connection: &str) {
    match secrets::delete_drive_connection_if(connection) {
        Ok(true) => {
            log::warn!("Google Drive refused the connection; disconnecting");
            drive::forget();
            glib::MainContext::default().invoke(|| {
                connected().set(false);
                player::toasts().notify(&tr("Google Drive was disconnected. Connect it again in Preferences"));
            });
        }
        Ok(false) => {}
        Err(e) => log::error!("error deleting the Google Drive connection from the keyring: {e}"),
    }
}
