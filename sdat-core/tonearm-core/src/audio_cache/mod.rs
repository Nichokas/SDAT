//! On-disk cache of whole tracks, so a replay or the next track plays without the network.

pub mod hls;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use url::Url;

use crate::error::{CoreError, CoreResult};
use crate::api::openapi;
use crate::model::{Normalization, StreamRequest, TrackManifest, TrackQuality};

/// Size limits a front end offers. 0 turns the cache off: nothing is filled and everything not playing is evicted.
pub const LIMIT_PRESETS: [u64; 6] = [0, 512 << 20, 1 << 30, 2 << 30, 5 << 30, 10 << 30];
pub const LIMIT_DEFAULT: u64 = 2 << 30;

const INDEX: &str = "index.json";
const TRIES: u32 = 3;
/// What plays now and what plays next.
const PROTECTED: usize = 2;
/// Far more than a segment or playlist: a bigger body is not one, and must not fill the memory.
const MAX_RESPONSE: usize = 64 << 20;
/// Parallel HLS media-segment downloads after the init and first media segment succeed; also caps buffered segments.
const SEGMENT_CONCURRENCY: usize = 4;

/// A TIDAL track id: digits only, because it becomes a file name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackId(String);

impl TrackId {
    pub fn parse(s: &str) -> CoreResult<Self> {
        if (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self(s.to_owned()))
        } else {
            Err(CoreError::Other(format!("invalid track id {s:?}")))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a player needs to play a cached track without the network.
#[derive(Debug, Clone, PartialEq)]
pub struct Cached {
    pub track_id: String,
    /// The whole fragmented MP4.
    pub mp4: PathBuf,
    /// A byte-range playlist over `mp4`.
    pub playlist: PathBuf,
    /// Tier TIDAL delivered.
    pub quality: TrackQuality,
    pub formats: Vec<String>,
    pub track_norm: Option<Normalization>,
    pub album_norm: Option<Normalization>,
    pub bytes: u64,
    /// Opaque bytes the front end stored with the fill.
    pub label: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub bytes: u64,
    pub tracks: u32,
    pub limit: u64,
}

const fn rank(q: TrackQuality) -> u8 {
    match q {
        TrackQuality::Lossy => 0,
        TrackQuality::High => 1,
        TrackQuality::Lossless => 2,
        TrackQuality::HighResLossless => 3,
    }
}

/// A copy fetched for `requested` and delivered as `delivered` plays when `wanted` asks for no more.
///
/// TIDAL delivers the best tier a track has up to the requested one, so a lossless delivery serves up to its
/// requested tier: comparing only the delivered tier would refill a CD-only track on every hi-res play. A lossy
/// delivery serves only its own tier, because TIDAL also sends AAC without a session or subscription, and that copy
/// must not stand in for lossless once the user signs in.
pub const fn serves(requested: TrackQuality, delivered: TrackQuality, wanted: TrackQuality) -> bool {
    rank(requested) >= rank(wanted) && (rank(delivered) >= rank(wanted) || rank(delivered) >= rank(TrackQuality::Lossless))
}

/// [`serves`] with Dolby Atmos. TIDAL sends a track's Atmos mix for any tier once a request asks for Atmos, so an Atmos
/// copy plays for every Atmos request and for nothing else. A stereo copy fetched without asking for Atmos never
/// stands in for an Atmos request: the track may have a mix.
const fn serves_request(requested: StreamRequest, delivered: TrackQuality, delivered_atmos: bool, wanted: StreamRequest) -> bool {
    if delivered_atmos {
        wanted.atmos
    } else {
        (requested.atmos || !wanted.atmos) && serves(requested.quality, delivered, wanted.quality)
    }
}

/// Whether a fill for `running` also fetches what `wanted` asks for, so `wanted` can wait for it.
const fn covers(running: StreamRequest, wanted: StreamRequest) -> bool {
    running.atmos == wanted.atmos && rank(running.quality) >= rank(wanted.quality)
}

/// Where a fill gets its bytes.
pub trait Upstream: Send + Sync {
    fn manifest(&self, track: &TrackId, request: StreamRequest) -> CoreResult<TrackManifest>;
    /// The body and the URL it came from after redirects, which relative playlist entries resolve against.
    fn get(&self, url: &Url, cancel: &AtomicBool) -> CoreResult<(Vec<u8>, Url)>;
}

#[derive(Debug)]
struct Tidal(reqwest::blocking::Client);

impl Upstream for Tidal {
    fn manifest(&self, track: &TrackId, request: StreamRequest) -> CoreResult<TrackManifest> {
        crate::service::get_track_manifest_hls(track.as_str(), request)
    }

    fn get(&self, url: &Url, cancel: &AtomicBool) -> CoreResult<(Vec<u8>, Url)> {
        let mut resp = self.0.get(url.clone()).send()?.error_for_status()?;
        let from = resp.url().clone();
        let mut body = Vec::with_capacity(resp.content_length().unwrap_or(0).min(MAX_RESPONSE as u64) as usize);
        let mut buf = vec![0; 64 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            let n = resp.read(&mut buf).map_err(|e| CoreError::Network(e.to_string()))?;
            if n == 0 {
                return Ok((body, from));
            }
            if body.len() + n > MAX_RESPONSE {
                return Err(CoreError::Network(format!("response from {from} is over {MAX_RESPONSE} bytes")));
            }
            body.extend_from_slice(&buf[..n]);
        }
    }
}

fn cancelled() -> CoreError {
    CoreError::Cancelled("audio cache fill cancelled".into())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Entry {
    /// Names the files. Each fill takes a new one, so it never writes over a copy that is still playing.
    file: u64,
    requested: TrackQuality,
    /// The fill asked for Dolby Atmos; whether it came is in `formats`.
    #[serde(default)]
    atmos: bool,
    quality: TrackQuality,
    formats: Vec<String>,
    track_norm: Option<Normalization>,
    album_norm: Option<Normalization>,
    bytes: u64,
    last_used: u64,
    #[serde(with = "base64_bytes")]
    label: Vec<u8>,
}

impl Entry {
    fn serves(&self, wanted: StreamRequest) -> bool {
        serves_request(StreamRequest { quality: self.requested, atmos: self.atmos }, self.quality, openapi::is_atmos(&self.formats), wanted)
    }
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Index {
    clock: u64,
    entries: BTreeMap<String, Entry>,
}

mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        base64::engine::general_purpose::STANDARD.decode(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

fn stem(id: &str, file: u64) -> String {
    format!("{id}-{file}")
}

fn evictions<'a>(entries: &[(&'a str, u64, u64)], limit: u64, protect: &[&str]) -> Vec<&'a str> {
    let mut total = entries.iter().fold(0u64, |t, e| t.saturating_add(e.1));
    let mut candidates: Vec<_> = entries.iter().filter(|e| !protect.contains(&e.0)).collect();
    candidates.sort_by_key(|e| e.2);
    let mut out = Vec::new();
    for (id, bytes, _) in candidates {
        if total <= limit {
            break;
        }
        total = total.saturating_sub(*bytes);
        out.push(*id);
    }
    out
}

/// A fill [`Store::begin`] registered. Dropped unfinished, it releases the fills that joined it.
#[derive(Debug)]
pub struct Job<'a> {
    store: &'a Store,
    id: TrackId,
    request: StreamRequest,
    label: Vec<u8>,
    step: Step,
}

