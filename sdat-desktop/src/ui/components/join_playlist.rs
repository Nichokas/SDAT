//! "Join Shared Playlist…" in the main menu: adds the playlist an invitation link leads to,
//! so the user can add and remove its tracks.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use tonearm_core::collab::{self, InviteLink, InvitePreview};
use tonearm_core::model::Cover;
use tonearm_core::{CoreError, CoreResult};

use super::collaborators::track_count;
use crate::i18n::{tr, trf};
use crate::ui::dsl::{W, hstack, label, spacing};
use crate::ui::window::toast;
use crate::{api, router, service};

/// What the dialog shows for the text in its field.
#[derive(Debug, Clone)]
enum State {
    Empty,
    Invalid,
    Loading(InviteLink),
    Preview(Found),
    Failed(String),
    Joining(Found),
}

/// The playlist an invitation leads to.
#[derive(Debug, Clone)]
struct Found {
    preview: InvitePreview,
    cover: Cover,
}

fn state_for_text(text: &str) -> State {
    if text.trim().is_empty() {
        State::Empty
    } else {
        collab::parse_invite_link(text).map_or(State::Invalid, State::Loading)
    }
}

fn can_join(state: &State) -> bool {
    matches!(state, State::Preview(_))
}

/// An expired or removed invitation is told apart; any other failure gets `otherwise`.
fn failure_text(error: &anyhow::Error, otherwise: String) -> String {
    match error.downcast_ref::<CoreError>() {
        Some(CoreError::Http { status: 404 | 410, .. }) => tr("This invitation has expired or was removed."),
        _ => otherwise,
    }
}

fn card_subtitle(preview: &InvitePreview) -> String {
    let tracks = track_count(preview.track_count);
    if preview.owner_name.is_empty() { tracks } else { format!("{} · {tracks}", preview.owner_name) }
}

fn invitation_note(owner: &str) -> String {
    if owner.is_empty() { tr("You are invited to add and remove tracks.") } else { trf("%s invites you to add and remove tracks.", &[&owner]) }
}

/// Reads the invitation and, when TIDAL lets us, the playlist's cover.
fn lookup(code: &str) -> CoreResult<Found> {
    let preview = collab::invite_preview(code)?;
    // The playlist may not be readable before joining; the card then shows the placeholder.
    let cover = service::get_playlist_info(&preview.playlist_id).map(|info| info.cover(96)).unwrap_or_default();
    Ok(Found { preview, cover })
}

/// The dialog's widgets and state. Widget callbacks hold it weakly and the dialog owns it, so
/// closing the dialog frees it.
struct View {
    dialog: glib::WeakRef<adw::Dialog>,
    toasts: glib::WeakRef<adw::ToastOverlay>,
    entry: gtk::Entry,
    status: gtk::Box,
    join: gtk::Button,
    cancel: gtk::Button,
    state: RefCell<State>,
}

impl View {
    fn set_state(self: &Rc<Self>, state: State) {
        self.render(&state);
        *self.state.borrow_mut() = state.clone();
        if let State::Loading(link) = state {
            self.fetch(link);
        }
    }

