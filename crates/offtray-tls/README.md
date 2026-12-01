# offtray-tls

Offtray's TLS policy in one place, for every component that opens or
accepts TLS: provider adapters (IMAP, SMTP, later the Gmail API client), the
server's built-in HTTPS listener and the desktop app. Rustls with the
AWS-LC provider only; no OpenSSL, no `native-tls`, no `ring`.

## Policy

|                        | Client (outbound)                                              | Server (built-in HTTPS listener)  |
| ---------------------- | -------------------------------------------------------------- | --------------------------------- |
| Versions               | TLS 1.2 minimum, TLS 1.3 preferred                             | TLS 1.3 only                      |
| Key exchange, in order | `X25519MLKEM768`, `X25519`, `secp256r1`                        | same                              |
| Cipher suites          | AWS-LC defaults: TLS 1.3 AEAD suites, ECDHE + AEAD for TLS 1.2 | TLS 1.3 AEAD suites               |
| Verification           | chain and host name, always on                                 | no client certificates            |
| Trust                  | OS root store + optional owner-supplied PEM CAs                | owner's certificate and key (PEM) |

The hybrid group is set explicitly (`crypto_provider()` builds an AWS-LC
`CryptoProvider` with exactly the three groups above, so the result does not
depend on Rustls' `prefer-post-quantum` feature default). Rustls offers the
first group's key share (and its X25519 component) in the `ClientHello`; a
server without ML-KEM negotiates X25519 or P-256 without a retry. A server
that only offers other groups (for example P-384 only) or only TLS 1.0/1.1
is refused. There is **no API to disable or relax verification**; the only
trust customization is adding PEM CAs.

### Root certificates: why the OS store

Options considered:

- **`webpki-roots`** (Mozilla's list compiled in) would make a bundle-less
  minimal Linux host work, but it is licensed `CDLA-Permissive-2.0`, which
  `deny.toml` does not allow. (The same licence blocks `webpki-root-certs`,
  which `rustls-platform-verifier` pulls in for wasm32 and which made
  `mail-send` unusable here.)
- **`rustls-platform-verifier`** uses the OS verifier on macOS/Windows and
  `rustls-native-certs` + webpki on Linux: verification behaviour would then
  differ per platform (Apple applies extra policy to private CAs), so tests
  on one platform would not represent another.
- **`rustls-native-certs`** + Rustls' webpki verifier (chosen): one
  verification code path everywhere, roots maintained by the OS (including
  distrust decisions), `SSL_CERT_FILE` / `SSL_CERT_DIR` honoured. Roots are
  loaded once per process. On a minimal Linux host the `ca-certificates`
  package (or `SSL_CERT_FILE`) is required; without any root,
  `ClientTls::new` fails closed with `TlsError::NoTrustRoots` (`tls:no-roots`)
  unless an extra CA is supplied. If `CDLA-Permissive-2.0` is ever allowed for
  `webpki-roots`, add it as a fallback when the OS store is empty.

## Public API

```rust
pub const KEY_EXCHANGE_GROUPS: [&str; 3];          // ["X25519MLKEM768", "X25519", "secp256r1"]
pub fn crypto_provider() -> Arc<CryptoProvider>;   // AWS-LC restricted to the policy
pub struct ClientTls;                              // Clone, cheap
impl ClientTls {
    pub fn new(extra_ca_pem: Option<&str>) -> Result<Self, TlsError>; // OS roots + extra CAs
    pub fn rustls_config(&self) -> Arc<rustls::ClientConfig>;
    pub async fn connect<IO>(&self, name: ServerName<'static>, io: IO)
        -> Result<ClientTlsStream<IO>, TlsError>;  // verify against `name`, whatever `io` is connected to
}
pub fn server_name(host: &str) -> Result<ServerName<'static>, TlsError>; // DNS name or IP literal
pub fn parse_ca_pem(pem: &str) -> Result<Vec<CertificateDer<'static>>, TlsError>;
pub fn server_config(chain_pem: &str, key_pem: &str, alpn: &[&[u8]])
    -> Result<Arc<rustls::ServerConfig>, TlsError>;
pub fn describe(state: &rustls::CommonState) -> Option<TlsInfo>; // client or server side
pub enum TlsError { InvalidExtraCa, NoTrustRoots, InvalidServerName,
    Certificate(CertificateProblem), Negotiation(&'static str), Io(io::ErrorKind),
    InvalidIdentity, Config }
impl TlsError { fn diagnostic(&self) -> String; fn is_transport(&self) -> bool;
    fn from_rustls(&rustls::Error) -> Self; fn from_io(&io::Error) -> Self; }
```

`connect` is meant to run over a TCP stream that the caller opened to a
policy-validated address, while the certificate is verified against the
configured host name (DNS-rebinding defence). `describe` reports `protocol`
(`TLSv1.3`, `TLSv1.2`), the IANA cipher suite name (`TLS_AES_256_GCM_SHA384`,
`TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256`), the group name as Rustls reports
it (`X25519MLKEM768`, `X25519`, `secp256r1`), and `post_quantum = true`
exactly for hybrid ML-KEM groups (`X25519MLKEM768`, `SecP256r1MLKEM768`,
`SecP384r1MLKEM1024`).

`TlsError` messages are display-safe and never contain peer data;
`diagnostic()` is a short code for logs (`tls:cert-expired`,
`tls:cert-name-mismatch`, `tls:alert-handshake-failure`, ...). `Io` errors
(reset or closed during the handshake) are transport failures; everything
else is a TLS failure.

## Tests

`cargo test -p offtray-tls` runs real handshakes against local Rustls
servers with certificates generated by `rcgen` at test time:

- hybrid `X25519MLKEM768` negotiated and reported on both sides;
- classical fallback (TLS 1.3/X25519 and TLS 1.2/P-256) reported
  `post_quantum: false`;
- a server offering only P-384 (TLS 1.3 and TLS 1.2) refused; peers answering
  with a TLS 1.0 or 1.1 `ServerHello` refused;
- expired, wrong-host-name, untrusted-CA and self-signed certificates
  refused with the matching `CertificateProblem`;
- a private CA accepted only when supplied, host name still enforced; IP
  SANs verified for IP names;
- the server configuration is TLS 1.3 only and rejects invalid PEM.

## Licenses

| crate                                                               | license                                      |
| ------------------------------------------------------------------- | -------------------------------------------- |
| `rustls`, `tokio-rustls`, `rustls-pki-types`, `rustls-native-certs` | Apache-2.0 OR ISC OR MIT / MIT OR Apache-2.0 |
| `aws-lc-rs` (via Rustls)                                            | ISC AND (Apache-2.0 OR ISC)                  |
| `rcgen` (dev)                                                       | MIT OR Apache-2.0                            |
