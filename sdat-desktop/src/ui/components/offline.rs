//! Offline indicators: a pill at the content's left edge with the services the
//! app can't reach, and the red slash over the controls the Listen Together
//! lock pauses.
use std::cell::Cell;
use std::f64::consts::{PI, TAU};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{cairo, gdk};
use tonearm_core::diag::{ServiceHealth, service_health, set_service_health_listener};

use crate::i18n::{tr, trf};
use crate::ui::dsl::on_state;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Tidal,
    ListenTogether,
    LastFm,
    ListenBrainz,
}

const SERVICES: [Service; 4] = [Service::Tidal, Service::ListenTogether, Service::LastFm, Service::ListenBrainz];

const LASTFM: &str = "M10.584 17.21l-.88-2.392s-1.43 1.594-3.573 1.594c-1.897 0-3.244-1.649-3.244-4.288 0-3.382 1.704-4.591 3.381-4.591 2.42 0 3.189 1.567 3.849 3.574l.88 2.749c.88 2.666 2.529 4.81 7.285 4.81 3.409 0 5.718-1.044 5.718-3.793 0-2.227-1.265-3.381-3.63-3.931l-1.758-.385c-1.21-.275-1.567-.77-1.567-1.595 0-.934.742-1.484 1.952-1.484 1.32 0 2.034.495 2.144 1.677l2.749-.33c-.22-2.474-1.924-3.492-4.729-3.492-2.474 0-4.893.935-4.893 3.932 0 1.87.907 3.051 3.189 3.601l1.87.44c1.402.33 1.869.907 1.869 1.704 0 1.017-.99 1.43-2.86 1.43-2.776 0-3.93-1.457-4.59-3.464l-.907-2.75c-1.155-3.573-2.997-4.893-6.653-4.893C2.144 5.333 0 7.89 0 12.233c0 4.18 2.144 6.434 5.993 6.434 3.106 0 4.591-1.457 4.591-1.457z";
/// `ListenBrainz`'s split hexagon, simplified to stay crisp at icon size.
const LISTENBRAINZ: &str = "M11 2.5L2.5 7.4v9.2l8.5 4.9zM13 2.5l8.5 4.9v9.2L13 21.5z";

impl Service {
    fn label(self) -> String {
        match self {
            Self::Tidal => "TIDAL".into(),
            Self::ListenTogether => tr("Listen Together"),
            Self::LastFm => "Last.fm".into(),
            Self::ListenBrainz => "ListenBrainz".into(),
        }
    }
}

/// The services to show as unreachable; `configured` tells whether a
/// scrobbler is on and signed in.
pub fn offline_services(online: bool, health: ServiceHealth, peer_offline: bool, configured: &impl Fn(Service) -> bool) -> Vec<Service> {
    SERVICES
        .into_iter()
        .filter(|&s| match s {
            Service::Tidal => !online || health.tidal_offline,
            Service::ListenTogether => peer_offline,
            Service::LastFm => (!online || health.lastfm_offline) && configured(s),
            Service::ListenBrainz => (!online || health.listenbrainz_offline) && configured(s),
        })
        .collect()
}

fn current() -> Vec<Service> {
    offline_services(crate::connectivity::online().get(), service_health(), crate::live::peer_offline().get(), &|s| match s {
        Service::LastFm => crate::scrobbling::lastfm_configured(),
        Service::ListenBrainz => crate::scrobbling::listenbrainz_configured(),
        Service::Tidal | Service::ListenTogether => true,
    })
}

fn load_style() {
    thread_local!(static LOADED: Cell<bool> = const { Cell::new(false) });
    let Some(display) = gdk::Display::default() else { return };
    if LOADED.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("offline.css"));
    gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

