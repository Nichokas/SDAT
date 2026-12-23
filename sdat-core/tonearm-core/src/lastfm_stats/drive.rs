//! Shares the device stats between the user's devices through the hidden app folder of their Google Drive.
//!
//! Each device writes only its own files, one per month of plays, and keeps a copy of everyone's. A file is read or
//! written only when its MD5 differs from the copy's, so a sync can stop at any point and the next one carries on.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::DateTime;
use md5::{Digest, Md5};
use reqwest::blocking::{RequestBuilder, Response};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use url::Url;

use super::device::{self, GENERATION, HISTORY, History, Play, lock, merged};
use super::fetch::par_map;
use crate::api::{DEVICE_CODE_GRANT, poll_device_code};
use crate::diag::net::send;
use crate::error::{CoreError, CoreResult as Result, bail, bail_http};
use crate::scrobbling::{hex, http};

// The release workflows set these from repository secrets, so they stay out of the repo.
const CLIENT_ID: &str = match option_env!("SDAT_GOOGLE_CLIENT_ID") {
    Some(id) => id,
    None => "",
};
const CLIENT_SECRET: &str = match option_env!("SDAT_GOOGLE_CLIENT_SECRET") {
    Some(s) => s,
    None => "",
};
/// Only the files this app made in its own hidden folder.
const SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";
const GOOGLE: Hosts<'static> = Hosts { auth: "https://oauth2.googleapis.com", drive: "https://www.googleapis.com" };

#[derive(Clone, Copy)]
struct Hosts<'a> {
    auth: &'a str,
    drive: &'a str,
}

/// Whether this build can connect to Google Drive: builds without the client ID, such as local ones, cannot.
pub const fn available() -> bool {
    !CLIENT_ID.is_empty() && !CLIENT_SECRET.is_empty()
}

/// A pending sign-in: the user types `user_code` at `verification_url`, on any device.
#[derive(Debug, Clone, Deserialize)]
pub struct Challenge {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_in: i64,
    #[serde(default)]
    pub interval: i64,
}

/// What the app keeps in its secret store, as JSON.
///
/// The device's name comes with the sign-in, which backups do not carry to a new phone, so two devices never share one.
#[derive(Serialize, Deserialize)]
struct Connection {
    refresh_token: String,
    device: String,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    expires_in: u64,
    #[serde(default)]
    refresh_token: String,
}

pub fn begin() -> Result<Challenge> {
    if !available() {
        bail!("this build has no Google Drive");
    }
    let resp = send(http().post(format!("{}/device/code", GOOGLE.auth)).form(&[("client_id", CLIENT_ID), ("scope", SCOPE)]))?;
    Ok(success(resp)?.json()?)
}

/// Waits until the user approves, the code expires or `cancelled` returns true. The result is the connection for [`sync`].
pub fn finish(challenge: &Challenge, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let form = [("client_id", CLIENT_ID), ("client_secret", CLIENT_SECRET), ("device_code", &challenge.device_code), ("grant_type", DEVICE_CODE_GRANT)];
    let request = |client: &reqwest::blocking::Client| send(client.post(format!("{}/token", GOOGLE.auth)).form(&form));
    let tokens: Tokens = poll_device_code(request, challenge.interval, challenge.expires_in, cancelled)?;
    if tokens.refresh_token.is_empty() {
        bail!("Google sent no refresh token");
    }
    Ok(serde_json::to_string(&Connection { refresh_token: tokens.refresh_token, device: hex(&rand::random::<[u8; 8]>()) })?)
}

/// Capture before reading the connection for [`sync`]: disconnecting after that stops the sync.
pub fn generation() -> u64 {
    GENERATION.load(Relaxed)
}

/// Uploads this device's new plays and fetches the other devices'. True when the stats may have changed.
///
/// `NotSignedIn` when Google no longer accepts the connection: drop it and call [`forget`].
pub fn sync(generation: u64, connection: &str) -> Result<bool> {
    sync_with(&HISTORY, GOOGLE, generation, connection)
}

/// Deletes the copies of the synced plays when the user disconnects. This device's plays and the files in Google Drive
/// stay. The token is not revoked: that would sign out the user's other devices too.
pub fn forget() {
    lock(&HISTORY).forget_synced();
}

fn success(resp: Response) -> Result<Response> {
    if !resp.status().is_success() {
        bail_http!(resp.status().as_u16(), "Google answered {}", resp.status());
    }
    Ok(resp)
}

