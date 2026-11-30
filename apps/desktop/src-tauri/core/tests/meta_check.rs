//! Connection checks against local test servers: plain HTTP on loopback and
//! HTTPS with a runtime-generated CA (never committed). Covers the specific
//! errors the setup UI shows and the hybrid post-quantum key exchange.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use offtray_desktop_core::connection::{
    CertificateProblem, MetaError, SetupState, check_server, parse_server_address,
};
use offtray_desktop_core::http;
use rcgen::{
    CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SanType,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const GOOD_META: &str = r#"{"product":"offtray","apiVersion":"v1","serverVersion":"0.1.0","mode":"headless","setup":"needs_owner","auth":{"passkeys":false,"enrollmentCode":true,"recoveryCode":false}}"#;

fn response(status: &str, content_type: &str, body: &str, extra: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
        body.len()
    )
}

async fn read_head<S: AsyncReadExt + Unpin>(s: &mut S) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// A one-response-per-connection plain HTTP server on 127.0.0.1.
async fn plain_server(reply: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let reply = reply.clone();
            tokio::spawn(async move {
                read_head(&mut s).await;
                let _ = s.write_all(reply.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    port
}

async fn check(
    url: &str,
    client: &reqwest::Client,
) -> Result<offtray_desktop_core::connection::ServerMeta, MetaError> {
    let origin = parse_server_address(url).unwrap();
    check_server(client, &origin, "v1").await
}

#[tokio::test]
async fn plain_http_matrix_on_loopback() {
    let client = http::remote_client_with_timeout(&[], Duration::from_secs(2)).unwrap();
    let ok = plain_server(response("200 OK", "application/json", GOOD_META, "")).await;
    let meta = check(&format!("http://127.0.0.1:{ok}"), &client)
        .await
        .unwrap();
    assert_eq!(meta.setup, SetupState::NeedsOwner);
    assert!(meta.auth.enrollment_code);

    let cases: Vec<(String, MetaError)> = vec![
        (
            response("200 OK", "application/json", r#"{"product":"other"}"#, ""),
            MetaError::NotOfftray,
        ),
        (
            response("200 OK", "text/html", "<html></html>", ""),
            MetaError::NotOfftray,
        ),
        (
            response(
                "200 OK",
                "application/json",
                &GOOD_META.replace("\"v1\"", "\"v2\""),
                "",
            ),
            MetaError::IncompatibleVersion {
                server: "v2".into(),
                app: "v1".into(),
            },
        ),
        (
            response(
                "302 Found",
                "text/plain",
                "",
                "location: https://elsewhere.example/\r\n",
            ),
            MetaError::Redirected,
        ),
        (
            response("404 Not Found", "text/plain", "nope", ""),
            MetaError::HttpStatus { status: 404 },
        ),
        (
            response(
                "200 OK",
                "application/json",
                &format!(
                    "{{\"product\":\"offtray\",\"x\":\"{}\"}}",
                    "a".repeat(70_000)
                ),
                "",
            ),
            MetaError::InvalidResponse,
        ),
    ];
    for (reply, expected) in cases {
        let port = plain_server(reply).await;
        assert_eq!(
            check(&format!("http://127.0.0.1:{port}"), &client).await,
            Err(expected.clone()),
            "{expected:?}"
        );
    }

    // Nothing listening.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    assert_eq!(
        check(&format!("http://127.0.0.1:{port}"), &client).await,
        Err(MetaError::Unreachable)
    );

    // Accepts but never answers.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = silent.accept().await {
            held.push(s);
        }
    });
    assert_eq!(
        check(&format!("http://127.0.0.1:{port}"), &client).await,
        Err(MetaError::Timeout)
    );
}

struct Pki {
    der: CertificateDer<'static>,
    params: CertificateParams,
    key: KeyPair,
}

fn pki() -> Pki {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "Offtray test CA (runtime, not trusted)");
    params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let now = time_now();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(30);
    let key = KeyPair::generate().unwrap();
    let cert = params.self_signed(&key).unwrap();
    Pki {
        der: cert.der().clone(),
        params,
        key,
    }
}

