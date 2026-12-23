//! The Stats tab: the plays on this device, or the user's Last.fm listening, for a week, month or year, and with
//! Last.fm how their friends compare. The desktop take on the mobile apps' Stats and Leaderboard screens, on one page.

mod cards;
mod charts;
mod format;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use chrono::{Datelike, Days, FixedOffset, Local, NaiveDate, Offset, Utc};
use tonearm_core::CoreError;
use tonearm_core::lastfm_stats::{self as stats, Decade, Discovery, Genres, Leaderboard, Listening, Mainstream, Overview, Period, PeriodKind, Source};

use cards::{Action, Ctx, Load};
use format::RankBy;
use crate::router::{self, Response};
use crate::ui::dsl::{W, clamp, hstack, label, on_state_lazy, spacing, vstack};
use crate::{api, settings};

pub fn register() {
    router::register("stats", |_| async { Response::new("Stats", root()) });
}

/// Last.fm while chosen in Preferences and a Last.fm name is stored, otherwise the plays on this device.
fn source() -> Source {
    let user = settings::lastfm_user();
    if settings::stats_from_lastfm() && !user.is_empty() { Source::LastFm(user) } else { Source::Device }
}

/// The stats from [`source`]; follows logins, logouts and the source switch in Preferences.
fn root() -> adw::Bin {
    load_style();
    let bin = adw::Bin::new();
    let weak = bin.downgrade();
    let shown = RefCell::new(None::<Source>);
    // The page's own handlers hold it weakly, so this keeps it alive until the source changes.
    let page = RefCell::new(None::<Rc<Page>>);
    let update = Rc::new(move || {
        let Some(bin) = weak.upgrade() else { return };
        let source = source();
        if shown.borrow().as_ref() == Some(&source) {
            return;
        }
        shown.replace(Some(source.clone()));
        if source == Source::Device && settings::stats_from_lastfm() {
            name_old_login();
        }
        let p = Page::new(source);
        bin.set_child(Some(&p.widget));
        page.replace(Some(p));
    });
    let handlers = RefCell::new(
        [settings::LASTFM_USER, settings::STATS_FROM_LASTFM]
            .into_iter()
            .map(|key| {
                let update = Rc::clone(&update);
                settings::connect_changed(&settings::scrobbling(), key, move |_| update())
            })
            .collect::<Vec<_>>(),
    );
    // Switching the source drops the kept pages; without this the handlers would keep the old page alive.
    bin.connect_destroy(move |_| {
        for h in handlers.take() {
            settings::scrobbling().disconnect(h);
        }
    });
    bin
}

