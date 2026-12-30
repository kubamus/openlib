use crate::library::Library;
#[cfg(windows)]
use crate::library::{file_signature, open_signature};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

pub const ACTIONS: &[&str] = &["localApiStatus", "localApiConfigure", "localApiToken"];
const SETTING: &str = "localApi";
const DEFAULT_PORT: u16 = 49312;
const MAX_BODY: usize = 65536;
const MAX_HEAD: usize = 16384;
const MAX_CONNECTIONS: usize = 8;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const TRACK_FIELDS: &[&str] = &[
    "id", "title", "artist", "album", "genre", "bpm", "key", "duration", "rating", "cues", "grid",
    "tags", "archived", "incoming", "missing", "comment", "year", "addedAt",
];

pub struct LocalApi {
    library: Arc<Library>,
    credentials_path: PathBuf,
    state: Mutex<State>,
}

struct State {
    enabled: bool,
    port: u16,
    error: String,
    server: Option<Server>,
}

struct Server {
    port: u16,
    token: String,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LocalApi {
    pub fn new(library: Arc<Library>) -> Result<Self> {
        let config = library.get_setting(SETTING)?.unwrap_or_default();
        let credentials_path = library
            .db_path()
            .parent()
            .context("The catalog has no parent folder.")?
            .join(".openlib-api-token");
        let mut state = State {
            enabled: config["enabled"] == true,
            port: config["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .unwrap_or(DEFAULT_PORT),
            error: String::new(),
            server: None,
        };
        Self::start(&library, &credentials_path, &mut state);
        Ok(Self {
            library,
            credentials_path,
            state: Mutex::new(state),
        })
    }

    fn start(library: &Arc<Library>, credentials_path: &Path, state: &mut State) {
        if state.enabled && state.server.is_none() {
            match read_or_create_token(credentials_path)
                .and_then(|token| Server::start(state.port, Arc::clone(library), token))
            {
                Ok(server) => {
                    state.server = Some(server);
                    state.error.clear();
                }
                Err(error) => state.error = error.to_string(),
            }
        }
    }

    pub fn dispatch(&self, action: &str, payload: &Value) -> Result<Value> {
        let mut state = self.state.lock().unwrap();
        match action {
            "localApiToken" => {
                ensure!(
                    state.enabled,
                    "Enable the local API before requesting a token."
                );
                let token = match &state.server {
                    Some(server) => server.token.clone(),
                    None => read_or_create_token(&self.credentials_path)?,
                };
                return Ok(json!({"token": token}));
            }
            "localApiConfigure" => {
                let enabled = match payload.get("enabled") {
                    None => state.enabled,
                    Some(value) => value
                        .as_bool()
                        .context("Choose whether to enable the local API.")?,
                };
                let port = match payload.get("port") {
                    None => state.port,
                    Some(value) => value
                        .as_u64()
                        .and_then(|port| u16::try_from(port).ok())
                        .filter(|port| *port == 0 || *port >= 1024)
                        .context("Choose a port from 1024 to 65535.")?,
                };
                self.library
                    .set_setting(SETTING, &json!({"enabled": enabled, "port": port}))?;
                if (enabled, port) != (state.enabled, state.port) {
                    drop(state.server.take());
                    state.enabled = enabled;
                    state.port = port;
                    state.error.clear();
                }
                Self::start(&self.library, &self.credentials_path, &mut state);
            }
            "localApiStatus" => {}
            _ => bail!("Unknown local API action: {action}"),
        }
        let url = state.server.as_ref().map_or_else(String::new, |server| {
            format!("http://127.0.0.1:{}/v1", server.port)
        });
        Ok(
            json!({"enabled": state.enabled, "port": state.port, "running": state.server.is_some(), "error": state.error, "url": url}),
        )
    }
}

fn read_or_create_token(path: &Path) -> Result<String> {
    let existing = match fs::symlink_metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Some(metadata) = &existing
        && let Some(token) = read_private_token(path, metadata)?
    {
        return Ok(token);
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| anyhow::anyhow!("Could not generate a local API token: {error}"))?;
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("The token has no parent folder.")?)?;
    #[cfg(windows)]
    crate::platform::make_private(file.path())?;
    file.write_all(token.as_bytes())?;
    file.as_file().sync_all()?;
    if existing.is_some() {
        // Old credentials with broad permissions may already have been read.
        // Replacing the file rotates the token and leaves symlink targets alone.
        file.persist(path)?;
    } else if let Err(error) = file.persist_noclobber(path) {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            return read_private_token(path, &fs::symlink_metadata(path)?)?
                .context("Could not read the local API token created by another instance.");
        }
        return Err(error.into());
    }
    Ok(token)
}

