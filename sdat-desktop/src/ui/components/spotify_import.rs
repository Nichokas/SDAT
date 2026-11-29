//! "Import Spotify Playlist…" and "Import Spotify Liked Songs…" in the main menu: copy a
//! public Spotify playlist into a new TIDAL playlist, or the Liked Songs of a Spotify data
//! export into the favourite tracks.
//!
//! One import runs at a time, in the background: [`indicator`] follows it from the sidebar
//! header, and a toast reports the result.

use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adw::prelude::*;
use gtk::{cairo, gio};
use tonearm_core::spotify_import::{self, LikedSongsReport, Progress, Report, Stage};
use tonearm_core::{CoreError, CoreResult, spotify};

use crate::i18n::{tr, trf};
use crate::ui::window::{account_changing, toast, toast_with_button, window};
use crate::{api, router};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Playlist,
    LikedSongs,
}

/// The running import, shared with its worker thread.
struct Run {
    kind: Kind,
    cancelled: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<Progress>>>,
}

/// The sidebar header's button and the popover it opens.
struct Indicator {
    button: gtk::MenuButton,
    pie: gtk::DrawingArea,
    /// The share of the stage that is done, `None` while its size is unknown.
    fraction: Rc<Cell<Option<f64>>>,
    title: gtk::Label,
    detail: gtk::Label,
    bar: gtk::ProgressBar,
    cancel: gtk::Button,
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
    static INDICATOR: RefCell<Option<Indicator>> = const { RefCell::new(None) };
    /// The toast with the last import's result, which belongs to the account that ran it.
    static RESULT: RefCell<Option<adw::Toast>> = const { RefCell::new(None) };
}

fn running() -> bool {
    RUN.with_borrow(Option::is_some)
}

/// Asks for the playlist link, then imports it.
pub fn present_playlist(window: &adw::ApplicationWindow) {
    if refuse_start() {
        return;
    }
    let ad = adw::AlertDialog::new(
        Some(&tr("Import Spotify Playlist")),
        Some(&tr("Paste the link of a public Spotify playlist. SDAT creates a TIDAL playlist with the tracks TIDAL has.")),
    );
    let entry = gtk::Entry::builder().activates_default(true).placeholder_text("https://open.spotify.com/playlist/…").width_chars(40).build();
    ad.set_extra_child(Some(&entry));
    ad.add_response("cancel", &tr("Cancel"));
    ad.add_response("import", &tr("Import"));
    ad.set_response_appearance("import", adw::ResponseAppearance::Suggested);
    ad.set_response_enabled("import", false);
    ad.set_default_response(Some("import"));
    ad.set_close_response("cancel");
    let dialog = ad.downgrade();
    entry.connect_changed(move |e| {
        if let Some(d) = dialog.upgrade() {
            d.set_response_enabled("import", spotify::playlist_id(&e.text()).is_some());
        }
    });
    ad.connect_response(None, move |_, response| {
        if response == "import" {
            let link = entry.text().to_string();
            start(Kind::Playlist, move |progress, cancelled| spotify_import::import_spotify_playlist(&link, progress, cancelled), playlist_done);
        }
    });
    ad.present(Some(window));
}

/// Explains where the file comes from, then imports the one the user picks.
pub fn present_liked_songs(window: &adw::ApplicationWindow) {
    if refuse_start() {
        return;
    }
    let ad = adw::AlertDialog::new(
        Some(&tr("Import Spotify Liked Songs")),
        Some(&tr("Choose the YourLibrary.json file from your Spotify account data. SDAT adds the songs TIDAL has to your favourite tracks.")),
    );
    let steps = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(4).build();
    let ask = adw::ActionRow::builder().title(tr("1. Ask for your account data")).subtitle(tr("spotify.com › Account › Privacy")).activatable(true).build();
    ask.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    ask.connect_activated(|row| {
        let parent = row.root().and_downcast::<gtk::Window>();
        gtk::UriLauncher::new("https://www.spotify.com/account/privacy/").launch(parent.as_ref(), gio::Cancellable::NONE, |result| {
            if let Err(e) = result {
                log::warn!("opening the Spotify privacy page failed error={e}");
            }
        });
    });
    steps.append(&ask);
    steps.append(&adw::ActionRow::builder().title(tr("2. Wait for Spotify's email")).subtitle(tr("It can take a few days")).build());
    steps.append(&adw::ActionRow::builder().title(tr("3. Unzip what Spotify sends")).subtitle(tr("Inside is YourLibrary.json")).build());
    ad.set_extra_child(Some(&steps));
    ad.add_response("cancel", &tr("Cancel"));
    ad.add_response("choose", &tr("Choose File…"));
    ad.set_response_appearance("choose", adw::ResponseAppearance::Suggested);
    ad.set_default_response(Some("choose"));
    ad.set_close_response("cancel");
    let w = window.downgrade();
    ad.connect_response(None, move |_, response| {
        if response != "choose" {
            return;
        }
        let w = w.clone();
        glib::spawn_future_local(async move {
            let Some(w) = w.upgrade() else { return };
            if let Some(library) = choose_library(&w).await {
                start(Kind::LikedSongs, move |progress, cancelled| spotify_import::import_spotify_liked_songs(&library, progress, cancelled), liked_songs_done);
            }
        });
    });
    ad.present(Some(window));
}

