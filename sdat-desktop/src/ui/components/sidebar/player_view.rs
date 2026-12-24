//! Port of `components/sidebar/player`.
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, pango};

use crate::i18n::tr;
use crate::model::{format_duration, TrackQuality};
use crate::player::{self, PlaybackStatus, RepeatMode};
use crate::signals::State;
use crate::ui::components::{media_viewer, offline, render_cover, squircle_picture, CancelToken};
use crate::ui::dsl::{add_css, on_state, W, spacing, vstack, label, hstack, on_state_lazy, spacer};
use crate::{global_signal, imgutil, router, service, settings};

global_signal!(fn is_controllable() -> State<bool> = State::new(false));
global_signal!(fn is_track_loaded() -> State<bool> = State::new(false));

pub fn init() {
    player::playback_state_changed().on(|ps| {
        is_controllable().set(!ps.loading);
        false
    });
    player::track_changed().on(|event| {
        is_track_loaded().set(event.is_some());
        false
    });
}

fn sensitive_if_loaded<W: IsA<gtk::Widget>>(w: &W) {
    on_state(is_track_loaded(), w.upcast_ref::<gtk::Widget>(), |w, v| w.set_sensitive(*v));
}

pub fn new_player() -> gtk::Box {
    add_css(include_str!("../player.css"));
    let empty = adw::StatusPage::builder().title(tr("No Song Currently Playing")).icon_name("music-note-outline-symbolic").build().class("compact");
    let transport = controls();
    sensitive_if_loaded(&transport);
    on_state(is_track_loaded(), &empty, |page, loaded| page.set_visible(!loaded));
    spacing(
        vstack(&[
            empty.upcast_ref(),
            playing_from().upcast_ref(),
            track_cover().upcast_ref(),
            track_info().upcast_ref(),
            track_timeline().upcast_ref(),
            transport.upcast_ref(),
            action_row().upcast_ref(),
        ]),
        16,
    )
    .class("player")
    .hpadding(24)
    .vpadding(12)
    .valign(gtk::Align::Center)
}

pub fn playing_from() -> gtk::Button {
    let title = label("").halign(gtk::Align::Start).class("heading");
    title.set_ellipsize(pango::EllipsizeMode::End);
    let img = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
    img.set_pixel_size(40);
    let img = img.background("alpha(var(--view-fg-color), 0.1)").valign(gtk::Align::Center).overflow_hidden().corner_radius(8);
    let texts = vstack(&[label(&tr("Playing From")).halign(gtk::Align::Start).class("caption").class("dimmed").upcast_ref(), title.upcast_ref()])
        .valign(gtk::Align::Center)
        .hexp(true);
    let chevron = gtk::Image::from_icon_name("go-next-symbolic").class("dimmed").valign(gtk::Align::Center);
    let b = gtk::Button::new().class("flat").hpadding(0);
    b.set_child(Some(&spacing(hstack(&[img.upcast_ref(), texts.upcast_ref(), chevron.upcast_ref()]), 12)));
    let target = Rc::new(std::cell::RefCell::new(String::new()));
    let t2 = Rc::clone(&target);
    b.connect_clicked(move |_| router::navigate(&t2.borrow()));
    let (tw, iw, cw) = (title.downgrade(), img.downgrade(), chevron.downgrade());
    let token = Rc::new(Cell::new(0u64));
    on_state(player::source_changed(), &b, move |b, s| {
        let (Some(title), Some(img), Some(chevron)) = (tw.upgrade(), iw.upgrade(), cw.upgrade()) else { return };
        let mine = token.get().wrapping_add(1);
        token.set(mine);
        b.set_visible(s.is_some());
        if let Some(s) = s {
            title.set_text(&s.title());
            let route = s.route();
            b.set_sensitive(!route.is_empty());
            chevron.set_visible(!route.is_empty());
            *target.borrow_mut() = route;
            if matches!(s, crate::model::PlaybackSource::MyTracks) {
                img.set_icon_name(Some("heart-filled-symbolic"));
                return;
            }
            img.set_paintable(Some(&imgutil::missing_album()));
            let cover = s.cover(80);
            if !cover.has_static() {
                return;
            }
            let (w, tok) = (img.downgrade(), Rc::clone(&token));
            glib::spawn_future_local(async move {
                match imgutil::fetch_cropped(&cover.static_).await {
                    Some(t) => {
                        if tok.get() == mine
                            && let Some(i) = w.upgrade()
                        {
                            i.set_paintable(Some(&t));
                        }
                    }
                    None => log::error!("failed to load source cover"),
                }
            });
        } else {
            img.set_paintable(Some(&imgutil::missing_album()));
            target.borrow_mut().clear();
        }
    });
    b
}

