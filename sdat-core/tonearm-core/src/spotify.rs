//! Reads a public Spotify playlist, or the Liked Songs in a Spotify data export, without an
//! API key or a Spotify login.
//!
//! The embed page of a playlist or a track (`open.spotify.com/embed/playlist/<id>`) carries
//! an anonymous access token. Spotify's Web API rejects that token, but the web player's own endpoints
//! accept it: `spclient` lists every track of the playlist and gives each track's ISRC.
//! These endpoints are undocumented, so every decoder here tolerates missing fields.
//!
//! All functions are blocking.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use serde::Deserialize;

use crate::error::{bail, CoreError, CoreResult as Result};

const EMBED: &str = "https://open.spotify.com/embed";
const SPCLIENT: &str = "https://spclient.wg.spotify.com";
const WORKERS: usize = 6;
const ATTEMPTS: usize = 4;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
const MAX_TOKEN_PROBES: usize = 20;
const LEADING_TOKEN_PROBES: usize = 3;

/// A track of a Spotify playlist.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SpotifyTrack {
    pub title: String,
    pub artists: Vec<String>,
    pub duration: Duration,
    /// Empty when Spotify has none.
    pub isrc: String,
}

/// A Spotify playlist, or the Liked Songs, with its tracks in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyPlaylist {
    pub name: String,
    pub tracks: Vec<SpotifyTrack>,
    /// Entries that are not catalogue tracks (local files, podcast episodes) or that Spotify no longer has.
    pub skipped: usize,
}

/// The playlist ID in a share link (`https://open.spotify.com/playlist/<id>?si=...`,
/// with or without an `intl-xx` prefix), a `spotify:playlist:<id>` URI or a bare ID.
pub fn playlist_id(link: &str) -> Option<String> {
    let link = link.trim();
    let id = if let Some(rest) = link.strip_prefix("spotify:playlist:") {
        rest
    } else if let Some((page, rest)) = link.split_once("/playlist/") {
        let page = page.strip_prefix("https://").or_else(|| page.strip_prefix("http://")).unwrap_or(page);
        if page.split('/').next() != Some("open.spotify.com") {
            return None;
        }
        rest.split(['?', '/', '#']).next()?
    } else {
        link
    };
    (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_owned())
}

/// Reads the playlist `id`. `progress(done, total)` follows the track lookups;
/// `cancelled` is polled between them.
pub(crate) fn fetch_playlist(id: &str, progress: &(dyn Fn(usize, usize) + Sync), cancelled: &(dyn Fn() -> bool + Sync)) -> Result<SpotifyPlaylist> {
    let embed = format!("playlist/{id}");
    let Some(token) = fetch_token(&embed)? else { bail!("{NOT_FOUND}") };
    let session = Session::new(embed, token, cancelled);
    let resp = session.get(&format!("{SPCLIENT}/playlist/v2/playlist/{id}"))?;
    if resp.status() != StatusCode::OK {
        return Err(unexpected(resp.status()));
    }
    let (name, entries) = parse_playlist(&resp.bytes().map_err(unreachable)?)?;
    let ids: Vec<&str> = entries.iter().filter_map(|uri| uri.strip_prefix("spotify:track:")).collect();
    let tracks = session.tracks(&ids, progress)?;
    Ok(SpotifyPlaylist { name, skipped: entries.len() - tracks.len(), tracks })
}

/// Reads the Liked Songs of `YourLibrary.json`, the file of a Spotify account data export.
pub(crate) fn fetch_liked_songs(library: &[u8], progress: &(dyn Fn(usize, usize) + Sync), cancelled: &(dyn Fn() -> bool + Sync)) -> Result<SpotifyPlaylist> {
    let entries = parse_library(library)?;
    let ids: Vec<&str> = entries.iter().filter_map(|uri| uri.strip_prefix("spotify:track:")).collect();
    // Spotify has no embed page for a song it no longer has, so probe a bounded sample for a token.
    let probed = probe_liked_songs_token(&ids, cancelled, fetch_token)?;
    let session = Session::new(probed.embed, probed.token, cancelled);
    let tracks = session.tracks(&probed.remaining, progress)?;
    Ok(SpotifyPlaylist { name: "Liked Songs".into(), skipped: entries.len() - tracks.len(), tracks })
}

#[derive(Debug, PartialEq, Eq)]
struct LikedSongsProbe<'a> {
    embed: String,
    token: String,
    remaining: Vec<&'a str>,
}

