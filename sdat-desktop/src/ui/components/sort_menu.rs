//! The sort control of a list. TIDAL does the sorting, so another order loads the list from its
//! first page.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use tonearm_core::sort::{AlbumSort, ArtistSort, Order, PlaylistSort, SortDirection, SortKey, TrackSort};

use crate::i18n::{tr, trf};
use crate::router::LocalBoxFuture;
use crate::ui::dsl::{W, clamp};
use crate::ui::window::toast;
use crate::{secrets, settings};

/// What a list can be sorted by.
pub trait Choice: SortKey + PartialEq + 'static {
    const ALL: &'static [Self];

    fn label(self) -> String;

    /// Dates start with the newest, the rest with the lowest.
    fn is_date(self) -> bool;
}

impl Choice for TrackSort {
    const ALL: &'static [Self] = &[TrackSort::AddedAt, TrackSort::Title, TrackSort::Artist, TrackSort::Album, TrackSort::Duration];

    fn label(self) -> String {
        match self {
            TrackSort::AddedAt => tr("Date Added"),
            TrackSort::Title => tr("Title"),
            TrackSort::Artist => tr("Artist"),
            TrackSort::Album => tr("Album"),
            TrackSort::Duration => tr("Duration"),
        }
    }

    fn is_date(self) -> bool {
        self == TrackSort::AddedAt
    }
}

impl Choice for AlbumSort {
    const ALL: &'static [Self] = &[AlbumSort::AddedAt, AlbumSort::Title, AlbumSort::Artist, AlbumSort::ReleaseDate];

    fn label(self) -> String {
        match self {
            AlbumSort::AddedAt => tr("Date Added"),
            AlbumSort::Title => tr("Title"),
            AlbumSort::Artist => tr("Artist"),
            AlbumSort::ReleaseDate => tr("Release Date"),
        }
    }

    fn is_date(self) -> bool {
        matches!(self, AlbumSort::AddedAt | AlbumSort::ReleaseDate)
    }
}

impl Choice for ArtistSort {
    const ALL: &'static [Self] = &[ArtistSort::AddedAt, ArtistSort::Name];

    fn label(self) -> String {
        match self {
            ArtistSort::AddedAt => tr("Date Added"),
            ArtistSort::Name => tr("Name"),
        }
    }

    fn is_date(self) -> bool {
        self == ArtistSort::AddedAt
    }
}

impl Choice for PlaylistSort {
    const ALL: &'static [Self] = &[PlaylistSort::AddedAt, PlaylistSort::Name, PlaylistSort::LastModifiedAt];

    fn label(self) -> String {
        match self {
            PlaylistSort::AddedAt => tr("Date Added"),
            PlaylistSort::Name => tr("Name"),
            PlaylistSort::LastModifiedAt => tr("Last Modified"),
        }
    }

    fn is_date(self) -> bool {
        matches!(self, PlaylistSort::AddedAt | PlaylistSort::LastModifiedAt)
    }
}

/// A list the user can sort.
pub struct List<K: 'static> {
    /// The setting that remembers its order on this device, if it is remembered.
    setting: Option<&'static str>,
    /// `None` is the order the user arranges.
    default: Option<Order<K>>,
}

const fn newest<K: Copy>(by: K) -> Order<K> {
    Order { by, direction: SortDirection::Descending }
}

pub static TRACKS: List<TrackSort> = List { setting: Some("sort-tracks"), default: Some(newest(TrackSort::AddedAt)) };
pub static ALBUMS: List<AlbumSort> = List { setting: Some("sort-albums"), default: Some(newest(AlbumSort::AddedAt)) };
pub static ARTISTS: List<ArtistSort> = List { setting: Some("sort-artists"), default: Some(newest(ArtistSort::AddedAt)) };
pub static PLAYLISTS: List<PlaylistSort> = List { setting: Some("sort-playlists"), default: Some(newest(PlaylistSort::AddedAt)) };
/// Every playlist opens in its own order, the only one its tracks can be moved in.
pub static PLAYLIST_TRACKS: List<TrackSort> = List { setting: None, default: None };

