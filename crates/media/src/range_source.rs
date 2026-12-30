//! Progressive HTTP range reader — the Discover "Listen" playback source.
//!
//! Implements `Read + Seek` (+ symphonia's `MediaSource`) over ranged HTTPS
//! GETs so the F-01 streaming decoder can start playing WHILE the bytes
//! arrive over the network, instead of download-first. Sequential decode
//! triggers ~1 request per 256 KB; a seek moves the cursor and the next
//! read issues a fresh ranged request from the new offset.
//!
//! Security posture mirrors the catalog download path (src-tauri
//! `catalog.rs`): HTTPS-only, the same archive.org + datanode host
//! allowlist, redirect validation, bounded size, bounded timeouts. The
//! allowlist is reimplemented here (not imported) because src-tauri
//! depends on op-media — the reverse edge would be a dependency cycle.
//! `archive_origin` below is a byte-for-byte parity of catalog's helper;
//! the parity tests pin both against the same refused shapes.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::{redirect, StatusCode, Url};

use crate::{MediaError, Result};

/// Read-ahead window: one ranged GET refills this much. Sized so a
/// sequential decode issues a request roughly every 256 KB — few enough
/// for keep-alive latency, small enough that cancellation stays prompt.
const READ_AHEAD: u64 = 256 * 1024;

/// Same cap as catalog downloads (`catalog.rs` MAX_AUDIO).
const MAX_REMOTE_BYTES: u64 = 100 * 1024 * 1024;

/// Per-request bound (connect is separately capped at 8 s). A wedged
/// connection fails here instead of stalling the decode thread forever.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// A remote stream that keeps failing refills ends the decode quickly via
/// an EOF-class error instead of riding the decoder's 64-retry streak
/// (which with real network timeouts would take minutes to surface).
const MAX_CONSECUTIVE_REFILL_FAILURES: u32 = 8;

/// Stable wording the caller matches on to trigger the download-first
/// fallback when the host ignores Range requests.
pub const RANGE_UNSUPPORTED_MSG: &str =
    "remote source does not support range requests; download-first fallback required";

/// Progressive ranged reader over one HTTPS audio URL.
pub struct HttpRangeReader {
    client: Client,
    url: String,
    /// Authoritative total size from the probe's Content-Range.
    len: u64,
    pos: u64,
    /// Currently buffered window: bytes [buf_start, buf_start + buf.len()).
    buf: Vec<u8>,
    buf_start: u64,
    cancel: Arc<AtomicBool>,
    test_origins: bool,
    failed_refills: u32,
}

impl std::fmt::Debug for HttpRangeReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The client is opaque; only observability-relevant fields print.
        f.debug_struct("HttpRangeReader")
            .field("url", &self.url)
            .field("len", &self.len)
            .field("pos", &self.pos)
            .finish()
    }
}

impl HttpRangeReader {
    /// Open a remote source: validate the origin, probe with a ranged GET
    /// of the first 256 KB (which also warms the initial buffer), and
    /// refuse hosts that do not answer 206. Errors carry stable wording
    /// (`RANGE_UNSUPPORTED_MSG`) so the caller can fall back to
    /// download-first playback.
    pub fn open(url: &str, cancel: Arc<AtomicBool>) -> Result<HttpRangeReader> {
        Self::open_inner(url, cancel, false)
    }

