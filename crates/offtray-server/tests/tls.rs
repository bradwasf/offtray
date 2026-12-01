//! The built-in HTTPS listener: TLS 1.3 with the hybrid post-quantum group,
//! a registered origin, `Secure` + `__Host-` cookies and HSTS.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::http::{Req, parse_response};
use common::{Options, TestServer};
use offtray_contracts::api::UpdateHostConfig;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const NAME: &str = "mail.example.test";

fn identity() -> (String, String, String) {
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name
        .push(DnType::CommonName, "Synthetic test CA");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec![NAME.to_owned()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    (issuer.pem(), cert.pem(), key.serialize_pem())
}

async fn https(
    port: u16,
    ca: &str,
    req: &Req,
) -> (common::http::Resp, offtray_contracts::capabilities::TlsInfo) {
    let client = offtray_tls::ClientTls::new(Some(ca)).unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut tls = client
        .connect(offtray_tls::server_name(NAME).unwrap(), tcp)
        .await
        .unwrap();
    tls.write_all(&req.bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = tls.read_to_end(&mut buf).await;
    let info = offtray_tls::describe(tls.get_ref().1).unwrap();
    (parse_response(&buf), info)
}

#[tokio::test]
async fn builtin_https_listener() {
    let (ca, chain, key) = identity();
    let server = TestServer::with(Options {
        tls: Some((chain, key)),
        origins: Some(UpdateHostConfig {
            origins: vec![format!("https://{NAME}")],
            relying_party_id: Some(NAME.to_owned()),
        }),
        ..Options::default()
    })
    .await;
    // The default port (443) form of the Host header is accepted.
    let origin = format!("https://{NAME}");
    let get = |path: &str| {
        Req::new("GET", path)
            .header("Host", NAME)
            .header("Sec-Fetch-Site", "same-origin")
    };
    let (r, info) = https(server.port, &ca, &get("/healthz")).await;
    assert_eq!(r.status, 200);
    assert_eq!(info.protocol, "TLSv1.3");
    assert_eq!(info.key_exchange_group.as_deref(), Some("X25519MLKEM768"));
    assert!(info.post_quantum);
    assert_eq!(
        r.header("strict-transport-security"),
        Some("max-age=31536000")
    );

    let (r, _) = https(server.port, &ca, &get("/api/v1/meta")).await;
    assert_eq!(r.json()["auth"]["passkeysAvailable"], true);

    let code = server.setup_code().await;
    let enroll = Req::new("POST", "/api/v1/auth/enroll")
        .header("Host", NAME)
        .header("Origin", &origin)
        .json(&json!({ "code": code, "deviceName": "Laptop" }));
    let (r, _) = https(server.port, &ca, &enroll).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let cookie = r.header("set-cookie").unwrap();
    assert!(cookie.starts_with("__Host-offtray_session="), "{cookie}");
    assert!(cookie.contains("; Secure") && !cookie.contains("Domain"));

    // Plain HTTP on the TLS port gets nothing.
    let plain = common::http::send_raw(server.addr, &get("/healthz").bytes()).await;
    assert_ne!(plain.status, 200);
    server.stop().await;
}