fn time_now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}

fn leaf(
    pki: &Pki,
    names: &[SanType],
    expired: bool,
) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.subject_alt_names = names.to_vec();
    params
        .distinguished_name
        .push(DnType::CommonName, "offtray-test-server");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let now = time_now();
    if expired {
        params.not_before = now - time::Duration::days(20);
        params.not_after = now - time::Duration::days(10);
    } else {
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(20);
    }
    let key = KeyPair::generate().unwrap();
    let issuer = rcgen::Issuer::from_params(&pki.params, &pki.key);
    let cert = params.signed_by(&key, &issuer).unwrap();
    (
        vec![cert.der().clone(), pki.der.clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )
}

/// HTTPS server on 127.0.0.1 answering `GOOD_META`; records the negotiated
/// key-exchange group.
async fn tls_server(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> (u16, Arc<Mutex<Vec<String>>>) {
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let groups = Arc::new(Mutex::new(Vec::new()));
    let seen = groups.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(s).await else {
                    return;
                };
                if let Some(g) = tls.get_ref().1.negotiated_key_exchange_group() {
                    seen.lock().unwrap().push(format!("{:?}", g.name()));
                }
                read_head(&mut tls).await;
                let _ = tls
                    .write_all(response("200 OK", "application/json", GOOD_META, "").as_bytes())
                    .await;
                let _ = tls.shutdown().await;
            });
        }
    });
    (port, groups)
}

fn ip_san() -> SanType {
    SanType::IpAddress(std::net::IpAddr::from([127, 0, 0, 1]))
}

#[tokio::test]
async fn https_with_runtime_ca_and_negatives() {
    let pki = pki();
    let trusting =
        http::remote_client_with_timeout(std::slice::from_ref(&pki.der), Duration::from_secs(3))
            .unwrap();
    let system_only = http::remote_client_with_timeout(&[], Duration::from_secs(3)).unwrap();

    // Valid chain to a trusted (test) root: OK, and hybrid PQ was negotiated.
    let (chain, key) = leaf(&pki, &[ip_san()], false);
    let (port, groups) = tls_server(chain, key).await;
    let url = format!("https://127.0.0.1:{port}");
    let meta = check(&url, &trusting).await;
    assert!(meta.is_ok(), "{meta:?}");
    assert_eq!(
        groups.lock().unwrap().first().map(String::as_str),
        Some("X25519MLKEM768")
    );

    // The same server without the test root: untrusted issuer.
    assert_eq!(
        check(&url, &system_only).await,
        Err(MetaError::Certificate {
            reason: CertificateProblem::UntrustedIssuer
        })
    );

    // Expired leaf.
    let (chain, key) = leaf(&pki, &[ip_san()], true);
    let (port, _) = tls_server(chain, key).await;
    assert_eq!(
        check(&format!("https://127.0.0.1:{port}"), &trusting).await,
        Err(MetaError::Certificate {
            reason: CertificateProblem::Expired
        })
    );

    // Certificate for another name.
    let (chain, key) = leaf(
        &pki,
        &[SanType::DnsName("other.test".try_into().unwrap())],
        false,
    );
    let (port, _) = tls_server(chain, key).await;
    assert_eq!(
        check(&format!("https://127.0.0.1:{port}"), &trusting).await,
        Err(MetaError::Certificate {
            reason: CertificateProblem::WrongName
        })
    );

    // A plain HTTP server on the port the client expects HTTPS on: it
    // answers the ClientHello with an HTTP 400, as real servers do.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(response("400 Bad Request", "text/plain", "bad request", "").as_bytes())
                .await;
            let _ = s.shutdown().await;
        }
    });
    let err = check(&format!("https://127.0.0.1:{port}"), &trusting)
        .await
        .unwrap_err();
    assert!(
        matches!(err, MetaError::Tls | MetaError::Unreachable),
        "{err:?}"
    );
}
