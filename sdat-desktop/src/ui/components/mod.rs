//! Port of `internal/ui/components`.

pub mod add_to_playlist;
pub mod collaborators;
pub mod cover_tint;
pub mod fade;
pub mod favourite_button;
pub mod horizontal_list;
pub mod join_playlist;
pub mod library_transfer;
pub mod linking;
pub mod media_card;
pub mod media_viewer;
pub mod offline;
pub mod playlist_edit;
pub mod reorder;
pub mod shortcut_list;
pub mod sidebar;
pub mod sort_menu;
pub mod spotify_import;
pub mod tracklist;
pub mod tracklist_header;

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio};

use crate::api::legacy::{self, item_type, ItemData};
use crate::i18n::tr;
use crate::model::{self, Cover};
use crate::ui::dsl::{W, label, spacing, hstack, clamp, on_signal, spacer, vstack};
use crate::{imgutil, router};

pub use horizontal_list::HorizontalList;
pub use tracklist::{Col, TrackList};

/// Cancels an in-flight cover render.
#[derive(Clone, Default)]
pub struct CancelToken(Rc<Cell<bool>>);
impl CancelToken {
    pub fn cancel(&self) {
        self.0.set(true);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.get()
    }
}

/// Port of `RenderCover`: sets the static cover, then the animated one once prepared.
pub fn render_cover(cover: Cover, target: impl Fn(gdk::Paintable) + 'static) -> CancelToken {
    let token = CancelToken::default();
    if !cover.has_static() && !cover.has_animated() {
        target(imgutil::missing_album());
        return token;
    }
    let t = token.clone();
    glib::spawn_future_local(async move {
        if cover.has_static() {
            match imgutil::fetch_cropped(&cover.static_).await {
                Some(tex) if !t.is_cancelled() => target(tex.upcast()),
                Some(_) | None => return,
            }
        }
        if !cover.has_animated() || t.is_cancelled() {
            return;
        }
        let media_file = match imgutil::cached_video_file(&cover.animated) {
            Some(path) => gio::File::for_path(&path),
            None => {
                // Stream progressively on the first view while warming the disk cache for future views.
                let url = cover.animated.clone();
                glib::spawn_future_local(async move {
                    let _ = imgutil::fetch_video_file(&url).await;
                });
                gio::File::for_uri(&cover.animated)
            }
        };
        let media = gtk::MediaFile::for_file(&media_file);
        media.set_loop(true);
        media.set_muted(true);
        // Keep the media alive until it is prepared or fails. Dropping it while
        // GTK's GStreamer backend is still loading finalizes the GstPlay while
        // its worker thread still posts to it (SIGSEGV in api_bus_post_message).
        let keep: Rc<std::cell::RefCell<Option<gtk::MediaFile>>> = Rc::new(std::cell::RefCell::new(Some(media.clone())));
        let handlers: Rc<std::cell::RefCell<Vec<glib::SignalHandlerId>>> = Rc::default();
        let settle = {
            let (keep, handlers) = (Rc::clone(&keep), Rc::clone(&handlers));
            move |m: &gtk::MediaFile| {
                for id in handlers.borrow_mut().drain(..) {
                    m.disconnect(id);
                }
                // Release on idle, outside the signal emission.
                if let Some(m) = keep.borrow_mut().take() {
                    glib::idle_add_local_once(move || drop(m));
                }
            }
        };
        let s2 = settle.clone();
        let prepared = media.connect_prepared_notify(move |m| {
            s2(m);
            if !t.is_cancelled() {
                target(m.clone().upcast());
            }
        });
        let failed = media.connect_error_notify(move |m| {
            log::debug!("animated cover failed to load error={:?}", m.error());
            settle(m);
        });
        handlers.borrow_mut().extend([prepared, failed]);
        media.play();
    });
    token
}

/// A rounded square cover of `size` pixels that shows the placeholder until the artwork is rendered.
pub fn cover_frame(mut cover: Cover, size: i32, radius: i32) -> gtk::AspectFrame {
    if size <= 64 {
        cover.animated.clear();
    }
    let img = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
    img.set_pixel_size(size);
    img.connect_realize(move |i| {
        let w = i.downgrade();
        render_cover(cover.clone(), move |p| {
            if let Some(i) = w.upgrade() {
                i.set_paintable(Some(&p));
            }
        });
    });
    let frame = gtk::AspectFrame::new(0.5, 0.5, 1.0, true);
    frame.set_child(Some(&img));
    frame.corner_radius(radius).overflow_hidden().valign(gtk::Align::Center)
}

