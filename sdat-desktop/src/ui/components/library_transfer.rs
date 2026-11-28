//! "Transfer Library…" in the main menu: copies the favourites and playlists between the
//! signed-in TIDAL account and another one, in either direction.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use adw::prelude::*;
use tonearm_core::CoreError;
use tonearm_core::library_transfer::{self, Direction, Progress, Report, Stage};

use crate::api::{self, Account};
use crate::i18n::{tr, trf, trn};
use crate::router;
use crate::ui::components::linking;
use crate::ui::window::toast;

thread_local! {
    static RUNNING: Cell<bool> = const { Cell::new(false) };
}

/// Held from the choice of a direction to the end of its run: the menu stays reachable while
/// the sign-in request is in flight, and two runs would plan, and create, the same playlists.
struct Running;

impl Running {
    fn start() -> Option<Self> {
        // A refused start must build no guard: dropping it would release the running one.
        if RUNNING.replace(true) { None } else { Some(Self) }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.set(false);
    }
}

/// Asks which way to copy, then signs in to the other account.
pub fn present(window: &adw::ApplicationWindow) {
    let ad = adw::AlertDialog::new(
        Some(&tr("Transfer Library")),
        Some(&tr("Import copies the favourite tracks, albums, artists and playlists of another TIDAL account into this one. Export copies this account's into the other one.\n\nNothing is deleted, and items already there are skipped, so running it again adds only what is still missing.")),
    );
    ad.add_response("cancel", &tr("Cancel"));
    ad.add_response("export", &tr("Export to Another Account"));
    ad.add_response("import", &tr("Import from Another Account"));
    ad.set_close_response("cancel");
    let w = window.downgrade();
    ad.connect_response(None, move |_, response| {
        let direction = match response {
            "import" => Direction::Import,
            "export" => Direction::Export,
            _ => return,
        };
        let Some(running) = Running::start() else {
            toast(&tr("A library transfer is already running"));
            return;
        };
        let w = w.clone();
        glib::spawn_future_local(async move {
            if let Some((other, email)) = sign_in_other(&w).await
                && let Some(w) = w.upgrade()
            {
                run(&w, other, &email, direction, running);
            }
        });
    });
    ad.present(Some(window));
}

