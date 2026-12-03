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
use crate::ui::components::playlist_edit::{self, Change};
use crate::ui::dsl::{W, on_signal, on_state, spacing, hstack, label, vstack};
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
    let s = gtk::Button::from_icon_name("playlist-shuffle-symbolic").tooltip(&tr("Shuffle Album")).class("pill");
    on_state(controls_available(), &s, |b, v| b.set_sensitive(*v));
    s.connect_clicked(move |_| shuffle());
    let p = gtk::Button::from_icon_name("play-symbolic").tooltip(&tr("Play Album")).class("pill").class("suggested-action");
    on_state(controls_available(), &p, |b, v| b.set_sensitive(*v));
    p.connect_clicked(move |_| play());
    spacing(hstack(&[s.upcast_ref(), p.upcast_ref()]), 12).halign(gtk::Align::End).hexp(true)
}

fn cover_widget(cover: crate::model::Cover) -> gtk::AspectFrame {
    let img = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
    img.set_pixel_size(146);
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
    f.corner_radius(10).overflow_hidden().class("cover")
}

fn secondary(url: String, popover: &gtk::PopoverMenu, mut buttons: Vec<gtk::Widget>) -> gtk::Box {
    let share = gtk::Button::from_icon_name("share-alt-symbolic").tooltip(&tr("Copy URL")).class("flat");
    share.connect_clicked(move |_| {
        if let Some(d) = gdk::Display::default() {
            d.clipboard().set_text(&url);
        }
        player::toasts().notify(&tr("Copied URL to clipboard"));
    });
    let more = gtk::MenuButton::new().tooltip(&tr("More…")).class("flat").class("circular");
    more.set_popover(Some(popover));
    more.set_icon_name("view-more-symbolic");
    buttons.push(share.upcast());
    buttons.push(more.upcast());
    let refs: Vec<&gtk::Widget> = buttons.iter().collect();
    spacing(hstack(&refs), 12).halign(gtk::Align::End).hexp(true).valign(gtk::Align::Center)
}

fn slot(name: &str) -> gtk::Widget {
    adw::LayoutSlot::new(name).upcast()
}

fn desc_label(description: &str) -> gtk::Label {
    let l = label(description).class("dimmed").hexp(true);
    l.set_wrap(true);
    l.set_lines(3);
    l.set_ellipsize(pango::EllipsizeMode::End);
    l
}

fn layout_desktop(description: &str) -> adw::Layout {
    let titles = vstack(&[&slot("title"), &slot("subtitle")]).halign(gtk::Align::Start);
    let child = hstack(&[
        &slot("cover"),
        vstack(&[
            hstack(&[titles.upcast_ref(), &slot("controls")]).upcast_ref(),
            hstack(&[desc_label(description).halign(gtk::Align::Start).upcast_ref(), slot("secondaryControls").mstart(10).upcast_ref()])
                .mtop(20)
                .upcast_ref(),
        ])
        .mstart(20)
        .valign(gtk::Align::Center)
        .upcast_ref(),
    ])
    .class("tracklist_header")
    .hexp(true);
    let l = adw::Layout::new(&child);
    l.set_name(Some("desktop"));
    l
}

fn layout_mobile(description: &str) -> adw::Layout {
    let d = desc_label(description).halign(gtk::Align::Center).size(-1, 54);
    d.set_justify(gtk::Justification::Center);
    let child = spacing(
        vstack(&[
            slot("cover").halign(gtk::Align::Center).upcast_ref(),
            vstack(&[slot("title").halign(gtk::Align::Center).upcast_ref(), slot("subtitle").halign(gtk::Align::Center).upcast_ref()])
                .halign(gtk::Align::Center)
                .mtop(10)
                .upcast_ref(),
            d.upcast_ref(),
            slot("controls").halign(gtk::Align::Center).upcast_ref(),
            slot("secondaryControls").halign(gtk::Align::Center).upcast_ref(),
        ]),
        10,
    )
    .class("tracklist_header")
    .hexp(true);
    let l = adw::Layout::new(&child);
    l.set_name(Some("mobile"));
    l
}

fn title_label(title: &str) -> gtk::Label {
    let t = label(title).class("title-2").halign(gtk::Align::Start);
    t.set_ellipsize(pango::EllipsizeMode::End);
    t
}