impl Job<'_> {
    /// The blocking rest of [`Store::fill`].
    pub fn finish(mut self) -> CoreResult<Cached> {
        let fill = match &self.step {
            Step::Hit(c) => return self.store.still_cached(c.clone()),
            Step::Join(running) => return self.store.still_cached(running.outcome()?),
            Step::Own(fill) => Arc::clone(fill),
        };
        let store = self.store;
        let stem = stem(self.id.as_str(), fill.file);
        let part = store.dir.join(format!("{stem}.part"));
        let result = store.download(&self.id, self.request, std::mem::take(&mut self.label), &fill, &part);
        let _ = fs::remove_file(&part);
        if result.is_err() {
            // No entry names a failed fill's files.
            for ext in ["m3u8.part", "mp4", "m3u8"] {
                let _ = fs::remove_file(store.dir.join(format!("{stem}.{ext}")));
            }
        }
        store.release(&self.id, &fill, result.clone());
        if result.is_err() && fill.next.get().is_some() {
            return store.still_cached(fill.outcome()?);
        }
        store.still_cached(result?)
    }
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        if let Step::Own(fill) = &self.step {
            self.store.release(&self.id, fill, Err(cancelled()));
        }
    }
}

#[derive(Debug)]
enum Step {
    Hit(Cached),
    Join(Arc<Fill>),
    Own(Arc<Fill>),
}

