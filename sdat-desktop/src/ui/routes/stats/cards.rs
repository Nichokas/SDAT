//! The Stats page's cards, each built from its section's data.

use std::rc::Rc;

use adw::prelude::*;
use chrono::{FixedOffset, NaiveDate};
use gtk::pango;
use tonearm_core::lastfm_stats::{Decade, Discovery, Genres, Item, Leaderboard, Listening, Mainstream, MatchKind, MusicalMatch, Overview, PeriodKind};

use super::charts;
use super::format::{self as fmt, RankBy};
use crate::ui::dsl::{W, hstack, label, spacing, vstack};
use crate::{imgutil, settings};

/// What every card formats with.
#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub kind: PeriodKind,
    /// Periods back from the current one.
    pub offset: u32,
    pub zone: FixedOffset,
    pub today: NaiveDate,
    /// Unix seconds.
    pub now: i64,
    pub is24: bool,
}

pub type Action = Rc<dyn Fn()>;

/// One section of the page: each loads, fails and retries on its own.
#[derive(Debug, Default)]
pub enum Load<T> {
    #[default]
    Loading,
    Failed(String),
    Ready(T),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            _ => None,
        }
    }
}

fn dim(text: &str) -> gtk::Label {
    label(text).class("dimmed").halign(gtk::Align::Start)
}

fn caption(text: &str) -> gtk::Label {
    dim(text).class("caption")
}

fn ellipsized(l: gtk::Label) -> gtk::Label {
    l.set_ellipsize(pango::EllipsizeMode::End);
    l.set_xalign(0.0);
    l
}

fn wrapped(l: gtk::Label) -> gtk::Label {
    // Aligned to the start, a wrapping label asks only for its longest word and wraps at every one.
    l.set_halign(gtk::Align::Fill);
    l.set_wrap(true);
    l.set_xalign(0.0);
    l
}

/// A card under `title` with `extras` beside it, and the content below.
pub fn card_with(title: Option<&str>, extras: &[&gtk::Widget]) -> gtk::Box {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12).class("card").class("stats-card");
    // Content that fills the card must not stretch the page: rows give their cards one height already.
    body.set_vexpand(false);
    if let Some(t) = title {
        let head = spacing(hstack(&[label(t).class("heading").halign(gtk::Align::Start).hexp(true).upcast_ref()]), 8);
        for e in extras {
            head.append(*e);
        }
        body.append(&head);
    }
    body
}

/// A card under `title` and the dimmed `trailing` note.
pub fn card(title: Option<&str>, trailing: Option<&str>) -> gtk::Box {
    match trailing {
        Some(n) => card_with(title, &[ellipsized(caption(n)).upcast_ref()]),
        None => card_with(title, &[]),
    }
}

/// A section's card: a spinner while it loads, the error and Retry when it failed, else `ready`.
pub fn section<T>(load: &Load<T>, title: &str, height: i32, retry: &Action, ready: impl FnOnce(&T) -> gtk::Widget) -> gtk::Widget {
    let body = card(Some(title), None);
    match load {
        Load::Ready(v) => return ready(v),
        Load::Loading => body.append(&adw::Spinner::new().size(32, 32).halign(gtk::Align::Center).valign(gtk::Align::Center).vexp(true).min_height(height)),
        Load::Failed(msg) => {
            let b = gtk::Button::with_label("Retry").valign(gtk::Align::Center);
            let r = Rc::clone(retry);
            b.connect_clicked(move |_| r());
            let row = spacing(hstack(&[wrapped(dim(msg)).hexp(true).upcast_ref(), b.upcast_ref()]), 12);
            body.append(&row.min_height(height.min(80)));
        }
    }
    body.upcast()
}

pub fn page_error(msg: &str, retry: &Action) -> gtk::Widget {
    let b = gtk::Button::with_label("Retry").class("pill").halign(gtk::Align::Center);
    let r = Rc::clone(retry);
    b.connect_clicked(move |_| r());
    adw::StatusPage::builder()
        .icon_name("network-error-symbolic")
        .title("Couldn’t load your stats")
        .description(msg)
        .child(&b)
        .build()
        .upcast()
}