    /// Hard policy gate: non-archive origins are refused before any
    /// connection is attempted.
    pub(crate) fn open_inner(
        url: &str,
        cancel: Arc<AtomicBool>,
        test_origins: bool,
    ) -> Result<HttpRangeReader> {
        let parsed = Url::parse(url)
            .map_err(|_| MediaError::Decode("remote source URL is invalid".into()))?;
        if !origin_allowed(&parsed, test_origins) {
            return Err(MediaError::Decode(
                "remote source origin is not allowed".into(),
            ));
        }
        let client = build_client(test_origins).map_err(|_| {
            MediaError::Decode("could not initialize the streaming connection".into())
        })?;
        let range = format!("bytes=0-{}", READ_AHEAD - 1);
        let resp = client
            .get(parsed.clone())
            .header(RANGE, range)
            .timeout(FETCH_TIMEOUT)
            .send()
            .map_err(|e| MediaError::Decode(format!("remote source unavailable: {e}")))?;
        if !origin_allowed(resp.url(), test_origins) {
            return Err(MediaError::Decode(
                "remote source redirected to a forbidden origin".into(),
            ));
        }
        let status = resp.status();
        if status == StatusCode::OK {
            // The host ignored the Range header: byte-0 seeks would cost a
            // full re-download each time, so refuse clearly instead.
            return Err(MediaError::Decode(RANGE_UNSUPPORTED_MSG.into()));
        }
        if status.is_redirection() {
            return Err(MediaError::Decode(
                "remote source redirect was refused (forbidden origin)".into(),
            ));
        }
        if status != StatusCode::PARTIAL_CONTENT {
            return Err(MediaError::Decode(format!(
                "remote source request failed (HTTP {})",
                status.as_u16()
            )));
        }
        let (start, total) = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range)
            .ok_or_else(|| {
                MediaError::Decode("remote source omitted Content-Range on a 206 response".into())
            })?;
        if start != 0 {
            return Err(MediaError::Decode(
                "remote source answered the first range at the wrong offset".into(),
            ));
        }
        if total == 0 {
            return Err(MediaError::Decode("remote file is empty".into()));
        }
        if total > MAX_REMOTE_BYTES {
            return Err(MediaError::Decode(
                "remote file exceeds the 100 MB size limit".into(),
            ));
        }
        let expected = READ_AHEAD.min(total) as usize;
        let body = read_exact_bounded(resp, expected)
            .map_err(|e| MediaError::Decode(format!("remote source read failed: {e}")))?;
        Ok(HttpRangeReader {
            client,
            url: parsed.as_str().to_string(),
            len: total,
            pos: 0,
            buf: body,
            buf_start: 0,
            cancel,
            test_origins,
            failed_refills: 0,
        })
    }

    /// Signal cancellation: the next refill (not the buffered window)
    /// fails with an Interrupted error, and in-flight requests are bounded
    /// by the fetch timeout. Dropping the source is the primary teardown.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Fetch `want` bytes at `start` with one ranged GET and verify the
    /// response is complete, on-origin, and 206. All failures surface as
    /// io::Error so the decoder's existing I/O semantics (transient retry
    /// under the F-02 streak, EOF-class = keep what we decoded) apply
    /// unchanged to a network source.
    fn fetch_chunk(&mut self, start: u64, want: u64) -> std::io::Result<Vec<u8>> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "remote stream cancelled",
            ));
        }
        let end = (start + want - 1).min(self.len - 1);
        let expected = (end - start + 1) as usize;
        let range = format!("bytes={start}-{end}");
        let resp = self
            .client
            .get(self.url.as_str())
            .header(RANGE, range)
            .timeout(FETCH_TIMEOUT)
            .send()
            .map_err(|e| std::io::Error::other(format!("remote fetch failed: {e}")))?;
        if !origin_allowed(resp.url(), self.test_origins) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "remote source redirected to a forbidden origin",
            ));
        }
        if resp.status() != StatusCode::PARTIAL_CONTENT {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "remote source returned HTTP {} for a ranged read",
                    resp.status().as_u16()
                ),
            ));
        }
        let (range_start, _) = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "remote source omitted Content-Range on a 206 response",
                )
            })?;
        if range_start != start {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "remote source served the wrong range offset",
            ));
        }
        read_exact_bounded(resp, expected).inspect_err(|_| {
            self.failed_refills += 1;
        })
    }

    /// Refill the buffer at the current position.
    fn refill(&mut self) -> std::io::Result<()> {
        if self.failed_refills >= MAX_CONSECUTIVE_REFILL_FAILURES {
            // EOF-class: the decoder ends the stream cleanly (keep what we
            // decoded) instead of spinning the retry streak on a dead host.
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "remote source stopped responding",
            ));
        }
        match self.fetch_chunk(self.pos, READ_AHEAD) {
            Ok(bytes) => {
                self.failed_refills = 0;
                self.buf_start = self.pos;
                self.buf = bytes;
                Ok(())
            }
            Err(e) => {
                self.failed_refills += 1;
                Err(e)
            }
        }
    }
}

