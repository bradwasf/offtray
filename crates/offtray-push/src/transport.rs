//! Delivering a [`PushRequest`]: one HTTPS/1.1 `POST` on a fresh
//! connection, Rustls with AWS-LC through `offtray-tls` (system roots,
//! hybrid post-quantum key exchange preferred), with timeouts and
//! cancellation, no redirects, no proxy, and the SSRF guard of
//! [`crate::addr`].
//!
//! Pushes are rare (minutes apart at most, see the coalescing in the
//! server), so no connection is kept open between them: nothing idles.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request;
use hyper::client::conn::http1;
use hyper::header::{
    AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HOST, HeaderValue, RETRY_AFTER,
};
use hyper_util::rt::TokioIo;
use offtray_tls::ClientTls;
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::addr::is_public;
use crate::message::PushRequest;

/// Time to resolve the push service's host.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);
/// Time to open the TCP connection and finish the TLS handshake.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time for the whole exchange, connection included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest response body read (and discarded).
pub const MAX_RESPONSE_BODY: usize = 8 * 1024;
/// Longest `Retry-After` honoured.
pub const MAX_RETRY_AFTER: Duration = Duration::from_hours(1);

/// A push service's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushResponse {
    pub status: u16,
    /// `Retry-After` in seconds (HTTP dates are ignored), capped at
    /// [`MAX_RETRY_AFTER`].
    pub retry_after: Option<Duration>,
}

/// Why no answer was received. Display-safe: never includes the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("the push service's name could not be resolved")]
    Resolve,
    #[error("the push service resolved to a non-public address")]
    NonPublicAddress,
    #[error("the push service could not be reached")]
    Connect,
    #[error("a secure connection to the push service could not be established")]
    Tls,
    #[error("the push service did not answer in time")]
    Timeout,
    #[error("the push service's answer was not valid HTTP")]
    Protocol,
    #[error("cancelled")]
    Cancelled,
}

impl TransportError {
    /// A short log-safe code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Resolve => "resolve",
            Self::NonPublicAddress => "non_public_address",
            Self::Connect => "connect",
            Self::Tls => "tls",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Sends push requests. The server holds one; tests may supply their own.
#[async_trait]
pub trait PushTransport: Send + Sync + fmt::Debug {
    async fn send(
        &self,
        request: PushRequest,
        cancel: &CancellationToken,
    ) -> Result<PushResponse, TransportError>;
}

/// Name resolution, injectable for tests.
#[async_trait]
pub trait Resolve: Send + Sync + fmt::Debug {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
}

/// The operating system's resolver.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl Resolve for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    }
}

/// The production transport.
pub struct HttpsTransport {
    tls: ClientTls,
    resolver: Arc<dyn Resolve>,
    /// Only the test constructor sets this (loopback fakes).
    allow_non_public: bool,
    port: u16,
}

impl fmt::Debug for HttpsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpsTransport")
            .field("resolver", &self.resolver)
            .finish_non_exhaustive()
    }
}

impl HttpsTransport {
    /// System trust roots and the system resolver.
    pub fn new() -> Result<Self, offtray_tls::TlsError> {
        Self::with_resolver(Arc::new(SystemResolver))
    }

    /// System trust roots and the given resolver. The public-address rule
    /// still applies to whatever the resolver answers.
    pub fn with_resolver(resolver: Arc<dyn Resolve>) -> Result<Self, offtray_tls::TlsError> {
        Ok(Self {
            tls: ClientTls::new(None)?,
            resolver,
            allow_non_public: false,
            port: 443,
        })
    }

    /// Test builds only: trusts `ca_pem`, connects to `port` instead of 443
    /// and allows loopback answers from `resolver` (a local fake push
    /// service). The endpoint allowlist and every other rule still apply.
    #[cfg(feature = "test-support")]
    pub fn for_tests(
        resolver: Arc<dyn Resolve>,
        ca_pem: &str,
        port: u16,
    ) -> Result<Self, offtray_tls::TlsError> {
        Ok(Self {
            tls: ClientTls::new(Some(ca_pem))?,
            resolver,
            allow_non_public: true,
            port,
        })
    }

    async fn address(&self, host: &str) -> Result<SocketAddr, TransportError> {
        let addrs = tokio::time::timeout(RESOLVE_TIMEOUT, self.resolver.resolve(host, self.port))
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(|_| TransportError::Resolve)?;
        let first = *addrs.first().ok_or(TransportError::Resolve)?;
        if !self.allow_non_public && addrs.iter().any(|a| !is_public(a.ip())) {
            return Err(TransportError::NonPublicAddress);
        }
        Ok(first)
    }

