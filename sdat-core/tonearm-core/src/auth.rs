//! Credentials injected by the front end. The desktop app keeps the refresh
//! token in the Secret Service; the core only asks for it.

use std::sync::OnceLock;

/// Refresh token and user id from the same stored session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserCredentials {
    /// A nonempty TIDAL refresh token.
    pub refresh_token: String,
    /// May be empty for sessions without a known user id.
    pub user_id: String,
}

/// Read access to the user's TIDAL credentials.
pub trait TokenStore: Send + Sync {
    /// Whether a refresh token is stored (signed in).
    fn has_refresh_token(&self) -> bool;
    /// Reads both fields together, returning None when signed out.
    fn credentials(&self) -> Option<UserCredentials>;
    /// The signed-in user's id, or an empty string.
    fn user_id(&self) -> String;
}

/// No credentials: everything runs signed out.
#[derive(Debug, Clone, Copy, Default)]
pub struct SignedOut;
impl TokenStore for SignedOut {
    fn has_refresh_token(&self) -> bool {
        false
    }
    fn credentials(&self) -> Option<UserCredentials> {
        None
    }
    fn user_id(&self) -> String {
        String::new()
    }
}

static TOKENS: OnceLock<Box<dyn TokenStore>> = OnceLock::new();

/// Installs the front end's token store. Call once at start-up, before any
/// other core call; later calls are ignored (returns `false`).
pub fn install(t: Box<dyn TokenStore>) -> bool {
    TOKENS.set(t).is_ok()
}

/// The installed token store, or [`SignedOut`].
pub fn tokens() -> &'static dyn TokenStore {
    TOKENS.get_or_init(|| Box::new(SignedOut)).as_ref()
}

/// Call after login, logout or an account switch.
///
/// Drops the cached access token, country, favourites, cached lists
/// (My Tracks) and Last.fm stats so nothing from the previous account
/// leaks into the next.
pub fn session_changed() {
    crate::api::reset_user_token();
    crate::api::reset_country_code();
    for c in [&crate::state::ALBUMS, &crate::state::ARTISTS, &crate::state::MIXES, &crate::state::PLAYLISTS, &crate::state::TRACKS] {
        c.reset();
    }
    crate::cache::clear();
    crate::lastfm_stats::forget();
}
