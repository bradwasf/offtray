//! Client-mode checks against the **real** `offtray-server` serving HTTPS
//! with its built-in TLS listener and a certificate from a CA generated at
//! runtime (never committed, never added to any trust store). Runs only when
//! `OFFTRAY_REAL_SERVER` names the binary (`scripts/test-client-mode.sh`
//! sets it); otherwise it returns at once.
//!
//! The test CA is trusted the only way the app's code allows: as an extra
//! root handed to the verifier (`http::tls_config`), which the app itself
//! never does. The name `mail.offtray.test` is resolved to 127.0.0.1 inside
//! the test client only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use offtray_desktop_core::connection::{
    CertificateProblem, MetaError, ServerMode, SetupState, check_server, parse_server_address,
};
use offtray_desktop_core::http;
use rcgen::{
    CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SanType,
};
use rustls::pki_types::CertificateDer;

const HOST: &str = "mail.offtray.test";

struct Server {
    child: Child,
    _dir: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(pid) = i32::try_from(self.child.id())
            && let Some(pid) = rustix::process::Pid::from_raw(pid)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Runtime CA and a leaf for `HOST`; returns the CA certificate.
fn write_pki(dir: &Path) -> (CertificateDer<'static>, PathBuf, PathBuf) {
    let now = time::OffsetDateTime::now_utc();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name
        .push(DnType::CommonName, "Offtray test CA (runtime, not trusted)");
    ca.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.not_before = now - time::Duration::days(1);
    ca.not_after = now + time::Duration::days(7);
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();

    let mut leaf = CertificateParams::new(Vec::<String>::new()).unwrap();
    leaf.subject_alt_names = vec![SanType::DnsName(HOST.try_into().unwrap())];
    leaf.distinguished_name.push(DnType::CommonName, HOST);
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf.not_before = now - time::Duration::days(1);
    leaf.not_after = now + time::Duration::days(7);
    let leaf_key = KeyPair::generate().unwrap();
    let issuer = rcgen::Issuer::from_params(&ca, &ca_key);
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();

    let cert = dir.join("chain.pem");
    let key = dir.join("key.pem");
    std::fs::write(&cert, format!("{}{}", leaf_cert.pem(), ca_cert.pem())).unwrap();
    std::fs::write(&key, leaf_key.serialize_pem()).unwrap();
    (ca_cert.der().clone(), cert, key)
}

fn start(program: &Path, port: u16, cert: &Path, key: &Path, dir: tempfile::TempDir) -> Server {
    let data = dir.path().join("data");
    let init = Command::new(program)
        .args(["init", "--key-files", "--listen"])
        .arg(format!("127.0.0.1:{port}"))
        .arg("--data-dir")
        .arg(&data)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(init.success(), "offtray-server init failed");
    let log = std::fs::File::create(dir.path().join("server.log")).unwrap();
    let child = Command::new(program)
        .arg("run")
        .arg("--data-dir")
        .arg(&data)
        .arg("--tls-cert")
        .arg(cert)
        .arg("--tls-key")
        .arg(key)
        .arg("--origin")
        .arg(format!("https://{HOST}:{port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap();
    Server { child, _dir: dir }
}

fn client(roots: &[CertificateDer<'static>], port: u16) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .tls_backend_preconfigured(http::tls_config(roots).unwrap())
        .resolve(HOST, SocketAddr::from(([127, 0, 0, 1], port)))
        .build()
        .unwrap()
}

#[tokio::test]
async fn meta_check_against_the_real_server_over_https() {
    let Some(program) = std::env::var_os("OFFTRAY_REAL_SERVER").map(PathBuf::from) else {
        return;
    };
    assert!(program.is_file(), "OFFTRAY_REAL_SERVER is not a file");
    let dir = tempfile::tempdir().unwrap();
    let (ca, cert, key) = write_pki(dir.path());
    let port = free_port();
    let _server = start(&program, port, &cert, &key, dir);

    let origin = parse_server_address(&format!("{HOST}:{port}")).unwrap();
    assert_eq!(origin.serialized(), format!("https://{HOST}:{port}"));
    let trusting = client(std::slice::from_ref(&ca), port);

    // Wait for the listener, then the check the setup UI makes.
    let deadline = Instant::now() + Duration::from_secs(20);
    let meta = loop {
        match check_server(&trusting, &origin, "v1").await {
            Ok(m) => break m,
            Err(MetaError::Unreachable) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            Err(e) => panic!("meta check failed: {e:?}"),
        }
    };
    assert_eq!(meta.product, "offtray");
    assert_eq!(meta.api_version, "v1");
    assert_ne!(meta.server_version, "");
    assert_eq!(meta.mode, ServerMode::Headless);
    assert_eq!(meta.setup, SetupState::NeedsOwner);
    assert!(meta.auth.enrollment_code);

    // The same server, verified by the system trust store only: refused,
    // with the specific reason (no way around it).
    let system_only = client(&[], port);
    assert_eq!(
        check_server(&system_only, &origin, "v1").await,
        Err(MetaError::Certificate {
            reason: CertificateProblem::UntrustedIssuer
        })
    );
    // The app requires its own API version.
    assert!(matches!(
        check_server(&trusting, &origin, "v2").await,
        Err(MetaError::IncompatibleVersion { .. })
    ));
    // The certificate is for the name, not for 127.0.0.1.
    let by_ip = parse_server_address(&format!("https://127.0.0.1:{port}")).unwrap();
    assert_eq!(
        check_server(&trusting, &by_ip, "v1").await,
        Err(MetaError::Certificate {
            reason: CertificateProblem::WrongName
        })
    );
    // Plain HTTP to the TLS listener does not produce a meta document.
    let plain = parse_server_address(&format!("http://127.0.0.1:{port}")).unwrap();
    let err = check_server(&http::remote_client(&[]).unwrap(), &plain, "v1")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            MetaError::Unreachable
                | MetaError::InvalidResponse
                | MetaError::HttpStatus { .. }
                | MetaError::NotOfftray
        ),
        "{err:?}"
    );
}