fn read_private_token(path: &Path, metadata: &Metadata) -> Result<Option<String>> {
    if !is_private_token_file(metadata) {
        return Ok(None);
    }
    let file = File::open(path)?;
    if !is_private_token_file(&file.metadata()?) {
        return Ok(None);
    }
    // What a link in its place leads to has another number than the file itself.
    #[cfg(windows)]
    if crate::platform::details(&file)?.links != 1
        || file_signature(path) != open_signature(&file)
        || !crate::platform::only_ours(path)?
    {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(65).read_to_end(&mut bytes)?;
    let token = std::str::from_utf8(&bytes).ok().map(str::trim);
    Ok(token
        .filter(|text| text.len() == 43 && URL_SAFE_NO_PAD.decode(text).is_ok())
        .map(str::to_owned))
}

fn is_private_token_file(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 {
            return false;
        }
    }
    metadata.is_file() && metadata.len() <= 64
}

impl Server {
    fn start(port: u16, library: Arc<Library>, token: String) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let port = listener.local_addr()?.port();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stopped);
        let mut workers: Vec<JoinHandle<()>> = Vec::with_capacity(MAX_CONNECTIONS);
        let expected = format!("Bearer {token}");
        let thread = thread::Builder::new()
            .name("OpenLib Local API".into())
            .spawn(move || {
                while !stopping.load(Ordering::Acquire) {
                    workers.retain(|worker| !worker.is_finished());
                    match listener.accept() {
                        Ok((stream, _)) if workers.len() < MAX_CONNECTIONS => {
                            let library = Arc::clone(&library);
                            let expected = expected.clone();
                            let stopping = Arc::clone(&stopping);
                            if let Ok(worker) = thread::Builder::new()
                                .name("OpenLib API Request".into())
                                .spawn(move || {
                                    let _ = serve(stream, port, &library, &expected, &stopping);
                                })
                            {
                                // The handle remains tracked until the request returns.
                                workers.push(worker);
                            }
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => thread::park_timeout(Duration::from_millis(20)),
                    }
                }
            })?;
        Ok(Self {
            port,
            token,
            stopped,
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let address = (Ipv4Addr::LOCALHOST, self.port).into();
            let _ = TcpStream::connect_timeout(&address, Duration::from_millis(100));
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

#[derive(Debug)]
struct HttpError(u16, String);

fn bad(message: impl Into<String>) -> HttpError {
    HttpError(400, message.into())
}

fn catalog_error(error: anyhow::Error) -> HttpError {
    if error.downcast_ref::<rusqlite::Error>().is_some() {
        HttpError(500, "The local API could not complete the request.".into())
    } else {
        bad("Invalid catalog edit or request.")
    }
}

type HttpResult<T> = std::result::Result<T, HttpError>;

fn read_until_deadline(
    stream: &mut TcpStream,
    bytes: &mut [u8],
    deadline: Instant,
) -> io::Result<usize> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Request timed out.",
        ));
    }
    stream.set_read_timeout(Some(left))?;
    stream.read(bytes)
}

fn serve(
    mut stream: TcpStream,
    port: u16,
    library: &Library,
    expected: &str,
    stopped: &AtomicBool,
) -> io::Result<()> {
    let response = read_request(&mut stream, port, expected).and_then(|request| {
        if stopped.load(Ordering::Acquire) {
            return Err(HttpError(503, "The local API has stopped.".into()));
        }
        route(&request, library)
    });
    let (status, data) =
        response.unwrap_or_else(|HttpError(status, message)| (status, json!({"error": message})));
    let reason = match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let body = serde_json::to_vec(&data).map_err(io::Error::other)?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)
}

struct Request {
    method: String,
    target: String,
    body: Option<Map<String, Value>>,
}