fn track_cover() -> gtk::Picture {
    let p = gtk::Picture::for_paintable(&imgutil::missing_album());
    p.set_hexpand(true);
    p.set_halign(gtk::Align::Center);
    p.set_cursor_from_name(Some("zoom-in"));
    let click = gtk::GestureClick::new();
    let pw = p.downgrade();
    click.connect_pressed(move |_, _, _, _| {
        if let Some(pt) = pw.upgrade().and_then(|p| p.paintable()) {
            media_viewer::get().show_file(&pt);
        }
    });
    p.add_controller(click);
    let token: Rc<std::cell::RefCell<Option<CancelToken>>> = Rc::default();
    on_state(player::track_changed(), &p, move |p, ev| {
        if let Some(t) = token.borrow_mut().take() {
            t.cancel();
        }
        p.set_visible(ev.is_some());
        let Some(event) = ev else {
            p.set_paintable(Some(&imgutil::missing_album()));
            return;
        };
        let cover = event.track.cover(i32::MAX);
        let w = p.downgrade();
        *token.borrow_mut() = Some(render_cover(cover, move |pt| {
            if let Some(p) = w.upgrade() {
                p.set_paintable(Some(&pt));
            }
        }));
    });
    squircle_picture(p).css("picture { box-shadow: 0 2px 6px alpha(black, 0.16), 0 12px 32px alpha(black, 0.22); }")
}

fn track_info() -> gtk::Box {
    let title = label("").halign(gtk::Align::Start).class("title-3");
    title.set_ellipsize(pango::EllipsizeMode::End);
    let artist = label("").halign(gtk::Align::Start).class("dimmed");
    artist.set_ellipsize(pango::EllipsizeMode::End);
    let texts = spacing(vstack(&[title.upcast_ref(), artist.upcast_ref()]), 2).hexp(true).valign(gtk::Align::Center);
    let row = spacing(hstack(&[texts.upcast_ref(), favourite_button().valign(gtk::Align::Center).upcast_ref()]), 12);
    let (title, artist) = (title.downgrade(), artist.downgrade());
    on_state(player::track_changed(), &row, move |row, event| {
        row.set_visible(event.is_some());
        if let (Some(event), Some(title), Some(artist)) = (event, title.upgrade(), artist.upgrade()) {
            title.set_text(&event.track.formatted_title());
            artist.set_text(&event.track.artist_names().join(", "));
        }
    });
    row
}

fn volume_popover() -> gtk::Popover {
    let scale = gtk::Scale::with_range(gtk::Orientation::Vertical, 0.0, 1.0, 0.01);
    scale.set_inverted(true);
    let scale = scale.min_height(100).hexp(true).css("scale:active { background-color: transparent; }");
    scale.set_draw_value(false);
    on_state(player::volume_changed(), &scale, |s, v| s.set_value(v.powf(1.0 / 3.0)));
    scale.connect_change_value(|_, _, v| {
        player::set_volume(v.clamp(0.0, 1.0).powi(3));
        glib::Propagation::Proceed
    });
    let p = gtk::Popover::new();
    p.set_child(Some(&scale));
    p
}

fn current_track_id() -> Option<String> {
    player::track_changed().with(|t| t.as_ref().map(|e| e.track.id().to_string()))
}