/// The pill, hidden while everything is reachable. Updates immediately on
/// network changes, Listen Together peer changes, service-health transitions
/// and scrobbler setting changes.
pub fn pill() -> gtk::Revealer {
    load_style();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let glyphs: Vec<(Service, gtk::DrawingArea)> = SERVICES.into_iter().map(|s| (s, glyph(s))).collect();
    for (_, g) in &glyphs {
        column.append(g);
    }
    let button = gtk::Button::new();
    button.add_css_class("offline-pill");
    button.set_child(Some(&column));
    button.connect_clicked(|b| {
        if let Some(text) = b.tooltip_text() {
            crate::player::toasts().notify(&text.to_string());
        }
    });
    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::SlideRight);
    revealer.set_halign(gtk::Align::Start);
    revealer.set_valign(gtk::Align::Center);
    revealer.set_child(Some(&button));
    let refresh: Rc<dyn Fn(&gtk::Revealer)> = Rc::new(move |r| {
        let offline = current();
        // The last services stay drawn while the pill slides away.
        if !offline.is_empty() {
            for (s, g) in &glyphs {
                g.set_visible(offline.contains(s));
            }
            let names: Vec<String> = offline.iter().map(|s| s.label()).collect();
            button.set_tooltip_text(Some(&trf("Offline: %s", &[&names.join(", ")])));
        }
        r.set_reveal_child(!offline.is_empty());
    });
    let (r1, r2, r3, r4) = (Rc::clone(&refresh), Rc::clone(&refresh), Rc::clone(&refresh), Rc::clone(&refresh));
    on_state(crate::connectivity::online(), &revealer, move |r, _| r1(r));
    on_state(crate::live::peer_offline(), &revealer, move |r, _| r2(r));
    let scrobbling = crate::settings::scrobbling();
    let weak_settings = revealer.downgrade();
    let settings_handler = scrobbling.connect_changed(None, move |_, key| {
        if matches!(key, "enable-lastfm" | "lastfm-token" | "enable-listenbrainz" | "listenbrainz-token")
            && let Some(r) = weak_settings.upgrade()
        {
            r3(&r);
        }
    });
    let (tx, rx) = async_channel::unbounded::<()>();
    set_service_health_listener(Some(Arc::new(move || {
        let _ = tx.try_send(());
    })));
    let weak = revealer.downgrade();
    glib::spawn_future_local(async move {
        while rx.recv().await.is_ok() {
            let Some(r) = weak.upgrade() else { break };
            r4(&r);
        }
    });
    refresh(&revealer);
    let settings_handler = Cell::new(Some(settings_handler));
    revealer.connect_destroy(move |_| {
        if let Some(id) = settings_handler.take() {
            scrobbling.disconnect(id);
        }
        set_service_health_listener(None);
    });
    revealer
}

fn glyph(service: Service) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::new();
    a.set_content_width(18);
    a.set_content_height(18);
    a.add_css_class("offline-glyph");
    a.set_draw_func(move |a, cr, w, h| draw_glyph(cr, service, &a.color(), f64::from(w), f64::from(h)));
    a
}

/// `child` with a red slash over it while the Listen Together peer is out of reach.
pub fn slashed(child: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    load_style();
    let slash = gtk::DrawingArea::new();
    slash.add_css_class("offline-slash");
    slash.set_can_target(false);
    slash.set_draw_func(|a, cr, w, h| draw_slash(cr, &a.color(), f64::from(w), f64::from(h)));
    let o = gtk::Overlay::new();
    o.set_child(Some(child));
    o.add_overlay(&slash);
    on_state(crate::live::peer_offline(), &slash, |s, off| s.set_visible(*off));
    o
}

/// Dims `w` while the Listen Together peer is out of reach.
pub fn dim_while_offline(w: &impl IsA<gtk::Widget>) {
    load_style();
    on_state(crate::live::peer_offline(), w.upcast_ref::<gtk::Widget>(), |w, off| {
        if *off {
            w.add_css_class("peer-offline");
        } else {
            w.remove_css_class("peer-offline");
        }
    });
}

/// The Listen Together icon: struck through and pulsing in red while the peer
/// is out of reach.
pub fn live_icon(name: &str) -> gtk::Overlay {
    let image = gtk::Image::from_icon_name(name);
    on_state(crate::live::peer_offline(), &image, |i, off| {
        if *off {
            i.add_css_class("offline-live");
        } else {
            i.remove_css_class("offline-live");
        }
    });
    slashed(&image)
}

// Cairo reports errors only for a broken context, which a later draw replaces.
fn fill(cr: &cairo::Context) {
    if let Err(e) = cr.fill() {
        log::debug!("offline glyph fill error={e}");
    }
}

fn stroke(cr: &cairo::Context) {
    if let Err(e) = cr.stroke() {
        log::debug!("offline glyph stroke error={e}");
    }
}

fn draw_glyph(cr: &cairo::Context, service: Service, color: &gdk::RGBA, w: f64, h: f64) {
    let unit = w.min(h) / 24.0;
    let saved = cr.matrix();
    cr.translate((w - 24.0 * unit) / 2.0, (h - 24.0 * unit) / 2.0);
    cr.scale(unit, unit);
    cr.set_source_color(color);
    match service {
        Service::Tidal => {
            for (x, y) in [(4.0, 8.0), (12.0, 8.0), (20.0, 8.0), (12.0, 16.0)] {
                cr.move_to(x, y - 4.0);
                cr.line_to(x + 4.0, y);
                cr.line_to(x, y + 4.0);
                cr.line_to(x - 4.0, y);
                cr.close_path();
            }
            fill(cr);
        }
        Service::LastFm => {
            svg_path(cr, LASTFM);
            fill(cr);
        }
        Service::ListenBrainz => {
            svg_path(cr, LISTENBRAINZ);
            fill(cr);
        }
        Service::ListenTogether => {
            cr.arc(12.0, 12.0, 2.5, 0.0, TAU);
            fill(cr);
            cr.set_line_width(2.0);
            cr.set_line_cap(cairo::LineCap::Round);
            for radius in [6.5, 10.5] {
                for side in [0.0, PI] {
                    cr.new_sub_path();
                    cr.arc(12.0, 12.0, radius, side - PI / 4.0, side + PI / 4.0);
                }
            }
            stroke(cr);
        }
    }
    cr.set_matrix(saved);
}

