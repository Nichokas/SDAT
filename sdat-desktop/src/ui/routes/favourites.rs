//! The favourite tracks, in the order picked, and only the ones of a genre while one is picked.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use adw::prelude::*;
use tonearm_core::genres::{FavouriteTrack, Genre, GenreTally};
use tonearm_core::sort::{Order, TrackSort};

use super::{collection_auth, cursor_repeated, on_reach_bottom_soon, page_feeder, play, play_rows, retry_cursor, retry_later, set_favourites_total, std_columns, tracklist_scroller};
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
    genres: GenreTally,
    complete: bool,
    genre: Option<Genre>,
    chips: Vec<Genre>,
    /// The list as cached, shown until all songs are loaded.
    cached: Option<Vec<Track>>,
}

impl Favourites {
    fn new(order: Order<TrackSort>, genre: Option<Genre>, cached: Option<Vec<Track>>) -> Self {
        Favourites { order, songs: Vec::new(), genres: GenreTally::default(), complete: false, chips: genre.iter().cloned().collect(), genre, cached }
    }

    /// Takes the songs that follow the first `start` ones, which may be here already.
    fn arrived(&mut self, start: usize, songs: Vec<FavouriteTrack>, more: bool) {
        let loaded = self.songs.len();
        self.songs.extend(songs.into_iter().skip(loaded - start));
        self.genres.add(&self.songs[loaded..]);
        self.complete |= !more;
        self.count_genres();
    }

