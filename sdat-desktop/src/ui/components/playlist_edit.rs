//! Creating, renaming and deleting the user's playlists, and telling the open pages about it.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use tonearm_core::model::{ArtistInfo, Playlist, PlaylistInfo};
use tonearm_core::playlists;

use super::add_to_playlist;
use crate::api::client::OwnPlaylist;
use crate::i18n::{tr, trf};
use crate::signals::Signal;
use crate::ui::dsl::{W, hstack, label, on_signal, spacing};
use crate::ui::window::{session_is, toast};
use crate::{api, global_signal, router, secrets, settings};

/// What the user did to one of their playlists.
pub enum Change {
    Created(Playlist),
    /// `None` is a description left as it was.
    Edited { id: String, name: String, description: Option<String> },
    Deleted(String),
}

global_signal!(pub fn changes() -> Signal<Change> = Signal::default());

thread_local! {
    /// The playlists deleted since the app started: a list that TIDAL answers with soon after may
    /// still have them.
    static DELETED: RefCell<HashSet<String>> = RefCell::default();
}

pub fn is_deleted(playlist_id: &str) -> bool {
    DELETED.with_borrow(|deleted| deleted.contains(playlist_id))
}

pub(super) fn publish(change: &Change) {
    match change {
        Change::Created(p) => add_to_playlist::created(&OwnPlaylist { id: p.info.id.clone(), name: p.info.title.clone(), number_of_items: p.count, owned: true }),
        Change::Edited { id, name, .. } => {
            add_to_playlist::renamed(id, name);
            router::set_title(&route(id), name);
        }
        Change::Deleted(id) => {
            DELETED.with_borrow_mut(|deleted| deleted.insert(id.clone()));
            add_to_playlist::deleted(id);
        }
    }
    changes().notify(change);
}

fn route(playlist_id: &str) -> String {
    format!("playlist/{playlist_id}")
}

/// Keeps the card of a playlist, wherever it is shown, as the user's edits leave the playlist.
pub fn follow(card: &gtk::Button, title: &gtk::Label, playlist_id: &str) {
    if is_deleted(playlist_id) {
        card.set_visible(false);
    }
    let (title, playlist_id) = (title.downgrade(), playlist_id.to_owned());
    on_signal(changes(), card, move |card, change| match change {
        Change::Edited { id, name, .. } if *id == playlist_id => {
            if let Some(title) = title.upgrade() {
                title.set_label(name);
            }
        }
        Change::Deleted(id) if *id == playlist_id => card.set_visible(false),
        _ => {}
    });
}

// ------------------------------------------------------------------ name and description

const MAX_NAME_CHARS: usize = 250;
const MAX_DESCRIPTION_CHARS: usize = 500;

/// Why TIDAL would refuse the fields.
#[derive(Debug, PartialEq, Eq)]
enum Problem {
    NoName,
    LongName,
    LongDescription,
}

impl Problem {
    /// Nothing for a missing name: the field shows that itself.
    fn message(&self) -> Option<String> {
        match self {
            Problem::NoName => None,
            Problem::LongName => Some(trf("A playlist name can have at most %d characters.", &[&MAX_NAME_CHARS])),
            Problem::LongDescription => Some(trf("A playlist description can have at most %d characters.", &[&MAX_DESCRIPTION_CHARS])),
        }
    }
}

/// `description` is the one to send, if any.
fn problem(name: &str, description: Option<&str>) -> Option<Problem> {
    let length = |text: &str| text.trim().chars().count();
    if length(name) == 0 {
        Some(Problem::NoName)
    } else if length(name) > MAX_NAME_CHARS {
        Some(Problem::LongName)
    } else if description.is_some_and(|d| length(d) > MAX_DESCRIPTION_CHARS) {
        Some(Problem::LongDescription)
    } else {
        None
    }
}

/// The description to send: only a changed one, as an old playlist's may be over today's limit.
fn changed_description(saved: &str, typed: String) -> Option<String> {
    (typed != saved).then_some(typed)
}

// ------------------------------------------------------------------ dialog

enum Purpose {
    Create(Box<dyn Fn(&Playlist)>),
    Edit(String),
}

/// The dialog's widgets and state. Widget callbacks hold it weakly and the dialog owns it, so
/// closing the dialog frees it.
struct Form {
    purpose: Purpose,
    /// The description TIDAL has.
    saved: String,
    session: u64,
    dialog: glib::WeakRef<adw::Dialog>,
    name: adw::EntryRow,
    description: gtk::TextView,
    message: gtk::Label,
    /// What TIDAL answered to the last try; gone once the user types.
    failure: RefCell<Option<String>>,
    cancel: gtk::Button,
    save: gtk::Button,
    saving: Cell<bool>,
}

