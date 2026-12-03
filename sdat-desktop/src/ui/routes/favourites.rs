//! The favourite tracks, in the order picked, and only the ones of a genre while one is picked.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use adw::prelude::*;
use tonearm_core::genres::{self, FavouriteTrack, Genre};
use tonearm_core::sort::{Order, TrackSort};

use super::{collection_auth, on_reach_bottom_soon, page_feeder, play, play_rows, retry_later, set_favourites_total, std_columns, tracklist_scroller};
use crate::i18n::{tr, trf};
use crate::model::{PlaybackSource, Track};
use crate::router::Response;
use crate::service::{self, SharedPaginator};
use crate::ui::components::sort_menu::{self, Sorted};
use crate::ui::components::tracklist::{TrackList, WeakTrackList};
use crate::ui::components::{main_content, tracklist_header};
use crate::ui::dsl::{W, spacing, vstack};
use crate::{api, cache, player, secrets};

/// How many genres to choose from.
const CHIPS: usize = 12;

const RETRY: Duration = Duration::from_secs(5);

fn has_genre(song: &FavouriteTrack, id: &str) -> bool {
    song.genres.iter().any(|genre| genre.id == id)
}

/// The tracks of a genre, or all without one, after the first `skip`.
fn rows_of(songs: &[FavouriteTrack], genre: Option<&str>, skip: usize) -> Vec<Track> {
    songs.iter().filter(|song| genre.is_none_or(|id| has_genre(song, id))).skip(skip).map(|song| song.track.clone()).collect()
}

/// What shows besides the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sign {
    Nothing,
    /// More rows may come.
    Progress,
    Empty,
}

/// The favourite tracks in one order, as far as they are loaded.
struct Favourites {
    order: Order<TrackSort>,
    songs: Vec<FavouriteTrack>,
    complete: bool,
    genre: Option<Genre>,
    /// The list as cached, shown until all songs are loaded.
    cached: Option<Vec<Track>>,
}

impl Favourites {
    fn new(order: Order<TrackSort>, genre: Option<Genre>, cached: Option<Vec<Track>>) -> Self {
        Favourites { order, songs: Vec::new(), complete: false, genre, cached }
    }

    /// Takes the songs that follow the first `start` ones, which may be here already.
    fn arrived(&mut self, start: usize, songs: Vec<FavouriteTrack>, more: bool) {
        self.songs.extend(songs.into_iter().skip(self.songs.len() - start));
        self.complete |= !more;
    }

    /// Picks a genre, or no genre if it is the one picked.
    fn toggle(&mut self, genre: &Genre) {
        self.genre = (self.genre_id() != Some(&genre.id)).then(|| genre.clone());
    }

    fn genre_id(&self) -> Option<&str> {
        self.genre.as_ref().map(|genre| genre.id.as_str())
    }

    fn rows(&self, skip: usize) -> Vec<Track> {
        match &self.cached {
            Some(cached) if self.shows_cached() => cached.get(skip..).unwrap_or_default().to_vec(),
            _ => rows_of(&self.songs, self.genre_id(), skip),
        }
    }

    fn shows_cached(&self) -> bool {
        self.cached.is_some() && !self.complete && self.genre.is_none()
    }

    /// The most common genres, and the one picked even if it is none of them.
    fn chips(&self) -> Vec<Genre> {
        let mut chips: Vec<Genre> = genres::tally(&self.songs).into_iter().take(CHIPS).map(|count| count.genre).collect();
        if let Some(picked) = self.genre.as_ref().filter(|picked| chips.iter().all(|chip| chip.id != picked.id)) {
            chips.push(picked.clone());
        }
        chips
    }

    /// Whether to load the rest without being scrolled to it.
    fn wants_all(&self) -> bool {
        !self.complete && (self.genre.is_some() || self.cached.is_some())
    }

    fn sign(&self) -> Sign {
        let no_rows = match &self.cached {
            Some(cached) if self.shows_cached() => cached.is_empty(),
            _ => !self.songs.iter().any(|song| self.genre_id().is_none_or(|id| has_genre(song, id))),
        };
        if self.complete {
            if no_rows { Sign::Empty } else { Sign::Nothing }
        } else if no_rows || self.genre.is_some() {
            Sign::Progress
        } else {
            Sign::Nothing
        }
    }