/// Picks at most [`MAX_TOKEN_PROBES`] unique valid track IDs to probe for an anonymous embed token.
///
/// Starts with the first few valid IDs and spreads the rest across the list so a long run of
/// removed tracks at the start does not exhaust the budget before reaching live ones.
fn token_probe_candidates<'a>(ids: &[&'a str]) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    let valid: Vec<&'a str> = ids.iter().copied().filter(|&id| decode_base62_id(id).is_some() && seen.insert(id)).collect();
    if valid.len() <= MAX_TOKEN_PROBES {
        return valid;
    }
    let spread = MAX_TOKEN_PROBES - LEADING_TOKEN_PROBES;
    let span = valid.len() - LEADING_TOKEN_PROBES;
    let step = span / spread;
    let rem = span % spread;
    let mut picks = Vec::with_capacity(MAX_TOKEN_PROBES);
    picks.extend_from_slice(&valid[..LEADING_TOKEN_PROBES]);
    for j in 1..=spread {
        let offset = j * step + j * rem / spread;
        picks.push(valid[LEADING_TOKEN_PROBES + offset - 1]);
    }
    picks
}

/// Probes a bounded sample of `ids` for an embed token and filters out IDs already known missing.
fn probe_liked_songs_token<'a>(
    ids: &[&'a str],
    cancelled: impl Fn() -> bool,
    mut probe: impl FnMut(&str) -> Result<Option<String>>,
) -> Result<LikedSongsProbe<'a>> {
    let mut dead = HashSet::new();
    let mut token = None;
    for id in token_probe_candidates(ids) {
        if cancelled() {
            return Err(CoreError::Cancelled("Spotify import cancelled".into()));
        }
        let embed = format!("track/{id}");
        if let Some(t) = probe(&embed)? {
            token = Some((embed, t));
            break;
        }
        dead.insert(id);
    }
    if cancelled() {
        return Err(CoreError::Cancelled("Spotify import cancelled".into()));
    }
    let Some((embed, token)) = token else { bail!("Spotify no longer has these songs.") };
    let remaining = ids.iter().copied().filter(|&id| decode_base62_id(id).is_some() && !dead.contains(id)).collect();
    Ok(LikedSongsProbe { embed, token, remaining })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn http() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| // The embed page serves its data only to a browser user agent.
        crate::http::client_builder()
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36")
            .timeout(Duration::from_secs(30))
            .build()
            .expect("failed to build http client"))
}

const NOT_FOUND: &str = "Spotify playlist not found. Make sure it is public.";

/// The anonymous token of the embed page at `embed` (`playlist/<id>`, `track/<id>`);
/// `None` when Spotify has no such page.
fn fetch_token(embed: &str) -> Result<Option<String>> {
    let resp = crate::diag::net::send(http().get(format!("{EMBED}/{embed}"))).map_err(unreachable)?;
    match resp.status() {
        StatusCode::OK => parse_embed_token(&resp.text().map_err(unreachable)?),
        StatusCode::NOT_FOUND => Ok(None),
        StatusCode::TOO_MANY_REQUESTS => Err(CoreError::Other("Spotify is limiting requests from this network. Try again later.".into())),
        s => Err(unexpected(s)),
    }
}