#[derive(Debug, Default)]
struct Fill {
    file: u64,
    requested: StreamRequest,
    cancel: AtomicBool,
    /// The fill for a higher tier that superseded this one; its copy serves this one's requests too.
    next: OnceLock<Arc<Fill>>,
    result: Mutex<Option<CoreResult<Cached>>>,
    done: Condvar,
}

impl Fill {
    fn wait(&self) -> CoreResult<Cached> {
        let mut r = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(r) = r.as_ref() {
                return r.clone();
            }
            r = self.done.wait(r).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The result of this fill, or of the fills that superseded it.
    fn outcome(&self) -> CoreResult<Cached> {
        let r = self.wait();
        match (&r, self.next.get()) {
            (Err(_), Some(next)) => next.outcome(),
            _ => r,
        }
    }

    /// The first result is the one every joined fill gets.
    fn finish(&self, r: CoreResult<Cached>) {
        self.result.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(r);
        self.done.notify_all();
    }
}

#[derive(Debug)]
struct State {
    index: Index,
    limit: u64,
    /// The last tracks a player looked up: their files are never deleted while they are here, even by `purge` or
    /// `remove`. Files nothing indexes go when their track leaves.
    recent: VecDeque<String>,
    /// Deferred file generations of protected tracks to unlink once they leave `recent`.
    unindexed: HashMap<String, Vec<u64>>,
    fills: HashMap<String, Arc<Fill>>,
}

impl State {
    fn protected(&self, id: &str) -> bool {
        self.recent.iter().any(|r| r == id)
    }
}

pub struct Store {
    dir: PathBuf,
    upstream: Box<dyn Upstream>,
    state: Mutex<State>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("dir", &self.dir).finish_non_exhaustive()
    }
}

