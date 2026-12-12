//! Port of `internal/ui/routes` and `internal/ui/pages`.
mod favourites;
mod stats;

use std::cell::{Cell, OnceCell};
use std::rc::Rc;
use std::sync::{Arc, PoisonError};

use adw::prelude::*;
use chrono::{DateTime, Datelike, Days, Local, Months, NaiveDate, TimeZone, Utc};

use crate::i18n::{tr, trf};
use crate::model::{self, PlaybackSource, PlaylistInfo, Track};
use crate::router::{self, Response};
use crate::service::{self, Paginator, SearchTarget, SharedPaginator};
use crate::cache;
use crate::ui::components::horizontal_list::HorizontalList;
use crate::ui::components::tracklist::{Col, TrackList};
use crate::ui::components::playlist_edit::{self, Change};
use crate::ui::components::reorder::Reorder;
use crate::ui::components::sort_menu::{self, Choice, Sorted};
use crate::ui::components::{self as comp, RowTitle, media_card, tracklist_header};
use crate::ui::dsl::{W, vstack, label, spacing, hstack, clamp, on_signal, spacer};
use crate::{api, imgutil, player, secrets};
use tonearm_core::error::{CoreError, CoreResult};
use tonearm_core::sort::{AlbumSort, ArtistSort, CollectionKey, Order, PlaylistSort, TrackSort};

pub fn register() {
    router::register("home", |_| home());
    router::register("explore", |_| explore("explore".into()));
    router::register("explore/:page", |a| explore(a[0].clone()));
    router::register("album/:id", |a| album(a[0].clone()));
    router::register("artist/:id", |a| artist(a[0].clone()));
    router::register("playlist/:id", |a| playlist(a[0].clone()));
    router::register("feed", |_| feed());
    router::register("search", |_| async { search() });
    register_search_filter("albums", search_albums);
    register_search_filter("artists", search_artists);
    register_search_filter("playlists", search_playlists);
    register_search_filter("tracks", search_tracks);
    router::register("my-collection", |_| my_collection());
    router::register("my-collection/albums", |_| my_albums());
    router::register("my-collection/artists", |_| my_artists());
    router::register("my-collection/playlists", |_| my_playlists());
    router::register("my-collection/tracks", |_| favourites::my_tracks());
    stats::register();
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let s = gtk::ScrolledWindow::new();
    s.set_child(Some(child));
    // External: still scrolls (wheel, touchpad, keyboard, kinetic) and keeps the
    // vadjustment working for scroll-to-load, but draws no scrollbar/indicator.
    s.set_policy(gtk::PolicyType::Never, gtk::PolicyType::External);
    s
}

fn toast(msg: &str) {
    player::toasts().notify(&msg.to_string());
}

/// Spawns a player future, toasting and logging on failure.
fn play(fut: impl std::future::Future<Output = anyhow::Result<()>> + 'static, toast_msg: String, log_msg: &'static str) {
    if crate::live::refuses_offline() {
        return;
    }
    glib::spawn_future_local(async move {
        if let Err(e) = fut.await {
            toast(&toast_msg);
            log::error!("{log_msg} error={e:#}");
        }
    });
}

// ------------------------------------------------------------------ pages

/// How many viewport heights ahead of the end we keep loaded. Go loaded at 80%
/// of the content, which left the spinner visible on long lists.
const PREFETCH_SCREENS: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageState {
    Ready,
    Loading,
    Paused,
    Done,
}

fn should_fetch(state: PageState, all: bool, value: f64, page: f64, upper: f64) -> bool {
    state == PageState::Ready && (all || upper - (value + page) <= PREFETCH_SCREENS * page.max(1.0))
}

struct PageLoader {
    state: Cell<PageState>,
    adjustment: glib::WeakRef<gtk::Adjustment>,
    retry: adw::Banner,
}

impl PageLoader {
    fn new(scroll: &gtk::ScrolledWindow) -> Rc<Self> {
        let retry = adw::Banner::new(&tr("Error loading collection"));
        retry.set_button_label(Some(&tr("Try Again")));
        Rc::new(Self { state: Cell::new(PageState::Ready), adjustment: scroll.vadjustment().downgrade(), retry })
    }

    fn connect(self: &Rc<Self>, wants_all: impl Fn() -> bool + 'static, more: impl Fn(Rc<Self>) + 'static) {
        let Some(adj) = self.adjustment.upgrade() else { return };
        let loader = Rc::clone(self);
        let check = Rc::new(move |adj: &gtk::Adjustment, manual: bool| {
            if manual {
                if loader.state.get() != PageState::Paused { return; }
            } else if !should_fetch(loader.state.get(), wants_all(), adj.value(), adj.page_size(), adj.upper()) {
                return;
            }
            loader.state.set(PageState::Loading);
            loader.retry.set_revealed(false);
            more(Rc::clone(&loader));
        });
        let retry = Rc::downgrade(&check);
        let scroll = self.adjustment.clone();
        self.retry.connect_button_clicked(move |_| {
            if let (Some(check), Some(adj)) = (retry.upgrade(), scroll.upgrade()) {
                check(&adj, true);
            }
        });
        let changed = Rc::clone(&check);
        adj.connect_value_changed(move |adj| changed(adj, false));
        adj.connect_changed(move |adj| check(adj, false));
        let loader = Rc::clone(self);
        glib::idle_add_local_once(move || loader.check());
    }

    fn check(&self) {
        if let Some(adj) = self.adjustment.upgrade() {
            adj.emit_by_name::<()>("changed", &[]);
        }
    }

    fn finish(&self, more: bool) {
        if self.state.get() == PageState::Done { return; }
        self.state.set(if more { PageState::Ready } else { PageState::Done });
        if more { self.check(); } else { self.retry.set_revealed(false); }
    }

    fn failed(self: Rc<Self>, error: &anyhow::Error) {
        if self.state.get() == PageState::Done { return; }
        if matches!(error.downcast_ref::<CoreError>(), Some(CoreError::RepeatedCursor)) {
            self.state.set(PageState::Paused);
            self.retry.set_revealed(true);
        } else {
            glib::timeout_add_local_once(std::time::Duration::from_secs(5), move || self.finish(true));
        }
    }

    fn page(&self, scroll: &gtk::ScrolledWindow) -> gtk::Widget {
        scroll.set_vexpand(true);
        vstack(&[scroll.upcast_ref(), self.retry.upcast_ref()]).upcast()
    }
}

fn retry_cursor<T>(mut fetch: impl FnMut() -> CoreResult<T>) -> CoreResult<T> {
    match fetch() {
        Err(CoreError::RepeatedCursor) => fetch(),
        result => result,
    }
}

#[cfg(test)]
mod pagination_tests {
    use super::{PageLoader, PageState, should_fetch};

    #[test]
    fn playback_drains_scrolled_pages_even_after_the_final_page() -> anyhow::Result<()> {
        use crate::api::openapi::{LinksMeta, Relationships};
        let mut pages = ["first", "second", "third", "last"].into_iter().peekable();
        let mut paginator = super::Paginator::new(Box::new(move |_| {
            let mut page = Relationships::default();
            page.links.self_ = pages.next().expect("no fetch after EOF").into();
            page.links.meta = Some(LinksMeta { next_cursor: pages.peek().map(|p| (*p).into()) });
            Ok(page)
        }), Box::new(|page| vec![page.links.self_.clone()]));

        let strings = |loaded: &[String], skip: usize| loaded[skip..].to_vec();
        paginator.next_page()?; // Initial playback snapshot.
        paginator.next_page()?; // Scroll ahead.
        assert_eq!(super::next_queue_batch(&mut paginator, strings, 1)?, (vec!["second".to_string()], true));
        paginator.next_page()?;
        paginator.next_page()?;
        assert_eq!(super::next_queue_batch(&mut paginator, strings, 2)?, (vec!["third".to_string(), "last".to_string()], false));
        assert_eq!(super::next_queue_batch(&mut paginator, strings, 4)?, (vec![], false));
        Ok(())
    }

