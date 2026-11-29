//! Windows media keys and the OS media overlay through the System Media
//! Transport Controls. `WinRT` raises the requests on a thread-pool thread; they
//! travel over a channel to the GTK main thread, which also owns the controls.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::Playback::MediaPlayer;
use windows::Media::{
    AutoRepeatModeChangeRequestedEventArgs, MediaPlaybackAutoRepeatMode, MediaPlaybackStatus, MediaPlaybackType,
    PlaybackPositionChangeRequestedEventArgs, ShuffleEnabledChangeRequestedEventArgs, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::core::{Ref, Result, HSTRING};

use super::{
    playback_state_changed, previous, repeat_mode_changed, seek_to_position, seeked, set_repeat_mode, set_shuffle,
    shuffle_state_changed, track_changed, track_repeated, PlaybackState, PlaybackStatus, RepeatMode, CONTINUE,
};
use crate::model::Track;

#[derive(Debug, Clone, Copy)]
enum Cmd {
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    Seek(Duration),
    Repeat(RepeatMode),
    Shuffle(bool),
}

struct Smtc {
    _player: MediaPlayer,
    controls: SystemMediaTransportControls,
}

impl Smtc {
    fn new(tx: &async_channel::Sender<Cmd>) -> Result<Self> {
        let player = MediaPlayer::new()?;
        // Otherwise the player drives the controls from its own, empty, playback session.
        player.CommandManager()?.SetIsEnabled(false)?;
        let controls = player.SystemMediaTransportControls()?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsStopEnabled(true)?;
        controls.SetIsNextEnabled(true)?;
        controls.SetIsPreviousEnabled(true)?;
        controls.SetIsEnabled(false)?;

        let t = tx.clone();
        controls.ButtonPressed(&TypedEventHandler::new(
            move |_, args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                let cmd = match args.ok()?.Button()? {
                    SystemMediaTransportControlsButton::Play => Cmd::Play,
                    SystemMediaTransportControlsButton::Pause => Cmd::Pause,
                    SystemMediaTransportControlsButton::Next => Cmd::Next,
                    SystemMediaTransportControlsButton::Previous => Cmd::Previous,
                    SystemMediaTransportControlsButton::Stop => Cmd::Stop,
                    _ => return Ok(()),
                };
                let _ = t.send_blocking(cmd);
                Ok(())
            },
        ))?;
        let t = tx.clone();
        controls.PlaybackPositionChangeRequested(&TypedEventHandler::new(
            move |_, args: Ref<PlaybackPositionChangeRequestedEventArgs>| {
                let _ = t.send_blocking(Cmd::Seek(duration(args.ok()?.RequestedPlaybackPosition()?)));
                Ok(())
            },
        ))?;
        let t = tx.clone();
        controls.AutoRepeatModeChangeRequested(&TypedEventHandler::new(
            move |_, args: Ref<AutoRepeatModeChangeRequestedEventArgs>| {
                let _ = t.send_blocking(Cmd::Repeat(repeat_mode(args.ok()?.RequestedAutoRepeatMode()?)));
                Ok(())
            },
        ))?;
        let t = tx.clone();
        controls.ShuffleEnabledChangeRequested(&TypedEventHandler::new(
            move |_, args: Ref<ShuffleEnabledChangeRequestedEventArgs>| {
                let _ = t.send_blocking(Cmd::Shuffle(args.ok()?.RequestedShuffleEnabled()?));
                Ok(())
            },
        ))?;
        Ok(Self { _player: player, controls })
    }

    fn set_status(&self, st: &PlaybackState) -> Result<()> {
        self.controls.SetPlaybackStatus(status(st))
    }

    fn set_track(&self, track: Option<&Track>) -> Result<()> {
        let updater = self.controls.DisplayUpdater()?;
        let Some(t) = track else {
            updater.ClearAll()?;
            updater.Update()?;
            return self.controls.SetIsEnabled(false);
        };
        self.controls.SetIsEnabled(true)?;
        updater.SetType(MediaPlaybackType::Music)?;
        let music = updater.MusicProperties()?;
        music.SetTitle(&HSTRING::from(t.title()))?;
        music.SetArtist(&HSTRING::from(t.artist_names().join(", ")))?;
        music.SetAlbumTitle(&HSTRING::from(t.album.as_ref().map_or("", |a| a.title.as_str())))?;
        let cover = t.cover(640).static_;
        if cover.is_empty() {
            updater.SetThumbnail(None::<&RandomAccessStreamReference>)?;
        } else {
            updater.SetThumbnail(&RandomAccessStreamReference::CreateFromUri(&Uri::CreateUri(&HSTRING::from(cover))?)?)?;
        }
        updater.Update()
    }

    fn set_timeline(&self, position: Duration, length: Duration) -> Result<()> {
        let tl = SystemMediaTransportControlsTimelineProperties::new()?;
        tl.SetStartTime(time_span(Duration::ZERO))?;
        tl.SetMinSeekTime(time_span(Duration::ZERO))?;
        tl.SetEndTime(time_span(length))?;
        tl.SetMaxSeekTime(time_span(length))?;
        tl.SetPosition(time_span(position))?;
        self.controls.UpdateTimelineProperties(&tl)
    }

    fn set_repeat(&self, rm: RepeatMode) -> Result<()> {
        self.controls.SetAutoRepeatMode(match rm {
            RepeatMode::None => MediaPlaybackAutoRepeatMode::None,
            RepeatMode::Track => MediaPlaybackAutoRepeatMode::Track,
            RepeatMode::Queue => MediaPlaybackAutoRepeatMode::List,
        })
    }
}

