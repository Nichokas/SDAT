//! Copies a whole TIDAL library between the signed-in account and another one: the favourite
//! tracks, albums, artists and playlists, and the playlists the account made itself.
//!
//! Nothing is deleted or renamed. A run adds only what the destination lacks, so running it
//! again after a stop or a failure carries on where the last one ended.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::api::{self, Account};
use crate::error::{bail, CoreError, CoreResult as Result};
use crate::{cache, state};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From the other account into the signed-in one.
    Import,
    /// From the signed-in account into the other one.
    Export,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Reading both libraries.
    Reading,
    /// Writing into the destination.
    Saving,
}

/// While reading, `done` counts the items read and `total` is 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub stage: Stage,
    pub done: usize,
    pub total: usize,
}

/// What a run added to the destination.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub tracks: usize,
    pub albums: usize,
    pub artists: usize,
    /// Favourite playlists, and playlists of the account's own that were created.
    pub playlists: usize,
    /// Tracks appended to playlists.
    pub playlist_tracks: usize,
    /// Favourites and playlist tracks skipped because the destination has them.
    pub already: usize,
    /// Each item TIDAL refused, such as one not available in the destination's country.
    pub failed: Vec<String>,
}

/// A v1 favourites collection.
struct Kind {
    /// Segment of `/v1/users/{id}/favorites/{path}`.
    path: &'static str,
    /// Key of an item's ID.
    id: &'static str,
    label: fn(&Value) -> String,
    added: fn(&mut Report) -> &mut usize,
}