struct Access {
    refresh_token: String,
    token: String,
    until: Instant,
}

/// The access token in use, for the refresh token it came from. Also makes syncs take turns.
static ACCESS: Mutex<Option<Access>> = Mutex::new(None);

fn access_token(hosts: Hosts, access: &mut Option<Access>, refresh_token: &str) -> Result<String> {
    /// Renewed this long before it expires, so it lasts for the whole sync.
    const MARGIN: Duration = Duration::from_secs(300);
    if let Some(a) = access.as_ref().filter(|a| a.refresh_token == refresh_token && Instant::now() + MARGIN < a.until) {
        return Ok(a.token.clone());
    }
    let form = [("client_id", CLIENT_ID), ("client_secret", CLIENT_SECRET), ("refresh_token", refresh_token), ("grant_type", "refresh_token")];
    let resp = send(http().post(format!("{}/token", hosts.auth)).form(&form))?;
    if resp.status().as_u16() == 400 {
        let answer: serde_json::Value = resp.json()?;
        if answer["error"] == "invalid_grant" {
            return Err(CoreError::NotSignedIn);
        }
        bail_http!(400u16, "Google refused the token request: {}", answer["error"]);
    }
    let tokens: Tokens = success(resp)?.json()?;
    *access = Some(Access { refresh_token: refresh_token.into(), token: tokens.access_token.clone(), until: Instant::now() + Duration::from_secs(tokens.expires_in) });
    Ok(tokens.access_token)
}

fn sync_with(history: &Mutex<History>, hosts: Hosts, generation: u64, connection: &str) -> Result<bool> {
    let connection: Connection = serde_json::from_str(connection)?;
    let mut access = ACCESS.lock().unwrap_or_else(PoisonError::into_inner);
    let token = access_token(hosts, &mut access, &connection.refresh_token)?;
    let result = sync_files(history, generation, &Drive { base: hosts.drive, token }, &connection.device);
    if matches!(result, Err(CoreError::Http { status: 401, .. })) {
        *access = None;
    }
    result
}

fn sync_files(history: &Mutex<History>, generation: u64, drive: &Drive, device: &str) -> Result<bool> {
    let files = drive.list()?;
    let Some(dir) = lock(history).synced_dir() else { return Ok(false) };
    let changed: Vec<_> = files.iter().filter(|f| copy(&dir, &f.id).is_none_or(|c| md5(&c) != f.md5)).collect();
    let contents = par_map(&changed, |f| drive.read(&f.id)).into_iter().collect::<Result<Vec<_>>>()?;
    let removed: Vec<_> = fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| !files.iter().any(|f| e.file_name() == f.id.as_str())).collect();
    if !changed.is_empty() || !removed.is_empty() {
        lock(history).change_synced(generation, |dir| {
            changed.iter().zip(contents).try_for_each(|(f, content)| fs::write(dir.join(&f.id), content))?;
            removed.iter().try_for_each(|e| fs::remove_file(e.path()))
        })?;
    }
    let fetched = !changed.is_empty() || !removed.is_empty();
    match upload(history, generation, drive, device, &files) {
        // The caller must still show what came in; the next sync uploads again.
        Err(e) if fetched => log::warn!("could not upload the device stats: {e}"),
        result => result?,
    }
    Ok(fetched)
}

/// Writes the months in which this device has plays that its files lack. Never drops a play a file has: after a
/// reinstall, the files know plays this device forgot.
fn upload(history: &Mutex<History>, generation: u64, drive: &Drive, device: &str, files: &[File]) -> Result<()> {
    let mut months: BTreeMap<String, Vec<Play>> = BTreeMap::new();
    for p in lock(history).plays().iter() {
        if let Some(at) = DateTime::from_timestamp(p.at, 0) {
            months.entry(at.format("%Y-%m").to_string()).or_default().push(p.clone());
        }
    }
    let Some(dir) = lock(history).synced_dir() else { return Ok(()) };
    for (month, mut plays) in months {
        let name = format!("{device}.{month}.jsonl");
        let file = files.iter().find(|f| f.name == name);
        plays.extend(file.and_then(|f| copy(&dir, &f.id)).map_or_default(|c| device::parse(&c)));
        let mut content = Vec::new();
        for p in merged(plays) {
            serde_json::to_writer(&mut content, &p)?;
            content.push(b'\n');
        }
        if file.is_some_and(|f| f.md5 == md5(&content)) {
            continue;
        }
        if GENERATION.load(Relaxed) != generation {
            return Err(CoreError::Cancelled("stats sync stopped".into()));
        }
        let id = match file {
            Some(f) => drive.update(&f.id, content.clone())?,
            None => drive.create(&name, &content)?,
        };
        lock(history).change_synced(generation, |dir| fs::write(dir.join(id), content))?;
    }
    Ok(())
}