fn status(st: &PlaybackState) -> MediaPlaybackStatus {
    if st.loading || st.buffering {
        return MediaPlaybackStatus::Paused;
    }
    match st.status {
        PlaybackStatus::Paused => MediaPlaybackStatus::Paused,
        PlaybackStatus::Playing => MediaPlaybackStatus::Playing,
        PlaybackStatus::Stopped => MediaPlaybackStatus::Stopped,
    }
}

fn repeat_mode(m: MediaPlaybackAutoRepeatMode) -> RepeatMode {
    match m {
        MediaPlaybackAutoRepeatMode::Track => RepeatMode::Track,
        MediaPlaybackAutoRepeatMode::List => RepeatMode::Queue,
        _ => RepeatMode::None,
    }
}

/// `TimeSpan` counts 100 ns ticks.
fn time_span(d: Duration) -> TimeSpan {
    TimeSpan { Duration: i64::try_from(d.as_nanos() / 100).unwrap_or(i64::MAX) }
}

fn duration(t: TimeSpan) -> Duration {
    Duration::from_nanos(u64::try_from(t.Duration).unwrap_or(0).saturating_mul(100))
}

fn log_err(what: &str, r: Result<()>) {
    if let Err(e) = r {
        log::error!("smtc {what} update failed: {e}");
    }
}

pub fn init() {
    let (tx, rx) = async_channel::unbounded::<Cmd>();
    let smtc = match Smtc::new(&tx) {
        Ok(s) => Rc::new(s),
        Err(e) => {
            log::error!("failed to set up the system media controls: {e}");
            return;
        }
    };

    glib::spawn_future_local(async move {
        while let Ok(cmd) = rx.recv().await {
            handle(cmd);
        }
    });

    let s = Rc::clone(&smtc);
    // Moving the position every tick would make Windows restart its own extrapolation each time.
    let last = Cell::new(None);
    playback_state_changed().on(move |st| {
        log_err("status", s.set_status(st));
        let key = (status(st), st.duration);
        if last.replace(Some(key)) != Some(key) {
            log_err("timeline", s.set_timeline(st.position, st.duration));
        }
        CONTINUE
    });
    let s = Rc::clone(&smtc);
    repeat_mode_changed().on(move |rm| {
        log_err("repeat", s.set_repeat(*rm));
        CONTINUE
    });
    let s = Rc::clone(&smtc);
    shuffle_state_changed().on(move |v| {
        log_err("shuffle", s.controls.SetShuffleEnabled(*v));
        CONTINUE
    });
    let s = Rc::clone(&smtc);
    track_changed().on(move |ev| {
        let track = ev.as_ref().map(|ev| &ev.track);
        log_err("track", s.set_track(track));
        if let Some(t) = track {
            log_err("timeline", s.set_timeline(Duration::ZERO, t.duration()));
        }
        CONTINUE
    });
    let s = Rc::clone(&smtc);
    track_repeated().on(move |_| {
        log_err("timeline", s.set_timeline(Duration::ZERO, playback_state_changed().get().duration));
        CONTINUE
    });
    seeked().on(move |p| {
        log_err("timeline", smtc.set_timeline(*p, playback_state_changed().get().duration));
        CONTINUE
    });
}

fn handle(cmd: Cmd) {
    log::debug!("smtc command {cmd:?}");
    match cmd {
        Cmd::Play => crate::live::user_play(),
        Cmd::Pause => crate::live::user_pause(),
        Cmd::Next => crate::live::user_next(),
        Cmd::Previous | Cmd::Stop | Cmd::Seek(_) | Cmd::Repeat(_) | Cmd::Shuffle(_) if crate::live::guest_refuses() => {}
        Cmd::Previous => previous(),
        Cmd::Stop => super::stop(),
        Cmd::Seek(p) => {
            let _ = seek_to_position(p, false);
        }
        Cmd::Repeat(rm) => set_repeat_mode(rm),
        Cmd::Shuffle(v) => set_shuffle(v, &super::current_track_id().unwrap_or_default()),
    }
}
