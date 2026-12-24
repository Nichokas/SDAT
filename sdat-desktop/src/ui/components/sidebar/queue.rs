//! Port of `components/sidebar/queue`.
use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::tr;
use crate::player::{self, QueueKind};
use crate::ui::components::{Col, TrackList};
use crate::ui::dsl::{W, add_css, hstack, label, on_state, vstack};

const SCROLL_MARGIN: f64 = 75.0;
const MAX_SCROLL_SPEED: f64 = 4000.0;

fn empty_page() -> adw::StatusPage {
    adw::StatusPage::builder().title(tr("No Tracks in Queue")).icon_name("music-queue-empty-symbolic").vexpand(true).build()
}

fn entries(kind: QueueKind) -> &'static crate::signals::State<Vec<crate::model::Track>> {
    match kind {
        QueueKind::User => player::user_queue().entries(),
        QueueKind::Base => player::base_queue().entries(),
    }
}

/// Queue rows: cover, title and a remove button that calls `remove` with the row.
fn removable_tracklist(remove: impl Fn(usize) + Copy + 'static) -> TrackList {
    TrackList::new(vec![
        Col::cover(),
        Col::title_album(),
        Col::custom_widget_button(move |_, pos| {
            let b = gtk::Button::from_icon_name("user-trash-symbolic").tooltip(&tr("Remove Track from Queue")).class("flat").class("queue-remove").mend(10);
            b.connect_clicked(move |_| {
                if let Some(pos) = pos.get() {
                    remove(pos);
                }
            });
            b.upcast()
        }),
    ])
}

fn queue_tracklist(kind: QueueKind) -> TrackList {
    let list = removable_tracklist(move |pos| {
        if crate::live::refuses_offline() {
            return;
        }
        let r = match kind {
            QueueKind::User => player::remove_from_user_queue(pos),
            QueueKind::Base => player::base_queue().remove_at(pos),
        };
        if let Err(e) = r {
            log::warn!("failed to remove track from queue: {e}");
        }
    });
    list.set_click_handler(move |_, pos| player::skip_through_queue(kind, pos));
    list.bind_tracks(entries(kind));
    list.set_reorder_callback(Some(Box::new(move |src, dst, _| {
        if crate::live::refuses_offline() {
            return;
        }
        match kind {
            QueueKind::User => player::user_queue_moved(src, dst),
            QueueKind::Base => player::base_queue().move_entry(src, dst),
        }
    })));
    list
}

/// Scrolls on the display frame clock, only while something is dragged near an edge.
pub fn scroll_while_dragging(sw: &gtk::ScrolledWindow) {
    let speed = Rc::new(Cell::new(0.0));
    let tick = Rc::new(Cell::new(None));
    let motion = gtk::DropControllerMotion::new();
    let (speed_cb, tick_cb, sw_weak) = (Rc::clone(&speed), Rc::clone(&tick), sw.downgrade());
    motion.connect_motion(move |_, _, y| {
        let Some(sw) = sw_weak.upgrade() else { return };
        let height = f64::from(sw.height());
        let next_speed = if y < SCROLL_MARGIN {
            (SCROLL_MARGIN - y) / SCROLL_MARGIN * -MAX_SCROLL_SPEED
        } else if height - y < SCROLL_MARGIN {
            (SCROLL_MARGIN - (height - y)) / SCROLL_MARGIN * MAX_SCROLL_SPEED
        } else {
            0.0
        };
        speed_cb.set(next_speed);
        if next_speed != 0.0 {
            let id = tick_cb.take().unwrap_or_else(|| {
                let speed = Rc::clone(&speed_cb);
                let tick = Rc::clone(&tick_cb);
                let last_us = Cell::new(None);
                sw.add_tick_callback(move |sw, clock| {
                    let cur_speed = speed.get();
                    if cur_speed == 0.0 {
                        tick.set(None);
                        return glib::ControlFlow::Break;
                    }
                    let now = clock.frame_time();
                    let dt_secs = last_us
                        .replace(Some(now))
                        .map_or(1.0 / 60.0, |prev| (now.saturating_sub(prev) as f64 / 1_000_000.0).clamp(0.0, 0.05));
                    let adj = sw.vadjustment();
                    adj.set_value(adj.value() + cur_speed * dt_secs);
                    glib::ControlFlow::Continue
                })
            });
            tick_cb.set(Some(id));
        } else if let Some(id) = tick_cb.take() {
            id.remove();
        }
    });
    motion.connect_leave(move |_| {
        speed.set(0.0);
        if let Some(id) = tick.take() {
            id.remove();
        }
    });
    sw.add_controller(motion);
}

