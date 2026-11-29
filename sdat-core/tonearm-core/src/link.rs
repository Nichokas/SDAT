//! `sdat://` links: what an opened link asks the app to show.

use crate::collab::InviteLink;
use crate::live::ticket::{Ticket, TicketError};

const SCHEME: &str = "sdat://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Track(String),
    Album(String),
    Artist(String),
    Playlist(String),
    /// `sdat://playlist/<uuid>/invite?code=<code>`: join a collaborative playlist.
    PlaylistInvite(InviteLink),
    Join(Ticket),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not an SDAT link")]
    NotSdat,
    #[error("SDAT link this version cannot open, update the app")]
    Unsupported,
    #[error("damaged link")]
    Malformed,
    #[error(transparent)]
    Invitation(#[from] TicketError),
}

impl LinkError {
    /// The link comes from a newer SDAT: updating, not a new link, fixes it.
    pub fn needs_update(&self) -> bool {
        matches!(self, Self::Unsupported | Self::Invitation(TicketError::TooNew))
    }
}

impl Link {
    pub fn parse(s: &str) -> Result<Self, LinkError> {
        let s = s.trim();
        let rest = strip_prefix_ignore_case(s, SCHEME).ok_or(LinkError::NotSdat)?;
        let (kind, id) = rest.split_once('/').unwrap_or((rest, ""));
        let id = id.trim_end_matches('/');
        let numeric = || {
            let ok = !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit());
            if ok { Ok(id.to_string()) } else { Err(LinkError::Malformed) }
        };
        match kind.to_ascii_lowercase().as_str() {
            "track" => numeric().map(Link::Track),
            "album" => numeric().map(Link::Album),
            "artist" => numeric().map(Link::Artist),
            "playlist" => {
                let (path, query) = id.split_once('?').unwrap_or((id, ""));
                let (playlist_id, invite) = match path.trim_end_matches('/').strip_suffix("/invite") {
                    Some(playlist_id) => (playlist_id, true),
                    None if query.is_empty() => (path, false),
                    None => return Err(LinkError::Malformed),
                };
                let ok = !playlist_id.is_empty() && playlist_id.len() <= 64 && playlist_id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
                if !ok {
                    return Err(LinkError::Malformed);
                }
                if !invite {
                    return Ok(Link::Playlist(playlist_id.to_string()));
                }
                let code = url::form_urlencoded::parse(query.as_bytes()).find(|(k, v)| k == "code" && !v.is_empty()).ok_or(LinkError::Malformed)?.1;
                Ok(Link::PlaylistInvite(InviteLink { playlist_id: playlist_id.to_string(), code: code.into_owned() }))
            }
            "join" => Ok(Link::Join(Ticket::parse(s)?)),
            _ => Err(LinkError::Unsupported),
        }
    }
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (s.len() >= n && s.is_char_boundary(n) && s[..n].eq_ignore_ascii_case(prefix)).then(|| &s[n..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYLIST: &str = "36ea71a8-445e-41a4-82ab-6628c581535d";

    fn ticket() -> Ticket {
        Ticket { v: crate::live::PROTO_VERSION, addr: "endpoint-xyz".into(), secret: "s3cr3t".into(), name: None }
    }

    #[test]
    fn opens_each_kind() {
        assert_eq!(Link::parse("sdat://track/123"), Ok(Link::Track("123".into())));
        assert_eq!(Link::parse("sdat://album/4"), Ok(Link::Album("4".into())));
        assert_eq!(Link::parse("sdat://artist/56"), Ok(Link::Artist("56".into())));
        assert_eq!(Link::parse(&format!("sdat://playlist/{PLAYLIST}")), Ok(Link::Playlist(PLAYLIST.into())));
        assert_eq!(Link::parse(&ticket().to_url()), Ok(Link::Join(ticket())));
    }

    #[test]
    fn opens_a_playlist_invitation() {
        let invite = InviteLink { playlist_id: PLAYLIST.into(), code: "a+b c".into() };
        assert_eq!(Link::parse(&invite.sdat_url()), Ok(Link::PlaylistInvite(invite.clone())));
        assert_eq!(Link::parse(&format!("sdat://playlist/{PLAYLIST}/invite/?x=1&code=a%2Bb%20c")), Ok(Link::PlaylistInvite(invite)));
        for bad in [
            format!("sdat://playlist/{PLAYLIST}/invite"),
            format!("sdat://playlist/{PLAYLIST}/invite?code="),
            format!("sdat://playlist/{PLAYLIST}?code=x"),
            "sdat://playlist/../settings/invite?code=x".to_owned(),
        ] {
            assert_eq!(Link::parse(&bad), Err(LinkError::Malformed), "{bad}");
        }
    }

    #[test]
    fn tolerates_case_whitespace_and_trailing_slash() {
        assert_eq!(Link::parse("  SDAT://Track/123/\n"), Ok(Link::Track("123".into())));
    }

    #[test]
    fn ids_cannot_reach_other_routes() {
        for bad in ["sdat://track/", "sdat://album/../settings", "sdat://artist/1?x=2", "sdat://track/1/2", "sdat://playlist/a/b", "sdat://album"] {
            assert_eq!(Link::parse(bad), Err(LinkError::Malformed), "{bad}");
        }
    }

    #[test]
    fn unknown_kind_is_unsupported() {
        assert_eq!(Link::parse("sdat://collab/abc"), Err(LinkError::Unsupported));
        assert_eq!(Link::parse("sdat://"), Err(LinkError::Unsupported));
    }

    #[test]
    fn other_schemes_are_not_sdat() {
        assert_eq!(Link::parse("https://tidal.com/track/1"), Err(LinkError::NotSdat));
        assert_eq!(Link::parse("tidal://track/1"), Err(LinkError::NotSdat));
    }

    #[test]
    fn damaged_invitation_keeps_its_reason() {
        assert_eq!(Link::parse("sdat://join/!!!"), Err(LinkError::Invitation(TicketError::Malformed)));
        let newer = Ticket { v: crate::live::PROTO_VERSION + 1, ..ticket() }.to_url();
        assert_eq!(Link::parse(&newer), Err(LinkError::Invitation(TicketError::TooNew)));
    }

    #[test]
    fn only_newer_links_ask_for_an_update() {
        let newer = Ticket { v: crate::live::PROTO_VERSION + 1, ..ticket() }.to_url();
        let needs_update = |s: &str| Link::parse(s).is_err_and(|e| e.needs_update());
        assert!(needs_update("sdat://collab/abc"));
        assert!(needs_update(&newer));
        assert!(!needs_update("sdat://track/x"));
        assert!(!needs_update("sdat://join/!!!"));
    }
}
