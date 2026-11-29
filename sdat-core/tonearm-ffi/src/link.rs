use tonearm_core::link::Link;

/// Not `Link`: Swift code would lose `SwiftUI.Link`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SdatLink {
    Track { id: String },
    Album { id: String },
    Artist { id: String },
    Playlist { id: String },
    /// The TIDAL invitation link, for the join sheet's field.
    PlaylistInvite { link: String },
    /// The canonical invitation, for `LiveGuest.join`.
    Join { invite: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum LinkError {
    #[error("damaged link")]
    Damaged,
    #[error("link from a newer SDAT")]
    NeedsUpdate,
}

/// An opened `sdat://` link.
#[uniffi::export]
pub fn parse_link(text: String) -> Result<SdatLink, LinkError> {
    Ok(match Link::parse(&text) {
        Ok(Link::Track(id)) => SdatLink::Track { id },
        Ok(Link::Album(id)) => SdatLink::Album { id },
        Ok(Link::Artist(id)) => SdatLink::Artist { id },
        Ok(Link::Playlist(id)) => SdatLink::Playlist { id },
        Ok(Link::PlaylistInvite(invite)) => SdatLink::PlaylistInvite { link: invite.url() },
        Ok(Link::Join(t)) => SdatLink::Join { invite: t.to_url() },
        Err(e) if e.needs_update() => return Err(LinkError::NeedsUpdate),
        Err(_) => return Err(LinkError::Damaged),
    })
}
