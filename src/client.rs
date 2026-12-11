//! E10b: client mode (`KOHERENT_URL`) — a minimal blocking HTTP/1.1 client for the REST + SSE API
//! of `koherentd` (contracts/e10-server-backend.md §E10b).
//!
//! No TLS and no new dependencies: E10 is LAN-only over plain `http://` (decision D3). `https://`
//! is refused with a clear message instead of being silently downgraded.
//!
//! Safety rules enforced here:
//! * the bearer token is only ever read from `KOHERENT_TOKEN`, `KOHERENT_TOKEN_FILE` or
//!   `~/.config/koherent/token` (which must be mode `0600`) and is never printed, logged or
//!   included in an error message;
//! * a network failure is a [`ClientError::Network`] (exit code 3) — the caller must never fall
//!   back to the local database.

use anyhow::{Result, anyhow};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENV_URL: &str = "KOHERENT_URL";
pub const ENV_TOKEN: &str = "KOHERENT_TOKEN";
pub const ENV_TOKEN_FILE: &str = "KOHERENT_TOKEN_FILE";

/// Exit code for a command that is not available in client mode (or bad client configuration).
pub const EXIT_UNSUPPORTED: u8 = 2;
/// Exit code for a server that could not be reached (or went away mid-request).
pub const EXIT_NETWORK: u8 = 3;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Errors that carry their own exit code. Everything else is a plain `anyhow` error (exit 1).
#[derive(Debug)]
pub enum ClientError {
    /// The command exists but is not available in client mode (exit 2).
    Unsupported(String),
    /// `KOHERENT_URL`/token are unusable (exit 2).
    Config(String),
    /// The server could not be reached or the connection broke (exit 3).
    Network(String),
}

impl ClientError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Unsupported(_) | Self::Config(_) => EXIT_UNSUPPORTED,
            Self::Network(_) => EXIT_NETWORK,
        }
    }

    pub fn unsupported(command: &str) -> Self {
        Self::Unsupported(format!(
            "'{command}' stöds inte i klientläge ({ENV_URL} är satt)"
        ))
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(m) | Self::Config(m) | Self::Network(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ClientError {}

fn cfg_err(msg: impl Into<String>) -> ClientError {
    ClientError::Config(msg.into())
}

/// Where and as whom to talk to the server.
#[derive(Clone)]
pub struct RemoteConfig {
    host: String,
    port: u16,
    /// Path prefix of the URL without trailing slash (normally empty).
    base_path: String,
    token: String,
}

impl fmt::Debug for RemoteConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteConfig")
            .field("server", &self.server())
            .field("token", &"<redacted>")
            .finish()
    }
}

/// `~/.config/koherent/token` (or `$XDG_CONFIG_HOME/koherent/token`).
pub fn default_token_file() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("koherent/token")
}

/// Reads a token file and refuses it unless it is private to the owner (mode `0600`, i.e. no
/// group/other bits). The token itself is never part of an error message.
pub fn read_token_file(path: &Path) -> Result<String, ClientError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| cfg_err(format!("kan inte läsa tokenfilen {}: {e}", path.display())))?;
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(cfg_err(format!(
            "tokenfilen {} har läge {mode:04o} men måste vara 0600 (kör: chmod 600 {})",
            path.display(),
            path.display()
        )));
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| cfg_err(format!("kan inte läsa tokenfilen {}: {e}", path.display())))?;
    Ok(raw.trim().to_string())
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_ascii_graphic())
}

impl RemoteConfig {
    /// `Ok(None)` when `KOHERENT_URL` is unset or empty (= local mode, behaviour unchanged).
    pub fn from_env() -> Result<Option<Self>, ClientError> {
        let Some(url) = std::env::var(ENV_URL).ok().filter(|u| !u.trim().is_empty()) else {
            return Ok(None);
        };
        let token = Self::token_from_env()?;
        Self::new(&url, &token).map(Some)
    }

