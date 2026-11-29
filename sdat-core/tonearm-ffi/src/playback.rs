//! Streams (HLS for `AVPlayer`), lyrics and the infinite shuffle queue.

use std::sync::{Arc, Mutex, PoisonError};

use tonearm_core::discover::{self, InfiniteShuffle};
use tonearm_core::service;

use crate::convert::tracks;
use crate::{FfiError, Mix, Quality, Track, TrackPager, run};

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
    /// Tier actually delivered (may be lower than requested).
    pub quality: Quality,
    /// `HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES`.
    pub formats: Vec<String>,
    pub track_gain: Option<Gain>,
    pub album_gain: Option<Gain>,
}

pub(crate) fn gain(n: Option<tonearm_core::model::Normalization>) -> Option<Gain> {
    n.map(|n| Gain { gain_db: n.gain, peak: n.peak })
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
    let album_first = match mode {
        VolumeNormalization::Off => return 1.0,
        VolumeNormalization::Album => true,
        VolumeNormalization::Track => false,
        VolumeNormalization::Auto => in_album,
    };
    let gain = if album_first { album_gain.or(track_gain) } else { track_gain.or(album_gain) };
    gain.map_or(1.0, |g| 10f64.powf(g.gain_db / 20.0).min(1.0 / g.peak).min(1.0))
}

/// HLS stream of a track at `quality`. URLs expire: fetch right before playing.
#[uniffi::export]
pub async fn stream(track_id: String, quality: Quality) -> Result<Stream, FfiError> {
    let m = run(move || service::get_track_manifest_hls(&track_id, quality.into())).await?;
    Ok(Stream { url: m.url, quality: m.quality.into(), formats: m.formats, track_gain: gain(m.track_normalization), album_gain: gain(m.album_normalization) })
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Lyrics {
    pub text: String,
    /// `text` is LRC (`[mm:ss.xx] line`).
    pub synced: bool,
}

#[uniffi::export]
pub async fn lyrics(track_id: String) -> Result<Option<Lyrics>, FfiError> {
    Ok(run(move || service::get_lyrics(&track_id)).await?.map(|l| Lyrics { text: l.text, synced: l.synced }))
}

/// Radio (mix) of a track, `None` if TIDAL has none.
#[uniffi::export]
pub async fn track_radio(track_id: String) -> Result<Option<Arc<TrackPager>>, FfiError> {
    let r = run(move || service::get_track_radio(&track_id)).await?;
    Ok(r.map(|p| TrackPager::new(service::get_playlist_tracks(&p.id))))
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

    #[test]
    fn a_missing_gain_falls_back_to_the_other_or_unity() {
        assert_eq!(db(normalized_volume(Some(TRACK), None, Mode::Album, true)), -6.0);
        assert_eq!(db(normalized_volume(None, Some(ALBUM), Mode::Track, false)), -9.0);
        assert_eq!(normalized_volume(None, None, Mode::Auto, true), 1.0);
    }

    #[test]
    fn never_boosts_and_keeps_peaks_below_full_scale() {
        let quiet = Gain { gain_db: 4.0, peak: 0.5 };
        assert_eq!(normalized_volume(Some(quiet), None, Mode::Track, false), 1.0);
        let hot = Gain { gain_db: -1.0, peak: 1.25 };
        assert_eq!(normalized_volume(Some(hot), None, Mode::Track, false), 0.8);
    }
}