fn icon(name: &str) -> gtk::Image {
    gtk::Image::from_icon_name(name).class("accent")
}

/// A cover from Last.fm, or the missing-album picture.
fn cover(url: Option<&str>, size: i32, round: bool) -> gtk::Widget {
    if round {
        let a = adw::Avatar::new(size, None, false);
        a.set_icon_name(Some("music-artist2-symbolic"));
        load_avatar(&a, url);
        return a.upcast();
    }
    let image = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
    image.set_pixel_size(size);
    let image = image.class("stats-cover").overflow_hidden().valign(gtk::Align::Center);
    if let Some(url) = url.filter(|_| settings::allow_mediacard_images()) {
        imgutil::load_into_image(url, &image, true);
    }
    image.upcast()
}

/// A person's or artist's picture, or the initials of `name`.
fn avatar(name: &str, url: Option<&str>, size: i32) -> adw::Avatar {
    let a = adw::Avatar::new(size, Some(name), true);
    load_avatar(&a, url);
    a
}

fn load_avatar(a: &adw::Avatar, url: Option<&str>) {
    let Some(url) = url.filter(|_| settings::allow_mediacard_images()).map(str::to_owned) else { return };
    let weak = a.downgrade();
    glib::spawn_future_local(async move {
        if let (Some(t), Some(a)) = (imgutil::fetch_cropped(&url).await, weak.upgrade()) {
            a.set_custom_image(Some(&t));
        }
    });
}

fn busiest(o: &Overview) -> Option<&tonearm_core::lastfm_stats::Bucket> {
    o.buckets.iter().max_by_key(|b| b.scrobbles).filter(|b| b.scrobbles > 0)
}

pub fn summary(c: Ctx, o: &Overview) -> gtk::Widget {
    let body = card(None, None);
    let total = vstack(&[
        label(&fmt::count(o.scrobbles.value)).class("stats-number").halign(gtk::Align::Start).upcast_ref(),
        dim(if o.scrobbles.value == 1 { "scrobble" } else { "scrobbles" }).upcast_ref(),
    ]);
    let top = spacing(hstack(&[total.upcast_ref()]), 14);
    if let Some(p) = fmt::change(o.scrobbles.value, o.scrobbles.previous) {
        let trend = if p >= 0 { "stats-up-symbolic" } else { "stats-down-symbolic" };
        let pill = spacing(hstack(&[icon(trend).upcast_ref(), label(&format!("{}% vs {}", p.abs(), fmt::previous(c.kind, c.offset).to_lowercase())).upcast_ref()]), 6)
            .class("stats-pill")
            .valign(gtk::Align::End)
            .mbottom(20);
        top.append(&pill);
    }
    let counts = gtk::Box::new(gtk::Orientation::Vertical, 0).valign(gtk::Align::End).vexp(true);
    for (i, (symbol, name, n)) in [("music-artist2-symbolic", "Artists", o.artists), ("cd-symbolic", "Albums", o.albums), ("music-note-outline-symbolic", "Tracks", o.tracks)].into_iter().enumerate() {
        if i > 0 {
            counts.append(&gtk::Separator::new(gtk::Orientation::Horizontal).mstart(30));
        }
        let change = fmt::change(n.value, n.previous).map_or_else(String::new, |p| format!(" · {}", fmt::signed(p)));
        let row = spacing(hstack(&[icon(symbol).upcast_ref(), label(name).hexp(true).halign(gtk::Align::Start).upcast_ref(), dim(&(fmt::count(n.value) + &change)).upcast_ref()]), 12);
        counts.append(&row.min_height(42));
    }
    let left = spacing(vstack(&[top.upcast_ref(), counts.upcast_ref()]), 14).hexp(true);

    let per = if c.kind == PeriodKind::Year { "month" } else { "day" };
    let peak = busiest(o);
    let note = peak.map(|b| format!("Busiest: {} · {}", fmt::bucket_name(c.kind, b.from, c.zone), fmt::count(b.scrobbles)));
    let description = peak.map_or_else(
        || format!("No scrobbles in this {}", fmt::unit(c.kind)),
        |b| format!("Scrobbles per {per}: {} was the busiest with {}", fmt::bucket_name(c.kind, b.from, c.zone), fmt::count(b.scrobbles)),
    );
    let head = hstack(&[caption(&format!("Scrobbles per {per}")).hexp(true).upcast_ref(), caption(note.as_deref().unwrap_or("")).upcast_ref()]);
    let labels: Vec<String> = o.buckets.iter().map(|b| fmt::bucket_label(c.kind, b.from, c.zone)).collect();
    let chart = charts::bars(o.buckets.iter().map(|b| b.scrobbles).collect(), &labels, &description);
    let right = spacing(vstack(&[head.upcast_ref(), chart.upcast_ref()]), 8).hexp(true);

    let row = spacing(hstack(&[left.upcast_ref(), right.upcast_ref()]), 28);
    row.set_homogeneous(true);
    row.add_css_class("stats-wide-row");
    body.append(&row);
    body.upcast()
}

