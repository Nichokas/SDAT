use tonearm_core::link::Link;

/// Not `Link`: Swift code would lose `SwiftUI.Link`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SdatLink {
    Track { id: String },
    Album { id: String },
    Artist { id: String },
    Playlist { id: String },
    /// The canonical invitation, for `LiveGuest.join`.
    Join { invite: String },
}

/// An opened `sdat://` link, or `None` when it is damaged or from a newer SDAT.
#[uniffi::export]
pub fn parse_link(text: String) -> Option<SdatLink> {
    Some(match Link::parse(&text).ok()? {
        Link::Track(id) => SdatLink::Track { id },
        Link::Album(id) => SdatLink::Album { id },
        Link::Artist(id) => SdatLink::Artist { id },
        Link::Playlist(id) => SdatLink::Playlist { id },
        Link::Join(t) => SdatLink::Join { invite: t.to_url() },
    })
}
