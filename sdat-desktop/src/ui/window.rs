//! Port of `internal/ui/window*.go`: the main window, its actions, dialogs and popups.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use adw::prelude::*;
use gtk::gio;

use crate::i18n::{tr, trf, trn};
use crate::ui::accels::PRIMARY;
use crate::ui::components::sidebar::{lyrics, player_view, queue};
use crate::ui::components::{RouteButton, linking, media_viewer};
use crate::ui::dsl::{on_signal, clamp, W, label, spacing, hstack, on_state, on_state_lazy, vstack};
use crate::{api, drive, model, player, router, secrets, settings, state};

thread_local! {
    static WINDOW: RefCell<Option<adw::ApplicationWindow>> = const { RefCell::new(None) };
    static ACCOUNT_CHANGING: Cell<bool> = const { Cell::new(false) };
    static TOASTS: RefCell<Option<adw::ToastOverlay>> = const { RefCell::new(None) };
}

enum AccountChangeStatus {
    Completed,
    InProgress,
}

#[derive(Default)]
struct AccountChangeGuard {
    paused: bool,
}

impl AccountChangeGuard {
    fn pause(&mut self) {
        self.paused = true;
        crate::ui::components::add_to_playlist::begin_account_change();
        crate::ui::components::favourite_button::track_favourites_available().set(false);
    }

    fn resume(&mut self) {
        if std::mem::take(&mut self.paused) {
            crate::ui::components::favourite_button::track_favourites_available().set(state::signed_in_changed().get());
            crate::ui::components::add_to_playlist::end_account_change();
        }
    }
}

impl Drop for AccountChangeGuard {
    fn drop(&mut self) {
        self.resume();
        ACCOUNT_CHANGING.set(false);
    }
}

pub fn account_changing() -> bool {
    ACCOUNT_CHANGING.get()
}

/// Whether the app still belongs to the account it belonged to at `generation`.
pub fn session_is(generation: u64) -> bool {
    !account_changing() && secrets::session_generation() == generation
}

pub fn window() -> Option<adw::ApplicationWindow> {
    WINDOW.with(|w| w.borrow().clone())
}

pub fn toast(msg: &str) {
    player::toasts().notify(&msg.to_string());
}

/// A toast that stays until dismissed, with a button that runs `on_click`.
pub fn toast_with_button(msg: &str, button: &str, on_click: impl Fn() + 'static) -> adw::Toast {
    let t = adw::Toast::builder().title(msg).button_label(button).timeout(0).build();
    t.connect_button_clicked(move |_| on_click());
    TOASTS.with_borrow(|overlay| {
        if let Some(overlay) = overlay {
            overlay.add_toast(t.clone());
        }
    });
    t
}

fn accel(app: &adw::Application, action: &str, accels: &[String]) {
    let a: Vec<&str> = accels.iter().map(std::string::String::as_str).collect();
    app.set_accels_for_action(action, &a);
}

fn p(k: &str) -> String {
    format!("{PRIMARY}{k}")
}

fn simple(name: &str, f: impl Fn() + 'static) -> gio::SimpleAction {
    let a = gio::SimpleAction::new(name, None);
    a.connect_activate(move |_, _| f());
    a
}

fn with_string(name: &str, f: impl Fn(String) + 'static) -> gio::SimpleAction {
    let a = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
    a.connect_activate(move |_, v| {
        if let Some(s) = v.and_then(|v| v.str()) {
            f(s.to_string());
        }
    });
    a
}

fn spawn_logged(what: &'static str, fut: impl std::future::Future<Output = anyhow::Result<()>> + 'static) {
    glib::spawn_future_local(async move {
        if let Err(e) = fut.await {
            log::error!("{what} failed error={e:#}");
        }
    });
}

// ------------------------------------------------------------------ version

pub(crate) const COMMIT: &str = env!("TONEARM_COMMIT");
/// Set by packagers (`TONEARM_VERSION=1.0.0 cargo build --release`), like Go's
/// `-ldflags -X ui.Version=…`. When set, the build is a release: no "devel" stripes.
pub(crate) const VERSION: Option<&str> = option_env!("TONEARM_VERSION");

fn describe_parts(commit: &str) -> Option<(String, String, String)> {
    let re = regex::Regex::new(r"^(.*)-(\d+)-g([0-9a-f]{7})").expect("valid version regex");
    let c = re.captures(commit)?;
    Some((c[1].to_string(), c[2].to_string(), c[3].to_string()))
}

pub fn is_stable(version: Option<&str>, commit: &str) -> bool {
    if version.is_some_and(|v| !v.is_empty()) {
        return true;
    }
    matches!(describe_parts(commit), Some((_, off, _)) if off == "0")
}

fn version_prefix(v: &str) -> &'static str {
    let b = v.as_bytes();
    if b.first() == Some(&b'v') {
        if b.get(1) == Some(&b'0') { "α " } else { "" }
    } else if b.first() == Some(&b'0') {
        "α "
    } else {
        "v"
    }
}

/// The version shown in the About dialog.
///
/// `commit` is `git describe --tags --long` output (`v1.0.0-13-gabc1234`) or a bare hash.
/// Release builds (`TONEARM_VERSION` set) show just the version when built exactly at
/// the tag, else the short hash; dev builds show the nearest tag, the commits since it
/// and the short hash. (Truncating the describe string used to produce "v1.0.0-".)
pub fn version_number(version: Option<&str>, commit: &str) -> String {
    let parts = describe_parts(commit);
    let hash = match &parts {
        Some((_, _, h)) => h.clone(),
        None => commit.chars().take(7).collect(),
    };
    match version.filter(|v| !v.is_empty()) {
        None => {
            if commit.is_empty() {
                // Dev build without git metadata: fall back to Cargo.toml's version.
                return format!("{}-dev", env!("CARGO_PKG_VERSION"));
            }
            match parts {
                Some((tag, off, _)) => {
                    let tag = tag.strip_prefix('v').unwrap_or(&tag).to_string();
                    let ahead = if off == "0" { String::new() } else { format!("+{off}") };
                    format!("{}{}{} ({})", version_prefix(&tag), tag, ahead, hash)
                }
                None => format!("α git+{hash}"),
            }
        }
        Some(v) => {
            let v = v.strip_prefix('v').unwrap_or(v);
            let at_tag = parts.as_ref().is_some_and(|(t, off, _)| off == "0" && t.strip_prefix('v').unwrap_or(t) == v)
                || commit.strip_prefix('v').unwrap_or(commit) == v;
            let suffix = if commit.is_empty() || at_tag { String::new() } else { format!(" ({hash})") };
            format!("{}{}{}", version_prefix(v), v, suffix)
        }
    }
}

// ------------------------------------------------------------------ build

pub fn new_window(app: &adw::Application) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::new(app);
    WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
    window.connect_destroy(|w| {
        WINDOW.with(|slot| {
            if slot.borrow().as_ref() == Some(w) {
                *slot.borrow_mut() = None;
            }
        });
    });

    install_actions(app, &window);
    install_mouse_click_handler(&window);

    window.set_content(Some(&build(app, &window)));
    window.set_title(Some("SDAT"));
    window.set_icon_name(Some("logo-symbolic"));
    window.set_default_size(settings::window_width(), settings::window_height());
    let save = |w: &adw::ApplicationWindow| {
        let (dw, dh) = w.default_size();
        let width = if w.width() > 0 { w.width() } else { dw };
        let height = if w.height() > 0 { w.height() } else { dh };
        if width > 0 && height > 0 {
            settings::set_window_size(width, height);
        }
    };
    window.connect_default_width_notify(save);
    window.connect_default_height_notify(save);

    // Kept top-level pages hold per-account data; reload them after sign in/out.
    on_state_lazy(state::signed_in_changed(), &window, |_, _| {
        router::invalidate_kept_pages();
        router::clear_back_history();
    });
    router::navigate(&settings::default_page());

    if !is_stable(VERSION, COMMIT) {
        window.add_css_class("devel");
    }
    window
}