const KINDS: [Kind; 4] = [
    Kind { path: "tracks", id: "id", label: track_label, added: |r| &mut r.tracks },
    Kind { path: "albums", id: "id", label: |item| text(&item["title"]), added: |r| &mut r.albums },
    Kind { path: "artists", id: "id", label: |item| text(&item["name"]), added: |r| &mut r.artists },
    Kind { path: "playlists", id: "uuid", label: |item| text(&item["title"]), added: |r| &mut r.playlists },
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Favourite {
    id: String,
    label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Playlist {
    id: String,
    name: String,
    description: String,
    /// Track IDs in playlist order.
    tracks: Vec<String>,
}

#[derive(Debug, Default)]
struct Library {
    /// Per [`KINDS`] entry, oldest first.
    favourites: [Vec<Favourite>; 4],
    /// The playlists the account made.
    playlists: Vec<Playlist>,
}

#[derive(Debug, PartialEq, Eq)]
struct PlaylistPlan {
    name: String,
    description: String,
    /// The destination's playlist of that name; `None` creates one.
    target: Option<String>,
    /// To append, in source order.
    tracks: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    /// Per [`KINDS`] entry, to add oldest first.
    favourites: [Vec<Favourite>; 4],
    playlists: Vec<PlaylistPlan>,
    already: usize,
}

impl Plan {
    fn writes(&self) -> usize {
        self.favourites.iter().map(Vec::len).sum::<usize>() + self.playlists.iter().map(|p| p.tracks.len() + usize::from(p.target.is_none())).sum::<usize>()
    }
}

/// Copies `other`'s library into the signed-in account's, or the other way round.
///
/// `cancelled` is polled between any two requests: what was written stays, and a later run
/// adds the rest.
pub fn transfer(other: &Account, direction: Direction, progress: &(dyn Fn(Progress) + Sync), cancelled: &(dyn Fn() -> bool + Sync)) -> Result<Report> {
    let me = api::account()?;
    if me.user_id() == other.user_id() {
        bail!("This is the account you are signed in with. Sign in with another TIDAL account.");
    }
    let (from, to) = match direction {
        Direction::Import => (other, &me),
        Direction::Export => (&me, other),
    };
    let result = copy(from, to, progress, cancelled);
    if direction == Direction::Import {
        for favourites in [&state::TRACKS, &state::ALBUMS, &state::ARTISTS, &state::PLAYLISTS] {
            favourites.bust();
        }
        cache::invalidate(cache::FAVOURITE_TRACKS);
    }
    result
}

fn copy(from: &Account, to: &Account, progress: &dyn Fn(Progress), cancelled: &dyn Fn() -> bool) -> Result<Report> {
    let stop = || if cancelled() { Err(CoreError::Cancelled("library transfer cancelled".into())) } else { Ok(()) };
    let read = std::cell::Cell::new(0);
    let reading = |n| {
        read.set(read.get() + n);
        progress(Progress { stage: Stage::Reading, done: read.get(), total: 0 });
    };
    reading(0);
    // A favourite playlist made by the source is copied as a playlist of its own, and one made
    // by the destination is the destination's already.
    let source = read_library(from, None, &[from.user_id(), to.user_id()], &stop, cancelled, &reading)?;
    let names: HashSet<String> = source.playlists.iter().map(|p| p.name.clone()).collect();
    let destination = read_library(to, Some(&names), &[], &stop, cancelled, &reading)?;
    save(to, &plan(&source, &destination), progress, &stop, cancelled)
}

/// The account's library without the favourites made by `skip_made_by`; of its playlists, only
/// those named in `tracks_of` (the first of each name) get their tracks read, all of them without it.
fn read_library(
    account: &Account,
    tracks_of: Option<&HashSet<String>>,
    skip_made_by: &[&str],
    stop: &dyn Fn() -> Result<()>,
    cancelled: &dyn Fn() -> bool,
    read: &dyn Fn(usize),
) -> Result<Library> {
    let mut library = Library::default();
    for (kind, favourites) in KINDS.iter().zip(&mut library.favourites) {
        *favourites = read_favourites(account, kind, skip_made_by, stop, cancelled, read)?;
    }
    let owned = api::all_pages(|cursor| {
        stop()?;
        api::patiently(cancelled, || api::owned_playlists_page(account, cursor.clone()))
    })?;
    let mut first_of_name = HashSet::new();
    for p in owned {
        let name = p.attributes.name;
        let wanted = tracks_of.is_none_or(|names| names.contains(&name) && first_of_name.insert(name.clone()));
        let tracks = if wanted && p.attributes.number_of_items > 0 {
            api::all_pages(|cursor| {
                stop()?;
                api::patiently(cancelled, || api::playlist_track_ids_page(account, &p.id, cursor.clone()))
            })?
        } else {
            Vec::new()
        };
        read(tracks.len() + 1);
        library.playlists.push(Playlist { id: p.id, name, description: p.attributes.description, tracks });
    }
    Ok(library)
}

/// Oldest first.
fn read_favourites(account: &Account, kind: &Kind, skip_made_by: &[&str], stop: &dyn Fn() -> Result<()>, cancelled: &dyn Fn() -> bool, read: &dyn Fn(usize)) -> Result<Vec<Favourite>> {
    let mut entries = Vec::new();
    loop {
        stop()?;
        let page = api::patiently(cancelled, || api::favourites_page(account, kind.path, entries.len()))?;
        let got = page.items.len();
        entries.extend(page.items);
        read(got);
        if got == 0 || entries.len() >= page.total_number_of_items {
            break;
        }
    }
    // Stable, so entries without a date keep TIDAL's order.
    entries.sort_by(|a, b| a.created.cmp(&b.created));
    Ok(entries
        .into_iter()
        .filter(|e| id_of(&e.item["creator"], "id").is_none_or(|creator| !skip_made_by.contains(&creator.as_str())))
        .filter_map(|e| Some(Favourite { id: id_of(&e.item, kind.id)?, label: (kind.label)(&e.item) }))
        .collect())
}

fn plan(from: &Library, to: &Library) -> Plan {
    let mut already = 0;
    let favourites = std::array::from_fn(|k| {
        let have: HashSet<&str> = to.favourites[k].iter().map(|f| f.id.as_str()).collect();
        let (present, missing): (Vec<&Favourite>, Vec<&Favourite>) = from.favourites[k].iter().partition(|f| have.contains(f.id.as_str()));
        already += present.len();
        missing.into_iter().cloned().collect()
    });

    let mut playlists: Vec<PlaylistPlan> = Vec::new();
    // Per name: its plan and the tracks the destination playlist has or will have.
    let mut by_name: HashMap<&str, (usize, HashSet<&str>)> = HashMap::new();
    for source in &from.playlists {
        let (index, present) = by_name.entry(&source.name).or_insert_with(|| {
            let existing = to.playlists.iter().find(|p| p.name == source.name);
            playlists.push(PlaylistPlan { name: source.name.clone(), description: source.description.clone(), target: existing.map(|p| p.id.clone()), tracks: Vec::new() });
            (playlists.len() - 1, existing.map_or_default(|p| p.tracks.iter().map(String::as_str).collect()))
        });
        for track in &source.tracks {
            if present.insert(track) {
                playlists[*index].tracks.push(track.clone());
            } else {
                already += 1;
            }
        }
    }
    playlists.retain(|p| p.target.is_none() || !p.tracks.is_empty());
    Plan { favourites, playlists, already }
}

fn save(to: &Account, plan: &Plan, progress: &dyn Fn(Progress), stop: &dyn Fn() -> Result<()>, cancelled: &dyn Fn() -> bool) -> Result<Report> {
    let total = plan.writes();
    let mut done = 0;
    let mut saved = |n| {
        done += n;
        progress(Progress { stage: Stage::Saving, done, total });
    };
    saved(0);
    let mut report = Report { already: plan.already, ..Report::default() };

    // One at a time: TIDAL dates a favourite when it is added, and keeps that order.
    for (kind, favourites) in KINDS.iter().zip(&plan.favourites) {
        for favourite in favourites {
            stop()?;
            if accepted(api::patiently(cancelled, || api::favourite_add(to, kind.path, &favourite.id)))?.is_some() {
                *(kind.added)(&mut report) += 1;
            } else {
                report.failed.push(favourite.label.clone());
            }
            saved(1);
        }
    }

    for playlist in &plan.playlists {
        stop()?;
        let id = if let Some(id) = &playlist.target {
            id.clone()
        } else {
            let created = accepted(api::patiently(cancelled, || api::playlist_create(to, &playlist.name, &playlist.description)))?;
            saved(1);
            let Some(id) = created else {
                report.failed.push(playlist.name.clone());
                saved(playlist.tracks.len());
                continue;
            };
            report.playlists += 1;
            id
        };
        for chunk in playlist.tracks.chunks(api::PLAYLIST_TRACKS_PER_REQUEST) {
            stop()?;
            let chunk: Vec<&str> = chunk.iter().map(String::as_str).collect();
            if accepted(api::patiently(cancelled, || api::playlist_add_tracks(to, &id, &chunk)))?.is_some() {
                report.playlist_tracks += chunk.len();
                saved(chunk.len());
                continue;
            }
            // A refusal can be for one track of the chunk: alone, the others go in and only it is reported.
            for track in chunk {
                stop()?;
                if accepted(api::patiently(cancelled, || api::playlist_add_tracks(to, &id, &[track])))?.is_some() {
                    report.playlist_tracks += 1;
                } else {
                    report.failed.push(format!("{}: track {track}", playlist.name));
                }
                saved(1);
            }
        }
    }
    Ok(report)
}

/// `None` when TIDAL refused this one item; any other error stops the run.
fn accepted<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if is_refusal(&e) => {
            log::info!("TIDAL refused an item of the library transfer: {e}");
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// 401 is the account's token and 429 outlasted [`api::patiently`]: the next item would fail the same way.
fn is_refusal(e: &CoreError) -> bool {
    matches!(e, CoreError::Http { status, .. } if (400..500).contains(status) && !matches!(status, 401 | 429))
}

fn id_of(item: &Value, key: &str) -> Option<String> {
    match &item[key] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

/// `Artist – Title`.
fn track_label(item: &Value) -> String {
    let mut artists: Vec<&str> = item["artists"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str()).collect();
    if artists.is_empty() {
        artists.extend(item["artist"]["name"].as_str());
    }
    let title = text(&item["title"]);
    if artists.is_empty() { title } else { format!("{} – {title}", artists.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn favourite(id: &str) -> Favourite {
        Favourite { id: id.into(), label: format!("label {id}") }
    }

    fn playlist(id: &str, name: &str, tracks: &[&str]) -> Playlist {
        Playlist { id: id.into(), name: name.into(), description: format!("about {name}"), tracks: tracks.iter().map(|t| (*t).to_owned()).collect() }
    }

    fn tracks(ids: &[&str]) -> [Vec<Favourite>; 4] {
        [ids.iter().map(|id| favourite(id)).collect(), Vec::new(), Vec::new(), Vec::new()]
    }

    /// The destination after a run that TIDAL accepted in full.
    fn apply(to: &mut Library, plan: &Plan) {
        for (have, add) in to.favourites.iter_mut().zip(&plan.favourites) {
            have.extend(add.iter().cloned());
        }
        for (i, p) in plan.playlists.iter().enumerate() {
            match &p.target {
                Some(id) => to.playlists.iter_mut().find(|d| &d.id == id).expect("target exists").tracks.extend(p.tracks.iter().cloned()),
                None => to.playlists.push(Playlist { id: format!("new-{i}"), name: p.name.clone(), description: p.description.clone(), tracks: p.tracks.clone() }),
            }
        }
    }

    fn source() -> Library {
        Library {
            favourites: tracks(&["3", "1", "2", "5"]),
            playlists: vec![playlist("s1", "Road trip", &["a", "b", "c", "b"]), playlist("s2", "Focus", &["x", "y"]), playlist("s3", "Done", &["d"])],
        }
    }

    fn destination() -> Library {
        Library { favourites: tracks(&["2", "9"]), playlists: vec![playlist("d1", "Road trip", &["b"]), playlist("d2", "Done", &["d"])] }
    }

    #[test]
    fn missing_favourites_are_added_in_source_order() {
        let plan = plan(&source(), &destination());
        assert_eq!(plan.favourites[0], [favourite("3"), favourite("1"), favourite("5")]);
        assert!(plan.favourites[1..].iter().all(Vec::is_empty));
    }

    #[test]
    fn playlists_are_matched_by_name_and_get_only_their_missing_tracks() {
        let plan = plan(&source(), &destination());
        assert_eq!(
            plan.playlists,
            [
                PlaylistPlan { name: "Road trip".into(), description: "about Road trip".into(), target: Some("d1".into()), tracks: vec!["a".into(), "c".into()] },
                PlaylistPlan { name: "Focus".into(), description: "about Focus".into(), target: None, tracks: vec!["x".into(), "y".into()] },
            ]
        );
        assert_eq!(plan.already, 1 + 2 + 1, "favourite 2, both b in Road trip, d in Done");
        assert_eq!(plan.writes(), 3 + 2 + 2 + 1);
    }

    #[test]
    fn an_empty_playlist_the_destination_lacks_is_still_created() {
        let from = Library { playlists: vec![playlist("s", "Later", &[])], ..Library::default() };
        let plan = plan(&from, &Library::default());
        assert_eq!(plan.playlists.len(), 1);
        assert_eq!(plan.writes(), 1);
    }

    #[test]
    fn playlists_of_one_name_fill_one_destination_playlist() {
        let from = Library { playlists: vec![playlist("s1", "Mix", &["a", "b"]), playlist("s2", "Mix", &["b", "c"])], ..Library::default() };
        let plan = plan(&from, &Library::default());
        assert_eq!(plan.playlists.len(), 1);
        assert_eq!(plan.playlists[0].tracks, ["a", "b", "c"]);
    }

    #[test]
    fn a_finished_run_leaves_nothing_to_do() {
        let mut to = destination();
        let first = plan(&source(), &to);
        apply(&mut to, &first);
        let again = plan(&source(), &to);
        assert_eq!(again.writes(), 0);
        assert_eq!(again.playlists, []);
    }

    #[test]
    fn only_client_errors_about_the_item_are_refusals() {
        assert!(is_refusal(&CoreError::http(404u16, "not found")));
        assert!(is_refusal(&CoreError::http(400u16, "bad")));
        assert!(!is_refusal(&CoreError::http(401u16, "token")));
        assert!(!is_refusal(&CoreError::http(429u16, "slow down")));
        assert!(!is_refusal(&CoreError::http(503u16, "down")));
        assert!(!is_refusal(&CoreError::Network("offline".into())));
    }

    #[test]
    fn a_track_is_labelled_with_its_artists() {
        let item = serde_json::json!({ "id": 1, "title": "Song", "artist": { "name": "Main" }, "artists": [{ "name": "Main" }, { "name": "Guest" }] });
        assert_eq!(track_label(&item), "Main, Guest – Song");
        assert_eq!(track_label(&serde_json::json!({ "title": "Song", "artist": { "name": "Solo" } })), "Solo – Song");
        assert_eq!(id_of(&item, "id").as_deref(), Some("1"));
        assert_eq!(id_of(&serde_json::json!({ "uuid": "ab-cd" }), "uuid").as_deref(), Some("ab-cd"));
    }
}
