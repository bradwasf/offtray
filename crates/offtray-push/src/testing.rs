//! Test support (feature `test-support`, never in a server build): a local
//! HTTPS fake push service and a fake subscriber that decrypts messages the
//! way a browser does.
//!
//! The fake listens on `127.0.0.1` with a certificate for every allowlisted
//! host name used in tests, issued at run time by a throwaway CA (nothing
//! is committed). [`FakePushService::transport`] returns the real
//! [`HttpsTransport`] trusting that CA and resolving those names to the
//! fake, so tests exercise the real encryption, headers, TLS and status
//! handling.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::agreement::{ECDH_P256, PrivateKey};
use aws_lc_rs::encoding::{AsBigEndian, EcPrivateKeyBin};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::b64;
use crate::ece::{self, EceError};
use crate::transport::{HttpsTransport, Resolve};
use crate::vapid::{self, VapidClaims};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A browser's side of a subscription: the P-256 key pair and the
/// authentication secret.
#[derive(Debug, Clone)]
pub struct Subscriber {
    private: Vec<u8>,
    public: Vec<u8>,
    auth: [u8; 16],
}

impl Subscriber {
    pub fn generate() -> Self {
        let key = PrivateKey::generate(&ECDH_P256).unwrap_or_else(|_| unreachable!());
        let public = key
            .compute_public_key()
            .map_or_else(|_| Vec::new(), |p| p.as_ref().to_vec());
        let bin: Result<EcPrivateKeyBin<'static>, _> = key.as_be_bytes();
        let private = bin.map_or_else(|_| Vec::new(), |b| b.as_ref().to_vec());
        let mut auth = [0u8; 16];
        let _ = aws_lc_rs::rand::fill(&mut auth);
        Self {
            private,
            public,
            auth,
        }
    }

    /// `keys.p256dh` of `PushSubscription.toJSON()`.
    pub fn p256dh(&self) -> String {
        b64::encode(&self.public)
    }

    /// `keys.auth` of `PushSubscription.toJSON()`.
    pub fn auth(&self) -> String {
        b64::encode(&self.auth)
    }

    /// Decrypts a message body as the browser would.
    pub fn decrypt(&self, body: &[u8]) -> Result<Vec<u8>, EceError> {
        ece::decrypt_push(&self.private, &self.public, &self.auth, body)
    }
}

/// One request the fake received.
#[derive(Debug, Clone)]
pub struct Received {
    pub path: String,
    /// Header names lower-cased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Received {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Verifies the VAPID header and returns its claims and key.
    pub fn vapid(&self) -> Option<(VapidClaims, String)> {
        let (t, k) = vapid::parse_authorization(self.header("authorization")?)?;
        let claims = vapid::verify_token(t, &b64::decode(k)?).ok()?;
        Some((claims, k.to_owned()))
    }
}

/// An answer the fake gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub retry_after: Option<u64>,
}

impl Answer {
    pub const fn status(status: u16) -> Self {
        Self {
            status,
            retry_after: None,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    received: Vec<Received>,
    script: VecDeque<Answer>,
    /// Answer once the script is empty.
    default: Option<Answer>,
}

/// The fake push service.
#[derive(Debug, Clone)]
pub struct FakePushService {
    addr: SocketAddr,
    ca_pem: String,
    state: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct ToFake(SocketAddr);

#[async_trait]
impl Resolve for ToFake {
    async fn resolve(&self, _host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(vec![self.0])
    }
}

fn certificates(hosts: &[&str]) -> Result<(String, String, String), rcgen::Error> {
    let mut ca = CertificateParams::new(Vec::<String>::new())?;
    ca.distinguished_name
        .push(DnType::CommonName, "Offtray fake push service test CA");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
    let leaf_key = KeyPair::generate()?;
    let leaf = CertificateParams::new(hosts.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>())?
        .signed_by(&leaf_key, &issuer)?;
    Ok((issuer.pem(), leaf.pem(), leaf_key.serialize_pem()))
}

async fn read_request<S: tokio::io::AsyncRead + Unpin>(s: &mut S) -> io::Result<Received> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 64 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .unwrap_or("")
        .to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Received {
        path,
        headers,
        body,
    })
}

impl FakePushService {
    /// Starts the fake with a certificate for `hosts`.
    pub async fn start(hosts: &[&str]) -> io::Result<Self> {
        let (ca_pem, chain, key) =
            certificates(hosts).map_err(|e| io::Error::other(e.to_string()))?;
        let config = offtray_tls::server_config(&chain, &key, &[b"http/1.1"])
            .map_err(|e| io::Error::other(e.to_string()))?;
        let acceptor = tokio_rustls::TlsAcceptor::from(config);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(Mutex::new(State {
            default: Some(Answer::status(201)),
            ..State::default()
        }));
        let st = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                let st = Arc::clone(&st);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let Ok(req) = read_request(&mut tls).await else {
                        return;
                    };
                    let answer = {
                        let mut g = lock(&st);
                        g.received.push(req);
                        let next = g.script.pop_front();
                        next.or(g.default)
                    };
                    let Some(answer) = answer else {
                        // Never answer: the client's timeout fires.
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                        return;
                    };
                    let mut resp = format!(
                        "HTTP/1.1 {} Fake\r\nContent-Length: 0\r\nConnection: close\r\n",
                        answer.status
                    );
                    if let Some(s) = answer.retry_after {
                        let _ = write!(resp, "Retry-After: {s}\r\n");
                    }
                    resp.push_str("\r\n");
                    let _ = tls.write_all(resp.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Ok(Self {
            addr,
            ca_pem,
            state,
        })
    }

    /// The real transport, pointed at this fake.
    pub fn transport(&self) -> Arc<HttpsTransport> {
        let t =
            HttpsTransport::for_tests(Arc::new(ToFake(self.addr)), &self.ca_pem, self.addr.port());
        Arc::new(t.unwrap_or_else(|_| unreachable!("the fake's CA is valid")))
    }

    /// Answers the next requests with `answers`, in order.
    pub fn script(&self, answers: &[Answer]) {
        lock(&self.state).script.extend(answers.iter().copied());
    }

    /// The answer once the script is used up (`None`: hang).
    pub fn set_default(&self, answer: Option<Answer>) {
        lock(&self.state).default = answer;
    }

    /// Requests received so far.
    pub fn received(&self) -> Vec<Received> {
        lock(&self.state).received.clone()
    }

    pub fn clear(&self) {
        lock(&self.state).received.clear();
    }
}
