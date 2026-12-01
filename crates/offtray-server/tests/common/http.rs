//! A raw HTTP/1.1 client: every header byte is under the test's control
//! (duplicate `Host`, forged proxy headers, odd paths), one connection per
//! request (`Connection: close`), chunked bodies decoded.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A parsed response.
#[derive(Debug, Clone)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    /// The single value of a header (case-insensitive), if present.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn headers_named(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.text()))
    }

    /// `error.code` of an `ApiError` body.
    pub fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    /// Every response header block as one lower-cased string (for leak checks).
    pub fn raw_headers(&self) -> String {
        self.headers.iter().fold(String::new(), |mut s, (k, v)| {
            s.push_str(k);
            s.push_str(": ");
            s.push_str(v);
            s.push('\n');
            s
        })
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_head(head: &str) -> (u16, Vec<(String, String)>) {
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    (status, headers)
}

/// Decodes as many complete chunks of `raw` as possible into `out`;
/// returns the number of bytes consumed and whether the last chunk was seen.
fn dechunk(raw: &[u8], out: &mut Vec<u8>) -> (usize, bool) {
    let mut pos = 0;
    loop {
        let Some(eol) = find(&raw[pos..], b"\r\n") else {
            return (pos, false);
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + eol]).unwrap_or("0");
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("0").trim(), 16)
            .unwrap_or(0);
        let start = pos + eol + 2;
        if size == 0 {
            return (raw.len(), true);
        }
        if raw.len() < start + size + 2 {
            return (pos, false);
        }
        out.extend_from_slice(&raw[start..start + size]);
        pos = start + size + 2;
    }
}

/// Sends raw request bytes and reads the whole response.
pub async fn send_raw(addr: SocketAddr, request: &[u8]) -> Resp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    // The server may answer (and close) before reading a large body.
    let _ = stream.write_all(request).await;
    let mut buf = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut buf)).await;
    assert!(read.is_ok(), "response timed out");
    parse_response(&buf)
}

/// Parses a complete HTTP/1.1 response (`Connection: close`).
pub fn parse_response(buf: &[u8]) -> Resp {
    let Some(split) = find(buf, b"\r\n\r\n") else {
        return Resp {
            status: 0,
            headers: Vec::new(),
            body: buf.to_vec(),
        };
    };
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let (status, headers) = parse_head(&head);
    let raw_body = &buf[split + 4..];
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked")
    });
    let body = if chunked {
        let mut out = Vec::new();
        dechunk(raw_body, &mut out);
        out
    } else {
        raw_body.to_vec()
    };
    Resp {
        status,
        headers,
        body,
    }
}

/// A request under construction.
#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn new(method: &str, target: &str) -> Self {
        Self {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_owned(), v.to_owned()));
        self
    }

    /// Removes every header named `k`.
    pub fn without(mut self, k: &str) -> Self {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(k));
        self
    }

    /// Replaces the headers named `k` with one value.
    pub fn set(self, k: &str, v: &str) -> Self {
        self.without(k).header(k, v)
    }

    pub fn json(mut self, v: &Value) -> Self {
        self.body = serde_json::to_vec(v).unwrap();
        self.set("content-type", "application/json")
    }

    pub fn body(mut self, b: Vec<u8>) -> Self {
        self.body = b;
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = format!("{} {} HTTP/1.1\r\n", self.method, self.target).into_bytes();
        for (k, v) in &self.headers {
            out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        let has_length = self
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
        if !has_length && (!self.body.is_empty() || self.method != "GET") {
            out.extend_from_slice(format!("Content-Length: {}\r\n", self.body.len()).as_bytes());
        }
        out.extend_from_slice(b"Connection: close\r\n\r\n");
        out.extend_from_slice(&self.body);
        out
    }
}

/// A browser-like client: one origin, one session cookie, its CSRF token.
#[derive(Debug, Clone)]
pub struct Client {
    pub addr: SocketAddr,
    pub host: String,
    pub origin: String,
    pub secure: bool,
    /// `name=value` of the session cookie.
    pub cookie: Option<String>,
    pub csrf: Option<String>,
    pub session_id: Option<String>,
}

impl Client {
    pub fn new(addr: SocketAddr, host: &str, origin: &str, secure: bool) -> Self {
        Self {
            addr,
            host: host.to_owned(),
            origin: origin.to_owned(),
            secure,
            cookie: None,
            csrf: None,
            session_id: None,
        }
    }

    pub fn loopback(addr: SocketAddr) -> Self {
        let host = format!("127.0.0.1:{}", addr.port());
        let origin = format!("http://{host}");
        Self::new(addr, &host, &origin, false)
    }

    /// A request with the headers the web client sends: Host, Origin on
    /// non-GET, the cookie, and the session token (`X-CSRF-Token`) on every
    /// request (the cookie alone never authenticates).
    pub fn req(&self, method: &str, path: &str) -> Req {
        let mut r = Req::new(method, path).header("Host", &self.host);
        if method != "GET" && method != "HEAD" {
            r = r.header("Origin", &self.origin);
        }
        if let Some(t) = &self.csrf {
            r = r.header("X-CSRF-Token", t);
        }
        if let Some(c) = &self.cookie {
            r = r.header("Cookie", c);
        }
        r
    }

