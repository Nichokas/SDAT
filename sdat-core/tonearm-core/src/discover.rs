//! Discover: the mixes of the home feed and the infinite shuffle queue that
//! mixes their songs with track radios.

use std::collections::{HashSet, VecDeque};

use rand::seq::SliceRandom;

use crate::api::{self, legacy};
use crate::error::{CoreError, CoreResult as Result};
use crate::model::Track;
use crate::service::{self, Paginator};
use crate::state;

/// A TIDAL mix (My Mix, My Daily Discovery, My New Arrivals, radios...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixRef {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub image_url: String,
}

/// Every mix on a home feed page, in page order, without duplicates.
pub fn home_mixes(page: &legacy::Page2) -> Vec<MixRef> {
    let mut seen = HashSet::new();
    page.items
        .iter()
        .flat_map(|row| row.header.iter().chain(row.items.iter()))
        .filter_map(|it| match &it.data {
            legacy::ItemData::Mix(m) if seen.insert(m.id.clone()) => Some(MixRef {
                id: m.id.clone(),
                title: m.title_text_info.text.clone(),
                subtitle: m.subtitle_text_info.text.clone(),
                image_url: m.mix_images.last().map(|i| i.url.clone()).unwrap_or_default(),
            }),
            _ => None,
        })
        .collect()
}

/// The signed-in user's home feed mixes.
pub fn get_home_mixes() -> Result<Vec<MixRef>> {
    Ok(home_mixes(&api::home_feed_static()?))
}

/// Next page of a track source, `None` once it is exhausted.
pub type PageSource = Box<dyn FnMut() -> Result<Option<Vec<Track>>> + Send>;
/// Opens the radio of a track (`None` if TIDAL has none).
pub type RadioFn = Box<dyn Fn(&str) -> Result<Option<PageSource>> + Send>;

/// Adapts a paginator to a [`PageSource`].
pub fn paginator_source(pager: Paginator<Track>) -> PageSource {
    let mut stream = pager.into_stream();
    Box::new(move || stream.next_page())
}

/// The radio of `track_id` as a [`PageSource`].
pub fn track_radio_source(track_id: &str) -> Result<Option<PageSource>> {
    Ok(service::get_track_radio(track_id)?.map(|r| paginator_source(service::get_playlist_tracks(&r.id, None))))
}

/// A source opened on its first turn (`None` from `open` = empty source); a failed open is retried on the next.
fn lazy(mut open: impl FnMut() -> Result<Option<PageSource>> + Send + 'static) -> PageSource {
    let mut inner: Option<Option<PageSource>> = None;
    Box::new(move || {
        if inner.is_none() {
            inner = Some(open()?);
        }
        match inner.as_mut().and_then(Option::as_mut) {
            Some(next) => next(),
            None => Ok(None),
        }
    })
}

fn random_favourite(cache: &state::FavouriteCache) -> Result<Option<String>> {
    cache.random()
}

fn start_deeper(mut next: PageSource, mut first: Option<Vec<Track>>, mut remaining: usize) -> PageSource {
    Box::new(move || {
        while remaining > 0 {
            let Some(page) = next()? else { return Ok(first.take()) };
            first = Some(page);
            remaining -= 1;
        }
        match first.take() {
            Some(page) => Ok(Some(page)),
            None => next(),
        }
    })
}

struct Source {
    next: PageSource,
    buffer: Vec<Track>,
    done: bool,
}

/// Songs taken from one source per turn, so batches interleave sources.
const PER_TURN: usize = 3;
/// Every n-th picked track seeds a radio for when the mixes run dry.
const SEED_EVERY: usize = 4;
const MAX_SEEDS: usize = 16;

/// Endless queue over mixes, then radios.
///
/// Round-robins over the sources, a few shuffled songs per source at a time,
/// never repeating a track; when every source is exhausted it continues with
/// radios seeded by songs it already played.
pub struct InfiniteShuffle {
    sources: VecDeque<Source>,
    seeds: VecDeque<String>,
    radio: RadioFn,
    seen: HashSet<String>,
    reported_bad_requests: HashSet<String>,
    picked: usize,
}

impl std::fmt::Debug for InfiniteShuffle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InfiniteShuffle").field("sources", &self.sources.len()).field("seen", &self.seen.len()).finish_non_exhaustive()
    }
}