    fn token_from_env() -> Result<String, ClientError> {
        let token = if let Some(t) = std::env::var(ENV_TOKEN)
            .ok()
            .filter(|t| !t.trim().is_empty())
        {
            t.trim().to_string()
        } else {
            let path = std::env::var_os(ENV_TOKEN_FILE)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(default_token_file);
            if !path.exists() {
                return Err(cfg_err(format!(
                    "{ENV_URL} är satt men ingen token hittades: sätt {ENV_TOKEN} eller lägg tokenen i {} (läge 0600)",
                    path.display()
                )));
            }
            read_token_file(&path)?
        };
        if !valid_token(&token) {
            return Err(cfg_err(
                "tokenen är tom eller innehåller ogiltiga tecken (blanksteg/radbrytning)",
            ));
        }
        Ok(token)
    }

    pub fn new(url: &str, token: &str) -> Result<Self, ClientError> {
        if !valid_token(token) {
            return Err(cfg_err("tokenen är tom eller innehåller ogiltiga tecken"));
        }
        let url = url.trim();
        let rest = if let Some(r) = url.strip_prefix("http://") {
            r
        } else if url.starts_with("https://") {
            return Err(cfg_err(
                "https:// stöds inte i E10 (bara LAN över http://, se contracts/e10-server-backend.md D3)",
            ));
        } else {
            return Err(cfg_err(format!(
                "{ENV_URL} måste börja med http:// (fick '{url}')"
            )));
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(cfg_err(format!("ogiltig {ENV_URL}: '{url}'")));
        }
        let (host, port) = split_host_port(authority)
            .ok_or_else(|| cfg_err(format!("ogiltig värd/port i {ENV_URL}: '{authority}'")))?;
        Ok(Self {
            host,
            port,
            base_path: path.trim_end_matches('/').to_string(),
            token: token.to_string(),
        })
    }

    /// `host:port` for messages and the `Host` header.
    pub fn server(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn connect(&self, read_timeout: Duration) -> Result<TcpStream, ClientError> {
        let net = |m: String| {
            ClientError::Network(format!("kunde inte nå servern {}: {m}", self.server()))
        };
        let addrs = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| net(e.to_string()))?;
        let mut last: Option<io::Error> = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    s.set_read_timeout(Some(read_timeout))
                        .map_err(|e| net(e.to_string()))?;
                    s.set_write_timeout(Some(REQUEST_TIMEOUT))
                        .map_err(|e| net(e.to_string()))?;
                    return Ok(s);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(net(last.map_or_else(
            || "ingen adress".to_string(),
            |e| e.to_string(),
        )))
    }

