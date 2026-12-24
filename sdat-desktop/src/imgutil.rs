//! Port of `pkg/utils/imgutil`: image and animated cover fetching with a RAM
//! texture cache, a bounded persistent disk cache, and square cropping.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gtk::prelude::*;
use gtk::gdk;
use md5::{Digest, Md5};

use crate::{api, settings};

const TTL: Duration = Duration::from_mins(30);
const MAX_COST: u64 = 96 * 1024 * 1024;
const MAX_IMAGE_DISK_BYTES: u64 = 128 * 1024 * 1024;
const MAX_VIDEO_DISK_BYTES: u64 = 64 * 1024 * 1024;
const PRUNE_EVERY_WRITES: u64 = 32;

static IMAGE_WRITES: AtomicU64 = AtomicU64::new(0);
static VIDEO_WRITES: AtomicU64 = AtomicU64::new(0);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Cache {
    items: HashMap<String, (gdk::Texture, Instant)>,
    pending: HashMap<String, Vec<async_channel::Sender<Option<gdk::Texture>>>>,
    pending_videos: HashMap<String, Vec<async_channel::Sender<Option<PathBuf>>>>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

fn cost(t: &gdk::Texture) -> u64 {
    t.width() as u64 * t.height() as u64 * 4
}

fn insert(url: &str, t: &gdk::Texture) {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let now = Instant::now();
        c.items.retain(|_, (_, at)| now.duration_since(*at) < TTL);
        c.items.insert(url.to_string(), (t.clone(), now));
        let mut total: u64 = c.items.values().map(|(t, _)| cost(t)).sum();
        while total > MAX_COST {
            let Some(oldest) = c.items.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) else { break };
            if let Some((t, _)) = c.items.remove(&oldest) {
                total -= cost(&t);
            }
        }
    });
}

fn cache_key(url: &str) -> String {
    let digest = Md5::digest(url.as_bytes());
    let mut out = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn covers_dir() -> PathBuf {
    glib::user_cache_dir().join(crate::settings::CONFIG_DIR_NAME).join("covers")
}

fn videos_dir() -> PathBuf {
    covers_dir().join("videos")
}

fn touch_mtime(path: &Path) {
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn disk_path(dir: &Path, url: &str, ext: &str) -> PathBuf {
    dir.join(format!("{}.{ext}", cache_key(url)))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            #[cfg(windows)]
            if path.is_file() {
                let _ = std::fs::remove_file(&tmp);
                return Ok(());
            }
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn prune_dir(dir: &Path, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains(".tmp.")) {
            if now.duration_since(mtime).is_ok_and(|age| age > Duration::from_secs(300)) {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        let len = meta.len();
        total = total.saturating_add(len);
        files.push((path, len, mtime));
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn fetch_bytes_network(url: &str) -> anyhow::Result<Vec<u8>> {
    static CLIENT: std::sync::LazyLock<reqwest::blocking::Client> = std::sync::LazyLock::new(reqwest::blocking::Client::new);
    let resp = tonearm_core::diag::send(CLIENT.get(url))?;
    if !resp.status().is_success() {
        anyhow::bail!("failed to fetch image: {}", resp.status());
    }
    Ok(resp.bytes()?.to_vec())
}

fn fetch_image_texture(url: &str, cache_to_disk: bool) -> anyhow::Result<gdk::Texture> {
    let path = disk_path(&covers_dir(), url, "img");
    if cache_to_disk && let Ok(bytes) = std::fs::read(&path) && !bytes.is_empty() {
        if let Ok(tex) = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
            touch_mtime(&path);
            return Ok(tex);
        }
        let _ = std::fs::remove_file(&path);
    }
    let bytes = fetch_bytes_network(url)?;
    let tex = gdk::Texture::from_bytes(&glib::Bytes::from(&bytes))?;
    // Persist only after a successful decode so corrupt HTTP bodies never poison the disk cache.
    if cache_to_disk && write_atomic(&path, &bytes).is_ok()
        && IMAGE_WRITES.fetch_add(1, Ordering::Relaxed).is_multiple_of(PRUNE_EVERY_WRITES)
    {
        prune_dir(&covers_dir(), MAX_IMAGE_DISK_BYTES);
    }
    Ok(tex)
}

/// Returns the cached local path for an animated cover MP4 if already on disk.
pub fn cached_video_file(url: &str) -> Option<PathBuf> {
    if url.is_empty() || !settings::should_cache_images() {
        return None;
    }
    let path = disk_path(&videos_dir(), url, "mp4");
    if path.is_file() {
        touch_mtime(&path);
        Some(path)
    } else {
        None
    }
}

/// Fetches an animated cover MP4 into the bounded disk cache and returns its local path.
pub async fn fetch_video_file(url: &str) -> Option<PathBuf> {
    if url.is_empty() || !settings::should_cache_images() {
        return None;
    }
    let path = disk_path(&videos_dir(), url, "mp4");
    if path.is_file() {
        touch_mtime(&path);
        return Some(path);
    }
    let waiter = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(list) = c.pending_videos.get_mut(url) {
            let (tx, rx) = async_channel::bounded(1);
            list.push(tx);
            Some(rx)
        } else {
            c.pending_videos.insert(url.to_string(), vec![]);
            None
        }
    });
    if let Some(rx) = waiter {
        return rx.recv().await.ok().flatten();
    }
    let u = url.to_string();
    let p = path.clone();
    let fetched = api::run(move || {
        if p.is_file() {
            return Ok::<_, anyhow::Error>(p);
        }
        let bytes = fetch_bytes_network(&u)?;
        anyhow::ensure!(bytes.len() as u64 <= MAX_VIDEO_DISK_BYTES, "the video is larger than its cache");
        write_atomic(&p, &bytes)?;
        if VIDEO_WRITES.fetch_add(1, Ordering::Relaxed).is_multiple_of(PRUNE_EVERY_WRITES) {
            prune_dir(&videos_dir(), MAX_VIDEO_DISK_BYTES);
        }
        Ok(p)
    })
    .await
    .ok();
    let waiters = CACHE.with(|c| c.borrow_mut().pending_videos.remove(url)).unwrap_or_default();
    for w in waiters {
        let _ = w.try_send(fetched.clone());
    }
    fetched
}

/// Fetches (or returns the cached) texture for `url`.
pub async fn fetch(url: &str) -> Option<gdk::Texture> {
    if url.is_empty() {
        return None;
    }
    let cached = CACHE.with(|c| {
        let c = c.borrow();
        c.items.get(url).filter(|(_, at)| at.elapsed() < TTL).map(|(t, _)| t.clone())
    });
    if cached.is_some() {
        return cached;
    }
    // Deduplicate concurrent loads of the same URL.
    let waiter = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(list) = c.pending.get_mut(url) {
            let (tx, rx) = async_channel::bounded(1);
            list.push(tx);
            Some(rx)
        } else {
            c.pending.insert(url.to_string(), vec![]);
            None
        }
    });
    if let Some(rx) = waiter {
        return rx.recv().await.ok().flatten();
    }
    let u = url.to_string();
    let disk = settings::should_cache_images();
    // Download and decode on a worker thread so scrolling never waits on image decoding.
    let decoded = api::run(move || fetch_image_texture(&u, disk)).await;
    let texture = match decoded {
        Ok(t) => Some(t),
        Err(e) => {
            log::debug!("failed to load image {url}: {e:#}");
            None
        }
    };
    if let Some(t) = &texture
        && settings::should_cache_images() {
            insert(url, t);
        }
    let waiters = CACHE.with(|c| c.borrow_mut().pending.remove(url)).unwrap_or_default();
    for w in waiters {
        let _ = w.try_send(texture.clone());
    }
    texture
}

