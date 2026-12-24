//! Port of `components/tracklist_header`.
use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, pango};

use crate::i18n::{tr, trn};
use crate::model::{format_duration, Album, Artist, PlaybackSource, Playlist};
use crate::signals::State;
use crate::state;
use crate::ui::components::add_to_playlist::{self, Access};
use crate::ui::components::fade::{Edges, Fade};
use crate::ui::components::playlist_edit::{self, Change};
use crate::ui::dsl::{W, add_css, on_signal, on_state, spacing, hstack, label, vstack};
use crate::{global_signal, imgutil, player};

global_signal!(fn controls_available() -> State<bool> = {
    
    State::new(false)
});

/// Mirrors `!PlaybackState.Loading` (the Go `init()` subscription).
pub fn init() {
    player::playback_state_changed().on(|ps| {
        controls_available().set(!ps.loading);
        crate::signals::CONTINUE
    });
}

fn controls(play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Box {
    let play_button = gtk::Button::new().class("pill").class("suggested-action");
    play_button.set_child(Some(&adw::ButtonContent::builder().icon_name("play-symbolic").label(tr("Play")).can_shrink(true).build()));
    on_state(controls_available(), &play_button, |button, available| button.set_sensitive(*available));
    play_button.connect_clicked(move |_| play());
    let shuffle_button = gtk::Button::from_icon_name("playlist-shuffle-symbolic").tooltip(&tr("Shuffle")).class("circular").valign(gtk::Align::Center);
    on_state(controls_available(), &shuffle_button, |button, available| button.set_sensitive(*available));
    shuffle_button.connect_clicked(move |_| shuffle());
    spacing(hstack(&[play_button.upcast_ref(), shuffle_button.upcast_ref()]), 8).valign(gtk::Align::Center)
}

/// Side of the cover, and of the file to ask for: sharp on a 2x screen.
const COVER: i32 = 176;
const COVER_FILE: i32 = 320;

fn cover_widget(cover: crate::model::Cover) -> gtk::AspectFrame {
    let img = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
    img.set_pixel_size(COVER);
    img.connect_realize(move |i| {
        let w = i.downgrade();
        super::render_cover(cover.clone(), move |p| {
            if let Some(i) = w.upgrade() {
                i.set_paintable(Some(&p));
            }
        });
    });
    let f = gtk::AspectFrame::new(0.5, 0.5, 1.0, true);
    f.set_child(Some(&img));
    f.corner_radius(12).overflow_hidden().class("cover")
}

fn secondary(url: String, popover: &gtk::PopoverMenu, buttons: Vec<gtk::Widget>) -> gtk::Box {
    let share = gtk::Button::from_icon_name("share-alt-symbolic").tooltip(&tr("Copy URL")).class("flat").class("circular");
    share.connect_clicked(move |_| {
        if let Some(d) = gdk::Display::default() {
            d.clipboard().set_text(&url);
        }
        player::toasts().notify(&tr("Copied URL to clipboard"));
    });
    let more = gtk::MenuButton::new().tooltip(&tr("More…")).class("flat").class("circular");
    more.set_popover(Some(popover));
    more.set_icon_name("view-more-symbolic");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    for button in buttons {
        row.append(&button);
    }
    row.append(&share);
    row.append(&more);
    row.valign(gtk::Align::Center)
}

fn desc_label(description: &str) -> gtk::Label {
    let description = description.trim();
    let details = label(description).class("dimmed").visible(!description.is_empty()).mtop(4);
    details.set_wrap(true);
    details.set_wrap_mode(pango::WrapMode::WordChar);
    details.set_lines(3);
    details.set_ellipsize(pango::EllipsizeMode::End);
    details
}

fn title_label(title: &str) -> gtk::Label {
    let title = label(title).class("title-1");
    title.set_wrap(true);
    title.set_wrap_mode(pango::WrapMode::WordChar);
    title.set_lines(2);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title
}

fn template(cover: crate::model::Cover, title: &gtk::Label, subtitle: &str, description: &str, controls: &gtk::Box, secondary: &gtk::Box) -> gtk::Widget {
    let actions = adw::WrapBox::builder().wrap_policy(adw::WrapPolicy::Natural).child_spacing(12).line_spacing(8).build();
    actions.append(controls);
    actions.append(secondary);
    add_css(include_str!("headers.css"));
    title.set_xalign(0.0);
    let subtitle = label(subtitle).class("heading").class("dimmed").visible(!subtitle.is_empty()).mtop(4);
    subtitle.set_ellipsize(pango::EllipsizeMode::End);
    subtitle.set_xalign(0.0);
    let details = vstack(&[
        title.upcast_ref(),
        subtitle.upcast_ref(),
        desc_label(description).halign(gtk::Align::Start).upcast_ref(),
        actions.mtop(16).upcast_ref(),
    ])
    .valign(gtk::Align::Center)
    .hexp(true);
    let header = adw::WrapBox::builder().wrap_policy(adw::WrapPolicy::Minimum).child_spacing(24).line_spacing(16).align(0.5).build();
    super::cover_tint::tint_page(&header, cover.clone());
    header.append(&cover_widget(cover).valign(gtk::Align::Center));
    header.append(&details);
    header.mtop(12).class("tracklist_header").upcast()
}

fn queue_model(label: &str, target: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    let next = gio::MenuItem::new(Some(&tr("Play Next")), Some("win.player.play-next"));
    next.set_action_and_target_value(Some("win.player.play-next"), Some(&target.to_variant()));
    menu.append_item(&next);
    let item = gio::MenuItem::new(Some(label), Some("win.player.queue"));
    item.set_action_and_target_value(Some("win.player.queue"), Some(&target.to_variant()));
    menu.append_item(&item);
    menu
}

fn queue_menu(label: &str, target: &str) -> gtk::PopoverMenu {
    gtk::PopoverMenu::from_model(Some(&queue_model(label, target)))
}

/// What the menu of a playlist has besides the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditItem {
    Details,
    Reorder,
    Collaborators,
    Delete,
}