    fn write_request(
        &self,
        stream: &mut TcpStream,
        method: &str,
        path_and_query: &str,
        body: Option<&[u8]>,
        accept: &str,
    ) -> io::Result<()> {
        let mut head = format!(
            "{method} {}{path_and_query} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nAccept: {accept}\r\nUser-Agent: koherent-cli/{}\r\nConnection: close\r\n",
            self.base_path,
            self.server(),
            self.token,
            env!("CARGO_PKG_VERSION"),
        );
        match body {
            Some(b) => head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                b.len()
            )),
            None if method == "POST" || method == "PUT" => {
                head.push_str("Content-Length: 0\r\n\r\n");
            }
            None => head.push_str("\r\n"),
        }
        stream.write_all(head.as_bytes())?;
        if let Some(b) = body {
            stream.write_all(b)?;
        }
        stream.flush()
    }

    /// Sends one request and returns status + body. Any transport failure is a
    /// [`ClientError::Network`].
    pub fn request(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<Response, ClientError> {
        let mut stream = self.connect(REQUEST_TIMEOUT)?;
        let payload = body.map(|v| v.to_string().into_bytes());
        let net = |e: io::Error| {
            ClientError::Network(format!(
                "förbindelsen till servern {} bröts: {}",
                self.server(),
                describe_io(&e)
            ))
        };
        self.write_request(
            &mut stream,
            method,
            path_and_query,
            payload.as_deref(),
            "application/json",
        )
        .map_err(net)?;
        let mut reader = BufReader::new(stream);
        let (status, headers) = read_head(&mut reader).map_err(net)?;
        let body = read_body(&mut reader, &headers).map_err(net)?;
        Ok(Response { status, body })
    }

    /// JSON call. A non-2xx answer becomes a plain error carrying the server's `error` text (so
    /// it reads like the local one); transport failures stay [`ClientError::Network`].
    pub fn call(&self, method: &str, path_and_query: &str, body: Option<&Value>) -> Result<Value> {
        let resp = self.request(method, path_and_query, body)?;
        let parsed: Option<Value> = serde_json::from_slice(&resp.body).ok();
        if !(200..300).contains(&resp.status) {
            let msg = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("servern svarade HTTP {}", resp.status));
            return Err(anyhow!(msg));
        }
        parsed.ok_or_else(|| {
            anyhow!(
                "servern {} svarade inte med JSON (HTTP {}) — är {ENV_URL} rätt?",
                self.server(),
                resp.status
            )
        })
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, None)
    }

    pub fn get_query<Q: serde::Serialize>(&self, path: &str, query: &Q) -> Result<Value> {
        let qs = serde_urlencoded::to_string(query)?;
        if qs.is_empty() {
            self.get(path)
        } else {
            self.get(&format!("{path}?{qs}"))
        }
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.call("POST", path, Some(body))
    }

    /// Plain text body of a successful `GET` (used for the ICS feed).
    pub fn get_text(&self, path: &str) -> Result<String> {
        let resp = self.request("GET", path, None)?;
        if !(200..300).contains(&resp.status) {
            let msg = serde_json::from_slice::<Value>(&resp.body)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| format!("servern svarade HTTP {}", resp.status));
            return Err(anyhow!(msg));
        }
        String::from_utf8(resp.body).map_err(|_| anyhow!("servern svarade med ogiltig UTF-8"))
    }

    /// Opens `GET /api/v1/events/stream` (token in the header, never in the URL). The returned
    /// reader yields decoded SSE events.
    pub fn open_event_stream(&self, read_timeout: Duration) -> Result<EventStream, ClientError> {
        let mut stream = self.connect(read_timeout)?;
        let net = |e: io::Error| {
            ClientError::Network(format!(
                "händelseströmmen från {} bröts: {}",
                self.server(),
                describe_io(&e)
            ))
        };
        self.write_request(
            &mut stream,
            "GET",
            "/api/v1/events/stream",
            None,
            "text/event-stream",
        )
        .map_err(net)?;
        let closer = stream.try_clone().map_err(net)?;
        let mut reader = BufReader::new(stream);
        let (status, headers) = read_head(&mut reader).map_err(net)?;
        if status != 200 {
            let body = read_body(&mut reader, &headers).unwrap_or_default();
            let msg = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| "okänt fel".to_string());
            return Err(ClientError::Network(format!(
                "händelseströmmen avvisades av {} (HTTP {status}): {msg}",
                self.server()
            )));
        }
        let boxed: Box<dyn BufRead + Send> = if headers.chunked {
            Box::new(BufReader::new(ChunkedReader::new(reader)))
        } else {
            Box::new(reader)
        };
        Ok(EventStream {
            lines: boxed,
            closer,
        })
    }
}

fn describe_io(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => "tidsgräns överskriden".to_string(),
        _ => e.to_string(),
    }
}

fn split_host_port(authority: &str) -> Option<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if tail.is_empty() => 80,
            None => return None,
        };
        return Some((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => Some((h.to_string(), p.parse().ok()?)),
        Some(_) => None,
        None => Some((authority.to_string(), 80)),
    }
}

