//! Collaborative playlists: invitation links, joining and who is on a playlist.

use tonearm_core::collab;

use crate::{FfiError, run};

/// The playlist and invite code of a TIDAL invitation link.
#[derive(Debug, Clone, uniffi::Record)]
pub struct InviteLink {
    pub playlist_id: String,
    pub code: String,
}

/// An invitation to share.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaylistInvite {
    /// The link to share: `https://tidal.com/playlist/<id>/invite?code=<code>`.
    pub link: String,
    /// The same invitation as a `sdat://` link that opens SDAT, for a QR code.
    pub sdat_link: String,
    pub expires_at_unix: i64,
}

/// What an invitation leads to, to show before joining.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaylistInvitePreview {
    pub invite_id: String,
    pub playlist_id: String,
    pub name: String,
    pub track_count: i64,
    /// Empty when TIDAL names no owner.
    pub owner_name: String,
}

/// A person who can edit a playlist.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaylistCollaborator {
    pub id: String,
    pub name: String,
    pub is_owner: bool,
    pub is_you: bool,
}

/// The invitation link in pasted text, `None` when there is none.
#[uniffi::export]
pub fn parse_invite_link(text: String) -> Option<InviteLink> {
    collab::parse_invite_link(&text).map(|l| InviteLink { playlist_id: l.playlist_id, code: l.code })
}

/// Creates an invitation to one of the user's own playlists.
#[uniffi::export]
pub async fn create_playlist_invite(playlist_id: String) -> Result<PlaylistInvite, FfiError> {
    let invite = run(move || collab::create_invite(&playlist_id)).await?;
    Ok(PlaylistInvite { link: invite.link, sdat_link: invite.sdat_link, expires_at_unix: invite.expires_at_unix })
}

/// Looks up the invitation with this code (from [`parse_invite_link`]).
#[uniffi::export]
pub async fn playlist_invite_preview(code: String) -> Result<PlaylistInvitePreview, FfiError> {
    let p = run(move || collab::invite_preview(&code)).await?;
    Ok(PlaylistInvitePreview { invite_id: p.invite_id, playlist_id: p.playlist_id, name: p.name, track_count: p.track_count, owner_name: p.owner_name })
}

/// Joins the playlist and adds it to the collection. Joining again is harmless.
#[uniffi::export]
pub async fn join_playlist(invite_id: String, playlist_id: String) -> Result<(), FfiError> {
    run(move || collab::join(&invite_id, &playlist_id)).await
}

/// The owners of a playlist, then its other collaborators.
#[uniffi::export]
pub async fn playlist_collaborators(playlist_id: String) -> Result<Vec<PlaylistCollaborator>, FfiError> {
    let people = run(move || collab::collaborators(&playlist_id)).await?;
    Ok(people.into_iter().map(|c| PlaylistCollaborator { id: c.id, name: c.name, is_owner: c.is_owner, is_you: c.is_you }).collect())
}