    #[test]
    fn paginated_playback_keeps_repeated_tracks() -> anyhow::Result<()> {
        use super::{Track, page_feeder, player, rows_after, service};
        use crate::api::openapi::{LinksMeta, Relationships};

        let _session = crate::secrets::session_for_test();
        let track = |id: &str| {
            let mut track = Track::default();
            track.info.id = id.into();
            track
        };
        for shuffled in [false, true] {
            let mut pages = [("", "A,B,C", Some("next")), ("next", "rejected", Some("next")), ("next", "A,D,D", None)].into_iter();
            let mut paginator = super::Paginator::new(
                Box::new(move |cursor| {
                    let (expected, tracks, next) = pages.next().expect("no fetch after EOF");
                    assert_eq!(cursor, expected);
                    let mut page = Relationships::default();
                    page.links.self_ = tracks.into();
                    page.links.meta = Some(LinksMeta { next_cursor: next.map(str::to_owned) });
                    Ok(page)
                }),
                Box::new(move |page| page.links.self_.split(',').map(track).collect()),
            );
            let queue = player::base_queue();
            let first = paginator.next_page()?;
            let loaded = first.len();
            queue.clear();
            queue.set(first);
            let active = queue.pop().unwrap();
            let occurrence = queue.current_occurrence(&active).unwrap();
            if shuffled {
                queue.shuffle(active.id(), &[]);
            }
            let ids = || queue.entries().with(|rows| rows.iter().map(|row| row.id().to_owned()).collect::<Vec<_>>());
            let before = ids();
            let feeder = page_feeder(None, service::shared(paginator), rows_after, player::list_generation(), Some(loaded));
            let context = glib::MainContext::new();
            let (send, recv) = async_channel::bounded(1);
            let more = context.block_on(async {
                feeder(std::rc::Rc::new(move |more| send.try_send(more).unwrap()));
                recv.recv().await
            })?;

            assert!(!more);
            assert!(occurrence.ptr_eq(&queue.current_occurrence(&active).unwrap()));
            assert_eq!(queue.is_shuffled(), shuffled);
            if shuffled {
                assert_eq!(ids().into_iter().filter(|id| id == "B" || id == "C").collect::<Vec<_>>(), before);
                let mut current = ids();
                current.sort_unstable();
                assert_eq!(current, ["A", "B", "C", "D", "D"]);
                queue.restore();
            }
            assert_eq!(ids(), ["B", "C", "A", "D", "D"]);
        }
        Ok(())
    }

    #[test]
    fn a_filtered_queue_goes_on_past_pages_with_none_of_its_rows() -> anyhow::Result<()> {
        use super::{Batch, Track, next_rows, service};
        use crate::api::openapi::{LinksMeta, Relationships};

        let _session = crate::secrets::session_for_test();
        let mut pages = ["A", "b", "", "C", "d"].into_iter().peekable();
        let pages = service::shared(super::Paginator::new(
            Box::new(move |_| {
                let mut page = Relationships::default();
                page.links.self_ = pages.next().expect("no fetch after EOF").into();
                page.links.meta = Some(LinksMeta { next_cursor: pages.peek().map(|row| format!("page-{row}")) });
                Ok(page)
            }),
            Box::new(|page| page.links.self_.chars().map(|c| c.to_string()).collect()),
        ));
        let rows = |loaded: &[String], skip: usize| {
            let upper = loaded.iter().filter(|id| id.chars().all(char::is_uppercase)).skip(skip);
            upper.map(|id| {
                let mut track = Track::default();
                track.info.id = id.clone();
                track
            }).collect::<Vec<_>>()
        };
        let context = glib::MainContext::new();
        let session = crate::secrets::session_generation();
        let first = context.block_on(next_rows(&pages, &rows, 0, None, session))?.expect("same account");
        assert_eq!((first.queue.len(), first.more), (1, true));

        let feeder = super::page_feeder(None, std::sync::Arc::clone(&pages), rows, super::player::list_generation(), Some(1));
        let queue = super::player::base_queue();
        queue.clear();
        queue.set(first.queue);
        let feed = || {
            let (send, recv) = async_channel::bounded(1);
            context.block_on(async {
                feeder(std::rc::Rc::new(move |more| send.try_send(more).unwrap()));
                recv.recv().await
            })
        };
        assert!(feed()?);
        let ids = || queue.entries().with(|rows| rows.iter().map(|row| row.id().to_owned()).collect::<Vec<_>>());
        assert_eq!(ids(), ["A", "C"]);
        assert!(!feed()?);
        assert_eq!(ids(), ["A", "C"]);

        let Batch { queue, more, list } = context.block_on(next_rows(&pages, &rows, 1, Some(0), session))?.expect("same account");
        assert_eq!((queue.len(), more, list.len()), (1, false, 2));
        assert!(context.block_on(next_rows(&pages, &rows, 0, None, session + 1))?.is_none(), "a past session gets nothing");
        Ok(())
    }

    #[test]
    fn a_queue_gets_no_page_of_a_past_account() -> anyhow::Result<()> {
        use crate::api::openapi::Relationships;

        let _session = crate::secrets::session_for_test();
        let (asked, asks) = std::sync::mpsc::sync_channel(1);
        let (answer, hold) = async_channel::bounded::<()>(1);
        let pages = super::service::shared(super::Paginator::new(
            Box::new(move |_| {
                asked.send(()).expect("the test waits");
                hold.recv_blocking().expect("an answer");
                Ok(Relationships::default())
            }),
            Box::new(|_| vec![super::Track::default()]),
        ));
        let context = glib::MainContext::new();
        let mut loading = Box::pin(super::next_rows(&pages, &super::rows_after, 0, None, crate::secrets::session_generation()));
        context.block_on(std::future::poll_fn(|cx| {
            assert!(loading.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        }));
        asks.recv()?;
        // Signing out waits for the request that is under way.
        let change = std::thread::spawn(crate::secrets::bump_session_for_test);
        answer.send_blocking(())?;
        change.join().expect("changed");
        assert!(context.block_on(loading)?.is_none());
        Ok(())
    }

    #[test]
    fn fetches_only_when_close_to_the_end() {
        // 600px viewport at the top of 10000px of content: far from the end.
        assert!(!should_fetch(PageState::Ready, false, 0.0, 600.0, 10_000.0));
        assert!(should_fetch(PageState::Ready, true, 0.0, 600.0, 10_000.0));
        // Within three screens of the end: prefetch.
        assert!(should_fetch(PageState::Ready, false, 7_700.0, 600.0, 10_000.0));
        // Content shorter than the viewport.
        assert!(should_fetch(PageState::Ready, false, 0.0, 600.0, 300.0));
        // Just opened, first page fills 2 screens: prefetch the next one.
        assert!(should_fetch(PageState::Ready, false, 0.0, 600.0, 1_200.0));
    }

    #[test]
    fn single_flight_and_stops_at_end() {
        for state in [PageState::Loading, PageState::Paused, PageState::Done] {
            assert!(!should_fetch(state, false, 0.0, 600.0, 300.0));
            assert!(!should_fetch(state, true, 0.0, 600.0, 300.0));
        }
    }

    #[test]
    fn unrealized_viewport_still_fetches_small_content() {
        assert!(should_fetch(PageState::Ready, false, 0.0, 0.0, 0.0));
    }

    #[test]
    fn a_closed_page_stops_retrying_and_releases_the_list() {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;

        crate::ui::components::tracklist::run_gtk_test(|| {
            let list = super::TrackList::new(vec![super::Col::duration()]);
            list.add_track(super::Track::default());
            let weak_list = list.downgrade();
            let sw = super::tracklist_scroller(&list, 0);
            let probe = Rc::new(());
            let weak_probe = Rc::downgrade(&probe);
            let calls = Rc::new(Cell::new(0usize));
            let pending = Rc::new(RefCell::new(None));
            let (lw, count, captured) = (list.downgrade(), Rc::clone(&calls), Rc::clone(&pending));
            PageLoader::new(&sw).connect(|| false, move |loader| {
                let _ = Rc::strong_count(&probe);
                count.set(count.get() + 1);
                if lw.upgrade().is_none() {
                    return loader.finish(false);
                }
                *captured.borrow_mut() = Some(loader);
            });
            let ctx = glib::MainContext::default();
            while ctx.iteration(false) {}
            assert_eq!(calls.get(), 1);
            let loader = pending.borrow_mut().take().expect("initial fetch started");
            drop(list);
            assert!(weak_list.upgrade().is_some(), "tracklist dropped while scrolled window is alive");
            drop(sw);
            assert!(weak_list.upgrade().is_none(), "tracklist leaked through the scroll handler");
            assert!(weak_probe.upgrade().is_none(), "scroll handler leaked while retry callback is pending");
            loader.finish(true);
            while ctx.iteration(false) {}
            assert_eq!(calls.get(), 1, "closed page retried after finish(true)");
        });
    }

    #[test]
    fn retry_resumes_at_the_rejected_cursor_and_rearms_scrolling() {
        use adw::prelude::*;
        use crate::api::openapi::{LinksMeta, Relationships};
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

        crate::ui::components::tracklist::run_gtk_test(|| {
            let calls = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&calls);
            let paginator = super::Paginator::new(
                Box::new(move |cursor| {
                    let step = count.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(cursor, ["", "next", "next", "next", "last"][step]);
                    let mut page = Relationships::default();
                    let next = ["next", "next", "next", "last", ""][step];
                    page.links.meta = Some(LinksMeta { next_cursor: Some(next.into()) });
                    Ok(page)
                }),
                Box::new(|_| vec![super::Track::default()]),
            );
            let context = glib::MainContext::default();
            let super::TrackPage { page, list, scroll } = context
                .block_on(super::paginated_tracklist_page(crate::service::shared(paginator), vec![super::Col::duration()], 0, None, None))
                .expect("opens");
            let retry = page.last_child().and_then(|child| child.downcast::<adw::Banner>().ok()).expect("missing retry banner");
            wait(|| retry.is_revealed());
            scroll.vadjustment().emit_by_name::<()>("changed", &[]);
            while context.iteration(false) {}
            assert_eq!(calls.load(Ordering::SeqCst), 3);
            assert_eq!(list.len(), 1);
            retry.emit_by_name::<()>("button-clicked", &[]);
            wait(|| list.len() == 3);
            assert_eq!(calls.load(Ordering::SeqCst), 5);
            assert!(!retry.is_revealed());
        });
    }