    /// The list to cache: the whole one, in the order it has without sorting or filtering.
    fn to_cache(&self) -> Option<Vec<Track>> {
        (self.complete && self.order == Order::default()).then(|| rows_of(&self.songs, None, 0))
    }
}

enum Loaded {
    More,
    End,
    Failed(anyhow::Error),
    /// The page is closed, or the account is another.
    Closed,
}

/// The list in one order. Another order makes another view, with pages of its own, so no page of
/// the old order can reach it.
struct View {
    data: RefCell<Favourites>,
    pages: SharedPaginator<FavouriteTrack>,
    session: u64,
    cache_generation: u64,
    /// The genre picked on the page, which the next view starts with.
    picked: Rc<RefCell<Option<Genre>>>,
    filling: Cell<bool>,
    list: WeakTrackList,
    scroller: glib::WeakRef<gtk::ScrolledWindow>,
    chips: glib::WeakRef<adw::WrapBox>,
    chip_buttons: RefCell<Vec<(String, gtk::ToggleButton)>>,
    spinner: glib::WeakRef<adw::Spinner>,
    empty: glib::WeakRef<adw::StatusPage>,
}

impl View {
    async fn open(order: Order<TrackSort>, pages: SharedPaginator<FavouriteTrack>, cached: Option<Vec<Track>>, picked: Rc<RefCell<Option<Genre>>>) -> anyhow::Result<(gtk::Widget, Rc<Self>)> {
        let list = TrackList::new(std_columns());
        let scroller = tracklist_scroller(&list, 40);
        scroller.set_vexpand(true);
        let chips = adw::WrapBox::builder().child_spacing(8).line_spacing(8).margin_start(50).margin_end(50).build();
        let spinner = adw::Spinner::builder().width_request(32).height_request(32).margin_top(12).margin_bottom(12).valign(gtk::Align::Center).build();
        let empty = adw::StatusPage::builder().icon_name("music-note-outline-symbolic").title(tr("No Tracks")).vexpand(true).build();
        let genre = picked.borrow().clone();
        let this = Rc::new(View {
            data: RefCell::new(Favourites::new(order, genre, cached)),
            pages,
            session: secrets::session_generation(),
            cache_generation: cache::generation(cache::FAVOURITE_TRACKS),
            picked,
            filling: Cell::new(false),
            list: list.downgrade(),
            scroller: scroller.downgrade(),
            chips: chips.downgrade(),
            chip_buttons: RefCell::default(),
            spinner: spinner.downgrade(),
            empty: empty.downgrade(),
        });
        // The list owns the view.
        let view = Rc::clone(&this);
        list.set_list_click_handler(move |list, track, pos| view.play_from(list.tracks(), track, pos));
        let is_cached = this.data.borrow().cached.is_some();
        if is_cached {
            this.show_rows();
        } else {
            if let Loaded::Failed(e) = Self::load_page(&Rc::downgrade(&this)).await {
                return Err(e);
            }
            let weak = Rc::downgrade(&this);
            on_reach_bottom_soon(&scroller, move |finish| {
                let weak = weak.clone();
                glib::spawn_future_local(async move {
                    match Self::load_page(&weak).await {
                        Loaded::More => finish(true),
                        Loaded::End | Loaded::Closed => finish(false),
                        Loaded::Failed(_) => retry_later(finish),
                    }
                });
            });
        }
        this.show_signs();
        this.fill();
        let widget = vstack(&[&main_content(&chips), scroller.upcast_ref(), spinner.upcast_ref(), empty.upcast_ref()]);
        Ok((spacing(widget, 12).upcast(), this))
    }

    /// Loads the next page, unless the play queue has loaded it, and shows it.
    async fn load_page(weak: &Weak<Self>) -> Loaded {
        let Some(this) = weak.upgrade() else { return Loaded::Closed };
        let (pages, session, start) = (Arc::clone(&this.pages), this.session, this.data.borrow().songs.len());
        drop(this);
        let foreground = cache::Foreground::begin();
        let page = api::run(move || {
            secrets::with_session(session, || {
                let mut pages = pages.lock().unwrap_or_else(PoisonError::into_inner);
                if pages.items().len() == start && !pages.is_consumed() {
                    pages.next_page()?;
                }
                Ok((pages.items().get(start..).unwrap_or_default().to_vec(), !pages.is_consumed()))
            })
        })
        .await;
        drop(foreground);
        let Some(this) = weak.upgrade().filter(|this| secrets::session_generation() == this.session) else { return Loaded::Closed };
        match page {
            Ok(Some((songs, more))) => {
                this.arrived(start, songs, more);
                if more { Loaded::More } else { Loaded::End }
            }
            Ok(None) => Loaded::Closed,
            Err(e) => {
                log::error!("loading favourite tracks failed error={e:#}");
                Loaded::Failed(e)
            }
        }
    }