impl Store {
    /// Opens `dir` and reconciles it with its index: `.part` files of an interrupted fill, entries whose files are
    /// missing or truncated, and files no entry names are deleted. Opening twice changes nothing more.
    pub fn open(dir: PathBuf, limit: u64, upstream: Box<dyn Upstream>) -> CoreResult<Self> {
        fs::create_dir_all(&dir)?;
        let loaded = fs::read(dir.join(INDEX)).ok().and_then(|b| serde_json::from_slice::<Index>(&b).ok());
        let mut dirty = loaded.is_none();
        let (index, reconciled) = reconcile(&dir, loaded.unwrap_or_default())?;
        dirty |= reconciled;
        let store = Self {
            dir,
            upstream,
            state: Mutex::new(State { index, limit, recent: VecDeque::new(), unindexed: HashMap::new(), fills: HashMap::new() }),
        };
        let mut st = store.lock();
        dirty |= store.evict(&mut st, None);
        if dirty {
            store.save(&st);
        }
        drop(st);
        Ok(store)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cached(&self, id: &str, e: &Entry) -> Cached {
        let stem = stem(id, e.file);
        Cached {
            track_id: id.to_owned(),
            mp4: self.dir.join(format!("{stem}.mp4")),
            playlist: self.dir.join(format!("{stem}.m3u8")),
            quality: e.quality,
            formats: e.formats.clone(),
            track_norm: e.track_norm,
            album_norm: e.album_norm,
            bytes: e.bytes,
            label: e.label.clone(),
        }
    }

    fn save(&self, st: &State) {
        let write = || -> CoreResult<()> {
            let tmp = self.dir.join(format!("{INDEX}.tmp"));
            fs::write(&tmp, serde_json::to_vec(&st.index)?)?;
            fs::rename(tmp, self.dir.join(INDEX))?;
            Ok(())
        };
        if let Err(e) = write() {
            log::warn!("failed to save the audio cache index error={e}");
        }
    }

    fn remove_pair(&self, id: &str, file: u64) {
        let stem = stem(id, file);
        for ext in ["mp4", "m3u8"] {
            let _ = fs::remove_file(self.dir.join(format!("{stem}.{ext}")));
        }
    }

    fn delete_files(&self, st: &mut State, id: &str, file: u64) {
        if st.protected(id) {
            st.unindexed.entry(id.to_owned()).or_default().push(file);
            return;
        }
        self.remove_pair(id, file);
    }

    /// Unlinks deferred copies of `id` directly without scanning the cache directory.
    fn delete_deferred_files(&self, st: &mut State, id: &str) {
        let Some(files) = st.unindexed.remove(id) else { return };
        let keep = st.index.entries.get(id).map(|e| e.file);
        for file in files {
            if keep != Some(file) {
                self.remove_pair(id, file);
            }
        }
    }

    fn evict(&self, st: &mut State, filled: Option<&str>) -> bool {
        let total = st.index.entries.values().fold(0u64, |t, e| t.saturating_add(e.bytes));
        if total <= st.limit {
            return false;
        }
        let entries: Vec<(&str, u64, u64)> = st.index.entries.iter().map(|(id, e)| (id.as_str(), e.bytes, e.last_used)).collect();
        let mut protect: Vec<&str> = st.recent.iter().map(String::as_str).collect();
        protect.extend(filled);
        let gone: Vec<String> = evictions(&entries, st.limit, &protect).into_iter().map(str::to_owned).collect();
        let evicted = !gone.is_empty();
        for id in gone {
            if let Some(e) = st.index.entries.remove(&id) {
                self.delete_files(st, &id, e.file);
            }
        }
        evicted
    }

    /// The entry of `id` that serves `wanted`. One whose files are missing or truncated is dropped.
    fn hit(&self, st: &mut State, id: &str, wanted: StreamRequest) -> Option<Cached> {
        let e = st.index.entries.get(id).filter(|e| e.serves(wanted))?;
        let c = self.cached(id, e);
        if intact(&c) {
            return Some(c);
        }
        log::warn!("cached audio of track {id} is missing or truncated; dropping it");
        let file = e.file;
        st.index.entries.remove(id);
        st.recent.retain(|r| r != id);
        self.delete_files(st, id, file);
        None
    }

    /// Whether the index holds a copy of `track_id` that serves `wanted`. Read-only: no use is counted and the
    /// files are not checked, so it is cheap enough to poll.
    pub fn has(&self, track_id: &str, wanted: StreamRequest) -> bool {
        self.lock().index.entries.get(track_id).is_some_and(|e| e.serves(wanted))
    }

    /// The cached copy of `track_id` that serves `wanted`, if its files are intact. Counts as a use, and keeps the
    /// copy's files on disk while it plays.
    pub fn lookup(&self, track_id: &str, wanted: StreamRequest) -> Option<Cached> {
        let mut st = self.lock();
        st.recent.retain(|r| r != track_id);
        st.recent.push_front(track_id.to_owned());
        let released = if st.recent.len() > PROTECTED { st.recent.split_off(PROTECTED) } else { VecDeque::new() };
        for id in &released {
            self.delete_deferred_files(&mut st, id);
        }
        // A track that just lost its protection may be over the limit.
        let mut dirty = self.evict(&mut st, None);
        let entries_before = st.index.entries.len();
        let c = self.hit(&mut st, track_id, wanted);
        if st.index.entries.len() != entries_before {
            dirty = true;
        }
        if c.is_some() {
            st.index.clock += 1;
            let clock = st.index.clock;
            if let Some(e) = st.index.entries.get_mut(track_id) {
                e.last_used = clock;
            }
            dirty = true;
        }
        if dirty {
            self.save(&st);
        }
        c
    }

    /// Downloads `track_id` for `request` unless a cached copy already serves it. Blocking. A second call for a track
    /// that is being filled waits for that fill instead of downloading it again.
    pub fn fill(&self, track_id: &str, request: StreamRequest, label: Vec<u8>) -> CoreResult<Cached> {
        self.begin(track_id, request, label)?.finish()
    }

    /// The non-blocking start of [`Store::fill`]: from its return, a cancel of `track_id` stops this fill.
    pub fn begin(&self, track_id: &str, request: StreamRequest, label: Vec<u8>) -> CoreResult<Job<'_>> {
        let id = TrackId::parse(track_id)?;
        let mut st = self.lock();
        if st.limit == 0 {
            return Err(CoreError::Cancelled("audio cache is off".into()));
        }
        let entries = st.index.entries.len();
        let hit = self.hit(&mut st, id.as_str(), request);
        if st.index.entries.len() != entries {
            self.save(&st);
        }
        let step = if let Some(c) = hit {
            Step::Hit(c)
        // A cancelled fill may take a while to notice; a new request starts its own instead of failing with it.
        } else if let Some(running) = st.fills.get(id.as_str()).filter(|f| !f.cancel.load(Ordering::Relaxed) && covers(f.requested, request)) {
            Step::Join(Arc::clone(running))
        } else {
            // A running fill gives way: its copy would not serve this request. Its waiters get this fill's copy only
            // when that serves them, so a switch to or from Atmos cancels them instead.
            st.index.clock += 1;
            let fill = Arc::new(Fill { file: st.index.clock, requested: request, ..Fill::default() });
            if let Some(running) = st.fills.get(id.as_str()).filter(|f| !f.cancel.load(Ordering::Relaxed)) {
                if covers(request, running.requested) {
                    let _ = running.next.set(Arc::clone(&fill));
                }
                running.cancel.store(true, Ordering::Relaxed);
            }
            st.fills.insert(id.0.clone(), Arc::clone(&fill));
            Step::Own(fill)
        };
        Ok(Job { store: self, id, request, label, step })
    }

