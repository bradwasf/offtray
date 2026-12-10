//! `offtray-server healthcheck`: is the server on this machine answering?
//!
//! Made for container health checks and service managers, where no `curl`
//! is available (the container image has no shell and no other tools). It
//! sends one `GET /healthz` to the server's own listener over loopback and
//! exits 0 when the answer is `200 {"status":"ok"}` (or `429`: the request
//! pipeline answered, the probe was only rate limited), 1 otherwise.
//!
//! - The listener comes from the configuration (`listen.address`), or from
//!   `--port` alone. An unspecified bind address (`0.0.0.0`, `::`) is probed
//!   on the loopback address of the same family; the `Host` header is always
//!   the loopback origin `127.0.0.1:<port>`, which the Host allowlist admits
//!   on every listener.
//! - With the built-in HTTPS listener the check only opens a TCP connection:
//!   the certificate names the owner's host, not loopback, and certificate
//!   verification is never turned off.
//! - Bounded: one connection, a total deadline (default 3 s, at most 60 s)
//!   and at most 4 KiB of response read.
//! - Prints one line with the outcome and the probed address. It never reads
//!   the keys or the database, and prints nothing from the configuration but
//!   the address.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::{Failure, load_config};
use crate::cli::{HealthcheckArgs, Locate};
use crate::console::say;

/// Total deadline of one check when `--timeout` is not given.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);
/// Largest accepted `--timeout`, in seconds.
pub const MAX_TIMEOUT_SECS: u64 = 60;
/// Most bytes of the response that are read.
const MAX_RESPONSE: usize = 4096;

/// What to probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// `GET /healthz` over plain HTTP.
    Http(SocketAddr),
    /// A TCP connection only (built-in HTTPS listener).
    Tcp(SocketAddr),
}

impl Probe {
    pub fn addr(self) -> SocketAddr {
        match self {
            Self::Http(a) | Self::Tcp(a) => a,
        }
    }
}

/// The probe for a listener bound to `listen` (`port` overrides its port).
pub fn probe_for(listen: SocketAddr, port: Option<u16>, tls: bool) -> Result<Probe, Failure> {
    let port = port.unwrap_or_else(|| listen.port());
    if port == 0 {
        return Err(Failure::new(
            "The configured listen address has no fixed port (0); pass --port PORT.",
        ));
    }
    let ip = match listen.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    let addr = SocketAddr::new(ip, port);
    Ok(if tls {
        Probe::Tcp(addr)
    } else {
        Probe::Http(addr)
    })
}

/// The request: `Host` is the loopback origin the server always admits.
fn request(port: u16) -> String {
    format!(
        "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nUser-Agent: offtray-healthcheck\r\nConnection: close\r\n\r\n"
    )
}

/// How the server answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// `200` with `{"status":"ok"}`.
    Healthy,
    /// `429`: the request pipeline answered; only the probe was limited.
    RateLimited,
}

/// The body of `/healthz`.
#[derive(serde::Deserialize)]
struct Health {
    status: String,
}

/// Judges a raw HTTP/1.x response (status line, headers, body).
pub fn judge(raw: &[u8]) -> Result<Verdict, &'static str> {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("the answer is not an HTTP response");
    };
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| "the answer is not HTTP")?;
    let body = &raw[split + 4..];
    let status_line = head.lines().next().unwrap_or_default();
    let mut parts = status_line.split(' ');
    let (Some(version), Some(status)) = (parts.next(), parts.next()) else {
        return Err("the answer has no status line");
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err("the answer is not HTTP/1.x");
    }
    match status {
        "200" => {}
        "429" => return Ok(Verdict::RateLimited),
        "403" => return Err("/healthz answered 403 (the Host allowlist refused the probe)"),
        _ => return Err("/healthz did not answer 200"),
    }
    match serde_json::from_slice::<Health>(body) {
        Ok(h) if h.status == "ok" => Ok(Verdict::Healthy),
        Ok(_) => Err("/healthz did not report ok"),
        Err(_) => Err("/healthz answered 200 without the expected body"),
    }
}

/// Runs one probe under `deadline`.
pub async fn check(probe: Probe, deadline: Duration) -> Result<Verdict, String> {
    let addr = probe.addr();
    let work = async move {
        let mut stream = TcpStream::connect(addr)
            .await
            .map_err(|e| format!("cannot connect to {addr}: {}", e.kind()))?;
        let Probe::Http(_) = probe else {
            return Ok(Verdict::Healthy);
        };
        stream
            .write_all(request(addr.port()).as_bytes())
            .await
            .map_err(|e| format!("cannot send the request to {addr}: {}", e.kind()))?;
        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 1024];
        loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("reading the answer from {addr} failed: {}", e.kind()))?;
            if n == 0 {
                break;
            }
            let room = MAX_RESPONSE.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..n.min(room)]);
            if buf.len() >= MAX_RESPONSE {
                break;
            }
        }
        judge(&buf).map_err(|reason| format!("{reason} ({addr})"))
    };
    match tokio::time::timeout(deadline, work).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "no answer from {addr} within {} ms",
            deadline.as_millis()
        )),
    }
}