/// Percent-encodes one path segment (case ids are slugs, but never trust that).
pub fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Extracts `key` from a server answer into a typed value.
pub fn field<T: DeserializeOwned>(v: &Value, key: &str) -> Result<T> {
    let inner = v
        .get(key)
        .ok_or_else(|| anyhow!("ogiltigt svar från servern: fältet '{key}' saknas"))?;
    serde_json::from_value(inner.clone())
        .map_err(|e| anyhow!("ogiltigt svar från servern ('{key}'): {e}"))
}

/// Deserialises the whole answer (extra fields such as `ok` are ignored).
pub fn whole<T: DeserializeOwned>(v: &Value) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|e| anyhow!("ogiltigt svar från servern: {e}"))
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

struct Head {
    chunked: bool,
    content_length: Option<usize>,
}

fn read_head<R: BufRead>(r: &mut R) -> io::Result<(u16, Head)> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "servern stängde förbindelsen utan svar",
        ));
    }
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ogiltig HTTP-statusrad"))?;
    let mut head = Head {
        chunked: false,
        content_length: None,
    };
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "förbindelsen bröts i HTTP-huvudet",
            ));
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "transfer-encoding" if v.to_ascii_lowercase().contains("chunked") => {
                    head.chunked = true;
                }
                "content-length" => head.content_length = v.parse().ok(),
                _ => {}
            }
        }
    }
    Ok((status, head))
}

fn read_body<R: BufRead>(r: &mut R, head: &Head) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let too_big = || io::Error::new(io::ErrorKind::InvalidData, "svaret är för stort");
    if head.chunked {
        let mut c = ChunkedReader::new(r);
        (&mut c)
            .take(MAX_BODY_BYTES as u64 + 1)
            .read_to_end(&mut out)?;
    } else if let Some(n) = head.content_length {
        if n > MAX_BODY_BYTES {
            return Err(too_big());
        }
        out.resize(n, 0);
        r.read_exact(&mut out)?;
    } else {
        r.take(MAX_BODY_BYTES as u64 + 1).read_to_end(&mut out)?;
    }
    if out.len() > MAX_BODY_BYTES {
        return Err(too_big());
    }
    Ok(out)
}

/// Decodes `Transfer-Encoding: chunked` incrementally (needed for the endless SSE stream).
pub struct ChunkedReader<R: BufRead> {
    inner: R,
    remaining: usize,
    done: bool,
}

impl<R: BufRead> ChunkedReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            remaining: 0,
            done: false,
        }
    }
}

impl<R: BufRead> Read for ChunkedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let size_txt = line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_txt, 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "ogiltig chunk-storlek"))?;
            if size == 0 {
                self.done = true;
                // Trailers (if any) up to the final blank line; best effort.
                loop {
                    let mut t = String::new();
                    if self.inner.read_line(&mut t)? == 0 || t.trim().is_empty() {
                        break;
                    }
                }
                return Ok(0);
            }
            self.remaining = size;
        }
        let want = buf.len().min(self.remaining);
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= n;
        if self.remaining == 0 {
            let mut crlf = [0u8; 2];
            self.inner.read_exact(&mut crlf)?;
        }
        Ok(n)
    }
}

/// One decoded server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// An open `/api/v1/events/stream`.
pub struct EventStream {
    lines: Box<dyn BufRead + Send>,
    closer: TcpStream,
}

impl EventStream {
    /// A handle that can close the socket from another thread (unblocks a pending read).
    pub fn closer(&self) -> io::Result<TcpStream> {
        self.closer.try_clone()
    }

    /// Next event; `Ok(None)` when the server closed the stream. Comment lines (keep-alives) are
    /// skipped. A read timeout surfaces as an error so a dead connection gets reconnected.
    pub fn next_event(&mut self) -> io::Result<Option<SseEvent>> {
        read_sse_event(&mut self.lines)
    }
}