fn favourite_button() -> gtk::Button {
    let (button, set_id) = crate::ui::components::favourite_button::track_favourite_button();
    on_state(player::track_changed(), &button, move |_, event| {
        set_id(event.as_ref().map(|event| event.track.id()));
    });
    button
}

fn action_row() -> gtk::Box {
    let volume = gtk::MenuButton::new().tooltip(&tr("Volume")).class("flat");
    volume.set_popover(Some(&volume_popover()));
    volume.set_icon_name("speakers-symbolic");
    on_state(player::output::bit_perfect_changed(), &volume, |v, s| {
        let off = *s == player::output::BitPerfect::Off;
        v.set_sensitive(off);
        v.set_tooltip_text(Some(&if off { tr("Volume") } else { tr("Bit-perfect playback is on: use the system or DAC volume") }));
    });
    let album = gtk::Button::from_icon_name("cd-symbolic").tooltip(&tr("Navigate to Album")).class("flat");
    sensitive_if_loaded(&album);
    album.connect_clicked(|_| {
        let id = player::track_changed().with(|t| t.as_ref().map(|e| e.track.album.as_ref().map(|a| a.id.clone()).unwrap_or_default()));
        if let Some(id) = id {
            router::navigate(&format!("album/{id}"));
        }
    });
    let artist_bin = adw::Bin::new();
    let single = gtk::Button::from_icon_name("music-artist2-symbolic").tooltip(&tr("Navigate to Artist")).class("flat");
    sensitive_if_loaded(&single);
    let multiple = gtk::MenuButton::new().tooltip(&tr("Navigate to Artist")).class("flat");
    multiple.set_icon_name("music-artist2-symbolic");
    sensitive_if_loaded(&multiple);
    artist_bin.set_child(Some(&single));
    on_state_lazy(player::track_changed(), &artist_bin, move |bin, ev| {
        let Some(ev) = ev else { return };
        let artists = &ev.track.artists;
        if artists.len() > 1 {
            let menu = gio::Menu::new();
            for a in artists {
                menu.append_item(&gio::MenuItem::new(Some(a.title()), Some(&format!("win.route.artist::{}", a.id))));
            }
            multiple.set_menu_model(Some(&menu));
            bin.set_child(Some(&multiple));
        } else if let Some(a) = artists.first() {
            single.set_action_name(Some("win.route.artist"));
            single.set_action_target_value(Some(&a.id.to_variant()));
            bin.set_child(Some(&single));
        }
    });
    let mix = gtk::Button::from_icon_name("compass2-symbolic").tooltip(&tr("Navigate to Track Mix")).class("flat");
    sensitive_if_loaded(&mix);
    mix.connect_clicked(|_| {
        let Some(id) = current_track_id() else { return };
        glib::spawn_future_local(async move {
            match crate::api::run(move || service::get_track_radio(&id)).await {
                Ok(Some(p)) => router::navigate(&format!("playlist/{}", p.id)),
                Ok(None) => player::toasts().notify(&tr("No mix found for the current track")),
                Err(e) => {
                    player::toasts().notify(&tr("An error occurred while fetching the track mix"));
                    log::error!("error while fetching track mix error={e:#}");
                }
            }
        });
    });
    let share = gtk::Button::from_icon_name("share-alt-symbolic").tooltip(&tr("Copy Track URL")).class("flat");
    sensitive_if_loaded(&share);
    share.connect_clicked(|_| {
        let url = player::track_changed().with(|t| t.as_ref().map(|e| e.track.url()));
        if let (Some(url), Some(d)) = (url, gdk::Display::default()) {
            d.clipboard().set_text(&format!("{url}?u"));
            player::toasts().notify(&tr("Copied track URL to clipboard"));
        }
    });
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.set_homogeneous(true);
    for action in [volume.upcast_ref::<gtk::Widget>(), album.upcast_ref(), artist_bin.upcast_ref(), mix.upcast_ref(), share.upcast_ref(), super::handoff::send_to_button().upcast_ref()] {
        action.set_halign(gtk::Align::Center);
        row.append(action);
    }
    row
}

