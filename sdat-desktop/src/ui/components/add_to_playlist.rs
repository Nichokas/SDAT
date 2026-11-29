//! "Add to Playlist" submenu for the track context menu.
//!
//! The user's own playlists are fetched lazily the first time a track menu
//! opens and then cached for the session.

use std::cell::{Cell, RefCell};

use gtk::gio;
use gtk::prelude::*;

use crate::api::{self, client::OwnPlaylist};
use crate::i18n::tr;
use crate::player;

/// Action that receives `(playlist_id, track_id)`.
pub const ACTION: &str = "win.playlist.add-track";
/// Unregistered action, so items pointing at it render disabled.
const DISABLED: &str = "win.playlist.unavailable";

#[derive(Default)]
enum Cache {
    #[default]
    Empty,
    Loading,
    /// The session is being reset: a load now could still use the old access token.
    Switching,
    Ready(Vec<OwnPlaylist>),
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
    static WAITING: RefCell<Vec<(glib::WeakRef<gio::Menu>, String)>> = const { RefCell::new(Vec::new()) };
    /// Callers waiting to learn whether a playlist is in the loaded list.
    static CHECKS: RefCell<Vec<(String, Box<dyn FnOnce(bool)>)>> = const { RefCell::new(Vec::new()) };
    /// Bumped on sign in/out; a load started before it fetched the previous account's list.
    static ACCOUNT_EPOCH: Cell<u64> = const { Cell::new(0) };
    /// The playlists changed while a load was in flight: its list may lack the change.
    static STALE: Cell<bool> = const { Cell::new(false) };
}

/// Forgets the previous account's playlists and holds back new loads (sign in/out).
pub fn begin_account_change() {
    ACCOUNT_EPOCH.set(ACCOUNT_EPOCH.get() + 1);
    STALE.set(false);
    CACHE.with_borrow_mut(|c| *c = Cache::Switching);
}

/// The session now belongs to the new account: loads its playlists for any menu
/// still waiting, or leaves that to the next menu.
pub fn end_account_change() {
    end_account_change_for(crate::state::signed_in_changed().get());
}

fn end_account_change_for(signed_in: bool) {
    if !signed_in {
        drop_waiters();
        CACHE.with_borrow_mut(|c| *c = Cache::Empty);
        return;
    }
    let waiting = WAITING.with_borrow(|w| !w.is_empty()) || CHECKS.with_borrow(|c| !c.is_empty());
    CACHE.with_borrow_mut(|c| *c = if waiting { Cache::Loading } else { Cache::Empty });
    if waiting {
        start_load();
    }
}

fn drop_waiters() {
    WAITING.with_borrow_mut(Vec::clear);
    CHECKS.with_borrow_mut(Vec::clear);
}

/// The user's playlists changed outside the menu: the next menu loads them again.
pub fn forget() {
    CACHE.with_borrow_mut(|c| match c {
        Cache::Ready(_) => *c = Cache::Empty,
        Cache::Loading => STALE.set(true),
        Cache::Empty | Cache::Switching => {}
    });
}

/// What the submenu should show.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Disabled(String),
    Playlist { label: String, playlist_id: String },
}

fn entries(cache: Option<&[OwnPlaylist]>) -> Vec<Entry> {
    match cache {
        None => vec![Entry::Disabled(tr("Loading…"))],
        Some([]) => vec![Entry::Disabled(tr("No playlists"))],
        Some(list) => list.iter().map(|p| Entry::Playlist { label: shorten(&p.name), playlist_id: p.id.clone() }).collect(),
    }
}

/// Longest playlist name shown before it is cut with "…", so the menu doesn't widen.
const MAX_LABEL_CHARS: usize = 24;

fn shorten(name: &str) -> String {
    if name.chars().count() <= MAX_LABEL_CHARS {
        return name.to_owned();
    }
    let mut s: String = name.chars().take(MAX_LABEL_CHARS - 1).collect();
    s.truncate(s.trim_end().len());
    s.push('…');
    s
}

fn fill(menu: &gio::Menu, track_id: &str) {
    menu.remove_all();
    let es = CACHE.with_borrow(|c| entries(if let Cache::Ready(l) = c { Some(l.as_slice()) } else { None }));
    for e in es {
        match e {
            Entry::Disabled(label) => menu.append(Some(&label), Some(DISABLED)),
            Entry::Playlist { label, playlist_id } => {
                let item = gio::MenuItem::new(Some(&label), None);
                item.set_action_and_target_value(Some(ACTION), Some(&(playlist_id, track_id.to_owned()).to_variant()));
                menu.append_item(&item);
            }
        }
    }
}

