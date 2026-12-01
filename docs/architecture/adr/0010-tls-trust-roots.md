# 0010. TLS trust roots from the operating system

**Status:** accepted

## Context

The server verifies provider certificates with Rustls. It needs a set of
trusted root certificates, and the choice affects licensing, behaviour on
minimal Linux hosts and consistency across platforms.

## Decision

`offtray-tls` loads roots with `rustls-native-certs` and verifies with
Rustls' webpki verifier on every platform. The owner can add PEM CA
certificates for a private mail server (Custom IMAP/SMTP only). There is no
API to disable or relax verification.

The desktop app's client mode is different on purpose: it uses
`rustls-platform-verifier`, so macOS trust evaluation applies and a private CA
installed in Keychain Access works for reaching the owner's own server.

## Consequences

- One verification code path on every platform; roots and distrust decisions
  are maintained by the operating system. `SSL_CERT_FILE` and `SSL_CERT_DIR`
  are honoured.
- On a minimal Linux host the `ca-certificates` package (or `SSL_CERT_FILE`)
  is required. Without any root, `ClientTls::new` fails closed with
  `tls:no-roots`.
- If `CDLA-Permissive-2.0` is ever allowed for `webpki-roots`, it can be added
  as a fallback when the OS store is empty.

## Alternatives considered

- **`webpki-roots`** (Mozilla's list compiled in): license
  `CDLA-Permissive-2.0` is not on the allow list.
- **`rustls-platform-verifier` in the server**: verification would differ per
  platform (Apple applies extra policy to private CAs), so tests on one
  platform would not represent another; it also pulls `webpki-root-certs` for
  wasm, which fails the license check.
