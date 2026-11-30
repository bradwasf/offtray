//! Offtray's TLS policy, shared by every component that opens or accepts a
//! TLS connection (provider adapters, the built-in HTTPS listener, the
//! desktop app).
//!
//! # Policy
//!
//! - Rustls with the AWS-LC cryptographic provider only.
//! - Client: TLS 1.2 minimum, TLS 1.3 preferred; key-exchange groups in the
//!   order [`KEY_EXCHANGE_GROUPS`] (`X25519MLKEM768`, `X25519`, `secp256r1`);
//!   forward-secret AEAD suites only (the AWS-LC defaults).
//! - Server: TLS 1.3 only, same group order.
//! - Certificate chain and hostname verification are always on. Trust comes
//!   from the operating system's root store ([`rustls_native_certs`]) plus,
//!   optionally, owner-supplied PEM CAs. That is the only trust
//!   customization; this crate has no API that disables or relaxes
//!   verification.
//! - [`describe`] reports the negotiated protocol, cipher suite and group,
//!   with `post_quantum` true exactly when a hybrid ML-KEM group was used.

use std::fmt;
use std::io;
use std::sync::{Arc, OnceLock};

use offtray_contracts::capabilities::TlsInfo;
use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};
use rustls::{
    CertificateError, ClientConfig, CommonState, NamedGroup, ProtocolVersion, RootCertStore,
    ServerConfig,
};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};

pub use tokio_rustls::client::TlsStream as ClientTlsStream;

/// Key-exchange groups in preference order (names as Rustls reports them).
pub const KEY_EXCHANGE_GROUPS: [&str; 3] = ["X25519MLKEM768", "X25519", "secp256r1"];

/// Hybrid post-quantum groups. `post_quantum` is reported only for these.
/// `SecP384r1MLKEM1024` (0x11ed) has no Rustls name yet and is matched by
/// code point.
fn is_hybrid(group: NamedGroup) -> bool {
    matches!(
        group,
        NamedGroup::X25519MLKEM768 | NamedGroup::secp256r1MLKEM768
    ) || u16::from(group) == 0x11ed
}

/// Upper bound for an owner-supplied CA bundle (matches the API contract).
pub const MAX_EXTRA_CA_PEM_LEN: usize = 65_536;

/* ------------------------------------------------------------------ errors */

/// Which check a peer certificate failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CertificateProblem {
    Expired,
    NotYetValid,
    NotValidForName,
    UnknownIssuer,
    Revoked,
    Other,
}

/// A TLS configuration or handshake failure. `Display` is display-safe and
/// never contains peer data; [`TlsError::diagnostic`] is a short code for logs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TlsError {
    #[error("the supplied CA certificates are not valid PEM certificates")]
    InvalidExtraCa,
    #[error("no trusted root certificates are available on this system")]
    NoTrustRoots,
    #[error("the server name is not a valid DNS name or IP address")]
    InvalidServerName,
    #[error("the server certificate was rejected")]
    Certificate(CertificateProblem),
    /// Protocol negotiation failed: no common version, group or cipher suite,
    /// a fatal alert, or a peer that does not speak TLS.
    #[error("a secure connection could not be negotiated")]
    Negotiation(&'static str),
    /// The transport failed during the handshake (reset, closed, timed out).
    #[error("the connection failed during the TLS handshake")]
    Io(io::ErrorKind),
    #[error("the certificate or private key is invalid")]
    InvalidIdentity,
    #[error("the TLS configuration could not be built")]
    Config,
}

impl TlsError {
    /// Short, log-safe code such as `tls:cert-expired`.
    pub fn diagnostic(&self) -> String {
        match self {
            Self::InvalidExtraCa => "tls:extra-ca-invalid".to_owned(),
            Self::NoTrustRoots => "tls:no-roots".to_owned(),
            Self::InvalidServerName => "tls:server-name".to_owned(),
            Self::Certificate(p) => format!(
                "tls:cert-{}",
                match p {
                    CertificateProblem::Expired => "expired",
                    CertificateProblem::NotYetValid => "not-yet-valid",
                    CertificateProblem::NotValidForName => "name-mismatch",
                    CertificateProblem::UnknownIssuer => "unknown-issuer",
                    CertificateProblem::Revoked => "revoked",
                    CertificateProblem::Other => "invalid",
                }
            ),
            Self::Negotiation(code) => format!("tls:{code}"),
            Self::Io(kind) => format!("tls:io:{kind:?}"),
            Self::InvalidIdentity => "tls:identity".to_owned(),
            Self::Config => "tls:config".to_owned(),
        }
    }