    /// `c`, unless a purge or removal dropped it since it was found.
    fn still_cached(&self, c: Cached) -> CoreResult<Cached> {
        let st = self.lock();
        let indexed = st.index.entries.get(&c.track_id).is_some_and(|e| self.cached(&c.track_id, e).mp4 == c.mp4);
        if indexed { Ok(c) } else { Err(cancelled()) }
    }

    fn release(&self, id: &TrackId, fill: &Arc<Fill>, result: CoreResult<Cached>) {
        let mut st = self.lock();
        if st.fills.get(id.as_str()).is_some_and(|f| Arc::ptr_eq(f, fill)) {
            st.fills.remove(id.as_str());
        }
        drop(st);
        fill.finish(result);
    }

    fn get_with_retry(&self, url: &Url, cancel: &AtomicBool) -> CoreResult<(Vec<u8>, Url)> {
        let mut attempt = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            match self.upstream.get(url, cancel) {
                Ok(r) => return Ok(r),
                Err(e @ CoreError::Cancelled(_)) => return Err(e),
                Err(e) if attempt + 1 >= TRIES => return Err(e),
                Err(e) => log::debug!("audio cache request failed, retrying error={e}"),
            }
            attempt += 1;
            let until = Instant::now() + Duration::from_secs(u64::from(attempt));
            while Instant::now() < until && !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    fn write_segment(&self, id: &TrackId, out: &mut fs::File, body: &[u8], sizes: &mut Vec<u64>, total: &mut u64) -> CoreResult<()> {
        use std::io::Write;
        out.write_all(body)?;
        let len = body.len() as u64;
        sizes.push(len);
        *total = total.saturating_add(len);
        if *total > self.lock().limit {
            return Err(CoreError::Cancelled(format!("track {} is larger than the audio cache", id.as_str())));
        }
        Ok(())
    }

    fn download_rest(
        &self,
        id: &TrackId,
        rest: &[hls::Segment],
        cancel: &AtomicBool,
        out: &mut fs::File,
        sizes: &mut Vec<u64>,
        total: &mut u64,
    ) -> CoreResult<()> {
        struct Window {
            next_fetch: usize,
            next_write: usize,
            active_workers: usize,
            ready: BTreeMap<usize, Vec<u8>>,
            error: Option<CoreError>,
        }
        struct WorkerExit<'a>(&'a Mutex<Window>, &'a Condvar);
        impl Drop for WorkerExit<'_> {
            fn drop(&mut self) {
                let mut w = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                w.active_workers = w.active_workers.saturating_sub(1);
                self.1.notify_all();
            }
        }

        if rest.is_empty() {
            return Ok(());
        }
        if rest.len() == 1 {
            let (body, _) = self.get_with_retry(&rest[0].uri, cancel)?;
            return self.write_segment(id, out, &body, sizes, total);
        }

        let workers = rest.len().min(SEGMENT_CONCURRENCY);
        // Combined stop flag passed into every worker's upstream read: set immediately on
        // worker/write errors and limit hits, and synced from the fill's `cancel` by the writer.
        let abort = AtomicBool::new(cancel.load(Ordering::Relaxed));
        let state = Mutex::new(Window {
            next_fetch: 0,
            next_write: 0,
            active_workers: workers,
            ready: BTreeMap::new(),
            error: None,
        });
        let cv = Condvar::new();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                let state = &state;
                let cv = &cv;
                let abort = &abort;
                scope.spawn(move || {
                    let _exit = WorkerExit(state, cv);
                    loop {
                        let idx = {
                            let mut w = state.lock().unwrap_or_else(PoisonError::into_inner);
                            loop {
                                if cancel.load(Ordering::Relaxed) {
                                    abort.store(true, Ordering::Relaxed);
                                }
                                if w.error.is_some() || abort.load(Ordering::Relaxed) || w.next_fetch >= rest.len() {
                                    return;
                                }
                                if w.next_fetch < w.next_write + workers {
                                    let i = w.next_fetch;
                                    w.next_fetch += 1;
                                    break i;
                                }
                                w = cv.wait(w).unwrap_or_else(PoisonError::into_inner);
                            }
                        };
                        let fetched = self.get_with_retry(&rest[idx].uri, abort);
                        let mut w = state.lock().unwrap_or_else(PoisonError::into_inner);
                        match fetched {
                            Ok((body, _)) => {
                                if w.error.is_none() {
                                    w.ready.insert(idx, body);
                                }
                            }
                            Err(e) => {
                                abort.store(true, Ordering::Relaxed);
                                w.error.get_or_insert(e);
                            }
                        }
                        cv.notify_all();
                    }
                });
            }

