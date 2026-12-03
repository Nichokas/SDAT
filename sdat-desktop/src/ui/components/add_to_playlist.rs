//! "Add to Playlist…" in the track menus: the user's playlists, a search field and a row that
//! creates a playlist.
//!
//! The playlists the user can edit are fetched the first time they are needed and then kept for
//! the session.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use glib::Unichar;

use super::collaborators::track_count;
use super::playlist_edit;
use crate::api::{self, client::OwnPlaylist};
use crate::i18n::tr;
use crate::player;
use crate::ui::dsl::{W, label, spacing, vstack};

/// Action that receives a track ID.
pub const ACTION: &str = "win.playlist.add-track";

#[derive(Default)]
enum Cache {
    #[default]
    Empty,
    Loading,
    /// The session is being reset: a load now could still use the old access token.
    Switching,
    Ready(Vec<OwnPlaylist>),
}

type Waiter = Box<dyn FnOnce(Option<&[OwnPlaylist]>)>;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
    /// Callers waiting for the list.
    static WAITING: RefCell<Vec<Waiter>> = const { RefCell::new(Vec::new()) };
    /// Bumped on sign in/out; a load started before it fetched the previous account's list.
    static ACCOUNT_EPOCH: Cell<u64> = const { Cell::new(0) };
    /// The playlists changed while a load was in flight: its list may lack the change.
    static STALE: Cell<bool> = const { Cell::new(false) };
    /// The playlists the account created since it signed in: a list that TIDAL answers with soon
    /// after may not have them yet.
    static CREATED: RefCell<Vec<OwnPlaylist>> = const { RefCell::new(Vec::new()) };
}

/// Forgets the previous account's playlists and holds back new loads (sign in/out).
pub fn begin_account_change() {
    ACCOUNT_EPOCH.set(ACCOUNT_EPOCH.get() + 1);
    STALE.set(false);
    CREATED.with_borrow_mut(Vec::clear);
    CACHE.with_borrow_mut(|c| *c = Cache::Switching);
}

/// The session now belongs to the new account: loads its playlists for whoever is
/// still waiting, or leaves that to the next caller.
pub fn end_account_change() {
    end_account_change_for(crate::state::signed_in_changed().get());
}

fn end_account_change_for(signed_in: bool) {
    if !signed_in {
        drop_waiters();
        CACHE.with_borrow_mut(|c| *c = Cache::Empty);
        return;
    }
    let waiting = WAITING.with_borrow(|w| !w.is_empty());
    CACHE.with_borrow_mut(|c| *c = if waiting { Cache::Loading } else { Cache::Empty });
    if waiting {
        start_load();
    }
}

fn drop_waiters() {
    WAITING.with_borrow_mut(Vec::clear);
}

/// The user's playlists changed outside this list: the next caller loads them again.
pub fn forget() {
    CACHE.with_borrow_mut(|c| match c {
        Cache::Ready(_) => *c = Cache::Empty,
        Cache::Loading => STALE.set(true),
        Cache::Empty | Cache::Switching => {}
    });
}

/// Applies a change to the loaded list; one that is being loaded may lack it and is loaded again.
fn change(edit: impl FnOnce(&mut Vec<OwnPlaylist>)) {
    CACHE.with_borrow_mut(|c| match c {
        Cache::Ready(list) => edit(list),
        Cache::Loading => STALE.set(true),
        Cache::Empty | Cache::Switching => {}
    });
}

/// The user created a playlist.
pub fn created(playlist: &OwnPlaylist) {
    if CACHE.with_borrow(|c| matches!(c, Cache::Switching)) {
        return;
    }
    CREATED.with_borrow_mut(|c| c.push(playlist.clone()));
    change(|list| list.insert(0, playlist.clone()));
}

/// The user renamed a playlist.
pub fn renamed(playlist_id: &str, name: &str) {
    let rename = |list: &mut Vec<OwnPlaylist>| {
        for playlist in list.iter_mut().filter(|p| p.id == playlist_id) {
            name.clone_into(&mut playlist.name);
        }
    };
    CREATED.with_borrow_mut(rename);
    change(rename);
}

/// The user deleted a playlist.
pub fn deleted(playlist_id: &str) {
    let delete = |list: &mut Vec<OwnPlaylist>| list.retain(|p| p.id != playlist_id);
    CREATED.with_borrow_mut(delete);
    change(delete);
}