    pub async fn send(&self, req: &Req) -> Resp {
        send_raw(self.addr, &req.bytes()).await
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.send(&self.req("GET", path)).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Resp {
        self.send(&self.req("POST", path).json(body)).await
    }

    /// Adopts the session from a sign-in response (cookie and CSRF token).
    pub fn adopt(&mut self, r: &Resp) {
        if let Some(c) = r
            .headers_named("set-cookie")
            .iter()
            .find(|c| c.contains("offtray_session=") && !c.contains("Max-Age=0"))
        {
            self.cookie = c.split(';').next().map(str::to_owned);
        }
        if r.status == 200 {
            let v = r.json();
            // A sign-in answers `SessionInfo`; a passkey registration
            // answers `{ passkey, session }` (the rotated session).
            let s = if v["session"].is_object() {
                &v["session"]
            } else {
                &v
            };
            if let Some(t) = s["csrfToken"].as_str() {
                self.csrf = Some(t.to_owned());
            }
            if let Some(id) = s["sessionId"].as_str() {
                self.session_id = Some(id.to_owned());
            }
        }
    }

    pub async fn enroll(&mut self, code: &str, device: &str) -> Resp {
        let r = self
            .post(
                "/api/v1/auth/enroll",
                &serde_json::json!({ "code": code, "deviceName": device }),
            )
            .await;
        if r.status == 200 {
            self.adopt(&r);
        }
        r
    }

    /// Refreshes the CSRF token from `GET /auth/session`.
    pub async fn refresh(&mut self) -> Resp {
        let r = self.get("/api/v1/auth/session").await;
        if r.status == 200 {
            self.adopt(&r);
        }
        r
    }

    /// Opens the event stream.
    pub async fn events(&self) -> SseStream {
        let req = self
            .req("GET", "/api/v1/events")
            .header("Accept", "text/event-stream")
            .header("Sec-Fetch-Site", "same-origin");
        SseStream::open(self.addr, &req).await
    }
}

/// An open event stream.
#[derive(Debug)]
pub struct SseStream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    stream: TcpStream,
    raw: Vec<u8>,
    decoded: Vec<u8>,
    pub ended: bool,
    pub error_body: Vec<u8>,
}

impl SseStream {
    pub async fn open(addr: SocketAddr, req: &Req) -> Self {
        let mut bytes = req.bytes();
        // Keep the connection: replace `Connection: close`.
        let s = String::from_utf8(bytes.clone()).unwrap();
        bytes = s
            .replace("Connection: close\r\n", "Connection: keep-alive\r\n")
            .into_bytes();
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let split = loop {
            if let Some(i) = find(&raw, b"\r\n\r\n") {
                break i;
            }
            let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0, "connection closed before headers");
            raw.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let (status, headers) = parse_head(&head);
        let rest = raw[split + 4..].to_vec();
        let mut me = Self {
            status,
            headers,
            stream,
            raw: rest,
            decoded: Vec::new(),
            ended: false,
            error_body: Vec::new(),
        };
        if status != 200 {
            let mut body = me.raw.clone();
            let _ = tokio::time::timeout(Duration::from_secs(5), me.stream.read_to_end(&mut body))
                .await;
            let mut out = Vec::new();
            if me
                .headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v == "chunked")
            {
                dechunk(&body, &mut out);
            } else {
                out = body;
            }
            me.error_body = out;
            me.ended = true;
        }
        me
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The next frame (`data:` payload, or a `:` comment), or `None` when
    /// the stream ended or nothing arrived within `wait`.
    pub async fn next(&mut self, wait: Duration) -> Option<String> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let (used, last) = dechunk(&self.raw, &mut self.decoded);
            self.raw.drain(..used);
            if let Some(i) = find(&self.decoded, b"\n\n") {
                let frame = String::from_utf8_lossy(&self.decoded[..i]).into_owned();
                self.decoded.drain(..i + 2);
                return Some(
                    frame
                        .strip_prefix("data: ")
                        .map_or_else(|| frame.clone(), str::to_owned),
                );
            }
            if last || self.ended {
                self.ended = true;
                return None;
            }
            let mut chunk = [0u8; 4096];
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(remaining, self.stream.read(&mut chunk)).await {
                Ok(Ok(0) | Err(_)) => {
                    self.ended = true;
                    return None;
                }
                Ok(Ok(n)) => self.raw.extend_from_slice(&chunk[..n]),
                Err(_) => return None,
            }
        }
    }

    /// The next JSON event (skipping comments).
    pub async fn next_event(&mut self, wait: Duration) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let f = self.next(remaining).await?;
            if f.starts_with(':') {
                continue;
            }
            return serde_json::from_str(&f).ok();
        }
    }
}