impl Form {
    fn description(&self) -> Option<String> {
        let buffer = self.description.buffer();
        let (start, end) = buffer.bounds();
        changed_description(&self.saved, buffer.text(&start, &end, true).into())
    }

    fn problem(&self) -> Option<Problem> {
        problem(&self.name.text(), self.description().as_deref())
    }

    fn edited(&self) {
        self.failure.replace(None);
        self.render();
    }

    fn render(&self) {
        let (problem, saving) = (self.problem(), self.saving.get());
        let message = problem.as_ref().and_then(Problem::message).or_else(|| self.failure.borrow().clone());
        self.message.set_label(message.as_deref().unwrap_or_default());
        self.message.set_visible(message.is_some());
        self.save.set_sensitive(problem.is_none() && !saving);
        if saving {
            self.save.set_child(Some(&adw::Spinner::new().size(16, 16)));
        } else {
            self.save.set_label(&match self.purpose {
                Purpose::Create(_) => tr("Create"),
                Purpose::Edit(_) => tr("Save"),
            });
        }
        self.cancel.set_sensitive(!saving);
        self.name.set_sensitive(!saving);
        self.description.set_sensitive(!saving);
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(!saving);
        }
    }

    fn save(self: &Rc<Self>) {
        if self.saving.get() || self.problem().is_some() {
            return;
        }
        self.saving.set(true);
        self.edited();
        let form = Rc::clone(self);
        glib::spawn_future_local(async move {
            let (name, description, session) = (form.name.text().trim().to_owned(), form.description(), form.session);
            let editing = match &form.purpose {
                Purpose::Create(_) => None,
                Purpose::Edit(id) => Some(id.clone()),
            };
            let answer = api::run({
                let (name, description) = (name.clone(), description.clone());
                move || {
                    secrets::with_session(session, || match editing {
                        None => playlists::create(&name, description.as_deref().unwrap_or_default()).map(Some),
                        Some(id) => playlists::update(&id, &name, description.as_deref()).map(|()| None),
                    })
                }
            })
            .await;
            match answer {
                Ok(saved) => {
                    if let Some(dialog) = form.dialog.upgrade() {
                        dialog.force_close();
                    }
                    if let Some(created) = saved.filter(|_| session_is(session)) {
                        form.saved(created, name, description);
                    }
                }
                Err(e) => {
                    log::error!("saving a playlist failed error={e:#}");
                    form.failed(e.to_string());
                }
            }
        });
    }

    /// Keeps what the user typed, for another try.
    fn failed(&self, reason: String) {
        self.saving.set(false);
        self.failure.replace(Some(reason));
        self.render();
    }

    fn saved(&self, created: Option<OwnPlaylist>, name: String, description: Option<String>) {
        match (&self.purpose, created) {
            (Purpose::Create(then), Some(created)) => {
                let playlist = new_playlist(created, description.unwrap_or_default());
                publish(&Change::Created(playlist.clone()));
                then(&playlist);
            }
            (Purpose::Edit(id), _) => publish(&Change::Edited { id: id.clone(), name, description }),
            (Purpose::Create(_), None) => {}
        }
    }
}

fn new_playlist(created: OwnPlaylist, description: String) -> Playlist {
    let info = PlaylistInfo { id: created.id, title: created.name, description, ..PlaylistInfo::default() };
    Playlist { info, count: created.number_of_items, creator: Some(ArtistInfo { name: tr("You"), ..ArtistInfo::default() }) }
}

/// Asks for a name, starting from `name`, and a description, creates the playlist and runs `then`.
pub fn present_new(window: &adw::ApplicationWindow, name: &str, then: impl Fn(&Playlist) + 'static) {
    present(window, &tr("New Playlist"), name, "", Purpose::Create(Box::new(then)));
}

/// Edits the name and description of a playlist the user owns.
pub fn present_edit(window: &adw::ApplicationWindow, playlist: &Playlist) {
    let info = &playlist.info;
    present(window, &tr("Edit Details"), &info.title, &info.description, Purpose::Edit(info.id.clone()));
}