    /// True when the failure is a transport problem (the peer may be fine);
    /// everything else is a TLS policy or certificate failure.
    pub const fn is_transport(&self) -> bool {
        matches!(self, Self::Io(_))
    }

    /// Classifies a Rustls error.
    pub fn from_rustls(error: &rustls::Error) -> Self {
        use rustls::Error as E;
        match error {
            E::InvalidCertificate(c) => Self::Certificate(certificate_problem(c)),
            E::NoCertificatesPresented => Self::Certificate(CertificateProblem::Other),
            E::AlertReceived(alert) => Self::Negotiation(match alert {
                rustls::AlertDescription::ProtocolVersion => "alert-protocol-version",
                rustls::AlertDescription::HandshakeFailure => "alert-handshake-failure",
                rustls::AlertDescription::InsufficientSecurity => "alert-insufficient-security",
                rustls::AlertDescription::BadCertificate
                | rustls::AlertDescription::UnknownCA
                | rustls::AlertDescription::CertificateUnknown => "alert-certificate",
                _ => "alert",
            }),
            E::PeerIncompatible(_) => Self::Negotiation("peer-incompatible"),
            E::PeerMisbehaved(_) => Self::Negotiation("peer-misbehaved"),
            E::InvalidMessage(_)
            | E::InappropriateMessage { .. }
            | E::InappropriateHandshakeMessage { .. } => Self::Negotiation("invalid-message"),
            E::DecryptError => Self::Negotiation("decrypt"),
            _ => Self::Negotiation("error"),
        }
    }

    /// Classifies an I/O error returned by a Tokio-Rustls handshake.
    pub fn from_io(error: &io::Error) -> Self {
        if let Some(inner) = error.get_ref()
            && let Some(rustls_error) = inner.downcast_ref::<rustls::Error>()
        {
            return Self::from_rustls(rustls_error);
        }
        if error.kind() == io::ErrorKind::InvalidData {
            // Tokio-Rustls reports malformed records (e.g. a plaintext peer) this way.
            return Self::Negotiation("invalid-data");
        }
        Self::Io(error.kind())
    }
}

fn certificate_problem(error: &CertificateError) -> CertificateProblem {
    match error {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            CertificateProblem::Expired
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            CertificateProblem::NotYetValid
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            CertificateProblem::NotValidForName
        }
        CertificateError::UnknownIssuer => CertificateProblem::UnknownIssuer,
        CertificateError::Revoked => CertificateProblem::Revoked,
        _ => CertificateProblem::Other,
    }
}

/* ---------------------------------------------------------------- provider */

/// The AWS-LC provider restricted to the policy's groups and AEAD suites.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(|| {
        let kx_groups: Vec<&'static dyn SupportedKxGroup> = vec![
            aws_lc_rs::kx_group::X25519MLKEM768,
            aws_lc_rs::kx_group::X25519,
            aws_lc_rs::kx_group::SECP256R1,
        ];
        Arc::new(CryptoProvider {
            // TLS 1.3 suites, then ECDHE + AEAD suites for TLS 1.2.
            cipher_suites: aws_lc_rs::DEFAULT_CIPHER_SUITES.to_vec(),
            kx_groups,
            ..aws_lc_rs::default_provider()
        })
    }))
}

/* ------------------------------------------------------------------ client */

/// The operating system's root certificates, loaded once per process.
/// Unreadable entries are skipped; an empty store is reported by
/// [`ClientTls::new`] when no extra CA is supplied either.
fn system_roots() -> &'static [CertificateDer<'static>] {
    static ROOTS: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    ROOTS.get_or_init(|| rustls_native_certs::load_native_certs().certs)
}

/// Parses an owner-supplied PEM bundle. Every PEM block must be a valid
/// certificate and there must be at least one.
pub fn parse_ca_pem(pem: &str) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    if pem.len() > MAX_EXTRA_CA_PEM_LEN {
        return Err(TlsError::InvalidExtraCa);
    }
    let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| TlsError::InvalidExtraCa)?;
    if certs.is_empty() {
        return Err(TlsError::InvalidExtraCa);
    }
    Ok(certs)
}

/// Converts a configured host (DNS name or IP literal) to the name the
/// certificate is verified against.
pub fn server_name(host: &str) -> Result<ServerName<'static>, TlsError> {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    ServerName::try_from(trimmed.to_owned()).map_err(|_| TlsError::InvalidServerName)
}

/// Client-side TLS policy for outbound connections (IMAP, SMTP, HTTPS APIs).
#[derive(Clone)]
pub struct ClientTls {
    config: Arc<ClientConfig>,
}

impl fmt::Debug for ClientTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientTls").finish_non_exhaustive()
    }
}

