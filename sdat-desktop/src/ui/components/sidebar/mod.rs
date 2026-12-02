//! Port of `components/sidebar`.
pub mod handoff;
pub mod live;
pub mod lyrics;
pub mod player_view;
pub mod queue;

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;

use crate::i18n::tr;
use crate::player::{self, PlaybackStatus};
use crate::ui::components::offline;
use crate::ui::dsl::{W, label, on_state, spacing, vstack, hstack, spacer};
use crate::imgutil;

/// Port of `MiniPlayer`.
/// Dims a playback button while listening to a host that does not allow
/// guest control (clicks would only show "The host controls playback"), and
/// while the Listen Together peer is out of reach.
fn lock_for_guests(b: &gtk::Button) {
    let normal = b.tooltip_text().map(|t| t.to_string());
    let update = move |b: &gtk::Button| {
        let offline = crate::live::peer_offline().get();
        let refused = crate::live::phase().get().is_guest() && !crate::live::guest_control().get();
        b.set_opacity(if offline || refused { 0.4 } else { 1.0 });
        let tip = if offline {
            Some(tr("Paused until both devices reconnect"))
        } else if refused {
            Some(tr("The host controls playback"))
        } else {
            normal.clone()
        };
        b.set_tooltip_text(tip.as_deref());
    };
    let (u, v) = (update.clone(), update.clone());
    on_state(crate::live::phase(), b, move |b, _| u(b));
    on_state(crate::live::guest_control(), b, move |b, _| v(b));
    on_state(crate::live::peer_offline(), b, move |b, _| update(b));
}

pub fn mini_player() -> adw::Bin {
    let cover = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
    cover.set_pixel_size(54);
    let frame = gtk::AspectFrame::new(0.5, 0.5, 1.0, true);
    frame.set_child(Some(&cover));
    let frame = frame.overflow_hidden().background("alpha(var(--view-fg-color), 0.1)").corner_radius(6);
    let title = label("").font_weight(600).halign(gtk::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let album = label("").class("dimmed").halign(gtk::Align::Start);
    album.set_ellipsize(pango::EllipsizeMode::End);
    let token = Rc::new(Cell::new(0u64));
    on_state(player::track_changed(), &cover, {
        let (title, album) = (title.downgrade(), album.downgrade());
        move |img, ev| {
            let mine = token.get().wrapping_add(1);
            token.set(mine);
            let Some(ev) = ev else {
                if let Some(t) = title.upgrade() {
                    t.set_text("");
                }
                if let Some(a) = album.upgrade() {
                    a.set_text("");
                }
                img.set_paintable(Some(&imgutil::missing_album()));
                return;
            };
            if let Some(t) = title.upgrade() {
                t.set_text(&ev.track.formatted_title());
            }
            if let Some(a) = album.upgrade() {
                a.set_text(ev.track.album.as_ref().map_or("", |a| a.title.as_str()));
            }
            img.set_paintable(Some(&imgutil::missing_album()));
            let c = ev.track.cover(80);
            if !c.has_static() {
                return;
            }
            let (w, tok) = (img.downgrade(), Rc::clone(&token));
            glib::spawn_future_local(async move {
                if let (Some(t), Some(i)) = (imgutil::fetch(&c.static_).await, w.upgrade())
                    && tok.get() == mine
                {
                    i.set_paintable(Some(&t));
                }
            });
        }
    });
    let texts = spacing(vstack(&[title.upcast_ref(), album.upcast_ref()]), 3).valign(gtk::Align::Center).halign(gtk::Align::Start).hexp(true);
    let spinner = adw::Spinner::new();
    // Image buttons by class: their custom child (for the offline slash) drops it.
    let pp = gtk::Button::new().tooltip(&tr("Play / Pause")).class("flat").class("image-button");
    let icon = gtk::Image::from_icon_name("play-symbolic");
    let face = adw::Bin::new();
    face.set_child(Some(&icon));
    pp.set_child(Some(&offline::slashed(&face)));
    pp.connect_clicked(|_| crate::live::user_play_pause());
    on_state(player::playback_state_changed(), &pp, move |b, ps| {
        b.set_sensitive(!ps.loading);
        if ps.loading {
            face.set_child(Some(&spinner));
        } else {
            icon.set_icon_name(Some(if ps.status == PlaybackStatus::Playing { "pause-symbolic" } else { "play-symbolic" }));
            face.set_child(Some(&icon));
        }
    });
    let next = gtk::Button::new().tooltip(&tr("Next")).class("flat").class("image-button");
    next.set_child(Some(&offline::slashed(&gtk::Image::from_icon_name("skip-forward-large-symbolic"))));
    next.set_action_name(Some("win.player.next"));
    on_state(player::playback_state_changed(), &next, |b, ps| b.set_sensitive(!ps.loading));
    lock_for_guests(&pp);
    lock_for_guests(&next);
    let buttons = spacing(hstack(&[pp.upcast_ref(), next.upcast_ref()]), 7).halign(gtk::Align::End).valign(gtk::Align::Center);
    let row = spacing(hstack(&[frame.upcast_ref(), texts.upcast_ref(), spacer().vexp(false).upcast_ref(), buttons.upcast_ref()]), 16)
        .padding(10)
        .margin(2)
        .background("alpha(var(--view-fg-color), 0.1)")
        .corner_radius(12);
    let bin = adw::Bin::new().margin(12);
    bin.set_child(Some(&row));
    bin
}

