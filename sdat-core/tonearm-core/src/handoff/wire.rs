//! TIDAL's account playback state over JSON:API (`installations`,
//! `userPlaybackStates`, `playQueues`), parsed into the types below.
//!
//! The spec (v1.10.254) marks these endpoints `INTERNAL`. Observed with
//! SDAT's sign-in on 2026-11-15, beyond what the spec says:
//! - `clientProvidedInstallationId` must be a UUID. `POST /installations` with
//!   a known one returns the existing record (201) and keeps its old name.
//! - An attachment (`availablePlayers`) lapses about 90 s after the last
//!   attach. When the active player's lapses, `activePlayer` reads `null`
//!   and the status turns `PAUSED`; the queue and its position stay.
//! - `position` is an ISO 8601 duration with a fraction (`PT1M23.456S`);
//!   writing a bare number is rejected. Writing `current` without a
//!   position clears it.
//! - Event streams (`pulsar.tidal.com`) are server-sent events: a
//!   `SUBSCRIBE_SUCCESS` line, then `data: CHANGED` per change and
//!   `:keepalive` comments. The state's stream fires on status, player and
//!   queue selection changes; queue edits fire only on the queue's stream.
//! - `future` comes in pages of 20; `include` takes at most 10 paths.
//! - Setting `shuffle` reshuffles the queue on the server, so SDAT always
//!   writes the order it plays with shuffle off.
//!
//! Observed on 2026-11-19:
//! - `POST /playQueues` selects the new queue for the account.
//! - `future` is what plays next under the queue's `repeat`. With `BATCH`
//!   it is the rest of the current item's batch and then the batch from its
//!   start, up to the current item; items of other batches are left out.
//!   With `ONE` it is the current item alone.
//! - `FIRST_FUTURE_ITEM` follows that too, so a write of new tracks under
//!   `BATCH` or `ONE` leaves the old item current. `REPLACE_ALL_AND_CURRENT`
//!   makes the first new item current under any `repeat`.
//! - Adds that carry one `meta.batchId` form one batch, a later
//!   `ADD_TO_BACK` included. An add takes at most 20 items.
//! - `meta.legacySource` of an add comes back on each of its items, with
//!   any `type`.

use reqwest::Method;
use serde_json::{json, Value};

use super::{Device, QueueSource, Repeat};
use crate::api::{self, openapi};
use crate::error::{CoreError, CoreResult as Result};
use crate::model::{track_from_openapi, Track};

/// Items per add to the future.
const CHUNK: usize = 20;
/// What a track needs for display, below `current.` or `future.`.
const TRACK_INCLUDES: &str = "artists,albums.coverArt";
/// `legacySource.type` of the items of a Discover queue. TIDAL keeps a
/// source per item, so every item written for such a queue carries it.
const DISCOVER: &str = "SDAT_DISCOVER";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Status {
    #[default]
    Idle,
    Playing,
    Paused,
}

/// `userPlaybackStates/me`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct State {
    pub status: Status,
    pub active: Option<String>,
    pub players: Vec<Device>,
    pub queue_id: Option<String>,
    pub stream: Option<String>,
}

/// One occurrence in a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub track_id: String,
    pub item_id: String,
}

/// The selected queue without its future.
#[derive(Debug, Clone, Default)]
pub(super) struct Head {
    pub revision: String,
    pub repeat: Repeat,
    pub current: Option<Entry>,
    pub position_ms: Option<i64>,
    /// Server time of the position write, Unix ms.
    pub position_at_ms: Option<i64>,
    pub updated_by: Option<String>,
    pub track: Option<Track>,
    pub stream: Option<String>,
    pub source: QueueSource,
}