/// Builds the submenu for `track_id`; call [`ensure_loaded`] when the menu opens.
pub fn submenu(track_id: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    fill(&menu, track_id);
    menu
}

/// Starts loading the playlists if needed and refreshes `menu` when done.
pub fn ensure_loaded(menu: &gio::Menu, track_id: &str) {
    ensure_loaded_for(menu, track_id, crate::state::signed_in_changed().get());
}

fn ensure_loaded_for(menu: &gio::Menu, track_id: &str, signed_in: bool) {
    if !signed_in {
        return;
    }
    load_or_wait(|| WAITING.with_borrow_mut(|w| w.push((menu.downgrade(), track_id.to_owned()))));
}

/// Registers a waiter while a load runs and starts one when none does; a loaded list needs neither.
fn load_or_wait(wait: impl FnOnce()) {
    let start = CACHE.with_borrow_mut(|c| match c {
        Cache::Ready(_) => false,
        Cache::Loading | Cache::Switching => {
            wait();
            false
        }
        Cache::Empty => {
            *c = Cache::Loading;
            wait();
            true
        }
    });
    if start {
        start_load();
    }
}

fn editable_in_cache(playlist_id: &str) -> Option<bool> {
    CACHE.with_borrow(|c| match c {
        Cache::Ready(list) => Some(list.iter().any(|p| p.id == playlist_id)),
        _ => None,
    })
}

/// Calls `then` with whether the signed-in user owns or collaborates on the playlist, once their
/// playlists are loaded. It never runs when signed out or when the load fails.
pub fn when_editable(playlist_id: &str, then: impl FnOnce(bool) + 'static) {
    when_editable_for(playlist_id, then, crate::state::signed_in_changed().get());
}