fn present(window: &adw::ApplicationWindow, title: &str, name: &str, description: &str, purpose: Purpose) -> Rc<Form> {
    let name_row = adw::EntryRow::builder().title(tr("Name")).text(name).activates_default(true).build();
    let names = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    names.append(&name_row);
    let heading = label(&tr("Description (optional)")).class("heading").halign(gtk::Align::Start).mtop(12);
    let text = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).top_margin(12).bottom_margin(12).left_margin(12).right_margin(12).build();
    text.buffer().set_text(description);
    text.update_relation(&[gtk::accessible::Relation::LabelledBy(&[heading.upcast_ref()])]);
    let scroll = gtk::ScrolledWindow::builder().child(&text).hscrollbar_policy(gtk::PolicyType::Never).min_content_height(96).css_classes(["card"]).build().overflow_hidden();
    let message = gtk::Label::builder().css_classes(["error"]).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).visible(false).build();
    let cancel = gtk::Button::builder().label(tr("Cancel")).css_classes(["pill"]).hexpand(true).build();
    let save = gtk::Button::builder().css_classes(["pill", "suggested-action"]).hexpand(true).build();
    let buttons = spacing(hstack(&[cancel.upcast_ref(), save.upcast_ref()]), 12).mtop(12);
    buttons.set_homogeneous(true);

    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(6).margin_bottom(24).margin_start(24).margin_end(24).build();
    for child in [names.upcast_ref::<gtk::Widget>(), heading.upcast_ref(), scroll.upcast_ref(), message.upcast_ref(), buttons.upcast_ref()] {
        content.append(child);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    let dialog = adw::Dialog::builder().title(title).content_width(400).child(&toolbar).build();
    dialog.set_default_widget(Some(&save));
    dialog.set_focus(Some(&name_row));

    let form = Rc::new(Form {
        purpose,
        saved: description.to_owned(),
        session: secrets::session_generation(),
        dialog: dialog.downgrade(),
        name: name_row.clone(),
        description: text.clone(),
        message,
        failure: RefCell::default(),
        cancel: cancel.clone(),
        save: save.clone(),
        saving: Cell::new(false),
    });
    form.render();
    let weak = Rc::downgrade(&form);
    name_row.connect_changed(move |_| {
        if let Some(form) = weak.upgrade() {
            form.edited();
        }
    });
    let weak = Rc::downgrade(&form);
    text.buffer().connect_changed(move |_| {
        if let Some(form) = weak.upgrade() {
            form.edited();
        }
    });
    let weak = Rc::downgrade(&form);
    save.connect_clicked(move |_| {
        if let Some(form) = weak.upgrade() {
            form.save();
        }
    });
    let d = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = d.upgrade() {
            dialog.close();
        }
    });
    // The dialog is the form's only strong owner, so the form lives exactly as long as it.
    let owned = Rc::clone(&form);
    dialog.connect_closed(move |_| drop(Rc::clone(&owned)));
    dialog.present(Some(window));
    form
}

// ------------------------------------------------------------------ deleting