thread_local! {
    /// On a worker thread: the user it works for. Every call there asks for a
    /// token bound to that user, so a token from another account is never used.
    static BOUND_USER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Binds this thread's calls to `user`.
pub(super) fn bind_to(user: String) {
    BOUND_USER.with(|b| *b.borrow_mut() = Some(user));
}

pub(super) fn unbind() {
    BOUND_USER.with(|b| *b.borrow_mut() = None);
}

fn call(method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
    let Some(user) = BOUND_USER.with(|b| b.borrow().clone()) else {
        return api::openapi_call(method, path, body);
    };
    let token = api::user_bearer_for(&user)?;
    api::openapi_call_with(&token, method, path, body)
}

fn str_at(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr).and_then(Value::as_str).map(str::to_string)
}

fn revision(v: &Value) -> String {
    str_at(v, "/meta/revision").or_else(|| str_at(v, "/data/attributes/revision")).unwrap_or_default()
}

fn included<'a>(v: &'a Value, type_: &'a str) -> impl Iterator<Item = &'a Value> {
    v.get("included").and_then(Value::as_array).into_iter().flatten().filter(move |o| o.get("type").and_then(Value::as_str) == Some(type_))
}

fn stream_href(v: &Value) -> Option<String> {
    included(v, "changeEventStreams").find_map(|o| str_at(o, "/attributes/eventStreamLink/href"))
}

fn installation(v: &Value) -> Option<Device> {
    Some(Device { id: str_at(v, "/id")?, name: str_at(v, "/attributes/name").unwrap_or_default() })
}

fn entry(v: &Value) -> Option<Entry> {
    Some(Entry { track_id: str_at(v, "/id")?, item_id: str_at(v, "/meta/itemId")? })
}

pub(super) fn parse_state(v: &Value) -> State {
    let d = &v["data"];
    let status = match d.pointer("/attributes/playbackStatus").and_then(Value::as_str) {
        Some("PLAYING") => Status::Playing,
        Some("PAUSED") => Status::Paused,
        _ => Status::Idle,
    };
    let names: Vec<Device> = included(v, "installations").filter_map(installation).collect();
    let players = d
        .pointer("/relationships/availablePlayers/data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| str_at(p, "/id"))
        .map(|id| names.iter().find(|n| n.id == id).cloned().unwrap_or(Device { id, name: String::new() }))
        .collect();
    State {
        status,
        active: str_at(d, "/relationships/activePlayer/data/id"),
        players,
        queue_id: str_at(d, "/relationships/playQueue/data/id"),
        stream: stream_href(v),
    }
}

fn parse_repeat(s: Option<&str>) -> Repeat {
    match s {
        Some("ONE") => Repeat::One,
        Some("BATCH") => Repeat::All,
        _ => Repeat::Off,
    }
}

fn repeat_str(r: Repeat) -> &'static str {
    match r {
        Repeat::Off => "NONE",
        Repeat::One => "ONE",
        Repeat::All => "BATCH",
    }
}

fn ms_of_iso(s: &str) -> Option<i64> {
    openapi::parse_iso8601_duration(s).map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub(super) fn iso_of_ms(ms: i64) -> String {
    let ms = ms.max(0);
    format!("PT{}.{:03}S", ms / 1000, ms % 1000)
}

fn unix_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.timestamp_millis())
}

fn included_objects(v: &Value) -> openapi::IncludedObjects {
    let document = json!({ "included": v.get("included") });
    openapi::from_value_lenient::<openapi::Response<serde::de::IgnoredAny>>(document).map_or_default(|r| r.included)
}

fn track(included: &openapi::IncludedObjects, rel: &Value) -> Option<Track> {
    let rel: openapi::Relationship = serde::Deserialize::deserialize(rel).ok()?;
    included.tracks(std::slice::from_ref(&rel)).first().map(track_from_openapi)
}