/// `offtray-server healthcheck`.
pub async fn healthcheck(args: HealthcheckArgs) -> Result<(), Failure> {
    let deadline = args.timeout.unwrap_or(DEFAULT_TIMEOUT);
    let probe = match args.port {
        Some(port) if args.locate == Locate::default() => probe_for(
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            Some(port),
            false,
        )?,
        port => {
            let (config, _) = load_config(&args.locate)?;
            probe_for(
                config.listen.address,
                port,
                config.listen.tls_cert.is_some(),
            )?
        }
    };
    match check(probe, deadline).await {
        Ok(Verdict::Healthy) => {
            say(&match probe {
                Probe::Http(a) => format!("healthy: /healthz answered ok on {a}"),
                Probe::Tcp(a) => format!(
                    "healthy: {a} accepts connections (HTTPS listener: TCP check only, the certificate is not for loopback)"
                ),
            });
            Ok(())
        }
        Ok(Verdict::RateLimited) => {
            say(&format!(
                "healthy: {} answered (this probe was rate limited)",
                probe.addr()
            ));
            Ok(())
        }
        Err(reason) => Err(Failure::new(format!("unhealthy: {reason}."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_loopback_for_unspecified_addresses() {
        let p =
            |s: &str, port, tls| probe_for(s.parse().unwrap_or_else(|_| unreachable!()), port, tls);
        assert_eq!(
            p("0.0.0.0:8484", None, false).ok(),
            Some(Probe::Http(
                "127.0.0.1:8484".parse().unwrap_or_else(|_| unreachable!())
            ))
        );
        assert_eq!(
            p("[::]:9000", None, false).ok(),
            Some(Probe::Http(
                "[::1]:9000".parse().unwrap_or_else(|_| unreachable!())
            ))
        );
        assert_eq!(
            p("127.0.0.1:8484", Some(9001), true).ok(),
            Some(Probe::Tcp(
                "127.0.0.1:9001".parse().unwrap_or_else(|_| unreachable!())
            ))
        );
        assert_eq!(
            p("192.0.2.10:8484", None, false).ok(),
            Some(Probe::Http(
                "192.0.2.10:8484".parse().unwrap_or_else(|_| unreachable!())
            ))
        );
        assert!(p("127.0.0.1:0", None, false).is_err());
        assert!(p("127.0.0.1:0", Some(8484), false).is_ok());
    }

    #[test]
    fn request_uses_the_loopback_host() {
        let r = request(8484);
        assert!(r.starts_with("GET /healthz HTTP/1.1\r\n"));
        assert!(r.contains("\r\nHost: 127.0.0.1:8484\r\n"));
        assert!(r.contains("\r\nConnection: close\r\n"));
        assert!(r.ends_with("\r\n\r\n"));
    }

    #[test]
    fn judges_responses() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 15\r\n\r\n{\"status\":\"ok\"}";
        assert_eq!(judge(ok), Ok(Verdict::Healthy));
        assert_eq!(
            judge(b"HTTP/1.1 429 Too Many Requests\r\nretry-after: 1\r\n\r\n{}"),
            Ok(Verdict::RateLimited)
        );
        assert!(judge(b"HTTP/1.1 503 Service Unavailable\r\n\r\n").is_err());
        assert!(judge(b"HTTP/1.1 403 Forbidden\r\n\r\n").is_err());
        assert!(judge(b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"down\"}").is_err());
        assert!(judge(b"HTTP/1.1 200 OK\r\n\r\n<html>").is_err());
        assert!(judge(b"HTTP/2 200\r\n\r\n{\"status\":\"ok\"}").is_err());
        assert!(judge(b"SSH-2.0-OpenSSH\r\n").is_err());
        assert!(judge(b"").is_err());
        assert!(judge(&[0xff; 64]).is_err());
    }

    /// A one-shot local server that answers `reply` (after `delay`).
    async fn fake(reply: &'static [u8], delay: Duration) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|_| unreachable!());
        let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
        tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut req = [0u8; 1024];
                let _ = s.read(&mut req).await;
                tokio::time::sleep(delay).await;
                let _ = s.write_all(reply).await;
                let _ = s.shutdown().await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn checks_a_live_listener() {
        let ok = fake(
            b"HTTP/1.1 200 OK\r\ncontent-length: 15\r\n\r\n{\"status\":\"ok\"}",
            Duration::ZERO,
        )
        .await;
        assert_eq!(
            check(Probe::Http(ok), DEFAULT_TIMEOUT).await,
            Ok(Verdict::Healthy)
        );
        let down = fake(b"HTTP/1.1 503 Service Unavailable\r\n\r\n", Duration::ZERO).await;
        assert!(check(Probe::Http(down), DEFAULT_TIMEOUT).await.is_err());
        let tcp = fake(b"", Duration::ZERO).await;
        assert_eq!(
            check(Probe::Tcp(tcp), DEFAULT_TIMEOUT).await,
            Ok(Verdict::Healthy)
        );
    }

    #[tokio::test]
    async fn times_out_and_reports_refused_connections() {
        let slow = fake(
            b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\"}",
            Duration::from_secs(5),
        )
        .await;
        let err = check(Probe::Http(slow), Duration::from_millis(200))
            .await
            .err()
            .unwrap_or_default();
        assert!(err.contains("within 200 ms"), "{err}");
        // A port nobody listens on (bound, then released).
        let free = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
            l.local_addr().unwrap_or_else(|_| unreachable!())
        };
        let err = check(Probe::Http(free), DEFAULT_TIMEOUT)
            .await
            .err()
            .unwrap_or_default();
        assert!(err.contains("cannot connect"), "{err}");
    }

    #[tokio::test]
    async fn reads_at_most_a_bounded_answer() {
        static BIG: [u8; 64 * 1024] = [b'x'; 64 * 1024];
        let big = fake(&BIG, Duration::ZERO).await;
        assert!(check(Probe::Http(big), DEFAULT_TIMEOUT).await.is_err());
    }
}