fn build(app: &adw::Application, window: &adw::ApplicationWindow) -> gtk::Widget {
    let layout = adw::OverlaySplitView::new();
    layout.set_sidebar(Some(&build_sidebar_layout(app, window)));
    let content = gtk::Overlay::new();
    content.set_child(Some(&build_content_layout()));
    content.add_overlay(&crate::ui::components::offline::pill());
    layout.set_content(Some(&content));
    layout.set_sidebar_width_fraction(0.4);
    layout.set_max_sidebar_width(420.0);
    layout.set_min_sidebar_width(320.0);

    let sidebar_action = gio::SimpleAction::new_stateful("toggle-sidebar", None, &true.to_variant());
    let l = layout.downgrade();
    sidebar_action.connect_activate(move |a, _| {
        let new = !a.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
        a.set_state(&new.to_variant());
        if let Some(l) = l.upgrade() {
            l.set_show_sidebar(new);
        }
    });
    window.add_action(&sidebar_action);
    accel(app, "win.toggle-sidebar", &[p("B"), "F9".into()]);

    let mv = gtk::Overlay::new();
    mv.set_child(Some(&layout));
    mv.add_overlay(media_viewer::get().widget());

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&mv));
    on_signal(player::toasts(), &toasts, |o, title| {
        // Names and error texts may hold what Pango reads as markup.
        o.add_toast(adw::Toast::builder().title(title).use_markup(false).timeout(3).build());
    });
    TOASTS.set(Some(toasts.clone()));
    toasts.upcast()
}

fn loading_view() -> gtk::Widget {
    thread_local! {
        static V: gtk::Widget = clamp(50, &adw::Spinner::new()).upcast();
    }
    V.with(std::clone::Clone::clone)
}

fn build_content_layout() -> gtk::Widget {
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&build_content_header());
    on_signal(router::navigation(), &tv, |tv, ev| {
        let lv = loading_view();
        if let Some(p) = lv.parent()
            && let Ok(old) = p.downcast::<adw::ToolbarView>()
        {
            old.set_content(gtk::Widget::NONE);
        }
        if ev.completed {
            let v = ev.result.as_ref().and_then(|r| r.view.clone());
            if let Some(v) = &v
                && let Some(p) = v.parent()
                && p != *tv.upcast_ref::<gtk::Widget>()
            {
                v.unparent();
            }
            tv.set_content(v.as_ref());
        } else {
            tv.set_content(Some(&lv));
        }
    });
    tv.upcast()
}

fn build_content_header() -> gtk::Widget {
    let home = RouteButton::new("home", true).title(&tr("Home")).icon("go-home-symbolic").tooltip(&tr("Navigate to Home"));
    let explore = RouteButton::new("explore", true).title(&tr("Explore")).icon("compass2-symbolic").tooltip(&tr("Navigate to Explore"));
    let collection = RouteButton::new("my-collection", true)
        .title(&tr("Collection"))
        .icon("library-symbolic")
        .tooltip(&tr("Navigate to Collection"));
    let stats = RouteButton::new("stats", true).title(&tr("Stats")).icon("stats-symbolic").tooltip(&tr("Navigate to Stats"));
    let default_toolbar = spacing(
        hstack(&[home.button.upcast_ref(), explore.button.upcast_ref(), collection.button.upcast_ref(), stats.button.upcast_ref()]),
        3,
    );

    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    let toggle = gtk::Button::from_icon_name("dock-left-symbolic").tooltip(&tr("Toggle Sidebar"));
    toggle.set_action_name(Some("win.toggle-sidebar"));
    let back = gtk::Button::from_icon_name("left-symbolic").visible(false).tooltip(&tr("Navigate Back"));
    back.set_action_name(Some("win.navigate-back"));
    on_signal(router::history_updated(), &back, |b, n| b.set_visible(*n > 0));
    header.pack_start(&toggle);
    header.pack_start(&back);
    header.set_title_widget(Some(&default_toolbar));

    on_signal(router::navigation(), &header, move |h, ev| {
        let tb = if ev.completed { ev.result.as_ref().and_then(|r| r.toolbar.clone()) } else { None };
        match tb {
            Some(t) => {
                if t.parent().is_some() && t.parent().as_ref() != Some(h.upcast_ref()) {
                    t.unparent();
                }
                h.set_title_widget(Some(&t));
            }
            None => h.set_title_widget(Some(&default_toolbar)),
        }
    });
    header.upcast()
}

fn build_sidebar_header(app: &adw::Application, window: &adw::ApplicationWindow) -> gtk::Widget {
    let title = adw::WindowTitle::new("SDAT", "");
    let w = window.downgrade();
    on_signal(router::navigation(), &title, move |_, ev| {
        if ev.completed
            && let (Some(w), Some(r)) = (w.upgrade(), ev.result.as_ref())
        {
            w.set_title(Some(&format!("SDAT - {}", r.page_title)));
        }
    });

    let menu = gio::Menu::new();
    menu.append(Some(&tr("Sign In…")), Some("win.sign-in"));
    menu.append(Some(&tr("Set as Default Page")), Some("win.set-as-default"));
    menu.append(Some(&tr("Import Spotify Playlist…")), Some("win.import-spotify"));
    menu.append(Some(&tr("Import Spotify Liked Songs…")), Some("win.import-spotify-liked-songs"));
    menu.append(Some(&tr("Transfer Library…")), Some("win.transfer-library"));
    menu.append(Some(&tr("Join Shared Playlist…")), Some("win.join-playlist"));
    menu.append(Some(&tr("Keyboard Shortcuts")), Some("app.shortcuts"));
    menu.append(Some(&tr("Preferences")), Some("app.preferences"));
    menu.append(Some(&tr("About SDAT")), Some("app.about"));
    menu.append(Some(&tr("Quit")), Some("app.quit"));
    on_state(state::signed_in_changed(), &menu, |m, signed_in| {
        m.remove(0);
        if *signed_in {
            m.insert(0, Some(&tr("Sign Out")), Some("win.sign-out"));
        } else {
            m.insert(0, Some(&tr("Sign In…")), Some("win.sign-in"));
        }
    });

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&title));
    header.set_show_back_button(false);
    header.set_show_end_title_buttons(false);
    header.set_centering_policy(adw::CenteringPolicy::Strict);
    header.pack_start(&RouteButton::new("search", false).icon("loupe-symbolic").tooltip(&tr("Search")).button);

    let mb = gtk::MenuButton::new();
    mb.set_icon_name("menu-symbolic");
    mb.set_menu_model(Some(&menu));
    mb.set_tooltip_text(Some(&tr("Main Menu")));
    let mbw = mb.downgrade();
    window.add_action(&simple("main-menu", move || {
        if let Some(m) = mbw.upgrade() {
            m.popup();
        }
    }));
    accel(app, "win.main-menu", &["F10".into()]);
    header.pack_end(&mb);
    header.pack_end(&RouteButton::new("feed", false).icon("bell-outline-symbolic").tooltip(&tr("Feed")).button);
    header.pack_end(&crate::ui::components::spotify_import::indicator());
    header.upcast()
}

fn build_sidebar_layout(app: &adw::Application, window: &adw::ApplicationWindow) -> gtk::Widget {
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&build_sidebar_header(app, window));
    tv.add_top_bar(&crate::ui::components::sidebar::handoff::banner());
    let stack = adw::ViewStack::new();
    stack.add_titled_with_icon(&player_view::new_player(), Some("player"), &tr("Player"), "music-note-outline-symbolic");
    stack.add_titled_with_icon(&lyrics::new_lyrics_panel(), Some("lyrics"), &tr("Lyrics"), "chat-bubble-text-symbolic");
    stack.add_titled_with_icon(&queue::new_queue(), Some("queue"), &tr("Queue"), "music-queue-symbolic");
    tv.set_content(Some(&stack));

    let switcher = adw::ViewSwitcher::new();
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    switcher.set_stack(Some(&stack));
    let center = gtk::CenterBox::new().hmargin(7).vmargin(6);
    center.set_center_widget(Some(&switcher));
    tv.add_bottom_bar(&center);
    tv.set_bottom_bar_style(adw::ToolbarStyle::Flat);
    tv.upcast()
}