fn when_editable_for(playlist_id: &str, then: impl FnOnce(bool) + 'static, signed_in: bool) {
    if !signed_in {
        return;
    }
    match editable_in_cache(playlist_id) {
        Some(editable) => then(editable),
        None => load_or_wait(|| CHECKS.with_borrow_mut(|c| c.push((playlist_id.to_owned(), Box::new(then))))),
    }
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
        Ok(l) => Some(l),
        Err(e) => {
            log::error!("loading own playlists failed error={e:#}");
            // A playlist page checking whether to offer "Collaborators…" is not worth an error toast.
            if WAITING.with_borrow(|w| !w.is_empty()) {
                player::toasts().notify(&tr("Could not load your playlists"));
            }
            None
        }
    };
    CACHE.with_borrow_mut(|c| *c = list.map_or(Cache::Empty, Cache::Ready));
    for (m, track) in WAITING.with_borrow_mut(std::mem::take) {
        if let Some(m) = m.upgrade() {
            fill(&m, &track);
        }
    }
    for (playlist_id, then) in CHECKS.with_borrow_mut(std::mem::take) {
        if let Some(editable) = editable_in_cache(&playlist_id) {
            then(editable);
        }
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

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    fn pl(id: &str, name: &str) -> OwnPlaylist {
        OwnPlaylist { id: id.into(), name: name.into(), number_of_items: 3, owned: true }
    }

    fn labels(menu: &gio::Menu) -> Vec<String> {
        (0..menu.n_items())
            .filter_map(|i| menu.item_attribute_value(i, "label", None)?.get())
            .collect()
    }

    #[test]
    fn a_change_during_a_load_discards_the_list_it_fetched() {
        // The spawned loads are never polled, so they stay off the network.
        glib::MainContext::new()
            .with_thread_default(|| {
                let menu = submenu("t");
                ensure_loaded_for(&menu, "t", true);
                forget();
                finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("a", "Old")]), true);
                assert_eq!(labels(&menu), [tr("Loading…")]);
                finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("a", "Old"), pl("b", "Imported")]), true);
                assert_eq!(labels(&menu), ["Old", "Imported"]);
            })
            .expect("thread default context");
    }

    #[test]
    fn account_switch_forgets_the_playlists() {
        finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("a", "Old account")]), true);
        assert_eq!(labels(&submenu("t")), ["Old account"]);
        begin_account_change();
        assert_eq!(labels(&submenu("t")), [tr("Loading…")]);
    }

    #[test]
    fn menus_waiting_across_an_account_change_get_the_new_list() {
        // The spawned loads are never polled, so they stay off the network.
        glib::MainContext::new()
            .with_thread_default(|| {
                let before = submenu("t");
                ensure_loaded_for(&before, "t", true);
                let previous = ACCOUNT_EPOCH.get();
                begin_account_change();
                let during = submenu("t");
                ensure_loaded_for(&during, "t", true);
                assert!(CACHE.with_borrow(|c| matches!(c, Cache::Switching)));
                end_account_change_for(true);
                assert!(CACHE.with_borrow(|c| matches!(c, Cache::Loading)));
                finish_load_for(previous, Ok(vec![pl("a", "Old account")]), true);
                assert_eq!(labels(&before), [tr("Loading…")]);
                finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("b", "New account")]), true);
                assert_eq!(labels(&before), ["New account"]);
                assert_eq!(labels(&during), ["New account"]);
            })
            .expect("thread-default context");
    }

    #[test]
    fn with_no_menu_waiting_the_next_menu_loads() {
        begin_account_change();
        end_account_change_for(true);
        assert!(CACHE.with_borrow(|c| matches!(c, Cache::Empty)));
    }

    #[test]
    fn a_load_from_the_previous_account_is_dropped() {
        let previous = ACCOUNT_EPOCH.get();
        begin_account_change();
        end_account_change_for(true);
        let menu = submenu("t");
        WAITING.with_borrow_mut(|w| w.push((menu.downgrade(), "t".to_owned())));
        finish_load_for(previous, Ok(vec![pl("a", "Old account")]), true);
        assert_eq!(labels(&menu), [tr("Loading…")]);
        finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("b", "New account")]), true);
        assert_eq!(labels(&menu), ["New account"]);
    }

    #[test]
    fn signed_out_ensure_loaded_and_end_account_change_do_not_load() {
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            let menu = submenu("t");
            ensure_loaded_for(&menu, "t", false);
            assert!(CACHE.with_borrow(|c| matches!(c, Cache::Empty)));
            assert!(WAITING.with_borrow(Vec::is_empty));
            assert!(!ctx.pending());

            begin_account_change();
            WAITING.with_borrow_mut(|w| w.push((menu.downgrade(), "t".to_owned())));
            end_account_change_for(false);
            assert!(CACHE.with_borrow(|c| matches!(c, Cache::Empty)));
            assert!(WAITING.with_borrow(Vec::is_empty));
            assert!(!ctx.pending());
        })
        .expect("thread-default context");
    }

    #[test]
    fn a_playlist_is_editable_when_the_loaded_list_has_it() {
        // The spawned loads are never polled, so they stay off the network.
        glib::MainContext::new()
            .with_thread_default(|| {
                let seen = Rc::new(RefCell::new(Vec::new()));
                let record = |id: &str, signed_in: bool| {
                    let seen = Rc::clone(&seen);
                    let id_owned = id.to_owned();
                    when_editable_for(id, move |editable| seen.borrow_mut().push((id_owned, editable)), signed_in);
                };
                record("joined", true);
                record("public", true);
                assert!(seen.borrow().is_empty());
                finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("joined", "Shared"), pl("mine", "Mine")]), true);
                assert_eq!(*seen.borrow(), [("joined".to_owned(), true), ("public".to_owned(), false)]);
                record("mine", true);
                assert_eq!(seen.borrow().last(), Some(&("mine".to_owned(), true)));
            })
            .expect("thread default context");
    }

    #[test]
    fn signing_out_drops_the_callers_waiting_for_the_list() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let called = Rc::new(Cell::new(false));
                let c = Rc::clone(&called);
                when_editable_for("p", move |_| c.set(true), true);
                begin_account_change();
                end_account_change_for(false);
                finish_load_for(ACCOUNT_EPOCH.get(), Ok(vec![pl("p", "Shared")]), true);
                assert!(!called.get());
                when_editable_for("p", |_| panic!("signed out"), false);
            })
            .expect("thread default context");
    }

    #[test]
    fn long_names_are_shortened() {
        assert_eq!(shorten("Focus"), "Focus");
        let long = "A very long playlist name that keeps on going";
        let s = shorten(long);
        assert!(s.ends_with('…'));
        assert!(s.chars().count() <= MAX_LABEL_CHARS);
        assert_eq!(shorten("ñññññññññññññññññññññññññññññññññññ").chars().count(), MAX_LABEL_CHARS);
    }

    #[test]
    fn loading_none_and_list() {
        assert!(matches!(entries(None).as_slice(), [Entry::Disabled(_)]));
        assert!(matches!(entries(Some(&[])).as_slice(), [Entry::Disabled(_)]));
        let l = [pl("a", "Road trip"), pl("b", "Focus")];
        assert_eq!(
            entries(Some(&l)),
            vec![
                Entry::Playlist { label: "Road trip".into(), playlist_id: "a".into() },
                Entry::Playlist { label: "Focus".into(), playlist_id: "b".into() },
            ]
        );
    }
}
