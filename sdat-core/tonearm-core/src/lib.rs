//! Platform-independent core of Tonearm: no toolkit, media framework, secret
//! store or desktop bus dependencies. The desktop app and future front ends
//! (an iOS app through `UniFFI`) build on it.

// Public API lints for a library: the modules were ported from the binary
// crate, where these do not apply. Errors are documented on `CoreError`.
#![allow(clippy::must_use_candidate, reason = "ported getters; callers always use the values")]
#![allow(clippy::missing_errors_doc, reason = "errors are network/JSON failures, see the error type")]

pub mod api;
pub mod audio_cache;
pub mod auth;
pub mod cache;
pub mod collab;
pub mod config;
pub mod country;
pub mod diag;
pub mod discover;
pub mod explore;
mod http;
pub mod error;
pub mod genres;
pub mod handoff;
pub mod i18n;
pub mod lastfm_stats;
pub mod library_transfer;
pub mod link;
pub mod live;
pub mod lyrics;
pub mod model;
pub mod playlists;
pub mod playqueue;
pub mod scrobbling;
pub mod service;
pub mod signals;
pub mod sort;
pub mod spotify;
pub mod spotify_import;
pub mod state;
pub use error::{CoreError, CoreResult};
