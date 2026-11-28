//! Copying a whole TIDAL library between the signed-in account and another one.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tonearm_core::{api, library_transfer};

use crate::{FfiError, run};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TransferDirection {
    /// From the other account into the signed-in one.
    Import,
    /// From the signed-in account into the other one.
    Export,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TransferStage {
    /// Reading both libraries.
    Reading,
    /// Writing into the destination.
    Saving,
}

/// While reading, `done` counts the items read and `total` is 0.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct TransferProgress {
    pub stage: TransferStage,
    pub done: u32,
    pub total: u32,
}

/// Called on a worker thread.
#[uniffi::export(with_foreign)]
pub trait TransferListener: Send + Sync {
    fn on_progress(&self, progress: TransferProgress);
}

/// What a run added to the destination.
#[derive(Debug, Clone, uniffi::Record)]
pub struct TransferReport {
    pub tracks: u32,
    pub albums: u32,
    pub artists: u32,
    /// Favourite playlists, and playlists of the account's own that were created.
    pub playlists: u32,
    /// Tracks appended to playlists.
    pub playlist_tracks: u32,
    /// Favourites and playlist tracks skipped because the destination has them.
    pub already: u32,
    /// Each item TIDAL refused, such as one not available in the destination's country.
    pub failed: Vec<String>,
}

/// A transfer between the signed-in account and the one behind a refresh token.
#[derive(uniffi::Object)]
pub struct LibraryTransfer {
    other_refresh_token: String,
    direction: TransferDirection,
    cancelled: Arc<AtomicBool>,
}

impl std::fmt::Debug for LibraryTransfer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryTransfer").field("direction", &self.direction).finish_non_exhaustive()
    }
}

/// `other_refresh_token` comes from a [`crate::start_device_login`] for the other account; it
/// is used for this transfer only, so the app must not store it.
#[uniffi::export]
pub fn library_transfer(other_refresh_token: String, direction: TransferDirection) -> Arc<LibraryTransfer> {
    Arc::new(LibraryTransfer { other_refresh_token, direction, cancelled: Arc::new(AtomicBool::new(false)) })
}

#[uniffi::export]
impl LibraryTransfer {
    /// Runs the transfer; `Cancelled` after [`Self::cancel`]. Running it again adds what is still missing.
    pub async fn run(&self, listener: Arc<dyn TransferListener>) -> Result<TransferReport, FfiError> {
        let (token, cancelled) = (self.other_refresh_token.clone(), Arc::clone(&self.cancelled));
        let direction = match self.direction {
            TransferDirection::Import => library_transfer::Direction::Import,
            TransferDirection::Export => library_transfer::Direction::Export,
        };
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let report = run(move || {
            let other = api::linked_account(&token)?;
            library_transfer::transfer(
                &other,
                direction,
                &|p| {
                    let stage = match p.stage {
                        library_transfer::Stage::Reading => TransferStage::Reading,
                        library_transfer::Stage::Saving => TransferStage::Saving,
                    };
                    listener.on_progress(TransferProgress { stage, done: count(p.done), total: count(p.total) });
                },
                &|| cancelled.load(Ordering::SeqCst),
            )
        })
        .await?;
        Ok(TransferReport {
            tracks: count(report.tracks),
            albums: count(report.albums),
            artists: count(report.artists),
            playlists: count(report.playlists),
            playlist_tracks: count(report.playlist_tracks),
            already: count(report.already),
            failed: report.failed,
        })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}