// ------------------------------------------------------------------ actions

/// Fetches the tracks a `type/id` queue target refers to.
async fn queue_target_tracks(kind: String, id: String) -> anyhow::Result<Vec<crate::model::Track>> {
    Ok(match (kind.as_str(), id.as_str()) {
        ("track", _) => vec![api::run(move || crate::service::get_track(&id)).await?],
        ("album", _) => crate::cache::all_tracks(crate::cache::Job::Album(id)).await?,
        ("playlist", _) => crate::cache::all_tracks(crate::cache::Job::Playlist(id)).await?,
        ("artist", _) => {
            api::run(move || {
                let page = api::artist_page(&id)?;
                let mut tracks = vec![];
                if let Some(m) = page.items.iter().find(|i| i.module_id == "ARTIST_TOP_TRACKS") {
                    for item in &m.items {
                        if let api::legacy::ItemData::Track(t) = &item.data {
                            tracks.push(model::track_from_v2(t));
                        }
                    }
                }
                Ok::<_, anyhow::Error>(tracks)
            })
            .await?
        }
        ("my_collection", "tracks") => {
            if secrets::user_id().is_empty() {
                log::warn!("user not logged in, ignoring action");
                return Ok(vec![]);
            }
            crate::cache::all_tracks(crate::cache::Job::FavouriteTracks).await?
        }
        _ => anyhow::bail!("unknown object type to add to queue type={kind}"),
    })
}

/// Handles `win.player.queue` (append) and `win.player.play-next` (`next`).
/// The parameter has the form `type/id`.
fn queue_param(param: &str, next: bool) {
    if crate::live::refuses_offline() {
        return;
    }
    let Some((kind, id)) = param.split_once('/').filter(|(_, id)| !id.contains('/')) else {
        log::error!("parameter doesn't follow the format 'type/id' action=win.player.queue parameter={param}");
        return;
    };
    let (kind, id) = (kind.to_string(), id.to_string());
    if next {
        // Take the place in line now, so slow fetches can't reorder requests.
        let ticket = player::play_next_ticket();
        spawn_logged("play next", async move {
            let r = queue_target_tracks(kind, id).await;
            // A Listen Together guest sends the batch to the host instead.
            player::complete_play_next(ticket, r.as_ref().map(Clone::clone).unwrap_or_default(), None);
            r.map(drop)
        });
    } else if kind == "track" {
        queue_track(id);
    } else {
        spawn_logged("queue tracks", async move {
            queue_tracks(queue_target_tracks(kind, id).await?);
            Ok(())
        });
    }
}

fn ids(t: &[model::Track]) -> Vec<String> {
    t.iter().map(|t| t.id().to_string()).collect()
}

/// Queues one track; a Listen Together guest asks the host instead.
fn queue_track(id: String) {
    if !crate::live::user_enqueue(std::slice::from_ref(&id)) {
        spawn_logged("queue track", async move { player::add_track_to_user_queue(&id).await });
    }
}

fn queue_tracks(t: Vec<model::Track>) {
    if !crate::live::user_enqueue(&ids(&t)) {
        player::add_tracklist_to_user_queue(t);
    }
}