impl<K: Choice> List<K> {
    fn saved(&self) -> Option<Order<K>> {
        self.setting.map_or(self.default, |setting| self.parse(&settings::sort_order(setting)))
    }

    fn save(&self, order: Option<Order<K>>) {
        if let (Some(setting), Some(order)) = (self.setting, order) {
            settings::set_sort_order(setting, &order.to_string());
        }
    }

    fn parse(&self, saved: &str) -> Option<Order<K>> {
        let mut orders = K::ALL.iter().flat_map(|&by| [SortDirection::Ascending, SortDirection::Descending].map(|direction| Order { by, direction }));
        orders.find(|order| order.to_string() == saved).or(self.default)
    }

    fn choices(&self) -> impl Iterator<Item = Option<K>> {
        self.default.is_none().then_some(None).into_iter().chain(K::ALL.iter().copied().map(Some))
    }
}

/// The order `choice` leads to. A field picked again turns round.
fn next<K: Choice>(order: Option<Order<K>>, choice: Option<K>) -> Option<Order<K>> {
    let by = choice?;
    let descending = match order {
        Some(order) if order.by == by => order.direction == SortDirection::Ascending,
        _ => by.is_date(),
    };
    Some(Order { by, direction: if descending { SortDirection::Descending } else { SortDirection::Ascending } })
}

/// The order a list shows and the one picked last.
struct Sorting<K> {
    shown: Option<Order<K>>,
    picked: Option<Order<K>>,
    loads: u64,
    loading: bool,
}

impl<K: Choice> Sorting<K> {
    fn new(order: Option<Order<K>>) -> Self {
        Sorting { shown: order, picked: order, loads: 0, loading: false }
    }

    /// Whether `choice` asks for another order.
    fn pick(&mut self, choice: Option<K>) -> bool {
        let order = next(self.picked, choice);
        std::mem::replace(&mut self.picked, order) != order
    }

    fn start(&mut self) -> u64 {
        self.loads += 1;
        self.loading = true;
        self.loads
    }

    /// Whether the answer to this load counts: not once a later one started.
    fn end(&mut self, load: u64, loaded: bool) -> bool {
        let last = load == self.loads;
        self.loading &= !last;
        if last && loaded {
            self.shown = self.picked;
        } else if last {
            self.picked = self.shown;
        }
        last
    }
}

type Load<K, P> = Box<dyn Fn(Option<Order<K>>) -> LocalBoxFuture<anyhow::Result<(gtk::Widget, P)>>>;

/// The part of a page that shows the list, and the control that has it loaded in another order.
///
/// The control owns this, so it goes with the page. `P` is what the page keeps of the list shown.
pub struct Sorted<K: 'static, P> {
    list: &'static List<K>,
    sorting: RefCell<Sorting<K>>,
    shown: RefCell<(gtk::Widget, P)>,
    place: glib::WeakRef<adw::Bin>,
    button: glib::WeakRef<gtk::MenuButton>,
    by: gio::SimpleAction,
    load: Load<K, P>,
    save: Box<dyn Fn(Option<Order<K>>)>,
    session: u64,
}

