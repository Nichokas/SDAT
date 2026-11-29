//! Importing a Spotify playlist, or the Liked Songs of a Spotify data export, into the
//! user's TIDAL library.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tonearm_core::{spotify, spotify_import};

use crate::{FfiError, run};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ImportStage {
    /// Reading the tracks from Spotify.
    Reading,
    /// Finding them on TIDAL.
    Matching,
    /// Writing the TIDAL playlist or favourites.
    Saving,
}

/// `total` is 0 until the stage knows its size.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct ImportProgress {
    pub stage: ImportStage,
    pub done: u32,
    pub total: u32,
}

/// Called on a worker thread.
#[uniffi::export(with_foreign)]
pub trait ImportListener: Send + Sync {
    fn on_progress(&self, progress: ImportProgress);
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ImportReport {
    /// The new TIDAL playlist.
    pub playlist_id: String,
    pub name: String,
    /// Tracks added to it.
    pub imported: u32,
    /// `Artist – Title` of each track TIDAL does not have.
    pub missing: Vec<String>,
    /// Spotify entries that are not catalogue tracks (local files, podcast episodes).
    pub skipped: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct LikedSongsReport {
    /// Tracks added to the favourites.
    pub added: u32,
    /// Matched tracks the favourites already had.
    pub already: u32,
    /// `Artist – Title` of each song TIDAL does not have or refused to add.
    pub missing: Vec<String>,
    /// Entries that are not catalogue tracks (local files) or that Spotify no longer has.
    pub skipped: u32,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn report_progress(listener: &dyn ImportListener, p: spotify_import::Progress) {
    let stage = match p.stage {
        spotify_import::Stage::Reading => ImportStage::Reading,
        spotify_import::Stage::Matching => ImportStage::Matching,
        spotify_import::Stage::Saving => ImportStage::Saving,
    };
    listener.on_progress(ImportProgress { stage, done: count(p.done), total: count(p.total) });
}

/// Whether `link` is a Spotify playlist link, URI or ID.
#[uniffi::export]
pub fn is_spotify_playlist_link(link: String) -> bool {
    spotify::playlist_id(&link).is_some()
}

/// An import of one public Spotify playlist into a new TIDAL playlist.
#[derive(Debug, uniffi::Object)]
pub struct SpotifyImport {
    link: String,
    cancelled: Arc<AtomicBool>,
}

#[uniffi::export]
pub fn spotify_import(link: String) -> Arc<SpotifyImport> {
    Arc::new(SpotifyImport { link, cancelled: Arc::new(AtomicBool::new(false)) })
}

#[uniffi::export]
impl SpotifyImport {
    /// Runs the import; `Cancelled` after [`Self::cancel`], which no longer stops it once it is saving.
    pub async fn run(&self, listener: Arc<dyn ImportListener>) -> Result<ImportReport, FfiError> {
        let (link, cancelled) = (self.link.clone(), Arc::clone(&self.cancelled));
        let report = run(move || spotify_import::import_spotify_playlist(&link, &|p| report_progress(listener.as_ref(), p), &|| cancelled.load(Ordering::SeqCst))).await?;
        Ok(ImportReport { playlist_id: report.playlist_id, name: report.name, imported: count(report.imported), missing: report.missing, skipped: count(report.skipped) })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// An import of the Liked Songs in a Spotify data export into the favourite tracks.
#[derive(Debug, uniffi::Object)]
pub struct LikedSongsImport {
    /// The export's `YourLibrary.json`.
    library: Vec<u8>,
    cancelled: Arc<AtomicBool>,
}

#[uniffi::export]
pub fn spotify_liked_songs_import(library: Vec<u8>) -> Arc<LikedSongsImport> {
    Arc::new(LikedSongsImport { library, cancelled: Arc::new(AtomicBool::new(false)) })
}

#[uniffi::export]
impl LikedSongsImport {
    /// Runs the import; `Cancelled` after [`Self::cancel`], at any stage.
    pub async fn run(&self, listener: Arc<dyn ImportListener>) -> Result<LikedSongsReport, FfiError> {
        let (library, cancelled) = (self.library.clone(), Arc::clone(&self.cancelled));
        let report = run(move || spotify_import::import_spotify_liked_songs(&library, &|p| report_progress(listener.as_ref(), p), &|| cancelled.load(Ordering::SeqCst))).await?;
        Ok(LikedSongsReport { added: count(report.added), already: count(report.already), missing: report.missing, skipped: count(report.skipped) })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}