fn sign_in(window: &adw::ApplicationWindow) {
    let w = window.downgrade();
    glib::spawn_future_local(async move {
        let dlc = match api::run(api::request_device_linking_challenge).await {
            Ok(d) => d,
            Err(e) => {
                toast(&tr("Sign in failed or aborted"));
                log::log!(crate::diagnostics::warn_on_network(&e), "sign in failed error={e:#}");
                return;
            }
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let c = Arc::clone(&cancelled);
        let win = w.upgrade();
        let dialog = linking::new_linking(win.clone().map(gtk::prelude::Cast::upcast), &dlc.user_code, &dlc.verification_uri_complete, Rc::new(move || c.store(true, Ordering::SeqCst)));
        dialog.present(win.as_ref());
        let c = Arc::clone(&cancelled);
        let r = api::run(move || api::poll_device_linking_status(&dlc.device_code, dlc.interval, dlc.expires_in, &|| c.load(Ordering::SeqCst))).await;
        dialog.force_close();
        match r {
            Err(e) => {
                toast(&tr("Sign in failed or aborted"));
                log::log!(crate::diagnostics::warn_on_network(&e), "sign in failed error={e:#}");
            }
            Ok(resp) => {
                let token = resp.refresh_token.clone();
                match update_session(Some(token)).await {
                    Ok(AccountChangeStatus::Completed) => toast(&trf("Signed in as %s", &[&resp.user.email])),
                    Ok(AccountChangeStatus::InProgress) => {}
                    Err(e) => {
                        log::error!("failed to store refresh token error={e:#}");
                        toast(&tr("Sign in failed: the keyring could not store the session"));
                    }
                }
            }
        }
    });
}

async fn update_session(refresh_token: Option<String>) -> anyhow::Result<AccountChangeStatus> {
    if ACCOUNT_CHANGING.replace(true) {
        toast(&tr("An account change is already in progress"));
        return Ok(AccountChangeStatus::InProgress);
    }
    let mut change = AccountChangeGuard::default();
    // The keyring worker can finish after its caller stops waiting.
    glib::spawn_future_local(async move {
        let was_signed_in = state::signed_in_changed().get();
        crate::ui::components::spotify_import::forget();
        if was_signed_in {
            // Detach with the old account's credentials before replacing them.
            crate::handoff::stop();
        }
        change.pause();
        let result = api::run(move || secrets::change_session(refresh_token.as_deref())).await;
        if result.is_ok() {
            crate::cache::allow_prefetch_again();
            state::notify_signed_in_changed();
        }
        let signed_in = state::signed_in_changed().get();
        if was_signed_in && signed_in {
            crate::handoff::start();
        }
        change.resume();
        if result.is_ok() {
            router::refresh();
        }
        result.map(|()| AccountChangeStatus::Completed)
    })
    .await
    .map_err(|_| anyhow::anyhow!("account change task failed"))?
}

fn install_actions(app: &adw::Application, window: &adw::ApplicationWindow) {
    let w = window.downgrade();
    let wa = move || w.upgrade();

    let ww = wa.clone();
    app.add_action(&simple("about", move || {
        if let Some(w) = ww() {
            present_about(&w);
        }
    }));
    let ww = wa.clone();
    app.add_action(&simple("preferences", move || {
        if let Some(w) = ww() {
            present_preferences(&w);
        }
    }));
    accel(app, "app.preferences", &[p("comma"), p("p")]);
    let ww = wa.clone();
    app.add_action(&simple("shortcuts", move || {
        if let Some(w) = ww() {
            present_shortcuts(&w);
        }
    }));
    accel(app, "app.shortcuts", &[p("question")]);
    let a = app.downgrade();
    app.add_action(&simple("quit", move || {
        if let Some(a) = a.upgrade() {
            a.quit();
        }
    }));
    accel(app, "app.quit", &[p("q")]);

    let ww = wa.clone();
    window.add_action(&simple("close", move || {
        if let Some(w) = ww() {
            w.close();
        }
    }));
    accel(app, "win.close", &[p("w")]);
    let ww = wa.clone();
    window.add_action(&simple("import-spotify", move || {
        if let Some(w) = ww() {
            crate::ui::components::spotify_import::present_playlist(&w);
        }
    }));
    let ww = wa.clone();
    window.add_action(&simple("import-spotify-liked-songs", move || {
        if let Some(w) = ww() {
            crate::ui::components::spotify_import::present_liked_songs(&w);
        }
    }));
    let ww = wa.clone();
    let transfer = simple("transfer-library", move || {
        if let Some(w) = ww() {
            crate::ui::components::library_transfer::present(&w);
        }
    });
    on_state(state::signed_in_changed(), &transfer, |a, signed_in| a.set_enabled(*signed_in));
    window.add_action(&transfer);
    let ww = wa.clone();
    let join = simple("join-playlist", move || {
        if let Some(w) = ww() {
            crate::ui::components::join_playlist::present(&w, "");
        }
    });
    on_state(state::signed_in_changed(), &join, |a, signed_in| a.set_enabled(*signed_in));
    window.add_action(&join);
    window.add_action(&simple("navigate-back", router::back));
    accel(app, "win.navigate-back", &["<Alt>Left".into()]);
    window.add_action(&simple("search", || router::navigate("search")));
    accel(app, "win.search", &[p("f")]);

    window.add_action(&with_string("player.play-track", |id| {
        if !crate::live::guest_refuses() {
            spawn_logged("play track", async move { player::play_track_id(&id).await });
        }
    }));
    window.add_action(&with_string("player.play-playlist", |id| {
        if !crate::live::guest_refuses() {
            spawn_logged("play playlist", async move { player::play_playlist(&id, false).await });
        }
    }));
    window.add_action(&simple("player.shuffle", || {
        if !crate::live::guest_refuses() {
            player::toggle_shuffle();
        }
    }));
    accel(app, "win.player.shuffle", &[p("s")]);
    window.add_action(&simple("player.next", crate::live::user_next));
    accel(app, "win.player.next", &[p("Right")]);
    window.add_action(&simple("player.play-pause", crate::live::user_play_pause));
    window.add_action(&simple("player.previous", || {
        if !crate::live::guest_refuses() {
            player::previous();
        }
    }));
    accel(app, "win.player.previous", &[p("Left")]);
    window.add_action(&simple("player.repeat", || {
        if !crate::live::guest_refuses() {
            player::cycle_repeat_mode();
        }
    }));
    accel(app, "win.player.repeat", &[p("r")]);
    let ww = wa.clone();
    window.add_action(&with_string("playlist.add-track", move |track| {
        if let Some(w) = ww() {
            crate::ui::components::add_to_playlist::present(&w, &track);
        }
    }));
    window.add_action(&with_string("player.queue-track", queue_track));
    window.add_action(&with_string("player.queue", |p| queue_param(&p, false)));
    window.add_action(&with_string("player.play-next-track", |id| queue_param(&format!("track/{id}"), true)));
    window.add_action(&with_string("player.play-next", |p| queue_param(&p, true)));
    window.add_action(&with_string("handoff.send-to", crate::handoff::send_to));

    window.add_action(&simple("route.home", || router::navigate(&settings::default_page())));
    accel(app, "win.route.home", &[p("h")]);
    window.add_action(&with_string("route.album", |id| router::navigate(&format!("album/{id}"))));
    window.add_action(&with_string("route.playlist", |id| router::navigate(&format!("playlist/{id}"))));
    window.add_action(&with_string("route.artist", |id| router::navigate(&format!("artist/{id}"))));

    let ww = wa;
    window.add_action(&simple("sign-in", move || {
        if let Some(w) = ww() {
            sign_in(&w);
        }
    }));
    window.add_action(&simple("sign-out", || {
        glib::spawn_future_local(async {
            match update_session(None).await {
                Ok(AccountChangeStatus::Completed) => {
                    toast(&tr("Signed out"));
                    crate::player::drop_audio_cache_plan();
                    let purge = |keep_playing| {
                        glib::spawn_future_local(async move {
                            let purge = move || {
                                tonearm_core::audio_cache::purge(keep_playing);
                                anyhow::Ok(())
                            };
                            if let Err(e) = api::run(purge).await {
                                log::warn!("failed to clear the audio cache on sign-out error={e:#}");
                            }
                        });
                    };
                    // Everything now but the files of what plays; those once it stopped.
                    purge(true);
                    crate::player::stop_then(move || purge(false));
                }
                Ok(AccountChangeStatus::InProgress) => {}
                Err(e) => {
                    log::error!("failed to delete refresh token error={e:#}");
                    toast(&tr("Sign out failed"));
                }
            }
        });
    }));
    accel(app, "win.sign-out", &["<Primary>l".into()]);
    window.add_action(&simple("set-as-default", || {
        if let Some(c) = router::current() {
            settings::set_default_page(&c.path);
        }
        toast(&tr("Set current page as default"));
    }));
}

fn install_mouse_click_handler(window: &adw::ApplicationWindow) {
    let g = gtk::GestureClick::new();
    g.set_button(0);
    g.set_propagation_phase(gtk::PropagationPhase::Capture);
    let w = window.downgrade();
    g.connect_pressed(move |c, _, _, _| {
        if c.current_button() == 8
            && let Some(w) = w.upgrade()
        {
            let _ = WidgetExt::activate_action(&w, "win.navigate-back", None);
        }
    });
    window.add_controller(g);
}

// ------------------------------------------------------------------ dialogs

pub fn present_secret_service_error(window: &adw::ApplicationWindow, err: &secrets::ServiceError) {
    if settings::should_hide_secret_service_warning() {
        return;
    }
    let ad = adw::AlertDialog::new(Some(&err.title), Some(&err.body));
    ad.add_css_class("no-response");
    let check = gtk::CheckButton::with_label(&tr("Don't show again"));
    check.set_halign(gtk::Align::BaselineCenter);
    check.add_css_class("space-2");
    let cont = gtk::Button::with_label(&tr("Continue")).class("destructive-action").vpadding(10);
    let (c, a) = (check.clone(), ad.downgrade());
    cont.connect_clicked(move |_| {
        if c.is_active() {
            settings::set_hide_secret_service_warning(true);
        }
        if let Some(a) = a.upgrade() {
            a.close();
        }
    });
    ad.set_extra_child(Some(&spacing(vstack(&[check.upcast_ref(), cont.upcast_ref()]), 12)));
    ad.present(Some(window));
}

fn present_shortcuts(window: &adw::ApplicationWindow) {
    let d = adw::ShortcutsDialog::new();
    let basic = adw::ShortcutsSection::new(Some(&tr("Basic Shortcuts")));
    for (t, a) in [
        ("Close", "win.close"),
        ("Quit", "app.quit"),
        ("Side Pane", "win.toggle-sidebar"),
        ("Main Menu", "win.main-menu"),
        ("Keyboard Shortcuts", "app.shortcuts"),
        ("Preferences", "app.preferences"),
    ] {
        basic.add(adw::ShortcutsItem::from_action(&tr(t), a));
    }
    d.add(basic);
    let nav = adw::ShortcutsSection::new(Some(&tr("Navigation")));
    for (t, a) in [("Back", "win.navigate-back"), ("Search", "win.search")] {
        nav.add(adw::ShortcutsItem::from_action(&tr(t), a));
    }
    d.add(nav);
    d.present(Some(window));
}

/// Background preloading of playlists, albums and favourite tracks.
fn preload_row() -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(tr("Preload Content"))
        .subtitle(tr("Download your playlists, albums and favourite tracks in the background so they open instantly. Turn off to save bandwidth; changes apply immediately"))
        .active(crate::cache::preload_enabled())
        .build();
    row.connect_active_notify(|r| crate::cache::set_preload_enabled(r.is_active()));
    row
}

fn cache_size_label(bytes: u64) -> String {
    match bytes {
        0 => tr("Off"),
        b if b >= 1 << 30 => format!("{} GiB", b >> 30),
        b => format!("{} MiB", b >> 20),
    }
}