pub fn auth_required(description: &str) -> adw::StatusPage {
    let btn = gtk::Button::with_label(&tr("Sign In…")).class("pill").class("suggested-action").halign(gtk::Align::Center);
    btn.set_action_name(Some("win.sign-in"));
    adw::StatusPage::builder()
        .icon_name("avatar-default-symbolic")
        .title(tr("Authentication Required"))
        .description(description)
        .child(&btn)
        .build()
}

pub fn main_content(body: &impl IsA<gtk::Widget>) -> gtk::Widget {
    adw::Clamp::builder()
        .orientation(gtk::Orientation::Horizontal)
        .maximum_size(2000)
        .tightening_threshold(2000)
        .child(body)
        .build()
        .upcast()
}

pub fn main_content_scrollable(body: &impl IsA<gtk::Widget>) -> gtk::Widget {
    adw::ClampScrollable::builder()
        .orientation(gtk::Orientation::Horizontal)
        .maximum_size(2000)
        .tightening_threshold(2000)
        .child(body)
        .build()
        .upcast()
}

pub fn squircle_picture(p: gtk::Picture) -> gtk::Picture {
    p.background("alpha(var(--view-fg-color), 0.1)").overflow_hidden().corner_radius(10)
}

// ---------------------------------------------------------------- route button

/// Port of `RouteButton`: a header button that is "raised" while its route is active.
pub struct RouteButton {
    pub button: gtk::Button,
    image: gtk::Image,
    title: gtk::Label,
}

impl RouteButton {
    pub fn new(path: &'static str, root: bool) -> Self {
        let image = gtk::Image::from_icon_name("image-missing-symbolic");
        let title = label("").visible(false).pstart(7).pend(7);
        let content = spacing(hstack(&[clamp(16, &image).upcast_ref(), title.upcast_ref()]), 7).hmargin(9).vmargin(2);
        let button = gtk::Button::new().pstart(0).pend(0).min_height(24).class("flat");
        button.set_child(Some(&content));
        button.connect_clicked(move |_| {
            if root {
                router::clear();
            }
            router::navigate(path);
        });
        on_signal(router::navigation(), &button, move |b, ev| {
            if ev.path.starts_with(path) {
                b.remove_css_class("flat");
                b.add_css_class("raised");
            } else {
                b.remove_css_class("raised");
                b.add_css_class("flat");
            }
        });
        RouteButton { button, image, title }
    }
    pub fn title(self, t: &str) -> Self {
        self.title.set_text(t);
        self.title.set_visible(!t.is_empty());
        if t.is_empty() {
            self.title.remove_css_class("title");
        } else {
            self.title.add_css_class("title");
        }
        self
    }
    pub fn icon(self, i: &str) -> Self {
        self.image.set_icon_name(Some(i));
        self
    }
    pub fn tooltip(self, t: &str) -> Self {
        self.button.set_tooltip_text(Some(t));
        self
    }
}

// ---------------------------------------------------------------- row title

fn view_all_button(path: String) -> gtk::Button {
    let b = gtk::Button::new().min_height(10).min_width(10).hpadding(10);
    b.set_child(Some(&label(&tr("View All")).class("caption-heading")));
    b.connect_clicked(move |_| router::navigate(&path));
    b
}

pub struct RowTitle {
    pub widget: gtk::Box,
    title: gtk::Label,
    route: gtk::CenterBox,
}

impl RowTitle {
    pub fn new() -> Self {
        let title = label("").visible(false).valign(gtk::Align::Center).mstart(10).mbottom(5).class("title-2");
        let route = gtk::CenterBox::new().hexp(false).vexp(false);
        let widget = hstack(&[title.upcast_ref(), spacer().vexp(false).upcast_ref(), route.upcast_ref()]);
        RowTitle { widget, title, route }
    }
    pub fn set_title(self, t: &str) -> Self {
        if t.is_empty() {
            self.title.set_visible(false);
            return self;
        }
        self.title.set_text(t);
        self.title.set_visible(true);
        self
    }
    pub fn set_view_all_route(self, path: &str) -> Self {
        self.route.set_center_widget(Some(&view_all_button(path.to_string()).valign(gtk::Align::Center)));
        self
    }
}

impl Default for RowTitle {
    fn default() -> Self {
        Self::new()
    }
}

fn unsupported_card(type_: &str) -> gtk::Widget {
    let l = label(&format!("Unsupported\n{type_}")).padding(30).hexp(true).corner_radius(10);
    l.set_justify(gtk::Justification::Center);
    hstack(&[l.upcast_ref()]).size(192, -1).css("box:hover { background: alpha(var(--view-fg-color), 0.1); }").corner_radius(10).upcast()
}