/// What TIDAL answered, with this session's creations and without its deletions.
fn with_changes(mut list: Vec<OwnPlaylist>) -> Vec<OwnPlaylist> {
    list.retain(|p| !playlist_edit::is_deleted(&p.id));
    for playlist in CREATED.with_borrow(Clone::clone) {
        if list.iter().all(|p| p.id != playlist.id) {
            list.insert(0, playlist);
        }
    }
    list
}

/// Calls `then` with the user's playlists once they are loaded, or with `None` when that fails.
/// It never runs when signed out.
fn with_playlists(then: impl FnOnce(Option<&[OwnPlaylist]>) + 'static) {
    with_playlists_for(then, crate::state::signed_in_changed().get());
}

fn with_playlists_for(then: impl FnOnce(Option<&[OwnPlaylist]>) + 'static, signed_in: bool) {
    if !signed_in {
        return;
    }
    let ready = CACHE.with_borrow(|c| if let Cache::Ready(list) = c { Some(list.clone()) } else { None });
    if let Some(list) = ready {
        then(Some(&list));
        return;
    }
    WAITING.with_borrow_mut(|w| w.push(Box::new(then)));
    let start = CACHE.with_borrow_mut(|c| {
        let empty = matches!(c, Cache::Empty);
        if empty {
            *c = Cache::Loading;
        }
        empty
    });
    if start {
        start_load();
    }
}

/// How the user may edit a playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Owned,
    /// Someone else's playlist the user collaborates on.
    Joined,
}

fn access(list: &[OwnPlaylist], playlist_id: &str) -> Option<Access> {
    let playlist = list.iter().find(|p| p.id == playlist_id)?;
    Some(if playlist.owned { Access::Owned } else { Access::Joined })
}

/// Calls `then` with how the signed-in user may edit the playlist, if they may, once their
/// playlists are loaded.
pub fn with_access(playlist_id: &str, then: impl FnOnce(Option<Access>) + 'static) {
    let id = playlist_id.to_owned();
    with_playlists(move |list| then(list.and_then(|list| access(list, &id))));
}

fn start_load() {
    let epoch = ACCOUNT_EPOCH.get();
    let generation = crate::secrets::session_generation();
    glib::spawn_future_local(async move {
        match api::run(move || crate::secrets::with_session(generation, api::client::own_playlists)).await {
            Ok(Some(list)) => finish_load(epoch, Ok(list)),
            Ok(None) => {}
            Err(e) => finish_load(epoch, Err(e)),
        }
    });
}

fn finish_load(epoch: u64, result: anyhow::Result<Vec<OwnPlaylist>>) {
    finish_load_for(epoch, result, crate::state::signed_in_changed().get());
}

fn finish_load_for(epoch: u64, result: anyhow::Result<Vec<OwnPlaylist>>, signed_in: bool) {
    if ACCOUNT_EPOCH.get() != epoch {
        return;
    }
    if STALE.replace(false) {
        if signed_in {
            start_load();
        } else {
            drop_waiters();
            CACHE.with_borrow_mut(|c| *c = Cache::Empty);
        }
        return;
    }
    let list = match result {
        Ok(l) => Some(with_changes(l)),
        Err(e) => {
            log::error!("loading own playlists failed error={e:#}");
            None
        }
    };
    CACHE.with_borrow_mut(|c| *c = list.clone().map_or(Cache::Empty, Cache::Ready));
    for then in WAITING.with_borrow_mut(std::mem::take) {
        then(list.as_deref());
    }
}

/// Adds a track to a playlist and reports the result with a toast.
pub fn add(playlist_id: String, track_id: String) {
    if !crate::state::signed_in_changed().get() || CACHE.with_borrow(|c| matches!(c, Cache::Switching)) {
        return;
    }
    let name = CACHE.with_borrow(|c| match c {
        Cache::Ready(l) => l.iter().find(|p| p.id == playlist_id).map(|p| p.name.clone()),
        _ => None,
    });
    let generation = crate::secrets::session_generation();
    glib::spawn_future_local(async move {
        match api::run(move || crate::secrets::with_session(generation, || api::client::playlist_add_track(&playlist_id, &track_id))).await {
            Ok(Some(())) => {
                if crate::secrets::session_generation() == generation {
                    player::toasts().notify(&match name {
                        Some(n) => crate::i18n::trf("Added to %s", &[&n]),
                        None => tr("Added to playlist"),
                    });
                }
            }
            Ok(None) => {}
            Err(e) => {
                log::error!("adding track to playlist failed error={e:#}");
                if crate::secrets::session_generation() == generation {
                    player::toasts().notify(&tr("Could not add the track to the playlist"));
                }
            }
        }
    });
}