    /// Picks a genre, or no genre if it is the one picked.
    fn toggle(&mut self, genre: &Genre) {
        self.genre = (self.genre_id() != Some(&genre.id)).then(|| genre.clone());
        if self.genre.is_none() {
            self.count_genres();
        }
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

    /// Offers the most common genres. While one is picked, the chips stay where they are, or they
    /// would move away under the pointer.
    fn count_genres(&mut self) {
        if self.genre.is_none() {
            self.chips.clear();
        }
        for count in self.genres.ranked() {
            if self.chips.len() < CHIPS && self.chips.iter().all(|chip| chip.id != count.genre.id) {
                self.chips.push(count.genre.clone());
            }
        }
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
                let weak = Weak::clone(&weak);
                glib::spawn_future_local(async move {
                    match Self::load_page(&weak).await {
                        Loaded::More => finish(true),
                        Loaded::End | Loaded::Closed => finish(false),
                        Loaded::Failed(error) => retry_later(&error, finish),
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
                    retry_cursor(|| pages.next_page())?;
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
                if cursor_repeated(&e) {
                    if let Some(spinner) = this.spinner.upgrade() {
                        spinner.set_visible(false);
                    }
                    super::toast(&tr("Error loading collection"));
                }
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
                    Loaded::Failed(error) if cursor_repeated(&error) => break,
                    Loaded::Failed(_) => glib::timeout_future(RETRY).await,
                    Loaded::Closed => break,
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
        let genres = self.data.borrow().chips.clone();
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
            Self::set_total(generation, self.data.borrow().genre.is_some());
        }
    }

    async fn play_all(self: Rc<Self>) -> anyhow::Result<()> {
        if self.data.borrow().genre.is_none() && self.data.borrow().order == Order::default() {
            let tracks = cache::all_tracks(cache::Job::FavouriteTracks).await?;
            return player::play_tracklist(PlaybackSource::MyTracks, tracks, player::ListStart::InOrder(0)).await;
        }
        // The genre can change while the first page loads.
        let (pages, rows, filtered) = (Arc::clone(&self.pages), self.rows_now(), self.data.borrow().genre.is_some());
        if let Some(generation) = play_rows(PlaybackSource::MyTracks, pages, rows).await? {
            Self::set_total(generation, filtered);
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
    fn set_total(generation: u64, filtered: bool) {
        if !filtered {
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
    let (tracks, sort, place) = match Sorted::open(&sort_menu::TRACKS, load).await {
        Ok(v) => v,
        Err(e) => return Response::from_error(tr("My Tracks"), e),
    };
    let t = Rc::clone(&tracks);
    let play_all = move || play(t.shown().play_all(), tr("An error occurred while playing the tracks"), "An error occurred while playing the tracks");
    let shuffle_all = move || play(tracks.shown().shuffle_all(), tr("An error occurred while shuffling the tracks"), "An error occurred while shuffling the tracks");
    let header = tracklist_header::collection(&PlaybackSource::MyTracks, &sort, play_all, shuffle_all).hmargin(40);
    Response::new(tr("My Tracks"), spacing(vstack(&[&main_content(&header), place.upcast_ref()]), 20))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::openapi::{LinksMeta, Relationships};
    use crate::service::Paginator;
    use crate::ui::components::tracklist::run_gtk_test;
    use tonearm_core::sort::SortDirection;

    const TITLE: Order<TrackSort> = Order { by: TrackSort::Title, direction: SortDirection::Ascending };

    /// "a:Rock+Pop b" is a track with two genres and one with none.
    fn songs(text: &str) -> Vec<FavouriteTrack> {
        let song = |text: &str| {
            let (id, genres) = text.split_once(':').unwrap_or((text, ""));
            let mut track = Track::default();
            track.info.id = id.into();
            track.info.streamable = true;
            FavouriteTrack { track, genres: genres.split('+').filter(|g| !g.is_empty()).map(genre).collect() }
        };
        text.split_whitespace().map(song).collect()
    }

    fn genre(name: &str) -> Genre {
        Genre { id: name.to_lowercase(), name: name.into() }
    }

    fn tracks(text: &str) -> Vec<Track> {
        songs(text).into_iter().map(|song| song.track).collect()
    }

    fn ids(tracks: &[Track]) -> String {
        tracks.iter().map(Track::id).collect::<Vec<_>>().join(" ")
    }

    fn loaded(order: Order<TrackSort>, text: &str, more: bool) -> Favourites {
        let mut f = Favourites::new(order, None, None);
        f.arrived(0, songs(text), more);
        f
    }

    fn names(f: &Favourites) -> Vec<&str> {
        f.chips.iter().map(|chip| chip.name.as_str()).collect()
    }

    #[test]
    fn a_song_matches_every_genre_it_has() {
        let mut f = loaded(TITLE, "a:Rock+Pop b:Pop c d:Rock", false);
        assert_eq!(ids(&f.rows(0)), "a b c d");
        f.toggle(&genre("Rock"));
        assert_eq!((ids(&f.rows(0)).as_str(), ids(&f.rows(1)).as_str()), ("a d", "d"));
        f.toggle(&genre("Pop"));
        assert_eq!(ids(&f.rows(0)), "a b", "one genre at a time");
        f.toggle(&genre("Pop"));
        assert_eq!(ids(&f.rows(0)), "a b c d", "picked again, it is cleared");
    }

    #[test]
    fn the_sign_tells_whether_rows_may_come() {
        let mut f = Favourites::new(TITLE, None, None);
        assert_eq!(f.sign(), Sign::Progress);
        f.arrived(0, songs(""), true);
        assert_eq!(f.sign(), Sign::Progress, "an empty page is not the end");
        f.arrived(0, songs("a:Rock"), true);
        assert_eq!((f.sign(), f.wants_all()), (Sign::Nothing, false), "scrolling loads the rest");
        f.toggle(&genre("Rock"));
        assert_eq!((f.sign(), f.wants_all()), (Sign::Progress, true));
        f.toggle(&genre("Pop"));
        assert_eq!((f.sign(), f.wants_all()), (Sign::Progress, true), "no match yet is not empty");
        f.arrived(1, songs("b:Rock"), false);
        assert_eq!((f.sign(), f.wants_all()), (Sign::Empty, false));
        f.toggle(&genre("Rock"));
        assert_eq!(f.sign(), Sign::Nothing);
        assert_eq!(loaded(TITLE, "", false).sign(), Sign::Empty);
    }

    #[test]
    fn a_page_loaded_twice_is_taken_once() {
        let mut f = loaded(TITLE, "a:Pop b:Rock", true);
        f.arrived(1, songs("b:Rock c"), true);
        f.arrived(0, songs("a:Pop b:Rock c d"), false);
        f.arrived(2, songs("c d"), true);
        assert_eq!(ids(&f.rows(0)), "a b c d");
        assert_eq!(names(&f), ["Pop", "Rock"]);
        assert!(f.complete, "a late answer does not take the end back");
    }

    fn many_genres() -> String {
        (10..30).map(|n| format!("{n}:G{n}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn chips_are_the_most_common_genres() {
        assert_eq!(names(&loaded(TITLE, "a b", false)), [""; 0]);
        assert_eq!(names(&loaded(TITLE, "a:Pop b:Rock c:Rock", true)), ["Rock", "Pop"]);
        let many = many_genres();
        assert_eq!(names(&loaded(TITLE, &many, true)).len(), CHIPS);
    }

    #[test]
    fn chips_stay_in_place_while_one_is_picked() {
        let mut f = loaded(TITLE, "a:Pop b:Rock c:Rock", true);
        f.toggle(&genre("Pop"));
        f.arrived(3, songs("d:Jazz e:Jazz f:Jazz"), true);
        assert_eq!(names(&f), ["Rock", "Pop", "Jazz"]);
        f.toggle(&genre("Pop"));
        assert_eq!(names(&f), ["Jazz", "Rock", "Pop"]);

        let mut f = Favourites::new(TITLE, Some(genre("Pop")), None);
        assert_eq!(names(&f), ["Pop"], "another order keeps the genre, and it can be cleared");
        let many = many_genres();
        f.arrived(0, songs(&many), true);
        assert_eq!((names(&f)[0], names(&f).len()), ("Pop", CHIPS));
    }

    #[test]
    fn only_the_whole_list_in_its_default_order_is_cached() {
        assert!(loaded(Order::default(), "a b", true).to_cache().is_none());
        assert!(loaded(TITLE, "a b", false).to_cache().is_none());
        let mut f = loaded(Order::default(), "a:Rock b", true);
        f.toggle(&genre("Rock"));
        assert!(f.to_cache().is_none());
        f.arrived(2, songs("c"), false);
        assert_eq!(ids(&f.to_cache().expect("whole")), "a b c", "with the tracks of other genres");
    }

    #[test]
    fn the_cached_list_shows_until_the_whole_one_is_here() {
        let mut f = Favourites::new(Order::default(), None, Some(tracks("a b c")));
        assert_eq!((ids(&f.rows(0)).as_str(), f.sign(), f.wants_all()), ("a b c", Sign::Nothing, true));
        f.arrived(0, songs("n:Rock a"), true);
        assert_eq!(ids(&f.rows(0)), "a b c");
        f.toggle(&genre("Rock"));
        assert_eq!((ids(&f.rows(0)).as_str(), f.sign()), ("n", Sign::Progress), "the cache has no genres");
        f.toggle(&genre("Rock"));
        f.arrived(2, songs("b"), false);
        assert_eq!(ids(&f.rows(0)), "n a b");
    }

    fn pages(texts: &'static [&'static str], fetched: &Arc<std::sync::atomic::AtomicUsize>, on_fetch: impl Fn(usize) + Send + Sync + 'static) -> SharedPaginator<FavouriteTrack> {
        let fetched = Arc::clone(fetched);
        service::shared(Paginator::new(
            Box::new(move |_| {
                let n = fetched.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                on_fetch(n);
                let mut page = Relationships::default();
                page.links.self_ = texts[n].into();
                page.links.meta = Some(LinksMeta { next_cursor: (n + 1 < texts.len()).then(|| n.to_string()) });
                Ok(page)
            }),
            Box::new(|page| songs(&page.links.self_)),
        ))
    }

    /// Pages that come after the first one only once the other half is dropped.
    fn held_pages(texts: &'static [&'static str]) -> (SharedPaginator<FavouriteTrack>, async_channel::Sender<()>) {
        let (gate, hold) = async_channel::bounded::<()>(1);
        let pages = pages(texts, &Arc::default(), move |n| {
            if n > 0 {
                _ = hold.recv_blocking();
            }
        });
        (pages, gate)
    }

    fn open(order: Order<TrackSort>, pages: SharedPaginator<FavouriteTrack>, cached: Option<Vec<Track>>, picked: &Rc<RefCell<Option<Genre>>>) -> (gtk::Widget, Rc<View>) {
        glib::MainContext::default().block_on(View::open(order, pages, cached, Rc::clone(picked))).expect("opens")
    }

    fn wait(done: impl Fn() -> bool) {
        let (ctx, start) = (glib::MainContext::default(), std::time::Instant::now());
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "it never happens");
            if !ctx.iteration(false) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn rows(view: &View) -> String {
        ids(&view.list.upgrade().expect("open").tracks())
    }

    fn buttons(view: &View) -> Vec<(String, bool)> {
        view.chip_buttons.borrow().iter().map(|(id, button)| (id.clone(), button.is_active())).collect()
    }

    fn press(view: &View, id: &str) {
        let button = view.chip_buttons.borrow().iter().find(|(chip, _)| chip == id).map(|(_, button)| button.clone());
        button.expect("a chip").emit_clicked();
    }

    #[test]
    fn a_genre_loads_every_page_and_then_shows_if_it_has_no_tracks() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            cache::invalidate(cache::FAVOURITE_TRACKS);
            let picked = Rc::new(RefCell::new(Some(genre("Gone"))));
            let (pages, gate) = held_pages(&["a:Rock", "", "b:Pop", "c:Rock"]);
            let (_page, view) = open(TITLE, pages, None, &picked);
            assert!(!view.empty.upgrade().expect("open").get_visible());
            assert!(view.spinner.upgrade().expect("open").get_visible());
            drop(gate);
            wait(|| view.data.borrow().complete);
            assert_eq!(rows(&view), "");
            assert!(view.empty.upgrade().expect("open").get_visible());
            assert!(!view.spinner.upgrade().expect("open").get_visible());

            press(&view, "rock");
            assert_eq!(rows(&view), "a c");
            assert!(!view.empty.upgrade().expect("open").get_visible());
            assert_eq!(buttons(&view).iter().filter(|(_, on)| *on).map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["rock"]);
            assert_eq!(*picked.borrow(), Some(genre("Rock")), "another order starts with it");
            press(&view, "rock");
            assert_eq!(rows(&view), "a b c");
            assert_eq!(*picked.borrow(), None);
            assert!(cache::get(cache::FAVOURITE_TRACKS).is_none(), "a sorted list is never cached");
        });
    }

    #[test]
    fn a_cached_list_gets_its_genres_and_is_cached_whole() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            cache::invalidate(cache::FAVOURITE_TRACKS);
            let (gate, hold) = async_channel::bounded::<()>(1);
            let pages = pages(&["n:Rock a:Pop", "b:Rock"], &Arc::default(), move |_| _ = hold.recv_blocking());
            let (_page, view) = open(Order::default(), pages, Some(tracks("a b")), &Rc::default());
            assert_eq!(rows(&view), "a b");
            assert!(!view.chips.upgrade().expect("open").get_visible(), "no genres yet");
            drop(gate);
            wait(|| !view.chip_buttons.borrow().is_empty());
            press(&view, "rock");
            wait(|| view.data.borrow().complete);
            assert_eq!(rows(&view), "n b");
            assert_eq!(cache::get(cache::FAVOURITE_TRACKS).map(|t| ids(&t)).as_deref(), Some("n a b"));
            cache::invalidate(cache::FAVOURITE_TRACKS);
        });
    }

    #[test]
    fn a_page_of_a_past_account_is_dropped() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            cache::invalidate(cache::FAVOURITE_TRACKS);
            let fetched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let (answer, hold) = async_channel::bounded::<()>(1);
            let pages = pages(&["a:Rock", "b:Rock", "c:Rock"], &fetched, move |n| {
                if n == 1 {
                    hold.recv_blocking().expect("an answer");
                }
            });
            let (_page, view) = open(Order::default(), pages, None, &Rc::new(RefCell::new(Some(genre("Rock")))));
            wait(|| fetched.load(std::sync::atomic::Ordering::SeqCst) == 2);
            // Signing out waits for the request that is under way.
            let change = std::thread::spawn(secrets::bump_session_for_test);
            answer.send_blocking(()).expect("waiting");
            change.join().expect("changed");
            wait(|| !view.filling.get());
            assert_eq!(rows(&view), "a");
            assert!(cache::get(cache::FAVOURITE_TRACKS).is_none());
        });
    }

    #[test]
    fn what_shows_is_played_in_its_order() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            let queued = || player::base_queue().entries().with(|rows| rows.iter().map(|row| row.id().to_owned()).collect::<Vec<_>>());
            let rock = || Rc::new(RefCell::new(Some(genre("Rock"))));
            let texts = &["c:Rock x:Pop b:Rock", "y:Pop", "a:Rock z:Pop"];

            let (pages, gate) = held_pages(texts);
            let (_page, view) = open(TITLE, pages, None, &rock());
            assert_eq!(rows(&view), "c b");
            view.play_from(tracks("c b"), &tracks("b")[0], 1);
            drop(gate);
            wait(|| !queued().is_empty());
            assert_eq!(queued(), ["a"], "after the row clicked");

            let (_page, view) = open(TITLE, held_pages(texts).0, None, &rock());
            glib::MainContext::default().block_on(Rc::clone(&view).play_all()).expect("plays");
            wait(|| queued().len() > 1);
            assert_eq!(queued(), ["b", "a"]);

            let (_page, view) = open(TITLE, held_pages(texts).0, None, &rock());
            glib::MainContext::default().block_on(view.shuffle_all()).expect("plays");
            assert_eq!(queued().len(), 2, "one of the three plays");
            player::base_queue().clear();
        });
    }

    #[test]
    fn a_closed_page_stops_loading() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            let (page, view) = open(TITLE, held_pages(&["a", "b"]).0, None, &Rc::default());
            let weak = Rc::downgrade(&view);
            drop(view);
            assert!(weak.upgrade().is_some(), "the list owns the view");
            drop(page);
            assert!(weak.upgrade().is_none());
        });
    }
}