/// Crops a texture to a centred square.
pub fn crop(texture: &gdk::Texture) -> gdk::Texture {
    let (w, h) = (texture.width(), texture.height());
    if w == h {
        return texture.clone();
    }
    let size = w.min(h);
    let (x, y) = ((w - size) / 2, (h - size) / 2);
    let mut dl = gdk::TextureDownloader::new(texture);
    dl.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = dl.download_bytes();
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        let start = (y + row) as usize * stride + x as usize * 4;
        out.extend_from_slice(&bytes[start..start + size as usize * 4]);
    }
    gdk::MemoryTexture::new(size, size, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(out), size as usize * 4).upcast()
}

pub async fn fetch_cropped(url: &str) -> Option<gdk::Texture> {
    let crop_key = format!("crop:{url}");
    let cached = CACHE.with(|c| {
        let c = c.borrow();
        c.items.get(&crop_key).filter(|(_, at)| at.elapsed() < TTL).map(|(t, _)| t.clone())
    });
    if cached.is_some() {
        return cached;
    }
    let t = fetch(url).await?;
    if t.width() == t.height() {
        return Some(t);
    }
    let cropped = api::run(move || Ok::<_, anyhow::Error>(crop(&t))).await.ok()?;
    if settings::should_cache_images() {
        insert(&crop_key, &cropped);
    }
    Some(cropped)
}

/// Loads `url` into `image` asynchronously (weakly referenced).
pub fn load_into_image(url: &str, image: &gtk::Image, cropped: bool) {
    let url = url.to_string();
    let weak = image.downgrade();
    glib::spawn_future_local(async move {
        let t = if cropped { fetch_cropped(&url).await } else { fetch(&url).await };
        if let (Some(t), Some(img)) = (t, weak.upgrade()) {
            img.set_paintable(Some(&t));
        }
    });
}

thread_local! {
    static MISSING: RefCell<Option<gdk::Texture>> = const { RefCell::new(None) };
}

/// resources.MissingAlbum
pub fn missing_album() -> gdk::Paintable {
    MISSING.with(|m| {
        m.borrow_mut()
            .get_or_insert_with(|| gdk::Texture::from_resource("/dev/dergs/Tonearm/icons/hicolor/512x512/state/missing-album.png"))
            .clone()
            .upcast()
    })
}
