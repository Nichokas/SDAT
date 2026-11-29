//! "Collaborators…" in a playlist's More menu: who can edit the playlist, and an invitation to
//! share with more people as a link or a QR code.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;
use tonearm_core::collab::{self, Collaborator, Invite};
use tonearm_core::model::Playlist;

use crate::api;
use crate::i18n::{tr, trn};
use crate::ui::dsl::{W, hstack, label, spacing, vstack};

/// The "People" list while it loads, once it has loaded, and when loading failed.
#[derive(Debug)]
enum People {
    Loading,
    Loaded(Vec<Collaborator>),
    Failed,
}

/// "N tracks", the way a playlist's size is shown next to its name.
pub(super) fn track_count(n: i64) -> String {
    trn("%d track", "%d tracks", n, &[&n])
}

/// The name shown for a collaborator; TIDAL gives some accounts none.
fn display_name(collaborator: &Collaborator) -> String {
    if collaborator.name.is_empty() { tr("TIDAL user") } else { collaborator.name.clone() }
}

/// "You · Owner", "Owner", "You", or nothing for the others.
fn subtitle(collaborator: &Collaborator) -> Option<String> {
    let parts: Vec<String> = [(collaborator.is_you, tr("You")), (collaborator.is_owner, tr("Owner"))]
        .into_iter()
        .filter_map(|(applies, text)| applies.then_some(text))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Shows who collaborates on `playlist` and lets the user share an invitation as a link or a QR code.
pub fn present(window: &adw::ApplicationWindow, playlist: &Playlist) {
    let toasts = adw::ToastOverlay::new();

    let name = label(&playlist.info.title).class("heading").halign(gtk::Align::Start);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let count = label(&track_count(playlist.count)).class("dimmed").halign(gtk::Align::Start);
    let summary = spacing(
        hstack(&[super::cover_frame(playlist.info.cover(96), 48, 6).upcast_ref(), vstack(&[name.upcast_ref(), count.upcast_ref()]).valign(gtk::Align::Center).upcast_ref()]),
        12,
    )
    .mbottom(18);

    // Created on first use and shared by both rows, so the QR code and the copied link are one invitation.
    let invite = Rc::new(RefCell::new(None));
    let invite_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let copy = adw::ActionRow::builder().title(tr("Copy Invitation Link")).activatable(true).build();
    copy.add_suffix(&gtk::Image::from_icon_name("edit-copy-symbolic"));
    let (id, list, overlay, shared) = (playlist.info.id.clone(), invite_list.downgrade(), toasts.downgrade(), Rc::clone(&invite));
    copy.connect_activated(move |_| {
        let toasts = overlay.clone();
        with_invite(&list, &id, &shared, &overlay, move |invite| {
            // Closed while the invitation was created, the clipboard may hold something newer.
            let Some(toasts) = toasts.upgrade() else { return };
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&invite.link);
            }
            toasts.add_toast(adw::Toast::new(&tr("Copied invitation link")));
        });
    });
    let qr = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_top(12).visible(false).build();
    let show_qr = adw::ActionRow::builder().title(tr("Show QR Code")).subtitle(tr("Scan it with SDAT on another device")).activatable(true).build();
    show_qr.add_suffix(&gtk::Image::from_icon_name("view-reveal-symbolic"));
    let (id, list, overlay, shared, qr_box) = (playlist.info.id.clone(), invite_list.downgrade(), toasts.downgrade(), Rc::clone(&invite), qr.downgrade());
    show_qr.connect_activated(move |row| {
        let (row, qr_box) = (row.downgrade(), qr_box.clone());
        with_invite(&list, &id, &shared, &overlay, move |invite| {
            if let (Some(qr), Some(row)) = (qr_box.upgrade(), row.upgrade()) {
                qr.append(&super::linking::qr_picture(&invite.sdat_link, 200));
                qr.set_visible(true);
                row.set_visible(false);
            }
        });
    });
    invite_list.append(&copy);
    invite_list.append(&show_qr);
    let note = gtk::Label::builder()
        .label(tr("Anyone with the link can add and remove tracks. People who join stay when the link expires."))
        .css_classes(["dimmed", "caption"])
        .wrap(true)
        .xalign(0.0)
        .margin_top(8)
        .build();

    let people = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let heading = label(&tr("People")).class("heading").halign(gtk::Align::Start).mtop(24).mbottom(8);

    let content = vstack(&[summary.upcast_ref(), invite_list.upcast_ref(), qr.upcast_ref(), note.upcast_ref(), heading.upcast_ref(), people.upcast_ref()]).margin(24).mtop(6);
    let scroll = gtk::ScrolledWindow::builder().child(&content).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scroll));
    toasts.set_child(Some(&toolbar));

    load_people(&playlist.info.id, &people);
    adw::Dialog::builder().title(tr("Collaborators")).content_width(420).child(&toasts).build().present(Some(window));
}