fn audio_cache_group(d: &adw::PreferencesDialog) -> adw::PreferencesGroup {
    use std::sync::atomic::AtomicU64;
    use std::sync::{Mutex, PoisonError};
    use tonearm_core::audio_cache::{self, LIMIT_DEFAULT, LIMIT_PRESETS};
    // The workers of quick successive size choices run in any order, so each applies the newest choice.
    static CHOSEN: AtomicU64 = AtomicU64::new(0);
    static APPLYING: Mutex<()> = Mutex::new(());
    let usage = adw::ActionRow::builder().title(tr("Cached Tracks")).build();
    let refresh: Rc<dyn Fn()> = {
        let row = usage.downgrade();
        Rc::new(move || {
            let Some(row) = row.upgrade() else { return };
            let u = audio_cache::usage();
            if u.limit == 0 {
                row.set_subtitle(&tr("Off"));
                return;
            }
            let n = i64::from(u.tracks);
            let used = glib::format_size_full(u.bytes, glib::FormatSizeFlags::IEC_UNITS);
            row.set_subtitle(&trn("%s of %s · %d track", "%s of %s · %d tracks", n, &[&used, &cache_size_label(u.limit), &n]));
        })
    };
    refresh();
    // Fills finish in the background while the dialog is open.
    let (alive, r) = (usage.downgrade(), Rc::clone(&refresh));
    glib::timeout_add_seconds_local(2, move || {
        if alive.upgrade().is_none() {
            return glib::ControlFlow::Break;
        }
        r();
        glib::ControlFlow::Continue
    });

    let clear = gtk::Button::builder().label(tr("Clear")).valign(gtk::Align::Center).css_classes(["destructive-action"]).build();
    usage.add_suffix(&clear);
    let (dw, r) = (d.downgrade(), Rc::clone(&refresh));
    clear.connect_clicked(move |_| {
        let Some(d) = dw.upgrade() else { return };
        let ad = adw::AlertDialog::new(Some(&tr("Clear the audio cache?")), Some(&tr("Cached tracks are deleted. They download again when you play them.")));
        ad.add_response("cancel", &tr("Cancel"));
        ad.add_response("clear", &tr("Clear"));
        ad.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        ad.set_close_response("cancel");
        let (dw, r) = (dw.clone(), Rc::clone(&r));
        ad.connect_response(Some("clear"), move |_, _| {
            let (dw, r) = (dw.clone(), Rc::clone(&r));
            crate::player::drop_audio_cache_plan();
            glib::spawn_future_local(async move {
                let purge = || {
                    audio_cache::purge(true);
                    anyhow::Ok(())
                };
                if api::run(purge).await.is_ok() {
                    r();
                    dialog_toast(&dw, &tr("Audio cache cleared"));
                }
            });
        });
        ad.present(Some(&d));
    });

    let labels: Vec<String> = LIMIT_PRESETS.iter().map(|b| cache_size_label(*b)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let limit = adw::ComboRow::builder()
        .title(tr("Cache Size"))
        .subtitle(tr("When the cache is full, the tracks played longest ago are deleted first"))
        .model(&gtk::StringList::new(&labels))
        .build();
    let stored = settings::audio_cache_limit();
    let at = LIMIT_PRESETS.iter().position(|b| *b == stored).or_else(|| LIMIT_PRESETS.iter().position(|b| *b == LIMIT_DEFAULT)).unwrap_or(0);
    limit.set_selected(at as u32);
    limit.connect_selected_notify(move |row| {
        let Some(&bytes) = LIMIT_PRESETS.get(row.selected() as usize) else { return };
        settings::set_audio_cache_limit(bytes);
        CHOSEN.store(bytes, Ordering::SeqCst);
        let r = Rc::clone(&refresh);
        glib::spawn_future_local(async move {
            let apply = || {
                let _one = APPLYING.lock().unwrap_or_else(PoisonError::into_inner);
                audio_cache::set_limit(CHOSEN.load(Ordering::SeqCst));
                anyhow::Ok(())
            };
            if api::run(apply).await.is_ok() {
                crate::player::on_audio_cache_limit_changed();
                r();
            }
        });
    });
    group(
        &tr("Audio Cache"),
        &tr("Keep played and upcoming tracks on disk, so they start sooner and play without the network"),
        &[usage.upcast_ref(), limit.upcast_ref()],
    )
}

/// Country/region used for API requests. Applies to pages opened afterwards.
fn country_row() -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(tr("Country / Region"))
        .subtitle(tr("Catalogue region for TIDAL requests; Automatic uses your account's country. Applies to pages you open next"))
        .enable_search(true)
        .build();
    let mut names = vec![tr("Automatic")];
    names.extend(crate::country::COUNTRIES.iter().map(|(c, n)| format!("{n} ({c})")));
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    row.set_model(Some(&gtk::StringList::new(&names)));
    row.set_expression(Some(gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string")));
    row.set_selected(crate::country::index_of(crate::country::preferred().as_deref()));
    row.connect_selected_notify(|r| {
        let code = crate::country::code_at(r.selected());
        if code.map(str::to_owned) == crate::country::preferred() {
            return;
        }
        crate::country::set_preferred(code);
        crate::router::invalidate_kept_pages();
    });
    row
}

fn present_about(window: &adw::ApplicationWindow) {
    about_dialog().present(Some(window));
}

fn about_dialog() -> adw::AboutDialog {
    let a = adw::AboutDialog::new();
    a.set_application_icon("logo");
    a.set_application_name("SDAT");
    a.set_developer_name("Nichokas");
    a.set_comments(&tr("Rust port of Tonearm, the unofficial GTK4 / Adwaita client for TIDAL. Done with the help of Grok Bot."));
    a.set_version(&version_number(VERSION, COMMIT));
    // GTK's Gpl30 is "GPL 3.0 or later".
    a.set_license_type(gtk::License::Gpl30);
    a.set_website("https://github.com/Nichokas/SDAT");
    a.set_issue_url("https://github.com/Nichokas/SDAT/issues");
    a.add_link(&tr("Original Tonearm"), "https://codeberg.org/dergs/Tonearm");
    a.set_developers(&["Nichokas https://github.com/Nichokas"]);
    a.add_credit_section(
        Some(&tr("Original Tonearm by dergs")),
        &[
            "The dergs team https://codeberg.org/dergs/Tonearm",
            "Nila The Dragon https://github.com/NilaTheDragon",
            "Dråfølin https://github.com/Drafolin",
        ],
    );
    a.add_acknowledgement_section(Some(&tr("Rust port")), &["Done with the help of Grok Bot"]);
    a.set_translator_credits(&tr("translator-credits"));
    a.set_copyright("© 2026 Nila The Dragon (Tonearm), Nichokas (Rust port)");
    let mit = gtk::License::MitX11;
    for (name, copy, lic) in [
        ("GTK4 / Libadwaita Bindings (gtk-rs)", "© The gtk-rs Project Developers https://gtk-rs.org", mit),
        ("GStreamer Bindings (gstreamer-rs)", "© Sebastian Dröge https://gitlab.freedesktop.org/gstreamer/gstreamer-rs", mit),
        ("libsecret Bindings (libsecret-rs)", "© The gtk-rs Project Developers https://gitlab.gnome.org/World/Rust/libsecret-rs", mit),
        ("DBus Client (zbus)", "© Zeeshan Ali Khan https://github.com/dbus2/zbus", mit),
        ("HTTP Client (reqwest)", "© Sean McArthur https://github.com/seanmonstar/reqwest", mit),
        ("Serialization (serde, serde_json)", "© Erick Tryzelaar, David Tolnay https://serde.rs", mit),
        ("QR Code Generator (qrcode)", "© kennytm https://github.com/kennytm/qrcode-rust", mit),
        ("Regular Expressions (regex)", "© The Rust Project Developers https://github.com/rust-lang/regex", mit),
        ("Date and Time (chrono)", "© Kang Seonghoon and contributors https://github.com/chronotope/chrono", mit),
        ("Error Handling (anyhow)", "© David Tolnay https://github.com/dtolnay/anyhow", mit),
        ("MD5 (RustCrypto md-5)", "© RustCrypto Developers https://github.com/RustCrypto/hashes", mit),
        ("Logging (log)", "© The Rust Project Developers https://github.com/rust-lang/log", mit),
    ] {
        a.add_legal_section(name, Some(copy), lic, None);
    }
    a
}

fn switch_row(title: &str, subtitle: &str, s: &gio::Settings, key: &str) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(title).subtitle(subtitle).build();
    settings::bind(s, key, &r, "active");
    r
}

fn bit_perfect_row(pb: &gio::Settings) -> adw::SwitchRow {
    let row = switch_row(&tr("Bit-Perfect Playback"), "", pb, settings::BIT_PERFECT);
    on_state(player::output::bit_perfect_changed(), &row, |r, s| {
        r.set_subtitle(&bit_perfect_subtitle(*s == player::output::BitPerfect::Unavailable));
    });
    row
}

#[cfg(unix)]
fn bit_perfect_subtitle(unavailable: bool) -> String {
    if unavailable && std::path::Path::new("/.flatpak-info").exists() {
        tr("Native PipeWire output is unavailable in this Flatpak. Normalization and the volume slider are off, but the system may still resample")
    } else if unavailable {
        tr("Install pipewire-gstreamer for untouched output. Until then normalization and the volume slider are off, but the system may still resample")
    } else {
        tr("Send tracks to your device untouched, at their own sample rate: turns off normalization and the volume slider. Set the system volume to 100% or use your DAC's volume")
    }
}

#[cfg(windows)]
fn bit_perfect_subtitle(unavailable: bool) -> String {
    if unavailable {
        tr("Exclusive output is not available. Normalization and the volume slider are off, but Windows may still resample")
    } else {
        tr("Send tracks to your device untouched, in exclusive mode: turns off normalization and the volume slider. Other apps can't play sound meanwhile")
    }
}

fn entry_row(title: &str, s: &gio::Settings, key: &str) -> adw::EntryRow {
    let r = adw::EntryRow::builder().title(title).build();
    settings::bind(s, key, &r, "text");
    r
}

fn group(title: &str, desc: &str, rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).description(desc).build();
    for r in rows {
        g.add(*r);
    }
    g
}