fn unsupported_element() -> gtk::Widget {
    let l = label("Unsupported Element").background("alpha(var(--view-fg-color), 0.1)").padding(30).hexp(true).corner_radius(10);
    hstack(&[l.upcast_ref()]).hexp(true).hmargin(40).upcast()
}

/// Port of `ForPageItem` (v2 pages).
/// "Playing from" for a track list module on the current page.
fn page_list_source(title: &str) -> model::PlaybackSource {
    let route = router::current().map(|c| c.path).unwrap_or_default();
    model::PlaybackSource::List { title: title.to_string(), route }
}

/// Appends the next tracks of `view_all` to `list`; hides itself once the list is exhausted.
fn show_more_button(list: &TrackList, view_all: String) -> gtk::Button {
    const PAGE: usize = 10;
    let b = gtk::Button::with_label(&tr("Show More")).class("flat").halign(gtk::Align::Center).mtop(6);
    let shown = list.tracks().into_iter().map(|t| t.info.id);
    let pager = std::sync::Arc::new(std::sync::Mutex::new(tonearm_core::explore::ViewAllTracks::new(view_all, shown)));
    let list = list.downgrade();
    b.connect_clicked(move |b| {
        b.set_sensitive(false);
        let (pager, b, list) = (std::sync::Arc::clone(&pager), b.downgrade(), list.clone());
        glib::spawn_future_local(async move {
            let worker = std::sync::Arc::clone(&pager);
            let page = crate::api::run(move || worker.lock().unwrap_or_else(std::sync::PoisonError::into_inner).next(PAGE)).await;
            let (Some(b), Some(l)) = (b.upgrade(), list.upgrade()) else { return };
            b.set_sensitive(true);
            match page {
                Ok(tracks) => {
                    for t in tracks {
                        l.add_track(t);
                    }
                    b.set_visible(!pager.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_done());
                }
                Err(e) => {
                    crate::player::toasts().notify(&tr("Could not load more tracks"));
                    log::error!("loading more top tracks failed error={e:#}");
                }
            }
        });
    });
    b
}

pub fn for_page_item(item: &legacy::PageItem) -> gtk::Widget {
    match item.type_.as_str() {
        item_type::HORIZONTAL_LIST | item_type::HORIZONTAL_LIST_WITH_CONTEXT => {
            let mut title = item.title.clone();
            if let Some(h) = &item.header {
                title = match &h.data {
                    ItemData::Album(a) => a.title.clone(),
                    ItemData::Artist(a) => a.name.clone(),
                    ItemData::DeepLink(d) => d.title.clone(),
                    ItemData::Mix(m) => m.title_text_info.text.clone(),
                    ItemData::Playlist(p) => p.title.clone(),
                    ItemData::Track(t) => t.title.clone(),
                    ItemData::Unknown => title,
                };
            }
            let list = HorizontalList::new(&title);
            for it in &item.items {
                let w: gtk::Widget = match &it.data {
                    ItemData::Album(a) => media_card::album(&model::album_from_v2(a)).upcast(),
                    ItemData::Playlist(p) => media_card::playlist(&model::playlist_from_v2(p)).upcast(),
                    ItemData::Artist(a) => media_card::artist(&model::artist_from_v2(a)).upcast(),
                    ItemData::Mix(m) => media_card::legacy_mix(m).upcast(),
                    ItemData::Track(t) => media_card::track(&model::track_from_v2(t)).upcast(),
                    ItemData::DeepLink(d) => media_card::legacy_deeplink(d).upcast(),
                    ItemData::Unknown => unsupported_card(&it.type_),
                };
                list.append(&w);
            }
            list.set_page_margin(40);
            if item.header.is_some() {
                let l = label(&item.title).halign(gtk::Align::Start).class("dimmed").hmargin(50);
                return vstack(&[l.upcast_ref(), list.widget.upcast_ref()]).upcast();
            }
            list.widget.upcast()
        }
        item_type::TRACK_LIST => {
            let list = TrackList::new(vec![Col::cover(), Col::title_album(), Col::artists(), Col::duration(), Col::controls()]);
            for t in &item.items {
                if let ItemData::Track(t) = &t.data {
                    list.add_track(model::track_from_v2(t));
                }
            }
            let title = item.title.clone();
            list.play_all_on_click(move || page_list_source(&title));
            let row_title = RowTitle::new().set_title(&item.title);
            if item.module_id == "ARTIST_TOP_TRACKS" && !item.view_all.is_empty() {
                let more = show_more_button(&list, item.view_all.clone());
                return vstack(&[row_title.widget.upcast_ref(), list.widget(), more.upcast_ref()]).hmargin(40).upcast();
            }
            vstack(&[row_title.widget.upcast_ref(), list.widget()]).hmargin(40).upcast()
        }
        item_type::SHORTCUT_LIST => {
            let list = shortcut_list::ShortcutList::new();
            for it in &item.items {
                match &it.data {
                    ItemData::DeepLink(d) => list.append(&shortcut_list::legacy_deeplink(d)),
                    ItemData::Album(a) => list.append(&shortcut_list::legacy_album(a)),
                    ItemData::Artist(a) => list.append(&shortcut_list::legacy_artist(a)),
                    ItemData::Playlist(p) => list.append(&shortcut_list::legacy_playlist(p)),
                    ItemData::Mix(m) => list.append(&shortcut_list::legacy_mix(m)),
                    _ => list.append(&label(&format!("Unsupported: {}", it.type_)).hmargin(10)),
                }
            }
            list.widget.hmargin(50).upcast()
        }
        other => {
            log::warn!("Unsupported item type type={other}");
            unsupported_element()
        }
    }
}