/// Runs `then` with the dialog's invitation, creating it the first time. While it is created
/// `list` is insensitive; a failure is told in the dialog.
fn with_invite(list: &glib::WeakRef<gtk::ListBox>, playlist_id: &str, invite: &Rc<RefCell<Option<Invite>>>, toasts: &glib::WeakRef<adw::ToastOverlay>, then: impl FnOnce(&Invite) + 'static) {
    if let Some(created) = &*invite.borrow() {
        then(created);
        return;
    }
    if let Some(list) = list.upgrade() {
        list.set_sensitive(false);
    }
    let (list, toasts, playlist_id, invite) = (list.clone(), toasts.clone(), playlist_id.to_owned(), Rc::clone(invite));
    let generation = crate::secrets::session_generation();
    glib::spawn_future_local(async move {
        let result = api::run(move || crate::secrets::with_session(generation, || collab::create_invite(&playlist_id))).await;
        if let Some(list) = list.upgrade() {
            list.set_sensitive(true);
        }
        match result {
            Ok(Some(created)) => {
                then(&created);
                *invite.borrow_mut() = Some(created);
            }
            Ok(None) => {}
            Err(e) => {
                log::error!("creating an invitation link failed error={e:#}");
                if let Some(toasts) = toasts.upgrade() {
                    toasts.add_toast(adw::Toast::new(&tr("Could not create the invitation link")));
                }
            }
        }
    });
}

/// Loads the collaborators into `container`, which shows the progress and the result.
fn load_people(playlist_id: &str, container: &gtk::Box) {
    show(container, &People::Loading, playlist_id);
    let (id, container) = (playlist_id.to_owned(), container.downgrade());
    let generation = crate::secrets::session_generation();
    glib::spawn_future_local(async move {
        let result = api::run({
            let id = id.clone();
            move || crate::secrets::with_session(generation, || collab::collaborators(&id))
        })
        .await;
        let Some(container) = container.upgrade() else { return };
        let people = match result {
            Ok(Some(list)) => People::Loaded(list),
            Ok(None) => return,
            Err(e) => {
                log::error!("loading the collaborators failed error={e:#}");
                People::Failed
            }
        };
        show(&container, &people, &id);
    });
}

fn show(container: &gtk::Box, people: &People, playlist_id: &str) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
    match people {
        People::Loading => container.append(&adw::Spinner::new().size(32, 32).halign(gtk::Align::Center).vmargin(12)),
        People::Loaded(list) => {
            let rows = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
            for collaborator in list {
                rows.append(&person_row(collaborator));
            }
            container.append(&rows);
        }
        People::Failed => {
            let message = label(&tr("Could not load the collaborators")).class("dimmed");
            let retry = gtk::Button::with_label(&tr("Try Again")).class("pill").halign(gtk::Align::Center);
            let (id, weak) = (playlist_id.to_owned(), container.downgrade());
            retry.connect_clicked(move |_| {
                if let Some(container) = weak.upgrade() {
                    load_people(&id, &container);
                }
            });
            container.append(&spacing(vstack(&[message.upcast_ref(), retry.upcast_ref()]), 12).vmargin(12));
        }
    }
}

fn person_row(collaborator: &Collaborator) -> adw::ActionRow {
    let name = display_name(collaborator);
    let row = adw::ActionRow::builder().title(name.as_str()).use_markup(false).build();
    if let Some(subtitle) = subtitle(collaborator) {
        row.set_subtitle(&subtitle);
    }
    row.add_prefix(&adw::Avatar::new(36, Some(name.as_str()), true));
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, is_owner: bool, is_you: bool) -> Collaborator {
        Collaborator { id: "1".into(), name: name.into(), is_owner, is_you }
    }

    #[test]
    fn the_subtitle_names_what_the_person_is() {
        assert_eq!(subtitle(&person("Sam", true, true)).as_deref(), Some("You · Owner"));
        assert_eq!(subtitle(&person("Sam", true, false)).as_deref(), Some("Owner"));
        assert_eq!(subtitle(&person("Sam", false, true)).as_deref(), Some("You"));
        assert_eq!(subtitle(&person("Sam", false, false)), None);
    }

    #[test]
    fn a_collaborator_without_a_name_gets_a_stand_in() {
        assert_eq!(display_name(&person("Sam", false, false)), "Sam");
        assert_eq!(display_name(&person("", false, false)), "TIDAL user");
    }

    #[test]
    fn the_track_count_is_plural_except_for_one() {
        assert_eq!(track_count(1), "1 track");
        assert_eq!(track_count(0), "0 tracks");
        assert_eq!(track_count(285), "285 tracks");
    }
}
