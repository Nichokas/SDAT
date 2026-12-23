//! Port of `internal/features/scrobbling`: `ListenBrainz` and Last.fm scrobblers
//! driven by a listening clock (scrobble after half the track or 4 minutes).
use std::cell::RefCell;

use crate::model::Track;
use crate::player::{self, PlaybackStatus};
use crate::settings;
use tonearm_core::lastfm_stats::device::{self, Play};
pub use tonearm_core::scrobbling::*;

pub fn listenbrainz_configured() -> bool {
    settings::enable_listenbrainz() && !settings::listenbrainz_token().is_empty()
}

pub fn lastfm_configured() -> bool {
    settings::enable_lastfm() && !session_key().is_empty()
}

fn session_key() -> String {
    settings::lastfm_token()
}

pub fn lastfm_unconfigure() {
    settings::set_lastfm_token("");
    settings::set_lastfm_user("");
    tonearm_core::lastfm_stats::forget();
}

fn log_error_or_log_out(what: &str, e: &tonearm_core::CoreError, sk: String) {
    if !matches!(e, tonearm_core::CoreError::LastFm { code: LASTFM_ERR_INVALID_SESSION, .. }) {
        log::error!("error while {what} error={e:#}");
        return;
    }
    glib::MainContext::default().invoke(move || {
        if settings::lastfm_token() == sk {
            log::warn!("Last.fm rejected the session; logging out");
            lastfm_unconfigure();
        }
    });
}

// ---------------- dispatch ----------------

#[derive(Clone)]
struct Config {
    lb: bool,
    lb_url: String,
    lb_token: String,
    lfm: bool,
    lfm_sk: String,
}

fn config() -> Config {
    let lfm_sk = session_key();
    Config {
        lb: listenbrainz_configured(),
        lb_url: settings::listenbrainz_url(),
        lb_token: settings::listenbrainz_token(),
        lfm: settings::enable_lastfm() && !lfm_sk.is_empty(),
        lfm_sk,
    }
}

fn now_playing(meta: TrackMeta) {
    let c = config();
    std::thread::spawn(move || {
        if c.lb {
            listenbrainz_send(&c.lb_url, &c.lb_token, &listenbrainz_request(&meta, None));
        }
        if c.lfm
            && let Err(e) = lastfm_call("track.updateNowPlaying", &lastfm_track_params(&meta, &c.lfm_sk), true, true)
        {
            log_error_or_log_out("updating now playing", &e, c.lfm_sk);
        }
    });
}

/// Also keeps the play for the device's own stats and syncs them, whatever scrobbling is set to.
fn scrobble(meta: TrackMeta, play: Play) {
    let c = config();
    std::thread::spawn(move || {
        let listened_at = play.at;
        device::record(play);
        if c.lb {
            listenbrainz_send(&c.lb_url, &c.lb_token, &listenbrainz_request(&meta, Some(listened_at)));
        }
        if c.lfm {
            let mut p = lastfm_track_params(&meta, &c.lfm_sk);
            // Last.fm expects the time the track started playing.
            p.push(("timestamp", listened_at.to_string()));
            if let Err(e) = lastfm_call("track.scrobble", &p, true, true) {
                log_error_or_log_out("scrobbling", &e, c.lfm_sk);
            }
        }
        crate::drive::sync();
    });
}

/// Listening clock for one track.
pub struct Clock {
    meta: TrackMeta,
    play: Play,
    counter: u64,
    scrobbled: bool,
    source: Option<glib::SourceId>,
}

impl Clock {
    fn new(meta: TrackMeta, play: Play) -> Self {
        Clock { meta, play, counter: 0, scrobbled: false, source: None }
    }

    /// One second of real playback. The timer driving this only runs while the
    /// player is Playing, so pauses add nothing, and seeking never touches the
    /// counter. Returns true exactly once, when the track should be scrobbled.
    fn tick(&mut self) -> bool {
        if self.scrobbled {
            return false;
        }
        self.counter += 1;
        self.scrobbled = should_scrobble(self.counter, self.meta.duration);
        self.scrobbled
    }
}

thread_local! {
    static CLOCK: RefCell<Option<Clock>> = const { RefCell::new(None) };
}

fn clock_start() {
    CLOCK.with(|c| {
        let mut c = c.borrow_mut();
        let Some(clock) = c.as_mut() else { return };
        if clock.source.is_some() || clock.scrobbled {
            return;
        }
        let id = glib::timeout_add_seconds_local(1, || {
            let done = CLOCK.with(|c| {
                let mut c = c.borrow_mut();
                let Some(clock) = c.as_mut() else { return true };
                if clock.tick() {
                    clock.source = None;
                    scrobble(clock.meta.clone(), clock.play.clone());
                    return true;
                }
                false
            });
            if done { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
        clock.source = Some(id);
    });
}

fn clock_stop() {
    CLOCK.with(|c| {
        if let Some(clock) = c.borrow_mut().as_mut()
            && let Some(s) = clock.source.take()
        {
            s.remove();
        }
    });
}

fn should_tick(ps: &player::PlaybackState) -> bool {
    ps.status == PlaybackStatus::Playing && !ps.loading && !ps.buffering
}

fn start_listen(track: &Track) {
    let meta = TrackMeta::from_track(track);
    now_playing(meta.clone());
    clock_stop();
    CLOCK.with(|c| {
        *c.borrow_mut() = Some(Clock::new(meta, Play::from_track(track, now_unix())));
    });
    let state = player::playback_state_changed().get();
    if should_tick(&state) {
        clock_start();
    }
}

pub fn init() {
    player::track_changed().on(|ev| {
        if let Some(ev) = ev {
            start_listen(&ev.track);
        }
        false
    });
    player::track_repeated().on(|track| {
        start_listen(track);
        false
    });
    player::playback_state_changed().on(|ps| {
        if should_tick(ps) {
            clock_start();
        } else {
            clock_stop();
        }
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn meta() -> TrackMeta {
        TrackMeta { title: "T".into(), artist: "A, B".into(), album: "Al".into(), url: "https://tidal.com/track/1".into(), duration: Duration::from_secs(200) }
    }


    fn play() -> Play {
        Play { at: 0, title: "T".into(), artist: "A".into(), album: "Al".into(), duration_secs: 200, cover_url: None, artist_picture_url: None }
    }

    #[test]
    fn clock_scrobbles_once_after_real_listening() {
        let mut c = Clock::new(meta(), play()); // 200 s track -> threshold 100 s
        for _ in 0..99 {
            assert!(!c.tick());
        }
        // A pause or a seek forward sends no ticks, so nothing is credited.
        assert_eq!(c.counter, 99);
        assert!(c.tick());
        assert!(!c.tick(), "a track is scrobbled only once");
    }

    #[test]
    fn clock_ticks_only_when_playing_loaded_and_not_buffering() {
        let ps = |status, loading, buffering| player::PlaybackState { status, loading, buffering, ..Default::default() };
        assert!(should_tick(&ps(PlaybackStatus::Playing, false, false)));
        assert!(!should_tick(&ps(PlaybackStatus::Playing, true, false)));
        assert!(!should_tick(&ps(PlaybackStatus::Playing, false, true)));
        assert!(!should_tick(&ps(PlaybackStatus::Playing, true, true)));
        assert!(!should_tick(&ps(PlaybackStatus::Paused, false, false)));
        assert!(!should_tick(&ps(PlaybackStatus::Stopped, false, false)));
    }
}