fn page(title: &str, icon: &str, groups: &[adw::PreferencesGroup]) -> adw::PreferencesPage {
    let p = adw::PreferencesPage::builder().title(title).icon_name(icon).build();
    for g in groups {
        p.add(g);
    }
    p
}

fn dialog_toast(d: &glib::WeakRef<adw::PreferencesDialog>, msg: &str) {
    if let Some(d) = d.upgrade() {
        let t = adw::Toast::new(msg);
        t.set_timeout(3);
        d.add_toast(t);
    }
}

fn present_preferences(window: &adw::ApplicationWindow) {
    let d = adw::PreferencesDialog::new();
    let (gen_s, perf, svc, pb, scr) = (settings::general(), settings::performance(), settings::service_tidal(), settings::playback(), settings::scrobbling());

    let history = adw::SpinRow::new(Some(&gtk::Adjustment::new(0.0, 1.0, 100.0, 1.0, 1.0, 1.0)), 1.0, 0);
    history.set_title(&tr("History Length"));
    history.set_subtitle(&tr("Maximum history length before dropping old entries"));
    settings::bind(&perf, "max-router-history-size", &history, "value");
    let base = adw::ExpanderRow::builder().title(tr("Base URLs")).subtitle(tr("Configure the base URLs for TIDAL")).build();
    base.add_row(&entry_row(&tr("API Base URL"), &svc, "api-baseurl"));
    base.add_row(&entry_row(&tr("Auth Base URL"), &svc, "auth-baseurl"));
    base.add_row(&entry_row(&tr("OpenAPI Base URL"), &svc, "openapi-baseurl"));
    base.add_row(&entry_row(&tr("Resources Base URL"), &svc, "resources-baseurl"));
    d.add(&page(
        &tr("General"),
        "settings-symbolic",
        &[
            group(
                &tr("Background Activity"),
                &tr("Configure the behaviour of SDAT when running in the background"),
                &[switch_row(
                    &tr("Allow Background Activity"),
                    &tr("Keep playing when the window is closed"),
                    &gen_s,
                    "allow-running-in-background",
                )
                .upcast_ref()],
            ),
            group(
                &tr("Navigation Behaviour"),
                &tr("Configure the behaviour of SDAT when navigating between pages"),
                &[entry_row(&tr("Default Page"), &gen_s, "default-page").upcast_ref(), history.upcast_ref()],
            ),
            group(&tr("TIDAL Settings"), &tr("TIDAL-specific settings for advanced users"), &[country_row().upcast_ref(), base.upcast_ref()]),
            group(&tr("Diagnostics"), "", &[crate::ui::diagnostics::entry_row(&d).upcast_ref()]),
        ],
    ));

    let rg = adw::ComboRow::builder()
        .title(tr("Preferred Replay Gain"))
        .subtitle(tr("Choose whether SDAT should prefer album replay gain, track replay gain or decide automatically"))
        .build();
    let strs = settings::replay_gain_mode_strings();
    let strs: Vec<&str> = strs.iter().map(std::string::String::as_str).collect();
    rg.set_model(Some(&gtk::StringList::new(&strs)));
    rg.set_selected(settings::replay_gain_mode() as u32);
    rg.connect_selected_notify(|r| {
        let m = match r.selected() {
            1 => model::ReplayGainMode::Album,
            2 => model::ReplayGainMode::Track,
            _ => model::ReplayGainMode::Auto,
        };
        settings::set_replay_gain_mode(m);
    });
    let normalize = switch_row(&tr("Normalize Volume"), &tr("Set the same volume for all tracks"), &pb, "normalize-volume");
    let mut playback_rows: Vec<gtk::Widget> = vec![
        switch_row(
            &tr("Enable Autoplay"),
            &tr("Allow SDAT to start a mix with the current playing song when you're at the end of an album/queue"),
            &pb,
            "allow-autoplay",
        )
        .upcast(),
        normalize.clone().upcast(),
    ];
    if settings::bit_perfect_supported() {
        playback_rows.push(bit_perfect_row(&pb).upcast());
    }
    playback_rows.push(rg.clone().upcast());
    on_state(player::output::bit_perfect_changed(), &normalize, move |n, s| {
        let off = *s == player::output::BitPerfect::Off;
        n.set_sensitive(off);
        n.set_subtitle(&if off { tr("Set the same volume for all tracks") } else { tr("Off while bit-perfect playback is on") });
        rg.set_sensitive(off);
    });
    d.add(&page(
        &tr("Playback"),
        "media-playback-start-symbolic",
        &[group(
            &tr("Playback"),
            &tr("Configure the behaviour of SDAT regarding playback"),
            &playback_rows.iter().collect::<Vec<_>>(),
        )],
    ));

    d.add(&page(
        &tr("Performance"),
        "speedometer5-symbolic",
        &[group(
            &tr("Images"),
            &tr("Configure the behaviour of SDAT regarding images"),
            &[
                switch_row(&tr("Allow Media Card Images"), &tr("Allow SDAT to load images for media card buttons"), &perf, "allow-mediacard-images").upcast_ref(),
                switch_row(&tr("Allow Shortcut Images"), &tr("Allow SDAT to load images for shortcut buttons"), &perf, "allow-shortcuts-images").upcast_ref(),
                switch_row(&tr("Allow Tracklist Images"), &tr("Allow SDAT to load images for tracklists with the cover column"), &perf, "allow-tracklist-images")
                    .upcast_ref(),
                switch_row(
                    &tr("Cache Images"),
                    &tr("Allow SDAT to retain recently loaded images in memory to improve performance and reduce network traffic (estimated 50 MiB limit)"),
                    &perf,
                    "cache-images",
                )
                .upcast_ref(),
            ],
        ), group(
            &tr("Network"),
            &tr("Configure how much SDAT downloads in the background"),
            &[preload_row().upcast_ref()],
        ), audio_cache_group(&d)],
    ));

    // ---- scrobbling
    let lb_token = adw::PasswordEntryRow::builder().title(tr("ListenBrainz API Token")).build();
    settings::bind(&scr, "listenbrainz-token", &lb_token, "text");
    let lfm_row = adw::ActionRow::builder().title(tr("Log In to Last.fm…")).subtitle(tr("You are currently not logged in to Last.fm")).build();
    let lfm_button = gtk::Button::from_icon_name("key-login-symbolic").valign(gtk::Align::Center);
    lfm_row.add_suffix(&lfm_button);
    let logged_in = Rc::new(std::cell::Cell::new(!settings::lastfm_token().is_empty()));
    let stats_row = settings::has_scrobbling_key(settings::STATS_FROM_LASTFM)
        .then(|| switch_row(&tr("Stats from Last.fm"), &tr("Off: stats count the plays recorded by SDAT"), &scr, settings::STATS_FROM_LASTFM));
    let refresh: Rc<dyn Fn()> = {
        let (row, btn, li) = (lfm_row.downgrade(), lfm_button.downgrade(), Rc::clone(&logged_in));
        let stats_row = stats_row.as_ref().map(ObjectExt::downgrade);
        Rc::new(move || {
            let (Some(row), Some(btn)) = (row.upgrade(), btn.upgrade()) else { return };
            if let Some(r) = stats_row.as_ref().and_then(glib::WeakRef::upgrade) {
                r.set_visible(li.get());
            }
            if li.get() {
                row.set_title(&tr("Log Out of Last.fm"));
                btn.set_icon_name("system-log-out-symbolic");
                row.set_subtitle(&tr("You are logged in to Last.fm"));
                let name = settings::lastfm_user();
                if !name.is_empty() {
                    row.set_subtitle(&trf("You are logged in to Last.fm as %s", &[&name]));
                    return;
                }
                // Logins from before the name was stored: user.getInfo fails without Pro on the key's owner.
                let r = row.downgrade();
                glib::spawn_future_local(async move {
                    let sk = settings::lastfm_token();
                    let asked = sk.clone();
                    match api::run(move || crate::scrobbling::lastfm_self_name(&asked)).await {
                        // The user may have switched accounts while this was in flight.
                        Ok(_) if settings::lastfm_token() != sk => {}
                        Ok(name) => {
                            settings::set_lastfm_user(&name);
                            if let Some(r) = r.upgrade() {
                                r.set_subtitle(&trf("You are logged in to Last.fm as %s", &[&name]));
                            }
                        }
                        Err(e) => log::warn!("error while fetching Last.fm user error={e:#}"),
                    }
                });
            } else {
                row.set_title(&tr("Log In to Last.fm…"));
                row.set_subtitle(&tr("You are currently not logged in to Last.fm"));
                btn.set_icon_name("key-login-symbolic");
            }
        })
    };
    refresh();
    let dw = d.downgrade();
    let win = window.downgrade();
    lfm_button.connect_clicked(move |_| {
        if logged_in.get() {
            crate::scrobbling::lastfm_unconfigure();
            logged_in.set(false);
            refresh();
            dialog_toast(&dw, &tr("Logged out of Last.fm"));
            return;
        }
        let (dw, li, refresh, win) = (dw.clone(), Rc::clone(&logged_in), Rc::clone(&refresh), win.clone());
        glib::spawn_future_local(async move {
            match lastfm_configure(win.upgrade()).await {
                Err(e) => {
                    log::error!("Last.fm login failed error={e:#}");
                    dialog_toast(&dw, &tr("An error occurred while logging in to Last.fm"));
                }
                Ok(None) => {}
                Ok(Some(name)) => {
                    li.set(true);
                    refresh();
                    dialog_toast(&dw, &trf("Logged in to Last.fm as %s", &[&name]));
                }
            }
        });
    });
    d.add(&page(
        &tr("Scrobbling"),
        "podcast-symbolic",
        &[
            group(
                "ListenBrainz",
                &tr("Configure SDAT to send scrobbling data to ListenBrainz"),
                &[
                    switch_row(&tr("Enable ListenBrainz"), &tr("Allow SDAT to send scrobbling data to ListenBrainz"), &scr, "enable-listenbrainz").upcast_ref(),
                    lb_token.upcast_ref(),
                    entry_row(&tr("ListenBrainz API URL"), &scr, "listenbrainz-url").upcast_ref(),
                ],
            ),
            group(
                "Last.fm",
                &tr("Configure SDAT to send scrobbling data to Last.fm"),
                &[switch_row(&tr("Enable Last.fm"), &tr("Allow SDAT to send scrobbling data to Last.fm"), &scr, "enable-lastfm").upcast_ref(), lfm_row.upcast_ref()]
                    .into_iter()
                    .chain(stats_row.as_ref().map(Cast::upcast_ref::<gtk::Widget>))
                    .collect::<Vec<_>>(),
            ),
            drive_group(&d, window),
        ],
    ));
    d.present(Some(window));
}