// ------------------------------------------------------------------ picker

fn folded(text: &str) -> String {
    let decomposed = glib::normalize(text, glib::NormalizeMode::All);
    glib::casefold(decomposed.chars().filter(|c| !c.is_mark()).collect::<String>()).into()
}

/// Whether `name` has the searched text in it, whatever the case and the accents of both.
fn matches(name: &str, search: &str) -> bool {
    folded(name).contains(&folded(search.trim()))
}

/// The dialog's widgets. Callbacks hold it weakly and the dialog owns it, so closing the dialog
/// frees it.
struct Picker {
    track_id: String,
    window: glib::WeakRef<adw::ApplicationWindow>,
    dialog: glib::WeakRef<adw::Dialog>,
    search: gtk::SearchEntry,
    content: gtk::Box,
}

impl Picker {
    fn load(self: &Rc<Self>) {
        self.show(&adw::Spinner::new().size(32, 32).halign(gtk::Align::Center).vmargin(12));
        let picker = Rc::downgrade(self);
        with_playlists(move |list| {
            if let Some(picker) = picker.upgrade() {
                match list {
                    Some(list) => picker.show(&picker.rows(list)),
                    None => picker.show(&picker.failed()),
                }
            }
        });
    }

    fn show(&self, child: &impl IsA<gtk::Widget>) {
        while let Some(old) = self.content.first_child() {
            self.content.remove(&old);
        }
        self.content.append(child);
    }

    fn rows(self: &Rc<Self>, list: &[OwnPlaylist]) -> gtk::ListBox {
        let rows = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        rows.set_placeholder(Some(&label(&tr("No playlists")).class("dimmed").margin(12)));
        for playlist in list {
            let row = adw::ActionRow::builder().title(playlist.name.as_str()).subtitle(track_count(playlist.number_of_items)).use_markup(false).activatable(true).build();
            let (picker, id) = (Rc::downgrade(self), playlist.id.clone());
            row.connect_activated(move |_| {
                if let Some(picker) = picker.upgrade() {
                    picker.close();
                    add(id.clone(), picker.track_id.clone());
                }
            });
            rows.append(&row);
        }
        let search = self.search.clone();
        rows.set_filter_func(move |row| row.downcast_ref::<adw::ActionRow>().is_some_and(|row| matches(&row.title(), &search.text())));
        let weak = rows.downgrade();
        self.search.connect_search_changed(move |_| {
            if let Some(rows) = weak.upgrade() {
                rows.invalidate_filter();
            }
        });
        rows
    }

    fn failed(self: &Rc<Self>) -> gtk::Box {
        let message = label(&tr("Could not load your playlists")).class("dimmed");
        let retry = gtk::Button::with_label(&tr("Try Again")).class("pill").halign(gtk::Align::Center);
        let picker = Rc::downgrade(self);
        retry.connect_clicked(move |_| {
            if let Some(picker) = picker.upgrade() {
                picker.load();
            }
        });
        spacing(vstack(&[message.upcast_ref(), retry.upcast_ref()]), 12).vmargin(12)
    }

    fn new_playlist(&self) {
        let Some(window) = self.window.upgrade() else { return };
        self.close();
        let track_id = self.track_id.clone();
        playlist_edit::present_new(&window, self.search.text().trim(), move |created| add(created.info.id.clone(), track_id.clone()));
    }

    fn close(&self) {
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.close();
        }
    }
}