fn fact(symbol: &str, name: &str, value: Option<String>, sub: &str) -> gtk::Widget {
    let body = card(None, None);
    body.set_spacing(2);
    body.add_css_class("stats-fact");
    body.append(&spacing(hstack(&[icon(symbol).upcast_ref(), ellipsized(caption(name)).upcast_ref()]), 6));
    match value {
        Some(v) => {
            body.append(&ellipsized(label(&v).class("title-3")));
            body.append(&ellipsized(caption(sub)));
        }
        None => body.append(&adw::Spinner::new().size(20, 20).halign(gtk::Align::Start).vmargin(8)),
    }
    body.upcast()
}

/// The four tiles under the summary, in two pairs that stack on narrow windows.
pub fn facts(c: Ctx, o: &Overview, listening: &Load<Listening>) -> gtk::Widget {
    let last = fmt::previous(c.kind, c.offset);
    // Waiting for the listening shows spinners; a failed load leaves dashes, the clock card says why.
    let shown = |f: &dyn Fn(&Listening) -> String| match listening {
        Load::Loading => None,
        Load::Failed(_) => Some("—".to_string()),
        Load::Ready(l) => Some(f(l)),
    };
    let ready = listening.ready();
    let peak_hour = ready.and_then(|l| peak_hour(&l.hours));
    let peak_sub = match (ready, peak_hour) {
        (Some(l), Some(_)) if l.hours_sampled => "From a sample".to_string(),
        (Some(l), Some(h)) => fmt::plural(l.hours[h], "scrobble"),
        _ => String::new(),
    };
    let peak = busiest(o);
    let tiles = [
        fact(
            "stats-time-symbolic",
            "Listening time",
            shown(&|l| fmt::duration(l.listening_secs)),
            &ready.map_or_else(String::new, |l| format!("{last} {}", fmt::duration(l.previous_listening_secs))),
        ),
        fact(
            "stats-symbolic",
            "Daily average",
            Some(fmt::count(fmt::daily_average(o.scrobbles.value, o.range, c.now))),
            &format!("{last} {}", fmt::count(fmt::daily_average(o.scrobbles.previous, o.previous_range, c.now))),
        ),
        fact(
            "stats-flame-symbolic",
            if c.kind == PeriodKind::Year { "Most active month" } else { "Most active day" },
            Some(peak.map_or_else(|| "—".into(), |b| fmt::bucket_name(c.kind, b.from, c.zone))),
            &peak.map_or_else(|| "No scrobbles yet".into(), |b| fmt::plural(b.scrobbles, "scrobble")),
        ),
        fact("stats-night-symbolic", "Busiest hour", shown(&|_| peak_hour.map_or_else(|| "—".into(), |h| fmt::hour(h, c.is24))), &peak_sub),
    ];
    let pair = |a: &gtk::Widget, b: &gtk::Widget| {
        let p = spacing(hstack(&[a, b]), 18);
        p.set_homogeneous(true);
        p
    };
    let row = spacing(hstack(&[pair(&tiles[0], &tiles[1]).upcast_ref(), pair(&tiles[2], &tiles[3]).upcast_ref()]), 18);
    row.set_homogeneous(true);
    row.add_css_class("stats-wide-row");
    row.upcast()
}