impl<K: Choice, P: Clone + 'static> Sorted<K, P> {
    /// Loads the list in the order remembered. Returns the control and the place of the list too.
    pub async fn open(list: &'static List<K>, load: Load<K, P>) -> anyhow::Result<(Rc<Self>, gtk::MenuButton, adw::Bin)> {
        Self::open_with(list, list.saved(), load, Box::new(|order| list.save(order))).await
    }

    async fn open_with(
        list: &'static List<K>,
        order: Option<Order<K>>,
        load: Load<K, P>,
        save: Box<dyn Fn(Option<Order<K>>)>,
    ) -> anyhow::Result<(Rc<Self>, gtk::MenuButton, adw::Bin)> {
        let session = secrets::session_generation();
        let shown = load(order).await?;
        let place = adw::Bin::builder().child(&shown.0).vexpand(true).build();
        let button = gtk::MenuButton::new().class("flat").valign(gtk::Align::Center);
        let menu = gio::Menu::new();
        for choice in list.choices() {
            let item = gio::MenuItem::new(Some(&choice.map_or_else(own_order, Choice::label)), None);
            item.set_action_and_target_value(Some("sort.by"), Some(&field(choice).to_variant()));
            menu.append_item(&item);
        }
        button.set_menu_model(Some(&menu));
        let by = gio::SimpleAction::new_stateful("by", Some(glib::VariantTy::STRING), &"".to_variant());
        let group = gio::SimpleActionGroup::new();
        group.add_action(&by);
        button.insert_action_group("sort", Some(&group));
        let this = Rc::new(Sorted {
            list,
            sorting: RefCell::new(Sorting::new(order)),
            shown: RefCell::new(shown),
            place: place.downgrade(),
            button: button.downgrade(),
            by,
            load,
            save,
            session,
        });
        let weak = Rc::downgrade(&this);
        this.by.connect_activate(move |_, target| {
            let Some(this) = weak.upgrade() else { return };
            let picked = target.and_then(glib::Variant::str).unwrap_or_default();
            if let Some(choice) = this.list.choices().find(|choice| field(*choice) == picked) {
                this.pick(choice);
            }
        });
        let owned = Rc::clone(&this);
        button.connect_destroy(move |_| {
            let _ = &owned;
        });
        this.show_order();
        Ok((this, button, place))
    }

    pub fn order(&self) -> Option<Order<K>> {
        self.sorting.borrow().shown
    }

    /// Whether the list shows in its default order, and is not loading.
    pub fn is_default(&self) -> bool {
        let sorting = self.sorting.borrow();
        !sorting.loading && sorting.shown == self.list.default
    }

    pub fn shown(&self) -> P {
        self.shown.borrow().1.clone()
    }

    fn pick(self: &Rc<Self>, choice: Option<K>) {
        let another = self.sorting.borrow_mut().pick(choice);
        if another {
            self.reload();
        }
    }

    /// Loads the list again, from its first page.
    pub fn reload(self: &Rc<Self>) {
        let load = self.sorting.borrow_mut().start();
        self.show_order();
        if let Some(place) = self.place.upgrade() {
            place.set_child(Some(&clamp(50, &adw::Spinner::new())));
        }
        let picked = self.sorting.borrow().picked;
        let loading = (self.load)(picked);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = loading.await;
            if let Some(this) = weak.upgrade() {
                this.loaded(load, result);
            }
        });
    }

    fn loaded(&self, load: u64, result: anyhow::Result<(gtk::Widget, P)>) {
        if secrets::session_generation() != self.session || !self.sorting.borrow_mut().end(load, result.is_ok()) {
            return;
        }
        match result {
            Ok(shown) => {
                self.shown.replace(shown);
                (self.save)(self.order());
            }
            Err(e) => {
                log::error!("loading a list in another order failed error={e:#}");
                toast(&e.to_string());
                self.show_order();
            }
        }
        if let Some(place) = self.place.upgrade() {
            place.set_child(Some(&self.shown.borrow().0));
        }
    }

    fn show_order(&self) {
        let order = self.sorting.borrow().picked;
        self.by.set_state(&field(order.map(|order| order.by)).to_variant());
        let Some(button) = self.button.upgrade() else { return };
        let label = order.map_or_else(own_order, |order| order.by.label());
        let (icon, tooltip) = match order.map(|order| order.direction) {
            None => ("view-list-symbolic", tr("Sort")),
            Some(SortDirection::Ascending) => ("view-sort-ascending-symbolic", trf("Sorted by %s, ascending", &[&label])),
            Some(SortDirection::Descending) => ("view-sort-descending-symbolic", trf("Sorted by %s, descending", &[&label])),
        };
        button.set_child(Some(&adw::ButtonContent::builder().icon_name(icon).label(&label).build()));
        button.set_tooltip_text(Some(&tooltip));
    }
}