impl InfiniteShuffle {
    pub fn new(sources: Vec<PageSource>, radio: RadioFn) -> Self {
        let mut s: Vec<Source> = sources.into_iter().map(|next| Source { next, buffer: vec![], done: false }).collect();
        s.shuffle(&mut rand::rng());
        InfiniteShuffle { sources: s.into(), seeds: VecDeque::new(), radio, seen: HashSet::new(), reported_bad_requests: HashSet::new(), picked: 0 }
    }

    /// Wider Discover pool: the mixes plus the user's library, taken deeper and
    /// at random — favourite tracks from a random page on, random favourite
    /// albums, top tracks of random favourite artists and radios of random
    /// favourite tracks — round-robined so sources interleave. Every library
    /// source is lazy (nothing is fetched until its first turn).
    pub fn from_mixes_and_library(mixes: &[MixRef]) -> Self {
        let mut sources: Vec<PageSource> = mixes.iter().map(|m| paginator_source(service::get_playlist_tracks(&m.id, None))).collect();
        sources.push(lazy(|| {
            let user_id = crate::auth::tokens().user_id();
            if user_id.is_empty() {
                return Ok(None);
            }
            let mut next = paginator_source(service::user_collection_tracks("me"));
            let first = match next() {
                Err(CoreError::Http { status: 400 | 404, .. }) => {
                    next = paginator_source(service::user_collection_tracks(&user_id));
                    next()?
                }
                result => result?,
            };
            // Start somewhere deeper than the newest favourites.
            Ok(Some(start_deeper(next, first, rand::random_range(0..4))))
        }));
        for _ in 0..6 {
            sources.push(lazy(|| Ok(random_favourite(&state::ALBUMS)?.map(|id| paginator_source(service::get_album_tracks(&id))))));
            sources.push(lazy(|| {
                Ok(random_favourite(&state::ARTISTS)?.map(|id| {
                    let mut once = Some(id);
                    Box::new(move || match &once {
                        Some(id) => {
                            let top = crate::explore::get_artist_overview(id)?.1;
                            once = None;
                            Ok(Some(top))
                        }
                        None => Ok(None),
                    }) as PageSource
                }))
            }));
            sources.push(lazy(|| match random_favourite(&state::TRACKS)? {
                Some(id) => track_radio_source(&id),
                None => Ok(None),
            }));
        }
        Self::new(sources, Box::new(track_radio_source))
    }

    /// Shuffle over the songs of `mixes`, then their radios.
    pub fn from_mixes(mixes: &[MixRef]) -> Self {
        let sources = mixes.iter().map(|m| paginator_source(service::get_playlist_tracks(&m.id, None))).collect();
        Self::new(sources, Box::new(track_radio_source))
    }

    fn report_bad_request(&mut self, error: &CoreError) -> bool {
        let CoreError::Http { status: 400, message } = error else { return false };
        if self.reported_bad_requests.insert(message.clone()) {
            log::error!("Discover request failed: {message}");
        }
        true
    }

