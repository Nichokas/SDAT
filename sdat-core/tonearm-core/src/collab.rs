//! Collaborative playlists: invitation links, who is on a playlist, joining by link.

use url::Url;

/// The playlist and invite code a TIDAL invitation link points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteLink {
    pub playlist_id: String,
    pub code: String,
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
}