/// Asks whether to delete a playlist the user owns, and deletes it.
pub fn present_delete(window: &adw::ApplicationWindow, playlist: &Playlist) {
    let (id, name) = (playlist.info.id.clone(), playlist.info.title.clone());
    let ad = adw::AlertDialog::new(Some(&tr("Delete Playlist?")), Some(&trf("“%s” will be deleted from your TIDAL account. This cannot be undone.", &[&name])));
    ad.add_response("cancel", &tr("Cancel"));
    ad.add_response("delete", &tr("Delete"));
    ad.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    ad.set_default_response(Some("cancel"));
    ad.set_close_response("cancel");
    let session = secrets::session_generation();
    ad.connect_response(Some("delete"), move |_, _| {
        let (id, name) = (id.clone(), name.clone());
        glib::spawn_future_local(async move {
            let deleted = api::run({
                let id = id.clone();
                move || secrets::with_session(session, || playlists::delete(&id))
            })
            .await;
            if let Err(e) = &deleted {
                log::error!("deleting a playlist failed error={e:#}");
            }
            if !session_is(session) {
                return;
            }
            match deleted {
                Ok(Some(())) => {
                    let route = route(&id);
                    publish(&Change::Deleted(id));
                    if settings::default_page() == route {
                        settings::set_default_page("home");
                    }
                    router::remove(&route);
                    toast(&trf("Deleted %s", &[&name]));
                }
                Ok(None) => {}
                Err(e) => toast(&e.to_string()),
            }
        });
    });
    ad.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::tracklist::run_gtk_test;

    #[test]
    fn a_name_is_needed() {
        assert_eq!(problem("", None), Some(Problem::NoName));
        assert_eq!(problem(" \t ", None), Some(Problem::NoName));
        assert_eq!(problem(" Focus ", None), None);
    }

    #[test]
    fn lengths_are_counted_in_characters_without_the_surrounding_spaces() {
        let text = |n: usize| format!("  {}  ", "ñ".repeat(n));
        assert_eq!(problem(&text(250), None), None);
        assert_eq!(problem(&text(251), None), Some(Problem::LongName));
        assert_eq!(problem("Focus", Some(&text(500))), None);
        assert_eq!(problem("Focus", Some(&text(501))), Some(Problem::LongDescription));
        assert_eq!(problem("Focus", Some("")), None);
    }

    #[test]
    fn only_a_changed_description_is_sent() {
        let long = "x".repeat(900);
        assert_eq!(changed_description(&long, long.clone()), None);
        assert_eq!(problem("New name", changed_description(&long, long.clone()).as_deref()), None, "an old long description does not stop a rename");
        assert_eq!(problem("New name", changed_description(&long, format!("{long}x")).as_deref()), Some(Problem::LongDescription));
        assert_eq!(changed_description("Old", "New".into()).as_deref(), Some("New"));
        assert_eq!(changed_description("Old", String::new()).as_deref(), Some(""), "clearing it is a change");
        assert_eq!(changed_description("", String::new()), None);
    }

    #[test]
    fn only_a_length_over_the_limit_needs_words() {
        assert_eq!(Problem::NoName.message(), None);
        assert_eq!(Problem::LongName.message().as_deref(), Some("A playlist name can have at most 250 characters."));
        assert_eq!(Problem::LongDescription.message().as_deref(), Some("A playlist description can have at most 500 characters."));
    }

    #[test]
    fn cards_follow_the_changes_of_their_own_playlist() {
        run_gtk_test(|| {
            let card = |id: &str| {
                let (card, title) = (gtk::Button::new(), gtk::Label::new(Some("Old name")));
                follow(&card, &title, id);
                (card, title)
            };
            let ((edited, name), (other, other_name)) = (card("card-edited"), card("card-other"));
            publish(&Change::Edited { id: "card-edited".into(), name: "New name".into(), description: None });
            assert_eq!((name.label().as_str(), other_name.label().as_str()), ("New name", "Old name"));
            publish(&Change::Deleted("card-edited".into()));
            assert!(!edited.is_visible() && other.is_visible());
            assert!(!card("card-edited").0.is_visible(), "a list loaded later");
        });
    }

    #[test]
    fn a_form_can_only_be_saved_once_it_has_a_name_and_not_twice() {
        run_gtk_test(|| {
            let window = adw::ApplicationWindow::builder().build();
            let form = present(&window, "New Playlist", "", "", Purpose::Create(Box::new(|_| panic!("nothing was created"))));
            // The request is never polled, so it stays off the network.
            let ctx = glib::MainContext::new();
            let save = || ctx.with_thread_default(|| form.save()).expect("thread default context");
            assert!(!form.save.is_sensitive());
            save();
            assert!(!form.saving.get(), "Enter saves no invalid form either");
            form.name.set_text("  ");
            assert!(!form.save.is_sensitive());
            form.name.set_text("Focus");
            assert!(form.save.is_sensitive());
            form.name.set_text(&"x".repeat(251));
            assert!(!form.save.is_sensitive() && form.message.get_visible());
            form.name.set_text("Focus");
            assert!(!form.message.get_visible());
            save();
            assert!(form.saving.get() && !form.save.is_sensitive() && !form.name.is_sensitive());
            let holders = Rc::strong_count(&form);
            save();
            assert_eq!(Rc::strong_count(&form), holders, "a second request would hold the form too");
            form.failed("offline".into());
            assert_eq!((form.name.text().as_str(), form.message.label().as_str()), ("Focus", "offline"));
            assert!(form.save.is_sensitive() && form.message.get_visible());
            form.name.set_text("Focus 2");
            assert!(!form.message.get_visible(), "typing starts over");
        });
    }

    #[test]
    fn a_deleted_playlist_stays_deleted_in_lists_loaded_later() {
        assert!(!is_deleted("gone"));
        publish(&Change::Deleted("gone".into()));
        assert!(is_deleted("gone"));
        assert!(!is_deleted("other"));
    }
}