    fn render(self: &Rc<Self>, state: &State) {
        while let Some(child) = self.status.first_child() {
            self.status.remove(&child);
        }
        match state {
            State::Empty => {}
            State::Invalid => self.status.append(&problem(&tr("This isn't a TIDAL invitation link."))),
            State::Failed(message) => {
                let retry = gtk::Button::with_label(&tr("Try Again")).class("pill").halign(gtk::Align::Center);
                let view = Rc::downgrade(self);
                retry.connect_clicked(move |_| {
                    if let Some(view) = view.upgrade() {
                        view.set_state(state_for_text(&view.entry.text()));
                    }
                });
                self.status.append(&problem(message));
                self.status.append(&retry);
            }
            State::Loading(_) => self.status.append(&adw::Spinner::new().size(32, 32).halign(gtk::Align::Center).vmargin(8)),
            State::Preview(found) | State::Joining(found) => {
                self.status.append(&card(found));
                let note = gtk::Label::builder().label(invitation_note(&found.preview.owner_name)).css_classes(["dimmed", "caption"]).wrap(true).xalign(0.0).build();
                self.status.append(&note);
            }
        }
        let joining = matches!(state, State::Joining(_));
        self.join.set_sensitive(can_join(state));
        if joining {
            self.join.set_child(Some(&adw::Spinner::new().size(16, 16)));
        } else {
            self.join.set_label(&tr("Join"));
        }
        self.cancel.set_sensitive(!joining);
        self.entry.set_sensitive(!joining);
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(!joining);
        }
    }

    fn fetch(self: &Rc<Self>, link: InviteLink) {
        let view = Rc::clone(self);
        let generation = crate::secrets::session_generation();
        glib::spawn_future_local(async move {
            let code = link.code.clone();
            let result = api::run(move || crate::secrets::with_session(generation, || lookup(&code))).await;
            // Only the answer for the link still in the field counts.
            if !matches!(&*view.state.borrow(), State::Loading(current) if *current == link) {
                return;
            }
            let failed = tr("Could not load the invitation. Check your connection and try again.");
            view.set_state(match result {
                Ok(Some(found)) => State::Preview(found),
                Ok(None) => State::Failed(failed),
                Err(e) => {
                    log::error!("reading an invitation failed error={e:#}");
                    State::Failed(failure_text(&e, failed))
                }
            });
        });
    }

    fn join(self: &Rc<Self>) {
        let State::Preview(found) = self.state.borrow().clone() else { return };
        self.set_state(State::Joining(found.clone()));
        let view = Rc::clone(self);
        let generation = crate::secrets::session_generation();
        glib::spawn_future_local(async move {
            let (invite_id, playlist_id) = (found.preview.invite_id.clone(), found.preview.playlist_id.clone());
            let result = api::run(move || crate::secrets::with_session(generation, || collab::join(&invite_id, &playlist_id))).await;
            if matches!(result, Ok(Some(()))) {
                view.joined(&found.preview);
                return;
            }
            let failed = tr("Could not join the playlist. Check your connection and try again.");
            let message = match result {
                Err(e) => {
                    log::error!("joining a playlist failed error={e:#}");
                    failure_text(&e, failed)
                }
                _ => failed,
            };
            view.set_state(State::Preview(found));
            if let Some(toasts) = view.toasts.upgrade() {
                toasts.add_toast(adw::Toast::new(&message));
            }
        });
    }

    fn joined(&self, preview: &InvitePreview) {
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.force_close();
        }
        super::add_to_playlist::forget();
        router::invalidate_kept_pages();
        let route = format!("playlist/{}", preview.playlist_id);
        if router::current().is_some_and(|page| page.path == route) {
            router::refresh();
        } else {
            router::navigate(&route);
        }
        toast(&trf("Joined %s", &[&preview.name]));
    }
}

fn problem(message: &str) -> gtk::Label {
    gtk::Label::builder().label(message).css_classes(["error"]).wrap(true).xalign(0.0).build()
}

fn card(found: &Found) -> gtk::ListBox {
    let row = adw::ActionRow::builder().title(found.preview.name.as_str()).subtitle(card_subtitle(&found.preview)).use_markup(false).build();
    row.add_prefix(&super::cover_frame(found.cover.clone(), 44, 6));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&row);
    list
}