impl Read for HttpRangeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let in_window =
            self.pos >= self.buf_start && self.pos < self.buf_start + self.buf.len() as u64;
        if !in_window {
            self.refill()?;
        }
        let offset = (self.pos - self.buf_start) as usize;
        let n = (self.buf.len() - offset).min(out.len());
        out[..n].copy_from_slice(&self.buf[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpRangeReader {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let target: i128 = match pos {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if target < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "negative seek offset",
            ));
        }
        let target = (target as u64).min(self.len);
        // A seek landing inside the buffered window keeps the buffer (the
        // probe's read-then-rewind pattern must not re-fetch byte 0).
        let in_window = target >= self.buf_start && target < self.buf_start + self.buf.len() as u64;
        if !in_window {
            self.buf.clear();
        }
        self.pos = target;
        Ok(self.pos)
    }
}

impl symphonia::core::io::MediaSource for HttpRangeReader {
    fn is_seekable(&self) -> bool {
        // Ranged requests make every offset reachable; the probe's
        // trailing-metadata reads rely on this.
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

/// Read exactly `expected` bytes (the server's declared window), refusing
/// both truncation and an over-long body: `take(expected + 1)` bounds the
/// transfer and the length check catches a short or greedy response.
fn read_exact_bounded(
    resp: reqwest::blocking::Response,
    expected: usize,
) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::with_capacity(expected);
    let mut limited = resp.take(expected as u64 + 1);
    limited.read_to_end(&mut body)?;
    if body.len() != expected {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "remote source closed the connection early",
        ));
    }
    Ok(body)
}

/// Parse "bytes start-end/total" from a Content-Range header.
fn parse_content_range(value: &str) -> Option<(u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    if total == "*" {
        return None; // unknown total: seeking and the size cap need it
    }
    let total = total.parse().ok()?;
    let start = range.split('-').next()?.parse().ok()?;
    Some((start, total))
}

/// The catalog download allowlist (src-tauri `catalog.rs::archive_origin`),
/// reimplemented verbatim — see the module docs for why it cannot be
/// imported. Any divergence must be treated as a security-relevant bug.
fn archive_origin(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if host == "archive.org" {
        return true;
    }
    // Download/stream URLs redirect from archive.org to a numbered
    // datanode: a fixed ia/dn prefix, all digits, a fixed regional suffix —
    // and nothing else (lookalike hosts, other TLDs, ports, credentials
    // are refused above and by the digit check below).
    let Some((prefix, suffix)) = host.split_once('.') else {
        return false;
    };
    if prefix.len() < 3 {
        return false;
    }
    let (node, digits) = prefix.split_at(2);
    if node != "ia" && node != "dn" {
        return false;
    }
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    matches!(suffix, "us.archive.org" | "ca.archive.org")
}

/// Origin gate including the test hook: with `test_origins`, plain-local
/// HTTP loopback origins are admitted so tests can serve fixtures from an
/// in-process server. Production callers pass false and get the archive
/// allowlist only.
fn origin_allowed(url: &Url, test_origins: bool) -> bool {
    if test_origins {
        if let Some(host) = url.host_str() {
            if host == "127.0.0.1" || host == "localhost" {
                return url.scheme() == "http" || url.scheme() == "https";
            }
        }
    }
    archive_origin(url)
}

/// One client per remote track: the redirect policy is bound to the origin
/// gate, and the pool dies with the reader instead of outliving it. The
/// redirect rule is catalog's exact one (at most one previous hop, every
/// hop on an allowed origin; the FIRST url is validated before send).
fn build_client(test_origins: bool) -> std::result::Result<Client, ()> {
    Client::builder()
        .https_only(!test_origins)
        .user_agent(concat!(
            "Waveroost/",
            env!("CARGO_PKG_VERSION"),
            " (desktop music player)"
        ))
        .connect_timeout(Duration::from_secs(8))
        .timeout(FETCH_TIMEOUT)
        .redirect(redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() <= 1 && origin_allowed(attempt.url(), test_origins) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| ())
}