/// A diagonal slash, top left to bottom right.
fn draw_slash(cr: &cairo::Context, color: &gdk::RGBA, w: f64, h: f64) {
    let reach = w.min(h) * 0.38;
    let width = (w.min(h) / 10.0).max(1.5);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.move_to(w / 2.0 - reach, h / 2.0 - reach);
    cr.line_to(w / 2.0 + reach, h / 2.0 + reach);
    cr.set_source_color(color);
    cr.set_line_width(width);
    stroke(cr);
}

/// The commands of an SVG path, each with its numbers. A minus or a second
/// dot starts the next number: "2.034.495" is 2.034 and 0.495.
fn segments(d: &str) -> Vec<(char, Vec<f64>)> {
    let bytes = d.as_bytes();
    let mut out: Vec<(char, Vec<f64>)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() {
            out.push((char::from(c), Vec::new()));
            i += 1;
        } else if c == b'-' || c == b'.' || c.is_ascii_digit() {
            let mut end = i + usize::from(c == b'-');
            let mut dot = false;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || (bytes[end] == b'.' && !dot)) {
                dot |= bytes[end] == b'.';
                end += 1;
            }
            if let Some((_, args)) = out.last_mut() {
                args.push(d[i..end].parse().unwrap_or(0.0));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

fn is_relative_svg_cmd(cmd: char) -> bool {
    cmd.is_ascii_lowercase()
}

/// Traces an SVG path in a 24×24 view box: M L H V C S Z, absolute and relative.
fn svg_path(cr: &cairo::Context, d: &str) {
    let (mut cur, mut start, mut control) = ((0.0, 0.0), (0.0, 0.0), None::<(f64, f64)>);
    for (cmd, args) in segments(d) {
        let lower = cmd.to_ascii_lowercase();
        let relative = is_relative_svg_cmd(cmd);
        let arity = match lower {
            'm' | 'l' => 2,
            'h' | 'v' => 1,
            'c' => 6,
            's' => 4,
            _ => 0,
        };
        if arity == 0 {
            cr.close_path();
            cur = start;
            control = None;
            continue;
        }
        for (i, a) in args.chunks_exact(arity).enumerate() {
            let origin = cur;
            let at = move |x: f64, y: f64| if relative { (origin.0 + x, origin.1 + y) } else { (x, y) };
            match lower {
                'm' if i == 0 => {
                    cur = at(a[0], a[1]);
                    start = cur;
                    cr.move_to(cur.0, cur.1);
                    control = None;
                }
                'm' | 'l' => {
                    cur = at(a[0], a[1]);
                    cr.line_to(cur.0, cur.1);
                    control = None;
                }
                'h' => {
                    cur = (if relative { origin.0 + a[0] } else { a[0] }, origin.1);
                    cr.line_to(cur.0, cur.1);
                    control = None;
                }
                'v' => {
                    cur = (origin.0, if relative { origin.1 + a[0] } else { a[0] });
                    cr.line_to(cur.0, cur.1);
                    control = None;
                }
                'c' => {
                    let (c1, c2, end) = (at(a[0], a[1]), at(a[2], a[3]), at(a[4], a[5]));
                    cr.curve_to(c1.0, c1.1, c2.0, c2.1, end.0, end.1);
                    cur = end;
                    control = Some(c2);
                }
                _ => {
                    let c1 = control.map_or(origin, |c| (2.0 * origin.0 - c.0, 2.0 * origin.1 - c.1));
                    let (c2, end) = (at(a[0], a[1]), at(a[2], a[3]));
                    cr.curve_to(c1.0, c1.1, c2.0, c2.1, end.0, end.1);
                    cur = end;
                    control = Some(c2);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEALTHY: ServiceHealth = ServiceHealth { tidal_offline: false, lastfm_offline: false, listenbrainz_offline: false };

    #[test]
    fn nothing_shows_while_everything_is_reachable() {
        assert_eq!(offline_services(true, HEALTHY, false, &|_| true), Vec::new());
    }

    #[test]
    fn svg_lowercase_commands_are_relative_and_uppercase_absolute() {
        assert!(is_relative_svg_cmd('l'));
        assert!(is_relative_svg_cmd('m'));
        assert!(!is_relative_svg_cmd('L'));
        assert!(!is_relative_svg_cmd('M'));
    }

    #[test]
    fn scrobblers_show_only_when_configured() {
        assert_eq!(offline_services(false, HEALTHY, false, &|_| false), vec![Service::Tidal]);
        assert_eq!(offline_services(false, HEALTHY, true, &|_| true), SERVICES.to_vec());
        let health = ServiceHealth { lastfm_offline: true, listenbrainz_offline: true, ..HEALTHY };
        assert_eq!(offline_services(true, health, false, &|s| s == Service::LastFm), vec![Service::LastFm]);
    }

    #[test]
    fn path_numbers_split_on_minus_and_second_dot() {
        assert_eq!(segments("M1 2l-.5.25 2.034.495z"), vec![('M', vec![1.0, 2.0]), ('l', vec![-0.5, 0.25, 2.034, 0.495]), ('z', vec![])]);
    }
}