            let mut result: CoreResult<()> = Ok(());
            for expected in 0..rest.len() {
                let next = {
                    let mut w = state.lock().unwrap_or_else(PoisonError::into_inner);
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            abort.store(true, Ordering::Relaxed);
                            break Err(cancelled());
                        }
                        if let Some(body) = w.ready.remove(&expected) {
                            break Ok(body);
                        }
                        if let Some(err) = w.error.clone() {
                            break Err(err);
                        }
                        if w.active_workers == 0 {
                            break Err(CoreError::Other("audio cache worker stopped unexpectedly".into()));
                        }
                        w = cv.wait_timeout(w, Duration::from_millis(50)).unwrap_or_else(PoisonError::into_inner).0;
                    }
                };
                let body = match next {
                    Ok(body) => body,
                    Err(e) => {
                        abort.store(true, Ordering::Relaxed);
                        let mut w = state.lock().unwrap_or_else(PoisonError::into_inner);
                        w.error.get_or_insert_with(|| e.clone());
                        w.ready.clear();
                        cv.notify_all();
                        result = Err(e);
                        break;
                    }
                };
                let step = self.write_segment(id, out, &body, sizes, total);
                let mut w = state.lock().unwrap_or_else(PoisonError::into_inner);
                w.next_write = expected + 1;
                if let Err(e) = step {
                    abort.store(true, Ordering::Relaxed);
                    w.error.get_or_insert_with(|| e.clone());
                    w.ready.clear();
                    cv.notify_all();
                    result = Err(e);
                    break;
                }
                cv.notify_all();
            }
            result
        })
    }

    fn download(&self, id: &TrackId, request: StreamRequest, label: Vec<u8>, fill: &Fill, part: &Path) -> CoreResult<Cached> {
        let cancel = &fill.cancel;
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let manifest = self.upstream.manifest(id, request)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let (mut text, mut base) = if let Some(text) = hls::decode_data_url(&manifest.url)? {
            (text, None)
        } else {
            let (body, from) = self.get_with_retry(&Url::parse(&manifest.url)?, cancel)?;
            (playlist_text(body)?, Some(from))
        };
        if hls::is_master(&text) {
            let variant = hls::best_variant(&text, base.as_ref()).ok_or_else(|| hls::unsupported("master playlist"))?;
            let (body, from) = self.get_with_retry(&variant.uri, cancel)?;
            text = playlist_text(body)?;
            base = Some(from);
        }
        let media = hls::media(&text, base.as_ref())?;
        // Erasing the app's data deletes this folder while the app runs.
        fs::create_dir_all(&self.dir)?;
        let mut out = fs::File::create(part)?;
        let mut sizes = Vec::with_capacity(media.segments.len() + 1);
        let mut total = 0u64;
        // Fetch the init segment and the first media segment before fanning out, so an early
        // cancel, failure or size-limit hit does not start unnecessary parallel CDN requests.
        let (init, _) = self.get_with_retry(&media.map, cancel)?;
        self.write_segment(id, &mut out, &init, &mut sizes, &mut total)?;
        let (first, _) = self.get_with_retry(&media.segments[0].uri, cancel)?;
        self.write_segment(id, &mut out, &first, &mut sizes, &mut total)?;
        self.download_rest(id, &media.segments[1..], cancel, &mut out, &mut sizes, &mut total)?;
        drop(out);
        let stem = stem(id.as_str(), fill.file);
        let mp4 = format!("{stem}.mp4");
        let playlist_tmp = self.dir.join(format!("{stem}.m3u8.part"));
        fs::write(&playlist_tmp, hls::local_playlist(&mp4, &media.segments, &sizes))?;

        let mut st = self.lock();
        if cancel.load(Ordering::Relaxed) || st.limit == 0 || total > st.limit {
            let _ = fs::remove_file(playlist_tmp);
            return Err(cancelled());
        }
        fs::rename(part, self.dir.join(&mp4))?;
        fs::rename(&playlist_tmp, self.dir.join(format!("{stem}.m3u8")))?;
        st.index.clock += 1;
        let entry = Entry {
            file: fill.file,
            requested: request.quality,
            atmos: request.atmos,
            quality: manifest.quality,
            formats: manifest.formats,
            track_norm: manifest.track_normalization,
            album_norm: manifest.album_normalization,
            bytes: total,
            last_used: st.index.clock,
            label,
        };
        let cached = self.cached(id.as_str(), &entry);
        if let Some(old) = st.index.entries.insert(id.0.clone(), entry) {
            self.delete_files(&mut st, id.as_str(), old.file);
        }
        self.evict(&mut st, Some(id.as_str()));
        self.save(&st);
        Ok(cached)
    }

    /// Stops a running fill of `track_id` at its next read; it deletes its partial file.
    pub fn cancel(&self, track_id: &str) {
        if let Some(f) = self.lock().fills.get(track_id) {
            f.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Most recently used first.
    pub fn entries(&self) -> Vec<Cached> {
        let st = self.lock();
        let mut v: Vec<(&String, &Entry)> = st.index.entries.iter().collect();
        v.sort_by_key(|(_, e)| std::cmp::Reverse(e.last_used));
        v.into_iter().map(|(id, e)| self.cached(id, e)).collect()
    }

    pub fn usage(&self) -> Usage {
        let st = self.lock();
        let bytes = st.index.entries.values().fold(0u64, |t, e| t.saturating_add(e.bytes));
        Usage { bytes, tracks: u32::try_from(st.index.entries.len()).unwrap_or(u32::MAX), limit: st.limit }
    }

    pub fn set_limit(&self, bytes: u64) {
        let mut st = self.lock();
        st.limit = bytes;
        if bytes == 0 {
            for f in st.fills.values() {
                f.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self.evict(&mut st, None) {
            self.save(&st);
        }
    }

    /// Also stops a running fill of `track_id`, so it does not come back.
    pub fn remove(&self, track_id: &str) {
        let mut st = self.lock();
        if let Some(f) = st.fills.get(track_id) {
            f.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(e) = st.index.entries.remove(track_id) {
            self.delete_files(&mut st, track_id, e.file);
            self.save(&st);
        }
    }

    /// Drops every entry and stops every fill. With `keep_playing`, the files of the last tracks looked up stay until
    /// they stop playing; without it, nothing stays.
    pub fn purge(&self, keep_playing: bool) {
        let mut st = self.lock();
        for f in st.fills.values() {
            f.cancel.store(true, Ordering::Relaxed);
        }
        if !keep_playing {
            st.recent.clear();
        }
        let entries = std::mem::take(&mut st.index.entries);
        for (id, e) in entries {
            self.delete_files(&mut st, &id, e.file);
        }
        if !keep_playing {
            for (id, files) in std::mem::take(&mut st.unindexed) {
                for file in files {
                    self.remove_pair(&id, file);
                }
            }
        }
        self.save(&st);
    }
}

/// Whether the cache could have written `name`: a track's files, a fill's partial ones, or the index's.
fn ours(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (stem, ext) = name.split_once('.').unwrap_or((name, ""));
    let track = stem.split_once('-').is_some_and(|(id, file)| digits(id) && digits(file));
    (track && matches!(ext, "mp4" | "m3u8" | "part" | "m3u8.part")) || name == INDEX || name == format!("{INDEX}.tmp")
}

fn playlist_text(body: Vec<u8>) -> CoreResult<String> {
    String::from_utf8(body).map_err(|_e| hls::unsupported("playlist that is not UTF-8"))
}

fn intact(c: &Cached) -> bool {
    fs::metadata(&c.mp4).is_ok_and(|m| m.len() == c.bytes) && c.playlist.is_file()
}

fn reconcile(dir: &Path, mut index: Index) -> CoreResult<(Index, bool)> {
    let before = index.entries.len();
    let mut keep = HashSet::with_capacity(before * 2 + 1);
    keep.insert(INDEX.to_owned());
    index.entries.retain(|id, e| {
        let stem = stem(id, e.file);
        let ok = TrackId::parse(id).is_ok()
            && fs::metadata(dir.join(format!("{stem}.mp4"))).is_ok_and(|m| m.len() == e.bytes)
            && dir.join(format!("{stem}.m3u8")).is_file();
        if ok {
            keep.insert(format!("{stem}.mp4"));
            keep.insert(format!("{stem}.m3u8"));
        }
        ok
    });
    for f in fs::read_dir(dir)?.flatten() {
        let name = f.file_name();
        if name.to_str().is_some_and(|n| ours(n) && !keep.contains(n)) {
            let _ = fs::remove_file(f.path());
        }
    }
    let changed = index.entries.len() != before;
    Ok((index, changed))
}

static STORE: OnceLock<Store> = OnceLock::new();
/// Calls made while the store was still opening, applied once it is open.
static EARLY: Mutex<Early> = Mutex::new(Early { limit: None, purge: false });

#[derive(Debug)]
struct Early {
    /// Newer than the limit `install` was given.
    limit: Option<u64>,
    purge: bool,
}

/// Opens the process-wide cache in `dir`, which only the cache may use: see [`Store::open`]. A second call only
/// applies `limit`.
pub fn install(dir: PathBuf, limit: u64) -> CoreResult<()> {
    let mut early = EARLY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(s) = STORE.get() {
        s.set_limit(limit);
        return Ok(());
    }
    let limit = early.limit.unwrap_or(limit);
    // Audio is already compressed, and the body buffer is sized by a Content-Length that decompression drops.
    let client = crate::http::client_builder().connect_timeout(Duration::from_secs(15)).timeout(Duration::from_secs(20)).no_gzip().build()?;
    let store = Store::open(dir, limit, Box::new(Tidal(client)))?;
    // Nothing played from the cache before it was open.
    if early.purge {
        store.purge(false);
    }
    let _ = STORE.set(store);
    *early = Early { limit: None, purge: false };
    Ok(())
}

pub fn lookup(track_id: &str, wanted: StreamRequest) -> Option<Cached> {
    STORE.get()?.lookup(track_id, wanted)
}

/// See [`Store::has`]; `false` while the cache is not open.
pub fn has(track_id: &str, wanted: StreamRequest) -> bool {
    STORE.get().is_some_and(|s| s.has(track_id, wanted))
}

fn store() -> CoreResult<&'static Store> {
    STORE.get().ok_or_else(|| CoreError::Other("the audio cache is not open".into()))
}

pub fn fill(track_id: &str, request: StreamRequest, label: Vec<u8>) -> CoreResult<Cached> {
    store()?.fill(track_id, request, label)
}

pub fn begin(track_id: &str, request: StreamRequest, label: Vec<u8>) -> CoreResult<Job<'static>> {
    store()?.begin(track_id, request, label)
}

pub fn cancel(track_id: &str) {
    if let Some(s) = STORE.get() {
        s.cancel(track_id);
    }
}

pub fn entries() -> Vec<Cached> {
    STORE.get().map_or_else(Vec::new, Store::entries)
}

pub fn usage() -> Usage {
    STORE.get().map_or(Usage { bytes: 0, tracks: 0, limit: 0 }, Store::usage)
}

pub fn set_limit(bytes: u64) {
    let mut early = EARLY.lock().unwrap_or_else(PoisonError::into_inner);
    match STORE.get() {
        Some(s) => s.set_limit(bytes),
        None => early.limit = Some(bytes),
    }
}

pub fn remove(track_id: &str) {
    if let Some(s) = STORE.get() {
        s.remove(track_id);
    }
}

/// Before the cache is open, the purge runs as soon as it is.
pub fn purge(keep_playing: bool) {
    let mut early = EARLY.lock().unwrap_or_else(PoisonError::into_inner);
    match STORE.get() {
        Some(s) => s.purge(keep_playing),
        None => early.purge = true,
    }
}

#[cfg(test)]
mod tests;
