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
    /// The setting that remembers its order on this device.
    setting: &'static str,
    /// `None` is the order the user arranges.
    default: Option<Order<K>>,
}

const fn newest<K: Copy>(by: K) -> Option<Order<K>> {
    Some(Order { by, direction: SortDirection::Descending })
}

pub static TRACKS: List<TrackSort> = List { setting: "sort-tracks", default: newest(TrackSort::AddedAt) };
pub static ALBUMS: List<AlbumSort> = List { setting: "sort-albums", default: newest(AlbumSort::AddedAt) };
pub static ARTISTS: List<ArtistSort> = List { setting: "sort-artists", default: newest(ArtistSort::AddedAt) };
pub static PLAYLISTS: List<PlaylistSort> = List { setting: "sort-playlists", default: newest(PlaylistSort::AddedAt) };
pub static PLAYLIST_TRACKS: List<TrackSort> = List { setting: "sort-playlist-tracks", default: None };

impl<K: Choice> List<K> {
    pub fn saved(&self) -> Option<Order<K>> {
        self.parse(&settings::sort_order(self.setting))
    }

    fn save(&self, order: Option<Order<K>>) {
        settings::set_sort_order(self.setting, &text(order));
    }

    fn parse(&self, saved: &str) -> Option<Order<K>> {
        let mut orders = K::ALL.iter().flat_map(|&by| [SortDirection::Ascending, SortDirection::Descending].map(|direction| Order { by, direction }));
        orders.find(|order| order.to_string() == saved).or(self.default)
    }

    fn choices(&self) -> impl Iterator<Item = Option<K>> {
        self.default.is_none().then_some(None).into_iter().chain(K::ALL.iter().copied().map(Some))
    }
}

fn text<K: Choice>(order: Option<Order<K>>) -> String {
    order.map(|order| order.to_string()).unwrap_or_default()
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

/// The order a list shows and the one picked last. They differ while the list loads.
struct Sorting<K> {
    shown: Option<Order<K>>,
    picked: Option<Order<K>>,
    loads: u64,
}

impl<K: Choice> Sorting<K> {
    fn new(order: Option<Order<K>>) -> Self {
        Sorting { shown: order, picked: order, loads: 0 }
    }

    /// Whether `choice` asks for another order.
    fn pick(&mut self, choice: Option<K>) -> bool {
        let order = next(self.picked, choice);
        std::mem::replace(&mut self.picked, order) != order
    }

    fn start(&mut self) -> u64 {
        self.loads += 1;
        self.loads
    }

    /// Whether the answer to this load counts: not once a later one started.
    fn end(&mut self, load: u64, loaded: bool) -> bool {
        let last = load == self.loads;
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
    /// Loads the list in `order`. Returns the control and the place of the list too.
    pub async fn open(list: &'static List<K>, order: Option<Order<K>>, load: Load<K, P>) -> anyhow::Result<(Rc<Self>, gtk::MenuButton, adw::Bin)> {
        Self::open_with(list, order, load, Box::new(|order| list.save(order))).await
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

    /// Whether the list shows in its default order, and no other is loading.
    pub fn is_default(&self) -> bool {
        let sorting = self.sorting.borrow();
        sorting.shown == self.list.default && sorting.picked == self.list.default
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
    choice.map(SortKey::field).unwrap_or_default()
}