// ---------------------------------------------------------------------------
// Tests: a tiny std-only HTTP server with Range support serves fixture
// bytes on loopback — no live network anywhere.
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod test_server {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// Same window the reader requests, so the server honors full ranges.
    const CHUNK: u64 = 256 * 1024;

    #[derive(Default)]
    pub struct Options {
        /// Serve 200 + full body no matter what Range asks (no-Range host).
        pub ignore_range: bool,
        /// (path, absolute Location) — answer that path with a 302.
        pub redirect: Option<(&'static str, String)>,
        /// From this range offset on, claim the full window in headers but
        /// send only half the bytes, then drop the connection.
        pub truncate_from: Option<u64>,
    }

    struct Shared {
        data: Vec<u8>,
        options: Options,
        shutdown: AtomicBool,
    }

    pub struct Server {
        addr: SocketAddr,
        shared: Arc<Shared>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Server {
        pub fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }

        pub fn start_server(data: Vec<u8>, options: Options) -> Server {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
            let addr = listener.local_addr().expect("local addr");
            let shared = Arc::new(Shared {
                data,
                options,
                shutdown: AtomicBool::new(false),
            });
            let handle = std::thread::Builder::new()
                .name("op-range-test-server".into())
                .spawn({
                    let shared = Arc::clone(&shared);
                    move || serve(listener, shared)
                })
                .expect("spawn test server");
            Server {
                addr,
                shared,
                handle: Some(handle),
            }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.shared.shutdown.store(true, Ordering::Relaxed);
            // Unblock the blocking accept with a self-connection, then join
            // so no test server thread outlives its test.
            let _ = TcpStream::connect(self.addr);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn serve(listener: TcpListener, shared: Arc<Shared>) {
        listener.set_nonblocking(false).ok();
        loop {
            if shared.shutdown.load(Ordering::Relaxed) {
                return;
            }
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if shared.shutdown.load(Ordering::Relaxed) {
                return;
            }
            // One request per connection (Connection: close keeps the
            // handler trivial); a poisoned request just closes.
            stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
            let _ = handle_conn(&mut stream, &shared);
        }
    }

    fn handle_conn(stream: &mut TcpStream, shared: &Shared) -> std::io::Result<()> {
        let head = read_head(stream)?;
        let text = String::from_utf8_lossy(&head);
        let mut lines = text.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_string();
        let range = lines
            .filter_map(|line| {
                let (key, value) = line.split_once(':')?;
                if key.eq_ignore_ascii_case("range") {
                    Some(value.trim().to_string())
                } else {
                    None
                }
            })
            .next();

        if let Some((redir_path, location)) = &shared.options.redirect {
            if &path == redir_path {
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(response.as_bytes())?;
                stream.flush()?;
                return Ok(());
            }
        }

        let len = shared.data.len() as u64;
        if shared.options.ignore_range || range.is_none() {
            let response =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
            stream.write_all(response.as_bytes())?;
            stream.write_all(&shared.data)?;
            stream.flush()?;
            return Ok(());
        }

        let start = parse_range_start(range.as_deref().unwrap_or(""))?;
        let end = (start + CHUNK - 1).min(len - 1);
        let count = (end - start + 1) as usize;
        let response = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{len}\r\nContent-Length: {count}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(response.as_bytes())?;
        let body = &shared.data[start as usize..(start as usize + count)];
        if shared
            .options
            .truncate_from
            .is_some_and(|from| start >= from)
        {
            // Claim the full window, send half, drop: the reader must
            // report truncation instead of silently accepting it.
            let half = count / 2;
            stream.write_all(&body[..half])?;
            stream.flush()?;
            return Ok(());
        }
        stream.write_all(body)?;
        stream.flush()?;
        Ok(())
    }

    fn read_head(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
        let mut head = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            if head.windows(4).any(|w| w == b"\r\n\r\n") || head.len() > 16 * 1024 {
                return Ok(head);
            }
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Ok(head);
            }
            head.extend_from_slice(&chunk[..n]);
        }
    }

    fn parse_range_start(range: &str) -> std::io::Result<u64> {
        let spec = range.strip_prefix("bytes=").ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "bad range header")
        })?;
        spec.split('-')
            .next()
            .unwrap_or("")
            .parse()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad range start"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::range_source::test_server::{Options, Server};

    fn fixture_bytes() -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav"),
        )
        .expect("fixture bytes")
    }

    fn open_reader(url: &str) -> HttpRangeReader {
        HttpRangeReader::open_inner(url, Arc::new(AtomicBool::new(false)), true)
            .expect("open reader")
    }

    /// A sequential read across several refilled windows equals the served
    /// bytes exactly.
    #[test]
    fn full_read_equals_served_bytes() {
        let data = fixture_bytes();
        let server = Server::start_server(data.clone(), Options::default());
        let mut reader = open_reader(&format!("{}/tone.wav", server.base_url()));
        let mut got = Vec::new();
        reader.read_to_end(&mut got).expect("read all");
        assert_eq!(got, data);
    }

    /// A seek lands the next read at the requested absolute offset, served
    /// through a fresh ranged request.
    #[test]
    fn seek_then_read_returns_the_requested_window() {
        let data = fixture_bytes();
        let server = Server::start_server(data.clone(), Options::default());
        let mut reader = open_reader(&format!("{}/tone.wav", server.base_url()));
        reader.seek(SeekFrom::Start(100_000)).expect("seek");
        let mut window = [0u8; 1_000];
        reader.read_exact(&mut window).expect("read window");
        assert_eq!(&window, &data[100_000..101_000]);
        // Relative and end-relative seeks agree with std semantics.
        let pos = reader.seek(SeekFrom::Current(-500)).expect("seek");
        assert_eq!(pos, 100_500);
        let pos = reader.seek(SeekFrom::End(0)).expect("seek");
        assert_eq!(pos, data.len() as u64);
        assert_eq!(reader.read(&mut window).expect("read at eof"), 0);
    }

    /// A host that answers the probe with 200 (no Range support) is
    /// detected at open with the stable fallback wording.
    #[test]
    fn no_range_host_is_detected_at_open() {
        let data = fixture_bytes();
        let server = Server::start_server(
            data,
            Options {
                ignore_range: true,
                ..Options::default()
            },
        );
        let err = HttpRangeReader::open_inner(
            &format!("{}/tone.wav", server.base_url()),
            Arc::new(AtomicBool::new(false)),
            true,
        )
        .expect_err("no-range host must refuse");
        match err {
            MediaError::Decode(msg) => assert_eq!(msg, RANGE_UNSUPPORTED_MSG),
            other => panic!("expected the range-unsupported Decode error, got: {other}"),
        }
    }

    /// A redirect to a non-allowlisted host is refused — the redirect
    /// policy stops the hop and the probe surfaces the 302 as a
    /// controlled error at open.
    #[test]
    fn redirect_to_a_forbidden_host_is_refused() {
        let data = fixture_bytes();
        let server = Server::start_server(
            data,
            Options {
                redirect: Some(("/redir", "https://archive.org.evil.com/x".to_string())),
                ..Options::default()
            },
        );
        let err = HttpRangeReader::open_inner(
            &format!("{}/redir", server.base_url()),
            Arc::new(AtomicBool::new(false)),
            true,
        )
        .expect_err("forbidden redirect must refuse the open");
        match err {
            MediaError::Decode(msg) => {
                assert!(
                    msg.contains("redirect was refused"),
                    "redirect refusal wording, got: {msg}"
                );
            }
            other => panic!("expected the redirect refusal, got: {other}"),
        }
    }

    /// A response that claims a window but delivers fewer bytes is a
    /// truncation error, not silent acceptance. The payload is a large
    /// synthetic buffer so the truncated window at READ_AHEAD*4 is a real
    /// refill well inside the file (the 344 KB tone fixture would clamp
    /// the seek to EOF).
    #[test]
    fn truncated_response_is_an_error() {
        let data = vec![0xA5u8; (READ_AHEAD * 8) as usize];
        let server = Server::start_server(
            data.clone(),
            Options {
                truncate_from: Some(READ_AHEAD),
                ..Options::default()
            },
        );
        let mut reader = open_reader(&format!("{}/blob.bin", server.base_url()));
        // First window (bytes 0..READ_AHEAD) is complete; jump past it.
        reader.seek(SeekFrom::Start(READ_AHEAD)).expect("seek");
        let mut out = [0u8; 16];
        let err = reader.read(&mut out).expect_err("truncation must fail");
        // reqwest maps a dropped mid-body connection to its own class
        // ("request or response body error", ErrorKind::Other); the
        // contract under test is that truncation is NEVER silent, in
        // either reqwest's or the EOF-class wording.
        let message = err.to_string();
        assert!(
            err.kind() == std::io::ErrorKind::UnexpectedEof
                || message.contains("body error")
                || message.contains("closed the connection early"),
            "truncation must surface as an error, got: {message}"
        );
    }

    /// Cancellation takes effect at the next refill: buffered bytes still
    /// read, a seek past the window then fails with Interrupted.
    #[test]
    fn cancel_stops_the_next_refill() {
        let data = vec![0x5Au8; (READ_AHEAD * 8) as usize];
        let server = Server::start_server(data, Options::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let mut reader = HttpRangeReader::open_inner(
            &format!("{}/blob.bin", server.base_url()),
            Arc::clone(&cancel),
            true,
        )
        .expect("open reader");
        let mut out = [0u8; 64];
        assert_eq!(reader.read(&mut out).expect("buffered read"), 64);
        reader.cancel();
        reader.seek(SeekFrom::Start(READ_AHEAD * 4)).expect("seek");
        let err = reader.read(&mut out).expect_err("cancelled read must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "{err}");
    }

    /// The PUBLIC open() hard-refuses non-archive origins before any
    /// connection attempt (the test server below is loopback-only).
    #[test]
    fn public_open_refuses_non_archive_origins() {
        let cancel = Arc::new(AtomicBool::new(false));
        for url in [
            "http://127.0.0.1:1/x.wav",
            "https://evil.com/x.wav",
            "https://archive.org.evil.com/x.wav",
            "https://user@archive.org/x.wav",
            "ftp://archive.org/x.wav",
        ] {
            let err = HttpRangeReader::open(url, Arc::clone(&cancel))
                .expect_err("non-archive origin must refuse");
            assert!(
                err.to_string().contains("origin is not allowed"),
                "{url}: {err}"
            );
        }
    }

    /// Allowlist parity spot-checks against catalog's refused shapes
    /// (catalog.rs tests, same list): allowed datanode naming on both
    /// regions, refused lookalikes/ports/credentials/wrong prefixes.
    #[test]
    fn archive_origin_matches_catalog_parity() {
        let ok = |s: &str| archive_origin(&Url::parse(s).unwrap());
        assert!(ok("https://archive.org/metadata/x"));
        assert!(ok("https://ia123456.us.archive.org/x"));
        assert!(ok("https://dn601303.us.archive.org/0/items/x"));
        assert!(ok("https://dn710806.ca.archive.org/0/items/x"));
        assert!(!ok("https://archive.org.evil.com/x"));
        assert!(!ok("https://iaXX.us.archive.org/x"));
        assert!(!ok("https://ia.us.archive.org/x"));
        assert!(!ok("https://ia1234.us.archive.org:8443/x"));
        assert!(!ok("http://archive.org/x"));
        assert!(!ok("https://user@archive.org/x"));
        assert!(!ok("https://archive.org@evil.com/x"));
        assert!(!ok("https://ia1234.example.us.archive.org/x"));
        assert!(!ok("https://dn1234.eu.archive.org/x"));
    }

    /// Content-Range parsing accepts the canonical shape and refuses
    /// unknown totals (seeking and the size cap need a real number).
    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 0-262143/352844"),
            Some((0, 352_844))
        );
        assert_eq!(parse_content_range("bytes 100-200/*"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    /// LIVE-network check (ignored by default: `cargo test -p op-media --
    /// --ignored live_archive_org_ranged_read`). Reads a real archive.org
    /// item through the reader and proves progressive range fetching works
    /// against the production hosts: probe 206 via the datanode redirect,
    /// declared Content-Range size, header window, and a tail seek
    /// refetch. Not part of CI.
    #[test]
    #[ignore = "live network"]
    fn live_archive_org_ranged_read() {
        let cancel = Arc::new(AtomicBool::new(false));
        // The classic public mp3 test item (small, long-standing, public).
        let url = "https://archive.org/download/testmp3testfile/mpthreetest.mp3";
        let mut reader = match HttpRangeReader::open(url, Arc::clone(&cancel)) {
            Ok(reader) => reader,
            Err(e) => panic!("live probe failed: {e}"),
        };
        assert_eq!(reader.len, 198_658, "declared size from Content-Range");
        let mut head = [0u8; 44];
        reader.read_exact(&mut head).expect("read header window");
        assert!(
            head.starts_with(b"ID3") || (head[0] == 0xFF && (head[1] & 0xE0) == 0xE0),
            "first window holds mp3 framing, got {:?}",
            &head[..3]
        );
        reader
            .seek(SeekFrom::Start(reader.len - 128))
            .expect("seek to tail");
        let mut tail = [0u8; 128];
        reader.read_exact(&mut tail).expect("tail ranged read");
        // ID3v1 tags live in the last 128 bytes of an mp3 (may be absent,
        // in which case the bytes are audio — both are valid tails).
        let _ = tail;
    }
}