impl ClientTls {
    /// Policy client configuration trusting the system roots plus
    /// `extra_ca_pem` (owner-supplied CAs for a private server), if any.
    pub fn new(extra_ca_pem: Option<&str>) -> Result<Self, TlsError> {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(system_roots().iter().cloned());
        if let Some(pem) = extra_ca_pem.filter(|p| !p.trim().is_empty()) {
            for cert in parse_ca_pem(pem)? {
                roots.add(cert).map_err(|_| TlsError::InvalidExtraCa)?;
            }
        }
        if roots.is_empty() {
            return Err(TlsError::NoTrustRoots);
        }
        let config = ClientConfig::builder_with_provider(crypto_provider())
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|_| TlsError::Config)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            config: Arc::new(config),
        })
    }

    /// The Rustls configuration, e.g. for an HTTP client.
    pub fn rustls_config(&self) -> Arc<ClientConfig> {
        Arc::clone(&self.config)
    }

    /// Performs the handshake over `io` (an already connected transport,
    /// typically to a pre-validated address) and verifies the certificate
    /// against `server_name` (the configured host, not the address).
    pub async fn connect<IO>(
        &self,
        server_name: ServerName<'static>,
        io: IO,
    ) -> Result<ClientTlsStream<IO>, TlsError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        tokio_rustls::TlsConnector::from(Arc::clone(&self.config))
            .connect(server_name, io)
            .await
            .map_err(|e| TlsError::from_io(&e))
    }
}

/* ------------------------------------------------------------------ server */

/// Server configuration for the built-in HTTPS listener: TLS 1.3 only, the
/// policy's group order, the owner's certificate chain and private key (PEM),
/// no client authentication, and the given ALPN protocols.
pub fn server_config(
    certificate_chain_pem: &str,
    private_key_pem: &str,
    alpn_protocols: &[&[u8]],
) -> Result<Arc<ServerConfig>, TlsError> {
    let chain = CertificateDer::pem_slice_iter(certificate_chain_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| TlsError::InvalidIdentity)?;
    if chain.is_empty() {
        return Err(TlsError::InvalidIdentity);
    }
    let key = PrivateKeyDer::from_pem_slice(private_key_pem.as_bytes())
        .map_err(|_| TlsError::InvalidIdentity)?;
    let mut config = ServerConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| TlsError::Config)?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|_| TlsError::InvalidIdentity)?;
    config.alpn_protocols = alpn_protocols.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(config))
}

/* ---------------------------------------------------------------- describe */

/// Negotiated transport security of an established connection (client or
/// server side). `None` before the handshake completed.
pub fn describe(state: &CommonState) -> Option<TlsInfo> {
    let protocol = match state.protocol_version()? {
        ProtocolVersion::TLSv1_3 => "TLSv1.3".to_owned(),
        ProtocolVersion::TLSv1_2 => "TLSv1.2".to_owned(),
        other => other.as_str().unwrap_or("unknown").to_owned(),
    };
    let suite = state.negotiated_cipher_suite()?.suite();
    let cipher = suite.as_str().map_or_else(
        || "unknown".to_owned(),
        // IANA names: TLS13_AES_256_GCM_SHA384 -> TLS_AES_256_GCM_SHA384.
        |name| {
            name.strip_prefix("TLS13_")
                .map_or_else(|| name.to_owned(), |rest| format!("TLS_{rest}"))
        },
    );
    let group = state
        .negotiated_key_exchange_group()
        .map(SupportedKxGroup::name);
    Some(TlsInfo {
        protocol,
        cipher,
        key_exchange_group: group
            .map(|g| g.as_str().map_or_else(|| format!("{g:?}"), str::to_owned)),
        post_quantum: group.is_some_and(is_hybrid),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_offers_exactly_the_policy_groups_in_order() {
        let names: Vec<String> = crypto_provider()
            .kx_groups
            .iter()
            .map(|g| g.name().as_str().unwrap_or("?").to_owned())
            .collect();
        assert_eq!(names, KEY_EXCHANGE_GROUPS);
    }

    #[test]
    fn rejects_invalid_extra_ca() {
        assert_eq!(parse_ca_pem("not pem"), Err(TlsError::InvalidExtraCa));
        assert_eq!(
            parse_ca_pem("-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n"),
            Err(TlsError::InvalidExtraCa)
        );
        assert!(ClientTls::new(Some("garbage")).is_err());
    }

    #[test]
    fn server_names() {
        assert!(server_name("imap.example.test").is_ok());
        assert!(server_name("192.0.2.1").is_ok());
        assert!(server_name("[2001:db8::1]").is_ok());
        assert_eq!(server_name("bad name"), Err(TlsError::InvalidServerName));
    }
}