    fn arrived(self: &Rc<Self>, start: usize, songs: Vec<FavouriteTrack>, more: bool) {
        self.data.borrow_mut().arrived(start, songs, more);
        if let Some(tracks) = self.data.borrow().to_cache() {
            cache::put(cache::FAVOURITE_TRACKS, self.cache_generation, tracks);
        }
        self.show_rows();
        self.show_signs();
    }

    /// Loads the rest, as long as it is wanted.
    fn fill(self: &Rc<Self>) {
        if self.filling.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while weak.upgrade().is_some_and(|this| this.data.borrow().wants_all()) {
                match Self::load_page(&weak).await {
                    Loaded::More | Loaded::End => {}
                    Loaded::Failed(_) if weak.upgrade().is_some_and(|this| this.data.borrow().genre.is_some()) => glib::timeout_future(RETRY).await,
                    Loaded::Failed(_) | Loaded::Closed => break,
                }
            }
            if let Some(this) = weak.upgrade() {
                this.filling.set(false);
            }
        });
    }

    fn toggle(self: &Rc<Self>, genre: &Genre) {
        self.data.borrow_mut().toggle(genre);
        self.picked.replace(self.data.borrow().genre.clone());
        let rows = self.data.borrow().rows(0);
        if let Some(list) = self.list.upgrade() {
            list.replace_all(&rows);
        }
        if let Some(scroller) = self.scroller.upgrade() {
            scroller.vadjustment().set_value(0.0);
        }
        self.show_signs();
        self.fill();
    }

    /// Shows the rows that the list lacks.
    fn show_rows(&self) {
        let Some(list) = self.list.upgrade() else { return };
        let (complete, was_cached) = { (self.data.borrow().complete, self.data.borrow().cached.is_some()) };
        if complete && was_cached {
            let rows = self.data.borrow().rows(0);
            if !cache::same_ids(&list.tracks(), &rows) {
                list.replace_all(&rows);
            }
            return;
        }
        let rows = self.data.borrow().rows(list.len());
        for track in rows {
            list.add_track(track);
        }
    }

    /// Shows the genres, and whether more rows may come or there are none.
    fn show_signs(self: &Rc<Self>) {
        self.show_chips();
        let sign = self.data.borrow().sign();
        let has_rows = self.list.upgrade().is_some_and(|list| list.len() > 0);
        if let Some(scroller) = self.scroller.upgrade() {
            scroller.set_visible(has_rows);
        }
        if let Some(spinner) = self.spinner.upgrade() {
            spinner.set_visible(sign == Sign::Progress);
            spinner.set_vexpand(!has_rows);
        }
        if let Some(empty) = self.empty.upgrade() {
            empty.set_visible(sign == Sign::Empty);
            let genre = self.data.borrow().genre.as_ref().map(|genre| genre.name.clone());
            empty.set_description(genre.map(|name| trf("None of your tracks has the genre “%s”", &[&glib::markup_escape_text(&name)])).as_deref());
        }
    }

    fn show_chips(self: &Rc<Self>) {
        let Some(bar) = self.chips.upgrade() else { return };
        let genres = self.data.borrow().chips();
        bar.set_visible(!genres.is_empty());
        let mut old = self.chip_buttons.take();
        let mut buttons: Vec<(String, gtk::ToggleButton)> = Vec::new();
        for genre in genres {
            let button = match old.iter().position(|(id, _)| *id == genre.id) {
                Some(at) => old.swap_remove(at).1,
                None => self.chip(&genre, &bar),
            };
            bar.reorder_child_after(&button, buttons.last().map(|(_, before)| before));
            button.set_active(self.data.borrow().genre_id() == Some(&genre.id));
            buttons.push((genre.id, button));
        }
        for (_, gone) in old {
            bar.remove(&gone);
        }
        self.chip_buttons.replace(buttons);
    }

    fn chip(self: &Rc<Self>, genre: &Genre, bar: &adw::WrapBox) -> gtk::ToggleButton {
        let chip = gtk::ToggleButton::with_label(&genre.name).corner_radius(99).hpadding(14);
        let (weak, genre) = (Rc::downgrade(self), genre.clone());
        chip.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.toggle(&genre);
            }
        });
        bar.append(&chip);
        chip
    }

    // ---- playing: what shows, in its order

    /// The tracks of the genre that is picked now, after the first few of them.
    fn rows_now(&self) -> impl Fn(&[FavouriteTrack], usize) -> Vec<Track> + Clone + Send + 'static {
        let genre = self.data.borrow().genre_id().map(str::to_owned);
        move |songs, skip| rows_of(songs, genre.as_deref(), skip)
    }

    fn play_from(&self, tracks: Vec<Track>, clicked: &Track, pos: usize) {
        let (loaded, whole) = { (tracks.len(), self.data.borrow().complete || self.data.borrow().shows_cached()) };
        let Some(generation) = player::play_list_from(PlaybackSource::MyTracks, tracks, clicked, pos) else { return };
        if !whole {
            player::set_list_feeder(generation, page_feeder(None, Arc::clone(&self.pages), self.rows_now(), generation, Some(loaded)));
            self.set_total(generation);
        }
    }

    async fn play_all(self: Rc<Self>) -> anyhow::Result<()> {
        if self.data.borrow().genre.is_none() && self.data.borrow().order == Order::default() {
            let tracks = cache::all_tracks(cache::Job::FavouriteTracks).await?;
            return player::play_tracklist(PlaybackSource::MyTracks, tracks, player::ListStart::InOrder(0)).await;
        }
        let (pages, rows) = (Arc::clone(&self.pages), self.rows_now());
        if let Some(generation) = play_rows(PlaybackSource::MyTracks, pages, rows).await? {
            self.set_total(generation);
        }
        Ok(())
    }

    async fn shuffle_all(self: Rc<Self>) -> anyhow::Result<()> {
        let Some(genre) = self.data.borrow().genre.clone() else {
            let tracks = cache::all_tracks(cache::Job::FavouriteTracks).await?;
            return player::play_tracklist(PlaybackSource::MyTracks, tracks, player::ListStart::Shuffle).await;
        };
        let weak = Rc::downgrade(&self);
        while !self.data.borrow().complete {
            match Self::load_page(&weak).await {
                Loaded::More | Loaded::End => {}
                Loaded::Failed(e) => return Err(e),
                Loaded::Closed => return Ok(()),
            }
        }
        let tracks = rows_of(&self.data.borrow().songs, Some(&genre.id), 0);
        player::play_tracklist(PlaybackSource::MyTracks, tracks, player::ListStart::Shuffle).await
    }

    /// Only the size of the unfiltered list is known before it is loaded.
    fn set_total(&self, generation: u64) {
        if self.data.borrow().genre.is_none() {
            set_favourites_total(generation);
        }
    }
}

