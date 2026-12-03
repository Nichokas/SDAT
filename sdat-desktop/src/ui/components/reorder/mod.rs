//! "Reorder Tracks" in a playlist's More menu: drag handles on the page's rows, and a banner that
//! ends it. Moves show at once and reach TIDAL one at a time, in order.

mod order;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use tonearm_core::playlists;

use self::order::Order;
use super::tracklist::{BoxedReorderFn, Col, TrackList, WeakTrackList};
use crate::i18n::tr;
use crate::model::Track;
use crate::signals::State;
use crate::ui::window::{session_is, toast};
use crate::{api, cache, secrets, service};

thread_local! {
    /// Closed once the moves of its playlist are sent: they outlive their page.
    static SENDING: RefCell<HashMap<String, async_channel::Receiver<()>>> = RefCell::default();
}

/// Waits for the moves an earlier page of the playlist is still sending: TIDAL's list lacks them.
async fn moves_sent(playlist_id: &str) {
    let sending = SENDING.with_borrow(|s| s.get(playlist_id).cloned());
    if let Some(sending) = sending {
        _ = sending.recv().await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    /// The whole list is being read from TIDAL: rows cannot be dragged yet.
    Loading,
    On,
}

/// The reordering of one playlist page. The page's widgets own it.
pub struct Reorder {
    playlist_id: String,
    handles: Rc<State<bool>>,
    banner: adw::Banner,
    list: RefCell<Option<WeakTrackList>>,
    mode: Cell<Mode>,
    order: RefCell<Order>,
    sending: Cell<bool>,
    /// Bumped by each [`Self::start`], so that an earlier load does not touch the list.
    starts: Cell<u64>,
    /// The session the moves belong to.
    session: Cell<u64>,
}

impl Reorder {
    pub fn new(playlist_id: &str) -> Rc<Self> {
        let this = Rc::new(Self {
            playlist_id: playlist_id.to_owned(),
            handles: Rc::new(State::new(false)),
            banner: adw::Banner::new(""),
            list: RefCell::default(),
            mode: Cell::new(Mode::Off),
            order: RefCell::default(),
            sending: Cell::new(false),
            starts: Cell::new(0),
            session: Cell::new(0),
        });
        let weak = Rc::downgrade(&this);
        this.banner.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.stop();
            }
        });
        this
    }

    pub fn handle_column(&self) -> Col {
        Col::drag_handle(&self.handles)
    }

    pub fn banner(&self) -> &adw::Banner {
        &self.banner
    }

    /// The list on screen, in the playlist's own order.
    pub fn set_list(&self, list: &TrackList) {
        *self.list.borrow_mut() = Some(list.downgrade());
        if self.order.borrow().next().is_some() {
            // It may have been loaded before the moves that are still being sent.
            self.show();
        }
    }

    pub fn stop(self: &Rc<Self>) {
        if self.is_on() {
            self.set_mode(Mode::Off);
        }
    }

    pub fn is_on(&self) -> bool {
        self.mode.get() != Mode::Off
    }

    /// Reads the whole list, as it is on TIDAL now, and then lets the user drag its rows.
    pub fn start(self: &Rc<Self>) {
        if self.is_on() {
            return;
        }
        if self.order.borrow().next().is_some() {
            // The moves of the last time are still being sent: TIDAL's list lacks them.
            self.set_mode(Mode::On);
            return;
        }
        self.starts.set(self.starts.get() + 1);
        self.session.set(secrets::session_generation());
        self.set_mode(Mode::Loading);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let start = this.starts.get();
            moves_sent(&this.playlist_id).await;
            let loaded = this.load().await;
            if this.starts.get() != start || this.mode.get() != Mode::Loading {
                return;
            }
            match loaded {
                Ok(tracks) => {
                    this.order.borrow_mut().reset(tracks);
                    this.show();
                    this.set_mode(Mode::On);
                }
                Err(e) => {
                    log::error!("loading a playlist to reorder it failed error={e:#}");
                    this.set_mode(Mode::Off);
                    toast(&e.to_string());
                }
            }
        });
    }

    async fn load(&self) -> anyhow::Result<Vec<Track>> {
        let _foreground = cache::Foreground::begin();
        let mut tracks = service::get_playlist_tracks(&self.playlist_id, None);
        api::run(move || tracks.get_all()).await
    }

    fn list(&self) -> Option<TrackList> {
        self.list.borrow().as_ref()?.upgrade()
    }

    fn show(&self) {
        let shown = self.order.borrow().shown().to_vec();
        if let Some(list) = self.list() {
            list.replace_all(&shown);
        }
    }

    fn set_mode(self: &Rc<Self>, mode: Mode) {
        self.mode.set(mode);
        self.handles.set(mode == Mode::On);
        if let Some(list) = self.list() {
            let weak = Rc::downgrade(self);
            list.set_reorder_callback((mode == Mode::On).then(|| -> BoxedReorderFn {
                Box::new(move |from, to, _| {
                    if let Some(this) = weak.upgrade() {
                        this.dropped(from, to);
                    }
                })
            }));
        }
        let (title, button) = match mode {
            Mode::Off => (None, None),
            Mode::Loading => (Some(tr("Loading the whole playlist…")), Some(tr("Cancel"))),
            Mode::On => (Some(tr("Drag tracks to change their order")), Some(tr("Done"))),
        };
        // Once hidden, the banner keeps its text: it is still seen sliding away.
        if let (Some(title), Some(button)) = (title, button) {
            self.banner.set_title(&title);
            self.banner.set_button_label(Some(&button));
        }
        self.banner.set_revealed(mode != Mode::Off);
    }

    fn dropped(self: &Rc<Self>, from: usize, to: usize) {
        let moved = self.order.borrow_mut().move_row(from, to);
        self.show();
        if moved && !self.sending.replace(true) {
            let (done, sending) = async_channel::bounded::<()>(1);
            SENDING.with_borrow_mut(|s| s.insert(self.playlist_id.clone(), sending));
            let this = Rc::clone(self);
            glib::spawn_future_local(async move {
                this.send().await;
                this.sending.set(false);
                SENDING.with_borrow_mut(|s| s.remove(&this.playlist_id));
                drop(done);
            });
        }
    }

    async fn send(self: &Rc<Self>) {
        loop {
            let next = self.order.borrow().next().cloned();
            let Some(next) = next else { return };
            let (playlist_id, session) = (self.playlist_id.clone(), self.session.get());
            let sent = api::run(move || secrets::with_session(session, || playlists::move_item(&playlist_id, &next.track_id, &next.item_id, next.before.as_deref()))).await;
            match sent {
                Ok(Some(())) => self.order.borrow_mut().sent(),
                Err(e) if session_is(session) => self.failed(&e).await,
                Ok(None) | Err(_) => {
                    self.order.borrow_mut().roll_back();
                    self.show();
                    self.set_mode(Mode::Off);
                }
            }
        }
    }

    /// Tells why and puts the list back, first to the order known last and then to the one TIDAL
    /// has: a move whose answer was lost may have been made.
    async fn failed(self: &Rc<Self>, error: &anyhow::Error) {
        log::error!("moving a track in a playlist failed error={error:#}");
        toast(&error.to_string());
        self.order.borrow_mut().roll_back();
        self.show();
        if self.mode.get() == Mode::On {
            self.set_mode(Mode::Loading);
        }
        let start = self.starts.get();
        let loaded = self.load().await;
        if self.starts.get() != start || !session_is(self.session.get()) {
            return;
        }
        match loaded {
            Ok(tracks) => {
                self.order.borrow_mut().reset(tracks);
                self.show();
            }
            Err(e) => {
                log::error!("reading the playlist after a failed move failed error={e:#}");
                self.set_mode(Mode::Off);
            }
        }
        if self.mode.get() == Mode::Loading {
            self.set_mode(Mode::On);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::tracklist::run_gtk_test;

    fn ids(list: &TrackList) -> Vec<String> {
        list.tracks().iter().map(|t| t.id().to_owned()).collect()
    }

    #[test]
    fn the_own_order_shown_again_has_the_moves_still_being_sent() {
        run_gtk_test(|| {
            let reorder = Reorder::new("q");
            let tracks = ["a", "b"].map(|id| {
                let mut track = Track::default();
                track.info.id = id.into();
                track.playlist_item_id = Some(format!("item-{id}"));
                track
            });
            let shown = || {
                let list = TrackList::new(vec![reorder.handle_column(), Col::title()]);
                tracks.iter().cloned().for_each(|t| list.add_track(t));
                reorder.set_list(&list);
                list
            };
            let before = shown();
            assert_eq!(ids(&before), ["a", "b"]);
            reorder.order.borrow_mut().reset(tracks.to_vec());
            reorder.session.set(u64::MAX);
            reorder.set_mode(Mode::On);
            reorder.dropped(0, 1);
            reorder.stop();
            assert!(!reorder.is_on() && !reorder.banner().is_revealed() && !before.is_reorderable());
            assert_eq!(ids(&shown()), ["b", "a"]);
            let ctx = glib::MainContext::default();
            while reorder.sending.get() {
                ctx.iteration(true);
            }
        });
    }

    #[test]
    fn a_move_shows_at_once_and_one_of_a_past_session_is_taken_back_unsent() {
        run_gtk_test(|| {
            let reorder = Reorder::new("p");
            let list = TrackList::new(vec![reorder.handle_column(), Col::title()]);
            reorder.set_list(&list);
            let tracks = ["a", "b", "c"].map(|id| {
                let mut track = Track::default();
                track.info.id = id.into();
                track.playlist_item_id = Some(format!("item-{id}"));
                track
            });
            reorder.order.borrow_mut().reset(tracks.to_vec());
            reorder.show();
            reorder.session.set(u64::MAX);
            reorder.set_mode(Mode::On);
            assert!(reorder.banner().is_revealed());

            reorder.dropped(0, 2);
            assert_eq!(ids(&list), ["b", "c", "a"]);

            let sent = Rc::new(Cell::new(None));
            let (waiting, earlier) = (Rc::clone(&sent), Rc::clone(&reorder));
            glib::spawn_future_local(async move {
                moves_sent("p").await;
                waiting.set(Some(!earlier.sending.get()));
            });
            let ctx = glib::MainContext::default();
            while sent.get().is_none() {
                ctx.iteration(true);
            }
            assert_eq!(sent.get(), Some(true), "a page opened again waits for the moves");
            assert_eq!(ids(&list), ["a", "b", "c"]);
            assert!(!reorder.is_on());
            assert!(!reorder.banner().is_revealed());
        });
    }
}
