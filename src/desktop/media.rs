use std::{
    fs::File,
    io::{self, Cursor, Read, Seek, SeekFrom},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender, TrySendError},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use openlib::Backend;
use tiny_http::{Header, Method, Request, Response};
use uuid::Uuid;

const NEUTRAL_COVER: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96" fill="none">
  <rect width="96" height="96" fill="#0f1726"/>
  <circle cx="48" cy="48" r="28" stroke="#26354f" stroke-width="2"/>
  <circle cx="48" cy="48" r="17" stroke="#1e2b42" stroke-width="1.5"/>
  <circle cx="48" cy="48" r="6.5" fill="#182338" stroke="#364a6e" stroke-width="1.5"/>
  <circle cx="48" cy="48" r="2" fill="#526585"/>
</svg>"##;

pub struct Server {
    address: String,
    token: String,
    stop: Arc<AtomicBool>,
}

type CoverJob = (Request, String);

impl Server {
    pub fn start(backend: Backend) -> Result<Self> {
        let server = Arc::new(
            tiny_http::Server::http("127.0.0.1:0")
                .map_err(anyhow::Error::from_boxed)
                .context("Could not bind the audio player")?,
        );
        let running = Self {
            address: server.server_addr().to_string(),
            token: Uuid::new_v4().simple().to_string(),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let (cover_jobs, pending_covers) = mpsc::sync_channel::<CoverJob>(32);
        let pending_covers = Arc::new(Mutex::new(pending_covers));
        for index in 0..2 {
            let pending = Arc::clone(&pending_covers);
            let stop = Arc::clone(&running.stop);
            let backend = backend.clone();
            thread::Builder::new()
                .name(format!("openlib-covers-{index}"))
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let job = pending
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_millis(250));
                        match job {
                            Ok((request, id)) => {
                                let _ = request.respond(cover(&backend, &id));
                            }
                            Err(RecvTimeoutError::Timeout) => (),
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })?;
        }
        // Several readers let WebKit seek while a previous range is still closing.
        for index in 0..4 {
            let server = Arc::clone(&server);
            let stop = Arc::clone(&running.stop);
            let backend = backend.clone();
            let address = running.address.clone();
            let prefix = format!("/{}/", running.token);
            let cover_jobs = cover_jobs.clone();
            thread::Builder::new()
                .name(format!("openlib-media-{index}"))
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match server.recv_timeout(Duration::from_millis(250)) {
                            Ok(Some(request)) => {
                                serve(request, &backend, &address, &prefix, &cover_jobs)
                            }
                            Ok(None) => (),
                            Err(error) => {
                                eprintln!("OpenLib media server stopped: {error}");
                                break;
                            }
                        }
                    }
                })?;
        }
        Ok(running)
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn base_url(&self) -> String {
        format!("{}/{}", self.origin(), self.token)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn serve(
    request: Request,
    backend: &Backend,
    address: &str,
    prefix: &str,
    cover_jobs: &SyncSender<CoverJob>,
) {
    let response = if !matches!(request.method(), Method::Get | Method::Head) {
        empty(405)
    } else if request_header(&request, "Host") != Some(address) {
        empty(404)
    } else {
        let path = request.url().split('?').next().unwrap_or_default();
        match route(path, prefix) {
            Some(("track", id)) => {
                track(backend, id, request_header(&request, "Range")).unwrap_or_else(|| empty(404))
            }
            Some(("cover", id)) => {
                let id = id.to_owned();
                if let Err(error) = cover_jobs.try_send((request, id)) {
                    let (TrySendError::Full((request, _))
                    | TrySendError::Disconnected((request, _))) = error;
                    let _ = request.respond(empty(503));
                }
                return;
            }
            _ => empty(404),
        }
    };
    // The client can abandon a response when the deck switches tracks or seeks.
    let _ = request.respond(response);
}

fn request_header<'a>(request: &'a Request, field: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(field))
        .map(|header| header.value.as_str())
}

fn route<'a>(path: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    let (kind, id) = path.strip_prefix(prefix)?.split_once('/')?;
    if !(1..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some((kind, id))
}

type MediaResponse = Response<Box<dyn Read + Send>>;