    pub(super) fn wait(done: impl Fn() -> bool) {
        use std::time::{Duration, Instant};
        let (ctx, start) = (glib::MainContext::default(), Instant::now());
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "it never happens");
            if !ctx.iteration(false) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn paginated_tracklist_page_releases_list_when_dropped() {
        use crate::api::openapi::{LinksMeta, Relationships};

        crate::ui::components::tracklist::run_gtk_test(|| {
            let mut first = true;
            let paginator = super::Paginator::new(
                Box::new(move |_| {
                    if std::mem::take(&mut first) {
                        let mut page = Relationships::default();
                        page.links.meta = Some(LinksMeta { next_cursor: Some("page-2".into()) });
                        Ok(page)
                    } else {
                        Err(tonearm_core::error::CoreError::Other("boom".into()))
                    }
                }),
                Box::new(|_| vec![super::Track::default()]),
            );
            let ctx = glib::MainContext::default();
            let super::TrackPage { page, list, .. } = ctx
                .block_on(super::paginated_tracklist_page(crate::service::shared(paginator), vec![super::Col::duration()], 0, None, None))
                .expect("paginated tracklist page");
            let weak_list = list.downgrade();
            drop(list);
            assert!(weak_list.upgrade().is_some(), "tracklist dropped while scrolled window is alive");
            drop(page);
            assert!(weak_list.upgrade().is_none(), "paginated tracklist leaked after closing");
        });
    }
}

/// A media card centred in its place in a card page, which goes when the card is hidden.
fn card_place(card: &gtk::Button) -> gtk::CenterBox {
    let place = gtk::CenterBox::new();
    place.set_center_widget(Some(card));
    card.bind_property("visible", &place, "visible").sync_create().build();
    place
}

/// Port of `NewPaginatedMediaCardPage`.
async fn paginated_media_card_page<T: Clone + Send + 'static>(p: Paginator<T>, factory: fn(&T) -> gtk::Button) -> anyhow::Result<gtk::Widget> {
    Ok(paginated_media_cards(p, factory).await?.0)
}

/// The card page and the box of its cards.
async fn paginated_media_cards<T: Clone + Send + 'static>(p: Paginator<T>, factory: fn(&T) -> gtk::Button) -> anyhow::Result<(gtk::Widget, adw::WrapBox)> {
    let pages = Arc::new(std::sync::Mutex::new(p.into_stream()));
    let next_page = move || {
        let pages = Arc::clone(&pages);
        api::run(move || {
            let mut pages = pages.lock().unwrap_or_else(PoisonError::into_inner);
            retry_cursor(|| pages.next_page())
        })
    };
    let first = next_page().await?.unwrap_or_default();
    let list = adw::WrapBox::new().vmargin(20).hmargin(40).valign(gtk::Align::Start);
    list.set_justify(adw::JustifyMode::Fill);
    list.set_justify_last_line(true);
    let add = move |list: &adw::WrapBox, items: &[T]| {
        for i in items {
            list.append(&card_place(&factory(i)));
        }
    };
    // Later pages are appended a few cards per main-loop iteration to avoid jank.
    let add_batched = move |list: &adw::WrapBox, items: Vec<T>, loader: Rc<PageLoader>| {
        const BATCH: usize = 12;
        let lw = list.downgrade();
        let mut rest = items.into_iter();
        glib::idle_add_local(move || {
            let chunk: Vec<T> = rest.by_ref().take(BATCH).collect();
            match lw.upgrade() {
                Some(l) if !chunk.is_empty() => {
                    add(&l, &chunk);
                    glib::ControlFlow::Continue
                }
                upgraded => {
                    loader.finish(upgraded.is_some());
                    glib::ControlFlow::Break
                }
            }
        });
    };
    add(&list, &first);
    let sw = scrolled(&comp::main_content(&list));
    let lw = list.downgrade();
    let loader = PageLoader::new(&sw);
    loader.connect(|| false, move |loader| {
        let pending = next_page();
        let lw = lw.clone();
        glib::spawn_future_local(async move {
            match pending.await {
                Ok(None) => loader.finish(false),
                Ok(Some(items)) => match lw.upgrade() {
                    Some(l) => add_batched(&l, items, loader),
                    None => loader.finish(false),
                },
                Err(e) => {
                    log::error!("loading next page failed error={e:#}");
                    loader.failed(&e);
                }
            }
        });
    });
    Ok((loader.page(&sw), list))
}

/// Port of `NewPaginatedTracklistPage`. Returns the scrolled window and the list.
///
/// With a `cache` job, a cached list shows instantly and is revalidated in the
/// background; otherwise pages load with foreground priority and the complete
/// list is cached once the last page arrives.
/// Appends the paginator's items the list doesn't show yet. Idempotent, so the
/// scroll loader and a click-triggered full fetch can't duplicate rows.
fn append_loaded_tracks(list: &TrackList, start: usize, tracks: &[Track]) {
    for t in tracks.iter().skip(list.len().saturating_sub(start)).cloned() {
        list.add_track(t);
    }
}

/// Clicking a row plays the list from it right away with what is loaded; more
/// pages are fetched lazily (off the main thread) as the queue runs low and
/// appended to both the list and the play queue.
fn play_whole_list_on_click(list: &TrackList, p: Option<SharedPaginator<Track>>, source: impl Fn() -> PlaybackSource + 'static) {
    list.set_list_click_handler(move |l, t, pos| {
        let tracks = l.tracks();
        let initial_count = tracks.len();
        let Some(generation) = player::play_list_from(source(), tracks, t, pos) else { return };
        if let Some(p) = &p {
            player::set_list_feeder(generation, page_feeder(Some(l.downgrade()), Arc::clone(p), rows_after, generation, Some(initial_count)));
        }
    });
}

/// The favourites list size comes from the (cached) favourite id list.
fn set_favourites_total(generation: u64) {
    glib::spawn_future_local(async move {
        match api::run(|| crate::state::TRACKS.get().map(|ids| ids.len())).await {
            Ok(n) => player::set_list_total(generation, n),
            Err(e) => log::warn!("could not get the favourite track count error={e:#}"),
        }
    });
}

