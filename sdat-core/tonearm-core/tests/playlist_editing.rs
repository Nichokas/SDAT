//! Editing a playlist sends TIDAL the change alone, and drops what the apps had cached about it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

use tonearm_core::api::OwnPlaylist;
use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::model::{Track, TrackInfo};
use tonearm_core::{CoreError, cache, playlists, service, state};

struct Local(String);

impl Config for Local {
    fn api_base_url(&self) -> String { self.0.clone() }
    fn auth_base_url(&self) -> String { self.0.clone() }
    fn openapi_base_url(&self) -> String { self.0.clone() }
}

struct SignedIn;

impl TokenStore for SignedIn {
    fn has_refresh_token(&self) -> bool { true }
    fn credentials(&self) -> Option<UserCredentials> { Some(UserCredentials { user_id: self.user_id(), refresh_token: "refresh".into() }) }
    fn user_id(&self) -> String { "7".into() }
}

/// What TIDAL was asked, apart from signing in.
static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn requests() -> MutexGuard<'static, Vec<String>> {
    REQUESTS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn serve(mut stream: TcpStream) {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read request line");
    let mut content_length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).expect("read request header");
        if header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().expect("request body size");
        }
    }
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body).expect("read request body");
    let request = format!("{} {}", line.split('?').next().unwrap_or_default(), String::from_utf8_lossy(&body));
    let (status, answer) = if request.starts_with("POST /v1/oauth2/token") {
        ("200 OK", r#"{"access_token":"user-token","expires_in":3600}"#)
    } else if request.starts_with("GET /v1/sessions") {
        ("200 OK", r#"{"userId":7,"countryCode":"ES"}"#)
    } else {
        requests().push(request.trim().to_owned());
        match request.split(' ').nth(1).unwrap_or_default() {
            "/v1/users/7/favorites/ids" => ("200 OK", r#"{"PLAYLIST":["fav-1"]}"#),
            "/v2/playlists/described" => ("200 OK", r#"{"data":{"id":"described","type":"playlists","attributes":{"name":"Road trip","description":"Summer"}}}"#),
            "/v2/playlists" => ("201 Created", r#"{"data":{"id":"new-1","type":"playlists"}}"#),
            path if path.contains("/theirs") => ("403 Forbidden", r#"{"errors":[{"code":"FORBIDDEN"}]}"#),
            path if path.contains("/gone") => ("404 Not Found", r#"{"errors":[{"code":"NOT_FOUND"}]}"#),
            _ => ("200 OK", r#"{"data":[]}"#),
        }
    };
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).expect("write mock response");
}

/// The signed-in app, alone with the mock TIDAL until the guard drops.
fn signed_in() -> MutexGuard<'static, ()> {
    static START: Once = Once::new();
    static ALONE: Mutex<()> = Mutex::new(());
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    START.call_once(|| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock TIDAL");
        assert!(config::install(Box::new(Local(format!("http://{}", listener.local_addr().expect("mock address"))))));
        assert!(auth::install(Box::new(SignedIn)));
        std::thread::spawn(move || listener.incoming().for_each(|stream| serve(stream.expect("accept request"))));
    });
    requests().clear();
    alone
}

fn sent() -> Vec<String> {
    std::mem::take(&mut *requests())
}

/// Caches a track list of the playlist and the favourite playlist IDs.
fn warm_caches(playlist_id: &str) {
    let key = cache::playlist_key(playlist_id);
    let track = Track { info: TrackInfo { id: "1".into(), ..TrackInfo::default() }, ..Track::default() };
    assert!(cache::put(&key, cache::generation(&key), vec![track]));
    state::PLAYLISTS.get().expect("favourite playlists");
    sent();
}

fn has_cached_tracks(playlist_id: &str) -> bool {
    cache::get(&cache::playlist_key(playlist_id)).is_some()
}

fn asks_tidal_for_favourites_again() -> bool {
    state::PLAYLISTS.get().expect("favourite playlists");
    !sent().is_empty()
}

#[test]
fn a_new_playlist_is_private_and_owned() {
    let _alone = signed_in();
    warm_caches("other");

    let created = playlists::create("  Road trip ", " Summer\n").expect("create");

    assert_eq!(created, OwnPlaylist { id: "new-1".into(), name: "Road trip".into(), number_of_items: 0, owned: true });
    assert_eq!(sent(), [r#"POST /v2/playlists {"data":{"attributes":{"accessType":"UNLISTED","description":"Summer","name":"Road trip"},"type":"playlists"}}"#]);
    assert!(asks_tidal_for_favourites_again());
    assert!(has_cached_tracks("other"));
}

#[test]
fn renaming_changes_the_description_only_when_given_one() {
    let _alone = signed_in();

    playlists::update("p1", " Night drive ", None).expect("rename");
    playlists::update("p1", "Night drive", Some("")).expect("clear the description");

    assert_eq!(
        sent(),
        [
            r#"PATCH /v2/playlists/p1 {"data":{"attributes":{"name":"Night drive"},"id":"p1","type":"playlists"}}"#,
            r#"PATCH /v2/playlists/p1 {"data":{"attributes":{"description":"","name":"Night drive"},"id":"p1","type":"playlists"}}"#,
        ]
    );
    assert!(matches!(playlists::update("theirs", "Mine now", None), Err(CoreError::Http { status: 403, .. })));
}

#[test]
fn a_playlist_comes_with_the_text_to_edit() {
    let _alone = signed_in();

    let info = service::get_playlist("described").expect("playlist").info;

    assert_eq!((info.title.as_str(), info.description.as_str()), ("Road trip", "Summer"));
}

#[test]
fn names_and_descriptions_tidal_would_refuse_are_not_sent() {
    let _alone = signed_in();
    let (longest, too_long) = ("ñ".repeat(250), "ñ".repeat(251));

    for name in ["", " \t\n", &too_long] {
        assert!(playlists::create(name, "").is_err(), "created {name:?}");
        assert!(playlists::update("p1", name, None).is_err(), "renamed to {name:?}");
    }
    playlists::create("Road trip", &"d".repeat(501)).expect_err("description too long");
    assert!(playlists::update("p1", "Road trip", Some(&"d".repeat(501))).is_err());
    assert_eq!(sent(), [""; 0]);

    playlists::update("p1", &longest, Some(&"d".repeat(500))).expect("the longest TIDAL takes");
    assert_eq!(sent().len(), 1);
}

#[test]
fn a_move_names_the_occurrence_and_the_one_it_goes_before() {
    let _alone = signed_in();
    warm_caches("p1");

    playlists::move_item("p1", "100", "item-a", Some("item-b")).expect("move up");
    assert_eq!(sent(), [r#"PATCH /v2/playlists/p1/relationships/items {"data":[{"id":"100","meta":{"itemId":"item-a"},"type":"tracks"}],"meta":{"positionBefore":"item-b"}}"#]);
    assert!(!has_cached_tracks("p1"));
    assert!(!asks_tidal_for_favourites_again());

    playlists::move_item("p1", "100", "item-a", None).expect("move to the end");
    assert_eq!(sent(), [r#"PATCH /v2/playlists/p1/relationships/items {"data":[{"id":"100","meta":{"itemId":"item-a"},"type":"tracks"}]}"#]);

    playlists::move_item("p1", "100", "item-a", Some("item-a")).expect("already there");
    assert!(playlists::move_item("p1", "100", "", None).is_err());
    assert_eq!(sent(), [""; 0]);
}

#[test]
fn a_failed_move_still_reloads_the_playlist() {
    let _alone = signed_in();
    warm_caches("theirs");

    assert!(playlists::move_item("theirs", "100", "item-a", None).is_err());

    assert!(!has_cached_tracks("theirs"));
}

#[test]
fn deleting_drops_the_caches_and_can_be_repeated() {
    let _alone = signed_in();
    warm_caches("p1");

    playlists::delete("p1").expect("delete");

    assert_eq!(sent(), ["DELETE /v2/playlists/p1"]);
    assert!(!has_cached_tracks("p1"));
    assert!(asks_tidal_for_favourites_again());
    playlists::delete("gone").expect("deleted before");
    assert!(matches!(playlists::delete("theirs"), Err(CoreError::Http { status: 403, .. })));
}