fn peak_hour(hours: &[u32]) -> Option<usize> {
    hours.iter().enumerate().max_by_key(|&(_, &v)| v).filter(|&(_, &v)| v > 0).map(|(h, _)| h)
}

pub fn clock(c: Ctx, l: &Listening) -> gtk::Widget {
    let peak = peak_hour(&l.hours);
    let trailing = peak.map(|h| {
        let span = fmt::hour_span(h, c.is24);
        if l.hours_sampled { format!("Busiest {span}") } else { format!("Busiest {span} · {}", fmt::count(l.hours[h])) }
    });
    let body = card(Some("Listening clock"), trailing.as_deref());
    let quarters = [0, 6, 12, 18].map(|h| fmt::hour(h, c.is24));
    let center = peak.map_or_else(|| "—".into(), |h| fmt::hour(h, c.is24));
    let description = peak.map_or_else(
        || "Listening clock: no scrobbles".into(),
        |h| format!("Listening clock: scrobbles per hour of the day, busiest {}", fmt::hour_span(h, c.is24)),
    );
    body.append(&charts::clock(l.hours.clone(), 264, Some((quarters, center, "busiest".into())), &description).vexp(true).valign(gtk::Align::Center));
    if l.hours_sampled {
        body.append(&caption(&format!("From a sample of this {}’s scrobbles", fmt::unit(c.kind))));
    }
    body.upcast()
}

pub fn genres(c: Ctx, g: &Genres) -> gtk::Widget {
    let span = fmt::genre_span(c.kind, g.points.len());
    let body = card(Some("Genres"), Some(&span));
    if g.series.is_empty() {
        body.append(&wrapped(dim("Last.fm has no tags for these artists yet.")));
        return body.upcast();
    }
    let names: Vec<&str> = g.series.iter().map(|s| s.name.as_str()).collect();
    let description = format!("Top genres over the {}: {}", span.to_lowercase(), names.join(", "));
    body.append(&charts::lines(g.series.iter().map(|s| s.shares.clone()).collect(), &description).vexp(true));
    let legend = gtk::FlowBox::new();
    legend.set_selection_mode(gtk::SelectionMode::None);
    legend.set_column_spacing(16);
    legend.set_row_spacing(6);
    legend.set_max_children_per_line(8);
    for (i, name) in names.iter().enumerate() {
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0).size(8, 8).valign(gtk::Align::Center).corner_radius(4).background(charts::SERIES[i % charts::SERIES.len()]);
        legend.append(&spacing(hstack(&[dot.upcast_ref(), caption(name).upcast_ref()]), 6));
    }
    body.append(&legend);
    body.upcast()
}

const TOP_SHOWN: usize = 5;

fn rank(n: usize) -> gtk::Label {
    let l = label(&n.to_string()).class("dimmed").class("caption-heading").class("numeric");
    l.set_width_chars(2);
    l
}