/// The rows of a list that shows every track of its pages, after the first `skip`.
fn rows_after(tracks: &[Track], skip: usize) -> Vec<Track> {
    tracks.get(skip..).unwrap_or_default().to_vec()
}

/// The rows after the first `queued`: the ones that scrolling has loaded since the queue last
/// asked, or else the ones of the next page.
fn next_queue_batch<T: Clone, R>(p: &mut Paginator<T>, rows: impl Fn(&[T], usize) -> Vec<R>, queued: usize) -> CoreResult<(Vec<R>, bool)> {
    let mut pending = rows(p.items(), queued);
    if pending.is_empty() && !p.is_consumed() {
        retry_cursor(|| p.next_page())?;
        pending = rows(p.items(), queued);
    }
    Ok((pending, !p.is_consumed()))
}

struct Batch {
    queue: Vec<Track>,
    more: bool,
    /// The rows after the first `shown`.
    list: Vec<Track>,
}

/// [`next_queue_batch`] off the main thread, or `None` if the account is not the one of `session`.
async fn next_rows<T: Clone + Send + 'static>(
    p: &SharedPaginator<T>,
    rows: &(impl Fn(&[T], usize) -> Vec<Track> + Clone + Send + 'static),
    queued: usize,
    shown: Option<usize>,
    session: u64,
) -> anyhow::Result<Option<Batch>> {
    let (p, rows) = (Arc::clone(p), rows.clone());
    let batch = api::run(move || secrets::with_session(session, || {
        let mut p = p.lock().unwrap_or_else(PoisonError::into_inner);
        let (queue, more) = next_queue_batch(&mut p, &rows, queued)?;
        Ok(Batch { queue, more, list: shown.map_or_default(|n| rows(p.items(), n)) })
    })).await?;
    Ok(batch.filter(|_| secrets::session_generation() == session))
}

/// Plays the list that `rows` makes of the pages, from its start, and loads the rest lazily.
/// Returns the queue generation, or `None` if the account changed.
async fn play_rows<T: Clone + Send + 'static>(
    source: PlaybackSource,
    p: SharedPaginator<T>,
    rows: impl Fn(&[T], usize) -> Vec<Track> + Clone + Send + 'static,
) -> anyhow::Result<Option<u64>> {
    let session = secrets::session_generation();
    let (mut tracks, mut more) = (Vec::new(), true);
    while more && !tracks.iter().any(|t: &Track| t.info.streamable) {
        let Some(batch) = next_rows(&p, &rows, tracks.len(), None, session).await? else { return Ok(None) };
        tracks.extend(batch.queue);
        more = batch.more;
    }
    let loaded = tracks.len();
    player::play_tracklist(source, tracks, player::ListStart::InOrder(0)).await?;
    let generation = player::list_generation();
    if more {
        player::set_list_feeder(generation, page_feeder(None, p, rows, generation, Some(loaded)));
    }
    Ok(Some(generation))
}

/// A [`player::ListFeeder`] that loads the next page of `p`, shows it in the
/// list (if still open) and appends it to the queue of list `generation`.
/// An independently fetched preview has no offset into `p`, so it can overlap
/// the fetched pages.
fn page_feeder<T: Clone + Send + 'static>(
    list: Option<crate::ui::components::tracklist::WeakTrackList>,
    p: SharedPaginator<T>,
    rows: impl Fn(&[T], usize) -> Vec<Track> + Clone + Send + 'static,
    generation: u64,
    initial_count: Option<usize>,
) -> player::ListFeeder {
    let session = secrets::session_generation();
    let queued = Rc::new(Cell::new(initial_count.unwrap_or_default()));
    let overlaps = initial_count.is_none();
    Rc::new(move |done| {
        let (list, p, rows, queued) = (list.clone(), Arc::clone(&p), rows.clone(), Rc::clone(&queued));
        glib::spawn_future_local(async move {
            let list = list.as_ref().and_then(crate::ui::components::tracklist::WeakTrackList::upgrade);
            let start = list.as_ref().map(TrackList::len);
            let batch = loop {
                match next_rows(&p, &rows, queued.get(), start, session).await {
                    Ok(Some(batch)) if batch.queue.is_empty() && batch.more => {}
                    Ok(Some(batch)) => break batch,
                    Ok(None) => return done(false),
                    Err(e) => {
                        log::error!("loading more of the playing list failed, keeping what we have error={e:#}");
                        return done(false);
                    }
                }
            };
            if let (Some(l), Some(start)) = (list, start) {
                append_loaded_tracks(&l, start, &batch.list);
            }
            queued.set(queued.get() + batch.queue.len());
            let alive = player::extend_list(generation, batch.queue, overlaps);
            done(alive && batch.more);
        });
    })
}

struct TrackPage {
    page: gtk::Widget,
    scroll: gtk::ScrolledWindow,
    list: TrackList,
}

async fn paginated_tracklist_page(p: SharedPaginator<Track>, columns: Vec<Col>, margin: i32, cache: Option<cache::Job>, source: Option<PlaybackSource>) -> anyhow::Result<TrackPage> {
    let key = cache.as_ref().map(cache::Job::key);
    if let (Some(job), Some(cached)) = (cache, key.as_deref().and_then(cache::get)) {
        let list = TrackList::new(columns);
        for t in cached.iter().cloned() {
            list.add_track(t);
        }
        if let Some(s) = source {
            play_whole_list_on_click(&list, None, move || s.clone());
        }
        let sw = tracklist_scroller(&list, margin);
        revalidate(job, cached, &list);
        return Ok(TrackPage { page: sw.clone().upcast(), scroll: sw, list });
    }
    let generation_at_start = key.as_deref().map(cache::generation);
    let first = {
        let _fg = cache::Foreground::begin();
        service::next_page(&p).await?
    };
    let list = TrackList::new(columns);
    for t in first {
        list.add_track(t);
    }
    if let Some(s) = source {
        play_whole_list_on_click(&list, Some(Arc::clone(&p)), move || s.clone());
    }
    let sw = tracklist_scroller(&list, margin);
    let lw = list.downgrade();
    let loader = PageLoader::new(&sw);
    loader.connect(|| false, move |loader| {
        let (p, lw, key) = (std::sync::Arc::clone(&p), lw.clone(), key.clone());
        glib::spawn_future_local(async move {
            let Some(start) = lw.upgrade().map(|l| l.len()) else {
                return loader.finish(false);
            };
            let has_cache = key.is_some();
            let fg = cache::Foreground::begin();
            let page = api::run(move || {
                let mut paginator = p.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !paginator.is_consumed() {
                    retry_cursor(|| paginator.next_page())?;
                }
                let more = !paginator.is_consumed();
                let rows = paginator.items().get(start..).unwrap_or_default().to_vec();
                let cached = (has_cache && !more).then(|| paginator.items().to_vec());
                Ok::<_, anyhow::Error>((rows, more, cached))
            }).await;
            drop(fg);
            match page {
                Ok((rows, more, cached)) => {
                    if let (Some(k), Some(g), Some(tracks)) = (key.as_deref(), generation_at_start, cached) {
                        cache::put(k, g, tracks);
                    }
                    let Some(l) = lw.upgrade() else {
                        return loader.finish(false);
                    };
                    append_loaded_tracks(&l, start, &rows);
                    loader.finish(more);
                }
                Err(e) => {
                    log::error!("loading next page failed error={e:#}");
                    loader.failed(&e);
                }
            }
        });
    });
    Ok(TrackPage { page: loader.page(&sw), scroll: sw, list })
}

fn tracklist_scroller(list: &TrackList, margin: i32) -> gtk::ScrolledWindow {
    list.widget().add_css_class("page");
    list.widget().set_margin_start(margin);
    list.widget().set_margin_end(margin);
    list.widget().set_valign(gtk::Align::Start);
    scrolled(&comp::main_content_scrollable(list.widget()))
}