fn read_request(stream: &mut TcpStream, port: u16, expected: &str) -> HttpResult<Request> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut bytes = Vec::with_capacity(4096);
    let mut chunk = [0; 4096];
    let read_error = |error: io::Error| {
        if matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ) {
            HttpError(408, "Request timed out.".into())
        } else {
            bad("Could not read the request.")
        }
    };
    let (method, target, consumed, length) = loop {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut head = httparse::Request::new(&mut headers);
        if let httparse::Status::Complete(consumed) = head
            .parse(&bytes)
            .map_err(|_| bad("Invalid HTTP request."))?
        {
            if consumed > MAX_HEAD {
                return Err(bad("Request headers are too large."));
            }
            let header = |name: &str| -> HttpResult<Option<&[u8]>> {
                let mut values = head
                    .headers
                    .iter()
                    .filter(|header| header.name.eq_ignore_ascii_case(name));
                let first = values.next().map(|header| header.value);
                if values.next().is_some() {
                    return Err(bad("Duplicate request header."));
                }
                Ok(first)
            };
            let host = header("Host")?.unwrap_or_default();
            if (host != format!("127.0.0.1:{port}").as_bytes()
                && host != format!("localhost:{port}").as_bytes())
                || header("Origin")?.is_some()
            {
                return Err(HttpError(
                    403,
                    "Use the local API endpoint from a local client.".into(),
                ));
            }
            let supplied = header("Authorization")?.unwrap_or_default();
            if !bool::from(supplied.ct_eq(expected.as_bytes())) {
                return Err(HttpError(401, "A valid API token is required.".into()));
            }
            let method = head.method.unwrap_or_default();
            let target = head.path.unwrap_or_default();
            if !target.starts_with('/') || target.starts_with("//") {
                return Err(bad("Use a local API path."));
            }
            let path = target
                .split('?')
                .next()
                .unwrap_or_default()
                .trim_end_matches('/');
            let expects_body = (method == "POST" && path == "/v1/playlists")
                || (method == "PATCH"
                    && (id_from_path(path, "/v1/tracks/").is_some()
                        || id_from_path(path, "/v1/playlists/").is_some()));
            let length = if expects_body {
                let content_type = header("Content-Type")?
                    .and_then(|value| std::str::from_utf8(value).ok())
                    .unwrap_or_default()
                    .split(';')
                    .next()
                    .unwrap_or_default();
                if !content_type.trim().eq_ignore_ascii_case("application/json") {
                    return Err(HttpError(
                        415,
                        "Use application/json for request bodies.".into(),
                    ));
                }
                if header("Transfer-Encoding")?.is_some() {
                    return Err(bad("Use a Content-Length header for the JSON body."));
                }
                let length = match header("Content-Length")? {
                    Some(value) => std::str::from_utf8(value)
                        .ok()
                        .and_then(|value| value.parse::<usize>().ok())
                        .ok_or_else(|| bad("Invalid body length."))?,
                    None => 0,
                };
                if !(1..=MAX_BODY).contains(&length) {
                    return Err(HttpError(
                        413,
                        "Use a JSON body between 1 and 65,536 bytes.".into(),
                    ));
                }
                length
            } else {
                0
            };
            break (method.to_owned(), target.to_owned(), consumed, length);
        }
        if bytes.len() >= MAX_HEAD {
            return Err(bad("Request headers are too large."));
        }
        let read = read_until_deadline(stream, &mut chunk, deadline).map_err(read_error)?;
        if read == 0 {
            return Err(bad("Incomplete HTTP request."));
        }
        bytes.extend_from_slice(&chunk[..read]);
    };
    let body = if length == 0 {
        None
    } else {
        while bytes.len() < consumed + length {
            let read = read_until_deadline(stream, &mut chunk, deadline).map_err(read_error)?;
            if read == 0 {
                return Err(bad("Incomplete request body."));
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        let data: Value = serde_json::from_slice(&bytes[consumed..consumed + length])
            .map_err(|_| bad("Invalid JSON body."))?;
        Some(
            data.as_object()
                .ok_or_else(|| bad("Use a JSON object."))?
                .clone(),
        )
    };
    Ok(Request {
        method,
        target,
        body,
    })
}

fn id_valid(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn id_from_path<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    path.strip_prefix(prefix).filter(|id| id_valid(id))
}

fn text(value: &Value, maximum: usize) -> HttpResult<&str> {
    value
        .as_str()
        .filter(|value| value.chars().count() <= maximum)
        .map(str::trim)
        .ok_or_else(|| bad(format!("Expected text of at most {maximum} characters.")))
}

fn track_changes(data: &Map<String, Value>) -> HttpResult<Value> {
    if data.is_empty() {
        return Err(bad("Use track metadata fields supported by this API."));
    }
    let mut changes = Map::new();
    for (key, value) in data {
        let change = match key.as_str() {
            "title" | "artist" | "album" | "genre" | "key" | "comment" => json!(text(value, 1024)?),
            "bpm" | "rating" | "year" if value.is_null() => Value::Null,
            "bpm" | "rating" | "year" => {
                let (low, high) = match key.as_str() {
                    "bpm" => (1, 500),
                    "rating" => (0, 5),
                    _ => (1000, 9999),
                };
                let number = value
                    .as_f64()
                    .filter(|value| (f64::from(low)..=f64::from(high)).contains(value))
                    .ok_or_else(|| bad(format!("{key} must be between {low} and {high}.")))?;
                if key != "bpm" && number.fract() != 0. {
                    return Err(bad(format!("{key} must be a whole number.")));
                }
                value.clone()
            }
            "tags" => {
                let values = value
                    .as_array()
                    .filter(|values| values.len() <= 100)
                    .ok_or_else(|| bad("Tags must be a list of at most 100 items."))?;
                let mut seen = std::collections::HashSet::new();
                let mut tags = Vec::new();
                for value in values {
                    let tag = text(value, 64)?;
                    if !tag.is_empty() && seen.insert(tag) {
                        tags.push(tag);
                    }
                }
                json!(tags)
            }
            _ => return Err(bad("Use track metadata fields supported by this API.")),
        };
        changes.insert(key.clone(), change);
    }
    Ok(Value::Object(changes))
}

fn playlist_changes(data: &Map<String, Value>) -> HttpResult<Map<String, Value>> {
    if data.is_empty() {
        return Err(bad(
            "Use name, trackIds or favorite to edit a regular playlist.",
        ));
    }
    let mut changes = Map::new();
    for (key, value) in data {
        let change = match key.as_str() {
            "name" => {
                let name = text(value, 256)?;
                if name.is_empty() {
                    return Err(bad("A playlist name is required."));
                }
                json!(name)
            }
            "trackIds" => {
                if !value.as_array().is_some_and(|ids| {
                    ids.len() <= 2000 && ids.iter().all(|id| id.as_str().is_some_and(id_valid))
                }) {
                    return Err(bad("Provide a list of up to 2,000 OpenLib track IDs."));
                }
                value.clone()
            }
            "favorite" => {
                if !value.is_boolean() {
                    return Err(bad("Favorite must be true or false."));
                }
                value.clone()
            }
            _ => {
                return Err(bad(
                    "Use name, trackIds or favorite to edit a regular playlist.",
                ));
            }
        };
        changes.insert(key.clone(), change);
    }
    Ok(changes)
}

fn track_result(track: &Value) -> Value {
    Value::Object(
        TRACK_FIELDS
            .iter()
            .map(|&key| (key.to_owned(), track[key].clone()))
            .collect(),
    )
}

fn route(request: &Request, library: &Library) -> HttpResult<(u16, Value)> {
    let dispatch =
        |action: &str, payload: Value| library.dispatch(action, &payload).map_err(catalog_error);
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    let path = path.trim_end_matches('/');
    if !query.is_empty() && query.split('&').count() > 16 {
        return Err(bad("Use at most 16 query fields."));
    }
    match (request.method.as_str(), path) {
        ("GET", "/v1/library") => {
            let counts = library.transaction(false, |db| {
                Ok(db.query_row(
                    "SELECT (SELECT COUNT(*) FROM tracks), (SELECT COUNT(*) FROM playlists)",
                    [],
                    |row| Ok(json!({"tracks": row.get::<_, i64>(0)?, "playlists": row.get::<_, i64>(1)?})),
                )?)
            }).map_err(catalog_error)?;
            Ok((200, counts))
        }
        ("GET", "/v1/tracks" | "/v1/playlists") => {
            let params: Vec<_> = form_urlencoded::parse(query.as_bytes())
                .filter(|(_, value)| !value.is_empty())
                .collect();
            let parse = |key: &str, default: i64| -> HttpResult<_> {
                params
                    .iter()
                    .find(|(param, _)| param == key)
                    .map_or(Ok(default), |(_, value)| {
                        value
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| bad("Use integer offset and limit values."))
                    })
            };
            let offset = parse("offset", 0)?.max(0);
            let limit = parse("limit", 100)?.clamp(1, 200);
            let (mut items, total) = if path == "/v1/tracks" {
                library.tracks_page(offset, limit)
            } else {
                library.playlists_page(offset, limit)
            }
            .map_err(catalog_error)?;
            if path == "/v1/tracks" {
                items = items.iter().map(track_result).collect();
            }
            Ok((
                200,
                json!({"items": items, "total": total, "offset": offset, "limit": limit}),
            ))
        }
        ("POST", "/v1/playlists") => {
            let changes = playlist_changes(body(request)?)?;
            if !changes.contains_key("name") {
                return Err(bad("A playlist name is required."));
            }
            Ok((201, dispatch("createPlaylist", Value::Object(changes))?))
        }
        (method @ ("GET" | "PATCH"), path) => {
            if let Some(id) = id_from_path(path, "/v1/tracks/") {
                if method == "GET" {
                    let current =
                        library
                            .dispatch("getTrack", &json!({"id": id}))
                            .map_err(|error| {
                                if error.to_string() == "Track no longer exists." {
                                    HttpError(404, error.to_string())
                                } else {
                                    catalog_error(error)
                                }
                            })?;
                    return Ok((200, track_result(&current)));
                }
                let changes = track_changes(body(request)?)?;
                let updated = library
                    .dispatch("updateTrack", &json!({"id": id, "changes": changes}))
                    .map_err(|error| {
                        if error.to_string() == "Track no longer exists." {
                            HttpError(404, error.to_string())
                        } else {
                            catalog_error(error)
                        }
                    })?;
                return Ok((200, track_result(&updated)));
            }
            if let Some(id) = id_from_path(path, "/v1/playlists/") {
                let current = library
                    .playlist_by_id(id)
                    .map_err(catalog_error)?
                    .ok_or_else(|| HttpError(404, "Playlist no longer exists.".into()))?;
                if method == "GET" {
                    return Ok((200, current));
                }
                if current["isFolder"] == true
                    || current["smartRules"]
                        .as_array()
                        .is_some_and(|rules| !rules.is_empty())
                {
                    return Err(bad("This endpoint edits regular playlists."));
                }
                let mut changes = playlist_changes(body(request)?)?;
                changes.insert("id".into(), json!(id));
                return Ok((
                    200,
                    dispatch("updateRegularPlaylist", Value::Object(changes))?,
                ));
            }
            Err(HttpError(404, "Unknown API endpoint.".into()))
        }
        _ => Err(HttpError(404, "Unknown API endpoint.".into())),
    }
}

