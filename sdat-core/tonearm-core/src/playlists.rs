//! Creating and editing the signed-in user's playlists.

use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::api::{self, OwnPlaylist};
use crate::error::{bail, CoreError, CoreResult as Result};
use crate::{cache, state};

const MAX_NAME_CHARS: usize = 250;
const MAX_DESCRIPTION_CHARS: usize = 500;

/// Creates an empty private playlist.
pub fn create(name: &str, description: &str) -> Result<OwnPlaylist> {
    let (name, description) = (valid_name(name)?, valid_description(description)?);
    let account = api::account()?;
    let created = api::playlist_create(&account, name, description);
    // A failed answer may still have created it.
    state::PLAYLISTS.bust();
    Ok(OwnPlaylist { id: created?, name: name.to_owned(), number_of_items: 0, owned: true })
}

/// Renames a playlist the user owns; `None` leaves its description as it is.
pub fn update(playlist_id: &str, name: &str, description: Option<&str>) -> Result<()> {
    let mut attributes = Map::from_iter([("name".to_owned(), Value::from(valid_name(name)?))]);
    if let Some(description) = description {
        attributes.insert("description".to_owned(), valid_description(description)?.into());
    }
    let body = json!({ "data": { "type": "playlists", "id": playlist_id, "attributes": attributes } });
    api::openapi_call(Method::PATCH, &path(playlist_id), Some(&body)).map(drop)
}

/// Deletes a playlist the user owns. Safe to repeat.
pub fn delete(playlist_id: &str) -> Result<()> {
    let deleted = api::openapi_call(Method::DELETE, &path(playlist_id), None);
    // A failed answer may still have deleted it.
    cache::invalidate(&cache::playlist_key(playlist_id));
    state::PLAYLISTS.bust();
    match deleted {
        Ok(_) | Err(CoreError::Http { status: 404, .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Moves one occurrence of a track, named by its item ID, to just before the occurrence
/// `before`, or to the end without one.
pub fn move_item(playlist_id: &str, track_id: &str, item_id: &str, before: Option<&str>) -> Result<()> {
    if before == Some(item_id) {
        return Ok(());
    }
    let mut body = json!({ "data": [api::playlist_item(track_id, item_id)?] });
    if let Some(before) = before {
        body["meta"] = json!({ "positionBefore": before });
    }
    let moved = api::openapi_call(Method::PATCH, &format!("{}/relationships/items", path(playlist_id)), Some(&body));
    cache::invalidate(&cache::playlist_key(playlist_id));
    moved.map(drop)
}

fn path(playlist_id: &str) -> String {
    format!("/v2/playlists/{playlist_id}")
}

fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        bail!("A playlist needs a name.");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        bail!("A playlist name can have at most {MAX_NAME_CHARS} characters.");
    }
    Ok(name)
}

fn valid_description(description: &str) -> Result<&str> {
    let description = description.trim();
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        bail!("A playlist description can have at most {MAX_DESCRIPTION_CHARS} characters.");
    }
    Ok(description)
}