/// Refetches a cached list in the background and updates the page if it changed.
fn revalidate(job: cache::Job, cached: Vec<Track>, list: &TrackList) {
    let lw = list.downgrade();
    glib::spawn_future_local(async move {
        let key = job.key();
        let g = cache::generation(&key);
        let mut p = job.paginator();
        match api::run(move || p.get_all()).await {
            Ok(fresh) => {
                // Reordering reads the list again by itself: this one may be older.
                if !cache::same_ids(&cached, &fresh)
                    && let Some(l) = lw.upgrade()
                    && !l.is_reorderable()
                    && cache::same_ids(&cached, &l.tracks())
                {
                    l.replace_all(&fresh);
                }
                cache::put(&key, g, fresh);
            }
            Err(e) => log::debug!("revalidating {key} failed error={e:#}"),
        }
    });
}

fn std_columns() -> Vec<Col> {
    vec![Col::cover(), Col::title_album(), Col::artists(), Col::duration(), Col::controls()]
}

// ------------------------------------------------------------------ home / explore

async fn home() -> Response {
    let feed = match api::run(api::home_feed_static).await {
        Ok(f) => f,
        Err(e) => return Response::from_error(tr("Home"), e),
    };
    let body = gtk::Box::new(gtk::Orientation::Vertical, 25).vmargin(20);
    for item in &feed.items {
        body.append(&comp::for_page_item(item));
    }
    if !crate::secrets::user_id().is_empty() {
        cache::start_prefetch();
    }
    Response::new(tr("Home"), scrolled(&comp::main_content(&body)))
}

async fn explore(name: String) -> Response {
    let page = match api::run(move || api::page_v1(&name)).await {
        Ok(p) => p,
        Err(e) => return Response::from_error(tr("Explore"), e),
    };
    let body = gtk::Box::new(gtk::Orientation::Vertical, 25).vmargin(20);
    for row in &page.rows {
        for m in &row.modules {
            body.append(&vstack(&[&comp::for_module(m)]));
        }
    }
    Response::new(page.title, scrolled(&comp::main_content(&body)))
}

// ------------------------------------------------------------------ album / playlist / artist

async fn album(id: String) -> Response {
    let i = id.clone();
    let tracklist = glib::spawn_future_local(paginated_tracklist_page(
        service::shared(service::get_album_tracks(&id)),
        vec![Col::position(), Col::title(), Col::artists(), Col::duration(), Col::controls()],
        30,
        Some(cache::Job::Album(id.clone())),
        None,
    ));
    let a = match api::run(move || service::get_album(&i)).await {
        Ok(a) => a,
        Err(e) => return Response::from_error(tr("Album"), e),
    };
    let TrackPage { page, list, .. } = match tracklist.await.unwrap_or_else(|e| Err(anyhow::anyhow!("{e}"))) {
        Ok(r) => r,
        Err(e) => return Response::from_error(a.info.title.clone(), e),
    };
    let i = id.clone();
    list.set_click_handler(move |_, pos| {
        let i = i.clone();
        play(async move { player::play_album(&i, player::ListStart::Selected(pos)).await }, tr("An error occurred while playing the track"), "An error occurred while playing the album");
    });
    let (i1, i2) = (id.clone(), id);
    let header = tracklist_header::album(
        &a,
        move || {
            let i = i1.clone();
            play(async move { player::play_album(&i, player::ListStart::InOrder(0)).await }, tr("An error occurred while playing the album"), "An error occurred while playing the album");
        },
        move || {
            let i = i2.clone();
            play(async move { player::play_album(&i, player::ListStart::Shuffle).await }, tr("An error occurred while playing the album"), "An error occurred while playing the album");
        },
    )
    .hmargin(40);
    page.set_vexpand(true);
    page.set_margin_top(20);
    Response::new(a.info.title.clone(), vstack(&[&comp::main_content(&header), &page]))
}

/// The tracks of a playlist in `order`, and their pages.
async fn playlist_tracks(id: String, order: Option<Order<TrackSort>>, reorder: Rc<Reorder>, info: Rc<OnceCell<PlaylistInfo>>) -> anyhow::Result<(gtk::Widget, SharedPaginator<Track>)> {
    let pages = service::shared(service::get_playlist_tracks(&id, order));
    let mut columns = std_columns();
    columns.insert(0, reorder.handle_column());
    let job = order.is_none().then(|| cache::Job::Playlist(id.clone()));
    let TrackPage { page, scroll, list } = paginated_tracklist_page(Arc::clone(&pages), columns, 30, job, None).await?;
    comp::sidebar::queue::scroll_while_dragging(&scroll);
    if order.is_some() {
        play_whole_list_on_click(&list, Some(Arc::clone(&pages)), move || PlaybackSource::Playlist(info.get().cloned().unwrap_or_default()));
    } else {
        play_playlist_on_click(&list, &scroll, id, &reorder);
        let shown = list.downgrade();
        list.widget().connect_map(move |_| {
            if let Some(list) = shown.upgrade() {
                reorder.set_list(&list);
            }
        });
    }
    page.set_vexpand(true);
    page.set_margin_top(20);
    Ok((page, pages))
}

fn play_playlist_on_click(list: &TrackList, page: &gtk::ScrolledWindow, id: String, reorder: &Rc<Reorder>) {
    let weak_page = page.downgrade();
    let reordering = Rc::downgrade(reorder);
    list.set_click_handler(move |track, pos| {
        if reordering.upgrade().is_some_and(|r| r.is_on()) {
            return;
        }
        let (id, track, weak_page) = (id.clone(), track.clone(), weak_page.clone());
        play(
            async move {
                if !player::play_playlist_track(&id, &track, pos).await?
                    && weak_page.upgrade().is_some_and(|page| page.root().is_some())
                {
                    router::refresh();
                    toast(&tr("This playlist changed. Select a track again."));
                }
                Ok(())
            },
            tr("An error occurred while playing the track"),
            "An error occurred while playing the playlist",
        );
    });
}

async fn playlist(id: String) -> Response {
    let reorder = Reorder::new(&id);
    let info = Rc::new(OnceCell::new());
    let (i, r, shown_info) = (id.clone(), Rc::clone(&reorder), Rc::clone(&info));
    let tracks = glib::spawn_future_local(Sorted::open(
        &sort_menu::PLAYLIST_TRACKS,
        Box::new(move |order| {
            r.stop();
            Box::pin(playlist_tracks(i.clone(), order, Rc::clone(&r), Rc::clone(&shown_info)))
        }),
    ));
    let i = id.clone();
    let p = match api::run(move || service::get_playlist(&i)).await {
        Ok(p) => p,
        Err(e) => return Response::from_error(tr("Playlist"), e),
    };
    info.get_or_init(|| p.info.clone());
    let title = p.info.title.clone();
    let (tracks, sort, place) = match tracks.await.unwrap_or_else(|e| Err(anyhow::anyhow!("{e}"))) {
        Ok(r) => r,
        Err(e) => return Response::from_error(title, e),
    };
    let play_all = |shuffle: bool| {
        let (id, source, tracks) = (id.clone(), p.info.clone(), Rc::clone(&tracks));
        move || {
            let (id, source, tracks) = (id.clone(), source.clone(), Rc::clone(&tracks));
            play(
                async move {
                    if shuffle || tracks.order().is_none() {
                        player::play_playlist(&id, shuffle).await
                    } else {
                        play_rows(PlaybackSource::Playlist(source), tracks.shown(), rows_after).await.map(|_| ())
                    }
                },
                tr("An error occurred while playing the playlist"),
                "An error occurred while playing the playlist",
            );
        }
    };
    let (r, own_order) = (Rc::clone(&reorder), Rc::clone(&tracks));
    let header = tracklist_header::playlist(&p, &sort, play_all(false), play_all(true), move || r.start(), move || own_order.is_default()).hmargin(40);
    Response::new(title, vstack(&[&comp::main_content(&header), reorder.banner().upcast_ref(), place.upcast_ref()]))
}