/// The contents of the JSON file the user picks, or `None` when they pick none.
async fn choose_library(window: &adw::ApplicationWindow) -> Option<Vec<u8>> {
    let json = gtk::FileFilter::new();
    json.set_name(Some(&tr("JSON files")));
    json.add_mime_type("application/json");
    json.add_suffix("json");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&json);
    let dialog = gtk::FileDialog::builder().title(tr("Choose YourLibrary.json")).filters(&filters).default_filter(&json).modal(true).build();
    let file = dialog.open_future(Some(window)).await.ok()?;
    match file.load_contents_future().await {
        Ok((bytes, _)) => Some(bytes.to_vec()),
        Err(e) => {
            log::warn!("reading the Spotify library file failed error={e}");
            toast(&tr("SDAT can't read this file."));
            None
        }
    }
}

/// Also refuses while the account changes: `forget` ran before the change, so an import started
/// now would outlive it.
fn refuse_start() -> bool {
    if account_changing() {
        toast(&tr("An account change is in progress"));
        return true;
    }
    if running() {
        toast(&tr("A Spotify import is already running"));
    }
    running()
}

/// Runs `job` in the background and passes its result to `done` on the main loop, unless the
/// account changed meanwhile.
fn start<R: Send + 'static>(kind: Kind, job: impl FnOnce(&(dyn Fn(Progress) + Sync), &(dyn Fn() -> bool + Sync)) -> CoreResult<R> + Send + 'static, done: fn(anyhow::Result<R>)) {
    if refuse_start() {
        return;
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress: Arc<Mutex<Option<Progress>>> = Arc::default();
    RUN.set(Some(Run { kind, cancelled: Arc::clone(&cancelled), progress: Arc::clone(&progress) }));
    show_indicator(kind);
    glib::spawn_future_local(async move {
        let mine = Arc::clone(&cancelled);
        let result = api::run(move || job(&|p| *progress.lock().unwrap_or_else(PoisonError::into_inner) = Some(p), &|| cancelled.load(Ordering::SeqCst))).await;
        // An account change cleared this run: its result belongs to the previous account.
        let current = RUN.with_borrow(|run| run.as_ref().is_some_and(|r| Arc::ptr_eq(&r.cancelled, &mine)));
        if !current {
            return;
        }
        RUN.set(None);
        hide_indicator();
        done(result);
    });
}

fn playlist_done(result: anyhow::Result<Report>) {
    // A failed import may have created its playlist too.
    super::add_to_playlist::forget();
    match result {
        Ok(report) => show_result(toast_with_button(&playlist_summary(&report), &tr("Details"), move || present_playlist_report(&report))),
        Err(e) => failed(&e, &tr("Could not import the playlist")),
    }
}

fn liked_songs_done(result: anyhow::Result<LikedSongsReport>) {
    // Even a stopped import has added the songs before it: the open page and the hearts may show them.
    router::invalidate_kept_pages();
    router::refresh();
    super::favourite_button::recheck_track_favourites();
    match result {
        Ok(report) => show_result(toast_with_button(&liked_songs_summary(&report), &tr("Details"), move || present_liked_songs_report(&report))),
        Err(e) => failed(&e, &tr("Could not import the Liked Songs")),
    }
}

/// Stops the import and hides its result before the account changes: both belong to the account.
pub fn forget() {
    if let Some(run) = RUN.take() {
        run.cancelled.store(true, Ordering::SeqCst);
        hide_indicator();
    }
    if let Some(result) = RESULT.take() {
        result.dismiss();
    }
}

fn show_result(toast: adw::Toast) {
    if let Some(previous) = RESULT.replace(Some(toast)) {
        previous.dismiss();
    }
}

fn failed(e: &anyhow::Error, fallback: &str) {
    match e.downcast_ref::<CoreError>() {
        Some(CoreError::Cancelled(_)) => {}
        // The core words the import's own failures (a private playlist, the wrong file) for the user.
        Some(CoreError::Other(message)) => toast(message),
        Some(CoreError::NotSignedIn) => toast(&tr("Sign in to TIDAL to import from Spotify")),
        _ => {
            log::error!("a Spotify import failed error={e:#}");
            toast(fallback);
        }
    }
}

fn playlist_summary(report: &Report) -> String {
    let imported = trf("Imported %s tracks into %s", &[&report.imported, &report.name]);
    if report.missing.is_empty() { imported } else { format!("{imported} · {}", trf("%s not on TIDAL", &[&report.missing.len()])) }
}

fn liked_songs_summary(report: &LikedSongsReport) -> String {
    let added = trf("%s Liked Songs added", &[&report.added]);
    if report.missing.is_empty() { added } else { format!("{added} · {}", trf("%s not on TIDAL", &[&report.missing.len()])) }
}

fn present_playlist_report(report: &Report) {
    let mut body = Vec::new();
    if report.skipped > 0 {
        body.push(trf("%s entries were skipped: local files, podcast episodes or tracks Spotify no longer has.", &[&report.skipped]));
    }
    let route = format!("playlist/{}", report.playlist_id);
    present_report(&trf("Imported %s tracks into %s", &[&report.imported, &report.name]), &body, &report.missing, &tr("Open Playlist"), route);
}

fn present_liked_songs_report(report: &LikedSongsReport) {
    let mut body = vec![trf("%s added to your tracks, %s already in My Collection.", &[&report.added, &report.already])];
    if report.skipped > 0 {
        body.push(trf("%s entries were skipped: local files or tracks Spotify no longer has.", &[&report.skipped]));
    }
    present_report(&trf("%s Liked Songs added", &[&report.added]), &body, &report.missing, &tr("Open Tracks"), "my-collection/tracks".into());
}

/// What the import left out: the tracks TIDAL does not have, so the user can look for them by hand.
fn present_report(heading: &str, body: &[String], missing: &[String], open: &str, route: String) {
    let Some(window) = window() else { return };
    let mut body = body.to_vec();
    if !missing.is_empty() {
        body.push(trf("%s tracks are not on TIDAL:", &[&missing.len()]));
    }
    let ad = adw::AlertDialog::new(Some(heading), Some(&body.join("\n\n")));
    if !missing.is_empty() {
        let list = gtk::Label::builder().label(missing.join("\n")).selectable(true).xalign(0.0).wrap(true).build();
        let scroll = gtk::ScrolledWindow::builder().child(&list).min_content_height(200).hscrollbar_policy(gtk::PolicyType::Never).build();
        ad.set_extra_child(Some(&scroll));
    }
    ad.add_response("close", &tr("Close"));
    ad.add_response("open", open);
    ad.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    ad.connect_response(Some("open"), move |_, _| router::navigate(&route));
    ad.present(Some(&window));
}

/// The sidebar header's button for the running import; hidden while none runs.
pub fn indicator() -> gtk::Widget {
    let fraction = Rc::new(Cell::new(None::<f64>));
    let pie = gtk::DrawingArea::builder().content_width(16).content_height(16).build();
    let f = Rc::clone(&fraction);
    pie.set_draw_func(move |area, cr, w, h| draw_pie(cr, &area.color(), f64::from(w), f64::from(h), f.get()));

    let title = gtk::Label::builder().xalign(0.0).css_classes(["heading"]).build();
    let detail = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "dim-label"]).build();
    let labels = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    labels.append(&title);
    labels.append(&detail);
    let cancel = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(tr("Cancel Import")).valign(gtk::Align::Center).css_classes(["circular"]).build();
    cancel.connect_clicked(|_| {
        RUN.with_borrow(|run| {
            if let Some(run) = run {
                run.cancelled.store(true, Ordering::SeqCst);
            }
        });
    });
    let top = gtk::Box::builder().spacing(10).build();
    top.append(&labels);
    top.append(&cancel);
    let bar = gtk::ProgressBar::new();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).width_request(300).margin_top(6).margin_bottom(6).margin_start(6).margin_end(6).build();
    content.append(&top);
    content.append(&bar);
    let popover = gtk::Popover::builder().child(&content).build();

    let button = gtk::MenuButton::builder().child(&pie).popover(&popover).visible(false).build();
    INDICATOR.set(Some(Indicator { button: button.clone(), pie, fraction, title, detail, bar, cancel }));
    button.upcast()
}