pub(super) fn parse_head(v: &Value) -> Head {
    let d = &v["data"];
    let cur = d.pointer("/relationships/current/data").filter(|c| !c.is_null());
    let meta = cur.and_then(|c| c.get("meta"));
    Head {
        revision: revision(v),
        repeat: parse_repeat(d.pointer("/attributes/repeat").and_then(Value::as_str)),
        current: cur.and_then(entry),
        position_ms: meta.and_then(|m| m.get("position")).and_then(Value::as_str).and_then(ms_of_iso),
        position_at_ms: meta.and_then(|m| m.get("positionUpdatedAt")).and_then(Value::as_str).and_then(unix_ms),
        updated_by: meta.and_then(|m| str_at(m, "/updatedByInstallationId")),
        source: match meta.and_then(|m| m.pointer("/legacySource/type")).and_then(Value::as_str) {
            Some(DISCOVER) => QueueSource::Discover,
            _ => QueueSource::Fixed,
        },
        track: cur.and_then(|c| track(&included_objects(v), c)),
        stream: stream_href(v),
    }
}

/// Registers this install (idempotent) and returns its installation id.
pub(super) fn register(key: &str, name: &str) -> Result<String> {
    let v = call(
        Method::POST,
        "/v2/installations",
        Some(&json!({"data": {"type": "installations", "attributes": {"clientProvidedInstallationId": key, "name": name}}})),
    )?;
    str_at(&v, "/data/id").ok_or_else(|| CoreError::Decode("installation without id".into()))
}

fn players_body(id: &str) -> Value {
    json!({"data": [{"type": "installations", "id": id}]})
}

pub(super) fn attach(id: &str) -> Result<()> {
    call(Method::POST, "/v2/userPlaybackStates/me/relationships/availablePlayers", Some(&players_body(id))).map(drop)
}

/// `token`: taken while still signed in, as a sign-out removes the credentials right away.
pub(super) fn detach(id: &str, token: Option<&str>) -> Result<()> {
    let (path, body) = ("/v2/userPlaybackStates/me/relationships/availablePlayers", players_body(id));
    match token {
        Some(t) => api::openapi_call_as(t, Method::DELETE, path, Some(&body)),
        None => call(Method::DELETE, path, Some(&body)),
    }
    .map(drop)
}

pub(super) fn state() -> Result<State> {
    call(Method::GET, "/v2/userPlaybackStates/me?include=activePlayer,availablePlayers,changeEventStream&includeLinkage=playQueue", None).map(|v| parse_state(&v))
}

pub(super) fn head(queue: &str) -> Result<Head> {
    let inc = TRACK_INCLUDES.split(',').map(|i| format!("current.{i}")).collect::<Vec<_>>().join(",");
    call(Method::GET, &format!("/v2/playQueues/{queue}?include=changeEventStream,{inc}"), None).map(|v| parse_head(&v))
}

/// Queue head without track metadata or event stream (revision, repeat, and current entry linkage only).
pub(super) fn head_bare(queue: &str) -> Result<Head> {
    call(Method::GET, &format!("/v2/playQueues/{queue}?includeLinkage=current"), None).map(|v| parse_head(&v))
}

/// [`head`] for showing or playing the current track: the included
/// metadata can be missing while the queue still names the track.
pub(super) fn head_with_track(queue: &str) -> Result<Head> {
    let mut h = head(queue)?;
    if h.track.is_none()
        && let Some(c) = &h.current
    {
        // Gone from the catalogue: shown without it. Any other failure fails the read, which is retried.
        h.track = match crate::service::get_track(&c.track_id) {
            Ok(t) => Some(t),
            Err(CoreError::Http { status: 404, .. }) => None,
            Err(e) => return Err(e),
        };
    }
    Ok(h)
}

pub(super) fn installation_name(id: &str) -> Result<String> {
    call(Method::GET, &format!("/v2/installations/{id}"), None).map(|v| str_at(&v, "/data/attributes/name").unwrap_or_default())
}