fn top_list(title: &str, items: &[Item], all: bool, toggle: &Action, row: impl Fn(&Item) -> (gtk::Widget, String, Option<String>)) -> gtk::Widget {
    let body = card(Some(title), None);
    body.add_css_class("stats-list");
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (i, item) in items.iter().take(if all { items.len() } else { TOP_SHOWN }).enumerate() {
        let (art, name, sub) = row(item);
        let text = vstack(&[ellipsized(label(&name)).upcast_ref()]).valign(gtk::Align::Center).hexp(true);
        if let Some(s) = &sub {
            text.append(&ellipsized(caption(s)));
        }
        let r = spacing(hstack(&[rank(i + 1).upcast_ref(), art.upcast_ref(), text.upcast_ref()]), 12).min_height(56).class("stats-row");
        if !item.artist.is_empty() {
            r.append(&caption(&fmt::plural(item.plays, "play")));
        }
        list.append(&r);
    }
    body.append(&list);
    if items.len() > TOP_SHOWN {
        let b = gtk::Button::with_label(&if all { "Show less".to_string() } else { format!("Show all {}", items.len()) }).class("flat").class("accent");
        let t = Rc::clone(toggle);
        b.connect_clicked(move |_| t());
        body.append(&b);
    }
    body.upcast()
}

pub fn top_artists(items: &[Item], all: bool, toggle: &Action) -> gtk::Widget {
    top_list("Top artists", items, all, toggle, |a| {
        let plays = fmt::plural(a.plays, "scrobble");
        let sub = a.all_time_plays.map_or_else(|| plays.clone(), |all| format!("{plays} · {} all time", fmt::count(all)));
        (avatar(&a.name, a.image_url.as_deref(), 40).upcast(), a.name.clone(), Some(sub))
    })
}

pub fn top_tracks(items: &[Item], all: bool, toggle: &Action) -> gtk::Widget {
    top_list("Top tracks", items, all, toggle, |t| (cover(t.image_url.as_deref(), 40, false), t.name.clone(), Some(t.artist.clone())))
}

pub fn albums(items: &[Item]) -> gtk::Widget {
    let shelf = crate::ui::components::horizontal_list::HorizontalList::new("Top albums");
    for a in items {
        let text = |l: gtk::Label| {
            l.set_max_width_chars(15);
            ellipsized(l)
        };
        let card = vstack(&[
            cover(a.image_url.as_deref(), 150, false).mbottom(8).upcast_ref(),
            text(label(&a.name).class("heading")).upcast_ref(),
            text(caption(&a.artist)).upcast_ref(),
            text(caption(&fmt::plural(a.plays, "scrobble"))).upcast_ref(),
        ])
        .padding(10);
        shelf.append(&card);
    }
    shelf.widget.add_css_class("stats-shelf");
    shelf.widget.upcast()
}

pub fn discoveries(c: Ctx, d: &Discovery) -> gtk::Widget {
    let d = &d.discoveries;
    let body = card(Some("Discoveries"), Some(&format!("New to you this {}", fmt::unit(c.kind))));
    let shares = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    shares.set_homogeneous(true);
    for (share, name) in [(d.new_artists, "new artists"), (d.new_albums, "new albums"), (d.new_tracks, "new tracks")] {
        shares.append(&vstack(&[label(&fmt::percent(share)).class("title-3").halign(gtk::Align::Start).upcast_ref(), caption(name).upcast_ref()]));
    }
    body.append(&shares);
    if let Some(a) = &d.top_new_artist {
        let text = vstack(&[caption("Top new artist").upcast_ref(), ellipsized(label(&a.name)).upcast_ref()]).hexp(true).valign(gtk::Align::Center);
        let row = spacing(hstack(&[avatar(&a.name, a.image_url.as_deref(), 40).upcast_ref(), text.upcast_ref(), caption(&fmt::plural(a.plays, "scrobble")).upcast_ref()]), 12);
        body.append(&row.class("stats-inset"));
    }
    body.upcast()
}

fn swatch(w: i32, h: i32, class: &str, text: &str) -> gtk::Box {
    let s = gtk::Box::new(gtk::Orientation::Horizontal, 0).size(w, h).valign(gtk::Align::Center).class(class);
    spacing(hstack(&[s.upcast_ref(), caption(text).upcast_ref()]), 6)
}