fn edit_items(is_mix: bool, access: Option<Access>) -> &'static [EditItem] {
    match access {
        Some(Access::Owned) if !is_mix => &[EditItem::Details, EditItem::Reorder, EditItem::Collaborators, EditItem::Delete],
        Some(Access::Joined) if !is_mix => &[EditItem::Reorder, EditItem::Collaborators],
        _ => &[],
    }
}

impl EditItem {
    fn label(self) -> String {
        match self {
            EditItem::Details => tr("Edit Details…"),
            EditItem::Reorder => tr("Reorder Tracks"),
            EditItem::Collaborators => tr("Collaborators…"),
            EditItem::Delete => tr("Delete Playlist…"),
        }
    }

    fn action(self) -> &'static str {
        match self {
            EditItem::Details => "details",
            EditItem::Reorder => "reorder",
            EditItem::Collaborators => "collaborators",
            EditItem::Delete => "delete",
        }
    }
}

/// Adds what the user may do to a playlist to its menu, once their playlists show what that is.
fn add_edit_items(model: &gio::Menu, popover: &gtk::PopoverMenu, playlist: &Rc<RefCell<Playlist>>, reorder: impl Fn() + 'static, can_reorder: impl Fn() -> bool + 'static) {
    let group = gio::SimpleActionGroup::new();
    let can_reorder = Rc::new(can_reorder);
    let reorder = Rc::new(reorder);
    for item in [EditItem::Details, EditItem::Reorder, EditItem::Collaborators, EditItem::Delete] {
        let action = gio::SimpleAction::new(item.action(), None);
        let (playlist, reorder) = (Rc::clone(playlist), Rc::clone(&reorder));
        action.connect_activate(move |_, _| {
            let Some(window) = crate::ui::window::window() else { return };
            let playlist = playlist.borrow().clone();
            match item {
                EditItem::Details => playlist_edit::present_edit(&window, &playlist),
                EditItem::Reorder => reorder(),
                EditItem::Collaborators => super::collaborators::present(&window, &playlist),
                EditItem::Delete => playlist_edit::present_delete(&window, &playlist),
            }
        });
        group.add_action(&action);
        if item == EditItem::Reorder {
            let can_reorder = Rc::clone(&can_reorder);
            popover.connect_map(move |_| action.set_enabled(can_reorder()));
        }
    }
    popover.insert_action_group("playlist", Some(&group));
    let (edit, delete) = (gio::Menu::new(), gio::Menu::new());
    model.append_section(None, &edit);
    model.append_section(None, &delete);
    let (edit, delete) = (edit.downgrade(), delete.downgrade());
    let (id, is_mix) = (playlist.borrow().info.id.clone(), playlist.borrow().info.is_mix());
    add_to_playlist::with_access(&id, move |access| {
        let (Some(edit), Some(delete)) = (edit.upgrade(), delete.upgrade()) else { return };
        for item in edit_items(is_mix, access) {
            let section = if *item == EditItem::Delete { &delete } else { &edit };
            section.append(Some(&item.label()), Some(&format!("playlist.{}", item.action())));
        }
    });
}

