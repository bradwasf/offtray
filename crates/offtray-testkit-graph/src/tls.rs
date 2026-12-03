//! The fake's HTTPS mode: a CA and a server certificate generated at run
//! time with `rcgen` (nothing is committed), served with the Offtray TLS
//! policy (TLS 1.3, `X25519MLKEM768` preferred) or a classical-only variant.

use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use rustls::ServerConfig;
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// Which certificate the fake presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CertKind {
    /// Valid for the host name, issued by the CA returned by `ca_pem()`.
    #[default]
    Valid,
    /// Expired in 2021.
    Expired,
    /// Valid, but for another host name.
    WrongHost,
    /// Issued by a CA other than the one `ca_pem()` returns.
    UntrustedCa,
    /// Self-signed for the host name.
    SelfSigned,
}

/// Key-exchange groups the fake offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KxGroups {
    /// Offtray's server policy (`offtray_tls::server_config`): `X25519MLKEM768` first.
    #[default]
    Policy,
    /// Classical `X25519` only (to observe `post_quantum: false`).
    ClassicalX25519,
}

/// HTTPS mode options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsOptions {
    /// Host name the certificate names (use a `.test` name).
    pub host: String,
    pub cert: CertKind,
    pub groups: KxGroups,
}

impl TlsOptions {
    pub fn valid(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            cert: CertKind::Valid,
            groups: KxGroups::Policy,
        }
    }
}

fn ca(name: &str) -> Result<CertifiedIssuer<'static, KeyPair>, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    CertifiedIssuer::self_signed(params, KeyPair::generate()?)
}

/// Builds the server configuration and returns it with the CA PEM a client
/// should trust.
pub fn server_config(options: &TlsOptions) -> Result<(Arc<ServerConfig>, String), String> {
    let err = |e: rcgen::Error| format!("certificate generation failed: {e}");
    let trusted = ca("Offtray fake Microsoft Graph test CA").map_err(err)?;
    let other = ca("Offtray fake untrusted CA").map_err(err)?;
    let names = match options.cert {
        CertKind::WrongHost => vec!["unrelated.example.invalid".to_owned()],
        _ => vec![options.host.clone()],
    };
    let mut params = CertificateParams::new(names).map_err(err)?;
    if options.cert == CertKind::Expired {
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2021, 1, 1);
    }
    let key = KeyPair::generate().map_err(err)?;
    let cert = match options.cert {
        CertKind::SelfSigned => params.self_signed(&key),
        CertKind::UntrustedCa => params.signed_by(&key, &other),
        _ => params.signed_by(&key, &trusted),
    }
    .map_err(err)?;
    let chain_pem = cert.pem();
    let key_pem = key.serialize_pem();
    let config = match options.groups {
        KxGroups::Policy => offtray_tls::server_config(&chain_pem, &key_pem, &[b"http/1.1"])
            .map_err(|e| format!("server config: {e}"))?,
        KxGroups::ClassicalX25519 => {
            let provider = CryptoProvider {
                kx_groups: vec![aws_lc_rs::kx_group::X25519],
                ..aws_lc_rs::default_provider()
            };
            let chain = CertificateDer::pem_slice_iter(chain_pem.as_bytes())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("chain: {e}"))?;
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|e| format!("key: {e}"))?;
            let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(|e| format!("versions: {e}"))?
                .with_no_client_auth()
                .with_single_cert(chain, key)
                .map_err(|e| format!("cert: {e}"))?;
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Arc::new(config)
        }
    };
    Ok((config, trusted.pem()))
}