/// Future pages of a queue, up to `cap` entries; with tracks when `with_tracks`.
fn future(queue: &str, cap: usize, with_tracks: bool, mut get: impl FnMut(&str) -> Result<Value>) -> Result<(Vec<Entry>, Vec<Track>)> {
    let mut path = format!("/v2/playQueues/{queue}/relationships/future");
    if with_tracks {
        let inc = TRACK_INCLUDES.split(',').map(|i| format!("future.{i}")).collect::<Vec<_>>().join(",");
        path = format!("{path}?include={inc}");
    }
    let (mut entries, mut out) = (Vec::new(), Vec::new());
    loop {
        let v = get(&path)?;
        let page = if with_tracks { included_objects(&v) } else { openapi::IncludedObjects::default() };
        if with_tracks {
            let mut page_rows: Vec<(Entry, Option<Track>)> = Vec::new();
            let mut missing_ids: Vec<String> = Vec::new();
            for rel in v.get("data").and_then(Value::as_array).into_iter().flatten() {
                let Some(e) = entry(rel) else { continue };
                let found = track(&page, rel);
                if found.is_none() {
                    missing_ids.push(e.track_id.clone());
                }
                page_rows.push((e, found));
            }
            let fetched: std::collections::HashMap<String, Track> = if missing_ids.is_empty() {
                std::collections::HashMap::new()
            } else {
                crate::service::get_tracks(&missing_ids)?
                    .into_iter()
                    .map(|t| (t.id().to_owned(), t))
                    .collect()
            };
            for (e, found) in page_rows {
                let Some(t) = found.or_else(|| fetched.get(&e.track_id).cloned()) else { continue };
                entries.push(e);
                out.push(t);
            }
        } else {
            for rel in v.get("data").and_then(Value::as_array).into_iter().flatten() {
                if let Some(e) = entry(rel) {
                    entries.push(e);
                }
            }
        }
        match str_at(&v, "/links/next") {
            Some(next) if entries.len() < cap => path = format!("/v2{next}"),
            _ => break,
        }
    }
    entries.truncate(cap);
    out.truncate(cap);
    Ok((entries, out))
}

/// Item ids of the future, after a write.
pub(super) fn future_entries(queue: &str, cap: usize) -> Result<Vec<Entry>> {
    future(queue, cap, false, |path| call(Method::GET, path, None)).map(|f| f.0)
}

/// Future tracks, for a resume.
pub(super) fn future_tracks(queue: &str, cap: usize) -> Result<(Vec<Entry>, Vec<Track>)> {
    future(queue, cap, true, |path| call(Method::GET, path, None))
}

pub(super) fn post_queue() -> Result<String> {
    let v = call(Method::POST, "/v2/playQueues", Some(&json!({"data": {"type": "playQueues"}})))?;
    str_at(&v, "/data/id").ok_or_else(|| CoreError::Decode("queue without id".into()))
}

pub(super) fn create_queue() -> Result<String> {
    let id = post_queue()?;
    select_queue(&id)?;
    Ok(id)
}

/// Selects an existing queue for the account.
pub(super) fn select_queue(id: &str) -> Result<()> {
    call(Method::PATCH, "/v2/userPlaybackStates/me/relationships/playQueue", Some(&json!({"data": {"type": "playQueues", "id": id}}))).map(drop)
}

/// Makes `id` the active player; returns who TIDAL says is active now.
pub(super) fn set_active(id: &str) -> Result<Option<String>> {
    let v = call(Method::PATCH, "/v2/userPlaybackStates/me/relationships/activePlayer", Some(&json!({"data": {"type": "installations", "id": id}})))?;
    Ok(str_at(&v, "/data/id"))
}

pub(super) fn set_status(playing: bool) -> Result<()> {
    let s = if playing { "PLAYING" } else { "PAUSED" };
    call(Method::PATCH, "/v2/userPlaybackStates/me", Some(&json!({"data": {"type": "userPlaybackStates", "id": "me", "attributes": {"playbackStatus": s}}})))
        .map(drop)
}

fn track_ids(ids: &[String]) -> Value {
    Value::Array(ids.iter().map(|id| json!({"type": "tracks", "id": id})).collect())
}