/// The anonymous access token inside the embed page's `__NEXT_DATA__` JSON.
/// The page of a private or deleted playlist is an HTTP 200 that says 404 inside.
fn parse_embed_token(html: &str) -> Result<Option<String>> {
    let data = || {
        let (_, rest) = html.split_once(r#"id="__NEXT_DATA__""#)?;
        let json = rest.split_once('>')?.1.split_once("</script>")?.0;
        serde_json::from_str::<serde_json::Value>(json).ok()
    };
    let Some(page) = data().and_then(|mut v| v.pointer_mut("/props/pageProps").map(serde_json::Value::take)) else {
        bail!("Spotify answered in a way SDAT does not understand.");
    };
    if page["status"] == 404 {
        return Ok(None);
    }
    match page.pointer("/state/settings/session/accessToken").and_then(serde_json::Value::as_str) {
        Some(token) if !token.is_empty() => Ok(Some(token.to_owned())),
        _ => bail!("Spotify answered in a way SDAT does not understand."),
    }
}

/// Spotify failures are `Other`, with a sentence the apps show as it is: the apps word
/// every other kind of error as a TIDAL failure.
fn unexpected(status: StatusCode) -> CoreError {
    CoreError::Other(format!("Spotify did not answer as expected (HTTP {}). Try again later.", status.as_u16()))
}

#[expect(clippy::needless_pass_by_value, reason = "the signature `map_err` calls")]
fn unreachable(e: reqwest::Error) -> CoreError {
    log::warn!("Spotify request failed: {e}");
    CoreError::Other("Can't reach Spotify. Check your connection and try again.".into())
}

/// Name and entry URIs of a `spclient` playlist answer.
fn parse_playlist(bytes: &[u8]) -> Result<(String, Vec<String>)> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Playlist {
        attributes: Attributes,
        contents: Contents,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Attributes {
        name: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Contents {
        items: Vec<Item>,
        truncated: bool,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Item {
        uri: String,
    }
    let p: Playlist = serde_json::from_slice(bytes).map_err(|e| CoreError::Other(format!("Spotify answered in a way SDAT does not understand: {e}")))?;
    if p.contents.truncated {
        bail!("Spotify returned only part of the playlist.");
    }
    Ok((p.attributes.name, p.contents.items.into_iter().map(|i| i.uri).collect()))
}

/// The entry URIs of the Liked Songs in `YourLibrary.json`, in the file's order.
fn parse_library(bytes: &[u8]) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Library {
        tracks: Vec<Entry>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Entry {
        uri: String,
    }
    let Ok(library) = serde_json::from_slice::<Library>(bytes) else { bail!("This is not the YourLibrary.json file from Spotify.") };
    if library.tracks.is_empty() {
        bail!("YourLibrary.json has no Liked Songs.");
    }
    Ok(library.tracks.into_iter().map(|e| e.uri).collect())
}

/// A `spclient` track metadata answer.
fn parse_track(bytes: &[u8]) -> Result<SpotifyTrack> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Track {
        name: String,
        artist: Vec<Named>,
        duration: u64,
        external_id: Vec<ExternalId>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Named {
        name: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ExternalId {
        r#type: String,
        id: String,
    }
    let t: Track = serde_json::from_slice(bytes).map_err(|e| CoreError::Other(format!("Spotify answered in a way SDAT does not understand: {e}")))?;
    Ok(SpotifyTrack {
        title: t.name,
        artists: t.artist.into_iter().map(|a| a.name).collect(),
        duration: Duration::from_millis(t.duration),
        isrc: t.external_id.into_iter().find(|e| e.r#type.eq_ignore_ascii_case("isrc")).map_or_default(|e| e.id.to_ascii_uppercase()),
    })
}

/// Decodes a 22-character Spotify base-62 track ID into its 128-bit numeric value.
fn decode_base62_id(base62: &str) -> Option<u128> {
    if base62.len() != 22 {
        return None;
    }
    let mut n: u128 = 0;
    for b in base62.bytes() {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'z' => b - b'a' + 10,
            b'A'..=b'Z' => b - b'A' + 36,
            _ => return None,
        };
        n = n.checked_mul(62)?.checked_add(u128::from(digit))?;
    }
    Some(n)
}

/// `spclient` names a track by the hex form of its base-62 ID.
fn hex_id(base62: &str) -> Option<String> {
    decode_base62_id(base62).map(|n| format!("{n:032x}"))
}

fn cancelled_error() -> CoreError {
    CoreError::Cancelled("Spotify import cancelled".into())
}

struct Token {
    value: String,
    generation: u64,
}

struct Session<'a> {
    cancelled: &'a (dyn Fn() -> bool + Sync),
    /// The embed page the token comes from, to renew it.
    embed: String,
    token: Mutex<Token>,
    /// Shared across workers so a refresh or track failure aborts queued retries at once.
    failed: AtomicBool,
    failure: Mutex<Option<CoreError>>,
}

impl<'a> Session<'a> {
    fn new(embed: String, token: String, cancelled: &'a (dyn Fn() -> bool + Sync)) -> Self {
        Self {
            cancelled,
            embed,
            token: Mutex::new(Token { value: token, generation: 0 }),
            failed: AtomicBool::new(false),
            failure: Mutex::new(None),
        }
    }

    fn current_token(&self) -> (String, u64) {
        let current = lock(&self.token);
        (current.value.clone(), current.generation)
    }

    fn record_failure(&self, err: CoreError) {
        lock(&self.failure).get_or_insert(err);
        self.failed.store(true, Ordering::Release);
    }

    fn aborted(&self) -> Option<CoreError> {
        if (self.cancelled)() {
            return Some(cancelled_error());
        }
        if self.failed.load(Ordering::Acquire) {
            return Some(lock(&self.failure).clone().unwrap_or_else(|| unexpected(StatusCode::UNAUTHORIZED)));
        }
        None
    }

    /// Single-flight token refresh on 401. Records failure while still holding the token lock
    /// so queued workers exit immediately instead of repeating the failing request serially.
    fn refresh_token(&self, generation: u64, fetch: impl FnOnce(&str) -> Result<Option<String>>) -> Result<()> {
        if let Some(err) = self.aborted() {
            return Err(err);
        }
        let mut current = lock(&self.token);
        if let Some(err) = self.aborted() {
            return Err(err);
        }
        if current.generation == generation {
            match fetch(&self.embed).and_then(|t| t.ok_or_else(|| unexpected(StatusCode::UNAUTHORIZED))) {
                Ok(fresh) => {
                    current.value = fresh;
                    current.generation += 1;
                }
                Err(e) => {
                    self.record_failure(e.clone());
                    return Err(if (self.cancelled)() { cancelled_error() } else { e });
                }
            }
            drop(current);
            if let Some(err) = self.aborted() {
                return Err(err);
            }
        }
        Ok(())
    }

    /// Waits out a `Retry-After` delay in short steps so a cancel or failure does not block.
    fn wait_retry(&self, wait: Duration) -> Result<()> {
        for _ in 0..wait.as_secs() * 4 {
            if let Some(err) = self.aborted() {
                return Err(err);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        self.aborted().map_or(Ok(()), Err)
    }

    /// The tracks Spotify still has among `ids`, in order. `progress(done, total)` follows the lookups.
    fn tracks(&self, ids: &[&str], progress: &(dyn Fn(usize, usize) + Sync)) -> Result<Vec<SpotifyTrack>> {
        let next = AtomicUsize::new(0);
        // Counted and reported under one lock, so the reports arrive in order.
        let done = Mutex::new(0);
        let stopped = AtomicBool::new(false);
        let found: Mutex<Vec<Option<SpotifyTrack>>> = Mutex::new(vec![None; ids.len()]);
        std::thread::scope(|scope| {
            for _ in 0..WORKERS.min(ids.len()) {
                scope.spawn(|| loop {
                    if self.failed.load(Ordering::Acquire) {
                        return;
                    }
                    if stopped.load(Ordering::Acquire) || (self.cancelled)() {
                        stopped.store(true, Ordering::Release);
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= ids.len() {
                        return;
                    }
                    match self.track(ids[i]) {
                        Ok(track) => lock(&found)[i] = track,
                        Err(e) => {
                            if matches!(e, CoreError::Cancelled(_)) {
                                stopped.store(true, Ordering::Release);
                            } else {
                                self.record_failure(e);
                            }
                            return;
                        }
                    }
                    let mut done = lock(&done);
                    *done += 1;
                    progress(*done, ids.len());
                });
            }
        });
        if stopped.load(Ordering::Acquire) || (self.cancelled)() {
            return Err(cancelled_error());
        }
        if let Some(e) = lock(&self.failure).take() {
            return Err(e);
        }
        Ok(found.into_inner().unwrap_or_else(PoisonError::into_inner).into_iter().flatten().collect())
    }

    /// GET with the anonymous token; waits out rate limits and replaces an expired token.
    fn get(&self, url: &str) -> Result<Response> {
        let mut attempt = 0;
        loop {
            if let Some(err) = self.aborted() {
                return Err(err);
            }
            attempt += 1;
            let (token, generation) = self.current_token();
            let resp = crate::diag::net::send(http().get(url).bearer_auth(&token).header("Accept", "application/json")).map_err(unreachable)?;
            match resp.status() {
                StatusCode::UNAUTHORIZED if attempt < ATTEMPTS => {
                    self.refresh_token(generation, fetch_token)?;
                }
                StatusCode::TOO_MANY_REQUESTS if attempt < ATTEMPTS => {
                    let wait = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok()).map_or(Duration::from_secs(2), Duration::from_secs);
                    if wait > MAX_RETRY_AFTER {
                        bail!("Spotify is limiting requests from this network. Try again later.");
                    }
                    self.wait_retry(wait)?;
                }
                _ => return Ok(resp),
            }
        }
    }

    /// `None` for a track Spotify no longer has.
    fn track(&self, id: &str) -> Result<Option<SpotifyTrack>> {
        let Some(hex) = hex_id(id) else { return Ok(None) };
        let resp = self.get(&format!("{SPCLIENT}/metadata/4/track/{hex}"))?;
        match resp.status() {
            StatusCode::OK => parse_track(&resp.bytes().map_err(unreachable)?).map(Some),
            StatusCode::NOT_FOUND => Ok(None),
            s => Err(unexpected(s)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Barrier, mpsc};

    use super::*;

    #[test]
    fn reads_the_playlist_id_from_links_uris_and_bare_ids() {
        let id = Some("37i9dQZF1DXcBWIGoYBM5M".to_owned());
        assert_eq!(playlist_id("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc123"), id);
        assert_eq!(playlist_id(" https://open.spotify.com/intl-es/playlist/37i9dQZF1DXcBWIGoYBM5M/ "), id);
        assert_eq!(playlist_id("open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M"), id);
        assert_eq!(playlist_id("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"), id);
        assert_eq!(playlist_id("37i9dQZF1DXcBWIGoYBM5M"), id);
    }

    #[test]
    fn rejects_links_that_are_not_spotify_playlists() {
        assert_eq!(playlist_id("https://open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(playlist_id("https://tidal.com/playlist/37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(playlist_id("https://example.com/open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(playlist_id("https://open.spotify.com/playlist/short"), None);
        assert_eq!(playlist_id(""), None);
    }

    #[test]
    fn finds_the_token_in_the_embed_page() {
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"settings":{"session":{"accessToken":"tok","isAnonymous":true}}}}}}</script></html>"#;
        assert_eq!(parse_embed_token(html), Ok(Some("tok".into())));
        parse_embed_token("<html></html>").expect_err("no data");
    }

    #[test]
    fn a_private_playlist_has_no_token() {
        let html = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"status":404,"title":"Page not found"}}}</script>"#;
        assert_eq!(parse_embed_token(html), Ok(None));
    }

    #[test]
    fn reads_liked_songs_from_the_library_file_in_order() {
        let json = br#"{"tracks":[
            {"artist":"KAROL G","album":"Tropicoqueta","track":"Latina Foreva","uri":"spotify:track:4rzfv0JLZfVhOhbSQ8o5jZ"},
            {"artist":"Band","album":"","track":"Demo","uri":"spotify:local:Band::Demo:200"},
            {"artist":"Queen","album":"Jazz","track":"Don't Stop Me Now","uri":"spotify:track:5o3jMYOSbaVz3tkgwhELSV"}],
            "albums":[],"shows":[],"episodes":[],"bannedTracks":[],"artists":[],"other":[]}"#;
        assert_eq!(parse_library(json).expect("library"), ["spotify:track:4rzfv0JLZfVhOhbSQ8o5jZ", "spotify:local:Band::Demo:200", "spotify:track:5o3jMYOSbaVz3tkgwhELSV"]);
    }

    #[test]
    fn refuses_files_that_are_not_a_library_with_liked_songs() {
        let not_library = Err(CoreError::Other("This is not the YourLibrary.json file from Spotify.".into()));
        assert_eq!(parse_library(br#"[{"endTime":"2020-01-09 15:15","trackName":"Crab Rave"}]"#), not_library);
        assert_eq!(parse_library(b"PK\x03\x04"), not_library);
        assert_eq!(parse_library(br#"{"tracks":[],"albums":[]}"#), Err(CoreError::Other("YourLibrary.json has no Liked Songs.".into())));
    }

    #[test]
    fn reads_playlist_entries_in_order() {
        let json = br#"{"length":3,"attributes":{"name":"Mix"},"contents":{"truncated":false,"items":[
            {"uri":"spotify:track:4rzfv0JLZfVhOhbSQ8o5jZ"},{"uri":"spotify:local:a:b:c:1"},{"uri":"spotify:track:5o3jMYOSbaVz3tkgwhELSV"}]}}"#;
        let (name, entries) = parse_playlist(json).expect("playlist");
        assert_eq!(name, "Mix");
        assert_eq!(entries, ["spotify:track:4rzfv0JLZfVhOhbSQ8o5jZ", "spotify:local:a:b:c:1", "spotify:track:5o3jMYOSbaVz3tkgwhELSV"]);
    }

    #[test]
    fn refuses_a_truncated_playlist() {
        parse_playlist(br#"{"contents":{"truncated":true,"items":[]}}"#).expect_err("truncated");
    }

    #[test]
    fn reads_track_metadata() {
        let json = br#"{"name":"BbY WOW","artist":[{"name":"KAROL G"},{"name":"Judeline"}],"duration":225834,"external_id":[{"type":"isrc","id":"usug12607940"}]}"#;
        assert_eq!(
            parse_track(json).expect("track"),
            SpotifyTrack { title: "BbY WOW".into(), artists: vec!["KAROL G".into(), "Judeline".into()], duration: Duration::from_millis(225_834), isrc: "USUG12607940".into() }
        );
        assert_eq!(parse_track(br#"{"name":"x"}"#).expect("track").isrc, "");
    }

    #[test]
    fn converts_base62_ids_to_hex() {
        assert_eq!(hex_id("3h5T5JypYU7huFiVYhv1dr").as_deref(), Some("6ba14a2a16c246be974cb5e5a2ad5e1d"));
        assert_eq!(hex_id("0000000000000000000000").as_deref(), Some("00000000000000000000000000000000"));
        assert_eq!(hex_id(""), None);
        assert_eq!(hex_id("short"), None);
        assert_eq!(hex_id("00000000000000000000001"), None);
        assert_eq!(hex_id("ZZZZZZZZZZZZZZZZZZZZZZ"), None);
        assert_eq!(hex_id("not/base62"), None);
    }

    fn run_concurrent_refresh(
        session: &Session<'_>,
        fetch: &(dyn Fn(&str) -> Result<Option<String>> + Sync),
    ) -> Vec<Result<()>> {
        let (_, generation) = session.current_token();
        let start = Barrier::new(WORKERS);
        let results = Mutex::new(Vec::with_capacity(WORKERS));
        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                scope.spawn(|| {
                    start.wait();
                    let outcome = session.refresh_token(generation, fetch);
                    lock(&results).push(outcome);
                });
            }
        });
        results.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn failed_token_refresh_runs_once_for_queued_workers() {
        let never = || false;

        let err = CoreError::Other("Can't reach Spotify. Check your connection and try again.".into());
        let session = Session::new("playlist/abc".into(), "stale".into(), &never);
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            Err(err.clone())
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![Err(err.clone()); WORKERS]);
        assert_eq!(
            session.refresh_token(0, |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(Some("fresh".into()))
            }),
            Err(err)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let session = Session::new("playlist/abc".into(), "stale".into(), &never);
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            Ok(None)
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![Err(unexpected(StatusCode::UNAUTHORIZED)); WORKERS]);
    }

    #[test]
    fn cancelled_token_refresh_stops_queued_workers() {
        let cancelled = AtomicBool::new(false);
        let is_cancelled = || cancelled.load(Ordering::Acquire);

        // Cancelled while the first worker's refresh fails.
        let session = Session::new("playlist/abc".into(), "stale".into(), &is_cancelled);
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            cancelled.store(true, Ordering::Release);
            Err(CoreError::Other("timeout".into()))
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![Err(cancelled_error()); WORKERS]);

        // Cancelled while the first worker's refresh succeeds.
        cancelled.store(false, Ordering::Release);
        let session = Session::new("playlist/abc".into(), "stale".into(), &is_cancelled);
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            cancelled.store(true, Ordering::Release);
            Ok(Some("fresh".into()))
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![Err(cancelled_error()); WORKERS]);

        // Already cancelled before any worker locks the token.
        let session = Session::new("playlist/abc".into(), "stale".into(), &is_cancelled);
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some("fresh".into()))
        });
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(results, vec![Err(cancelled_error()); WORKERS]);
        assert_eq!(session.wait_retry(MAX_RETRY_AFTER), Err(cancelled_error()));
    }

    #[test]
    fn successful_token_refresh_runs_once_for_queued_workers() {
        let never = || false;

        let session = Session::new("playlist/abc".into(), "stale".into(), &never);
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            Ok(Some("fresh".into()))
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![Ok(()); WORKERS]);
        assert_eq!(session.current_token(), ("fresh".into(), 1));

        // Even if the embed page returns the same token, queued workers do not repeat the fetch.
        let calls = AtomicUsize::new(0);
        let results = run_concurrent_refresh(&session, &|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            Ok(Some("fresh".into()))
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![Ok(()); WORKERS]);
        assert_eq!(session.current_token(), ("fresh".into(), 2));
    }

    #[test]
    fn recorded_worker_failure_aborts_queued_refresh_and_backoff() {
        let never = || false;
        let session = Session::new("playlist/abc".into(), "stale".into(), &never);
        let (_, generation) = session.current_token();
        let start = Barrier::new(WORKERS);
        let calls = AtomicUsize::new(0);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let results = Mutex::new(Vec::with_capacity(WORKERS));
        let root_err = CoreError::Other("track failed".into());

        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                scope.spawn(|| {
                    start.wait();
                    let outcome = session.refresh_token(generation, |_| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let _ = lock(&entered_tx).send(());
                        let _ = lock(&release_rx).recv();
                        Ok(Some("fresh".into()))
                    });
                    lock(&results).push(outcome);
                });
            }
            entered_rx.recv_timeout(Duration::from_secs(5)).expect("one worker entered fetch");
            std::thread::sleep(Duration::from_millis(20));
            session.record_failure(root_err.clone());
            let _ = release_tx.send(());
            drop(release_tx);
        });

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(results.into_inner().unwrap_or_else(PoisonError::into_inner), vec![Err(root_err.clone()); WORKERS]);
        assert_eq!(session.wait_retry(MAX_RETRY_AFTER), Err(root_err));
    }

    fn track_id(n: usize) -> String {
        format!("{n:022}")
    }

    #[test]
    fn bounds_and_spreads_token_probes_across_large_libraries() {
        let owned: Vec<String> = (0..500).map(track_id).collect();
        let ids: Vec<&str> = owned.iter().map(String::as_str).collect();
        let picks = token_probe_candidates(&ids);
        assert_eq!(picks.len(), MAX_TOKEN_PROBES);
        assert_eq!(&picks[..LEADING_TOKEN_PROBES], &ids[..LEADING_TOKEN_PROBES]);
        assert_eq!(picks.last(), ids.last());
        let indices: Vec<usize> = picks.iter().map(|id| ids.iter().position(|candidate| candidate == id).expect("picked id")).collect();
        assert!(indices.windows(2).all(|w| w[0] < w[1]), "probes should be strictly increasing and unique: {indices:?}");
        assert!(indices.iter().any(|&i| i >= 100), "probes should reach past a 100-track dead prefix: {indices:?}");

        let boundary = &ids[..=MAX_TOKEN_PROBES];
        let boundary_picks = token_probe_candidates(boundary);
        assert_eq!(boundary_picks.len(), MAX_TOKEN_PROBES);
        assert_eq!(boundary_picks.last(), boundary.last());
        assert_eq!(token_probe_candidates(&ids[..MAX_TOKEN_PROBES]).as_slice(), &ids[..MAX_TOKEN_PROBES]);
    }

    #[test]
    fn skips_malformed_and_duplicate_ids_when_picking_probes() {
        let dead = track_id(1);
        let live = track_id(2);
        let mut ids = vec!["", "short", "not/base62", "../playlist/37i9dQZF1DXcBWIGoYBM5M", "ZZZZZZZZZZZZZZZZZZZZZZ"];
        ids.extend(std::iter::repeat_n(dead.as_str(), 100));
        ids.push(live.as_str());
        assert_eq!(token_probe_candidates(&ids), [dead.as_str(), live.as_str()]);
    }

    #[test]
    fn finds_a_live_track_past_a_dead_prefix_and_drops_probed_dead_ids() {
        let owned: Vec<String> = (0..500).map(track_id).collect();
        let mut ids: Vec<&str> = owned.iter().map(String::as_str).collect();
        // Mix malformed IDs and a duplicate of the dead first track into the list.
        ids.insert(0, "not/base62");
        ids.insert(50, "");
        ids.push(owned[0].as_str());

        let mut probed_embeds = Vec::new();
        let probed = probe_liked_songs_token(&ids, || false, |embed| {
            probed_embeds.push(embed.to_owned());
            let id = embed.strip_prefix("track/").expect("track embed");
            assert!(hex_id(id).is_some(), "must only probe valid track IDs: {embed}");
            let index: usize = id.parse().expect("numeric test id");
            Ok((index >= 100).then(|| "tok".to_owned()))
        })
        .expect("finds a live track past the dead prefix");

        assert!(probed_embeds.len() <= MAX_TOKEN_PROBES);
        assert_eq!(&probed.embed, probed_embeds.last().expect("winning probe"));
        assert_eq!(probed.token, "tok");
        assert!(probed_embeds.len() > 1, "should have probed dead tracks before finding a live one");
        let dead_probed: HashSet<&str> = probed_embeds[..probed_embeds.len() - 1].iter().map(|e| e.strip_prefix("track/").expect("track embed")).collect();
        assert!(!dead_probed.is_empty());
        assert!(probed.remaining.iter().all(|&id| !dead_probed.contains(id)), "probed dead IDs must not be re-fetched");
        assert!(probed.remaining.iter().all(|id| hex_id(id).is_some()), "malformed IDs must be filtered out");
        // All live tracks stay in original order.
        let expected_live: Vec<&str> = owned[100..].iter().map(String::as_str).collect();
        let tail = &probed.remaining[probed.remaining.len() - expected_live.len()..];
        assert_eq!(tail, expected_live.as_slice());
    }

    #[test]
    fn keeps_unprobed_live_tracks_between_spread_probes() {
        let owned: Vec<String> = (0..50).map(track_id).collect();
        let ids: Vec<&str> = owned.iter().map(String::as_str).collect();

        let mut probed_embeds = Vec::new();
        let probed = probe_liked_songs_token(&ids, || false, |embed| {
            probed_embeds.push(embed.to_owned());
            let index: usize = embed.strip_prefix("track/").expect("track embed").parse().expect("numeric test id");
            // Only the first 3 (leading) tracks are dead; tracks 3..50 are all live.
            Ok((index >= LEADING_TOKEN_PROBES).then(|| "tok".to_owned()))
        })
        .expect("finds a live track");

        assert_eq!(probed_embeds.len(), LEADING_TOKEN_PROBES + 1);
        assert_ne!(probed.embed, format!("track/{}", ids[LEADING_TOKEN_PROBES]));
        assert_eq!(probed.remaining.as_slice(), &ids[LEADING_TOKEN_PROBES..]);
    }

    #[test]
    fn caps_probes_when_all_tracks_are_missing_or_invalid() {
        let owned: Vec<String> = (0..500).map(track_id).collect();
        let ids: Vec<&str> = owned.iter().map(String::as_str).collect();
        let mut attempts = 0;
        let err = probe_liked_songs_token(&ids, || false, |_| {
            attempts += 1;
            Ok(None)
        })
        .expect_err("all tracks missing");
        assert_eq!(attempts, MAX_TOKEN_PROBES);
        assert_eq!(err, CoreError::Other("Spotify no longer has these songs.".into()));

        let mut invalid_attempts = 0;
        let err = probe_liked_songs_token(&["", "not/base62", "short"], || false, |_| {
            invalid_attempts += 1;
            Ok(Some("tok".into()))
        })
        .expect_err("no valid ids");
        assert_eq!(invalid_attempts, 0);
        assert_eq!(err, CoreError::Other("Spotify no longer has these songs.".into()));
    }

    #[test]
    fn stops_probing_on_cancel_or_error() {
        let owned: Vec<String> = (0..50).map(track_id).collect();
        let ids: Vec<&str> = owned.iter().map(String::as_str).collect();
        let cancelled = AtomicBool::new(false);
        let mut attempts = 0;
        let err = probe_liked_songs_token(&ids, || cancelled.load(Ordering::SeqCst), |_| {
            attempts += 1;
            cancelled.store(true, Ordering::SeqCst);
            Ok(None)
        })
        .expect_err("cancelled");
        assert_eq!(attempts, 1);
        assert!(matches!(err, CoreError::Cancelled(_)));

        let err = probe_liked_songs_token(&["not/base62"], || true, |_| Ok(Some("tok".into()))).expect_err("cancelled before empty probe");
        assert!(matches!(err, CoreError::Cancelled(_)));

        let mut error_attempts = 0;
        let err = probe_liked_songs_token(&ids, || false, |_| {
            error_attempts += 1;
            Err(CoreError::Other("Spotify is limiting requests from this network. Try again later.".into()))
        })
        .expect_err("rate limited");
        assert_eq!(error_attempts, 1);
        assert_eq!(err, CoreError::Other("Spotify is limiting requests from this network. Try again later.".into()));
    }
}