fn drive_group(d: &adw::PreferencesDialog, window: &adw::ApplicationWindow) -> adw::PreferencesGroup {
    let row = adw::ActionRow::builder().subtitle(tr("Stats count the plays on all your connected devices")).build();
    let button = gtk::Button::new().valign(gtk::Align::Center);
    row.add_suffix(&button);
    let g = group("Google Drive", "", &[row.upcast_ref()]);
    let b = button.downgrade();
    on_state(drive::connected(), &g, move |g, &connected| {
        g.set_visible(connected || drive::available());
        row.set_title(&if connected { tr("Disconnect Google Drive") } else { tr("Connect Google Drive…") });
        if let Some(b) = b.upgrade() {
            b.set_icon_name(if connected { "system-log-out-symbolic" } else { "key-login-symbolic" });
        }
    });
    let (dw, win) = (d.downgrade(), window.downgrade());
    button.connect_clicked(move |b| {
        let (b, dw, win) = (b.clone(), dw.clone(), win.clone());
        b.set_sensitive(false);
        glib::spawn_future_local(async move {
            if drive::connected().get() {
                match drive::disconnect().await {
                    Ok(()) => dialog_toast(&dw, &tr("Disconnected from Google Drive")),
                    Err(e) => {
                        log::error!("error deleting the Google Drive connection from the keyring: {e:#}");
                        dialog_toast(&dw, &tr("The keyring could not delete the connection to Google Drive"));
                    }
                }
            } else {
                connect_drive(&dw, win.upgrade()).await;
            }
            b.set_sensitive(true);
        });
    });
    g
}

async fn connect_drive(d: &glib::WeakRef<adw::PreferencesDialog>, window: Option<adw::ApplicationWindow>) {
    match drive_configure(window).await {
        Err(e) => {
            log::log!(crate::diagnostics::warn_on_network(&e), "Google Drive connection failed error={e:#}");
            dialog_toast(d, &tr("An error occurred while connecting to Google Drive"));
        }
        Ok(None) => {}
        Ok(Some(connection)) => match drive::connect(connection).await {
            Ok(()) => dialog_toast(d, &tr("Connected to Google Drive")),
            Err(e) => {
                log::error!("failed to store the Google Drive connection error={e:#}");
                dialog_toast(d, &tr("Google Drive is not connected: the keyring could not store the connection"));
            }
        },
    }
}

/// Shows the code to type at Google and waits for the approval. Returns the connection, or `None` when the user cancelled.
async fn drive_configure(window: Option<adw::ApplicationWindow>) -> anyhow::Result<Option<String>> {
    let challenge = api::run(drive::begin).await?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let ad = drive_dialog(&challenge, window.as_ref(), &cancelled);
    ad.present(window.as_ref());
    let c = Arc::clone(&cancelled);
    let result = api::run(move || drive::finish(&challenge, &|| c.load(Ordering::SeqCst))).await;
    if cancelled.load(Ordering::SeqCst) {
        return Ok(None);
    }
    ad.close();
    result.map(Some)
}