/// Right-clicking `header` opens its More menu.
fn open_on_right_click(header: &gtk::Widget, popover: &gtk::PopoverMenu) {
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_SECONDARY);
    let popover = popover.downgrade();
    click.connect_pressed(move |g, _, _, _| {
        if let Some(popover) = popover.upgrade() {
            g.set_state(gtk::EventSequenceState::Claimed);
            popover.popup();
        }
    });
    header.add_controller(click);
}

fn dated_credit(year: Option<String>, credit: &str) -> String {
    match year {
        Some(year) if !credit.is_empty() => format!("{year} • {credit}"),
        Some(year) => year,
        None => credit.to_owned(),
    }
}

pub fn album(a: &Album, play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Widget {
    let fav = super::favourite_button::favourite_button(&state::ALBUMS, &a.info.id).class("circular");
    let mut buttons: Vec<gtk::Widget> = Vec::new();
    if a.artists.len() > 1 {
        let menu = gio::Menu::new();
        for ar in &a.artists {
            menu.append_item(&gio::MenuItem::new(Some(ar.title()), Some(&format!("win.route.artist::{}", ar.id))));
        }
        let mb = gtk::MenuButton::new().tooltip(&tr("Navigate to Artist")).class("flat").class("circular");
        mb.set_icon_name("music-artist2-symbolic");
        mb.set_menu_model(Some(&menu));
        buttons.push(mb.upcast());
    } else if let Some(ar) = a.artists.first() {
        let b = gtk::Button::from_icon_name("music-artist2-symbolic").tooltip(&tr("Navigate to Artist")).class("flat").class("circular");
        b.set_action_name(Some("win.route.artist"));
        b.set_action_target_value(Some(&ar.id.to_variant()));
        buttons.push(b.upcast());
    }
    buttons.push(fav.upcast());
    let popover = queue_menu(&tr("Add Album to Queue"), &format!("album/{}", a.info.id));
    let release = a.info.released_at.map(|date| date.format("%Y").to_string());
    let artists = crate::model::artist_names(&a.artists).join(", ");
    let desc = trn("%d Track (%s)", "%d Tracks (%s)", a.count, &[&a.count, &format_duration(a.info.duration)]);
    template(
        a.info.cover(COVER_FILE),
        &title_label(&a.info.title),
        &dated_credit(release, &artists),
        &desc,
        &controls(play, shuffle),
        &secondary(a.info.url(), &popover, buttons),
    )
}

/// The artist's photo in the largest size TIDAL has. Their page only names the small one.
fn artist_photo(small: String) -> gtk::Widget {
    let photo = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).vexpand(true).build().class("artist-photo");
    let weak = photo.downgrade();
    glib::spawn_future_local(async move {
        let texture = match imgutil::fetch(&small.replace("/160x160.jpg", "/750x750.jpg")).await {
            Some(texture) => Some(texture),
            None => imgutil::fetch(&small).await,
        };
        if let (Some(texture), Some(photo)) = (texture, weak.upgrade()) {
            photo.set_paintable(Some(&texture));
            photo.add_css_class("loaded");
        }
    });
    let faded = Fade::new(&photo, Edges { start: 0.65, top: 0.3, bottom: 0.6 });
    crate::ui::dsl::clamp(680, &faded).halign(gtk::Align::End).upcast()
}

