//! A loopback HTTP server that streams project media to the app's webview.
//!
//! Webviews play `<video>` and `<audio>` most reliably over plain HTTP with
//! byte-range support. Custom URL schemes buffer whole responses on some
//! platforms, which leaves the player blank for large videos. Each registered
//! file gets an unguessable URL, and the server only listens on 127.0.0.1.

use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    fs::File,
    hash::{BuildHasher, Hasher, RandomState},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, UNIX_EPOCH},
};

const MAX_HEAD_BYTES: usize = 16 * 1024;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const COPY_BUFFER: usize = 256 * 1024;

#[derive(Clone)]
pub struct MediaServer {
    inner: Arc<Inner>,
}

struct Inner {
    port: u16,
    files: Mutex<Files>,
    secret: RandomState,
    counter: AtomicU64,
}

#[derive(Default)]
struct Files {
    by_id: HashMap<String, PathBuf>,
    by_path: HashMap<PathBuf, String>,
}

impl MediaServer {
    /// Binds a random loopback port and serves requests on background threads.
    pub fn start() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).context("Start the media server")?;
        let server = Self {
            inner: Arc::new(Inner {
                port: listener.local_addr()?.port(),
                files: Mutex::default(),
                secret: RandomState::new(),
                counter: AtomicU64::new(0),
            }),
        };
        let handle = server.clone();
        thread::Builder::new()
            .name("media-server".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let handle = handle.clone();
                    let _ = thread::Builder::new()
                        .name("media-connection".into())
                        .spawn(move || handle.serve(stream));
                }
            })?;
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// Returns a URL that streams `path`, or `None` when the file is missing.
    /// The query changes whenever the file does, so players reload new renders.
    pub fn url(&self, path: &Path) -> Option<String> {
        let metadata = path.metadata().ok().filter(|metadata| metadata.is_file())?;
        let version = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_millis());
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .filter(|value| value.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            .unwrap_or("bin")
            .to_ascii_lowercase();
        let id = {
            let mut files = self.inner.files.lock().unwrap_or_else(|error| error.into_inner());
            match files.by_path.get(path) {
                Some(id) => id.clone(),
                None => {
                    let id = self.token();
                    files.by_id.insert(id.clone(), path.to_owned());
                    files.by_path.insert(path.to_owned(), id.clone());
                    id
                }
            }
        };
        Some(format!(
            "http://127.0.0.1:{}/media/{id}.{extension}?v={version}-{}",
            self.inner.port,
            metadata.len()
        ))
    }

    /// 128 bits from SipHash keyed with a per-process random key.
    fn token(&self) -> String {
        let mut token = String::with_capacity(32);
        for _ in 0..2 {
            let mut hasher = self.inner.secret.build_hasher();
            hasher.write_u64(self.inner.counter.fetch_add(1, Ordering::Relaxed));
            hasher.write_u32(std::process::id());
            token.push_str(&format!("{:016x}", hasher.finish()));
        }
        token
    }

    fn lookup(&self, target: &str) -> Option<PathBuf> {
        let path = target.split(['?', '#']).next()?;
        let name = path.strip_prefix("/media/")?;
        let id = name.split('.').next()?;
        let files = self.inner.files.lock().unwrap_or_else(|error| error.into_inner());
        files.by_id.get(id).cloned()
    }

    fn serve(&self, stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(IDLE_TIMEOUT));
        let _ = stream.set_nodelay(true);
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut writer = io::BufWriter::with_capacity(COPY_BUFFER, writer);
        while let Ok(Some(request)) = Request::read(&mut reader) {
            let keep_alive = request.keep_alive;
            if self.respond(&request, &mut writer).is_err() || !keep_alive {
                break;
            }
        }
        let _ = writer.flush();
        let _ = reader.get_ref().shutdown(Shutdown::Both);
    }

    fn respond(&self, request: &Request, out: &mut impl Write) -> io::Result<()> {
        let head_only = request.method == "HEAD";
        if !head_only && request.method != "GET" {
            return simple(out, "405 Method Not Allowed", request.keep_alive);
        }
        let Some(path) = self.lookup(&request.target) else {
            return simple(out, "404 Not Found", request.keep_alive);
        };
        let Ok(mut file) = File::open(&path) else {
            return simple(out, "404 Not Found", request.keep_alive);
        };
        let length = file.metadata()?.len();
        let range = match request.range.as_deref().map(|value| parse_range(value, length)) {
            None => None,
            Some(Some(range)) => Some(range),
            Some(None) => {
                return write!(
                    out,
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{length}\r\nContent-Length: 0\r\n{}\r\n",
                    connection(request.keep_alive)
                )
                .and_then(|()| out.flush());
            }
        };
        let (start, end) = range.unwrap_or((0, length.saturating_sub(1)));
        let size = if length == 0 { 0 } else { end - start + 1 };
        let status = if range.is_some() {
            "206 Partial Content"
        } else {
            "200 OK"
        };
        write!(
            out,
            "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {size}\r\nAccept-Ranges: bytes\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\n",
            content_type(&path)
        )?;
        if range.is_some() {
            write!(out, "Content-Range: bytes {start}-{end}/{length}\r\n")?;
        }
        write!(out, "{}\r\n", connection(request.keep_alive))?;
        if !head_only && size > 0 {
            file.seek(SeekFrom::Start(start))?;
            let copied = io::copy(&mut file.take(size), out)?;
            if copied != size {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "media file shrank while streaming",
                ));
            }
        }
        out.flush()
    }
}

struct Request {
    method: String,
    target: String,
    range: Option<String>,
    keep_alive: bool,
}

