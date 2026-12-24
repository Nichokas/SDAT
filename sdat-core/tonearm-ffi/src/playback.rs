//! Streams (HLS for `AVPlayer`), lyrics and the infinite shuffle queue.

use std::sync::{Arc, Mutex, PoisonError};

use tonearm_core::discover::{self, InfiniteShuffle};
use tonearm_core::model::{self, Normalization, ReplayGainMode};
use tonearm_core::{lyrics, service};

use crate::convert::tracks;
use crate::{FfiError, Mix, Quality, StreamRequest, Track, TrackPager, run};

/// `ReplayGain` of a track or album (dB and linear peak).
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct Gain {
    pub gain_db: f64,
    pub peak: f64,
}

/// A playable stream: an HLS master playlist (fMP4, unencrypted).
#[derive(Debug, Clone, uniffi::Record)]
pub struct Stream {
    pub url: String,
    /// Tier actually delivered (may be lower than requested); `Aac` for a Dolby Atmos mix.
    pub quality: Quality,
    /// `HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES`, or `EAC3_JOC` alone for a Dolby Atmos mix.
    pub formats: Vec<String>,
    pub track_gain: Option<Gain>,
    pub album_gain: Option<Gain>,
}

pub(crate) fn gain(n: Option<Normalization>) -> Option<Gain> {
    n.map(|n| Gain { gain_db: n.gain, peak: n.peak })
}

fn normalization(g: Option<Gain>) -> Option<Normalization> {
    g.map(|g| Normalization { gain: g.gain_db, peak: g.peak })
}

/// Which `ReplayGain` the player applies, as the desktop's "Normalize volume" and its mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VolumeNormalization {
    Off,
    /// Album gain while the queue plays an album, track gain otherwise.
    Auto,
    Album,
    Track,
}

/// Player volume (0 to 1) that brings a stream to TIDAL's reference loudness.
///
/// `in_album`: a queue neighbour of the track is from its album, which `Auto` takes as listening to that album.
/// `AVPlayer` and `ExoPlayer` can only turn a stream down, so a track quieter than the reference keeps its level; one
/// whose peak is above full scale goes down far enough not to clip.
#[uniffi::export]
pub fn normalized_volume(track_gain: Option<Gain>, album_gain: Option<Gain>, mode: VolumeNormalization, in_album: bool) -> f64 {
    let mode = match mode {
        VolumeNormalization::Off => return 1.0,
        VolumeNormalization::Auto => ReplayGainMode::Auto,
        VolumeNormalization::Album => ReplayGainMode::Album,
        VolumeNormalization::Track => ReplayGainMode::Track,
    };
    model::normalized_volume(normalization(track_gain), normalization(album_gain), mode, in_album)
}

/// HLS stream of a track for `request`. URLs expire: fetch right before playing.
#[uniffi::export]
pub async fn stream(track_id: String, request: StreamRequest) -> Result<Stream, FfiError> {
    let m = run(move || service::get_track_manifest_hls(&track_id, request.into())).await?;
    Ok(Stream { url: m.url, quality: m.quality.into(), formats: m.formats, track_gain: gain(m.track_normalization), album_gain: gain(m.album_normalization) })
}

/// A line and when it starts. Empty text is an instrumental break.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LyricLine {
    pub start_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum Lyrics {
    /// In playing order, never empty.
    Synced { lines: Vec<LyricLine> },
    Plain { text: String },
}

/// `None` if TIDAL has no lyrics for the track.
#[uniffi::export]
pub async fn lyrics(track_id: String) -> Result<Option<Lyrics>, FfiError> {
    let Some(l) = run(move || service::get_lyrics(&track_id)).await? else { return Ok(None) };
    if !l.synced {
        return Ok(Some(Lyrics::Plain { text: l.text }));
    }
    let lines: Vec<_> = lyrics::parse_lrc(&l.text).into_iter().map(|l| LyricLine { start_secs: l.start_secs, text: l.text }).collect();
    Ok((!lines.is_empty()).then_some(Lyrics::Synced { lines }))
}

/// Radio (mix) of a track, `None` if TIDAL has none.
#[uniffi::export]
pub async fn track_radio(track_id: String) -> Result<Option<Arc<TrackPager>>, FfiError> {
    let r = run(move || service::get_track_radio(&track_id)).await?;
    Ok(r.map(|p| TrackPager::new(service::get_playlist_tracks(&p.id, None))))
}

/// Endless shuffle over Discover's mixes, then radios of what it played.
#[derive(Debug, uniffi::Object)]
pub struct Shuffle(Arc<Mutex<InfiniteShuffle>>);

#[uniffi::export]
impl Shuffle {
    #[uniffi::constructor]
    pub fn new(mixes: Vec<Mix>) -> Arc<Self> {
        let refs: Vec<discover::MixRef> = mixes.iter().map(Into::into).collect();
        Arc::new(Shuffle(Arc::new(Mutex::new(InfiniteShuffle::from_mixes_and_library(&refs)))))
    }
    /// At least `min` new tracks; empty once every source is exhausted.
    pub async fn next_batch(&self, min: u32) -> Result<Vec<Track>, FfiError> {
        let s = Arc::clone(&self.0);
        let v = run(move || s.lock().unwrap_or_else(PoisonError::into_inner).next_batch(min as usize)).await?;
        Ok(tracks(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::{Gain, VolumeNormalization as Mode, normalized_volume};

    const TRACK: Gain = Gain { gain_db: -6.0, peak: 0.9 };
    const ALBUM: Gain = Gain { gain_db: -9.0, peak: 0.98 };

    fn db(volume: f64) -> f64 {
        (20.0 * volume.log10() * 100.0).round() / 100.0
    }

    #[test]
    fn mode_picks_the_gain() {
        assert_eq!(normalized_volume(Some(TRACK), Some(ALBUM), Mode::Off, true), 1.0);
        assert_eq!(db(normalized_volume(Some(TRACK), Some(ALBUM), Mode::Track, true)), -6.0);
        assert_eq!(db(normalized_volume(Some(TRACK), Some(ALBUM), Mode::Album, false)), -9.0);
        assert_eq!(db(normalized_volume(Some(TRACK), Some(ALBUM), Mode::Auto, true)), -9.0);
        assert_eq!(db(normalized_volume(Some(TRACK), Some(ALBUM), Mode::Auto, false)), -6.0);
    }
}