/// The photo behind the name, fading into the page.
pub fn artist(a: &Artist, play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Widget {
    crate::ui::dsl::add_css(include_str!("artist_hero.css"));
    let fav = super::favourite_button::favourite_button(&state::ARTISTS, &a.info.id).class("circular");
    let popover = queue_menu(&tr("Add Top Tracks to Queue"), &format!("artist/{}", a.info.id));
    let name = title_label(a.info.title()).class("artist-name").halign(gtk::Align::Start);
    name.set_xalign(0.0);
    let fans = label(&trn("%d Fan", "%d Fans", a.follower_count, &[&a.follower_count])).class("heading").class("dimmed").halign(gtk::Align::Start);
    let about = desc_label(&a.description).halign(gtk::Align::Start);
    about.set_xalign(0.0);
    about.set_max_width_chars(72);
    let actions = adw::WrapBox::builder().child_spacing(12).line_spacing(8).build().mtop(16);
    actions.append(&controls(play, shuffle));
    actions.append(&secondary(a.info.url(), &popover, vec![fav.upcast()]));
    let details = vstack(&[name.upcast_ref(), fans.upcast_ref(), about.upcast_ref(), actions.upcast_ref()]).valign(gtk::Align::End).hmargin(50).mtop(20);
    let hero = gtk::Overlay::new().class("artist-hero").class("tracklist_header");
    let cover = a.info.cover(320);
    if cover.has_static() {
        hero.set_child(Some(&artist_photo(cover.static_.clone())));
    }
    hero.add_overlay(&details);
    hero.set_measure_overlay(&details, true);
    super::cover_tint::tint_page(&hero, cover);
    hero.upcast()
}

pub fn collection(src: &PlaybackSource, sort: &gtk::MenuButton, play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Widget {
    let popover = queue_menu(&tr("Add My Tracks to Queue"), "my_collection/tracks");
    template(src.cover(COVER_FILE), &title_label(&src.title()), &tr("My Collection"), "", &controls(play, shuffle), &secondary(src.url(), &popover, vec![sort.clone().upcast()]))
}

pub fn playlist(
    p: &Playlist,
    sort: &gtk::MenuButton,
    play: impl Fn() + 'static,
    shuffle: impl Fn() + 'static,
    reorder: impl Fn() + 'static,
    can_reorder: impl Fn() -> bool + 'static,
) -> gtk::Widget {
    let cache = if p.info.is_mix() { &state::MIXES } else { &state::PLAYLISTS };
    let fav = super::favourite_button::favourite_button(cache, &p.info.id).class("circular");
    let release = p.info.created_at.map(|date| date.format("%Y").to_string());
    let creator = p.creator.as_ref().map_or("TIDAL", |creator| creator.title().trim());
    let desc = if p.info.is_mix() {
        tr("Personal Mix")
    } else {
        trn("%d Track (%s)", "%d Tracks (%s)", p.count, &[&p.count, &format_duration(p.info.duration)])
    };
    let title = title_label(&p.info.title);
    let shown = Rc::new(RefCell::new(p.clone()));
    let s = Rc::clone(&shown);
    on_signal(playlist_edit::changes(), &title, move |title, change| {
        let info = &mut s.borrow_mut().info;
        if let Change::Edited { id, name, description } = change
            && *id == info.id
        {
            title.set_label(name);
            info.title.clone_from(name);
            if let Some(description) = description {
                info.description.clone_from(description);
            }
        }
    });
    let model = queue_model(&tr("Add Playlist to Queue"), &format!("playlist/{}", p.info.id));
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    add_edit_items(&model, &popover, &shown, reorder, can_reorder);
    let mut buttons: Vec<gtk::Widget> = vec![fav.upcast()];
    if !p.info.is_mix() {
        buttons.insert(0, sort.clone().upcast());
    }
    let header = template(
        p.info.cover(COVER_FILE),
        &title,
        &dated_credit(release, creator),
        &desc,
        &controls(play, shuffle),
        &secondary(p.info.url(), &popover, buttons),
    );
    open_on_right_click(&header, &popover);
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_may_edit_or_delete_a_playlist() {
        assert_eq!(edit_items(false, Some(Access::Owned)), [EditItem::Details, EditItem::Reorder, EditItem::Collaborators, EditItem::Delete]);
        assert_eq!(edit_items(false, Some(Access::Joined)), [EditItem::Reorder, EditItem::Collaborators]);
        assert_eq!(edit_items(false, None), []);
    }

    #[test]
    fn a_mix_is_never_edited() {
        for access in [None, Some(Access::Owned), Some(Access::Joined)] {
            assert_eq!(edit_items(true, access), []);
        }
    }
}
