//! Collaborative playlists: invitation links, who is on a playlist, joining by link.

use std::collections::HashSet;

use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use crate::api::openapi::{self, from_value_lenient};
use crate::api::{self, CursorPage};
use crate::error::{bail_http, Context, CoreError, CoreResult as Result};
use crate::{auth, cache, state};

/// The playlist and invite code a TIDAL invitation link points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteLink {
    pub playlist_id: String,
    pub code: String,
}

impl InviteLink {
    /// The link as TIDAL shares it.
    pub fn url(&self) -> String {
        format!("https://{LINK_HOST}/playlist/{}/invite?code={}", self.playlist_id, urlencoding::encode(&self.code))
    }

    /// The link that opens SDAT at the join sheet; see [`crate::link::Link`].
    pub fn sdat_url(&self) -> String {
        format!("sdat://playlist/{}/invite?code={}", self.playlist_id, urlencoding::encode(&self.code))
    }
}

/// An invitation the owner shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub link: String,
    pub sdat_link: String,
    pub expires_at_unix: i64,
}

/// What an invitation leads to, shown before the user joins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitePreview {
    pub invite_id: String,
    pub playlist_id: String,
    pub name: String,
    pub track_count: i64,
    /// Empty when TIDAL names no owner.
    pub owner_name: String,
}

