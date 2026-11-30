//! HTTP clients. TLS is Rustls with the AWS-LC provider; key exchange
//! prefers the hybrid post-quantum group `X25519MLKEM768`, then `X25519`,
//! then `P-256`. Certificates are verified by the operating system's trust
//! evaluation (`rustls-platform-verifier`, i.e. `SecTrust` on macOS), so a
//! CA the owner installed for a private reverse proxy is honoured. There is
//! no option to accept invalid certificates. No proxies, no redirects, no
//! cookie store, bounded timeouts.

use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::CertificateDer;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The client's key-exchange preference, most preferred first.
pub fn kx_groups() -> Vec<&'static dyn rustls::crypto::SupportedKxGroup> {
    vec![
        aws_lc_rs::kx_group::X25519MLKEM768,
        aws_lc_rs::kx_group::X25519,
        aws_lc_rs::kx_group::SECP256R1,
    ]
}

/// The AWS-LC provider with the key-exchange preference above.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: kx_groups(),
        ..aws_lc_rs::default_provider()
    })
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("TLS configuration: {0}")]
    Tls(String),
    #[error("HTTP client: {0}")]
    Build(String),
}

/// TLS 1.3 and 1.2, platform verification, plus `extra_roots` (tests only:
/// a runtime-generated test CA; never a way to skip verification).
pub fn tls_config(
    extra_roots: &[CertificateDer<'static>],
) -> Result<rustls::ClientConfig, ClientError> {
    let provider = crypto_provider();
    let verifier = if extra_roots.is_empty() {
        rustls_platform_verifier::Verifier::new(provider.clone())
    } else {
        rustls_platform_verifier::Verifier::new_with_extra_roots(
            extra_roots.iter().cloned(),
            provider.clone(),
        )
    }
    .map_err(|e| ClientError::Tls(e.to_string()))?;
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| ClientError::Tls(e.to_string()))?
        .dangerous() // a custom *verifying* verifier: the platform's trust evaluation
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(config)
}

fn base_builder(timeout: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT.min(timeout))
        .timeout(timeout)
        .pool_max_idle_per_host(1)
        .pool_idle_timeout(Duration::from_secs(30))
        .user_agent(concat!("Offtray-Desktop/", env!("CARGO_PKG_VERSION")))
}

/// Client for checking servers the owner hosts elsewhere.
pub fn remote_client(
    extra_roots: &[CertificateDer<'static>],
) -> Result<reqwest::Client, ClientError> {
    remote_client_with_timeout(extra_roots, REQUEST_TIMEOUT)
}

/// [`remote_client`] with a different overall timeout.
pub fn remote_client_with_timeout(
    extra_roots: &[CertificateDer<'static>],
    timeout: Duration,
) -> Result<reqwest::Client, ClientError> {
    base_builder(timeout)
        .tls_backend_preconfigured(tls_config(extra_roots)?)
        .build()
        .map_err(|e| ClientError::Build(e.to_string()))
}

/// Client for the local server on `127.0.0.1` (plain HTTP; never leaves the
/// machine).
pub fn loopback_client() -> Result<reqwest::Client, ClientError> {
    base_builder(REQUEST_TIMEOUT)
        .http1_only()
        .build()
        .map_err(|e| ClientError::Build(e.to_string()))
}

/// Walks an error's source chain, including errors wrapped in `io::Error`.
pub fn find_cause<'a, T: std::error::Error + 'static>(
    err: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    let mut depth = 0;
    while let Some(e) = current {
        if let Some(found) = e.downcast_ref::<T>() {
            return Some(found);
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>()
            && let Some(inner) = io.get_ref()
        {
            if let Some(found) = inner.downcast_ref::<T>() {
                return Some(found);
            }
            if let Some(found) = find_cause::<T>(inner) {
                return Some(found);
            }
        }
        depth += 1;
        if depth > 16 {
            return None;
        }
        current = e.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_post_quantum_is_preferred() {
        let names: Vec<_> = crypto_provider()
            .kx_groups
            .iter()
            .map(|g| g.name())
            .collect();
        assert_eq!(
            names,
            [
                rustls::NamedGroup::X25519MLKEM768,
                rustls::NamedGroup::X25519,
                rustls::NamedGroup::secp256r1
            ]
        );
        assert!(remote_client(&[]).is_ok());
        assert!(loopback_client().is_ok());
    }
}