impl Request {
    fn read(reader: &mut impl BufRead) -> io::Result<Option<Self>> {
        let mut head = Vec::new();
        loop {
            let before = head.len();
            let read = reader
                .by_ref()
                .take((MAX_HEAD_BYTES - head.len()) as u64)
                .read_until(b'\n', &mut head)?;
            if read == 0 {
                return if head.is_empty() {
                    Ok(None)
                } else {
                    Err(io::ErrorKind::UnexpectedEof.into())
                };
            }
            if head.len() >= MAX_HEAD_BYTES {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let line = &head[before..];
            if line == b"\r\n" || line == b"\n" {
                if before == 0 {
                    // Ignore blank lines before a request line.
                    head.clear();
                    continue;
                }
                break;
            }
        }
        let head = String::from_utf8_lossy(&head);
        let mut lines = head.lines();
        let mut parts = lines.next().unwrap_or_default().split_whitespace();
        let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let mut range = None;
        let mut keep_alive = version.eq_ignore_ascii_case("HTTP/1.1");
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if name.trim().eq_ignore_ascii_case("range") {
                range = Some(value.to_owned());
            } else if name.trim().eq_ignore_ascii_case("connection") {
                if value.eq_ignore_ascii_case("close") {
                    keep_alive = false;
                } else if value.eq_ignore_ascii_case("keep-alive") {
                    keep_alive = true;
                }
            }
        }
        Ok(Some(Self {
            method: method.to_ascii_uppercase(),
            target: target.to_owned(),
            range,
            keep_alive,
        }))
    }
}

/// Parses the first range of a `bytes=` header as inclusive offsets.
/// Returns `None` when the range cannot be satisfied.
fn parse_range(value: &str, length: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (first, last) = spec.split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    if length == 0 {
        return None;
    }
    let (start, end) = if first.is_empty() {
        let suffix: u64 = last.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        (length.saturating_sub(suffix), length - 1)
    } else {
        let start: u64 = first.parse().ok()?;
        let end = if last.is_empty() {
            length - 1
        } else {
            last.parse::<u64>().ok()?.min(length - 1)
        };
        (start, end)
    };
    (start <= end && start < length).then_some((start, end))
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "oga") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

fn connection(keep_alive: bool) -> &'static str {
    if keep_alive {
        "Connection: keep-alive\r\n"
    } else {
        "Connection: close\r\n"
    }
}

fn simple(out: &mut impl Write, status: &str, keep_alive: bool) -> io::Result<()> {
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Length: 0\r\n{}\r\n",
        connection(keep_alive)
    )?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetch(url: &str, headers: &str) -> (String, Vec<u8>) {
        let address = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/'))
            .map(|(host, path)| (host.to_owned(), format!("/{path}")))
            .unwrap();
        let mut stream = TcpStream::connect(&address.0).unwrap();
        write!(
            stream,
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{headers}\r\n",
            address.1, address.0
        )
        .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8_lossy(&response[..split]).into_owned(),
            response[split + 4..].to_vec(),
        )
    }

    #[test]
    fn parses_ranges() {
        assert_eq!(parse_range("bytes=0-1", 10), Some((0, 1)));
        assert_eq!(parse_range("bytes=4-", 10), Some((4, 9)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=2-99", 10), Some((2, 9)));
        assert_eq!(parse_range("bytes=10-", 10), None);
        assert_eq!(parse_range("bytes=5-2", 10), None);
        assert_eq!(parse_range("items=0-1", 10), None);
    }

    #[test]
    fn streams_whole_files_and_ranges() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("clip.mp4");
        let data: Vec<u8> = (0..300_000u32).map(|value| value as u8).collect();
        std::fs::write(&path, &data)?;
        let server = MediaServer::start()?;
        let url = server.url(&path).unwrap();
        assert_eq!(server.url(&path).unwrap(), url, "URLs are stable per file");

        let (head, body) = fetch(&url, "");
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(head.contains("Content-Type: video/mp4"));
        assert_eq!(body, data);

        let (head, body) = fetch(&url, "Range: bytes=100-199\r\n");
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(head.contains("Content-Range: bytes 100-199/300000"));
        assert_eq!(body, &data[100..200]);

        let (head, body) = fetch(&url, "Range: bytes=299990-\r\n");
        assert!(head.contains("Content-Range: bytes 299990-299999/300000"));
        assert_eq!(body, &data[299_990..]);

        let (head, _) = fetch(&url, "Range: bytes=400000-\r\n");
        assert!(head.starts_with("HTTP/1.1 416"), "{head}");

        let missing = url.replace("/media/", "/media/0");
        assert!(fetch(&missing, "").0.starts_with("HTTP/1.1 404"));
        Ok(())
    }

    #[test]
    fn serves_several_requests_on_one_connection() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("voice.wav");
        std::fs::write(&path, b"0123456789")?;
        let server = MediaServer::start()?;
        let url = server.url(&path).unwrap();
        let target = url.split_once("127.0.0.1").unwrap().1;
        let (port, target) = target.trim_start_matches(':').split_once('/').unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port.parse::<u16>()?))?;
        write!(
            stream,
            "GET /{target} HTTP/1.1\r\nRange: bytes=0-1\r\n\r\nGET /{target} HTTP/1.1\r\nRange: bytes=8-\r\nConnection: close\r\n\r\n"
        )?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        assert_eq!(response.matches("206 Partial Content").count(), 2, "{response}");
        assert!(response.contains("Content-Type: audio/wav"));
        assert!(response.contains("\r\n\r\n01HTTP/1.1"));
        assert!(response.ends_with("\r\n\r\n89"));
        Ok(())
    }
}
