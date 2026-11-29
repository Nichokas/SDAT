//! The Stats page's charts, drawn with cairo in the widget's own colours and the system accent.

use std::f64::consts::{PI, TAU};

use adw::prelude::*;
use gtk::{cairo, gdk};

use crate::ui::dsl::{W, label, vstack};

/// The genre lines, in the GNOME palette.
pub const SERIES: [&str; 5] = ["#3584e4", "#e66100", "#26a269", "#9141ac", "#c4a000"];

fn accent() -> gdk::RGBA {
    adw::StyleManager::default().accent_color_rgba()
}

fn with_alpha(c: &gdk::RGBA, a: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.red(), c.green(), c.blue(), c.alpha() * a)
}

fn area(height: i32, draw: impl Fn(&gtk::DrawingArea, &cairo::Context, f64, f64) + 'static) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::new();
    a.set_content_height(height);
    a.set_hexpand(true);
    a.set_draw_func(move |a, cr, w, h| draw(a, cr, f64::from(w), f64::from(h)));
    a
}

/// Draws a horizontal line across the full width, on the pixel grid.
fn grid_line(cr: &cairo::Context, fg: &gdk::RGBA, y: f64, w: f64) {
    cr.set_source_color(&with_alpha(fg, 0.1));
    cr.set_line_width(1.0);
    cr.move_to(0.0, y.round() + 0.5);
    cr.line_to(w, y.round() + 0.5);
    stroke(cr);
}

// Cairo reports errors only for a broken context, which a later draw replaces.
fn stroke(cr: &cairo::Context) {
    if let Err(e) = cr.stroke() {
        log::debug!("stats chart stroke error={e}");
    }
}

fn fill(cr: &cairo::Context) {
    if let Err(e) = cr.fill() {
        log::debug!("stats chart fill error={e}");
    }
}

#[expect(clippy::many_single_char_names, reason = "rectangle geometry")]
fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// The period's bars, busiest in the accent, with a label under each.
pub fn bars(values: Vec<u32>, labels: &[String], description: &str) -> gtk::Box {
    let max = values.iter().copied().max().unwrap_or(0);
    let peak = values.iter().position(|&v| v == max && max > 0);
    let n = values.len().max(1) as f64;
    let chart = area(140, move |a, cr, w, h| {
        let fg = a.color();
        let base = h - 1.0;
        for y in [base, base / 2.0, 1.0] {
            grid_line(cr, &fg, y, w);
        }
        let slot = w / n;
        let bar = (slot * 0.58).min(44.0);
        let accent = accent();
        // Only the tops are round: each bar runs on below the baseline, which the clip cuts off.
        cr.rectangle(0.0, 0.0, w, base);
        cr.clip();
        for (i, &v) in values.iter().enumerate() {
            let top = if max == 0 { 3.0 } else { (f64::from(v) / f64::from(max) * (h - 12.0)).max(3.0) };
            let x = slot * i as f64 + (slot - bar) / 2.0;
            cr.set_source_color(&if Some(i) == peak { accent } else { with_alpha(&accent, 0.4) });
            rounded(cr, x, base - top, bar, top + 8.0, (bar / 5.0).min(6.0));
            fill(cr);
        }
    });
    chart.update_property(&[gtk::accessible::Property::Label(description)]);
    // Each label is centred under its bar as the row is allocated: a label-wide column per day would not let a
    // month's 28 to 31 days fit a narrow window.
    let row = gtk::Overlay::new();
    row.set_child(Some(&label(" ").class("caption")));
    let n = labels.len().max(1) as f64;
    let mut marks = Vec::new();
    for (i, l) in labels.iter().enumerate().filter(|(_, l)| !l.is_empty()) {
        let text = label(l).class("dimmed").class("caption");
        row.add_overlay(&text);
        marks.push((text.upcast::<gtk::Widget>(), i as f64));
    }
    row.connect_get_child_position(move |row, child| {
        let &(_, i) = marks.iter().find(|(w, _)| w == child)?;
        let (_, width, ..) = child.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, ..) = child.measure(gtk::Orientation::Vertical, width);
        let full = f64::from(row.width());
        let x = (full / n * (i + 0.5) - f64::from(width) / 2.0).clamp(0.0, (full - f64::from(width)).max(0.0));
        Some(gdk::Rectangle::new(x.round() as i32, 0, width, height))
    });
    let b = vstack(&[chart.upcast_ref(), row.upcast_ref()]);
    b.set_spacing(6);
    b
}