async fn artist(id: String) -> Response {
    let i = id.clone();
    let page = match api::run(move || api::artist_page(&i)).await {
        Ok(page) => page,
        Err(e) => return Response::from_error(tr("Artist"), e),
    };
    let a = model::artist_page_from_v2(&page);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 25).mtop(20).pbottom(20);
    for item in &page.items {
        body.append(&comp::for_page_item(item));
    }
    let (i1, i2) = (id.clone(), id);
    let header = tracklist_header::artist(
        &a,
        move || {
            let i = i1.clone();
            play(async move { player::play_artist_top_songs(&i, player::ListStart::InOrder(0)).await }, tr("An error occurred while playing the top tracks"), "An error occurred while playing the top tracks");
        },
        move || {
            let i = i2.clone();
            play(async move { player::play_artist_top_songs(&i, player::ListStart::Shuffle).await }, tr("An error occurred while playing the top tracks"), "An error occurred while playing the top tracks");
        },
    )
    .hmargin(40);
    let sw = scrolled(&comp::main_content(&body)).vexp(true).mtop(20);
    Response::new(tr("Artist"), vstack(&[&comp::main_content(&header), sw.upcast_ref()]))
}

// ------------------------------------------------------------------ feed

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum TimeStage {
    Today,
    ThisWeek,
    LastWeek,
    ThisMonth,
    LastMonth,
    Older,
}

impl TimeStage {
    fn for_date(today: NaiveDate, occurred_on: NaiveDate) -> Self {
        use TimeStage::{Today, ThisWeek, LastWeek, ThisMonth, LastMonth, Older};
        [Today, ThisWeek, LastWeek, ThisMonth, LastMonth]
            .into_iter()
            .find(|stage| stage.threshold(today).is_some_and(|start| occurred_on >= start))
            .unwrap_or(Older)
    }
    fn threshold(self, today: NaiveDate) -> Option<NaiveDate> {
        use TimeStage::{Today, ThisWeek, LastWeek, ThisMonth, LastMonth, Older};
        match self {
            Today => Some(today),
            ThisWeek => today.checked_sub_days(Days::new(u64::from(today.weekday().num_days_from_monday()))),
            LastWeek => ThisWeek.threshold(today)?.checked_sub_days(Days::new(7)),
            ThisMonth => today.with_day(1),
            LastMonth => ThisMonth.threshold(today)?.checked_sub_months(Months::new(1)),
            Older => None,
        }
    }
    fn label(self) -> String {
        use TimeStage::{Today, ThisWeek, LastWeek, ThisMonth, LastMonth, Older};
        tr(match self {
            Today => "Today",
            ThisWeek => "This Week",
            LastWeek => "Last Week",
            ThisMonth => "This Month",
            LastMonth => "Last Month",
            Older => "Older",
        })
    }
}

pub fn join_artists(names: &[String]) -> String {
    if names.len() >= 2 {
        trf("%s and %s", &[&names[..names.len() - 1].join(", "), &names[names.len() - 1]])
    } else {
        names.join(", ")
    }
}

fn feed_entry(cover: &gtk::Image, title: &str, subtitle: &str, ellipsize: bool) -> gtk::Button {
    cover.set_pixel_size(54);
    let frame = gtk::AspectFrame::new(0.5, 0.5, 1.0, false).overflow_hidden().corner_radius(6);
    frame.set_child(Some(cover));
    let t = label(title).halign(gtk::Align::Start).class("heading");
    let s = label(subtitle).halign(gtk::Align::Start).class("body");
    if ellipsize {
        t.set_ellipsize(gtk::pango::EllipsizeMode::End);
        s.set_ellipsize(gtk::pango::EllipsizeMode::End);
    }
    let text = vstack(&[t.upcast_ref(), s.upcast_ref()]).valign(gtk::Align::Center);
    let b = gtk::Button::new().hexp(true);
    b.set_child(Some(&spacing(hstack(&[frame.upcast_ref(), text.upcast_ref()]), 16).vpadding(6)));
    b
}

fn stage_box(stage: TimeStage) -> gtk::Box {
    spacing(vstack(&[label(&stage.label()).class("title-2").upcast_ref()]), 12)
}

fn feed_activity_key(occurred_at: &str, zone: &impl TimeZone) -> (NaiveDate, DateTime<Utc>) {
    let instant = DateTime::parse_from_rfc3339(occurred_at).map(|date| date.to_utc()).unwrap_or_default();
    (instant.with_timezone(zone).date_naive(), instant)
}

fn feed_needs_separator(seen: bool, next_seen: Option<bool>) -> bool {
    next_seen.is_some_and(|next| seen != next)
}

async fn feed() -> Response {
    let uid = secrets::user_id();
    if uid.is_empty() {
        return Response::new(tr("Feed"), comp::auth_required(&tr("Please sign in to view your feed")));
    }
    let u = uid.clone();
    let acts = match api::run(move || api::feed_activities(&u)).await {
        Ok(a) => a,
        Err(e) => return Response::from_error(tr("Feed"), e),
    };
    let today = Local::now().date_naive();
    let mut acts: Vec<_> = acts
        .into_iter()
        .map(|activity| (feed_activity_key(&activity.followable_activity.occurred_at, &Local), activity))
        .collect();
    // A clock rollback across midnight can put adjacent instants on reversed local dates.
    acts.sort_by_key(|((date, instant), _)| std::cmp::Reverse((*date, *instant)));

    let body = gtk::Box::new(gtk::Orientation::Vertical, 36).vmargin(20);
    let mut stage = TimeStage::Today;
    let mut bx = stage_box(stage);
    let mut has_elements = false;
    let mut has_unseen = false;
    for (i, ((occurred_on, _), a)) in acts.iter().enumerate() {
        let fa = &a.followable_activity;
        let activity_stage = TimeStage::for_date(today, *occurred_on);
        if activity_stage != stage {
            if has_elements {
                body.append(&bx);
            }
            stage = activity_stage;
            bx = stage_box(stage);
        }
        match (fa.activity_type.as_str(), &fa.album, &fa.history_mix) {
            ("NEW_ALBUM_RELEASE", Some(al), _) => {
                let names: Vec<String> = al.artists.iter().map(|a| a.name.clone()).collect();
                let artists = join_artists(&names);
                let subtitle = match al.type_.as_str() {
                    "SINGLE" => trf("Single by %s", &[&artists]),
                    "ALBUM" => trf("Album by %s", &[&artists]),
                    "EP" => trf("EP by %s", &[&artists]),
                    _ => tr("Unknown album type"),
                };
                let img = gtk::Image::new();
                imgutil::load_into_image(&model::image_url(&al.cover), &img, false);
                let b = feed_entry(&img, &al.title, &subtitle, true);
                let id = al.id;
                b.connect_clicked(move |_| router::navigate(&format!("album/{id}")));
                bx.append(&b);
            }
            ("NEW_HISTORY_MIX", _, Some(mix)) => {
                let img = gtk::Image::from_paintable(Some(&imgutil::missing_album()));
                imgutil::load_into_image(&mix.images.medium.url, &img, false);
                let b = feed_entry(&img, &mix.title, &mix.subtitle, false);
                let id = mix.id.clone();
                b.connect_clicked(move |_| router::navigate(&format!("playlist/{id}")));
                bx.append(&b);
            }
            _ => {
                let bin = adw::Bin::new();
                bin.set_child(Some(&label(&tr("Unsupported activity"))));
                bx.append(&bin);
            }
        }
        has_elements = true;
        if !a.seen {
            has_unseen = true;
        }
        if feed_needs_separator(a.seen, acts.get(i + 1).map(|(_, next)| next.seen)) {
            let sep = gtk::Separator::new(gtk::Orientation::Vertical).css("separator { background-color: var(--accent-color); padding-top: 2px; border-radius: 5px; }");
            bx.append(&sep);
        }
    }
    body.append(&bx);
    if has_unseen
        && let Err(e) = api::run(move || api::feed_seen(&uid)).await
    {
        log::warn!("failed to mark the feed as seen: {e:#}");
    }
    let c = adw::Clamp::new().hpadding(8);
    c.set_child(Some(&body));
    c.set_orientation(gtk::Orientation::Horizontal);
    c.set_maximum_size(800);
    Response::new(tr("Feed"), scrolled(&c))
}

// ------------------------------------------------------------------ search

fn prompt_view() -> gtk::Widget {
    adw::StatusPage::builder()
        .icon_name("loupe-symbolic")
        .title(tr("Search"))
        .description(tr("Start typing in the search bar to search for songs, artists, albums or playlists"))
        .build()
        .upcast()
}