pub fn fingerprint(c: Ctx, d: &Discovery) -> gtk::Widget {
    let keys = [swatch(14, 6, "stats-key-you", "You"), swatch(3, 13, "stats-key-previous", &fmt::previous(c.kind, c.offset))];
    let body = card_with(Some("Listening fingerprint"), &[keys[0].upcast_ref(), keys[1].upcast_ref()]);
    body.set_spacing(16);
    for m in &d.fingerprint {
        let numbers = label(&format!("{} <span alpha=\"60%\">/ {}</span>", m.value.round(), m.previous.round()));
        numbers.set_use_markup(true);
        numbers.add_css_class("numeric");
        let head = hstack(&[label(fmt::fingerprint_label(m.kind)).hexp(true).halign(gtk::Align::Start).upcast_ref(), numbers.upcast_ref()]);
        let block = spacing(vstack(&[head.upcast_ref(), charts::meter(m.value / 100.0, Some(m.previous / 100.0), 8).upcast_ref(), caption(&fmt::fingerprint_note(m.kind, c.kind)).upcast_ref()]), 6);
        body.append(&block);
    }
    body.upcast()
}

pub fn decades(decades: &[Decade]) -> gtk::Widget {
    let body = card(Some("Music by decade"), Some("Scrobbles"));
    let Some(top) = decades.iter().max_by_key(|d| d.scrobbles) else {
        body.append(&wrapped(dim("No release years found for these albums.")));
        return body.upcast();
    };
    let max = top.scrobbles.max(1);
    for d in decades {
        let year = caption(&format!("{}s", d.start_year));
        year.set_width_chars(5);
        let n = label(&fmt::count(d.scrobbles)).class("caption").class("numeric");
        n.set_width_chars(5);
        n.set_xalign(1.0);
        body.append(&spacing(hstack(&[year.upcast_ref(), charts::meter(d.scrobbles as f32 / max as f32, None, 14).upcast_ref(), n.upcast_ref()]), 10));
    }
    if !top.top_album.is_empty() {
        body.append(&wrapped(caption(&format!("Top album of the {}s: {}", top.start_year, top.top_album))));
    }
    body.upcast()
}

pub fn mainstream(c: Ctx, m: &Mainstream) -> gtk::Widget {
    let body = card_with(Some("Mainstream score"), &[label(&format!("{}%", m.score.round())).class("title-3").upcast_ref()]);
    body.set_spacing(10);
    body.append(&charts::meter(m.score / 100.0, None, 8));
    let change = caption(&fmt::score_change(m.score, m.previous, c.kind, c.offset).unwrap_or_default()).hexp(true).halign(gtk::Align::Center);
    body.append(&hstack(&[caption("Obscure").upcast_ref(), change.upcast_ref(), caption("Mainstream").upcast_ref()]));
    if let Some(a) = &m.most_obscure_artist {
        let l = wrapped(label(&format!("<span alpha=\"60%\">Most obscure artist:</span> {}", glib::markup_escape_text(a))));
        l.set_use_markup(true);
        body.append(&l);
    }
    body.upcast()
}