fn copy(dir: &Path, id: &str) -> Option<Vec<u8>> {
    fs::read(dir.join(id)).ok()
}

fn md5(content: &[u8]) -> String {
    hex(&Md5::digest(content))
}

#[derive(Deserialize)]
struct File {
    #[serde(deserialize_with = "file_id")]
    id: String,
    name: String,
    #[serde(rename = "md5Checksum")]
    md5: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileList {
    files: Vec<File>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Saved {
    #[serde(deserialize_with = "file_id")]
    id: String,
}

/// The IDs name the copies on disk, so one that could leave their folder is refused.
fn file_id<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let id = String::deserialize(d)?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(serde::de::Error::custom("unexpected file ID"));
    }
    Ok(id)
}

/// The app's hidden folder.
struct Drive<'a> {
    base: &'a str,
    token: String,
}

impl Drive<'_> {
    fn send(&self, request: RequestBuilder) -> Result<Response> {
        success(send(request.bearer_auth(&self.token))?)
    }

    fn list(&self) -> Result<Vec<File>> {
        let mut files = Vec::new();
        // The oldest first: should a month ever get two files, every sync keeps writing the same one.
        let mut url = Url::parse_with_params(
            &format!("{}/drive/v3/files", self.base),
            [("spaces", "appDataFolder"), ("pageSize", "1000"), ("orderBy", "createdTime"), ("fields", "nextPageToken,files(id,name,md5Checksum)")],
        )?;
        let first = url.clone();
        loop {
            let list: FileList = self.send(http().get(url))?.json()?;
            files.extend(list.files);
            let Some(page) = list.next_page_token else { return Ok(files) };
            url = first.clone();
            url.query_pairs_mut().append_pair("pageToken", &page);
        }
    }

    fn read(&self, id: &str) -> Result<Vec<u8>> {
        Ok(self.send(http().get(format!("{}/drive/v3/files/{id}?alt=media", self.base)))?.bytes()?.to_vec())
    }

    fn create(&self, name: &str, content: &[u8]) -> Result<String> {
        const BOUNDARY: &str = "sdat-plays";
        let metadata = json!({ "name": name, "parents": ["appDataFolder"] });
        let mut body = format!("--{BOUNDARY}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{BOUNDARY}\r\nContent-Type: application/x-ndjson\r\n\r\n").into_bytes();
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--").as_bytes());
        let request = http().post(format!("{}/upload/drive/v3/files?uploadType=multipart&fields=id", self.base));
        let saved: Saved = self.send(request.header("Content-Type", format!("multipart/related; boundary={BOUNDARY}")).body(body))?.json()?;
        Ok(saved.id)
    }

    fn update(&self, id: &str, content: Vec<u8>) -> Result<String> {
        let request = http().patch(format!("{}/upload/drive/v3/files/{id}?uploadType=media&fields=id", self.base));
        let saved: Saved = self.send(request.header("Content-Type", "application/x-ndjson").body(content))?.json()?;
        Ok(saved.id)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::super::device::tests::{DAY, MONDAY, play};
    use super::*;

    /// Google's token and Drive endpoints, with one user's hidden folder.
    #[derive(Default)]
    struct Google {
        /// Name and content; the index makes the ID.
        files: Vec<(String, Vec<u8>)>,
        /// The requests that moved a file's content, such as `GET f0`.
        transfers: Vec<String>,
        revoked: bool,
        /// The user's Drive has no space left.
        full: bool,
    }

    fn serve(mut stream: TcpStream, google: &Mutex<Google>) {
        let mut reader = BufReader::new(stream.try_clone().expect("stream"));
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("head");
            if line.trim().is_empty() {
                break;
            }
            head.push(line.trim().to_ascii_lowercase());
        }
        let len = head.iter().find_map(|l| l.strip_prefix("content-length: ")?.parse().ok()).unwrap_or(0);
        let mut body = vec![0; len];
        reader.read_exact(&mut body).expect("body");
        let request = head.first().cloned().unwrap_or_default();
        let (method, target) = request.split_once(' ').expect("request line");
        let path = target.split([' ', '?']).next().expect("path");
        let mut g = lock_google(google);
        let mut status = "200 OK";
        let answer = if path == "/token" {
            if g.revoked {
                status = "400 Bad Request";
                br#"{"error":"invalid_grant"}"#.to_vec()
            } else {
                br#"{"access_token":"access","expires_in":3600}"#.to_vec()
            }
        } else {
            assert!(head.contains(&"authorization: bearer access".to_string()), "{head:?}");
            let index = path.rsplit_once("/f").and_then(|(_, i)| i.parse::<usize>().ok());
            match (method, index) {
                // One file per page.
                ("get", None) => {
                    assert!(target.contains("spaces=appdatafolder"), "{target}");
                    let page: usize = target.split_once("pagetoken=").map_or(0, |(_, p)| p.split([' ', '&']).next().expect("page").parse().expect("number"));
                    let files: Vec<_> = g.files.iter().enumerate().skip(page).take(1).map(|(i, (name, c))| json!({ "id": format!("f{i}"), "name": name, "md5Checksum": md5(c) })).collect();
                    let mut list = json!({ "files": files });
                    if page + 1 < g.files.len() {
                        list["nextPageToken"] = json!((page + 1).to_string());
                    }
                    list.to_string().into_bytes()
                }
                ("get", Some(i)) => {
                    g.transfers.push(format!("GET f{i}"));
                    g.files[i].1.clone()
                }
                ("post" | "patch", _) if g.full => {
                    status = "403 Forbidden";
                    vec![]
                }
                ("post", _) => {
                    let text = String::from_utf8(body).expect("text");
                    let mut parts = text.split("--sdat-plays").skip(1).filter_map(|p| p.split_once("\r\n\r\n")).map(|(_, c)| c.strip_suffix("\r\n").expect("part end"));
                    let metadata: serde_json::Value = serde_json::from_str(parts.next().expect("metadata")).expect("json");
                    assert_eq!(metadata["parents"], json!(["appDataFolder"]));
                    let i = g.files.len();
                    g.transfers.push(format!("POST f{i}"));
                    g.files.push((metadata["name"].as_str().expect("name").into(), parts.next().expect("content").into()));
                    json!({ "id": format!("f{i}") }).to_string().into_bytes()
                }
                ("patch", Some(i)) => {
                    g.transfers.push(format!("PATCH f{i}"));
                    g.files[i].1 = body;
                    json!({ "id": format!("f{i}") }).to_string().into_bytes()
                }
                _ => panic!("unexpected {request}"),
            }
        };
        drop(g);
        write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len()).expect("head");
        stream.write_all(&answer).expect("answer");
    }

    fn lock_google(google: &Mutex<Google>) -> std::sync::MutexGuard<'_, Google> {
        google.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Account {
        google: Arc<Mutex<Google>>,
        url: String,
        dir: PathBuf,
        _sending: std::sync::MutexGuard<'static, ()>,
    }

    impl Account {
        fn new(test: &str) -> Self {
            let sending = crate::diag::net::SENDING.lock().unwrap_or_else(PoisonError::into_inner);
            *ACCESS.lock().unwrap_or_else(PoisonError::into_inner) = None;
            let google = Arc::new(Mutex::new(Google::default()));
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let url = format!("http://{}", listener.local_addr().expect("address"));
            let served = Arc::clone(&google);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let served = Arc::clone(&served);
                    std::thread::spawn(move || serve(stream.expect("connection"), &served));
                }
            });
            let dir = std::env::temp_dir().join(format!("sdat-drive-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self { google, url, dir, _sending: sending }
        }

        fn device(&self, name: &str) -> Device<'_> {
            Device { account: self, name: name.into(), history: Mutex::new(History::at(self.dir.join(name).join("plays.jsonl"))) }
        }

        fn transfers(&self) -> Vec<String> {
            let mut t = std::mem::take(&mut lock_google(&self.google).transfers);
            t.sort();
            t
        }
    }

    impl Drop for Account {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct Device<'a> {
        account: &'a Account,
        name: String,
        history: Mutex<History>,
    }

    impl Device<'_> {
        fn sync(&self) -> Result<bool> {
            self.sync_from(generation())
        }

        fn sync_from(&self, generation: u64) -> Result<bool> {
            let connection = json!({ "refresh_token": "refresh", "device": self.name }).to_string();
            sync_with(&self.history, Hosts { auth: &self.account.url, drive: &self.account.url }, generation, &connection)
        }

        fn play(&self, at: i64, title: &str) {
            lock(&self.history).record(play(at, "Mira Lane", "Harbour Lights", title));
        }

        fn titles(&self) -> Vec<String> {
            lock(&self.history).all().into_iter().map(|p| p.title).collect()
        }
    }

    #[test]
    fn two_devices_end_up_with_the_same_plays() {
        let account = Account::new("two");
        let (phone, desktop) = (account.device("phone"), account.device("desktop"));
        phone.play(MONDAY, "Tide");
        desktop.play(MONDAY + DAY, "Pane");
        assert_eq!(phone.sync(), Ok(false));
        assert_eq!(desktop.sync(), Ok(true));
        assert_eq!(phone.sync(), Ok(true));
        assert_eq!(phone.titles(), ["Tide", "Pane"]);
        assert_eq!(desktop.titles(), ["Tide", "Pane"]);
        // A device never writes another's plays.
        assert_eq!(lock_google(&account.google).files.len(), 2);
    }

    #[test]
    fn a_sync_moves_only_the_months_that_changed() {
        let account = Account::new("months");
        let (phone, desktop) = (account.device("phone"), account.device("desktop"));
        phone.play(MONDAY - 40 * DAY, "Shore");
        phone.play(MONDAY, "Tide");
        phone.sync().expect("sync");
        desktop.sync().expect("sync");
        assert_eq!(account.transfers(), ["GET f0", "GET f1", "POST f0", "POST f1"]);
        assert_eq!((phone.sync(), desktop.sync()), (Ok(false), Ok(false)));
        assert_eq!(account.transfers(), Vec::<String>::new());
        phone.play(MONDAY + DAY, "Pane");
        phone.sync().expect("sync");
        assert_eq!(desktop.sync(), Ok(true));
        assert_eq!(account.transfers(), ["GET f1", "PATCH f1"]);
        assert_eq!(desktop.titles(), ["Shore", "Tide", "Pane"]);
    }

    #[test]
    fn a_reinstalled_app_gets_its_plays_back() {
        let account = Account::new("reinstall");
        let phone = account.device("phone");
        phone.play(MONDAY, "Tide");
        phone.sync().expect("sync");
        // The iOS Keychain keeps the connection when the app is deleted, but not its files.
        fs::remove_dir_all(&account.dir).expect("uninstall");
        let phone = account.device("phone");
        phone.play(MONDAY + DAY, "Pane");
        assert_eq!(phone.sync(), Ok(true));
        assert_eq!(phone.titles(), ["Tide", "Pane"]);
        assert_eq!(device::parse(&lock_google(&account.google).files[0].1).len(), 2);
    }

    #[test]
    fn disconnecting_leaves_only_this_devices_plays() {
        let account = Account::new("disconnect");
        let (phone, desktop) = (account.device("phone"), account.device("desktop"));
        phone.play(MONDAY, "Tide");
        phone.sync().expect("sync");
        desktop.play(MONDAY + DAY, "Pane");
        desktop.sync().expect("sync");
        let before = generation();
        lock(&desktop.history).forget_synced();
        assert_eq!(desktop.titles(), ["Pane"]);
        assert!(!account.dir.join("desktop/plays.synced").exists());
        // A sync that read the connection before the user disconnected brings nothing back.
        assert!(matches!(desktop.sync_from(before), Err(CoreError::Cancelled(_))));
        assert_eq!(desktop.titles(), ["Pane"]);
    }

    #[test]
    fn plays_that_came_in_are_reported_when_the_upload_fails() {
        let account = Account::new("full");
        let (phone, desktop) = (account.device("phone"), account.device("desktop"));
        phone.play(MONDAY, "Tide");
        phone.sync().expect("sync");
        desktop.play(MONDAY + DAY, "Pane");
        lock_google(&account.google).full = true;
        assert_eq!(desktop.sync(), Ok(true));
        assert_eq!(desktop.titles(), ["Tide", "Pane"]);
        desktop.sync().unwrap_err();
        lock_google(&account.google).full = false;
        desktop.sync().expect("sync");
        assert_eq!(phone.sync(), Ok(true));
    }

    #[test]
    fn a_connection_google_refuses_is_reported_as_signed_out() {
        let account = Account::new("revoked");
        lock_google(&account.google).revoked = true;
        assert_eq!(account.device("phone").sync(), Err(CoreError::NotSignedIn));
    }
}