fn show_indicator(kind: Kind) {
    INDICATOR.with_borrow(|i| {
        let Some(i) = i else { return };
        i.title.set_label(&match kind {
            Kind::Playlist => tr("Importing Spotify Playlist"),
            Kind::LikedSongs => tr("Importing Liked Songs"),
        });
        i.button.set_visible(true);
    });
    refresh_indicator();
    glib::timeout_add_local(Duration::from_millis(100), || {
        if !running() {
            return glib::ControlFlow::Break;
        }
        refresh_indicator();
        glib::ControlFlow::Continue
    });
}

fn hide_indicator() {
    INDICATOR.with_borrow(|i| {
        if let Some(i) = i {
            i.button.popdown();
            i.button.set_visible(false);
        }
    });
}

/// Shows the running import's progress, which its worker thread writes.
fn refresh_indicator() {
    let Some((kind, progress)) = RUN.with_borrow(|run| run.as_ref().map(|r| (r.kind, *r.progress.lock().unwrap_or_else(PoisonError::into_inner)))) else { return };
    INDICATOR.with_borrow(|i| {
        let Some(i) = i else { return };
        let stage = progress.map_or(Stage::Reading, |p| p.stage);
        let fraction = progress.filter(|p| p.total > 0 && !(kind == Kind::Playlist && p.stage == Stage::Saving)).map(|p| p.done as f64 / p.total as f64);
        i.detail.set_label(&label(kind, progress));
        // A playlist import always finishes saving, so that a cancel never leaves half a playlist.
        i.cancel.set_sensitive(kind == Kind::LikedSongs || stage != Stage::Saving);
        match fraction {
            Some(f) => i.bar.set_fraction(f),
            None => i.bar.pulse(),
        }
        i.fraction.set(fraction);
        i.pie.queue_draw();
        let percent = fraction.map_or_else(String::new, |f| format!(", {:.0}%", f * 100.0));
        i.button.set_tooltip_text(Some(&format!("{}{percent}", i.title.label())));
    });
}