fn drive_dialog(challenge: &drive::Challenge, window: Option<&adw::ApplicationWindow>, cancelled: &Arc<AtomicBool>) -> adw::AlertDialog {
    let ad = adw::AlertDialog::new(Some(&tr("Connect Google Drive")), Some(&tr("Enter this code on the Google page, then allow SDAT to keep your plays in its own hidden folder.")));
    ad.add_css_class("no-response");
    let c = Arc::clone(cancelled);
    ad.connect_closed(move |_| c.store(true, Ordering::SeqCst));
    let code = label(&challenge.user_code).class("title-1");
    code.set_selectable(true);
    let open = gtk::Button::with_label(&tr("Copy Code and Open Google")).class("suggested-action").hpadding(20).vpadding(10);
    let (text, url, w) = (challenge.user_code.clone(), challenge.verification_url.clone(), window.cloned());
    open.connect_clicked(move |b| {
        b.clipboard().set_text(&text);
        gtk::UriLauncher::new(&url).launch(w.as_ref(), gio::Cancellable::NONE, |_| {});
    });
    let cancel = gtk::Button::with_label(&tr("Cancel")).hpadding(20).vpadding(10);
    let a = ad.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(a) = a.upgrade() {
            a.close();
        }
    });
    ad.set_extra_child(Some(&spacing(vstack(&[code.upcast_ref(), spacing(vstack(&[open.upcast_ref(), cancel.upcast_ref()]), 10).upcast_ref()]), 20)));
    // Otherwise the code gets the focus and shows as selected.
    ad.set_focus(Some(&open));
    ad
}

/// Port of LastFm.Configure: token, browser auth, poll every 5s for a session.
/// Returns the user name, or `None` when the user cancelled.
#[expect(clippy::many_single_char_names, reason = "short-lived clones captured by GTK closures")]
pub(crate) async fn lastfm_configure(window: Option<adw::ApplicationWindow>) -> anyhow::Result<Option<String>> {
    let token = api::run(crate::scrobbling::lastfm_get_token).await?;
    let uri = crate::scrobbling::lastfm_auth_url(&token);
    let cancelled = Rc::new(std::cell::Cell::new(false));

    let ad = adw::AlertDialog::new(Some(&tr("Logging in to Last.fm")), Some(&tr("Continue the authentication process in your browser.")));
    ad.add_css_class("no-response");
    let c = Rc::clone(&cancelled);
    ad.connect_closed(move |_| c.set(true));
    let spinner = adw::Spinner::new().size(128, 128);
    let reopen = gtk::Button::with_label(&tr("Reopen Browser")).corner_radius(12).vpadding(10).hpadding(20).min_height(24).min_width(60);
    let (u, w) = (uri.clone(), window.clone());
    reopen.connect_clicked(move |_| gtk::UriLauncher::new(&u).launch(w.as_ref(), gio::Cancellable::NONE, |_| {}));
    let cancel = gtk::Button::with_label(&tr("Cancel")).corner_radius(12).vpadding(10).hpadding(20).min_height(24).min_width(60);
    let a = ad.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(a) = a.upgrade() {
            a.close();
        }
    });
    ad.set_extra_child(Some(&spacing(vstack(&[spinner.upcast_ref(), reopen.upcast_ref(), cancel.upcast_ref()]), 12)));
    ad.present(window.as_ref());
    gtk::UriLauncher::new(&uri).launch(window.as_ref(), gio::Cancellable::NONE, |_| {});

    let result = loop {
        glib::timeout_future(std::time::Duration::from_secs(5)).await;
        if cancelled.get() {
            log::info!("Last.fm configuration cancelled by user");
            break Ok(None);
        }
        let t = token.clone();
        match api::run(move || crate::scrobbling::lastfm_get_session(&t)).await {
            Ok(None) => {}
            Ok(Some(session)) => {
                settings::set_lastfm_token(&session.key);
                settings::set_lastfm_user(&session.name);
                log::info!("Last.fm configured");
                break Ok(Some(session.name));
            }
            Err(e) => break Err(e),
        }
    };
    ad.close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_only_for_the_account_that_asked() {
        assert!(!session_is(u64::MAX), "another session");
        let asked = secrets::session_generation();
        ACCOUNT_CHANGING.set(true);
        assert!(!session_is(asked), "an account change is running");
        ACCOUNT_CHANGING.set(false);
    }

    #[test]
    fn overlapping_account_change_reports_that_the_first_is_still_running() {
        ACCOUNT_CHANGING.set(true);
        let _active = AccountChangeGuard::default();
        let notices = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&notices);
        let subscription = player::toasts().on(move |message| {
            seen.borrow_mut().push(message.clone());
            false
        });
        let status = glib::MainContext::new().block_on(update_session(None)).unwrap();
        player::toasts().unsubscribe(subscription);
        assert!(matches!(status, AccountChangeStatus::InProgress));
        assert!(ACCOUNT_CHANGING.get());
        assert_eq!(notices.borrow().as_slice(), &[tr("An account change is already in progress")]);
    }

    #[test]
    fn dropping_an_account_change_restores_track_favourites() {
        let signed_in = state::signed_in_changed();
        let was_signed_in = signed_in.get();
        signed_in.set(true);
        let favourites = crate::ui::components::favourite_button::track_favourites_available();
        favourites.set(true);
        ACCOUNT_CHANGING.set(true);
        let mut change = AccountChangeGuard::default();
        change.pause();
        assert!(!favourites.get());

        drop(change);

        assert!(favourites.get());
        assert!(!ACCOUNT_CHANGING.get());
        signed_in.set(was_signed_in);
        favourites.set(was_signed_in);
    }

    #[test]
    fn release_builds_are_stable() {
        assert!(is_stable(Some("1.0.0"), ""));
        assert!(is_stable(Some("1.0.0"), "abcdef1234"));
        assert!(!is_stable(None, ""));
        assert!(!is_stable(Some(""), "abcdef1234"));
        assert!(!is_stable(None, "v1.0.0-3-gabcdef1"));
        // Like Go: an exact tag checkout also counts as stable.
        assert!(is_stable(None, "v1.0.0-0-gabcdef1"));
    }

    #[test]
    fn versions() {
        assert_eq!(version_number(None, ""), format!("{}-dev", env!("CARGO_PKG_VERSION")));
        assert_eq!(version_number(None, "v1.2.0-0-gabcdef1"), "v1.2.0 (abcdef1)");
        assert_eq!(version_number(None, "v1.0.0-13-gcbca30f"), "v1.0.0+13 (cbca30f)");
        assert_eq!(version_number(None, "v0.3.0-5-gabcdef1"), "α 0.3.0+5 (abcdef1)");
        assert_eq!(version_number(Some("1.0.0"), "v1.0.0-0-gabcdef1"), "v1.0.0");
        assert_eq!(version_number(Some("1.0.0"), "v1.0.0-13-gcbca30f"), "v1.0.0 (cbca30f)");
        assert_eq!(version_number(None, "abcdef1234"), "α git+abcdef1");
        assert_eq!(version_number(Some("v1.0.0"), "abcdef1234"), "v1.0.0 (abcdef1)");
        assert_eq!(version_number(Some("1.0.0"), "v1.0.0"), "v1.0.0");
        assert!(is_stable(Some("1.0"), ""));
        assert!(is_stable(None, "v1.2.0-0-gabcdef1"));
        assert!(!is_stable(None, "v1.2.0-3-gabcdef1"));
        assert!(!is_stable(None, ""));
    }
}

#[cfg(test)]
mod about_probe {
    /// Renders the About dialog to `PROBE_PNG`.
    #[test]
    #[ignore = "visual probe, needs a display"]
    fn about_png() {
        use adw::prelude::*;
        crate::ensure_schema();
        gtk::init().unwrap();
        let _ = adw::init();
        crate::register_resources();
        let win = adw::Window::new();
        win.set_default_size(700, 800);
        win.set_content(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        win.present();
        let a = super::about_dialog();
        a.present(Some(&win));
        let ctx = glib::MainContext::default();
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_millis(1200) {
            while ctx.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let w = win.upcast_ref::<gtk::Widget>();
        let snap = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(w)).snapshot(&snap, f64::from(w.width()), f64::from(w.height()));
        let tex = w.native().unwrap().renderer().unwrap().render_texture(snap.to_node().unwrap(), None);
        tex.save_to_png(std::env::var("PROBE_PNG").unwrap_or_else(|_| "about.png".into())).unwrap();
    }
}