/// The 24 hours as rays around a ring, midnight at the top; the busiest hour in the accent. `face` puts the
/// quarter hours and `center` around and inside the ring.
pub fn clock(hours: Vec<u32>, size: i32, face: Option<([String; 4], String, String)>, description: &str) -> gtk::Widget {
    let max = hours.iter().copied().max().unwrap_or(0);
    let peak = hours.iter().position(|&v| v == max && max > 0);
    let labelled = face.is_some();
    let chart = gtk::DrawingArea::new();
    chart.set_content_width(size);
    chart.set_content_height(size);
    chart.set_halign(gtk::Align::Center);
    chart.set_draw_func(move |a, cr, w, h| {
        let fg = a.color();
        let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let outer = cx.min(cy) - if labelled { 30.0 } else { 4.0 };
        let inner = outer * 0.42;
        cr.set_source_color(&with_alpha(&fg, 0.1));
        cr.set_line_width(1.0);
        for r in [outer, inner] {
            cr.new_sub_path();
            cr.arc(cx, cy, r, 0.0, TAU);
        }
        stroke(cr);
        let accent = accent();
        cr.set_line_width((outer / 17.0).clamp(4.0, 8.0));
        cr.set_line_cap(cairo::LineCap::Round);
        for (i, &v) in hours.iter().enumerate() {
            let angle = i as f64 / 24.0 * TAU - PI / 2.0;
            let len = if max == 0 { 2.0 } else { (f64::from(v) / f64::from(max) * (outer - inner - 10.0)).max(2.0) };
            let (r0, r1) = (inner + 6.0, inner + 6.0 + len);
            cr.set_source_color(&if Some(i) == peak { accent } else { with_alpha(&accent, 0.4) });
            cr.move_to(cx + angle.cos() * r0, cy + angle.sin() * r0);
            cr.line_to(cx + angle.cos() * r1, cy + angle.sin() * r1);
            stroke(cr);
        }
    });
    chart.update_property(&[gtk::accessible::Property::Label(description)]);
    let Some((quarters, center, caption)) = face else { return chart.upcast() };
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&chart));
    overlay.set_halign(gtk::Align::Center);
    let aligns = [(gtk::Align::Center, gtk::Align::Start), (gtk::Align::End, gtk::Align::Center), (gtk::Align::Center, gtk::Align::End), (gtk::Align::Start, gtk::Align::Center)];
    for (text, (h, v)) in quarters.iter().zip(aligns) {
        overlay.add_overlay(&label(text).class("dimmed").class("caption").halign(h).valign(v).margin(4));
    }
    let middle = vstack(&[label(&center).class("title-3").upcast_ref(), label(&caption).class("dimmed").class("caption").upcast_ref()])
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center);
    overlay.add_overlay(&middle);
    overlay.upcast()
}

/// Each genre's share over the periods. Shares are small parts of the whole, so the busiest genre sets the top.
pub fn lines(series: Vec<Vec<f32>>, description: &str) -> gtk::DrawingArea {
    let top = series.iter().flatten().copied().fold(0.0_f32, f32::max) * 1.1;
    let chart = area(170, move |a, cr, w, h| {
        let fg = a.color();
        let inset = 6.0;
        for y in [inset, h / 2.0, h - inset] {
            grid_line(cr, &fg, y, w);
        }
        if top <= 0.0 {
            return;
        }
        cr.set_line_width(3.0);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        for (s, values) in series.iter().enumerate().rev() {
            let points: Vec<(f64, f64)> = values
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let x = if values.len() == 1 { w / 2.0 } else { i as f64 * w / (values.len() - 1) as f64 };
                    (x, inset + f64::from(1.0 - v / top) * (h - 2.0 * inset))
                })
                .collect();
            cr.set_source_color(&gdk::RGBA::parse(SERIES[s % SERIES.len()]).unwrap_or(fg));
            smooth(cr, &points);
            stroke(cr);
        }
    });
    chart.update_property(&[gtk::accessible::Property::Label(description)]);
    chart
}

/// A Catmull-Rom curve through `p`; a single point is a dot.
#[expect(clippy::many_single_char_names, reason = "the curve's control points")]
fn smooth(cr: &cairo::Context, p: &[(f64, f64)]) {
    let Some(&(x0, y0)) = p.first() else { return };
    cr.move_to(x0, y0);
    if p.len() == 1 {
        cr.line_to(x0, y0);
    }
    for i in 0..p.len().saturating_sub(1) {
        let a = p[i.saturating_sub(1)];
        let (b, c) = (p[i], p[i + 1]);
        let d = *p.get(i + 2).unwrap_or(&c);
        cr.curve_to(b.0 + (c.0 - a.0) / 6.0, b.1 + (c.1 - a.1) / 6.0, c.0 - (d.0 - b.0) / 6.0, c.1 - (d.1 - b.1) / 6.0, c.0, c.1);
    }
}

/// A horizontal meter filled to `fraction`, with an optional marker for the previous period.
pub fn meter(fraction: f32, marker: Option<f32>, height: i32) -> gtk::DrawingArea {
    let fraction = f64::from(fraction.clamp(0.0, 1.0));
    let marker = marker.map(|m| f64::from(m.clamp(0.0, 1.0)));
    let pad = if marker.is_some() { 3.0 } else { 0.0 };
    let m = area(height + 2 * pad as i32, move |a, cr, w, h| {
        let fg = a.color();
        let bar = h - 2.0 * pad;
        cr.set_source_color(&with_alpha(&fg, 0.1));
        rounded(cr, 0.0, pad, w, bar, bar / 2.0);
        fill(cr);
        if fraction > 0.0 {
            cr.set_source_color(&accent());
            rounded(cr, 0.0, pad, (w * fraction).max(bar), bar, bar / 2.0);
            fill(cr);
        }
        if let Some(m) = marker {
            cr.set_source_color(&fg);
            rounded(cr, (w * m - 1.5).clamp(0.0, w - 3.0), 0.0, 3.0, h, 1.5);
            fill(cr);
        }
    });
    m.set_valign(gtk::Align::Center);
    m.hexp(true)
}