/// What clicking a featured promotion does.
#[derive(Debug, PartialEq, Eq)]
enum FeaturedTarget {
    /// Activate this window action with the artifact id.
    Route(&'static str),
    /// Open the artifact id (a URL) in the browser.
    ExternalUrl,
}

/// Maps a `FEATURED_PROMOTIONS` item type to its card behaviour. Go only
/// handled PLAYLIST; ALBUM, ARTIST and EXTURL were "Unsupported" cards.
fn featured_target(type_: &str) -> Option<FeaturedTarget> {
    match type_ {
        "PLAYLIST" => Some(FeaturedTarget::Route("win.route.playlist")),
        "ALBUM" => Some(FeaturedTarget::Route("win.route.album")),
        "ARTIST" => Some(FeaturedTarget::Route("win.route.artist")),
        "EXTURL" => Some(FeaturedTarget::ExternalUrl),
        _ => None,
    }
}

/// Port of `ForModule` (v1 pages).
pub fn for_module(module: &legacy::Module) -> gtk::Widget {
    match module.type_.as_str() {
        "VIDEO_LIST" => gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast(),
        "FEATURED_PROMOTIONS" => {
            let list = HorizontalList::new(&module.title);
            for it in &module.items {
                if it.type_ == "CATEGORY_PAGES" {
                    continue;
                }
                let url = format!("{}/images/{}/550x400.jpg", crate::settings::resources_base_url(), it.image_id.replace('-', "/"));
                match featured_target(&it.type_) {
                    Some(FeaturedTarget::Route(action)) => list.append(&media_card::promo(&it.artifact_id, &it.short_header, &it.short_sub_header, &url, action)),
                    Some(FeaturedTarget::ExternalUrl) => list.append(&media_card::external_link(&it.artifact_id, &it.short_header, &it.short_sub_header, &url)),
                    None => list.append(&unsupported_card(&it.type_)),
                };
            }
            list.set_page_margin(40);
            list.widget.upcast()
        }
        "PLAYLIST_LIST" => {
            let list = HorizontalList::new(&module.title);
            for it in &module.paged_list.items {
                let fake = legacy::PlaylistItemData {
                    creator: legacy::Creator { id: it.creator.id, name: it.creator.name.clone(), ..Default::default() },
                    duration: it.duration,
                    number_of_tracks: it.number_of_tracks,
                    square_image: it.square_image.clone(),
                    title: it.title.clone(),
                    uuid: it.uuid.clone(),
                    ..Default::default()
                };
                list.append(&media_card::playlist(&model::playlist_from_v2(&fake)));
            }
            list.set_page_margin(40);
            list.widget.upcast()
        }
        "ARTIST_LIST" => {
            let list = HorizontalList::new(&module.title);
            for it in &module.paged_list.items {
                let fake = legacy::ArtistItemData { id: it.id.int, name: it.name.clone(), picture: it.picture.clone() };
                list.append(&media_card::artist(&model::artist_from_v2(&fake)));
            }
            list.set_page_margin(40);
            list.widget.upcast()
        }
        "ALBUM_LIST" => {
            let list = HorizontalList::new(&module.title);
            for it in &module.paged_list.items {
                let fake = legacy::AlbumItemData {
                    artists: it.artists.iter().map(|a| legacy::ArtistItemData { id: a.id, name: a.name.clone(), ..Default::default() }).collect(),
                    cover: it.cover.clone(),
                    id: it.id.int,
                    duration: it.duration,
                    release_date: chrono::NaiveDate::parse_from_str(&it.release_date, "%Y-%m-%d").ok(),
                    title: it.title.clone(),
                    type_: "ALBUM".into(),
                    ..Default::default()
                };
                list.append(&media_card::album(&model::album_from_v2(&fake)));
            }
            list.set_page_margin(40);
            list.widget.upcast()
        }
        "TRACK_LIST" => {
            let list = TrackList::new(vec![Col::cover(), Col::title_album(), Col::artists(), Col::duration(), Col::controls()]);
            for it in &module.paged_list.items {
                let fake = legacy::TrackItemData {
                    album: legacy::TrackItemDataAlbum { cover: it.album.cover.clone(), id: it.album.id, title: it.album.title.clone(), ..Default::default() },
                    // Page track lists carry no streaming flag; TIDAL only lists streamable tracks there.
                    allow_streaming: true,
                    artists: it.artists.iter().map(|a| legacy::ArtistItemData { id: a.id, name: a.name.clone(), ..Default::default() }).collect(),
                    duration: it.duration,
                    id: it.id.int,
                    title: it.title.clone(),
                    ..Default::default()
                };
                list.add_track(model::track_from_v2(&fake));
            }
            let title = module.title.clone();
            list.play_all_on_click(move || page_list_source(&title));
            vstack(&[RowTitle::new().set_title(&module.title).widget.upcast_ref(), list.widget()]).hmargin(40).upcast()
        }
        "PAGE_LINKS_CLOUD" | "PAGE_LINKS" => {
            let list = shortcut_list::ShortcutList::new();
            for it in &module.paged_list.items {
                let path = it.api_path.replace("pages/", "explore/");
                let b = shortcut_list::text_shortcut(&it.title, "");
                b.connect_clicked(move |_| router::navigate(&path));
                list.append(&b);
            }
            let title = if module.type_ == "PAGE_LINKS" { tr("More") } else { module.title.clone() };
            vstack(&[RowTitle::new().set_title(&title).widget.hpadding(40).upcast_ref(), list.widget.hmargin(50).upcast_ref()]).upcast()
        }
        other => {
            log::warn!("Unsupported module type type={other}");
            unsupported_element()
        }
    }
}


#[cfg(test)]
mod featured_tests {
    use super::*;