/// A person who can edit a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collaborator {
    pub id: String,
    pub name: String,
    pub is_owner: bool,
    pub is_you: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct InviteAttributes {
    code: String,
    expires_at: String,
    revoked: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SingleRelationship {
    data: openapi::Relationship,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InviteRelationships {
    subject: SingleRelationship,
    owners: openapi::Relationships,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InviteData {
    id: String,
    attributes: InviteAttributes,
    relationships: InviteRelationships,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct UserAttributes {
    username: String,
    first_name: String,
    last_name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct UserData {
    id: String,
    attributes: UserAttributes,
}

impl UserData {
    fn name(&self) -> String {
        let a = &self.attributes;
        if a.username.is_empty() { format!("{} {}", a.first_name, a.last_name).trim().to_owned() } else { a.username.clone() }
    }
}

fn users_of(included: &openapi::IncludedObjects, rels: &[openapi::Relationship]) -> Vec<UserData> {
    included.from_relationships(rels, "users").into_iter().filter_map(|o| from_value_lenient(o.raw.clone()).ok()).collect()
}

/// Creates an invitation to the playlist; the account must own it.
pub fn create_invite(playlist_id: &str) -> Result<Invite> {
    let body = json!({ "data": { "type": "collaborationInvites", "relationships": { "subject": { "data": { "type": "playlists", "id": playlist_id } } } } });
    parse_created_invite(api::openapi_call(Method::POST, "/v2/collaborationInvites", Some(&body))?, playlist_id)
}

fn parse_created_invite(response: Value, playlist_id: &str) -> Result<Invite> {
    let invite: openapi::Response<InviteData> = from_value_lenient(response).context("decoding the invitation")?;
    let InviteAttributes { code, expires_at, .. } = invite.data.attributes;
    if code.is_empty() {
        return Err(CoreError::Decode("TIDAL returned no code for the invitation".into()));
    }
    let expires_at_unix = chrono::DateTime::parse_from_rfc3339(&expires_at).map_err(|e| CoreError::Decode(format!("invitation expiry {expires_at:?}: {e}")))?.timestamp();
    let link = InviteLink { playlist_id: playlist_id.to_owned(), code };
    Ok(Invite { link: link.url(), sdat_link: link.sdat_url(), expires_at_unix })
}

/// Looks up the invitation with this code.
pub fn invite_preview(code: &str) -> Result<InvitePreview> {
    let path = format!("/v2/collaborationInvites?filter[code]={}&include=subject,owners", urlencoding::encode(code));
    parse_invite_preview(api::openapi_call(Method::GET, &path, None)?)
}

fn parse_invite_preview(response: Value) -> Result<InvitePreview> {
    let found: openapi::Response<Vec<InviteData>> = from_value_lenient(response).context("decoding the invitation")?;
    let Some(invite) = found.data.into_iter().find(|i| !i.id.is_empty()) else {
        bail_http!(404u16, "invitation not found");
    };
    if invite.attributes.revoked {
        bail_http!(410u16, "invitation was revoked");
    }
    let subject = invite.relationships.subject.data;
    let playlist: openapi::PlaylistData = found
        .included
        .from_relationships(std::slice::from_ref(&subject), "playlists")
        .into_iter()
        .find_map(|o| from_value_lenient(o.raw.clone()).ok())
        .ok_or_else(|| CoreError::Decode("TIDAL returned no playlist for the invitation".into()))?;
    let owner_name = users_of(&found.included, &invite.relationships.owners.data).first().map_or_else(String::new, UserData::name);
    Ok(InvitePreview { invite_id: invite.id, playlist_id: playlist.id, name: playlist.attributes.name, track_count: playlist.attributes.number_of_items, owner_name })
}

/// Joins the playlist an invitation leads to and adds it to the collection. Safe to repeat.
pub fn join(invite_id: &str, playlist_id: &str) -> Result<()> {
    let body = json!({ "data": { "type": "collaborationInviteRedemptions", "relationships": { "invite": { "data": { "type": "collaborationInvites", "id": invite_id } } } } });
    // One account for both requests: a sign-in to another one meanwhile must not get the playlist in its collection.
    let account = api::account()?;
    account.openapi_call(&Method::POST, "/v2/collaborationInviteRedemptions", Some(&body))?;
    // A failed answer may still have added it, so the caches go either way, as with the favourite toggle.
    let added = api::favourite_add(&account, "playlists", playlist_id);
    state::PLAYLISTS.bust();
    cache::invalidate(&cache::playlist_key(playlist_id));
    added
}

/// The owners of the playlist, then its other collaborators.
pub fn collaborators(playlist_id: &str) -> Result<Vec<Collaborator>> {
    let owners = api::all_pages(|cursor| users_page(playlist_id, "owners", cursor))?;
    let collaborators = api::all_pages(|cursor| users_page(playlist_id, "collaborators", cursor))?;
    Ok(merge_collaborators(owners, collaborators, &auth::tokens().user_id()))
}

fn users_page(playlist_id: &str, relationship: &str, cursor: Option<String>) -> Result<CursorPage<UserData>> {
    let cursor = cursor.map_or_else(String::new, |c| format!("&page[cursor]={}", urlencoding::encode(&c)));
    let path = format!("/v2/playlists/{playlist_id}/relationships/{relationship}?include={relationship}{cursor}");
    parse_users_page(api::openapi_call(Method::GET, &path, None)?)
}

fn parse_users_page(response: Value) -> Result<CursorPage<UserData>> {
    let page: openapi::Relationships = from_value_lenient(response).context("decoding playlist users")?;
    let next = page.links.meta.and_then(|m| m.next_cursor).filter(|c| !c.is_empty());
    let users = page
        .data
        .into_iter()
        .filter(|rel| rel.type_.is_empty() || rel.type_ == "users")
        .map(|rel| users_of(&page.included, std::slice::from_ref(&rel)).pop().unwrap_or_else(|| UserData { id: rel.id, ..UserData::default() }))
        .collect();
    Ok((users, next))
}

fn merge_collaborators(owners: Vec<UserData>, collaborators: Vec<UserData>, me: &str) -> Vec<Collaborator> {
    let mut seen = HashSet::new();
    let owner_ids: HashSet<String> = owners.iter().map(|u| u.id.clone()).collect();
    owners
        .into_iter()
        .chain(collaborators)
        .filter(|u| seen.insert(u.id.clone()))
        .map(|u| Collaborator { name: u.name(), is_owner: owner_ids.contains(&u.id), is_you: !me.is_empty() && u.id == me, id: u.id })
        .collect()
}

const LINK_HOST: &str = "tidal.com";
const HOST_PREFIXES: [&str; 2] = ["www.", "listen."];

/// Finds an invitation link (`https://tidal.com/playlist/<id>/invite?code=<code>`) in pasted text.
///
/// Accepts the link with or without a scheme, with a `www.` or `listen.` host, a `/browse`
/// prefix and extra query parameters, alone or inside a sentence.
pub fn parse_invite_link(text: &str) -> Option<InviteLink> {
    text.split_whitespace().find_map(parse_token)
}

fn parse_token(token: &str) -> Option<InviteLink> {
    let token = token.trim_start_matches(['<', '(', '[', '"', '\'']).trim_end_matches(['>', ')', ']', '"', '\'', '.', ',', ';', '!', '?']);
    let url = if token.contains("://") { Url::parse(token) } else { Url::parse(&format!("https://{token}")) }.ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let host = HOST_PREFIXES.iter().find_map(|p| host.strip_prefix(p)).unwrap_or(host);
    if host != LINK_HOST {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty()).peekable();
    segments.next_if_eq(&"browse");
    let (Some("playlist"), Some(playlist_id), Some("invite"), None) = (segments.next(), segments.next(), segments.next(), segments.next()) else {
        return None;
    };
    // The ID goes into request paths later; a UUID is all it can be.
    if playlist_id.is_empty() || !playlist_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let (_, code) = url.query_pairs().find(|(k, v)| k == "code" && !v.is_empty())?;
    Some(InviteLink { playlist_id: playlist_id.to_owned(), code: code.into_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "5c6a8e1f-8e7d-4b0e-9a64-1d3f2c9b7a10";

    fn link(code: &str) -> Option<InviteLink> {
        Some(InviteLink { playlist_id: ID.into(), code: code.into() })
    }

    #[test]
    fn parses_the_link_as_tidal_makes_it() {
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}/invite?code=Ab3dE")), link("Ab3dE"));
    }

    #[test]
    fn accepts_a_link_without_scheme() {
        assert_eq!(parse_invite_link(&format!("tidal.com/playlist/{ID}/invite?code=Ab3dE")), link("Ab3dE"));
    }

    #[test]
    fn accepts_www_and_listen_hosts() {
        for host in ["www.tidal.com", "listen.tidal.com"] {
            assert_eq!(parse_invite_link(&format!("https://{host}/playlist/{ID}/invite?code=x")), link("x"), "{host}");
        }
    }

    #[test]
    fn accepts_the_browse_segment() {
        assert_eq!(parse_invite_link(&format!("https://tidal.com/browse/playlist/{ID}/invite?code=x")), link("x"));
    }

    #[test]
    fn ignores_other_query_parameters_and_their_order() {
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}/invite?utm_source=share&code=x&lang=en")), link("x"));
    }

    #[test]
    fn trims_whitespace() {
        assert_eq!(parse_invite_link(&format!("\n  https://tidal.com/playlist/{ID}/invite?code=x \t")), link("x"));
    }

    #[test]
    fn finds_the_link_in_a_sentence() {
        assert_eq!(parse_invite_link(&format!("Join my playlist https://tidal.com/playlist/{ID}/invite?code=x it is great")), link("x"));
    }

    #[test]
    fn drops_punctuation_around_the_link() {
        for text in [format!("Join (https://tidal.com/playlist/{ID}/invite?code=x)."), format!("<https://tidal.com/playlist/{ID}/invite?code=x>"), format!("see https://tidal.com/playlist/{ID}/invite?code=x!")] {
            assert_eq!(parse_invite_link(&text), link("x"), "{text}");
        }
    }

    #[test]
    fn accepts_a_trailing_slash_and_a_url_encoded_code() {
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}/invite/?code=a%2Bb")), link("a+b"));
    }

    #[test]
    fn skips_other_links_before_the_invite() {
        assert_eq!(parse_invite_link(&format!("https://example.com/x https://tidal.com/playlist/{ID}/invite?code=x")), link("x"));
    }

    #[test]
    fn rejects_other_hosts() {
        for host in ["example.com", "nottidal.com", "tidal.com.evil.test", "evil.test/tidal.com"] {
            assert_eq!(parse_invite_link(&format!("https://{host}/playlist/{ID}/invite?code=x")), None, "{host}");
        }
    }

    #[test]
    fn rejects_links_without_a_code() {
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}/invite")), None);
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}/invite?code=")), None);
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}/invite?other=x")), None);
    }

    #[test]
    fn rejects_plain_playlist_links_and_other_text() {
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}")), None);
        assert_eq!(parse_invite_link(&format!("https://tidal.com/playlist/{ID}?code=x")), None);
        assert_eq!(parse_invite_link("https://tidal.com/album/1/invite?code=x"), None);
        assert_eq!(parse_invite_link("ftp://tidal.com/playlist/a/invite?code=x"), None);
        assert_eq!(parse_invite_link("hello world"), None);
        assert_eq!(parse_invite_link(""), None);
    }

    #[test]
    fn rejects_an_id_that_is_not_a_uuid_shape() {
        assert_eq!(parse_invite_link("https://tidal.com/playlist/a%2F..%2Fb/invite?code=x"), None);
    }

    #[test]
    fn shares_the_link_as_tidal_makes_it() {
        let link = InviteLink { playlist_id: ID.into(), code: "a+b".into() };
        assert_eq!(link.url(), format!("https://tidal.com/playlist/{ID}/invite?code=a%2Bb"));
        assert_eq!(parse_invite_link(&link.url()), Some(link));
    }

    #[test]
    fn reads_a_created_invite() {
        let response = json!({
            "data": { "id": "inv-1", "type": "collaborationInvites", "attributes": { "code": "Ab3dE", "createdAt": "2026-11-29T10:00:00Z", "expiresAt": "2026-12-06T10:00:00Z", "revoked": false } },
            "links": { "self": "/collaborationInvites" }
        });
        let invite = parse_created_invite(response, ID).unwrap();
        assert_eq!(invite.link, format!("https://tidal.com/playlist/{ID}/invite?code=Ab3dE"));
        assert_eq!(invite.sdat_link, format!("sdat://playlist/{ID}/invite?code=Ab3dE"));
        assert_eq!(invite.expires_at_unix, 1_796_551_200);
    }

    #[test]
    fn rejects_an_invite_without_a_code() {
        let response = json!({ "data": { "id": "inv-1", "type": "collaborationInvites", "attributes": { "expiresAt": "2026-12-06T10:00:00Z" } } });
        assert!(matches!(parse_created_invite(response, ID), Err(CoreError::Decode(_))));
    }

    fn preview_fixture(owner: Value) -> Value {
        json!({
            "data": [{
                "id": "inv-1", "type": "collaborationInvites",
                "attributes": { "code": "Ab3dE", "createdAt": "2026-11-29T10:00:00Z", "expiresAt": "2026-12-06T10:00:00Z", "revoked": false },
                "relationships": {
                    "subject": { "data": { "id": ID, "type": "playlists" }, "links": { "self": "/collaborationInvites/inv-1/relationships/subject" } },
                    "owners": { "data": [{ "id": "7", "type": "users" }], "links": { "self": "/collaborationInvites/inv-1/relationships/owners" } }
                }
            }],
            "included": [
                { "id": ID, "type": "playlists", "attributes": { "name": "Road trip", "numberOfItems": 12, "accessType": "UNLISTED" } },
                owner
            ],
            "links": { "self": "/collaborationInvites?filter[code]=Ab3dE" }
        })
    }

    #[test]
    fn reads_an_invite_preview() {
        let owner = json!({ "id": "7", "type": "users", "attributes": { "username": "nina", "firstName": "Nina", "lastName": "Simone", "country": "US" } });
        assert_eq!(
            parse_invite_preview(preview_fixture(owner)).unwrap(),
            InvitePreview { invite_id: "inv-1".into(), playlist_id: ID.into(), name: "Road trip".into(), track_count: 12, owner_name: "nina".into() }
        );
    }

    #[test]
    fn names_the_owner_by_full_name_without_a_username() {
        let owner = json!({ "id": "7", "type": "users", "attributes": { "firstName": "Nina", "lastName": "Simone" } });
        assert_eq!(parse_invite_preview(preview_fixture(owner)).unwrap().owner_name, "Nina Simone");
        let owner = json!({ "id": "7", "type": "users", "attributes": { "firstName": "Nina" } });
        assert_eq!(parse_invite_preview(preview_fixture(owner)).unwrap().owner_name, "Nina");
    }

    #[test]
    fn leaves_the_owner_name_empty_when_tidal_sends_none() {
        let owner = json!({ "id": "7", "type": "users", "attributes": {} });
        assert_eq!(parse_invite_preview(preview_fixture(owner)).unwrap().owner_name, "");
        let mut no_owner = preview_fixture(json!({ "id": "9", "type": "users" }));
        no_owner["included"] = json!([no_owner["included"][0].clone()]);
        assert_eq!(parse_invite_preview(no_owner).unwrap().owner_name, "");
    }

    #[test]
    fn rejects_an_unknown_or_revoked_invite() {
        assert_eq!(parse_invite_preview(json!({ "data": [], "links": {} })).unwrap_err(), CoreError::http(404u16, "invitation not found"));
        let mut revoked = preview_fixture(json!({ "id": "7", "type": "users" }));
        revoked["data"][0]["attributes"]["revoked"] = json!(true);
        assert_eq!(parse_invite_preview(revoked).unwrap_err(), CoreError::http(410u16, "invitation was revoked"));
    }

    fn users_fixture(relationship: &str, users: &[(&str, Value)], next: Option<&str>) -> Value {
        let data: Vec<Value> = users.iter().map(|(id, _)| json!({ "id": id, "type": "users" })).collect();
        let included: Vec<Value> = users.iter().filter(|(_, a)| !a.is_null()).map(|(id, a)| json!({ "id": id, "type": "users", "attributes": a })).collect();
        let meta = next.map_or(Value::Null, |c| json!({ "nextCursor": c }));
        json!({ "data": data, "included": included, "links": { "self": format!("/playlists/p/relationships/{relationship}"), "meta": meta } })
    }

    #[test]
    fn reads_a_page_of_playlist_users() {
        let page = users_fixture("collaborators", &[("7", json!({ "username": "nina" })), ("8", Value::Null)], Some("abc"));
        let (users, next) = parse_users_page(page).unwrap();
        assert_eq!(users.iter().map(|u| (u.id.as_str(), u.name())).collect::<Vec<_>>(), [("7", "nina".to_owned()), ("8", String::new())]);
        assert_eq!(next.as_deref(), Some("abc"));
        assert_eq!(parse_users_page(users_fixture("owners", &[], None)).unwrap().1, None);
    }

    #[test]
    fn lists_owners_first_then_collaborators_without_repeats() {
        let owners = parse_users_page(users_fixture("owners", &[("7", json!({ "username": "nina" }))], None)).unwrap().0;
        let collaborators = parse_users_page(users_fixture("collaborators", &[("8", json!({ "firstName": "Bo", "lastName": "Diddley" })), ("7", json!({ "username": "nina" })), ("9", json!({ "username": "me" }))], None)).unwrap().0;
        let all = merge_collaborators(owners, collaborators, "9");
        let c = |id: &str, name: &str, is_owner, is_you| Collaborator { id: id.into(), name: name.into(), is_owner, is_you };
        assert_eq!(all, [c("7", "nina", true, false), c("8", "Bo Diddley", false, false), c("9", "me", false, true)]);
    }

    #[test]
    fn nobody_is_you_when_signed_out() {
        let users = parse_users_page(users_fixture("owners", &[("", json!({ "username": "x" }))], None)).unwrap().0;
        assert!(!merge_collaborators(users, Vec::new(), "")[0].is_you);
    }
}