/// Parses the next complete SSE event from `r` (WHATWG "event stream" format).
pub fn read_sse_event<R: BufRead>(r: &mut R) -> io::Result<Option<SseEvent>> {
    let mut event = String::new();
    let mut data: Vec<String> = Vec::new();
    let mut any = false;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if any {
                return Ok(Some(SseEvent {
                    event: if event.is_empty() {
                        "message".to_string()
                    } else {
                        event
                    },
                    data: data.join("\n"),
                }));
            }
            continue;
        }
        if l.starts_with(':') {
            continue;
        }
        let (k, v) = match l.split_once(':') {
            Some((k, v)) => (k, v.strip_prefix(' ').unwrap_or(v)),
            None => (l, ""),
        };
        match k {
            "event" => {
                event = v.to_string();
                any = true;
            }
            "data" => {
                data.push(v.to_string());
                any = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parsing() {
        let c = RemoteConfig::new("http://192.168.1.247:8787", "koh_abc").unwrap();
        assert_eq!(c.server(), "192.168.1.247:8787");
        assert_eq!(c.base_path, "");
        let c = RemoteConfig::new("http://host/api-prefix/", "t").unwrap();
        assert_eq!(
            (c.server().as_str(), c.base_path.as_str()),
            ("host:80", "/api-prefix")
        );
        let c = RemoteConfig::new("http://[::1]:9000", "t").unwrap();
        assert_eq!(c.server(), "[::1]:9000");
        assert!(RemoteConfig::new("https://x:1", "t").is_err());
        assert!(RemoteConfig::new("ftp://x", "t").is_err());
        assert!(RemoteConfig::new("http://", "t").is_err());
        assert!(RemoteConfig::new("http://u:p@x", "t").is_err());
        assert!(RemoteConfig::new("http://x:notaport", "t").is_err());
        assert!(RemoteConfig::new("http://x:1", "bad token").is_err());
        assert!(RemoteConfig::new("http://x:1", "a\r\nX: y").is_err());
        assert!(RemoteConfig::new("http://x:1", "").is_err());
    }

    #[test]
    fn debug_never_shows_token() {
        let c = RemoteConfig::new("http://x:1", "koh_supersecret").unwrap();
        assert!(!format!("{c:?}").contains("supersecret"));
    }

    #[test]
    fn segments_are_encoded() {
        assert_eq!(seg("hermes-t_abc.1"), "hermes-t_abc.1");
        assert_eq!(seg("a/b c?d"), "a%2Fb%20c%3Fd");
    }

    #[test]
    fn chunked_roundtrip_and_sse_parse() {
        // One event split over three chunks that do not line up with line boundaries.
        let raw = b"5\r\nevent\r\n8\r\n: a.b\nda\r\n7\r\nta: x\n\n\r\n0\r\n\r\n";
        let mut r = BufReader::new(ChunkedReader::new(BufReader::new(&raw[..])));
        let ev = read_sse_event(&mut r).unwrap().unwrap();
        assert_eq!(
            ev,
            SseEvent {
                event: "a.b".to_string(),
                data: "x".to_string()
            }
        );
        assert!(read_sse_event(&mut r).unwrap().is_none());
        // keep-alive comments are skipped, JSON data survives.
        let framed = b"c\r\n: keepalive\n\r\n22\r\nevent: case.updated\ndata: {\"a\":1}\n\r\n1\r\n\n\r\n0\r\n\r\n";
        let mut r = BufReader::new(ChunkedReader::new(BufReader::new(&framed[..])));
        let ev = read_sse_event(&mut r).unwrap().unwrap();
        assert_eq!(ev.event, "case.updated");
        assert_eq!(ev.data, "{\"a\":1}");
        assert!(read_sse_event(&mut r).unwrap().is_none());
    }

    #[test]
    fn token_file_must_be_private() {
        let dir = tempfile::TempDir::new().unwrap();
        let p = dir.path().join("token");
        std::fs::write(&p, "koh_x\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = read_token_file(&p).unwrap_err().to_string();
        assert!(err.contains("0600"), "{err}");
        assert!(!err.contains("koh_x"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token_file(&p).unwrap(), "koh_x");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_token_file(&p).is_err());
    }
}