/// `meta` of an add to the future.
fn add_payloads<'a>(tracks: &'a [String], mode: &'a str, batch: &'a str, source: QueueSource) -> impl Iterator<Item = Value> + 'a {
    tracks.chunks(CHUNK).enumerate().map(move |(i, chunk)| {
        let mut meta = json!({"mode": if i == 0 { mode } else { "ADD_TO_BACK" }, "batchId": batch});
        if source == QueueSource::Discover {
            meta["legacySource"] = json!({"type": DISCOVER, "id": "discover"});
        }
        json!({"data": track_ids(chunk), "meta": meta})
    })
}

/// Adds `tracks` to batch `batch` of the future in `mode`, the later chunks after it; returns the last revision.
fn add(queue: &str, tracks: &[String], mode: &str, batch: &str, source: QueueSource) -> Result<String> {
    let path = format!("/v2/playQueues/{queue}/relationships/future");
    let mut rev = String::new();
    for body in add_payloads(tracks, mode, batch, source) {
        rev = revision(&call(Method::POST, &path, Some(&body))?);
    }
    Ok(rev)
}

/// Replaces the queue with `tracks` as one batch (the first becomes current); returns the batch.
/// One batch, so that repeat all covers the whole list.
pub(super) fn rewrite(queue: &str, tracks: &[String], repeat: Repeat, source: QueueSource) -> Result<String> {
    let attributes = json!({"shuffle": "OFF", "shuffled": false, "repeat": repeat_str(repeat)});
    call(Method::PATCH, &format!("/v2/playQueues/{queue}"), Some(&json!({"data": {"type": "playQueues", "id": queue, "attributes": attributes}})))?;
    let batch = super::uuid_v4();
    add(queue, tracks, "REPLACE_ALL_AND_CURRENT", &batch, source)?;
    Ok(batch)
}

/// Adds `tracks` at the end of batch `batch`; returns the revision.
pub(super) fn append(queue: &str, tracks: &[String], batch: &str, source: QueueSource) -> Result<String> {
    add(queue, tracks, "ADD_TO_BACK", batch, source)
}

pub(super) fn set_repeat(queue: &str, repeat: Repeat) -> Result<String> {
    let body = json!({"data": {"type": "playQueues", "id": queue, "attributes": {"repeat": repeat_str(repeat)}}});
    call(Method::PATCH, &format!("/v2/playQueues/{queue}"), Some(&body)).map(|v| revision(&v))
}