/// Asks for an invitation link, starting from `link` (empty or one opened from a `sdat://` link),
/// shows the playlist it leads to and joins it.
pub fn present(window: &adw::ApplicationWindow, link: &str) {
    let heading = label(&tr("Join Shared Playlist")).class("title-2");
    let body = label(&tr("Paste the invitation link someone shared with you."));
    body.set_wrap(true);
    body.set_justify(gtk::Justification::Center);
    let entry = gtk::Entry::builder().activates_default(true).placeholder_text(tr("Invitation link")).build();
    let status = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let cancel = gtk::Button::builder().label(tr("Cancel")).css_classes(["pill"]).hexpand(true).build();
    let join = gtk::Button::builder().label(tr("Join")).css_classes(["pill", "suggested-action"]).hexpand(true).sensitive(false).build();
    let buttons = spacing(hstack(&[cancel.upcast_ref(), join.upcast_ref()]), 12);
    buttons.set_homogeneous(true);

    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(24).margin_bottom(24).margin_start(24).margin_end(24).build();
    for child in [heading.upcast_ref::<gtk::Widget>(), body.upcast_ref(), entry.upcast_ref(), status.upcast_ref(), buttons.upcast_ref()] {
        content.append(child);
    }
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&content));
    let dialog = adw::Dialog::builder().title(tr("Join Shared Playlist")).content_width(400).child(&toasts).build();
    dialog.set_default_widget(Some(&join));
    dialog.set_focus(Some(&entry));

    let view = Rc::new(View { dialog: dialog.downgrade(), toasts: toasts.downgrade(), entry: entry.clone(), status, join: join.clone(), cancel: cancel.clone(), state: RefCell::new(State::Empty) });
    let weak = Rc::downgrade(&view);
    entry.connect_changed(move |e| {
        if let Some(view) = weak.upgrade() {
            view.set_state(state_for_text(&e.text()));
        }
    });
    entry.set_text(link);
    let weak = Rc::downgrade(&view);
    join.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.join();
        }
    });
    let d = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = d.upgrade() {
            dialog.close();
        }
    });
    // The dialog is the view's only strong owner, so the view lives exactly as long as it.
    dialog.connect_closed(move |_| drop(Rc::clone(&view)));
    dialog.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://tidal.com/playlist/5c6a8e1f-8e7d-4b0e-9a64-1d3f2c9b7a10/invite?code=abc123";

    fn preview(owner: &str, tracks: i64) -> InvitePreview {
        InvitePreview { invite_id: "i".into(), playlist_id: "p".into(), name: "osu! beatmaps".into(), track_count: tracks, owner_name: owner.into() }
    }

    fn http(status: u16) -> anyhow::Error {
        CoreError::http(status, "failed").into()
    }

    #[test]
    fn the_field_text_decides_the_state() {
        assert!(matches!(state_for_text(""), State::Empty));
        assert!(matches!(state_for_text("  \n"), State::Empty));
        assert!(matches!(state_for_text("https://example.com/playlist"), State::Invalid));
        assert!(matches!(state_for_text("tidal.com/playlist/5c6a8e1f-8e7d-4b0e-9a64-1d3f2c9b7a10"), State::Invalid));
        let State::Loading(link) = state_for_text(&format!("Join my playlist: {LINK}")) else { panic!("a link inside a sentence is found") };
        assert_eq!(link.code, "abc123");
        assert_eq!(link.playlist_id, "5c6a8e1f-8e7d-4b0e-9a64-1d3f2c9b7a10");
    }

    #[test]
    fn join_is_enabled_only_once_the_preview_loaded() {
        let found = Found { preview: preview("Mira", 3), cover: Cover::default() };
        let link = collab::parse_invite_link(LINK).expect("a valid link");
        assert!(can_join(&State::Preview(found.clone())));
        for state in [State::Empty, State::Invalid, State::Loading(link), State::Failed("x".into()), State::Joining(found)] {
            assert!(!can_join(&state), "{state:?}");
        }
    }

    #[test]
    fn an_unknown_or_revoked_invitation_is_said_to_be_expired() {
        let otherwise = "Could not load".to_owned();
        for status in [404, 410] {
            assert_eq!(failure_text(&http(status), otherwise.clone()), "This invitation has expired or was removed.");
        }
        assert_eq!(failure_text(&http(500), otherwise.clone()), otherwise);
        assert_eq!(failure_text(&CoreError::Network("offline".into()).into(), otherwise.clone()), otherwise);
        assert_eq!(failure_text(&anyhow::anyhow!("other"), otherwise.clone()), otherwise);
    }

    #[test]
    fn the_card_names_the_owner_only_when_there_is_one() {
        assert_eq!(card_subtitle(&preview("Mira", 285)), "Mira · 285 tracks");
        assert_eq!(card_subtitle(&preview("", 1)), "1 track");
    }

    #[test]
    fn the_note_names_the_owner_only_when_there_is_one() {
        assert_eq!(invitation_note("Mira"), "Mira invites you to add and remove tracks.");
        assert_eq!(invitation_note(""), "You are invited to add and remove tracks.");
    }
}