fn load_style() {
    thread_local!(static LOADED: Cell<bool> = const { Cell::new(false) });
    let Some(display) = gtk::gdk::Display::default() else { return };
    if LOADED.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

/// Logins from before the name was stored have a session but no name.
fn name_old_login() {
    let sk = settings::lastfm_token();
    if sk.is_empty() {
        return;
    }
    glib::spawn_future_local(async move {
        let asked = sk.clone();
        match api::run(move || crate::scrobbling::lastfm_self_name(&asked)).await {
            Ok(name) if settings::lastfm_token() == sk => settings::set_lastfm_user(&name),
            Ok(_) => {}
            Err(e) => log::warn!("error while fetching Last.fm user error={e:#}"),
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selection {
    kind: PeriodKind,
    offset: u32,
}

impl Selection {
    fn select(self, kind: PeriodKind) -> Self {
        if kind == self.kind { self } else { Self { kind, offset: 0 } }
    }
}

/// What the page shows for one period, in page order. `updated_at` is when the overview last arrived.
#[derive(Debug, Default)]
struct Sections {
    overview: Load<Overview>,
    listening: Load<Listening>,
    genres: Load<Genres>,
    discovery: Load<Discovery>,
    decades: Load<Vec<Decade>>,
    mainstream: Load<Mainstream>,
    leaderboard: Load<Leaderboard>,
    updated_at: Option<i64>,
}

impl Sections {
    /// Every section that is not ready fails with the overview: they wait for it.
    fn fail_rest(&mut self, msg: &str) {
        fn fail<T>(l: &mut Load<T>, msg: &str) {
            if l.ready().is_none() {
                *l = Load::Failed(msg.to_owned());
            }
        }
        fail(&mut self.listening, msg);
        fail(&mut self.genres, msg);
        fail(&mut self.discovery, msg);
        fail(&mut self.decades, msg);
        fail(&mut self.mainstream, msg);
        fail(&mut self.leaderboard, msg);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Overview,
    Listening,
    Genres,
    Discovery,
    Decades,
    Mainstream,
    Leaderboard,
}

/// How a section's load ended.
enum Outcome {
    /// It was ready already and this load does not refresh.
    Kept,
    Fetched,
    /// A refresh failed and the data shown stays.
    Stale,
    Failed(String),
}

/// One period: the overview first, then the other sections one after the other in page order. The core sends only
/// a few Last.fm requests at a time, so the cards further up would otherwise wait for lookups made for the ones
/// below.
struct PeriodStats {
    source: Source,
    period: Period,
    account_generation: u64,
    sections: RefCell<Sections>,
    /// Bumped by every load, so a replaced load stops at its next step.
    generation: Cell<u64>,
    running: Cell<bool>,
    refreshing: Cell<bool>,
}

impl PeriodStats {
    /// Starts a load unless one runs; `force` replaces it. A refresh keeps what is shown until new data arrives and
    /// reports a failure in a toast instead.
    fn load(self: &Rc<Self>, page: &Rc<Page>, force: bool, refresh: bool) {
        if self.running.get() && !force {
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.running.set(true);
        self.refreshing.set(refresh);
        page.sync_header();
        let (this, page) = (Rc::clone(self), Rc::downgrade(page));
        glib::spawn_future_local(async move {
            this.run(generation, refresh, &page).await;
            if this.generation.get() == generation {
                this.running.set(false);
                this.refreshing.set(false);
                if let Some(p) = page.upgrade() {
                    p.sync_header();
                }
            }
        });
    }

    async fn run(self: &Rc<Self>, generation: u64, refresh: bool, page: &Weak<Page>) {
        match self.step(generation, refresh, Part::Overview, |s| &mut s.overview, stats::overview, page).await {
            None | Some(Outcome::Stale) => return,
            Some(Outcome::Failed(msg)) => {
                self.sections.borrow_mut().fail_rest(&msg);
                self.emit(page, Part::Overview);
                return;
            }
            Some(Outcome::Fetched | Outcome::Kept) => {}
        }
        let lastfm = self.source != Source::Device;
        macro_rules! steps {
            ($($part:ident $field:ident $fetch:expr),*) => {$(
                if self.step(generation, refresh, Part::$part, |s| &mut s.$field, $fetch, page).await.is_none() {
                    return;
                }
            )*};
        }
        steps!(Listening listening stats::listening);
        if lastfm {
            steps!(Genres genres |g, s, p| lastfm_only(s, |user| stats::genres(g, user, p)));
        }
        steps!(Discovery discovery stats::discovery, Decades decades stats::decades);
        if lastfm {
            steps!(
                Mainstream mainstream |g, s, p| lastfm_only(s, |user| stats::mainstream(g, user, p)),
                Leaderboard leaderboard |g, s, p| lastfm_only(s, |user| stats::leaderboard(g, user, p))
            );
        }
    }

    fn emit(self: &Rc<Self>, page: &Weak<Page>, part: Part) {
        if let Some(p) = page.upgrade() {
            p.changed(self, part);
        }
    }

    /// A Last.fm logout outdates only Last.fm stats; the device's stay.
    fn owns_load(&self, generation: u64, page: &Weak<Page>) -> bool {
        page.strong_count() != 0 && self.generation.get() == generation && (self.source == Source::Device || self.account_generation == stats::generation())
    }

    /// `None` when this load no longer owns the page.
    async fn step<T: Send + 'static>(
        self: &Rc<Self>,
        generation: u64,
        refresh: bool,
        part: Part,
        slot: fn(&mut Sections) -> &mut Load<T>,
        fetch: fn(u64, &Source, Period) -> tonearm_core::CoreResult<T>,
        page: &Weak<Page>,
    ) -> Option<Outcome> {
        if !self.owns_load(generation, page) {
            return None;
        }
        let ready = slot(&mut self.sections.borrow_mut()).ready().is_some();
        if ready && !refresh {
            return Some(Outcome::Kept);
        }
        if !ready {
            *slot(&mut self.sections.borrow_mut()) = Load::Loading;
            self.emit(page, part);
        }
        let (account_generation, source, period) = (self.account_generation, self.source.clone(), self.period);
        let result = api::run(move || fetch(account_generation, &source, period)).await;
        if !self.owns_load(generation, page) {
            return None;
        }
        let outcome = match result {
            Ok(v) => {
                let mut sections = self.sections.borrow_mut();
                *slot(&mut sections) = Load::Ready(v);
                // The footer is drawn with the overview.
                if part == Part::Overview {
                    sections.updated_at = Some(Utc::now().timestamp());
                }
                Outcome::Fetched
            }
            Err(e) => {
                let msg = message(&e, &self.source);
                if ready {
                    super::toast(&msg);
                    Outcome::Stale
                } else {
                    *slot(&mut self.sections.borrow_mut()) = Load::Failed(msg.clone());
                    Outcome::Failed(msg)
                }
            }
        };
        self.emit(page, part);
        Some(outcome)
    }
}

/// The user's part of a section only Last.fm has; the page loads those only for a Last.fm source.
fn lastfm_only<T>(source: &Source, fetch: impl FnOnce(&str) -> tonearm_core::CoreResult<T>) -> tonearm_core::CoreResult<T> {
    match source {
        Source::LastFm(user) => fetch(user),
        Source::Device => Err(CoreError::Other("only Last.fm has this section".into())),
    }
}

/// Network trouble names Last.fm: with a Last.fm source these calls do not go to TIDAL.
fn message(e: &anyhow::Error, source: &Source) -> String {
    log::warn!("stats error source={source:?} error={e:#}");
    match (source, e.downcast_ref::<CoreError>()) {
        (Source::Device, _) => "Something went wrong. Try again later.".into(),
        (_, Some(CoreError::Network(_))) => "Can’t reach Last.fm. Check your connection.".into(),
        (_, Some(CoreError::Http { .. })) => "Last.fm is having trouble right now. Try again later.".into(),
        _ => "Something went wrong with Last.fm. Try again later.".into(),
    }
}

fn ctx(stats: &PeriodStats) -> Ctx {
    let zone = zone(stats.period.utc_offset_secs);
    Ctx { kind: stats.period.kind, offset: stats.period.offset, zone, today: today(zone), now: Utc::now().timestamp(), is24: is_24_hour() }
}

fn utc_offset() -> i32 {
    Local::now().offset().local_minus_utc()
}

fn zone(utc_offset_secs: i32) -> FixedOffset {
    FixedOffset::east_opt(utc_offset_secs).unwrap_or_else(|| Utc.fix())
}

fn today(zone: FixedOffset) -> NaiveDate {
    Utc::now().with_timezone(&zone).date_naive()
}

/// When the current week, month or year started: an offset names another period once a new one begins.
fn current_start(kind: PeriodKind, today: NaiveDate) -> NaiveDate {
    match kind {
        PeriodKind::Week => today - Days::new(u64::from(today.weekday().num_days_from_monday())),
        PeriodKind::Month => today.with_day(1).unwrap_or(today),
        PeriodKind::Year => today.with_ordinal(1).unwrap_or(today),
    }
}

/// GNOME's clock setting; 24 hours where there is none.
fn is_24_hour() -> bool {
    const SCHEMA: &str = "org.gnome.desktop.interface";
    gtk::gio::SettingsSchemaSource::default()
        .and_then(|s| s.lookup(SCHEMA, true))
        .filter(|s| s.has_key("clock-format"))
        .is_none_or(|_| gtk::gio::Settings::new(SCHEMA).string("clock-format") != "12h")
}

/// The slots the sections fill, in page order.
struct Slots {
    summary: adw::Bin,
    facts: adw::Bin,
    clock: adw::Bin,
    genres: adw::Bin,
    artists: adw::Bin,
    tracks: adw::Bin,
    albums: adw::Bin,
    discoveries: adw::Bin,
    mainstream: adw::Bin,
    fingerprint: adw::Bin,
    decades: adw::Bin,
    matches: adw::Bin,
    friends: adw::Bin,
    footer: adw::Bin,
}

struct Header {
    title: gtk::Label,
    range: gtk::Label,
    refresh: gtk::Button,
    prev: gtk::Button,
    next: gtk::Button,
    kinds: adw::ToggleGroup,
}

/// A selection, the UTC offset and when the current period started.
type PeriodKey = (Selection, i32, NaiveDate);

struct Page {
    widget: adw::BreakpointBin,
    source: Source,
    account_generation: u64,
    selection: Cell<Selection>,
    /// Every period opened stays in memory, so switching back to one shows it at once.
    periods: RefCell<Vec<(PeriodKey, Rc<PeriodStats>)>>,
    rank_by: Cell<RankBy>,
    all_artists: Cell<bool>,
    all_tracks: Cell<bool>,
    header: Header,
    body: gtk::Stack,
    error: adw::Bin,
    slots: Slots,
}

const KINDS: [(PeriodKind, &str, &str); 3] = [(PeriodKind::Week, "week", "Week"), (PeriodKind::Month, "month", "Month"), (PeriodKind::Year, "year", "Year")];

fn row(children: &[&gtk::Widget]) -> gtk::Box {
    let r = spacing(hstack(children), 18);
    r.set_homogeneous(true);
    r
}

fn wide_rows(w: &gtk::Widget, out: &mut Vec<gtk::Box>) {
    if let Some(b) = w.downcast_ref::<gtk::Box>().filter(|b| b.has_css_class("stats-wide-row")) {
        out.push(b.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        wide_rows(&c, out);
        child = c.next_sibling();
    }
}

fn column(children: &[&gtk::Widget]) -> gtk::Box {
    spacing(vstack(children), 18)
}

impl Page {
    fn new(source: Source) -> Rc<Self> {
        let account_generation = stats::generation();
        let header = Self::header();
        let bin = adw::Bin::new;
        let slots = Slots {
            summary: bin(),
            facts: bin(),
            clock: bin(),
            genres: bin(),
            artists: bin(),
            tracks: bin(),
            albums: bin(),
            discoveries: bin(),
            mainstream: bin(),
            fingerprint: bin(),
            decades: bin(),
            matches: bin(),
            friends: bin(),
            footer: bin(),
        };
        if source == Source::Device {
            for slot in [&slots.genres, &slots.mainstream, &slots.matches, &slots.friends] {
                slot.set_visible(false);
            }
        }
        let s = &slots;
        let rows = [
            row(&[s.clock.upcast_ref(), s.genres.upcast_ref()]),
            row(&[s.artists.upcast_ref(), s.tracks.upcast_ref()]),
            row(&[column(&[s.discoveries.upcast_ref(), s.mainstream.upcast_ref()]).upcast_ref(), s.fingerprint.upcast_ref()]),
            row(&[column(&[s.decades.upcast_ref(), s.matches.upcast_ref()]).upcast_ref(), s.friends.upcast_ref()]),
        ];
        let ready = column(&[s.summary.upcast_ref(), s.facts.upcast_ref()]);
        for (i, r) in rows.iter().enumerate() {
            ready.append(r);
            if i == 1 {
                ready.append(&s.albums);
            }
        }
        ready.append(&s.footer);

        let body = gtk::Stack::new();
        body.set_vhomogeneous(false);
        body.add_named(&adw::Spinner::new().size(32, 32).halign(gtk::Align::Center).vmargin(120), Some("loading"));
        let error = adw::Bin::new();
        body.add_named(&error, Some("failed"));
        body.add_named(&ready, Some("ready"));

        let controls = spacing(hstack(&[header.refresh.upcast_ref(), header.prev.upcast_ref(), header.next.upcast_ref(), header.kinds.upcast_ref()]), 8);
        let titles = vstack(&[header.title.upcast_ref(), header.range.upcast_ref()]).hexp(true).valign(gtk::Align::Center);
        let top = spacing(hstack(&[titles.upcast_ref(), controls.upcast_ref()]), 16);
        let content = spacing(vstack(&[top.upcast_ref(), body.upcast_ref()]), 18).hmargin(24).vmargin(28);
        let widget = adw::BreakpointBin::new();
        widget.set_size_request(360, 300);
        widget.set_child(Some(&super::scrolled(&clamp(1100, &content))));
        // Two cards side by side need about 700 px; below that everything stacks.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 760.0, adw::LengthUnit::Sp));
        let vertical = gtk::Orientation::Vertical.to_value();
        for r in rows.iter().chain([&top]) {
            narrow.add_setter(r, "orientation", Some(&vertical));
        }
        // Stacked, equal heights would only pad the shorter card.
        for r in &rows {
            narrow.add_setter(r, "homogeneous", Some(&false.to_value()));
        }
        widget.add_breakpoint(narrow);

        let page = Rc::new(Self {
            widget,
            source,
            account_generation,
            selection: Cell::new(Selection { kind: PeriodKind::Week, offset: 0 }),
            periods: RefCell::default(),
            rank_by: Cell::new(RankBy::Scrobbles),
            all_artists: Cell::new(false),
            all_tracks: Cell::new(false),
            header,
            body,
            error,
            slots,
        });
        page.wire();
        page.show();
        page
    }

    fn header() -> Header {
        let title = label("").class("title-1").halign(gtk::Align::Start);
        let range = label("").class("dimmed").halign(gtk::Align::Start);
        let refresh = gtk::Button::from_icon_name("arrow-circular-top-right-symbolic").class("flat").class("circular").tooltip("Refresh").valign(gtk::Align::Center);
        let prev = gtk::Button::from_icon_name("left-symbolic").class("circular").valign(gtk::Align::Center);
        let next = gtk::Button::from_icon_name("right-symbolic").class("circular").valign(gtk::Align::Center);
        let kinds = adw::ToggleGroup::new();
        kinds.set_valign(gtk::Align::Center);
        for (_, name, text) in KINDS {
            kinds.add(adw::Toggle::builder().name(name).label(text).build());
        }
        kinds.set_active_name(Some("week"));
        Header { title, range, refresh, prev, next, kinds }
    }

    /// The summary and the tiles are rebuilt for each period, so the breakpoint's setters cannot hold them.
    fn orient(&self) {
        let o = if self.widget.current_breakpoint().is_some() { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
        let mut rows = Vec::new();
        for slot in [&self.slots.summary, &self.slots.facts] {
            if let Some(w) = slot.child() {
                wide_rows(&w, &mut rows);
            }
        }
        for r in rows {
            r.set_orientation(o);
            r.set_homogeneous(o == gtk::Orientation::Horizontal);
        }
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.widget.connect_current_breakpoint_notify({
            let w = Weak::clone(&weak);
            move |_| {
                if let Some(p) = w.upgrade() {
                    p.orient();
                }
            }
        });
        let with = move |f: fn(&Rc<Self>)| {
            let w = Weak::clone(&weak);
            move || {
                if let Some(p) = w.upgrade() {
                    f(&p);
                }
            }
        };
        // The router keeps this page, so the period may have rolled over while another page was shown.
        let revisit = with(|p| {
            // The plays on this device change with every song, so their stats are read again on each visit.
            if let Some(stats) = p.loaded_current()
                && stats.source == Source::Device
            {
                stats.load(p, false, true);
            }
            if p.source == Source::Device {
                crate::drive::start_sync();
            }
        });
        self.widget.connect_map(move |_| revisit());
        let synced = with(|p| {
            if p.source == Source::Device
                && p.widget.is_mapped()
                && let Some(stats) = p.loaded_current()
            {
                stats.load(p, true, true);
            }
        });
        on_state_lazy(crate::drive::connected(), &self.widget, move |_, _| synced());
        let refresh = with(|p| p.current().load(p, true, true));
        self.header.refresh.connect_clicked(move |_| refresh());
        let later = with(|p| {
            let s = p.selection.get();
            p.select(Selection { offset: s.offset.saturating_sub(1), ..s });
        });
        self.header.next.connect_clicked(move |_| later());
        let earlier = with(|p| {
            let s = p.selection.get();
            p.select(Selection { offset: s.offset + 1, ..s });
        });
        self.header.prev.connect_clicked(move |_| earlier());
        let weak = Rc::downgrade(self);
        self.header.kinds.connect_active_name_notify(move |g| {
            let (Some(p), Some(name)) = (weak.upgrade(), g.active_name()) else { return };
            if let Some((kind, ..)) = KINDS.iter().find(|(_, n, _)| *n == name) {
                p.select(p.selection.get().select(*kind));
            }
        });
    }

    fn select(self: &Rc<Self>, s: Selection) {
        if s != self.selection.get() {
            self.selection.set(s);
            self.show();
        }
    }

    /// The selected period, created on first use.
    fn current(&self) -> Rc<PeriodStats> {
        let s = self.selection.get();
        let offset = utc_offset();
        let start = current_start(s.kind, today(zone(offset)));
        let period = Period { kind: s.kind, offset: s.offset, utc_offset_secs: offset };
        let key = (s, offset, start);
        let mut periods = self.periods.borrow_mut();
        if let Some((_, stats)) = periods.iter().find(|(k, _)| *k == key) {
            return Rc::clone(stats);
        }
        let stats = Rc::new(PeriodStats {
            source: self.source.clone(),
            period,
            account_generation: self.account_generation,
            sections: RefCell::default(),
            generation: Cell::new(0),
            running: Cell::new(false),
            refreshing: Cell::new(false),
        });
        periods.push((key, Rc::clone(&stats)));
        stats
    }

    fn show(self: &Rc<Self>) {
        self.all_artists.set(false);
        self.all_tracks.set(false);
        let stats = self.current();
        self.render(&stats, None);
        let device = stats.source == Source::Device;
        stats.load(self, false, device);
    }

    fn changed(self: &Rc<Self>, stats: &Rc<PeriodStats>, part: Part) {
        if self.loaded_current().is_some_and(|c| Rc::ptr_eq(stats, &c)) {
            self.render(stats, Some(part));
        }
    }

    /// The selected period once it has started loading. A period never loaded means the selection rolled over
    /// (midnight, a new week, a time zone change) since the page last showed it, so this shows the new one instead.
    fn loaded_current(self: &Rc<Self>) -> Option<Rc<PeriodStats>> {
        let current = self.current();
        if current.generation.get() == 0 {
            self.show();
            return None;
        }
        Some(current)
    }

    fn sync_header(&self) {
        let stats = self.current();
        let s = self.selection.get();
        let c = ctx(&stats);
        let unit = format::unit(s.kind);
        self.header.title.set_label(&format::title(s.kind, s.offset, c.today));
        let range = stats.sections.borrow().overview.ready().map_or_else(String::new, |o| format::range(o.range, c.zone));
        self.header.range.set_label(&range);
        self.header.refresh.set_sensitive(!stats.running.get());
        self.header.next.set_sensitive(s.offset > 0);
        self.header.next.set_tooltip_text(Some(&format!("Next {unit}")));
        self.header.prev.set_tooltip_text(Some(&format!("Previous {unit}")));
    }

    /// Fills the slots `part` changed, or all of them. A new overview redraws everything: the slots below it may
    /// still show another period.
    fn render(self: &Rc<Self>, stats: &Rc<PeriodStats>, part: Option<Part>) {
        self.sync_header();
        let part = part.filter(|&p| p != Part::Overview);
        let is = |p: Part| part.is_none_or(|q| q == p);
        let s = stats.sections.borrow();
        let o = match &s.overview {
            Load::Loading => return self.body.set_visible_child_name("loading"),
            Load::Failed(msg) => {
                self.error.set_child(Some(&cards::page_error(msg, &self.retry())));
                return self.body.set_visible_child_name("failed");
            }
            Load::Ready(o) => o,
        };
        self.body.set_visible_child_name("ready");
        let c = ctx(stats);
        let retry = self.retry();
        let slots = &self.slots;
        let fill = |slot: &adw::Bin, w: gtk::Widget| slot.set_child(Some(&w));
        macro_rules! section {
            ($slot:ident, $load:expr, $title:literal, $height:literal, |$v:ident| $ready:expr) => {
                fill(&slots.$slot, cards::section(&$load, $title, $height, &retry, |$v| $ready))
            };
        }
        if part.is_none() {
            fill(&slots.summary, cards::summary(c, o));
            self.orient();
            self.render_tops(o);
            slots.albums.set_visible(!o.top_albums.is_empty());
            fill(&slots.albums, cards::albums(&o.top_albums));
            fill(&slots.footer, cards::footer(&self.source, crate::drive::connected().get(), s.updated_at, c.now));
        }
        if is(Part::Listening) {
            fill(&slots.facts, cards::facts(c, o, &s.listening));
            self.orient();
            section!(clock, s.listening, "Listening clock", 300, |l| cards::clock(c, l));
        }
        let lastfm = self.source != Source::Device;
        if lastfm && is(Part::Genres) {
            section!(genres, s.genres, "Genres", 200, |g| cards::genres(c, g));
        }
        if is(Part::Discovery) {
            section!(discoveries, s.discovery, "Discoveries", 120, |d| cards::discoveries(c, d));
            section!(fingerprint, s.discovery, "Listening fingerprint", 300, |d| cards::fingerprint(c, d));
        }
        if is(Part::Decades) {
            section!(decades, s.decades, "Music by decade", 160, |d| cards::decades(d));
        }
        if lastfm && is(Part::Mainstream) {
            section!(mainstream, s.mainstream, "Mainstream score", 90, |m| cards::mainstream(c, m));
        }
        if lastfm && is(Part::Leaderboard) {
            self.render_friends(stats);
            slots.matches.set_visible(s.leaderboard.ready().is_none_or(|b| !b.matches.is_empty()));
            section!(matches, s.leaderboard, "Musical matches", 100, |b| cards::matches(&b.matches));
        }
    }

    fn render_tops(self: &Rc<Self>, o: &Overview) {
        let toggle = |flag: fn(&Self) -> &Cell<bool>| -> Action {
            let weak = Rc::downgrade(self);
            Rc::new(move || {
                let Some(p) = weak.upgrade() else { return };
                flag(&p).set(!flag(&p).get());
                if let Some(o) = p.current().sections.borrow().overview.ready() {
                    p.render_tops(o);
                }
            })
        };
        let (artists, tracks) = (&self.slots.artists, &self.slots.tracks);
        artists.set_visible(!o.top_artists.is_empty());
        tracks.set_visible(!o.top_tracks.is_empty());
        artists.set_child(Some(&cards::top_artists(&o.top_artists, self.all_artists.get(), &toggle(|p| &p.all_artists))));
        tracks.set_child(Some(&cards::top_tracks(&o.top_tracks, self.all_tracks.get(), &toggle(|p| &p.all_tracks))));
    }

    fn render_friends(self: &Rc<Self>, stats: &Rc<PeriodStats>) {
        let Source::LastFm(user) = &self.source else { return };
        let s = stats.sections.borrow();
        let retry = self.retry();
        let card = cards::section(&s.leaderboard, "Friends", 210, &retry, |board| {
            let weak = Rc::downgrade(self);
            let on_rank_by = Rc::new(move |by| {
                let Some(p) = weak.upgrade() else { return };
                if by != p.rank_by.get() {
                    p.rank_by.set(by);
                    // Rebuilt after the drop-down's signal returns, since this replaces the drop-down.
                    glib::idle_add_local_once(move || {
                        if let Some(c) = p.loaded_current() {
                            p.render_friends(&c);
                        }
                    });
                }
            });
            cards::friends(ctx(stats), user, board, self.rank_by.get(), on_rank_by)
        });
        self.slots.friends.set_child(Some(&card));
    }

    fn retry(self: &Rc<Self>) -> Action {
        let weak = Rc::downgrade(self);
        Rc::new(move || {
            if let Some(p) = weak.upgrade() {
                p.current().load(&p, true, false);
            }
        })
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    use tonearm_core::lastfm_stats::{Bucket, Count, Discoveries, FingerprintKind, FingerprintMetric, FriendStats, GenreSeries, Item, MatchKind, MusicalMatch, Range};

    fn item(name: &str, artist: &str, plays: u32, all_time: Option<u32>) -> Item {
        Item { name: name.into(), artist: artist.into(), plays, image_url: None, all_time_plays: all_time }
    }

    fn friend(name: &str, is_you: bool, scrobbles: u32, rank: u32, previous_rank: u32, now_playing: Option<&str>) -> FriendStats {
        FriendStats {
            name: name.into(),
            image_url: None,
            is_you,
            scrobbles,
            artists: scrobbles / 4,
            rank,
            previous_rank,
            top_artist: None,
            now_playing: now_playing.map(Into::into),
        }
    }

    /// The week of 23 November 2026, as on the design canvas.
    fn sections() -> Sections {
        let day = 86_400;
        let from = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - i64::from(utc_offset());
        let range = Range { from, to: from + 7 * day };
        let days = [251, 140, 175, 230, 180, 212, 96];
        let overview = Overview {
            range,
            previous_range: Range { from: from - 7 * day, to: from },
            scrobbles: Count { value: 1284, previous: 937 },
            artists: Count { value: 312, previous: 279 },
            albums: Count { value: 401, previous: 371 },
            tracks: Count { value: 688, previous: 598 },
            buckets: days.iter().zip(0..).map(|(&s, i)| Bucket { from: from + i * day, scrobbles: s }).collect(),
            top_artists: [("Mira Lane", 64, 1017), ("Harbour Kids", 41, 388), ("Saint Ivory", 37, 610), ("Nova Reyes", 29, 142), ("The Lanterns", 22, 95), ("Wren Okafor", 14, 14)]
                .map(|(n, p, a)| item(n, "", p, Some(a)))
                .to_vec(),
            top_albums: [("Harbour Lights", "Mira Lane", 38), ("Glass Season", "Saint Ivory", 25), ("Low Orbit", "Nova Reyes", 19), ("Tidewater", "Harbour Kids", 16), ("Lantern Hours", "The Lanterns", 12), ("First Light", "Wren Okafor", 9)]
                .map(|(n, a, p)| item(n, a, p, None))
                .to_vec(),
            top_tracks: [("Night Drive", "Mira Lane", 18), ("Paper Moons", "Mira Lane", 14), ("Glasshouse", "Saint Ivory", 12), ("Coastline", "Harbour Kids", 11), ("Static Bloom", "Nova Reyes", 10)]
                .map(|(n, a, p)| item(n, a, p, None))
                .to_vec(),
        };
        let shares = |v: [u32; 8]| v.iter().map(|&n| n as f32 / 400.0).collect();
        Sections {
            overview: Load::Ready(overview),
            listening: Load::Ready(Listening {
                hours: vec![8, 3, 1, 0, 0, 0, 2, 6, 14, 20, 22, 24, 28, 14, 19, 31, 52, 48, 45, 63, 57, 41, 30, 17],
                hours_sampled: false,
                listening_secs: 3 * day as u64 + 3 * 3600,
                previous_listening_secs: 2 * day as u64 + 6 * 3600,
            }),
            genres: Load::Ready(Genres {
                points: (0..8).collect(),
                series: [
                    ("pop", [70, 74, 80, 77, 85, 88, 82, 89]),
                    ("electronic", [42, 48, 55, 50, 61, 58, 66, 72]),
                    ("indie", [60, 57, 52, 55, 49, 51, 47, 49]),
                    ("rock", [35, 40, 38, 44, 41, 46, 50, 44]),
                    ("female vocalists", [20, 22, 25, 24, 28, 30, 29, 31]),
                ]
                .map(|(n, v)| GenreSeries { name: n.into(), shares: shares(v) })
                .to_vec(),
            }),
            discovery: Load::Ready(Discovery {
                discoveries: Discoveries { new_artists: 0.18, new_albums: 0.30, new_tracks: 0.28, top_new_artist: Some(item("Wren Okafor", "", 14, None)) },
                fingerprint: [
                    (FingerprintKind::Consistency, 57.0, 81.0),
                    (FingerprintKind::DiscoveryRate, 18.0, 15.0),
                    (FingerprintKind::Variance, 37.0, 28.0),
                    (FingerprintKind::Concentration, 25.0, 61.0),
                    (FingerprintKind::ReplayRate, 22.0, 32.0),
                ]
                .map(|(kind, value, previous)| FingerprintMetric { kind, value, previous })
                .to_vec(),
            }),
            decades: if std::env::var_os("PROBE_FAILED").is_some() {
                Load::Failed("Last.fm is having trouble right now. Try again later.".into())
            } else {
                Load::Ready([(1970, 22), (1980, 41), (1990, 96), (2000, 133), (2010, 310), (2020, 682)].map(|(y, s)| Decade { start_year: y, scrobbles: s, top_album: "Harbour Lights".into() }).to_vec())
            },
            mainstream: Load::Ready(Mainstream { score: 47.0, previous: Some(47.0), most_obscure_artist: Some("Wren Okafor".into()) }),
            leaderboard: Load::Ready(Leaderboard {
                range,
                entries: vec![
                    friend("Sam", false, 1612, 1, 1, None),
                    friend("Maya", false, 1433, 2, 3, None),
                    friend("rj", true, 1284, 3, 5, None),
                    friend("Leo", false, 978, 4, 2, None),
                    friend("Alex", false, 702, 5, 4, None),
                    friend("Robin", false, 655, 6, 6, Some("Saint Ivory – Glasshouse")),
                    friend("Jordan", false, 412, 7, 7, None),
                    friend("Kai", false, 88, 8, 8, None),
                ],
                matches: vec![
                    MusicalMatch { friend: "Sam".into(), kind: MatchKind::TopArtist, name: "Mira Lane".into(), artist: String::new(), image_url: None },
                    MusicalMatch { friend: "Maya".into(), kind: MatchKind::TopTrack, name: "Night Drive".into(), artist: "Mira Lane".into(), image_url: None },
                ],
            }),
            updated_at: Some(Utc::now().timestamp() - 120),
        }
    }

    /// Renders the page with the canvas data to `PROBE_PNG`, `PROBE_WIDTH` wide; `PROBE_DEVICE` shows the
    /// device's stats and `PROBE_LOADING` the first load.
    #[test]
    #[ignore = "visual probe, needs a display"]
    fn stats_png() {
        crate::ensure_schema();
        gtk::init().unwrap();
        let _ = adw::init();
        crate::register_resources();
        gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap()).add_resource_path("/dev/dergs/Tonearm/icons");
        load_style();
        let width = std::env::var("PROBE_WIDTH").ok().and_then(|w| w.parse().ok()).unwrap_or(1100);
        let source = if std::env::var_os("PROBE_DEVICE").is_some() { Source::Device } else { Source::LastFm("rj".into()) };
        let page = Page::new(source);
        let stats = page.current();
        if std::env::var_os("PROBE_LOADING").is_none() {
            *stats.sections.borrow_mut() = sections();
        }
        stats.running.set(true);
        page.render(&stats, None);
        let (view, height): (gtk::Widget, i32) = (page.widget.clone().upcast(), if width < 760 { 5200 } else { 3000 });
        let win = adw::Window::new();
        win.set_default_size(width, height);
        win.set_content(Some(&view));
        win.present();
        let ctx = glib::MainContext::default();
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_millis(1500) {
            while ctx.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let w = win.upcast_ref::<gtk::Widget>();
        let snap = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(w)).snapshot(&snap, f64::from(w.width()), f64::from(w.height()));
        let tex = w.native().unwrap().renderer().unwrap().render_texture(snap.to_node().unwrap(), None);
        tex.save_to_png(std::env::var("PROBE_PNG").unwrap_or_else(|_| "stats.png".into())).unwrap();
    }
}