fn template(cover: crate::model::Cover, title: &gtk::Label, subtitle: &str, description: &str, controls: &gtk::Box, secondary: &gtk::Box) -> gtk::Widget {
    let layout = adw::MultiLayoutView::new();
    layout.set_child("cover", &cover_widget(cover));
    layout.set_child("title", title);
    let s = label(subtitle).class("heading").class("dimmed").halign(gtk::Align::Start);
    s.set_ellipsize(pango::EllipsizeMode::End);
    layout.set_child("subtitle", &s);
    layout.set_child("controls", controls);
    layout.set_child("secondaryControls", secondary);
    layout.add_layout(layout_desktop(description));
    layout.add_layout(layout_mobile(description));
    let bin = adw::BreakpointBin::new();
    bin.set_child(Some(&layout));
    bin.set_size_request(150, 150);
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 600px").expect("valid breakpoint condition"));
    bp.add_setter(&layout, "layout-name", Some(&"mobile".to_value()));
    bin.add_breakpoint(bp);
    bin.upcast()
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

fn year(d: Option<String>) -> String {
    d.unwrap_or_else(|| "0001".into())
}

pub fn album(a: &Album, play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Widget {
    let fav = super::favourite_button::favourite_button(&state::ALBUMS, &a.info.id);
    let mut buttons: Vec<gtk::Widget> = Vec::new();
    if a.artists.len() > 1 {
        let menu = gio::Menu::new();
        for ar in &a.artists {
            menu.append_item(&gio::MenuItem::new(Some(ar.title()), Some(&format!("win.route.artist::{}", ar.id))));
        }
        let mb = gtk::MenuButton::new().tooltip(&tr("Navigate to Artist")).class("flat");
        mb.set_icon_name("music-artist2-symbolic");
        mb.set_menu_model(Some(&menu));
        buttons.push(mb.upcast());
    } else if let Some(ar) = a.artists.first() {
        let b = gtk::Button::from_icon_name("music-artist2-symbolic").tooltip(&tr("Navigate to Artist")).class("flat");
        b.set_action_name(Some("win.route.artist"));
        b.set_action_target_value(Some(&ar.id.to_variant()));
        buttons.push(b.upcast());
    }
    buttons.push(fav.upcast());
    let popover = queue_menu(&tr("Add Album to Queue"), &format!("album/{}", a.info.id));
    let release = year(a.info.released_at.map(|d| d.format("%Y").to_string()));
    let artists = crate::model::artist_names(&a.artists).join(", ");
    let desc = trn("%d Track (%s)", "%d Tracks (%s)", a.count, &[&a.count, &format_duration(a.info.duration)]);
    template(
        a.info.cover(154),
        &title_label(&a.info.title),
        &format!("{release} • {artists}"),
        &format!("\n{desc}\n"),
        &controls(play, shuffle),
        &secondary(a.info.url(), &popover, buttons),
    )
}

pub fn artist(a: &Artist, play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Widget {
    let fav = super::favourite_button::favourite_button(&state::ARTISTS, &a.info.id);
    let fans = trn("%d Fan", "%d Fans", a.follower_count, &[&a.follower_count]);
    let popover = queue_menu(&tr("Add Top Tracks to Queue"), &format!("artist/{}", a.info.id));
    template(a.info.cover(154), &title_label(a.info.title()), &fans, &a.description, &controls(play, shuffle), &secondary(a.info.url(), &popover, vec![fav.upcast()]))
}

pub fn collection(src: &PlaybackSource, sort: &gtk::MenuButton, play: impl Fn() + 'static, shuffle: impl Fn() + 'static) -> gtk::Widget {
    let popover = queue_menu(&tr("Add My Tracks to Queue"), "my_collection/tracks");
    template(src.cover(154), &title_label(&src.title()), &tr("My Collection"), "", &controls(play, shuffle), &secondary(src.url(), &popover, vec![sort.clone().upcast()]))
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
    let fav = super::favourite_button::favourite_button(cache, &p.info.id);
    let release = year(p.info.created_at.map(|d| d.format("%Y").to_string()));
    let creator = p.creator.as_ref().map_or_else(|| "TIDAL".into(), |c| c.title().to_string());
    let desc = if p.info.is_mix() {
        tr("Personal Mix")
    } else {
        format!("{} Track ({})", p.count, format_duration(p.info.duration))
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
        p.info.cover(154),
        &title,
        &format!("{release} • {creator}"),
        &format!("\n{desc}\n"),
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