fn label(kind: Kind, progress: Option<Progress>) -> String {
    let Some(p) = progress else { return tr("Reading from Spotify…") };
    match (p.stage, kind) {
        (Stage::Saving, Kind::Playlist) => tr("Creating the playlist…"),
        _ if p.total == 0 => tr("Reading from Spotify…"),
        (Stage::Reading, _) => trf("Reading from Spotify… %s of %s", &[&p.done, &p.total]),
        (Stage::Matching, _) => trf("Finding tracks on TIDAL… %s of %s", &[&p.done, &p.total]),
        (Stage::Saving, Kind::LikedSongs) => trf("Adding to My Collection… %s of %s", &[&p.done, &p.total]),
    }
}

/// A pie of the done share inside a faint ring; a turning quarter while the share is unknown.
fn draw_pie(cr: &cairo::Context, fg: &gtk::gdk::RGBA, w: f64, h: f64, fraction: Option<f64>) {
    let (cx, cy, r) = (w / 2.0, h / 2.0, w.min(h) / 2.0 - 1.5);
    cr.set_source_color(&gtk::gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), fg.alpha() * 0.3));
    cr.set_line_width(1.5);
    cr.arc(cx, cy, r, 0.0, TAU);
    // Cairo reports errors only for a broken context, which the next draw replaces.
    if let Err(e) = cr.stroke() {
        log::debug!("import pie stroke error={e}");
    }
    let (start, sweep) = match fraction {
        Some(f) => (-PI / 2.0, f * TAU),
        None => ((glib::monotonic_time() as f64 / 1_000_000.0).fract() * TAU, TAU / 4.0),
    };
    cr.set_source_color(fg);
    cr.move_to(cx, cy);
    cr.arc(cx, cy, r, start, start + sweep);
    cr.close_path();
    if let Err(e) = cr.fill() {
        log::debug!("import pie fill error={e}");
    }
}
