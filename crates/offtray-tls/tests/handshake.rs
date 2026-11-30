//! Real handshakes against local Rustls servers with certificates generated
//! at test time. Nothing here touches the network beyond 127.0.0.1.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines
)]

use std::net::SocketAddr;
use std::sync::Arc;

use offtray_tls::{
    CertificateProblem, ClientTls, TlsError, crypto_provider, describe, server_config, server_name,
};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};
use rustls::{ServerConfig, SupportedProtocolVersion};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const HOST: &str = "imap.example.test";

struct Ca {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl Ca {
    fn new(name: &str) -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        Self { issuer }
    }

    fn pem(&self) -> String {
        self.issuer.pem()
    }
}

struct Leaf {
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    chain_pem: String,
    key_pem: String,
}

#[derive(Clone, Copy)]
enum Variant {
    Valid,
    Expired,
    WrongHostname,
    SelfSigned,
}

fn leaf(ca: &Ca, variant: Variant, names: &[&str]) -> Leaf {
    let names: Vec<String> = match variant {
        Variant::WrongHostname => vec!["unrelated.example.invalid".to_owned()],
        _ => names.iter().map(|s| (*s).to_owned()).collect(),
    };
    let mut params = CertificateParams::new(names).unwrap();
    if matches!(variant, Variant::Expired) {
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2021, 1, 1);
    }
    let key = KeyPair::generate().unwrap();
    let cert = match variant {
        Variant::SelfSigned => params.self_signed(&key).unwrap(),
        _ => params.signed_by(&key, &ca.issuer).unwrap(),
    };
    let key_pem = key.serialize_pem();
    Leaf {
        chain: vec![cert.der().clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        chain_pem: cert.pem(),
        key_pem,
    }
}

fn custom_server(
    leaf: &Leaf,
    groups: Vec<&'static dyn SupportedKxGroup>,
    versions: &[&'static SupportedProtocolVersion],
) -> Arc<ServerConfig> {
    let provider = CryptoProvider {
        kx_groups: groups,
        ..aws_lc_rs::default_provider()
    };
    Arc::new(
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(leaf.chain.clone(), leaf.key.clone_key())
            .unwrap(),
    )
}

/// Accepts one connection, completes the handshake, sends one byte and
/// returns the server-side TLS description.
async fn serve_once(
    config: Arc<ServerConfig>,
) -> (
    SocketAddr,
    tokio::task::JoinHandle<Option<offtray_contracts::capabilities::TlsInfo>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = tokio_rustls::TlsAcceptor::from(config)
            .accept(tcp)
            .await
            .ok()?;
        let info = describe(tls.get_ref().1);
        tls.write_all(b"!").await.ok()?;
        tls.flush().await.ok()?;
        let mut buf = [0u8; 1];
        let _ = tls.read(&mut buf).await;
        info
    });
    (addr, task)
}

async fn connect(
    client: &ClientTls,
    addr: SocketAddr,
    name: &str,
) -> Result<offtray_contracts::capabilities::TlsInfo, TlsError> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut tls = client.connect(server_name(name)?, tcp).await?;
    let mut buf = [0u8; 1];
    tls.read_exact(&mut buf).await.unwrap();
    let info = describe(tls.get_ref().1).unwrap();
    tls.shutdown().await.ok();
    Ok(info)
}

#[tokio::test]
async fn hybrid_group_is_negotiated_and_reported_on_both_sides() {
    let ca = Ca::new("Test CA");
    let leaf = leaf(&ca, Variant::Valid, &[HOST]);
    let config = server_config(&leaf.chain_pem, &leaf.key_pem, &[b"h2"]).unwrap();
    assert_eq!(config.alpn_protocols, vec![b"h2".to_vec()]);
    let (addr, server) = serve_once(config).await;
    let client = ClientTls::new(Some(&ca.pem())).unwrap();
    let info = connect(&client, addr, HOST).await.unwrap();
    assert_eq!(info.protocol, "TLSv1.3");
    assert!(info.cipher.starts_with("TLS_AES_") || info.cipher.starts_with("TLS_CHACHA20"));
    assert_eq!(info.key_exchange_group.as_deref(), Some("X25519MLKEM768"));
    assert!(info.post_quantum);
    let server_info = server.await.unwrap().unwrap();
    assert_eq!(
        server_info.key_exchange_group.as_deref(),
        Some("X25519MLKEM768")
    );
    assert!(server_info.post_quantum);
}