/// A guest's view of the host's queue after the playing track; edits go to the host.
fn guest_queue_list(editable: bool) -> gtk::ScrolledWindow {
    let list = if editable {
        let list = removable_tracklist(crate::live::user_remove_up_next);
        list.set_reorder_callback(Some(Box::new(|src, dst, _| crate::live::user_move_up_next(src, dst))));
        list
    } else {
        TrackList::new(vec![Col::cover(), Col::title_album()])
    };
    list.set_click_handler(|_, _| {});
    list.bind_tracks(crate::live::guest_up_next());
    let sw = gtk::ScrolledWindow::new().hmargin(12).vexp(true);
    sw.set_child(Some(list.widget()));
    scroll_while_dragging(&sw);
    sw.connect_destroy(move |_| {
        let _keep_alive = &list;
    });
    sw
}

fn queue_list() -> gtk::ScrolledWindow {
    let user = queue_tracklist(QueueKind::User);
    let base = queue_tracklist(QueueKind::Base);
    // The rest of the playing list that is not loaded yet shows as placeholder
    // rows; scrolling onto them loads the next page.
    base.on_placeholder_shown(|_| player::feed(true));
    let b = base.downgrade();
    let sub = player::list_unloaded().on(move |n| {
        let Some(b) = b.upgrade() else { return true };
        b.set_placeholders(*n);
        crate::signals::CONTINUE
    });
    base.widget().connect_destroy(move |_| player::list_unloaded().unsubscribe(sub));
    let user_w = user.widget().clone().background("alpha(var(--view-bg-color), 0.9)").corner_radius(10).mbottom(10);
    let content = vstack(&[&user_w, base.widget()]).valign(gtk::Align::Start);
    let sw = gtk::ScrolledWindow::new().hmargin(12).vexp(true);
    sw.set_child(Some(&content));
    scroll_while_dragging(&sw);
    // Keep the tracklists alive with the scrolled window.
    sw.connect_destroy(move |_| {
        let _keep_alive = (&user, &base);
    });
    sw
}

/// The title of the list, with where it plays from, and Listen Together.
fn heading() -> gtk::Box {
    let from = label("").class("caption").class("dimmed").halign(gtk::Align::Start);
    from.set_ellipsize(gtk::pango::EllipsizeMode::End);
    on_state(player::source_changed(), &from, |from, source| {
        from.set_visible(source.is_some());
        from.set_text(&source.as_ref().map_or_default(crate::model::PlaybackSource::title));
    });
    let title = label(&tr("Queue")).class("title-4").halign(gtk::Align::Start);
    let texts = vstack(&[title.upcast_ref(), from.upcast_ref()]).hexp(true).valign(gtk::Align::Center);
    hstack(&[texts.upcast_ref(), super::live::new_button().valign(gtk::Align::Center).upcast_ref()]).hmargin(22).mbottom(6)
}

pub fn new_queue() -> gtk::Box {
    add_css(include_str!("../queue.css"));
    let mini = super::mini_player();
    on_state(player::track_changed(), &mini, |m, t| m.set_visible(t.is_some()));
    let bin = adw::Bin::new();
    let list: Rc<std::cell::RefCell<Option<gtk::ScrolledWindow>>> = Rc::default();
    let guest_list: Rc<std::cell::RefCell<Option<gtk::ScrolledWindow>>> = Rc::default();
    let editable_guest_list: Rc<std::cell::RefCell<Option<gtk::ScrolledWindow>>> = Rc::default();
    let update = move |bin: &adw::Bin| {
        // A guest's own queues stay empty: it shows the host's instead.
        let (sw, make, filled): (_, fn() -> gtk::ScrolledWindow, _) = if crate::live::phase().get().is_guest() {
            let filled = crate::live::guest_up_next().with(|t| !t.is_empty());
            if crate::live::can_edit_shared_queue() && crate::live::guest_queue_complete().get() {
                (&editable_guest_list, || guest_queue_list(true), filled)
            } else {
                (&guest_list, || guest_queue_list(false), filled)
            }
        } else {
            (&list, queue_list, !player::user_queue().is_empty() || !player::base_queue().is_empty())
        };
        if filled {
            let sw = sw.borrow_mut().get_or_insert_with(make).clone();
            if bin.child().as_ref() != Some(sw.upcast_ref()) {
                bin.set_child(Some(&sw));
            }
        } else {
            bin.set_child(Some(&empty_page()));
        }
    };
    let update = Rc::new(update);
    let u = Rc::clone(&update);
    on_state(player::user_queue().entries(), &bin, move |b, _| u(b));
    let u = Rc::clone(&update);
    on_state(player::base_queue().entries(), &bin, move |b, _| u(b));
    let u = Rc::clone(&update);
    on_state(crate::live::guest_up_next(), &bin, move |b, _| u(b));
    let u = Rc::clone(&update);
    on_state(crate::live::guest_control(), &bin, move |b, _| u(b));
    let u = Rc::clone(&update);
    on_state(crate::live::guest_queue_complete(), &bin, move |b, _| u(b));
    on_state(crate::live::phase(), &bin, move |b, _| update(b));
    vstack(&[mini.upcast_ref(), heading().upcast_ref(), bin.upcast_ref()])
}