/// The other account and its email, or `None` when the user stopped or linking failed.
async fn sign_in_other(window: &glib::WeakRef<adw::ApplicationWindow>) -> Option<(Account, String)> {
    let dlc = match api::run(api::request_device_linking_challenge).await {
        Ok(d) => d,
        Err(e) => {
            log::error!("linking the other account failed error={e:#}");
            toast(&tr("Could not sign in to the other account"));
            return None;
        }
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let c = Arc::clone(&cancelled);
    let win = window.upgrade();
    let dialog = linking::new_linking(win.clone().map(Cast::upcast), &dlc.user_code, &dlc.verification_uri_complete, Rc::new(move || c.store(true, Ordering::SeqCst)));
    dialog.set_heading(Some(&tr("Sign In to the Other Account")));
    dialog.set_body(&tr("Sign in with the other TIDAL account, not the one SDAT uses now. If your browser is still signed in to TIDAL, open the link in a private window or sign out there first.\n\nSDAT uses the other account for this transfer only and does not store it."));
    dialog.present(win.as_ref());
    let c = Arc::clone(&cancelled);
    // The refresh token stays on the worker thread and is dropped there.
    let linked = api::run(move || {
        let resp = api::poll_device_linking_status(&dlc.device_code, dlc.interval, dlc.expires_in, &|| c.load(Ordering::SeqCst))?;
        api::linked_account(&resp.refresh_token).map(|account| (account, resp.user.email))
    })
    .await;
    dialog.force_close();
    match linked {
        // A cancel can land after TIDAL approved the login, while the account is being read.
        _ if cancelled.load(Ordering::SeqCst) => None,
        Ok(linked) => Some(linked),
        Err(e) => {
            log::error!("linking the other account failed error={e:#}");
            toast(&tr("Could not sign in to the other account"));
            None
        }
    }
}

fn run(window: &adw::ApplicationWindow, other: Account, email: &str, direction: Direction, running: Running) {
    let other_name = if email.is_empty() { tr("the other account") } else { email.to_string() };
    let (heading, mut body) = match direction {
        Direction::Import => (tr("Importing Library"), trf("Copying the library of %s into this account.", &[&other_name])),
        Direction::Export => (tr("Exporting Library"), trf("Copying this account's library into %s.", &[&other_name])),
    };
    body.push_str("\n\n");
    body.push_str(&tr("If you stop, what was copied stays, and running the transfer again adds the rest."));
    let bar = gtk::ProgressBar::builder().show_text(true).text(progress_label(None)).build();
    let ad = adw::AlertDialog::new(Some(&heading), Some(&body));
    ad.set_extra_child(Some(&bar));
    ad.add_response("cancel", &tr("Stop"));
    ad.set_close_response("cancel");
    let cancelled = Arc::new(AtomicBool::new(false));
    let c = Arc::clone(&cancelled);
    ad.connect_response(None, move |_, _| c.store(true, Ordering::SeqCst));
    ad.present(Some(window));

    // The transfer reports from its worker thread; the bar follows it from the main loop.
    let progress: Arc<Mutex<Option<Progress>>> = Arc::default();
    let shown = Arc::clone(&progress);
    let last_us = Cell::new(None);
    let last = Cell::new(None);
    let ticker = bar.add_tick_callback(move |bar, clock| {
        let now = clock.frame_time();
        let dt_secs = last_us.replace(Some(now)).map_or(1.0 / 60.0, |prev| (now.saturating_sub(prev) as f64 / 1_000_000.0).clamp(0.0, 0.05));
        let current = *shown.lock().unwrap_or_else(PoisonError::into_inner);
        if last.replace(current) != current {
            bar.set_text(Some(&progress_label(current)));
            if let Some(p) = current.filter(|p| p.total > 0) {
                bar.set_fraction(p.done as f64 / p.total as f64);
            }
        }
        if current.is_none_or(|p| p.total == 0) {
            bar.set_pulse_step((dt_secs * 0.67).clamp(0.001, 0.1));
            bar.pulse();
        }
        glib::ControlFlow::Continue
    });

    let window = window.downgrade();
    glib::spawn_future_local(async move {
        let result = api::run(move || {
            library_transfer::transfer(&other, direction, &|p| *progress.lock().unwrap_or_else(PoisonError::into_inner) = Some(p), &|| cancelled.load(Ordering::SeqCst))
        })
        .await;
        ticker.remove();
        ad.force_close();
        drop(running);
        if direction == Direction::Import {
            // Even a stopped import may have written: the open page may list what changed.
            super::add_to_playlist::forget();
            router::invalidate_kept_pages();
            router::refresh();
        }
        let Some(window) = window.upgrade() else { return };
        match result {
            Ok(report) => present_report(&window, direction, &report),
            Err(e) => match e.downcast_ref::<CoreError>() {
                Some(CoreError::Cancelled(_)) => toast(&tr("Transfer stopped. Run it again to add the rest.")),
                // The core words the transfer's own failures, such as linking the same account twice, for the user.
                Some(CoreError::Other(message)) => present_failure(&window, message),
                _ => {
                    log::error!("transferring the library failed error={e:#}");
                    present_failure(&window, &tr("Could not transfer the library. What was copied stays, and running the transfer again adds the rest."));
                }
            },
        }
    });
}

fn progress_label(progress: Option<Progress>) -> String {
    match progress {
        Some(Progress { stage: Stage::Saving, done, total }) => trf("Saving %s of %s…", &[&done, &total]),
        Some(Progress { stage: Stage::Reading, done, .. }) if done > 0 => trf("Reading the libraries… %s items", &[&done]),
        _ => tr("Reading the libraries…"),
    }
}

fn count(singular: &str, plural: &str, n: usize) -> String {
    trn(singular, plural, i64::try_from(n).unwrap_or(i64::MAX), &[&n])
}

/// The report's text: what was added by kind, then what was skipped and what failed.
fn report_body(direction: Direction, report: &Report) -> String {
    let added: Vec<String> = [
        (report.tracks, "%d favourite track", "%d favourite tracks"),
        (report.albums, "%d favourite album", "%d favourite albums"),
        (report.artists, "%d favourite artist", "%d favourite artists"),
        (report.playlists, "%d playlist", "%d playlists"),
        (report.playlist_tracks, "%d track added to playlists", "%d tracks added to playlists"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, singular, plural)| count(singular, plural, n))
    .collect();
    let mut paragraphs = Vec::new();
    if added.is_empty() {
        if report.failed.is_empty() {
            paragraphs.push(tr("Nothing was missing."));
        }
    } else {
        let intro = match direction {
            Direction::Import => tr("Added to this account:"),
            Direction::Export => tr("Added to the other account:"),
        };
        paragraphs.push(format!("{intro}\n{}", added.join("\n")));
    }
    if report.already > 0 {
        paragraphs.push(count("%d item was already there.", "%d items were already there.", report.already));
    }
    if !report.failed.is_empty() {
        paragraphs.push(count("TIDAL refused %d item, such as one not available in that account's country:", "TIDAL refused %d items, such as ones not available in that account's country:", report.failed.len()));
    }
    paragraphs.join("\n\n")
}

fn present_report(window: &adw::ApplicationWindow, direction: Direction, report: &Report) {
    let heading = match direction {
        Direction::Import => tr("Library Imported"),
        Direction::Export => tr("Library Exported"),
    };
    let ad = adw::AlertDialog::new(Some(&heading), Some(&report_body(direction, report)));
    if !report.failed.is_empty() {
        let list = gtk::Label::builder().label(report.failed.join("\n")).selectable(true).focusable(false).xalign(0.0).wrap(true).margin_start(12).margin_end(12).margin_top(8).margin_bottom(8).build();
        let scroll = gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true).max_content_height(240).hscrollbar_policy(gtk::PolicyType::Never).css_classes(["card"]).build();
        ad.set_extra_child(Some(&scroll));
    }
    ad.add_response("close", &tr("Close"));
    ad.present(Some(window));
}