    const EXPLORE: &str = r#"{"title":"Explore","rows":[{"modules":[{"type":"FEATURED_PROMOTIONS","title":"Featured","items":[
      {"header":"TIDAL EXCLUSIVE","shortHeader":"Phoebe Bridgers","shortSubHeader":"Live EP","imageId":"fd953554-344a-46cf","type":"ALBUM","artifactId":"574136505","text":"","featured":false},
      {"header":"TIDAL MAGAZINE","shortHeader":"Story","shortSubHeader":"Behind the EP","imageId":"4e7e-d775","type":"EXTURL","artifactId":"https://tidal.com/magazine/article/x/1-99441","text":"","featured":false},
      {"header":"LISTEN","shortHeader":"Halloween","shortSubHeader":"Spooky","imageId":"ad38","type":"CATEGORY_PAGES","artifactId":"pages/m_halloween","text":"","featured":false},
      {"header":"FOR PURCHASE","shortHeader":"John Legend","shortSubHeader":"Vinyl","imageId":"95b9","type":"ARTIST","artifactId":"490","text":"","featured":false},
      {"header":"NEW SINGLE","shortHeader":"Cosita","shortSubHeader":"New Arrivals","imageId":"5a92","type":"PLAYLIST","artifactId":"1b418bb8-90a7","text":null,"featured":false}]}]}]}"#;

    #[test]
    fn featured_items_parse_and_map_to_cards() {
        let page: legacy::Page = crate::api::openapi::from_slice_lenient(EXPLORE.as_bytes()).unwrap();
        let items = &page.rows[0].modules[0].items;
        let targets: Vec<_> = items.iter().map(|i| featured_target(&i.type_)).collect();
        assert_eq!(
            targets,
            vec![
                Some(FeaturedTarget::Route("win.route.album")),
                Some(FeaturedTarget::ExternalUrl),
                None,
                Some(FeaturedTarget::Route("win.route.artist")),
                Some(FeaturedTarget::Route("win.route.playlist")),
            ]
        );
        assert_eq!(items[1].artifact_id, "https://tidal.com/magazine/article/x/1-99441");
        assert_eq!(items[3].short_header, "John Legend");
    }
}