/// Selects `e` as current at `position_ms`; returns the revision.
pub(super) fn set_current(queue: &str, e: &Entry, position_ms: i64, me: &str) -> Result<String> {
    let body = json!({"data": {"type": "tracks", "id": e.track_id,
        "meta": {"itemId": e.item_id, "position": iso_of_ms(position_ms), "updatedByInstallationId": me}}});
    call(Method::PATCH, &format!("/v2/playQueues/{queue}/relationships/current"), Some(&body)).map(|v| revision(&v))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = r#"{"data":{"id":"Hn4","type":"userPlaybackStates","attributes":{"playbackStatus":"PLAYING"},
        "relationships":{"availablePlayers":{"data":[{"id":"a","type":"installations"},{"id":"b","type":"installations"}]},
        "changeEventStream":{"data":{"id":"s","type":"changeEventStreams"}},
        "activePlayer":{"data":{"id":"b","type":"installations"}},
        "playQueue":{"data":{"id":"q1","type":"playQueues"}}}},
        "included":[{"id":"a","type":"installations","attributes":{"clientProvidedInstallationId":"u1","name":"Fedora desktop"}},
        {"id":"b","type":"installations","attributes":{"clientProvidedInstallationId":"u2","name":"iPhone"}},
        {"id":"s","type":"changeEventStreams","attributes":{"eventStreamLink":{"href":"https://pulsar.tidal.com/userPlaybackStates/Hn4"}}}]}"#;

    #[test]
    fn parses_the_state() {
        let s = parse_state(&serde_json::from_str(STATE).expect("json"));
        assert_eq!(s.status, Status::Playing);
        assert_eq!(s.active.as_deref(), Some("b"));
        assert_eq!(s.players, vec![Device { id: "a".into(), name: "Fedora desktop".into() }, Device { id: "b".into(), name: "iPhone".into() }]);
        assert_eq!(s.queue_id.as_deref(), Some("q1"));
        assert_eq!(s.stream.as_deref(), Some("https://pulsar.tidal.com/userPlaybackStates/Hn4"));
    }

    #[test]
    fn parses_an_idle_state() {
        let s = parse_state(&serde_json::from_str(r#"{"data":{"id":"x","type":"userPlaybackStates","attributes":{"playbackStatus":"IDLE"},
            "relationships":{"availablePlayers":{"data":[]},"activePlayer":{"data":null},"playQueue":{"data":null}}}}"#).expect("json"));
        assert_eq!(s, State::default());
    }

    const HEAD: &str = r#"{"data":{"id":"q1","type":"playQueues","attributes":{"revision":"r1","shuffle":"OFF","shuffled":false,"repeat":"BATCH"},
        "relationships":{"current":{"data":{"id":"40475829","type":"tracks","meta":{"itemId":"7706807","batchId":"b",
            "position":"PT1M23.456S","positionRevision":1,"positionUpdatedAt":"2026-11-15T12:38:59.242935Z","updatedByInstallationId":"b"}}},
        "changeEventStream":{"data":{"id":"s","type":"changeEventStreams"}}}},
        "included":[{"id":"40475829","type":"tracks","attributes":{"title":"Song","duration":"PT3M15S"},
            "relationships":{"albums":{"data":[{"id":"9","type":"albums"}]},"artists":{"data":[{"id":"7","type":"artists"}]}}},
        {"id":"9","type":"albums","attributes":{"title":"Album"}},{"id":"7","type":"artists","attributes":{"name":"Artist"}},
        {"id":"s","type":"changeEventStreams","attributes":{"eventStreamLink":{"href":"https://pulsar.tidal.com/playQueues/q1"}}}]}"#;

    #[test]
    fn parses_the_head() {
        let h = parse_head(&serde_json::from_str(HEAD).expect("json"));
        assert_eq!(h.revision, "r1");
        assert_eq!(h.repeat, Repeat::All);
        assert_eq!(h.source, QueueSource::Fixed);
        assert_eq!(h.current, Some(Entry { track_id: "40475829".into(), item_id: "7706807".into() }));
        assert_eq!(h.position_ms, Some(83_456));
        assert_eq!(h.position_at_ms, Some(1_794_746_339_242));
        assert_eq!(h.updated_by.as_deref(), Some("b"));
        let t = h.track.expect("track");
        assert_eq!((t.title(), t.duration().as_secs()), ("Song", 195));
        assert_eq!(t.album.map(|a| a.title).as_deref(), Some("Album"));
        assert_eq!(t.artists.first().map(|a| a.name.as_str()), Some("Artist"));
        assert_eq!(h.stream.as_deref(), Some("https://pulsar.tidal.com/playQueues/q1"));
    }

    #[test]
    fn a_track_repeated_in_the_head_is_merged() {
        let mut head: Value = serde_json::from_str(HEAD).expect("json");
        let repeated = json!({ "id": "40475829", "type": "tracks", "attributes": { "popularity": 0.5 } });
        head["included"].as_array_mut().expect("included").push(repeated);
        let t = parse_head(&head).track.expect("track");
        assert_eq!((t.title(), t.duration().as_secs()), ("Song", 195));
    }

    #[test]
    fn a_cleared_position_is_none() {
        let h = parse_head(&serde_json::from_str(r#"{"data":{"id":"q","type":"playQueues","attributes":{"revision":"r","repeat":"NONE"},
            "relationships":{"current":{"data":{"id":"1","type":"tracks","meta":{"itemId":"5"}}}}}}"#).expect("json"));
        assert_eq!((h.position_ms, h.position_at_ms, h.updated_by), (None, None, None));
        assert!(h.track.is_none());
        let empty = parse_head(&serde_json::from_str(r#"{"data":{"id":"q","type":"playQueues","attributes":{"revision":"r"},"relationships":{"current":{"data":null}}}}"#).expect("json"));
        assert!(empty.current.is_none());
    }

    #[test]
    fn the_discover_mark_is_read_from_the_current_item() {
        let h = parse_head(&serde_json::from_str(r#"{"data":{"id":"q","type":"playQueues","attributes":{"revision":"r","repeat":"NONE"},
            "relationships":{"current":{"data":{"id":"1","type":"tracks","meta":{"itemId":"5","legacySource":{"type":"SDAT_DISCOVER","id":"discover"}}}}}}}"#).expect("json"));
        assert_eq!(h.source, QueueSource::Discover);
        let other = parse_head(&serde_json::from_str(r#"{"data":{"id":"q","type":"playQueues","attributes":{"revision":"r","repeat":"NONE"},
            "relationships":{"current":{"data":{"id":"1","type":"tracks","meta":{"itemId":"5","legacySource":{"type":"ALBUM","id":"7"}}}}}}}"#).expect("json"));
        assert_eq!(other.source, QueueSource::Fixed);
    }

    #[test]
    fn a_long_queue_is_written_in_order_as_one_batch() {
        let ids: Vec<String> = (0..500).map(|i| (i % 39).to_string()).collect();
        let (mirrored, extra) = ids.split_at(101);
        for source in [QueueSource::Fixed, QueueSource::Discover] {
            let bodies: Vec<_> = add_payloads(mirrored, "REPLACE_ALL_AND_CURRENT", "batch", source)
                .chain(add_payloads(extra, "ADD_TO_BACK", "batch", source))
                .collect();
            assert_eq!(bodies.len(), 26);
            for (i, (body, chunk)) in bodies.iter().zip(mirrored.chunks(20).chain(extra.chunks(20))).enumerate() {
                let mode = if i == 0 { "REPLACE_ALL_AND_CURRENT" } else { "ADD_TO_BACK" };
                let mut meta = json!({"mode": mode, "batchId": "batch"});
                if source == QueueSource::Discover {
                    meta["legacySource"] = json!({"type": "SDAT_DISCOVER", "id": "discover"});
                }
                let expected: Vec<_> = chunk.iter().map(|id| json!({"type": "tracks", "id": id})).collect();
                assert_eq!(*body, json!({"data": expected, "meta": meta}));
            }
        }
    }

    #[test]
    fn a_resume_reads_past_the_old_limit_without_losing_occurrences() {
        let path = "/playQueues/q/relationships/future";
        let mut page = 0;
        let (entries, tracks) = future("q", crate::handoff::mirror::MAX_HANDOFF_FUTURE, true, |request| {
            if page == 0 {
                assert!(request.starts_with(&format!("/v2{path}?include=")));
            } else {
                assert_eq!(request, format!("/v2{path}?page[cursor]={page}"));
            }
            let data: Vec<_> = (page * 20..(page + 1) * 20)
                .map(|i| json!({"type": "tracks", "id": (i % 19).to_string(), "meta": {"itemId": i.to_string()}}))
                .collect();
            let included: Vec<_> = (0..19).map(|i| json!({"type": "tracks", "id": i.to_string(), "attributes": {"title": "Track", "duration": "PT3M"}})).collect();
            page += 1;
            Ok(json!({"data": data, "included": included, "links": {"next": format!("{path}?page[cursor]={page}")}}))
        })
        .expect("future");
        assert_eq!(page, 25);
        assert_eq!(entries.len(), 499);
        assert_eq!(tracks.len(), 499);
        for (i, (entry, track)) in entries.iter().zip(tracks).enumerate() {
            assert_eq!(entry.item_id, i.to_string());
            assert_eq!(track.id(), (i % 19).to_string());
        }
    }

    /// What `rewrite` and `append` leave in `queue`, the current track first, and whether it carries the Discover mark.
    fn written(queue: &str) -> Result<(Vec<String>, bool)> {
        let h = head(queue)?;
        let future = future_entries(queue, 100)?;
        Ok((h.current.into_iter().chain(future).map(|e| e.track_id).collect(), h.source == QueueSource::Discover))
    }

    /// The writes of a Discover queue and of a repeated list, as TIDAL keeps
    /// them. On a queue of its own: the account's selected queue is put back
    /// right after the create. Needs `SDAT_LIVE_REFRESH_TOKEN`.
    #[test]
    #[ignore = "live: writes a queue of its own to the TIDAL account"]
    fn live_queue_writes_round_trip() {
        crate::handoff::tests::live_sign_in();
        let ids: Vec<String> = ["35707532", "60923645", "40475829", "504370449", "162358163"].map(String::from).to_vec();
        let me = register(&std::env::var("SDAT_LIVE_KEY_A").unwrap_or_else(|_| crate::handoff::new_installation_key()), "SDAT test A").expect("register");
        let selected = state().expect("state").queue_id;
        let v = call(Method::POST, "/v2/playQueues", Some(&json!({"data": {"type": "playQueues"}}))).expect("create");
        let q = str_at(&v, "/data/id").expect("queue id");
        if let Some(s) = &selected {
            select_queue(s).expect("select");
        }
        let entry = |track: &String| future_entries(&q, 100).map(|f| f.into_iter().find(|e| &e.track_id == track).expect("entry"));
        let run = || -> Result<()> {
            // A Discover queue, then its refill: every item carries the mark.
            let batch = rewrite(&q, &ids[..3], Repeat::Off, QueueSource::Discover)?;
            assert_eq!(written(&q)?, (ids[..3].to_vec(), true));
            // The mirror keeps the revision an append returns.
            assert_eq!(append(&q, &ids[3..], &batch, QueueSource::Discover)?, head(&q)?.revision);
            set_current(&q, &entry(&ids[4])?, 1_000, &me)?;
            assert_eq!(written(&q)?, (ids[4..].to_vec(), true));
            // Repeat all, written while another track is current: the new list
            // starts, without the mark, and what follows a track wraps around.
            rewrite(&q, &ids[..3], Repeat::All, QueueSource::Fixed)?;
            assert_eq!(written(&q)?, (ids[..3].to_vec(), false));
            assert_eq!(head(&q)?.repeat, Repeat::All);
            set_current(&q, &entry(&ids[1])?, 0, &me)?;
            assert_eq!(written(&q)?.0, [&ids[1], &ids[2], &ids[0]].map(String::clone));
            // A list longer than one add stays one batch, an append included.
            let long: Vec<String> = (0..25).map(|i| ids[i % 5].clone()).collect();
            let batch = rewrite(&q, &long, Repeat::All, QueueSource::Fixed)?;
            append(&q, &ids[..1], &batch, QueueSource::Fixed)?;
            let last = future_entries(&q, 100)?.pop().expect("last");
            set_current(&q, &last, 0, &me)?;
            assert_eq!(written(&q)?.0, std::iter::once(&ids[0]).chain(&long).cloned().collect::<Vec<_>>());
            // Repeat one: the new list starts too.
            rewrite(&q, &ids[3..], Repeat::One, QueueSource::Fixed)?;
            assert_eq!(head(&q)?.current.map(|e| e.track_id), Some(ids[3].clone()));
            Ok(())
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        call(Method::DELETE, &format!("/v2/playQueues/{q}"), None).expect("delete");
        assert_eq!(state().expect("state").queue_id, selected, "the selected queue changed");
        result.expect("checks").expect("calls");
    }

    #[test]
    fn positions_round_trip() {
        assert_eq!(iso_of_ms(83_456), "PT83.456S");
        assert_eq!(iso_of_ms(-5), "PT0.000S");
        assert_eq!(ms_of_iso("PT1M23.456S"), Some(83_456));
        assert_eq!(ms_of_iso(&iso_of_ms(7)), Some(7));
    }
}