fn present_failure(window: &adw::ApplicationWindow, message: &str) {
    let ad = adw::AlertDialog::new(Some(&tr("Transfer Failed")), Some(message));
    ad.add_response("close", &tr("Close"));
    ad.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_lists_only_the_kinds_added() {
        let report = Report { tracks: 1, playlists: 2, already: 3, failed: vec!["A – B".into()], ..Report::default() };
        assert_eq!(
            report_body(Direction::Export, &report),
            "Added to the other account:\n1 favourite track\n2 playlists\n\n3 items were already there.\n\nTIDAL refused 1 item, such as one not available in that account's country:"
        );
    }

    #[test]
    fn a_refused_start_keeps_the_running_transfer_guarded() {
        let running = Running::start().expect("first start");
        assert!(Running::start().is_none());
        assert!(Running::start().is_none(), "a refused start released the guard");
        drop(running);
        assert!(Running::start().is_some());
    }

    #[test]
    fn empty_report_says_nothing_was_missing() {
        assert_eq!(report_body(Direction::Import, &Report::default()), "Nothing was missing.");
    }

    #[test]
    fn report_of_only_refusals_does_not_say_nothing_was_missing() {
        let report = Report { failed: vec!["A – B".into()], ..Report::default() };
        assert_eq!(report_body(Direction::Import, &report), "TIDAL refused 1 item, such as one not available in that account's country:");
    }
}
