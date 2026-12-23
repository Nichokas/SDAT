//! Port of `internal/state`: favourite ID caches and the signed-in state.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rand::seq::IndexedRandom;

use crate::error::CoreResult as Result;

use crate::signals::State;
use crate::{api, global_signal};

global_signal!(pub fn signed_in_changed() -> State<bool> = State::new(crate::auth::tokens().has_refresh_token()));

/// Re-reads the keyring and notifies listeners if the signed-in state changed
/// (Go: triggerSignedInChanged). Main thread only.
pub fn notify_signed_in_changed() {
    let now = crate::auth::tokens().has_refresh_token();
    if signed_in_changed().get() != now {
        signed_in_changed().set(now);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Albums,
    Artists,
    Mixes,
    Playlists,
    Tracks,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct IdList {
    items: Vec<String>,
    set: HashSet<String>,
}

impl IdList {
    fn new(items: Vec<String>) -> Self {
        let set = items.iter().cloned().collect();
        Self { items, set }
    }
}

#[derive(Debug)]
struct V1Lists {
    albums: IdList,
    artists: IdList,
    playlists: IdList,
    tracks: IdList,
}

impl V1Lists {
    fn from_api(lists: api::legacy::FavouritesIdLists) -> Self {
        Self {
            albums: IdList::new(lists.album),
            artists: IdList::new(lists.artist),
            playlists: IdList::new(lists.playlist),
            tracks: IdList::new(lists.track),
        }
    }

    fn get(&self, kind: Kind) -> &IdList {
        match kind {
            Kind::Albums => &self.albums,
            Kind::Artists => &self.artists,
            Kind::Playlists => &self.playlists,
            Kind::Tracks | Kind::Mixes => &self.tracks,
        }
    }
}

#[derive(Debug)]
struct Cached<T> {
    uid: String,
    etag: String,
    data: T,
    last_fetched: Instant,
}

#[derive(Debug)]
struct Inner<T> {
    cached: Option<Cached<T>>,
    /// Bumped on reset/invalidation so an in-flight fetch can't store stale data.
    generation: u64,
}

impl<T> Inner<T> {
    const fn new() -> Self {
        Self { cached: None, generation: 0 }
    }

    fn fresh(&self, uid: &str, ttl: Duration) -> Option<&T> {
        let cached = self.cached.as_ref()?;
        (cached.uid == uid && cached.last_fetched.elapsed() < ttl).then_some(&cached.data)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum FetchOutcome<T> {
    Data(T, String),
    NotModified,
    Invalidated,
}

#[derive(Debug)]
struct CacheStore<T> {
    inner: Mutex<Inner<T>>,
    /// Serializes network refreshes so concurrent misses coalesce without blocking `reset` or `bust`.
    fetch_lock: Mutex<()>,
}

impl<T> CacheStore<T> {
    const fn new() -> Self {
        Self { inner: Mutex::new(Inner::new()), fetch_lock: Mutex::new(()) }
    }

    fn bust(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.cached = None;
        inner.generation = inner.generation.wrapping_add(1);
    }

    fn generation(&self) -> u64 {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).generation
    }

    fn still_valid(&self, uid: &str, generation: u64, user_id: impl FnOnce() -> String) -> bool {
        self.generation() == generation && user_id() == uid
    }

    fn read_with<R>(
        &self,
        ttl: Duration,
        user_id: impl Fn() -> String,
        mut fetch: impl FnMut(&str, &str, u64) -> Result<FetchOutcome<T>>,
        empty: impl Fn() -> R,
        project: impl Fn(&T) -> R,
    ) -> Result<R> {
        let uid = user_id();
        if uid.is_empty() {
            log::debug!("not logged in, ignoring favourite fetch");
            return Ok(empty());
        }
        {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(data) = inner.fresh(&uid, ttl) {
                return Ok(project(data));
            }
        }

        // Release `inner` before HTTP so `reset` and `bust` never wait on I/O,
        // while `fetch_lock` coalesces concurrent misses and preserves order.
        let _fetch = self.fetch_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for _ in 0..MAX_FETCH_ATTEMPTS {
            let uid = user_id();
            if uid.is_empty() {
                log::debug!("not logged in, ignoring favourite fetch");
                return Ok(empty());
            }
            let (etag, generation) = {
                let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(data) = inner.fresh(&uid, ttl) {
                    return Ok(project(data));
                }
                let etag = inner
                    .cached
                    .as_ref()
                    .filter(|c| c.uid == uid && !c.etag.is_empty())
                    .map_or_else(String::new, |c| c.etag.clone());
                (etag, inner.generation)
            };

            let outcome = match fetch(&uid, &etag, generation) {
                Ok(outcome) => outcome,
                Err(e) => {
                    if !self.still_valid(&uid, generation, &user_id) {
                        continue;
                    }
                    return Err(e);
                }
            };
            let fetched = match outcome {
                FetchOutcome::Invalidated => continue,
                FetchOutcome::Data(data, new_etag) => Some((data, new_etag)),
                FetchOutcome::NotModified => None,
            };

            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.generation != generation || user_id() != uid {
                continue;
            }
            if let Some((data, new_etag)) = fetched {
                let out = project(&data);
                inner.cached = Some(Cached { uid, etag: new_etag, data, last_fetched: Instant::now() });
                return Ok(out);
            }
            if !etag.is_empty()
                && let Some(cached) = &mut inner.cached
                && cached.uid == uid
                && cached.etag == etag
            {
                cached.last_fetched = Instant::now();
                return Ok(project(&cached.data));
            }
            crate::error::bail!("favourite IDs returned not modified without a matching cached ETag");
        }

        if user_id().is_empty() {
            log::debug!("not logged in, ignoring favourite fetch");
            return Ok(empty());
        }
        Err(crate::error::CoreError::Other("favourite cache invalidated during fetch".into()))
    }
}

/// All four v1 favourite kinds arrive in a single TIDAL response, so they share one store.
static V1_STORE: CacheStore<V1Lists> = CacheStore::new();

#[derive(Debug)]
enum Backing {
    SharedV1(&'static CacheStore<V1Lists>),
    Mixes(CacheStore<IdList>),
}

#[derive(Debug)]
pub struct FavouriteCache {
    kind: Kind,
    backing: Backing,
}

pub static ALBUMS: FavouriteCache = FavouriteCache::shared_v1(Kind::Albums);
pub static ARTISTS: FavouriteCache = FavouriteCache::shared_v1(Kind::Artists);
pub static MIXES: FavouriteCache = FavouriteCache { kind: Kind::Mixes, backing: Backing::Mixes(CacheStore::new()) };
pub static PLAYLISTS: FavouriteCache = FavouriteCache::shared_v1(Kind::Playlists);
pub static TRACKS: FavouriteCache = FavouriteCache::shared_v1(Kind::Tracks);

const TTL: Duration = Duration::from_mins(5);
const MAX_FETCH_ATTEMPTS: usize = 3;
const MAX_MIX_PAGES: usize = 200;

impl FavouriteCache {
    const fn shared_v1(kind: Kind) -> Self {
        FavouriteCache { kind, backing: Backing::SharedV1(&V1_STORE) }
    }

    fn v1_kind(&self) -> &'static str {
        match self.kind {
            Kind::Albums => "albums",
            Kind::Artists => "artists",
            Kind::Playlists => "playlists",
            Kind::Tracks => "tracks",
            Kind::Mixes => "mixes",
        }
    }

    /// Blocking. Call from a worker thread.
    pub fn add(&self, id: &str) -> Result<()> {
        let uid = crate::auth::tokens().user_id();
        if uid.is_empty() {
            log::debug!("not logged in, ignoring favourite addition");
            return Ok(());
        }
        let r = match self.kind {
            Kind::Mixes => api::favourite_mix_add(id),
            _ => api::account().and_then(|account| api::favourite_add(&account, self.v1_kind(), id)),
        };
        self.bust();
        r
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let uid = crate::auth::tokens().user_id();
        if uid.is_empty() {
            log::debug!("not logged in, ignoring favourite removal");
            return Ok(());
        }
        let r = match self.kind {
            Kind::Mixes => api::favourite_mix_remove(id),
            _ => api::favourite_remove(&uid, self.v1_kind(), id),
        };
        self.bust();
        r
    }

    /// Drops the cached ids and `ETag` so the next fetch requests a fresh list
    /// instead of revalidating stale items with `304 Not Modified`.
    pub fn bust(&self) {
        match &self.backing {
            Backing::SharedV1(store) => store.bust(),
            Backing::Mixes(store) => store.bust(),
        }
    }

    /// Forgets the cached ids and `ETag` (another account's).
    pub fn reset(&self) {
        self.bust();
    }

    fn fetch_mixes_with(
        store: &CacheStore<IdList>,
        uid: &str,
        generation: u64,
        user_id: impl Fn() -> String,
        mut fetch_page: impl FnMut(&str, &str) -> Result<(api::legacy::FavouritesIds, String)>,
    ) -> Result<FetchOutcome<IdList>> {
        if !store.still_valid(uid, generation, &user_id) {
            return Ok(FetchOutcome::Invalidated);
        }
        let mut cursor = String::new();
        let mut etag = String::new();
        let mut items = Vec::new();
        let mut seen_cursors = HashSet::new();
        for _ in 0..MAX_MIX_PAGES {
            let (list, next_etag) = fetch_page(&cursor, &etag)?;
            if !store.still_valid(uid, generation, &user_id) {
                return Ok(FetchOutcome::Invalidated);
            }
            etag = next_etag;
            if items.is_empty() {
                items = list.content;
            } else {
                items.extend(list.content);
            }
            if list.cursor.is_empty() {
                return Ok(FetchOutcome::Data(IdList::new(items), etag));
            }
            if !seen_cursors.insert(list.cursor.clone()) {
                crate::error::bail!("favourite mix pagination returned a repeated cursor");
            }
            cursor = list.cursor;
        }
        crate::error::bail!("favourite mix pagination exceeded {MAX_MIX_PAGES} pages");
    }

    fn read<R>(&self, empty: impl Fn() -> R, project: impl Fn(&IdList) -> R) -> Result<R> {
        let user_id = || crate::auth::tokens().user_id();
        match &self.backing {
            Backing::SharedV1(store) => store.read_with(
                TTL,
                user_id,
                |uid, etag, _| {
                    Ok(match api::favourite_ids(uid, etag)? {
                        Some((lists, etag)) => FetchOutcome::Data(V1Lists::from_api(lists), etag),
                        None => FetchOutcome::NotModified,
                    })
                },
                empty,
                |lists| project(lists.get(self.kind)),
            ),
            Backing::Mixes(store) => store.read_with(
                TTL,
                user_id,
                |uid, _, generation| Self::fetch_mixes_with(store, uid, generation, user_id, api::favourite_mix_ids),
                empty,
                project,
            ),
        }
    }

    pub fn get(&self) -> Result<Vec<String>> {
        self.read(Vec::new, |list| list.items.clone())
    }

    pub fn contains(&self, id: &str) -> Result<bool> {
        self.read(|| false, |list| list.set.contains(id))
    }

    /// Non-blocking cache lookup: returns `Some(bool)` when the current user's
    /// cache is already warm (or logged out), and `None` when a network fetch is needed.
    pub fn contains_cached(&self, id: &str) -> Option<bool> {
        let uid = crate::auth::tokens().user_id();
        if uid.is_empty() {
            return Some(false);
        }
        match &self.backing {
            Backing::SharedV1(store) => {
                let inner = store.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                inner.fresh(&uid, TTL).map(|lists| lists.get(self.kind).set.contains(id))
            }
            Backing::Mixes(store) => {
                let inner = store.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                inner.fresh(&uid, TTL).map(|list| list.set.contains(id))
            }
        }
    }

    /// One random favourite ID without cloning the whole list.
    pub fn random(&self) -> Result<Option<String>> {
        self.read(|| None, |list| list.items.choose(&mut rand::rng()).cloned())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn items(list: Vec<String>, etag: String) -> FetchOutcome<IdList> {
        FetchOutcome::Data(IdList::new(list), etag)
    }

    impl CacheStore<IdList> {
        fn get_with(
            &self,
            ttl: Duration,
            user_id: impl Fn() -> String,
            fetch: impl FnMut(&str, &str, u64) -> Result<FetchOutcome<IdList>>,
        ) -> Result<Vec<String>> {
            self.read_with(ttl, user_id, fetch, Vec::new, |list| list.items.clone())
        }

        fn reset(&self) {
            self.bust();
        }
    }

    #[test]
    fn ttl_expired_304_refreshes_cache_and_preserves_etag() {
        let cache = CacheStore::<IdList>::new();
        let mut calls = 0usize;

        let seeded = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |uid, etag, _| {
                    calls += 1;
                    assert_eq!(uid, "account-a");
                    assert_eq!(etag, "");
                    Ok(items(vec!["album-1".to_owned()], "\"e1\"".to_owned()))
                },
            )
            .expect("seed cache");
        assert_eq!(seeded, ["album-1"]);
        assert_eq!(calls, 1);

        let hit = cache
            .get_with(TTL, || "account-a".to_owned(), |_, _, _| panic!("expected cache hit"))
            .expect("cache hit");
        assert_eq!(hit, ["album-1"]);

        let revalidated = cache
            .get_with(
                Duration::ZERO,
                || "account-a".to_owned(),
                |uid, etag, _| {
                    calls += 1;
                    assert_eq!(uid, "account-a");
                    assert_eq!(etag, "\"e1\"");
                    Ok(FetchOutcome::NotModified)
                },
            )
            .expect("304 revalidation");
        assert_eq!(revalidated, ["album-1"]);
        assert_eq!(calls, 2);

        let hit_after_304 = cache
            .get_with(TTL, || "account-a".to_owned(), |_, _, _| panic!("expected fresh cache after 304"))
            .expect("fresh hit after 304");
        assert_eq!(hit_after_304, ["album-1"]);

        let second_304 = cache
            .get_with(
                Duration::ZERO,
                || "account-a".to_owned(),
                |_, etag, _| {
                    calls += 1;
                    assert_eq!(etag, "\"e1\"");
                    Ok(FetchOutcome::NotModified)
                },
            )
            .expect("second 304 revalidation");
        assert_eq!(second_304, ["album-1"]);
        assert_eq!(calls, 3);
    }

    #[test]
    fn ttl_expired_without_etag_omits_if_none_match_and_rejects_304() {
        let cache = CacheStore::<IdList>::new();

        let seeded = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |_, etag, _| {
                    assert_eq!(etag, "");
                    Ok(items(vec!["album-1".to_owned()], String::new()))
                },
            )
            .expect("seed without etag");
        assert_eq!(seeded, ["album-1"]);
        let seeded_at = cache.inner.lock().expect("lock").cached.as_ref().expect("cached").last_fetched;

        let err = cache
            .get_with(
                Duration::ZERO,
                || "account-a".to_owned(),
                |_, etag, _| {
                    assert_eq!(etag, "");
                    Ok(FetchOutcome::NotModified)
                },
            )
            .expect_err("unexpected 304 without etag must error");
        assert!(err.to_string().contains("not modified"), "unexpected error: {err}");
        assert_eq!(cache.inner.lock().expect("lock").cached.as_ref().expect("cached").last_fetched, seeded_at);
    }

    #[test]
    fn bust_clears_etag_and_prevents_304_restoring_stale_items() {
        let cache = CacheStore::<IdList>::new();

        let seeded = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |_, etag, _| {
                    assert_eq!(etag, "");
                    Ok(items(vec!["track-old".to_owned()], "\"e1\"".to_owned()))
                },
            )
            .expect("seed cache");
        assert_eq!(seeded, ["track-old"]);

        cache.bust();

        let err = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |_, etag, _| {
                    assert_eq!(etag, "");
                    Ok(FetchOutcome::NotModified)
                },
            )
            .expect_err("304 after bust must fail");
        assert!(err.to_string().contains("not modified"), "unexpected error: {err}");
        assert!(cache.inner.lock().expect("lock").cached.is_none());

        let fresh = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |_, etag, _| {
                    assert_eq!(etag, "");
                    Ok(items(vec!["track-new".to_owned()], "\"e2\"".to_owned()))
                },
            )
            .expect("fresh fetch after bust");
        assert_eq!(fresh, ["track-new"]);
    }

    #[test]
    fn ttl_expired_304_invalidated_by_bust_retries_without_etag() {
        let cache = CacheStore::<IdList>::new();

        cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |_, _, _| Ok(items(vec!["track-old".to_owned()], "\"e1\"".to_owned())),
            )
            .expect("seed cache");

        let mut attempts = 0usize;
        let out = cache
            .get_with(
                Duration::ZERO,
                || "account-a".to_owned(),
                |_, etag, _| {
                    attempts += 1;
                    match attempts {
                        1 => {
                            assert_eq!(etag, "\"e1\"");
                            cache.bust();
                            Ok(FetchOutcome::NotModified)
                        }
                        2 => {
                            assert_eq!(etag, "");
                            Ok(items(vec!["track-new".to_owned()], "\"e2\"".to_owned()))
                        }
                        other => panic!("unexpected attempt {other}"),
                    }
                },
            )
            .expect("retry after mid-flight bust");
        assert_eq!(out, ["track-new"]);
        assert_eq!(attempts, 2);

        let cached = cache
            .get_with(TTL, || "account-a".to_owned(), |_, _, _| panic!("expected cached retry result"))
            .expect("cached new items");
        assert_eq!(cached, ["track-new"]);
    }

    #[test]
    fn ttl_expired_304_invalidated_by_account_switch_and_reset_retries_without_etag() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());

        cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |_, _, _| Ok(items(vec!["album-a".to_owned()], "\"e-a\"".to_owned())),
            )
            .expect("seed account-a");

        let mut attempts = 0usize;
        let out = cache
            .get_with(
                Duration::ZERO,
                || account.borrow().clone(),
                |uid, etag, _| {
                    attempts += 1;
                    match attempts {
                        1 => {
                            assert_eq!(uid, "account-a");
                            assert_eq!(etag, "\"e-a\"");
                            *account.borrow_mut() = "account-b".to_owned();
                            cache.reset();
                            Ok(FetchOutcome::NotModified)
                        }
                        2 => {
                            assert_eq!(uid, "account-b");
                            assert_eq!(etag, "");
                            Ok(items(vec!["album-b".to_owned()], "\"e-b\"".to_owned()))
                        }
                        other => panic!("unexpected attempt {other}"),
                    }
                },
            )
            .expect("retry for account-b");
        assert_eq!(out, ["album-b"]);
        assert_eq!(attempts, 2);
    }

    #[test]
    fn ttl_expired_304_invalidated_by_sign_out_and_reset_returns_empty() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());

        cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |_, _, _| Ok(items(vec!["album-a".to_owned()], "\"e-a\"".to_owned())),
            )
            .expect("seed account-a");

        let mut attempts = 0usize;
        let out = cache
            .get_with(
                Duration::ZERO,
                || account.borrow().clone(),
                |uid, etag, _| {
                    attempts += 1;
                    assert_eq!(uid, "account-a");
                    assert_eq!(etag, "\"e-a\"");
                    account.borrow_mut().clear();
                    cache.reset();
                    Ok(FetchOutcome::NotModified)
                },
            )
            .expect("signed out after 304");
        assert_eq!(out, Vec::<String>::new());
        assert_eq!(attempts, 1);
    }

    #[test]
    fn account_switch_without_reset_omits_previous_etag_and_rejects_304() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());

        cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |_, _, _| Ok(items(vec!["artist-a".to_owned()], "\"e-a\"".to_owned())),
            )
            .expect("seed account-a");

        *account.borrow_mut() = "account-b".to_owned();

        let err = cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |uid, etag, _| {
                    assert_eq!(uid, "account-b");
                    assert_eq!(etag, "");
                    Ok(FetchOutcome::NotModified)
                },
            )
            .expect_err("304 on account switch must not reuse prior account items");
        assert!(err.to_string().contains("not modified"), "unexpected error: {err}");

        let out = cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |uid, etag, _| {
                    assert_eq!(uid, "account-b");
                    assert_eq!(etag, "");
                    Ok(items(vec!["artist-b".to_owned()], "\"e-b\"".to_owned()))
                },
            )
            .expect("fetch account-b");
        assert_eq!(out, ["artist-b"]);
    }

    #[test]
    fn mixes_single_page_invalidated_by_account_switch_and_reset_is_discarded() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());
        let mut page_calls = 0usize;
        let mut invalidated_seen = false;

        let out = cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |uid, _, generation| {
                    let outcome = FavouriteCache::fetch_mixes_with(&cache, uid, generation, || account.borrow().clone(), |cursor, etag| {
                        page_calls += 1;
                        assert_eq!(cursor, "");
                        assert_eq!(etag, "");
                        match page_calls {
                            1 => {
                                assert_eq!(uid, "account-a");
                                *account.borrow_mut() = "account-b".to_owned();
                                cache.reset();
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-a-stale".to_owned()] },
                                    "\"mix-e-a\"".to_owned(),
                                ))
                            }
                            2 => {
                                assert_eq!(uid, "account-b");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-b".to_owned()] },
                                    "\"mix-e-b\"".to_owned(),
                                ))
                            }
                            other => panic!("unexpected mixes page call {other}"),
                        }
                    })?;
                    if page_calls == 1 {
                        assert_eq!(outcome, FetchOutcome::Invalidated);
                        invalidated_seen = true;
                    }
                    Ok(outcome)
                },
            )
            .expect("retry mixes for account-b");

        assert!(invalidated_seen);
        assert_eq!(page_calls, 2);
        assert_eq!(out, ["mix-b"]);

        let cached = cache.inner.lock().expect("lock");
        let cached = cached.cached.as_ref().expect("account-b cached");
        assert_eq!(cached.uid, "account-b");
        assert_eq!(cached.data.items, ["mix-b"]);
    }

    #[test]
    fn mixes_single_page_invalidated_by_reset_or_account_switch_without_reset_is_discarded() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());
        let mut page_calls = 0usize;

        let out = cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |uid, _, generation| {
                    let outcome = FavouriteCache::fetch_mixes_with(&cache, uid, generation, || account.borrow().clone(), |cursor, etag| {
                        page_calls += 1;
                        assert_eq!(cursor, "");
                        assert_eq!(etag, "");
                        match page_calls {
                            1 => {
                                assert_eq!(uid, "account-a");
                                cache.reset();
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-a-old".to_owned()] },
                                    "\"e1\"".to_owned(),
                                ))
                            }
                            2 => {
                                assert_eq!(uid, "account-a");
                                *account.borrow_mut() = "account-b".to_owned();
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-a-stale".to_owned()] },
                                    "\"e2\"".to_owned(),
                                ))
                            }
                            3 => {
                                assert_eq!(uid, "account-b");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-b".to_owned()] },
                                    "\"e3\"".to_owned(),
                                ))
                            }
                            other => panic!("unexpected mixes page call {other}"),
                        }
                    })?;
                    if page_calls < 3 {
                        assert_eq!(outcome, FetchOutcome::Invalidated);
                    }
                    Ok(outcome)
                },
            )
            .expect("retry mixes across reset and un-reset account switch");

        assert_eq!(page_calls, 3);
        assert_eq!(out, ["mix-b"]);
        let cached = cache.inner.lock().expect("lock");
        let cached = cached.cached.as_ref().expect("account-b cached");
        assert_eq!(cached.uid, "account-b");
        assert_eq!(cached.data.items, ["mix-b"]);
    }

    #[test]
    fn mixes_fetch_invalidated_before_initial_request_skips_page_fetch() {
        let cache = CacheStore::<IdList>::new();
        let initial_gen = cache.generation();
        cache.reset();

        let by_generation = FavouriteCache::fetch_mixes_with(&cache, "account-a", initial_gen, || "account-a".to_owned(), |_, _| {
            panic!("stale generation must not start mixes request");
        })
        .expect("generation check");
        assert_eq!(by_generation, FetchOutcome::Invalidated);

        let current_gen = cache.generation();
        let by_account = FavouriteCache::fetch_mixes_with(&cache, "account-a", current_gen, || "account-b".to_owned(), |_, _| {
            panic!("mismatched account must not start mixes request");
        })
        .expect("account check");
        assert_eq!(by_account, FetchOutcome::Invalidated);
    }

    #[test]
    fn mixes_multipage_invalidated_on_final_page_is_discarded() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());
        let mut page_calls = 0usize;

        let out = cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |uid, _, generation| {
                    FavouriteCache::fetch_mixes_with(&cache, uid, generation, || account.borrow().clone(), |cursor, etag| {
                        page_calls += 1;
                        match page_calls {
                            1 => {
                                assert_eq!(uid, "account-a");
                                assert_eq!(cursor, "");
                                assert_eq!(etag, "");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: "page-2".to_owned(), content: vec!["mix-a-1".to_owned()] },
                                    "\"e-p1\"".to_owned(),
                                ))
                            }
                            2 => {
                                assert_eq!(uid, "account-a");
                                assert_eq!(cursor, "page-2");
                                assert_eq!(etag, "\"e-p1\"");
                                *account.borrow_mut() = "account-b".to_owned();
                                cache.reset();
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-a-2".to_owned()] },
                                    "\"e-p2\"".to_owned(),
                                ))
                            }
                            3 => {
                                assert_eq!(uid, "account-b");
                                assert_eq!(cursor, "");
                                assert_eq!(etag, "");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-b-1".to_owned()] },
                                    "\"e-b1\"".to_owned(),
                                ))
                            }
                            other => panic!("unexpected mixes page call {other}"),
                        }
                    })
                },
            )
            .expect("retry after multipage invalidation");

        assert_eq!(page_calls, 3);
        assert_eq!(out, ["mix-b-1"]);
        let cached = cache.inner.lock().expect("lock");
        let cached = cached.cached.as_ref().expect("account-b cached");
        assert_eq!(cached.uid, "account-b");
        assert_eq!(cached.data.items, ["mix-b-1"]);
    }

    #[test]
    fn account_switch_without_reset_during_fetch_rejects_commit_and_retries() {
        let cache = CacheStore::<IdList>::new();
        let account = RefCell::new("account-a".to_owned());
        let mut attempts = 0usize;

        let out = cache
            .get_with(
                TTL,
                || account.borrow().clone(),
                |uid, _, _| {
                    attempts += 1;
                    match attempts {
                        1 => {
                            assert_eq!(uid, "account-a");
                            *account.borrow_mut() = "account-b".to_owned();
                            Ok(items(vec!["mix-a-stale".to_owned()], "\"e-a\"".to_owned()))
                        }
                        2 => {
                            assert_eq!(uid, "account-b");
                            Ok(items(vec!["mix-b".to_owned()], "\"e-b\"".to_owned()))
                        }
                        other => panic!("unexpected attempt {other}"),
                    }
                },
            )
            .expect("retry for account-b");

        assert_eq!(attempts, 2);
        assert_eq!(out, ["mix-b"]);
        let cached = cache.inner.lock().expect("lock");
        let cached = cached.cached.as_ref().expect("account-b cached");
        assert_eq!(cached.uid, "account-b");
        assert_eq!(cached.data.items, ["mix-b"]);
    }

    #[test]
    fn mixes_repeated_cursor_terminates_without_caching() {
        let cache = CacheStore::<IdList>::new();
        let mut page_calls = 0usize;

        let err = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |uid, _, generation| {
                    FavouriteCache::fetch_mixes_with(&cache, uid, generation, || "account-a".to_owned(), |cursor, _| {
                        page_calls += 1;
                        match page_calls {
                            1 => {
                                assert_eq!(cursor, "");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: "page-2".to_owned(), content: vec!["mix-1".to_owned()] },
                                    "\"e1\"".to_owned(),
                                ))
                            }
                            2 => {
                                assert_eq!(cursor, "page-2");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: "page-3".to_owned(), content: vec!["mix-2".to_owned()] },
                                    "\"e2\"".to_owned(),
                                ))
                            }
                            3 => {
                                assert_eq!(cursor, "page-3");
                                Ok((
                                    api::legacy::FavouritesIds { cursor: "page-2".to_owned(), content: vec!["mix-3".to_owned()] },
                                    "\"e3\"".to_owned(),
                                ))
                            }
                            other => panic!("unexpected mixes page call {other}"),
                        }
                    })
                },
            )
            .expect_err("repeated cursor must error instead of looping");

        assert!(err.to_string().contains("repeated cursor"), "unexpected error: {err}");
        assert_eq!(page_calls, 3);
        assert!(cache.inner.lock().expect("lock").cached.is_none());

        let recovered = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |uid, _, generation| {
                    FavouriteCache::fetch_mixes_with(&cache, uid, generation, || "account-a".to_owned(), |cursor, _| {
                        assert_eq!(cursor, "");
                        Ok((
                            api::legacy::FavouritesIds { cursor: String::new(), content: vec!["mix-ok".to_owned()] },
                            "\"e-ok\"".to_owned(),
                        ))
                    })
                },
            )
            .expect("subsequent refresh after repeated cursor must succeed");
        assert_eq!(recovered, ["mix-ok"]);
    }

    #[test]
    fn mixes_pagination_exceeding_max_pages_terminates_without_caching() {
        let cache = CacheStore::<IdList>::new();
        let mut page_calls = 0usize;

        let err = cache
            .get_with(
                TTL,
                || "account-a".to_owned(),
                |uid, _, generation| {
                    FavouriteCache::fetch_mixes_with(&cache, uid, generation, || "account-a".to_owned(), |_, _| {
                        page_calls += 1;
                        Ok((
                            api::legacy::FavouritesIds {
                                cursor: format!("page-{page_calls}"),
                                content: vec![format!("mix-{page_calls}")],
                            },
                            format!("\"e-{page_calls}\""),
                        ))
                    })
                },
            )
            .expect_err("pagination past MAX_MIX_PAGES must error");

        assert!(err.to_string().contains("exceeded"), "unexpected error: {err}");
        assert_eq!(page_calls, MAX_MIX_PAGES);
        assert!(cache.inner.lock().expect("lock").cached.is_none());
    }
}