fn own_order() -> String {
    tr("Playlist Order")
}

fn field<K: Choice>(choice: Option<K>) -> &'static str {
    choice.map_or_default(SortKey::field)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::tracklist::run_gtk_test;
    use std::cell::Cell;
    use std::collections::VecDeque;

    const fn order<K>(by: K, direction: SortDirection) -> Order<K> {
        Order { by, direction }
    }

    const ASC: SortDirection = SortDirection::Ascending;
    const DESC: SortDirection = SortDirection::Descending;

    #[test]
    fn a_field_picked_again_turns_round() {
        let title = next(Some(order(TrackSort::AddedAt, DESC)), Some(TrackSort::Title));
        assert_eq!(title, Some(order(TrackSort::Title, ASC)));
        let reversed = next(title, Some(TrackSort::Title));
        assert_eq!(reversed, Some(order(TrackSort::Title, DESC)));
        assert_eq!(next(reversed, Some(TrackSort::Title)), title);
        assert_eq!(next(reversed, Some(TrackSort::Artist)), Some(order(TrackSort::Artist, ASC)), "another field starts over");
        assert_eq!(next(title, Some(TrackSort::AddedAt)), Some(order(TrackSort::AddedAt, DESC)));
        assert_eq!(next(None, Some(AlbumSort::ReleaseDate)), Some(order(AlbumSort::ReleaseDate, DESC)));
        assert_eq!(next(None, Some(PlaylistSort::LastModifiedAt)), Some(order(PlaylistSort::LastModifiedAt, DESC)));
        assert_eq!(next(title, None), None, "the playlist's own order has no direction");
    }

    #[test]
    fn an_order_is_remembered_by_the_collections_only() {
        for &by in TrackSort::ALL {
            for direction in [ASC, DESC] {
                let order = Order { by, direction };
                assert_eq!(TRACKS.parse(&order.to_string()), Some(order));
            }
        }
        assert_eq!(ALBUMS.parse("-releaseDate"), Some(order(AlbumSort::ReleaseDate, DESC)));
        for unknown in ["", "-", "duration"] {
            assert_eq!(ARTISTS.parse(unknown), Some(order(ArtistSort::AddedAt, DESC)), "{unknown:?}");
        }
        assert_eq!(PLAYLISTS.parse(""), Some(Order::default()));
        assert_eq!(PLAYLIST_TRACKS.setting, None);
        assert_eq!(PLAYLIST_TRACKS.saved(), None);
    }

    #[test]
    fn only_a_playlist_has_an_own_order() {
        assert_eq!(PLAYLIST_TRACKS.choices().next(), Some(None));
        assert!(TRACKS.choices().all(|choice| choice.is_some()));
        assert_eq!(TRACKS.choices().count(), 5);
    }

    type Shown = (gtk::Widget, &'static str);
    type Asked = (Option<Order<TrackSort>>, async_channel::Sender<anyhow::Result<Shown>>);

    /// A list whose loads are answered by hand.
    struct Page {
        sorted: Rc<Sorted<TrackSort, &'static str>>,
        button: gtk::MenuButton,
        place: adw::Bin,
        asked: Rc<RefCell<VecDeque<Asked>>>,
        saved: Rc<RefCell<Vec<Option<Order<TrackSort>>>>>,
    }

    fn settle() {
        let ctx = glib::MainContext::default();
        while ctx.iteration(false) {}
    }

    fn answer(text: &'static str) -> Shown {
        (gtk::Label::new(Some(text)).upcast(), text)
    }

    impl Page {
        fn open() -> Self {
            let requests = Rc::new(RefCell::new(VecDeque::new()));
            let saved = Rc::new(RefCell::new(Vec::new()));
            let (asks, remember, first) = (Rc::clone(&requests), Rc::clone(&saved), Cell::new(true));
            let load: Load<TrackSort, &'static str> = Box::new(move |order| {
                let (send, recv) = async_channel::bounded(1);
                if first.replace(false) {
                    send.try_send(Ok(answer("first"))).expect("room");
                }
                asks.borrow_mut().push_back((order, send));
                Box::pin(async move { recv.recv().await.expect("an answer") })
            });
            let opening = Sorted::open_with(&PLAYLIST_TRACKS, None, load, Box::new(move |order| remember.borrow_mut().push(order)));
            let (sorted, button, place) = glib::MainContext::default().block_on(opening).expect("opens");
            requests.borrow_mut().clear();
            Page { sorted, button, place, asked: requests, saved }
        }

        fn pick(&self, field: &str) {
            WidgetExt::activate_action(&self.button, "sort.by", Some(&field.to_variant())).expect("the menu's action");
        }

        fn answer(&self, load: usize, result: anyhow::Result<Shown>) {
            self.asked.borrow()[load].1.try_send(result).expect("room");
            settle();
        }

        fn text(&self) -> Option<String> {
            Some(self.place.child()?.downcast::<gtk::Label>().ok()?.label().into())
        }
    }

    #[test]
    fn a_late_answer_of_an_old_order_is_dropped() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            let page = Page::open();
            assert!(page.sorted.is_default());
            page.pick("title");
            page.pick("title");
            let title = |direction| Some(order(TrackSort::Title, direction));
            assert_eq!(page.asked.borrow().iter().map(|(order, _)| *order).collect::<Vec<_>>(), [title(ASC), title(DESC)]);
            assert_eq!(page.text(), None, "the old rows are gone while the new ones load");
            assert!(!page.sorted.is_default(), "songs cannot be moved while another order loads");

            page.answer(1, Ok(answer("descending")));
            page.answer(0, Ok(answer("ascending")));
            assert_eq!(page.text().as_deref(), Some("descending"));
            assert_eq!((page.sorted.shown(), page.sorted.order()), ("descending", title(DESC)));
            assert_eq!(*page.saved.borrow(), [title(DESC)]);
            assert!(!page.sorted.is_default());

            page.pick("");
            page.answer(2, Ok(answer("own")));
            assert!(page.sorted.is_default());
            page.pick("");
            assert_eq!(page.asked.borrow().len(), 3, "the own order picked again changes nothing");
        });
    }

    #[test]
    fn the_default_order_picked_again_counts_only_once_it_is_loaded() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            let page = Page::open();
            page.pick("title");
            page.pick("");
            assert!(!page.sorted.is_default(), "songs cannot be moved while the list loads");
            page.answer(0, Ok(answer("title")));
            assert!(!page.sorted.is_default());
            page.answer(1, Ok(answer("own")));
            assert!(page.sorted.is_default());
        });
    }

    #[test]
    fn an_order_that_does_not_load_gives_the_old_one_back() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            let page = Page::open();
            page.pick("title");
            page.answer(0, Err(anyhow::anyhow!("offline")));
            assert_eq!(page.text().as_deref(), Some("first"));
            assert!(page.sorted.is_default());
            assert!(page.saved.borrow().is_empty());
            page.pick("title");
            assert_eq!(page.asked.borrow()[1].0, Some(order(TrackSort::Title, ASC)), "a failed order does not turn round");
        });
    }

    #[test]
    fn an_answer_for_a_past_account_is_dropped() {
        run_gtk_test(|| {
            let _session = secrets::session_for_test();
            let page = Page::open();
            page.pick("title");
            secrets::bump_session_for_test();
            page.answer(0, Ok(answer("the last account's")));
            assert_eq!(page.text(), None);
            assert_eq!(page.sorted.shown(), "first");
            assert!(page.saved.borrow().is_empty());
        });
    }
}