pub fn friends(c: Ctx, user: &str, board: &Leaderboard, by: RankBy, on_rank_by: Rc<dyn Fn(RankBy)>) -> gtk::Widget {
    let picker = gtk::DropDown::from_strings(&RankBy::ALL.map(RankBy::label));
    picker.set_tooltip_text(Some("Rank by"));
    picker.set_selected(RankBy::ALL.iter().position(|&b| b == by).unwrap_or(0) as u32);
    picker.connect_selected_notify(move |p| on_rank_by(RankBy::ALL[p.selected() as usize % RankBy::ALL.len()]));
    let body = card_with(Some("Friends"), &[picker.upcast_ref()]).class("stats-list");
    body.set_spacing(8);
    let rows = fmt::ranking(&board.entries, by);
    if let Some(s) = fmt::standing(&rows, by, c.kind, c.offset) {
        let place = label(&s.place).class("stats-place").valign(gtk::Align::Center);
        let text = vstack(&[label(&s.headline).class("heading").halign(gtk::Align::Start).upcast_ref(), wrapped(caption(&s.detail)).upcast_ref()]).valign(gtk::Align::Center);
        body.append(&spacing(hstack(&[place.upcast_ref(), text.upcast_ref()]), 14).class("stats-inset"));
    }
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for r in &rows {
        let f = r.friend;
        let name = ellipsized(label(if f.is_you { "You" } else { &f.name }));
        if f.is_you {
            name.add_css_class("heading");
        }
        let text = vstack(&[name.upcast_ref()]).hexp(true).valign(gtk::Align::Center);
        if let Some(np) = &f.now_playing {
            text.append(&ellipsized(caption(&format!("♪ {np}")).class("accent")).tooltip("Listening now"));
        }
        let row = spacing(hstack(&[rank(r.rank as usize).upcast_ref(), avatar(&f.name, f.image_url.as_deref(), 36).upcast_ref(), text.upcast_ref(), dim(&fmt::count(r.value)).upcast_ref()]), 12)
            .min_height(50)
            .class("stats-row");
        if f.is_you {
            row.add_css_class("stats-you");
        }
        list.append(&row);
    }
    body.append(&list);
    if rows.len() <= 1 {
        body.append(&wrapped(dim("Follow people on Last.fm to see how your listening compares.")).hmargin(10));
    }
    let uri = format!("https://www.last.fm/user/{}/following", glib::Uri::escape_string(user, None, false));
    body.append(&gtk::LinkButton::with_label(&uri, "Find friends on Last.fm"));
    body.upcast()
}

pub fn matches(matches: &[MusicalMatch]) -> gtk::Widget {
    let body = card(Some("Musical matches"), None);
    for m in matches {
        let (name, friend) = (glib::markup_escape_text(&m.name), glib::markup_escape_text(&m.friend));
        let (art, text) = match m.kind {
            MatchKind::TopArtist => (avatar(&m.name, m.image_url.as_deref(), 40).upcast(), format!("You and {friend} both had <b>{name}</b> as top artist")),
            MatchKind::TopTrack => (cover(m.image_url.as_deref(), 40, false), format!("<b>{name}</b> was also {friend}’s top track")),
        };
        let l = wrapped(label(&text)).hexp(true);
        l.set_use_markup(true);
        body.append(&spacing(hstack(&[art.upcast_ref(), l.upcast_ref()]), 12));
    }
    body.upcast()
}

pub fn footer(updated_at: Option<i64>, now: i64) -> gtk::Widget {
    let updated = updated_at.map_or_else(String::new, |t| format!(" · updated {}", fmt::ago(t, now)));
    caption(&format!("Data from Last.fm{updated}")).mstart(4).upcast()
}

/// Shown until a Last.fm name is stored.
pub fn connect(on_connect: impl Fn(&gtk::Button) + 'static) -> gtk::Widget {
    // An evening listener.
    let hours = vec![8, 3, 1, 0, 0, 0, 2, 6, 14, 20, 22, 24, 28, 14, 19, 31, 52, 48, 45, 63, 57, 41, 30, 17];
    let face = charts::clock(hours, 168, None, "");
    let title = label("See how you listen").class("title-1");
    let text = wrapped(dim("Connect Last.fm and SDAT scrobbles what you play. Your week, month and year show up here, with how you rank among your Last.fm friends."));
    let note = wrapped(caption("Already scrobbling from another app? Those plays count too. You can log out any time in Preferences."));
    for l in [&text, &note] {
        l.set_justify(gtk::Justification::Center);
        l.set_xalign(0.5);
        l.set_halign(gtk::Align::Center);
        l.set_max_width_chars(52);
    }
    let button = gtk::Button::with_label("Connect Last.fm…").class("pill").class("suggested-action").halign(gtk::Align::Center).mtop(10);
    button.connect_clicked(on_connect);
    let page = spacing(vstack(&[face.upcast_ref(), title.mtop(8).upcast_ref(), text.upcast_ref(), button.upcast_ref(), note.mtop(6).upcast_ref()]), 12)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .margin(24);
    super::super::scrolled(&page).upcast()
}