#[tokio::test]
async fn classical_x25519_fallback_is_reported_as_not_post_quantum() {
    let ca = Ca::new("Test CA");
    let leaf = leaf(&ca, Variant::Valid, &[HOST]);
    let config = custom_server(
        &leaf,
        vec![aws_lc_rs::kx_group::X25519],
        &[&rustls::version::TLS13],
    );
    let (addr, _server) = serve_once(config).await;
    let info = connect(&ClientTls::new(Some(&ca.pem())).unwrap(), addr, HOST)
        .await
        .unwrap();
    assert_eq!(info.protocol, "TLSv1.3");
    assert_eq!(info.key_exchange_group.as_deref(), Some("X25519"));
    assert!(!info.post_quantum);
}

#[tokio::test]
async fn tls12_p256_server_is_accepted_and_reported() {
    let ca = Ca::new("Test CA");
    let leaf = leaf(&ca, Variant::Valid, &[HOST]);
    let config = custom_server(
        &leaf,
        vec![aws_lc_rs::kx_group::SECP256R1],
        &[&rustls::version::TLS12],
    );
    let (addr, _server) = serve_once(config).await;
    let info = connect(&ClientTls::new(Some(&ca.pem())).unwrap(), addr, HOST)
        .await
        .unwrap();
    assert_eq!(info.protocol, "TLSv1.2");
    assert!(
        info.cipher.starts_with("TLS_ECDHE_ECDSA_WITH_"),
        "{}",
        info.cipher
    );
    assert_eq!(info.key_exchange_group.as_deref(), Some("secp256r1"));
    assert!(!info.post_quantum);
}

#[tokio::test]
async fn server_without_an_acceptable_group_is_refused() {
    let ca = Ca::new("Test CA");
    let leaf = leaf(&ca, Variant::Valid, &[HOST]);
    for versions in [
        &[&rustls::version::TLS13][..],
        &[&rustls::version::TLS12][..],
    ] {
        let config = custom_server(&leaf, vec![aws_lc_rs::kx_group::SECP384R1], versions);
        let (addr, _server) = serve_once(config).await;
        let err = connect(&ClientTls::new(Some(&ca.pem())).unwrap(), addr, HOST)
            .await
            .unwrap_err();
        assert!(matches!(err, TlsError::Negotiation(_)), "{err:?}");
        assert!(!err.is_transport());
    }
}

/// A peer that answers the `ClientHello` with a TLS 1.0 or 1.1 `ServerHello`.
#[tokio::test]
async fn tls10_and_tls11_servers_are_refused() {
    for minor in [0x01u8, 0x02] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = tcp.read(&mut buf).await;
            // ServerHello: version 3.minor, 32-byte random, empty session id,
            // TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA, no compression.
            let mut hello = vec![0x03, minor];
            hello.extend_from_slice(&[7u8; 32]);
            hello.extend_from_slice(&[0x00, 0xc0, 0x13, 0x00]);
            let mut handshake = vec![0x02, 0x00, 0x00, u8::try_from(hello.len()).unwrap()];
            handshake.extend_from_slice(&hello);
            let mut record = vec![
                0x16,
                0x03,
                minor,
                0x00,
                u8::try_from(handshake.len()).unwrap(),
            ];
            record.extend_from_slice(&handshake);
            let _ = tcp.write_all(&record).await;
            let _ = tcp.read(&mut buf).await;
        });
        let ca = Ca::new("Test CA");
        let err = connect(&ClientTls::new(Some(&ca.pem())).unwrap(), addr, HOST)
            .await
            .unwrap_err();
        assert!(matches!(err, TlsError::Negotiation(_)), "{err:?}");
    }
}