fn body(request: &Request) -> HttpResult<&Map<String, Value>> {
    request
        .body
        .as_ref()
        .ok_or_else(|| bad("Use a JSON object."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn replaces_exposed_or_linked_api_credentials() -> Result<()> {
        let root = tempfile::tempdir()?;
        let credentials = root.path().join("credentials");
        let exposed = "A".repeat(43);
        // With the access that its folder gives.
        fs::write(&credentials, &exposed)?;
        let token = read_or_create_token(&credentials)?;
        assert_ne!(token, exposed);
        assert_eq!(read_or_create_token(&credentials)?, token);

        let linked = root.path().join("other-file");
        fs::hard_link(&credentials, &linked)?;
        let new_token = read_or_create_token(&credentials)?;
        assert_ne!(new_token, token);
        assert_eq!(fs::read_to_string(&linked)?, token);
        assert_eq!(read_or_create_token(&credentials)?, new_token);

        // Links need a right that not every user has.
        let target = root.path().join("target");
        fs::rename(&credentials, &target)?;
        if std::os::windows::fs::symlink_file(&target, &credentials).is_ok() {
            assert_ne!(read_or_create_token(&credentials)?, new_token);
            assert_eq!(fs::read_to_string(&target)?, new_token);
            assert!(is_private_token_file(&fs::symlink_metadata(&credentials)?));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replaces_exposed_or_symlinked_api_credentials() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = tempfile::tempdir()?;
        let credentials = root.path().join("credentials");
        let exposed = "A".repeat(43);
        fs::write(&credentials, &exposed)?;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o644))?;
        let token = read_or_create_token(&credentials)?;
        assert_ne!(token, exposed);
        assert_eq!(read_or_create_token(&credentials)?, token);

        let symlink_target = root.path().join("other-file");
        fs::rename(&credentials, &symlink_target)?;
        symlink(&symlink_target, &credentials)?;
        let new_token = read_or_create_token(&credentials)?;
        assert_ne!(new_token, token);
        assert_eq!(fs::read_to_string(&symlink_target)?, token);
        assert!(is_private_token_file(&fs::symlink_metadata(&credentials)?));
        Ok(())
    }

    fn fetch(
        address: &str,
        method: &str,
        path: &str,
        supplied: &str,
        details: &str,
        body: Option<Value>,
    ) -> Result<(u16, Value)> {
        let addr: std::net::SocketAddr = address.parse()?;
        let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        write!(
            socket,
            "{method} /v1{path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {supplied}\r\n{details}"
        )?;
        if let Some(body) = body {
            let body = body.to_string();
            write!(
                socket,
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
        } else {
            write!(socket, "\r\n")?;
        }
        let mut response = String::new();
        socket.read_to_string(&mut response)?;
        let (head, body) = response
            .split_once("\r\n\r\n")
            .context("Missing response delimiter")?;
        let status = head
            .split_whitespace()
            .nth(1)
            .context("Missing status")?
            .parse()?;
        Ok((status, serde_json::from_str(body)?))
    }

    #[test]
    fn authenticates_and_limits_catalog_edits_over_loopback() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Arc::new(Library::open(&root.path().join("catalog.sqlite"))?);
        library.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": root.path().join("Audio.wav"), "title":"Audio"}]}),
        )?;
        let api = LocalApi::new(Arc::clone(&library))?;
        assert_eq!(
            api.dispatch("localApiStatus", &json!({}))?["running"],
            false
        );
        assert!(api.dispatch("localApiToken", &json!({})).is_err());
        let config = api.dispatch("localApiConfigure", &json!({"enabled":true,"port":0}))?;
        assert_eq!(config["running"], true);
        let address = config["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("http://")
            .trim_end_matches("/v1");
        let credentials = api.dispatch("localApiToken", &json!({}))?;
        let token = credentials["token"].as_str().unwrap();
        assert_eq!(fetch(address, "GET", "/library", "", "", None)?.0, 401);
        assert_eq!(
            fetch(
                address,
                "GET",
                "/library",
                token,
                "Origin: https://example.test\r\n",
                None
            )?
            .0,
            403
        );
        assert_eq!(
            fetch(address, "GET", "/library", token, "", None)?.1,
            json!({"tracks":1,"playlists":0})
        );
        let tracks = fetch(address, "GET", "/tracks?limit=1", token, "", None)?.1;
        assert!(tracks["items"][0].get("path").is_none());
        assert_eq!(
            fetch(
                address,
                "GET",
                "/tracks?offset=9223372036854775807&limit=1",
                token,
                "",
                None
            )?
            .1,
            json!({"items":[],"total":1,"offset":i64::MAX,"limit":1})
        );
        let id = tracks["items"][0]["id"].as_str().unwrap();
        assert_eq!(
            fetch(
                address,
                "PATCH",
                &format!("/tracks/{id}"),
                token,
                "",
                Some(json!({"path":"/private"}))
            )?
            .0,
            400
        );
        let (status, track) = fetch(
            address,
            "PATCH",
            &format!("/tracks/{id}"),
            token,
            "",
            Some(json!({"bpm":125,"genre":"House"})),
        )?;
        assert_eq!(status, 200);
        assert_eq!(track["genre"], "House");
        let (status, playlist) = fetch(
            address,
            "POST",
            "/playlists",
            token,
            "",
            Some(json!({"name":"Friday","trackIds":[id]})),
        )?;
        assert_eq!(status, 201);
        let playlist_id = playlist["id"].as_str().unwrap();
        assert_eq!(
            fetch(address, "GET", "/playlists?limit=1", token, "", None)?.1,
            json!({"items":[playlist],"total":1,"offset":0,"limit":1})
        );
        assert_eq!(
            fetch(
                address,
                "GET",
                &format!("/playlists/{playlist_id}"),
                token,
                "",
                None
            )?
            .1,
            playlist
        );
        drop(api);
        let restarted = LocalApi::new(library)?;
        assert_eq!(
            restarted.dispatch("localApiToken", &json!({}))?,
            credentials
        );
        assert_eq!(
            restarted.dispatch("localApiConfigure", &json!({"enabled":false}))?["running"],
            false
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                root.path()
                    .join(".openlib-api-token")
                    .metadata()?
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        #[cfg(windows)]
        assert!(crate::platform::only_ours(&root.path().join(".openlib-api-token"))?);
        Ok(())
    }
}