    /// At least `min` new tracks unless every source and seed is exhausted
    /// or failed (then fewer, possibly none). A source or seed that fails is skipped
    /// for this call and kept for the next; a call that failed without
    /// finding any track returns the error, so an outage is not mistaken
    /// for the end of the shuffle.
    pub fn next_batch(&mut self, min: usize) -> Result<Vec<Track>> {
        let mut out = Vec::new();
        let mut failed_sources = Vec::new();
        let mut failed_seeds = Vec::new();
        let mut error = None;
        while out.len() < min {
            let Some(mut src) = self.sources.pop_front() else {
                let Some(seed) = self.seeds.pop_front() else { break };
                match (self.radio)(&seed) {
                    Ok(Some(next)) => self.sources.push_back(Source { next, buffer: vec![], done: false }),
                    Ok(None) => {}
                    Err(e) => {
                        if !self.report_bad_request(&e) {
                            log::warn!("shuffle: radio of {seed} failed: {e}");
                        }
                        failed_seeds.push(seed);
                        error = Some(e);
                    }
                }
                continue;
            };
            if src.buffer.is_empty() && !src.done {
                match (src.next)() {
                    Ok(Some(mut page)) => {
                        page.retain(|t| !self.seen.contains(t.id()));
                        page.shuffle(&mut rand::rng());
                        src.buffer = page;
                    }
                    Ok(None) => src.done = true,
                    Err(e) => {
                        if !self.report_bad_request(&e) {
                            log::warn!("shuffle: source failed: {e}");
                        }
                        failed_sources.push(src);
                        error = Some(e);
                        continue;
                    }
                }
            }
            let mut taken = 0;
            while taken < PER_TURN
                && let Some(t) = src.buffer.pop()
            {
                if self.seen.insert(t.id().to_string()) {
                    self.picked += 1;
                    if self.picked.is_multiple_of(SEED_EVERY) && self.seeds.len() + failed_seeds.len() < MAX_SEEDS {
                        self.seeds.push_back(t.id().to_string());
                    }
                    out.push(t);
                    taken += 1;
                }
            }
            if !(src.done && src.buffer.is_empty()) {
                self.sources.push_back(src);
            }
        }
        self.sources.extend(failed_sources);
        self.seeds.extend(failed_seeds);
        match error {
            Some(e) if out.is_empty() => Err(e),
            _ => Ok(out),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;
    use crate::model::TrackInfo;

    fn track(id: &str) -> Track {
        Track { info: TrackInfo { id: id.into(), ..Default::default() }, ..Default::default() }
    }

    /// A source serving `pages` of ids prefixed with `p`.
    fn source(p: &'static str, pages: usize, per_page: usize) -> PageSource {
        let mut n = 0;
        Box::new(move || {
            if n == pages {
                return Ok(None);
            }
            n += 1;
            Ok(Some((0..per_page).map(|i| track(&format!("{p}{n}-{i}"))).collect()))
        })
    }

    #[test]
    fn a_failed_skip_resumes_at_the_same_depth() {
        let mut replies = [Ok("second"), Err(CoreError::RepeatedCursor), Ok("third"), Ok("fourth")].into_iter();
        let next = Box::new(move || replies.next().transpose().map(|id| id.map(|id| vec![track(id)])));
        let mut source = start_deeper(next, Some(vec![track("first")]), 2);
        assert!(matches!(source(), Err(CoreError::RepeatedCursor)));
        assert_eq!(source().unwrap().unwrap()[0].id(), "third");
        assert_eq!(source().unwrap().unwrap()[0].id(), "fourth");
        assert!(source().unwrap().is_none());
    }

    #[test]
    fn batches_interleave_sources_without_repeats() {
        let mut s = InfiniteShuffle::new(vec![source("a", 2, 5), source("b", 2, 5), source("c", 2, 5)], Box::new(|_| Ok(None)));
        let first = s.next_batch(9).expect("batch");
        assert!(first.len() >= 9);
        for p in ["a", "b", "c"] {
            assert!(first.iter().any(|t| t.id().starts_with(p)), "{p} missing from the first batch");
        }
        let mut all: Vec<String> = first.iter().map(|t| t.id().to_string()).collect();
        loop {
            let b = s.next_batch(10).expect("batch");
            if b.is_empty() {
                break;
            }
            all.extend(b.iter().map(|t| t.id().to_string()));
        }
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n, "a track repeated");
        assert_eq!(n, 30, "every song of every source is played once");
    }

    #[test]
    fn continues_with_radios_when_sources_run_dry() {
        let mut s = InfiniteShuffle::new(vec![source("a", 1, 8)], Box::new(|seed| Ok(Some(source(if seed.starts_with('a') { "r" } else { "q" }, 1, 4)))));
        let mut ids = vec![];
        for _ in 0..4 {
            ids.extend(s.next_batch(4).expect("batch").into_iter().map(|t| t.id().to_string()));
        }
        assert!(ids.iter().any(|i| i.starts_with('r')), "radio songs follow the exhausted mix: {ids:?}");
    }

    /// Fails while `down` is set, then serves `inner`.
    fn flaky(down: &Arc<AtomicBool>, mut inner: PageSource) -> PageSource {
        let down = Arc::clone(down);
        Box::new(move || if down.load(Ordering::SeqCst) { Err(CoreError::Network("down".into())) } else { inner() })
    }

    #[test]
    fn failing_source_does_not_block_the_others() {
        let bad: PageSource = Box::new(|| Err(CoreError::Network("down".into())));
        let mut s = InfiniteShuffle::new(vec![bad, source("a", 1, 3)], Box::new(|_| Ok(None)));
        assert_eq!(s.next_batch(3).expect("batch").len(), 3);
    }

    #[test]
    fn outage_is_an_error_and_sources_recover_after_it() {
        let down = Arc::new(AtomicBool::new(true));
        let opened = lazy({
            let down = Arc::clone(&down);
            move || if down.load(Ordering::SeqCst) { Err(CoreError::Network("down".into())) } else { Ok(Some(source("l", 1, 3))) }
        });
        let mut s = InfiniteShuffle::new(vec![flaky(&down, source("a", 1, 3)), opened], Box::new(|_| Ok(None)));
        assert!(s.next_batch(3).is_err(), "an outage is not an exhausted source");
        down.store(false, Ordering::SeqCst);
        let ids: Vec<String> = s.next_batch(6).expect("batch").iter().map(|t| t.id().to_string()).collect();
        assert_eq!(ids.len(), 6, "both sources serve again: {ids:?}");
        assert!(ids.iter().any(|i| i.starts_with('l')), "the lazy source opens after a failed open: {ids:?}");
    }

    #[test]
    fn failed_radio_keeps_its_seed() {
        let down = Arc::new(AtomicBool::new(true));
        let radio_down = Arc::clone(&down);
        let mut s = InfiniteShuffle::new(
            vec![source("a", 1, 4)],
            Box::new(move |_| if radio_down.load(Ordering::SeqCst) { Err(CoreError::Network("down".into())) } else { Ok(Some(source("r", 1, 4))) }),
        );
        assert_eq!(s.next_batch(4).expect("batch").len(), 4);
        assert!(s.next_batch(4).is_err(), "only failed radios left");
        down.store(false, Ordering::SeqCst);
        assert!(s.next_batch(4).expect("batch").iter().all(|t| t.id().starts_with('r')), "the seed's radio plays once it works");
    }

    #[test]
    fn offline_batch_tries_each_source_and_seed_once() {
        let source_calls = Arc::new(AtomicUsize::new(0));
        let radio_calls = Arc::new(AtomicUsize::new(0));
        let (sc, rc) = (Arc::clone(&source_calls), Arc::clone(&radio_calls));
        let failing: PageSource = Box::new(move || {
            sc.fetch_add(1, Ordering::SeqCst);
            Err(CoreError::Network("down".into()))
        });
        let mut s = InfiniteShuffle::new(
            vec![failing],
            Box::new(move |_| {
                rc.fetch_add(1, Ordering::SeqCst);
                Err(CoreError::Network("down".into()))
            }),
        );
        s.seeds.extend(["s1".to_string(), "s2".to_string()]);
        assert!(s.next_batch(10).is_err());
        assert_eq!(source_calls.load(Ordering::SeqCst), 1, "source tried once");
        assert_eq!(radio_calls.load(Ordering::SeqCst), 2, "each seed tried once");
        assert!(s.next_batch(10).is_err());
        assert_eq!(source_calls.load(Ordering::SeqCst), 2, "retried on the next call");
    }

    #[test]
    fn failed_seeds_count_towards_the_seed_cap() {
        let calls = AtomicUsize::new(0);
        let mut s = InfiniteShuffle::new(
            vec![source("a", 1, 8)],
            Box::new(move |_| {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 { Err(CoreError::Network("down".into())) } else { Ok(Some(source("r", 1, 100))) }
            }),
        );
        assert_eq!(s.next_batch(8).expect("batch").len(), 8);
        assert_eq!(s.next_batch(100).expect("batch").len(), 100);
        assert!(s.seeds.len() <= MAX_SEEDS, "{} seeds", s.seeds.len());
    }

    #[test]
    fn home_mixes_dedups_in_order() {
        let j = r#"{"items":[{"type":"HORIZONTAL_LIST","items":[
            {"type":"MIX","data":{"id":"m1","titleTextInfo":{"text":"My Mix 1"},"subtitleTextInfo":{"text":"A, B"},"mixImages":[{"url":"s"},{"url":"l"}]}},
            {"type":"ALBUM","data":{"id":1,"title":"x"}},
            {"type":"MIX","data":{"id":"m2","titleTextInfo":{"text":"My Daily Discovery"}}}]},
            {"type":"HORIZONTAL_LIST","items":[{"type":"MIX","data":{"id":"m1","titleTextInfo":{"text":"My Mix 1"}}}]}]}"#;
        let page: legacy::Page2 = serde_json::from_str(j).expect("page");
        let m = home_mixes(&page);
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m1", "m2"]);
        assert_eq!(m[0].image_url, "l");
        assert_eq!(m[1].title, "My Daily Discovery");
    }
}