#[tokio::test]
async fn certificate_failures_fail_closed() {
    let ca = Ca::new("Test CA");
    let other_ca = Ca::new("Other CA");
    let cases = [
        (
            leaf(&ca, Variant::Expired, &[HOST]),
            CertificateProblem::Expired,
        ),
        (
            leaf(&ca, Variant::WrongHostname, &[HOST]),
            CertificateProblem::NotValidForName,
        ),
        (
            leaf(&other_ca, Variant::Valid, &[HOST]),
            CertificateProblem::UnknownIssuer,
        ),
        (
            leaf(&ca, Variant::SelfSigned, &[HOST]),
            CertificateProblem::UnknownIssuer,
        ),
    ];
    for (leaf, problem) in cases {
        let config = server_config(&leaf.chain_pem, &leaf.key_pem, &[]).unwrap();
        let (addr, _server) = serve_once(config).await;
        let err = connect(&ClientTls::new(Some(&ca.pem())).unwrap(), addr, HOST)
            .await
            .unwrap_err();
        assert_eq!(err, TlsError::Certificate(problem));
        assert!(err.diagnostic().starts_with("tls:cert-"));
    }
}

#[tokio::test]
async fn private_ca_is_trusted_only_when_supplied_and_hostname_is_still_enforced() {
    let ca = Ca::new("Private CA");
    let leaf = leaf(&ca, Variant::Valid, &[HOST]);
    let config = server_config(&leaf.chain_pem, &leaf.key_pem, &[]).unwrap();

    let (addr, _s) = serve_once(Arc::clone(&config)).await;
    let without = connect(&ClientTls::new(None).unwrap(), addr, HOST).await;
    assert_eq!(
        without.unwrap_err(),
        TlsError::Certificate(CertificateProblem::UnknownIssuer)
    );

    let with = ClientTls::new(Some(&ca.pem())).unwrap();
    let (addr, _s) = serve_once(Arc::clone(&config)).await;
    assert!(connect(&with, addr, HOST).await.is_ok());

    let (addr, _s) = serve_once(config).await;
    assert_eq!(
        connect(&with, addr, "smtp.example.test").await.unwrap_err(),
        TlsError::Certificate(CertificateProblem::NotValidForName)
    );
}

#[tokio::test]
async fn ip_address_names_are_verified_against_ip_sans() {
    let ca = Ca::new("Private CA");
    let leaf = leaf(&ca, Variant::Valid, &["127.0.0.1"]);
    let config = server_config(&leaf.chain_pem, &leaf.key_pem, &[]).unwrap();
    let client = ClientTls::new(Some(&ca.pem())).unwrap();
    let (addr, _s) = serve_once(Arc::clone(&config)).await;
    assert!(connect(&client, addr, "127.0.0.1").await.is_ok());
    let (addr, _s) = serve_once(config).await;
    assert!(connect(&client, addr, "127.0.0.2").await.is_err());
}

#[tokio::test]
async fn built_in_listener_is_tls13_only() {
    let ca = Ca::new("Test CA");
    let leaf = leaf(&ca, Variant::Valid, &[HOST]);
    let config = server_config(&leaf.chain_pem, &leaf.key_pem, &[]).unwrap();
    let (addr, _s) = serve_once(config).await;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.issuer.der().clone()).unwrap();
    let tls12_only = rustls::ClientConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let result = tokio_rustls::TlsConnector::from(Arc::new(tls12_only))
        .connect(server_name(HOST).unwrap(), tcp)
        .await;
    assert!(result.is_err());
}

#[test]
fn server_config_rejects_bad_identity() {
    assert_eq!(
        server_config("nope", "nope", &[]).unwrap_err(),
        TlsError::InvalidIdentity
    );
}