fn truncate_float(f: f64, precision: usize) -> String {
    let mut s = format!("{f:.precision$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

struct QualityTier {
    name: &'static str,
    badge: &'static str,
    detail: &'static str,
    logo: &'static str,
}

fn quality_tier(quality: TrackQuality) -> QualityTier {
    match quality {
        TrackQuality::HighResLossless => QualityTier { name: "Hi-Res", badge: "Hi-Res Lossless", detail: "Up to 24-bit/192 kHz FLAC", logo: "hires" },
        TrackQuality::Lossless => QualityTier { name: "CD", badge: "CD Quality", detail: "16-bit/44.1 kHz FLAC", logo: "cd" },
        TrackQuality::High => QualityTier { name: "AAC", badge: "AAC 320", detail: "320 kbps AAC", logo: "aac" },
        TrackQuality::Lossy => QualityTier { name: "AAC", badge: "AAC 96", detail: "96 kbps AAC", logo: "aac" },
    }
}

fn set_quality_logo(image: &gtk::Image, tier: &QualityTier) {
    let resource = format!("/dev/dergs/Tonearm/quality/{}.png", tier.logo);
    if image.resource().as_deref() == Some(&resource) {
        return;
    }
    image.set_resource(Some(&resource));
    if tier.logo == "hires" {
        image.remove_css_class("quality-monochrome");
    } else {
        image.add_css_class("quality-monochrome");
    }
}

fn quality_entry(quality: TrackQuality, popover: &gtk::Popover) -> (gtk::Button, gtk::Image) {
    let tier = quality_tier(quality);
    let logo = gtk::Image::new();
    logo.set_pixel_size(30);
    set_quality_logo(&logo, &tier);
    let title = label(tier.name).class("heading").halign(gtk::Align::Start);
    let detail = label(&tr(tier.detail)).class("caption").class("dimmed").halign(gtk::Align::Start);
    let texts = spacing(vstack(&[title.upcast_ref(), detail.upcast_ref()]), 2).hexp(true);
    let check = gtk::Image::from_icon_name("object-select-symbolic").class("accent");
    let button = gtk::Button::new().class("flat").vpadding(8);
    button.set_accessible_role(gtk::AccessibleRole::Radio);
    button.set_child(Some(&spacing(hstack(&[logo.upcast_ref(), texts.upcast_ref(), check.upcast_ref()]), 12)));
    let popover = popover.downgrade();
    button.connect_clicked(move |_| {
        settings::set_audio_quality(quality);
        if let Some(popover) = popover.upgrade() {
            popover.popdown();
        }
    });
    (button, check)
}

/// Guest scrub: quiet time before the last dragged position is sent.
const SCRUB_DEBOUNCE: Duration = Duration::from_millis(250);

/// Position, (session, host track) it is for, and the pending timer.
type PendingScrub = (Duration, Option<(u64, String)>, glib::SourceId);

thread_local! {
    /// Guest scrub waiting to be sent: position, the session and host track it is for,
    /// and its pending timer.
    static SCRUB: std::cell::RefCell<Option<PendingScrub>> = const { std::cell::RefCell::new(None) };
}

/// Extrapolates playback position between 250 ms GStreamer polls for vsync-smooth scrubbing.
#[derive(Debug, Clone, Copy, Default)]
struct TimelineClock {
    position: Duration,
    duration: Duration,
    at: Option<Instant>,
}

impl TimelineClock {
    // Bounds extrapolation if the 250 ms playback poll pauses or lags.
    const MAX_EXTRAPOLATION: Duration = Duration::from_millis(500);

    fn sync(&mut self, position: Duration, duration: Duration, advancing: bool, now: Instant) {
        self.position = position;
        self.duration = duration;
        self.at = advancing.then_some(now);
    }

    fn position_at(&self, now: Instant) -> Duration {
        let Some(at) = self.at else {
            return self.position;
        };
        let elapsed = now.saturating_duration_since(at).min(Self::MAX_EXTRAPOLATION);
        self.position.saturating_add(elapsed).min(self.duration.max(self.position))
    }

    fn percent_at(&self, now: Instant) -> f64 {
        if self.duration.is_zero() {
            return 0.0;
        }
        (100.0 * self.position_at(now).as_secs_f64() / self.duration.as_secs_f64()).clamp(0.0, 100.0)
    }
}

fn track_timeline() -> gtk::Box {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_increments(1.0, 1.0);
    scale.set_draw_value(false);
    let scale = scale.class("scrubber").hexp(true).background("transparent").hpadding(0);
    let sync = |s: &gtk::Scale| s.set_sensitive(is_controllable().get() && !crate::live::peer_offline().get());
    on_state(is_controllable(), &scale, move |s, _| sync(s));
    on_state(crate::live::peer_offline(), &scale, move |s, _| sync(s));
    scale.connect_change_value(|_, _, f| {
        if crate::live::refuses_offline() {
            return glib::Propagation::Stop;
        }
        // Guests with control ask the host to seek everyone; otherwise
        // refused. A drag emits many values: send only the last one, once
        // the scrubber has been still for a moment (the command budget is
        // small and every host seek flushes its pipeline).
        if crate::live::is_guest() {
            let d = player::playback_state_changed().get().duration;
            SCRUB.with(|s| {
                if let Some((_, _, id)) = s.borrow_mut().take() {
                    id.remove();
                }
                let id = glib::timeout_add_local_once(SCRUB_DEBOUNCE, || {
                    // Dropped if the session or the host's track changed meanwhile.
                    if let Some((to, track, _)) = SCRUB.with(|s| s.borrow_mut().take())
                        && track.is_some()
                        && crate::live::host_track() == track
                    {
                        crate::live::user_seek(to);
                    }
                });
                *s.borrow_mut() = Some((d.mul_f64((f / 100.0).clamp(0.0, 1.0)), crate::live::host_track(), id));
            });
            return glib::Propagation::Stop;
        }
        player::seek_to_percent(f);
        glib::Propagation::Proceed
    });
    let position = label("00:00").class("caption").class("numeric").class("dimmed");
    let duration = label("00:00").class("caption").class("numeric").class("dimmed");
    let dw = duration.downgrade();
    on_state(player::track_changed(), &duration, |d, ev| {
        d.set_text(&ev.as_ref().map_or_else(|| "00:00".into(), |e| format_duration(e.track.duration())));
    });
    let sw = scale.downgrade();
    let clock = Rc::new(Cell::new(TimelineClock::default()));
    let tick = Rc::new(Cell::new(None::<gtk::TickCallbackId>));
    let shown_secs = Rc::new(Cell::new(None));
    on_state(player::playback_state_changed(), &position, move |pos_label, ps| {
        let now = Instant::now();
        let advancing = ps.status == PlaybackStatus::Playing && !ps.loading && !ps.buffering && !ps.duration.is_zero();
        let mut state = clock.get();
        state.sync(ps.position, ps.duration, advancing, now);
        clock.set(state);
        let secs = ps.position.as_secs();
        if shown_secs.get() != Some(secs) {
            pos_label.set_text(&format_duration(ps.position));
            shown_secs.set(Some(secs));
        }
        if !ps.duration.is_zero()
            && let Some(dur_label) = dw.upgrade()
        {
            dur_label.set_text(&format_duration(ps.duration));
        }
        let Some(scale) = sw.upgrade() else {
            if let Some(id) = tick.take() {
                id.remove();
            }
            return;
        };
        // A stop (zero duration) resets even mid-drag: no later update would move the thumb back.
        if ps.duration.is_zero() || !scale.has_css_class("dragging") {
            scale.set_value(state.percent_at(now));
        }
        if advancing {
            let id = tick.take().unwrap_or_else(|| {
                let clock = Rc::clone(&clock);
                let tick = Rc::clone(&tick);
                let shown_secs = Rc::clone(&shown_secs);
                let pos_weak = pos_label.downgrade();
                scale.add_tick_callback(move |scale, _| {
                    let state = clock.get();
                    if state.at.is_none() {
                        tick.set(None);
                        return glib::ControlFlow::Break;
                    }
                    let now = Instant::now();
                    if !scale.has_css_class("dragging") {
                        scale.set_value(state.percent_at(now));
                        let pos = state.position_at(now);
                        let secs = pos.as_secs();
                        if shown_secs.get() != Some(secs)
                            && let Some(pos_label) = pos_weak.upgrade()
                        {
                            pos_label.set_text(&format_duration(pos));
                            shown_secs.set(Some(secs));
                        }
                    }
                    // Polls stopped: the clock is capped, so stop ticking until the next sync restarts it.
                    if state.at.is_some_and(|at| now.saturating_duration_since(at) >= TimelineClock::MAX_EXTRAPOLATION) {
                        tick.set(None);
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                })
            });
            tick.set(Some(id));
        } else if let Some(id) = tick.take() {
            id.remove();
        }
    });
    let row = gtk::CenterBox::new();
    row.set_start_widget(Some(&position));
    row.set_center_widget(Some(&quality_picker()));
    row.set_end_widget(Some(&duration));
    for widget in [scale.upcast_ref::<gtk::Widget>(), position.upcast_ref(), duration.upcast_ref()] {
        on_state(is_track_loaded(), widget, |widget, loaded| widget.set_visible(*loaded));
    }
    vstack(&[scale.upcast_ref(), row.upcast_ref()])
}

fn quality_picker() -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    let heading = label(&tr("Maximum quality")).class("caption-heading").class("dimmed").halign(gtk::Align::Start).mstart(10).vmargin(6);
    let entries = vstack(&[heading.upcast_ref()]);
    let options = [TrackQuality::HighResLossless, TrackQuality::Lossless, TrackQuality::High, TrackQuality::Lossy].map(|quality| {
        let (button, check) = quality_entry(quality, &popover);
        entries.append(&button);
        (quality, button, check)
    });
    popover.set_child(Some(&entries));

    let logo = gtk::Image::new();
    logo.set_pixel_size(20);
    let text = label("").class("caption-heading");
    text.set_ellipsize(pango::EllipsizeMode::End);
    let mb = gtk::MenuButton::new().class("quality-selector").class("flat").tooltip(&tr("Maximum quality"));
    mb.set_direction(gtk::ArrowType::Up);
    mb.set_child(Some(&spacing(hstack(&[logo.upcast_ref(), text.upcast_ref()]), 8)));
    mb.set_always_show_arrow(true);
    let details = Rc::new(Cell::new(false));
    let refresh = {
        let (logo, text, details) = (logo.downgrade(), text.downgrade(), Rc::clone(&details));
        move || {
            let (Some(logo), Some(text)) = (logo.upgrade(), text.upgrade()) else { return };
            let loaded = is_track_loaded().get();
            let tier = quality_tier(if loaded { player::playback_quality_changed().get() } else { settings::audio_quality() });
            set_quality_logo(&logo, &tier);
            if loaded && details.get() {
                let stream = player::audio_stream_quality().get();
                text.set_text(&match stream.codec.0.as_str() {
                    player::quality::CODEC_AAC => format!("{} kbps AAC", truncate_float(f64::from(stream.bit_rate) / 1000.0, 1)),
                    player::quality::CODEC_FLAC => format!("{}-bit/{} kHz FLAC", stream.bit_depth, truncate_float(f64::from(stream.sample_rate) / 1000.0, 1)),
                    _ => "N/A".into(),
                });
            } else {
                text.set_text(&tr(tier.badge));
            }
        }
    };
    let sync_selection = move || {
        let maximum = settings::audio_quality();
        for (quality, button, check) in &options {
            let selected = *quality == maximum;
            check.set_opacity(if selected { 1.0 } else { 0.0 });
            button.update_state(&[gtk::accessible::State::Checked(if selected { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False })]);
        }
    };
    let update = refresh.clone();
    on_state_lazy(player::playback_quality_changed(), &mb, move |_, _| update());
    let update = refresh.clone();
    on_state_lazy(player::audio_stream_quality(), &mb, move |_, _| update());
    let update = refresh.clone();
    let preferences = settings::player();
    let sync = sync_selection.clone();
    let handler = preferences.connect_changed(Some("audio-quality"), move |_, _| {
        sync();
        update();
        if is_track_loaded().get() {
            player::toasts().notify(&tr("Playback quality saved. Changes will be applied on next track change"));
        }
    });
    mb.add_weak_ref_notify_local(move || preferences.disconnect(handler));
    sync_selection();
    let update = refresh.clone();
    on_state(is_track_loaded(), &mb, move |_, _| update());
    let toggle: Rc<dyn Fn()> = Rc::new(move || {
        if is_track_loaded().get() {
            details.set(!details.get());
            refresh();
        }
    });
    mb.set_popover(Some(&popover));
    let click = gtk::GestureClick::new();
    click.set_button(3);
    let t1 = Rc::clone(&toggle);
    click.connect_pressed(move |_, _, _, _| t1());
    mb.add_controller(click);
    let long = gtk::GestureLongPress::new();
    let pressed = Rc::new(Cell::new(false));
    let (t2, p2) = (Rc::clone(&toggle), Rc::clone(&pressed));
    long.connect_pressed(move |_, _, _| {
        p2.set(true);
        t2();
    });
    let mbw = mb.downgrade();
    long.connect_end(move |_, _| {
        if pressed.get()
            && let Some(m) = mbw.upgrade()
        {
            m.set_active(false);
        }
        pressed.set(false);
    });
    mb.add_controller(long);
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    key.connect_key_pressed(move |_, k, _, _| {
        if k == gdk::Key::space || k == gdk::Key::KP_Space {
            toggle();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    mb.add_controller(key);
    mb
}

fn control_button(icon: &str) -> gtk::Button {
    gtk::Button::from_icon_name(icon).min_height(34).min_width(34).class("flat").valign(gtk::Align::Center)
}

fn show_toggle(b: &gtk::Button, on: bool) {
    if on {
        b.add_css_class("on");
    } else {
        b.remove_css_class("on");
    }
    b.update_state(&[gtk::accessible::State::Pressed(if on { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False })]);
}

fn controls() -> gtk::Box {
    crate::ui::dsl::add_css(include_str!("../toggle_tile.css"));
    let shuffle = control_button("playlist-shuffle-symbolic").class("toggle-tile");
    shuffle.set_accessible_role(gtk::AccessibleRole::ToggleButton);
    shuffle.set_action_name(Some("win.player.shuffle"));
    on_state(player::shuffle_state_changed(), &shuffle, |b, on| {
        show_toggle(b, *on);
        b.set_tooltip_text(Some(&if *on { tr("Disable Shuffle") } else { tr("Enable Shuffle") }));
    });
    let prev = control_button("skip-backward-large-symbolic").tooltip(&tr("Previous"));
    prev.set_action_name(Some("win.player.previous"));
    let next = control_button("skip-forward-large-symbolic").tooltip(&tr("Next"));
    next.set_action_name(Some("win.player.next"));
    for (b, icon) in [(&prev, "skip-backward-large-symbolic"), (&next, "skip-forward-large-symbolic")] {
        b.set_child(Some(&offline::slashed(&gtk::Image::from_icon_name(icon))));
        // A custom child drops the class that gives icon buttons their padding.
        b.add_css_class("image-button");
        offline::dim_while_offline(b);
    }
    let repeat = control_button("playlist-repeat-symbolic").class("toggle-tile");
    repeat.set_accessible_role(gtk::AccessibleRole::ToggleButton);
    repeat.set_action_name(Some("win.player.repeat"));
    on_state(player::repeat_mode_changed(), &repeat, |b, m| {
        let (on, icon, tip) = match m {
            RepeatMode::None => (false, "playlist-repeat-symbolic", tr("Repeat Queue")),
            RepeatMode::Queue => (true, "playlist-repeat-symbolic", tr("Repeat Track")),
            RepeatMode::Track => (true, "playlist-repeat-song-symbolic", tr("Disable Repeat")),
        };
        show_toggle(b, on);
        b.set_icon_name(icon);
        b.set_tooltip_text(Some(&tip));
    });
    let pp = gtk::Button::new().class("opaque").class("player-play").class("circular").valign(gtk::Align::Center);
    pp.set_size_request(56, 56);
    pp.set_action_name(Some("win.player.play-pause"));
    let pause_icon = gtk::Image::from_icon_name("pause-symbolic");
    pause_icon.set_pixel_size(24);
    let play_icon = gtk::Image::from_icon_name("play-symbolic");
    play_icon.set_pixel_size(24);
    let spinner = adw::Spinner::new();
    spinner.set_size_request(24, 24);
    let face = adw::Bin::new();
    face.set_child(Some(&play_icon));
    pp.set_child(Some(&offline::slashed(&face)));
    offline::dim_while_offline(&pp);
    let update = move |b: &gtk::Button, ps: &player::PlaybackState| {
        let icon = if ps.status == PlaybackStatus::Playing {
            b.set_tooltip_text(Some(&tr("Pause")));
            pause_icon.clone().upcast::<gtk::Widget>()
        } else {
            b.set_tooltip_text(Some(&tr("Play")));
            play_icon.clone().upcast()
        };
        if ps.loading {
            b.set_sensitive(false);
            face.set_child(Some(&spinner));
        } else {
            b.set_sensitive(true);
            face.set_child(Some(&icon));
        }
    };
    on_state(player::playback_state_changed(), &pp, update);
    spacer_box(&[shuffle.upcast_ref(), prev.upcast_ref(), pp.upcast_ref(), next.upcast_ref(), repeat.upcast_ref()])
}

fn spacer_box(items: &[&gtk::Widget]) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 0).hexp(true);
    for (i, w) in items.iter().enumerate() {
        if i > 0 {
            b.append(&spacer().vexp(false));
        }
        b.append(*w);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_returns_exact_position() {
        let t0 = Instant::now();
        let mut clock = TimelineClock::default();
        clock.sync(Duration::from_secs(30), Duration::from_secs(120), false, t0);
        assert_eq!(clock.position_at(t0 + Duration::from_secs(5)), Duration::from_secs(30));
        assert!((clock.percent_at(t0 + Duration::from_secs(5)) - 25.0).abs() < 1e-9);
    }

    #[test]
    fn playing_extrapolates_smoothly() {
        let t0 = Instant::now();
        let mut clock = TimelineClock::default();
        clock.sync(Duration::from_secs(10), Duration::from_secs(100), true, t0);
        let at = t0 + Duration::from_millis(125);
        assert_eq!(clock.position_at(at), Duration::from_millis(10_125));
        assert!((clock.percent_at(at) - 10.125).abs() < 1e-9);
    }

    #[test]
    fn extrapolation_clamps_at_max() {
        let t0 = Instant::now();
        let mut clock = TimelineClock::default();
        clock.sync(Duration::from_secs(10), Duration::from_secs(100), true, t0);
        let at = t0 + Duration::from_secs(5);
        assert_eq!(clock.position_at(at), Duration::from_secs(10) + TimelineClock::MAX_EXTRAPOLATION);
    }

    #[test]
    fn extrapolation_clamps_at_duration() {
        let t0 = Instant::now();
        let mut clock = TimelineClock::default();
        clock.sync(Duration::from_millis(99_800), Duration::from_secs(100), true, t0);
        let at = t0 + Duration::from_millis(400);
        assert_eq!(clock.position_at(at), Duration::from_secs(100));
        assert!((clock.percent_at(at) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn zero_duration_yields_zero_percent() {
        let t0 = Instant::now();
        let mut clock = TimelineClock::default();
        clock.sync(Duration::from_secs(5), Duration::ZERO, false, t0);
        assert!(clock.percent_at(t0).abs() < f64::EPSILON);
    }
}