fn search_loading_view() -> gtk::Widget {
    clamp(50, &adw::Spinner::new()).upcast()
}

const SEARCH_INCLUDES: [&str; 6] = ["topHits", "topHits.profileArt", "topHits.coverArt", "topHits.albums.coverArt", "topHits.albums.artists", "topHits.artists"];

pub(crate) fn search_route(id: &str, kind: &str) -> String {
    format!("search/{}/{kind}", urlencoding::encode(id))
}

fn register_search_filter<Fut>(kind: &str, handler: fn(String) -> Fut)
where
    Fut: std::future::Future<Output = Response> + 'static,
{
    router::register(&format!("search/:id/{kind}"), move |args| async move {
        match urlencoding::decode(&args[0]) {
            Ok(id) => handler(id.into_owned()).await,
            Err(err) => Response::from_error(tr("Search"), err.into()),
        }
    });
}

fn top_hits(r: &api::openapi::SearchResultSingle) -> gtk::Widget {
    let id = &r.data.id;
    let hits = &r.data.relationships.top_hits.data;
    let artists = HorizontalList::new(&tr("Artists"));
    artists.set_page_margin(40).set_view_all_route(&search_route(id, "artists"));
    for a in r.included.artists(hits) {
        artists.append(&media_card::artist(&model::artist_from_openapi(&a)));
    }
    let tracks = TrackList::new(std_columns());
    for t in r.included.tracks(hits) {
        tracks.add_track(model::track_from_openapi(&t));
    }
    tracks.play_all_on_click(|| PlaybackSource::List { title: tr("Search"), route: "search".into() });
    let albums = HorizontalList::new(&tr("Albums"));
    albums.set_page_margin(40).set_view_all_route(&search_route(id, "albums"));
    for a in r.included.albums(hits) {
        albums.append(&media_card::album(&model::album_from_openapi(&a)));
    }
    let playlists = HorizontalList::new(&tr("Playlists"));
    playlists.set_page_margin(40).set_view_all_route(&search_route(id, "playlists"));
    for p in r.included.playlists(hits) {
        playlists.append(&media_card::playlist(&model::playlist_from_openapi(&p)));
    }
    let title = RowTitle::new().set_title(&tr("Tracks")).set_view_all_route(&search_route(id, "tracks"));
    let tracks_box = vstack(&[title.widget.upcast_ref(), tracks.widget()]).hmargin(40);
    spacing(
        vstack(&[artists.widget.upcast_ref(), albums.widget.upcast_ref(), playlists.widget.upcast_ref(), tracks_box.upcast_ref(), spacer().upcast_ref()]),
        25,
    )
    .vmargin(20)
    .valign(gtk::Align::Start)
    .upcast()
}

fn search() -> Response {
    let sw = scrolled(&prompt_view());
    let generation = Rc::new(Cell::new(0u64));
    let swr = sw.downgrade();
    let handler = Rc::new(move |se: &gtk::SearchEntry| {
        let Some(sw) = swr.upgrade() else { return };
        let q = se.text().to_string();
        generation.set(generation.get() + 1);
        if q.is_empty() {
            sw.set_child(Some(&prompt_view()));
            return;
        }
        sw.set_child(Some(&search_loading_view()));
        let (g, cur) = (Rc::clone(&generation), generation.get());
        let swr = sw.downgrade();
        glib::spawn_future_local(async move {
            let r = api::run(move || api::search(&q, &SEARCH_INCLUDES)).await;
            let Some(sw) = swr.upgrade() else { return };
            if g.get() != cur {
                return;
            }
            match r {
                Err(e) => {
                    log::error!("search failed error={e:#}");
                    sw.set_child(Some(&prompt_view()));
                }
                Ok(r) => sw.set_child(Some(&comp::main_content(&top_hits(&r)))),
            }
        });
    });
    let searching = Rc::new(Cell::new(false));
    let entry = gtk::SearchEntry::new().hexp(true);
    entry.set_placeholder_text(Some(&tr("For example, Fox Stevenson")));
    entry.set_search_delay(1000);
    let (h, s) = (Rc::clone(&handler), Rc::clone(&searching));
    entry.connect_activate(move |se| {
        s.set(true);
        let s2 = Rc::clone(&s);
        glib::timeout_add_seconds_local_once(1, move || s2.set(false));
        h(se);
    });
    entry.connect_map(|w| {
        w.grab_focus();
    });
    entry.connect_search_changed(move |se| {
        if searching.get() && !se.text().is_empty() {
            return;
        }
        handler(se);
    });
    let c = adw::Clamp::new();
    c.set_orientation(gtk::Orientation::Horizontal);
    c.set_maximum_size(500);
    c.set_child(Some(&entry));
    Response::new(tr("Search"), sw).toolbar(c)
}

async fn search_albums(q: String) -> Response {
    match paginated_media_card_page(service::search_albums(SearchTarget::ResultId(&q)), media_card::album).await {
        Ok(v) => Response::new(tr("Search"), v),
        Err(e) => Response::from_error(tr("Search"), e),
    }
}
async fn search_artists(q: String) -> Response {
    match paginated_media_card_page(service::search_artists(SearchTarget::ResultId(&q)), media_card::artist).await {
        Ok(v) => Response::new(tr("Search"), v),
        Err(e) => Response::from_error(tr("Search"), e),
    }
}
async fn search_playlists(q: String) -> Response {
    match paginated_media_card_page(service::search_playlists(SearchTarget::ResultId(&q)), media_card::playlist).await {
        Ok(v) => Response::new(tr("Search"), v),
        Err(e) => Response::from_error(tr("Search"), e),
    }
}
async fn search_tracks(q: String) -> Response {
    match paginated_tracklist_page(service::shared(service::search_tracks(SearchTarget::ResultId(&q))), std_columns(), 40, None, Some(PlaybackSource::List { title: tr("Search"), route: search_route(&q, "tracks") })).await {
        Ok(view) => Response::new(tr("Search"), view.page),
        Err(e) => Response::from_error(tr("Search"), e),
    }
}

// ------------------------------------------------------------------ collection

fn collection_auth() -> Option<Response> {
    (!secrets::has_refresh_token()).then(|| Response::new(tr("My Collection"), comp::auth_required(&tr("Please sign in to view your collection"))))
}

fn my_collection_err(e: anyhow::Error) -> Response {
    let mut r = Response::new(tr("My Collection"), label(&tr("Error loading collection")));
    r.error = Some(e);
    r
}