pub(super) async fn my_tracks() -> Response {
    if let Some(r) = collection_auth() {
        return r;
    }
    let genre = Rc::<RefCell<Option<Genre>>>::default();
    let load = Box::new(move |order: Option<Order<TrackSort>>| -> crate::router::LocalBoxFuture<_> {
        let order = order.unwrap_or_default();
        let cached = if order == Order::default() { cache::get(cache::FAVOURITE_TRACKS) } else { None };
        Box::pin(View::open(order, service::shared(service::favourite_tracks("me", order)), cached, Rc::clone(&genre)))
    });
    let (tracks, sort, place) = match Sorted::open(&sort_menu::TRACKS, sort_menu::TRACKS.saved(), load).await {
        Ok(v) => v,
        Err(e) => return Response::from_error(tr("My Tracks"), e),
    };
    let t = Rc::clone(&tracks);
    let play_all = move || play(t.shown().play_all(), tr("An error occurred while playing the tracks"), "An error occurred while playing the tracks");
    let shuffle_all = move || play(tracks.shown().shuffle_all(), tr("An error occurred while shuffling the tracks"), "An error occurred while shuffling the tracks");
    let header = tracklist_header::collection(&PlaybackSource::MyTracks, &sort, play_all, shuffle_all).hmargin(40);
    Response::new(tr("My Tracks"), spacing(vstack(&[&main_content(&header), place.upcast_ref()]), 20))
}
