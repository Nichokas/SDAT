//! Lists ask TIDAL for the order the user picked, on every page.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

use tonearm_core::auth::{self, TokenStore, UserCredentials};
use tonearm_core::config::{self, Config};
use tonearm_core::service::{self, Paginator};
use tonearm_core::sort::{AlbumSort, ArtistSort, Order, PlaylistSort, SortDirection, TrackSort};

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

/// Each list TIDAL was asked for: its path and the order.
static ASKED: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());

fn asked() -> MutexGuard<'static, Vec<(String, Option<String>)>> {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn serve(mut stream: TcpStream) {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read request line");
    let mut header = String::new();
    while header != "\r\n" {
        header.clear();
        reader.read_line(&mut header).expect("read request header");
    }
    let url = url::Url::parse("http://tidal").and_then(|base| base.join(line.split(' ').nth(1).unwrap_or_default())).expect("request URL");
    let answer = match url.path() {
        "/v1/oauth2/token" => r#"{"access_token":"user-token","expires_in":3600}"#,
        "/v1/sessions" => r#"{"userId":7,"countryCode":"ES"}"#,
        path => {
            let query = |key| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
            asked().push((path.to_owned(), query("sort")));
            if query("page[cursor]").is_none() { r#"{"data":[],"links":{"meta":{"nextCursor":"2"}}}"# } else { r#"{"data":[],"links":{}}"# }
        }
    };
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).expect("write mock response");
}

/// Reads both pages of the list and returns the path TIDAL was asked for and the order of each page.
fn orders<T: Clone>(mut list: Paginator<T>) -> (String, [Option<String>; 2]) {
    static START: Once = Once::new();
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    START.call_once(|| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock TIDAL");
        assert!(config::install(Box::new(Local(format!("http://{}", listener.local_addr().expect("mock address"))))));
        assert!(auth::install(Box::new(SignedIn)));
        std::thread::spawn(move || listener.incoming().for_each(|stream| serve(stream.expect("accept request"))));
    });
    asked().clear();
    list.get_all().expect("read the list");
    let [(first, order), (second, next_order)] = <[_; 2]>::try_from(std::mem::take(&mut *asked())).expect("two pages");
    assert_eq!(first, second);
    (first, [order, next_order])
}

/// Every order of these keys, as TIDAL is asked for it.
fn every_order<K: Copy, T: Clone>(keys: &[K], list: impl Fn(Order<K>) -> Paginator<T>) -> (String, BTreeSet<String>) {
    let mut all = BTreeSet::new();
    let mut path = String::new();
    for &by in keys {
        for direction in [SortDirection::Ascending, SortDirection::Descending] {
            let (asked, [first, next]) = orders(list(Order { by, direction }));
            assert_eq!(first, next, "the pages of one list");
            path = asked;
            all.extend(first);
        }
    }
    assert_eq!(all.len(), keys.len() * 2, "two orders are the same");
    (path, all)
}

/// The spec's values and their descending forms.
fn allowed(values: &[&str]) -> BTreeSet<String> {
    values.iter().flat_map(|v| [(*v).to_owned(), format!("-{v}")]).collect()
}

#[test]
fn every_order_tidal_has_for_a_list_can_be_picked() {
    let tracks = [TrackSort::AddedAt, TrackSort::Title, TrackSort::Artist, TrackSort::Album, TrackSort::Duration];
    assert_eq!(
        every_order(&tracks, |order| service::get_playlist_tracks("p1", Some(order))),
        ("/v2/playlists/p1/relationships/items".into(), allowed(&["addedAt", "title", "artists.name", "albums.title", "duration"]))
    );
    assert_eq!(
        every_order(&[AlbumSort::AddedAt, AlbumSort::Title, AlbumSort::Artist, AlbumSort::ReleaseDate], |order| service::user_collection_albums("me", order)),
        ("/v2/userCollectionAlbums/me/relationships/items".into(), allowed(&["addedAt", "title", "artists.name", "releaseDate"]))
    );
    assert_eq!(
        every_order(&[ArtistSort::AddedAt, ArtistSort::Name], |order| service::user_collection_artists("me", order)),
        ("/v2/userCollectionArtists/me/relationships/items".into(), allowed(&["addedAt", "name"]))
    );
    assert_eq!(
        every_order(&[PlaylistSort::AddedAt, PlaylistSort::Name, PlaylistSort::LastModifiedAt], |order| service::user_collection_playlists("me", order)),
        ("/v2/userCollectionPlaylists/me/relationships/items".into(), allowed(&["addedAt", "name", "lastModifiedAt"]))
    );
}

#[test]
fn lists_are_newest_first_and_playlists_in_their_own_order_by_default() {
    let newest = [Some("-addedAt".to_owned()), Some("-addedAt".to_owned())];
    assert_eq!(orders(service::user_collection_tracks("me")).1, newest);
    assert_eq!(orders(service::user_collection_albums("me", Order::default())).1, newest);
    assert_eq!(orders(service::user_collection_artists("me", Order::default())).1, newest);
    assert_eq!(orders(service::user_collection_playlists("me", Order::default())).1, newest);
    assert_eq!(orders(service::get_playlist_tracks("p1", None)).1, [None, None]);
}