    async fn exchange(&self, request: PushRequest) -> Result<PushResponse, TransportError> {
        let host = request.endpoint.host().to_owned();
        let addr = self.address(&host).await?;
        let connect = async {
            let tcp = TcpStream::connect(addr)
                .await
                .map_err(|_| TransportError::Connect)?;
            let _ = tcp.set_nodelay(true);
            let name = offtray_tls::server_name(&host).map_err(|_| TransportError::Tls)?;
            self.tls.connect(name, tcp).await.map_err(|e| {
                if e.is_transport() {
                    TransportError::Connect
                } else {
                    TransportError::Tls
                }
            })
        };
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, connect)
            .await
            .map_err(|_| TransportError::Timeout)??;
        let (mut sender, connection) = http1::Builder::new()
            .handshake::<_, Full<Bytes>>(TokioIo::new(stream))
            .await
            .map_err(|_| TransportError::Protocol)?;
        let conn = tokio::spawn(async move {
            let _ = connection.await;
        });

        let host_header = if self.port == 443 {
            host.clone()
        } else {
            format!("{host}:{}", self.port)
        };
        let mut builder = Request::post(request.endpoint.target())
            .header(HOST, host_header)
            .header("TTL", request.ttl_secs.to_string())
            .header("Urgency", request.urgency)
            .header(CONTENT_ENCODING, "aes128gcm")
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(CONTENT_LENGTH, request.body.len().to_string());
        if let Some(topic) = request.topic {
            builder = builder.header("Topic", topic);
        }
        let mut auth =
            HeaderValue::from_str(&request.authorization).map_err(|_| TransportError::Protocol)?;
        auth.set_sensitive(true);
        let http_request = builder
            .header(AUTHORIZATION, auth)
            .body(Full::new(request.body))
            .map_err(|_| TransportError::Protocol)?;
        let response = sender
            .send_request(http_request)
            .await
            .map_err(|_| TransportError::Protocol)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|s| Duration::from_secs(s).min(MAX_RETRY_AFTER));
        // Read (bounded) and drop the body so the exchange completes; its
        // content is not used.
        let _ = Limited::new(response.into_body(), MAX_RESPONSE_BODY)
            .collect()
            .await;
        drop(sender);
        conn.abort();
        Ok(PushResponse {
            status,
            retry_after,
        })
    }
}

#[async_trait]
impl PushTransport for HttpsTransport {
    async fn send(
        &self,
        request: PushRequest,
        cancel: &CancellationToken,
    ) -> Result<PushResponse, TransportError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(TransportError::Cancelled),
            r = tokio::time::timeout(REQUEST_TIMEOUT, self.exchange(request)) => {
                r.map_err(|_| TransportError::Timeout)?
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::endpoint::{PushEndpoint, SubscriptionKeys};
    use crate::message::{PushPayload, build_request};
    use crate::vapid::VapidKey;

    #[derive(Debug)]
    struct Fixed(Vec<SocketAddr>);

    #[async_trait]
    impl Resolve for Fixed {
        async fn resolve(&self, _: &str, _: u16) -> io::Result<Vec<SocketAddr>> {
            Ok(self.0.clone())
        }
    }

    fn request() -> PushRequest {
        let keys = SubscriptionKeys::parse(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            "BTBZMqHH6r4Tts7J_aSIgg",
        )
        .unwrap();
        let endpoint = PushEndpoint::parse("https://fcm.googleapis.com/fcm/send/x").unwrap();
        build_request(
            &endpoint,
            &keys,
            &VapidKey::generate().unwrap(),
            PushPayload::Test,
            0,
        )
        .unwrap()
    }

    /// The production policy never connects to a private, loopback,
    /// link-local or metadata address, even when an allowlisted host
    /// resolves to one (also when only one of several answers is private).
    #[tokio::test]
    async fn non_public_answers_are_refused_before_connecting() {
        for answer in [
            vec!["127.0.0.1:443"],
            vec!["169.254.169.254:443"],
            vec!["[::1]:443"],
            vec!["[::ffff:10.0.0.1]:443"],
            vec!["[fe80::1]:443"],
            vec!["8.8.8.8:443", "192.168.1.1:443"],
        ] {
            let addrs = answer.iter().map(|a| a.parse().unwrap()).collect();
            let t = HttpsTransport::with_resolver(Arc::new(Fixed(addrs))).unwrap();
            let r = t.send(request(), &CancellationToken::new()).await;
            assert_eq!(r, Err(TransportError::NonPublicAddress), "{answer:?}");
        }
        let t = HttpsTransport::with_resolver(Arc::new(Fixed(Vec::new()))).unwrap();
        assert_eq!(
            t.send(request(), &CancellationToken::new()).await,
            Err(TransportError::Resolve)
        );
    }

    #[tokio::test]
    async fn cancellation_wins() {
        let t =
            HttpsTransport::with_resolver(Arc::new(Fixed(vec!["127.0.0.1:1".parse().unwrap()])))
                .unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            t.send(request(), &cancel).await,
            Err(TransportError::Cancelled)
        );
    }
}