async fn my_collection() -> Response {
    if let Some(r) = collection_auth() {
        return r;
    }
    let ar = api::run(|| api::user_collection_items("me", Order::<ArtistSort>::default(), "", &["items.profileArt"]));
    let al = api::run(|| api::user_collection_items("me", Order::<AlbumSort>::default(), "", &["items.coverArt"]));
    let pl = api::run(|| api::user_collection_items("me", Order::<PlaylistSort>::default(), "", &["items.coverArt"]));
    let tr_ = api::run(|| api::user_collection_items("me", Order::<TrackSort>::default(), "", &["items.artists", "items.albums.coverArt"]));
    let res = async { Ok::<_, anyhow::Error>((ar.await?, al.await?, pl.await?, tr_.await?)) }.await;
    let (ar, al, pl, tr_) = match res {
        Ok(v) => v,
        Err(e) => return my_collection_err(e),
    };
    let artists = HorizontalList::new(&tr("Artists"));
    artists.set_page_margin(40).set_view_all_route("my-collection/artists");
    for a in ar.included.artists(&ar.data) {
        artists.append(&media_card::artist(&model::artist_from_openapi(&a)));
    }
    let albums = HorizontalList::new(&tr("Albums"));
    albums.set_page_margin(40).set_view_all_route("my-collection/albums");
    for a in al.included.albums(&al.data) {
        albums.append(&media_card::album(&model::album_from_openapi(&a)));
    }
    let playlists = HorizontalList::new(&tr("Playlists"));
    playlists.set_page_margin(40).set_view_all_route("my-collection/playlists");
    for p in pl.included.playlists(&pl.data) {
        playlists.append(&media_card::playlist(&model::playlist_from_openapi(&p)));
    }
    on_signal(playlist_edit::changes(), &playlists.container, |cards, change| {
        if let Change::Created(p) = change {
            cards.prepend(&media_card::playlist(p));
        }
    });
    let tracks = TrackList::new(std_columns());
    for t in tr_.included.tracks(&tr_.data) {
        tracks.add_track(model::track_from_openapi(&t));
    }
    // The preview shows the first few favourites; play them from the clicked
    // one (the prefetched full list if cached) and load more lazily.
    tracks.set_list_click_handler(|l, t, pos| {
        if let Some(all) = cache::get(&cache::Job::FavouriteTracks.key()) {
            player::play_list_from(PlaybackSource::MyTracks, all, t, pos);
            return;
        }
        let Some(generation) = player::play_list_from(PlaybackSource::MyTracks, l.tracks(), t, pos) else { return };
        let p = service::shared(service::user_collection_tracks("me"));
        // The preview came from a separate request. Read page one in full so new
        // favourites are included; the queue skips preview IDs, even played ones.
        player::set_list_feeder(generation, page_feeder(None, p, rows_after, generation, None));
        set_favourites_total(generation);
    });
    let title = RowTitle::new().set_title(&tr("Tracks")).set_view_all_route("my-collection/tracks");
    let tracks_box = vstack(&[title.widget.upcast_ref(), tracks.widget()]).hmargin(40);
    let body = spacing(
        vstack(&[artists.widget.upcast_ref(), albums.widget.upcast_ref(), playlists.widget.upcast_ref(), tracks_box.upcast_ref(), spacer().upcast_ref()]),
        25,
    )
    .vmargin(20)
    .valign(gtk::Align::Start);
    Response::new(tr("My Collection"), scrolled(&comp::main_content(&body)))
}

/// The title of a collection page and its buttons.
fn collection_header(title: &str, buttons: &[&gtk::Widget]) -> gtk::Widget {
    let header = hstack(&[label(title).class("title-2").halign(gtk::Align::Start).hexp(true).upcast_ref()]).hmargin(50).mtop(20);
    for button in buttons {
        header.append(*button);
    }
    comp::main_content(&spacing(header, 12))
}

/// A page with the cards of a collection.
async fn sorted_cards<K: Choice + CollectionKey, T: Clone + Send + 'static>(
    list: &'static sort_menu::List<K>,
    title: &str,
    pages: fn(&str, Order<K>) -> Paginator<T>,
    factory: fn(&T) -> gtk::Button,
) -> anyhow::Result<gtk::Widget> {
    let load = move |order: Option<Order<K>>| async move { Ok((paginated_media_card_page(pages("me", order.unwrap_or_default()), factory).await?, ())) };
    let (_, sort, place) = Sorted::open(list, Box::new(move |order| Box::pin(load(order)))).await?;
    Ok(vstack(&[&collection_header(title, &[sort.upcast_ref()]), place.upcast_ref()]).upcast())
}

async fn my_albums() -> Response {
    if let Some(r) = collection_auth() {
        return r;
    }
    match sorted_cards(&sort_menu::ALBUMS, &tr("Albums"), service::user_collection_albums, media_card::album).await {
        Ok(v) => Response::new(tr("My Albums"), v),
        Err(e) => Response::from_error(tr("My Albums"), e),
    }
}
async fn my_artists() -> Response {
    if let Some(r) = collection_auth() {
        return r;
    }
    match sorted_cards(&sort_menu::ARTISTS, &tr("Artists"), service::user_collection_artists, media_card::artist).await {
        Ok(v) => Response::new(tr("My Artists"), v),
        Err(e) => Response::from_error(tr("My Artists"), e),
    }
}
async fn playlist_cards(order: Option<Order<PlaylistSort>>) -> anyhow::Result<(gtk::Widget, ())> {
    let order = order.unwrap_or_default();
    let (page, cards) = paginated_media_cards(service::user_collection_playlists("me", order), media_card::playlist).await?;
    if order == Order::default() {
        on_signal(playlist_edit::changes(), &cards, |cards, change| {
            if let Change::Created(p) = change {
                cards.prepend(&card_place(&media_card::playlist(p)));
            }
        });
    }
    Ok((page, ()))
}

async fn my_playlists() -> Response {
    if let Some(r) = collection_auth() {
        return r;
    }
    let load = Box::new(|order| -> router::LocalBoxFuture<_> { Box::pin(playlist_cards(order)) });
    let (cards, sort, place) = match Sorted::open(&sort_menu::PLAYLISTS, load).await {
        Ok(v) => v,
        Err(e) => return Response::from_error(tr("My Playlists"), e),
    };
    let weak = Rc::downgrade(&cards);
    on_signal(playlist_edit::changes(), &place, move |_, change| {
        // Only TIDAL knows where a new playlist goes in another order.
        if let (Change::Created(_), Some(cards)) = (change, weak.upgrade())
            && !cards.is_default()
        {
            cards.reload();
        }
    });
    let new = gtk::Button::builder().child(&adw::ButtonContent::builder().icon_name("plus-symbolic").label(tr("New Playlist")).build()).build();
    new.connect_clicked(|_| {
        if let Some(window) = crate::ui::window::window() {
            playlist_edit::present_new(&window, "", |created| router::navigate(&created.info.route()));
        }
    });
    let header = collection_header(&tr("Playlists"), &[sort.upcast_ref(), new.upcast_ref()]);
    Response::new(tr("My Playlists"), vstack(&[&header, place.upcast_ref()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artists_join() {
        assert_eq!(join_artists(&["A".into()]), "A");
        assert_eq!(join_artists(&["A".into(), "B".into(), "C".into()]), "A, B and C");
    }

    #[test]
    fn stages_are_descending() {
        let today = NaiveDate::from_ymd_opt(2026, 10, 31).unwrap();
        let t: Vec<_> = [TimeStage::Today, TimeStage::ThisWeek, TimeStage::LastWeek].iter().map(|s| s.threshold(today).unwrap()).collect();
        assert!(t[0] >= t[1] && t[1] > t[2]);
        assert_eq!(TimeStage::Older.threshold(today), None);
    }

    #[test]
    fn feed_keeps_the_last_day_of_august_in_last_month() {
        let today = NaiveDate::from_ymd_opt(2026, 9, 25).unwrap();
        let release = NaiveDate::from_ymd_opt(2026, 8, 31).unwrap();
        assert_eq!(TimeStage::for_date(today, release), TimeStage::LastMonth);
    }

    #[test]
    fn feed_keeps_the_previous_week_together_across_months() {
        let today = NaiveDate::from_ymd_opt(2026, 9, 8).unwrap();
        for (month, day) in [(8, 31), (9, 1), (9, 6)] {
            let release = NaiveDate::from_ymd_opt(2026, month, day).unwrap();
            assert_eq!(TimeStage::for_date(today, release), TimeStage::LastWeek);
        }
    }

    #[test]
    fn feed_uses_local_midnight_for_today() {
        let zone = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 9, 25).unwrap();
        let threshold = TimeStage::Today.threshold(today).unwrap();
        let (before_midnight, _) = feed_activity_key("2026-09-24T14:59:59Z", &zone);
        let (at_midnight, _) = feed_activity_key("2026-09-24T15:00:00Z", &zone);
        assert!(before_midnight < threshold);
        assert_eq!(at_midnight, threshold);
    }

    #[test]
    fn feed_marks_seen_status_changes_after_a_midnight_rollback() {
        let summer = chrono::FixedOffset::west_opt(9_000).unwrap();
        let winter = chrono::FixedOffset::west_opt(12_600).unwrap();
        let seen = feed_activity_key("1987-10-25T02:30:59Z", &summer);
        let unseen = feed_activity_key("1987-10-25T02:31:00Z", &winter);
        assert!(seen.1 < unseen.1);
        assert!(seen > unseen);
        assert!(feed_needs_separator(true, Some(false)));
        assert!(feed_needs_separator(false, Some(true)));
        assert!(!feed_needs_separator(false, Some(false)));
        assert!(!feed_needs_separator(false, None));
    }
}