fn track(backend: &Backend, id: &str, range: Option<&str>) -> Option<MediaResponse> {
    let path = backend.track_path(id).ok()?;
    if !path.is_absolute() {
        return None;
    }
    let content_type = media_type(&path)?;
    let mut file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let size = metadata.len();
    let headers = [
        header("Content-Type", content_type),
        header("Accept-Ranges", "bytes"),
        header("Cache-Control", "no-store"),
    ];
    let Some(range) = range else {
        return Some(response(
            200,
            headers.to_vec(),
            file.take(size),
            usize::try_from(size).ok()?,
        ));
    };
    let Some((start, end)) = parse_range(range, size) else {
        return Some(
            empty(416)
                .with_header(header("Accept-Ranges", "bytes"))
                .with_header(header("Content-Range", format!("bytes */{size}"))),
        );
    };
    file.seek(SeekFrom::Start(start)).ok()?;
    let count = end - start + 1;
    let partial = response(
        206,
        headers.to_vec(),
        file.take(count),
        usize::try_from(count).ok()?,
    )
    .with_header(header(
        "Content-Range",
        format!("bytes {start}-{end}/{size}"),
    ));
    Some(partial)
}

fn cover(backend: &Backend, id: &str) -> MediaResponse {
    if let Some((content_type, data)) = backend.track_cover_thumbnail(id) {
        let length = data.len();
        return response(
            200,
            vec![
                header("Content-Type", content_type),
                header("Cache-Control", "private, max-age=300"),
            ],
            Cursor::new(data),
            length,
        );
    }
    response(
        200,
        vec![
            header("Content-Type", "image/svg+xml"),
            header("Cache-Control", "private, max-age=30"),
        ],
        Cursor::new(NEUTRAL_COVER),
        NEUTRAL_COVER.len(),
    )
}

fn response(
    status: u16,
    mut headers: Vec<Header>,
    data: impl Read + Send + 'static,
    length: usize,
) -> MediaResponse {
    headers.push(header("X-Content-Type-Options", "nosniff"));
    let data: Box<dyn Read + Send> = Box::new(data);
    Response::new(status.into(), headers, data, Some(length), None)
        .with_chunked_threshold(usize::MAX)
}

fn empty(status: u16) -> MediaResponse {
    response(status, Vec::new(), io::empty(), 0)
}

fn header(name: &str, value: impl AsRef<str>) -> Header {
    Header::from_bytes(name, value.as_ref()).expect("valid media header")
}

fn parse_range(range: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let last_byte = size.checked_sub(1)?;
    if start.is_empty() {
        let tail = byte_number(end)?;
        return (tail > 0).then(|| (size.saturating_sub(tail), last_byte));
    }
    let start = byte_number(start)?;
    let end = if end.is_empty() {
        last_byte
    } else {
        byte_number(end)?.min(last_byte)
    };
    (start <= end).then_some((start, end))
}

fn byte_number(value: &str) -> Option<u64> {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
}

fn media_type(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "mp3" => "audio/mpeg",
            "wav" | "wave" => "audio/wav",
            "flac" => "audio/flac",
            "ogg" | "opus" => "audio/ogg",
            "mp4" | "m4a" => "audio/mp4",
            "aac" => "audio/aac",
            "aif" | "aiff" => "audio/aiff",
            "webm" => "audio/webm",
            _ => return None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{parse_range, route};

    #[test]
    fn supports_open_ended_clamped_and_suffix_ranges() {
        assert_eq!(parse_range("bytes=3-", 10), Some((3, 9)));
        assert_eq!(parse_range("bytes=3-40", 10), Some((3, 9)));
        assert_eq!(parse_range("bytes=-2", 10), Some((8, 9)));
        assert_eq!(parse_range("bytes=-20", 10), Some((0, 9)));
    }

    #[test]
    fn rejects_malformed_or_unsatisfiable_ranges() {
        for range in [
            "bytes=-0",
            "bytes=-",
            "bytes=10-",
            "bytes=3-2",
            "bytes=1-2,3-4",
            "bytes=+1-",
        ] {
            assert_eq!(parse_range(range, 10), None, "{range}");
        }
        assert_eq!(parse_range("bytes=0-0", 0), None);
    }

    #[test]
    fn media_routes_require_the_token_and_a_catalog_identifier() {
        assert_eq!(route("/token/track/x_1", "/token/"), Some(("track", "x_1")));
        assert_eq!(route("/other/track/x_1", "/token/"), None);
        assert_eq!(route("/token/track/../x_1", "/token/"), None);
    }
}