/// Asks which playlist to add the track to.
pub fn present(window: &adw::ApplicationWindow, track_id: &str) {
    let search = gtk::SearchEntry::builder().placeholder_text(tr("Search Playlists")).margin_start(24).margin_end(24).margin_bottom(6).build();
    let new = adw::ActionRow::builder().title(tr("New Playlist…")).activatable(true).build();
    new.add_prefix(&gtk::Image::from_icon_name("plus-symbolic"));
    let new_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    new_list.append(&new);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let column = spacing(vstack(&[new_list.upcast_ref(), content.upcast_ref()]), 18).margin(24).mtop(6);
    let scroll = gtk::ScrolledWindow::builder().child(&column).hscrollbar_policy(gtk::PolicyType::Never).build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.add_top_bar(&search);
    toolbar.set_content(Some(&scroll));
    let dialog = adw::Dialog::builder().title(tr("Add to Playlist")).content_width(400).content_height(520).child(&toolbar).build();
    dialog.set_focus(Some(&search));

    let picker = Rc::new(Picker { track_id: track_id.to_owned(), window: window.downgrade(), dialog: dialog.downgrade(), search: search.clone(), content });
    let weak = Rc::downgrade(&picker);
    new.connect_activated(move |_| {
        if let Some(picker) = weak.upgrade() {
            picker.new_playlist();
        }
    });
    // The field takes Escape for itself.
    let weak = Rc::downgrade(&picker);
    search.connect_stop_search(move |_| {
        if let Some(picker) = weak.upgrade() {
            picker.close();
        }
    });
    picker.load();
    // The dialog is the picker's only strong owner, so the picker lives exactly as long as it.
    dialog.connect_closed(move |_| drop(Rc::clone(&picker)));
    dialog.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pl(id: &str, name: &str) -> OwnPlaylist {
        OwnPlaylist { id: id.into(), name: name.into(), number_of_items: 3, owned: true }
    }

    /// What a caller was told: nothing yet, that the load failed, or the names.
    #[derive(Debug, Default, PartialEq, Eq)]
    enum Told {
        #[default]
        Nothing,
        Failed,
        Names(Vec<String>),
    }

    fn ask() -> Rc<RefCell<Told>> {
        let told: Rc<RefCell<Told>> = Rc::default();
        let t = Rc::clone(&told);
        with_playlists_for(move |list| *t.borrow_mut() = list.map_or(Told::Failed, |list| Told::Names(list.iter().map(|p| p.name.clone()).collect())), true);
        told
    }

    fn names(names: &[&str]) -> Told {
        Told::Names(names.iter().map(|n| (*n).to_owned()).collect())
    }

    /// The loads that `f` spawns are never polled, so they stay off the network.
    fn without_loads(f: impl FnOnce()) {
        glib::MainContext::new().with_thread_default(f).expect("thread default context");
    }

    fn loaded(list: Vec<OwnPlaylist>) {
        finish_load_for(ACCOUNT_EPOCH.get(), Ok(list), true);
    }

    #[test]
    fn a_change_during_a_load_discards_the_list_it_fetched() {
        without_loads(|| {
            let told = ask();
            forget();
            loaded(vec![pl("a", "Old")]);
            assert_eq!(*told.borrow(), Told::Nothing);
            loaded(vec![pl("a", "Old"), pl("b", "Imported")]);
            assert_eq!(*told.borrow(), names(&["Old", "Imported"]));
        });
    }

    #[test]
    fn a_failed_load_is_told_and_the_next_caller_loads_again() {
        without_loads(|| {
            let told = ask();
            finish_load_for(ACCOUNT_EPOCH.get(), Err(anyhow::anyhow!("offline")), true);
            assert_eq!(*told.borrow(), Told::Failed);
            let told = ask();
            assert_eq!(*told.borrow(), Told::Nothing);
            loaded(vec![pl("a", "Focus")]);
            assert_eq!(*told.borrow(), names(&["Focus"]));
        });
    }

    #[test]
    fn account_switch_forgets_the_playlists() {
        without_loads(|| {
            loaded(vec![pl("a", "Old account")]);
            assert_eq!(*ask().borrow(), names(&["Old account"]));
            begin_account_change();
            assert_eq!(*ask().borrow(), Told::Nothing);
        });
    }

    #[test]
    fn callers_waiting_across_an_account_change_get_the_new_list() {
        without_loads(|| {
            let before = ask();
            let previous = ACCOUNT_EPOCH.get();
            begin_account_change();
            let during = ask();
            assert!(CACHE.with_borrow(|c| matches!(c, Cache::Switching)));
            end_account_change_for(true);
            assert!(CACHE.with_borrow(|c| matches!(c, Cache::Loading)));
            finish_load_for(previous, Ok(vec![pl("a", "Old account")]), true);
            assert_eq!(*before.borrow(), Told::Nothing);
            loaded(vec![pl("b", "New account")]);
            assert_eq!(*before.borrow(), names(&["New account"]));
            assert_eq!(*during.borrow(), names(&["New account"]));
        });
    }

    #[test]
    fn with_nobody_waiting_the_next_caller_loads() {
        begin_account_change();
        end_account_change_for(true);
        assert!(CACHE.with_borrow(|c| matches!(c, Cache::Empty)));
    }

    #[test]
    fn a_load_from_the_previous_account_is_dropped() {
        without_loads(|| {
            let previous = ACCOUNT_EPOCH.get();
            begin_account_change();
            end_account_change_for(true);
            let told = ask();
            finish_load_for(previous, Ok(vec![pl("a", "Old account")]), true);
            assert_eq!(*told.borrow(), Told::Nothing);
            loaded(vec![pl("b", "New account")]);
            assert_eq!(*told.borrow(), names(&["New account"]));
        });
    }

    #[test]
    fn signed_out_callers_do_not_load() {
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            with_playlists_for(|_| panic!("signed out"), false);
            assert!(CACHE.with_borrow(|c| matches!(c, Cache::Empty)));
            assert!(WAITING.with_borrow(Vec::is_empty));
            assert!(!ctx.pending());

            begin_account_change();
            WAITING.with_borrow_mut(|w| w.push(Box::new(|_| panic!("signed out"))));
            end_account_change_for(false);
            assert!(CACHE.with_borrow(|c| matches!(c, Cache::Empty)));
            assert!(WAITING.with_borrow(Vec::is_empty));
            assert!(!ctx.pending());
        })
        .expect("thread-default context");
    }

    #[test]
    fn signing_out_drops_the_callers_waiting_for_the_list() {
        without_loads(|| {
            let told = ask();
            begin_account_change();
            end_account_change_for(false);
            loaded(vec![pl("p", "Shared")]);
            assert_eq!(*told.borrow(), Told::Nothing);
        });
    }

    #[test]
    fn a_joined_playlist_is_not_the_users_own() {
        let list = [OwnPlaylist { owned: false, ..pl("theirs", "Shared") }, pl("mine", "Mine")];
        assert_eq!(access(&list, "mine"), Some(Access::Owned));
        assert_eq!(access(&list, "theirs"), Some(Access::Joined));
        assert_eq!(access(&list, "public"), None);
    }

    #[test]
    fn the_users_changes_show_in_the_loaded_list() {
        without_loads(|| {
            loaded(vec![pl("a", "Road trip"), pl("b", "Focus")]);
            created(&pl("c", "New"));
            renamed("a", "Holidays");
            deleted("b");
            assert_eq!(*ask().borrow(), names(&["New", "Holidays"]));
        });
    }

    #[test]
    fn a_change_made_during_a_load_shows_though_the_next_list_lacks_it() {
        without_loads(|| {
            let told = ask();
            created(&pl("c", "New"));
            created(&pl("d", "Short-lived"));
            renamed("c", "Newer");
            deleted("d");
            loaded(vec![pl("a", "Road trip")]);
            assert_eq!(*told.borrow(), Told::Nothing);
            loaded(vec![pl("a", "Road trip")]);
            assert_eq!(*told.borrow(), names(&["Newer", "Road trip"]));
        });
    }

    #[test]
    fn a_deleted_playlist_that_tidal_still_lists_does_not_show() {
        without_loads(|| {
            playlist_edit::publish(&playlist_edit::Change::Deleted("gone".into()));
            let told = ask();
            loaded(vec![pl("a", "Road trip"), pl("gone", "Deleted")]);
            assert_eq!(*told.borrow(), names(&["Road trip"]));
        });
    }

    #[test]
    fn a_created_playlist_that_tidal_lists_shows_once() {
        without_loads(|| {
            created(&pl("c", "New"));
            let told = ask();
            loaded(vec![pl("a", "Road trip"), pl("c", "New")]);
            assert_eq!(*told.borrow(), names(&["Road trip", "New"]));
        });
    }

    #[test]
    fn the_next_account_does_not_get_the_created_playlists() {
        without_loads(|| {
            created(&pl("a", "Before signing out"));
            begin_account_change();
            created(&pl("b", "Answered while signing out"));
            end_account_change_for(true);
            let told = ask();
            loaded(vec![pl("c", "New account")]);
            assert_eq!(*told.borrow(), names(&["New account"]));
        });
    }

    #[test]
    fn the_search_ignores_case_and_accents() {
        for (name, search) in [
            ("Canción de Otoño", "cancion"),
            ("Canción de Otoño", "OTONO"),
            ("Cancion", "CANCIÓN"),
            ("E\u{301}te\u{301}", "été"),
            ("Straße", "STRASSE"),
            ("Road trip", "  trip "),
            ("Road trip", ""),
            ("Плейлист", "ПЛЕЙ"),
        ] {
            assert!(matches(name, search), "{search:?} finds {name:?}");
        }
        for search in ["trips", "roadtrip"] {
            assert!(!matches("Road trip", search), "{search:?}");
        }
    }
}
