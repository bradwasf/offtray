//! Client mode: validating a server address, checking `GET /api/v1/meta`,
//! and the saved connections ("Servers").

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::origin::{Origin, Scheme};

// ------------------------------------------------------------------ address

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressError {
    Empty,
    Invalid,
    UnsupportedScheme,
    /// `http://` to anything but a loopback address.
    NotHttps,
    Credentials,
    /// A path, query or fragment: the server's UI lives at its root.
    HasPath,
}

impl AddressError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "Enter the address of your server.",
            Self::Invalid => "That doesn't look like a server address.",
            Self::UnsupportedScheme => "Use an https:// address.",
            Self::NotHttps => {
                "This address uses plain http://, which is only allowed for this Mac (localhost). \
                 Use the server's https:// address, for example from Tailscale Serve or your reverse proxy."
            }
            Self::Credentials => "Remove the user name or password from the address.",
            Self::HasPath => {
                "Enter only the server's address, without a path (for example https://mail.example.com)."
            }
        }
    }
}

/// Normalises what the owner typed into an origin. Without a scheme,
/// `https://` is assumed. `http://` is accepted only for loopback.
pub fn parse_server_address(input: &str) -> Result<Origin, AddressError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AddressError::Empty);
    }
    if crate::policy::external::has_invisible_or_control(trimmed) || trimmed.len() > 2048 {
        return Err(AddressError::Invalid);
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| AddressError::Invalid)?;
    match url.scheme() {
        "https" | "http" => {}
        _ => return Err(AddressError::UnsupportedScheme),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AddressError::Credentials);
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(AddressError::Invalid);
    }
    if !(url.path() == "/" || url.path().is_empty())
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AddressError::HasPath);
    }
    let origin = Origin::of(&url).ok_or(AddressError::Invalid)?;
    if origin.scheme() == Scheme::Http && !origin.is_loopback() {
        return Err(AddressError::NotHttps);
    }
    Ok(origin)
}

// --------------------------------------------------------------------- meta

/// `ServerMeta` from the contract (`GET /api/v1/meta`, public).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMeta {
    pub product: String,
    pub api_version: String,
    pub server_version: String,
    pub mode: ServerMode,
    pub setup: SetupState,
    pub auth: AuthMethods,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerMode {
    DesktopHost,
    Headless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    NeedsOwner,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethods {
    pub passkeys: bool,
    pub enrollment_code: bool,
    pub recovery_code: bool,
}

/// Why a server check failed. Each maps to one clear, specific message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MetaError {
    Address {
        reason: AddressError,
    },
    /// DNS failure, refused, no route.
    Unreachable,
    Timeout,
    /// The certificate was rejected by the system's trust evaluation.
    Certificate {
        reason: CertificateProblem,
    },
    /// TLS failed for another reason (often: plain HTTP on an HTTPS port).
    Tls,
    Redirected,
    HttpStatus {
        status: u16,
    },
    NotOfftray,
    IncompatibleVersion {
        server: String,
        app: String,
    },
    InvalidResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CertificateProblem {
    Expired,
    NotYetValid,
    WrongName,
    UntrustedIssuer,
    Revoked,
    Other,
}

impl MetaError {
    pub fn message(&self) -> String {
        match self {
            Self::Address { reason } => reason.message().to_owned(),
            Self::Unreachable => "Can't reach the server. Check the address, and that this Mac is on the same private network (for example Tailscale is connected).".into(),
            Self::Timeout => "The server didn't answer in time.".into(),
            Self::Certificate { reason } => match reason {
                CertificateProblem::Expired => "The server's certificate has expired. Renew it on the server; Offtray never connects with an invalid certificate.".into(),
                CertificateProblem::NotYetValid => "The server's certificate is not valid yet. Check the server's clock and certificate.".into(),
                CertificateProblem::WrongName => "The server's certificate is for a different name than this address. Use the exact name the certificate was issued for.".into(),
                CertificateProblem::UntrustedIssuer => "The server's certificate is not trusted by this Mac. Use a certificate from a trusted authority (Tailscale Serve provides one), or install your private CA in Keychain Access.".into(),
                CertificateProblem::Revoked => "The server's certificate has been revoked.".into(),
                CertificateProblem::Other => "The server's certificate was rejected by macOS.".into(),
            },
            Self::Tls => "A secure connection could not be set up. Is the server serving HTTPS on this address and port?".into(),
            Self::Redirected => "The server redirected the request. Enter the final https:// address of the server.".into(),
            Self::HttpStatus { status } => format!("The server answered with HTTP {status}. This doesn't look like an Offtray server."),
            Self::NotOfftray => "That address answered, but it is not an Offtray server.".into(),
            Self::IncompatibleVersion { server, app } => format!("This server speaks API {server}; this app needs API {app}. Update the app or the server so they match."),
            Self::InvalidResponse => "The server's answer could not be understood.".into(),
        }
    }
}

const MAX_META_BYTES: usize = 64 * 1024;

/// Validates a meta document against the contract and this app's API version.
pub fn validate_meta(body: &[u8], app_api_version: &str) -> Result<ServerMeta, MetaError> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| MetaError::NotOfftray)?;
    if value.get("product").and_then(serde_json::Value::as_str) != Some("offtray") {
        return Err(MetaError::NotOfftray);
    }
    let meta: ServerMeta = serde_json::from_value(value).map_err(|_| MetaError::InvalidResponse)?;
    if meta.api_version != app_api_version {
        return Err(MetaError::IncompatibleVersion {
            server: meta
                .api_version
                .chars()
                .filter(|c| !c.is_control())
                .take(16)
                .collect(),
            app: app_api_version.to_owned(),
        });
    }
    Ok(meta)
}

/// The platform verifier reports `SecTrust` failures it does not map itself
/// as `"<description>: <OSStatus>"`; map the common ones.
fn sec_trust_problem(message: &str) -> CertificateProblem {
    let code = message
        .rsplit(':')
        .next()
        .and_then(|c| c.trim().parse::<i32>().ok());
    match code {
        // errSecNotTrusted, errSecCreateChainFailed
        Some(-67843 | -67673) => CertificateProblem::UntrustedIssuer,
        Some(-67818) => CertificateProblem::Expired,
        Some(-67819) => CertificateProblem::NotYetValid,
        Some(-67602) => CertificateProblem::WrongName,
        Some(-67820) => CertificateProblem::Revoked,
        _ => CertificateProblem::Other,
    }
}

fn classify(err: &reqwest::Error) -> MetaError {
    if let Some(tls) = crate::http::find_cause::<rustls::Error>(err) {
        return match tls {
            rustls::Error::InvalidCertificate(c) => MetaError::Certificate {
                reason: match c {
                    rustls::CertificateError::Expired
                    | rustls::CertificateError::ExpiredContext { .. } => {
                        CertificateProblem::Expired
                    }
                    rustls::CertificateError::NotValidYet
                    | rustls::CertificateError::NotValidYetContext { .. } => {
                        CertificateProblem::NotYetValid
                    }
                    rustls::CertificateError::NotValidForName
                    | rustls::CertificateError::NotValidForNameContext { .. } => {
                        CertificateProblem::WrongName
                    }
                    rustls::CertificateError::UnknownIssuer => CertificateProblem::UntrustedIssuer,
                    rustls::CertificateError::Revoked => CertificateProblem::Revoked,
                    rustls::CertificateError::Other(other) => sec_trust_problem(&other.to_string()),
                    _ => CertificateProblem::Other,
                },
            },
            _ => MetaError::Tls,
        };
    }
    if err.is_timeout() {
        MetaError::Timeout
    } else if err.is_connect() {
        // A TLS handshake that fails without a rustls error (e.g. the peer
        // closed the connection after our ClientHello) still surfaces as a
        // connect error; it is reported as unreachable.
        MetaError::Unreachable
    } else {
        MetaError::InvalidResponse
    }
}

/// `GET /api/v1/meta` at `origin`.
pub async fn check_server(
    client: &reqwest::Client,
    origin: &Origin,
    app_api_version: &str,
) -> Result<ServerMeta, MetaError> {
    let url = origin.join("/api/v1/meta").ok_or(MetaError::Address {
        reason: AddressError::Invalid,
    })?;
    let mut resp = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| classify(&e))?;
    let status = resp.status();
    if status.is_redirection() {
        return Err(MetaError::Redirected);
    }
    if !status.is_success() {
        return Err(MetaError::HttpStatus {
            status: status.as_u16(),
        });
    }
    let json = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
        });
    if !json {
        return Err(MetaError::NotOfftray);
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| classify(&e))? {
        if body.len() + chunk.len() > MAX_META_BYTES {
            return Err(MetaError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    validate_meta(&body, app_api_version)
}

// -------------------------------------------------------------- saved list

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    /// The server this app runs on this Mac (host mode).
    Local,
    /// A server the owner hosts elsewhere (client mode).
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
    pub kind: ConnectionKind,
    pub name: String,
    /// Remote only: the server origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Identifier of this connection's isolated webview data store.
    pub profile: String,
    pub added_at: u64,
}

impl Connection {
    pub fn origin(&self) -> Option<Origin> {
        self.origin.as_deref().and_then(Origin::parse)
    }

    /// The 16 bytes of the webview profile identifier.
    pub fn profile_bytes(&self) -> Option<[u8; 16]> {
        uuid::Uuid::parse_str(&self.profile)
            .ok()
            .map(uuid::Uuid::into_bytes)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connections {
    #[serde(default)]
    pub items: Vec<Connection>,
    #[serde(default)]
    pub active: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConnectionsError {
    #[error("no such connection")]
    NotFound,
    #[error("a connection to this server already exists")]
    Duplicate,
    #[error("there is already a server on this Mac")]
    LocalExists,
    #[error("name must be 1-64 characters")]
    BadName,
}

pub const MAX_NAME: usize = 64;

fn clean_name(name: &str) -> Result<String, ConnectionsError> {
    let n: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    if n.is_empty() || n.chars().count() > MAX_NAME {
        Err(ConnectionsError::BadName)
    } else {
        Ok(n)
    }
}

impl Connections {
    pub fn load(path: &std::path::Path) -> Self {
        let mut c: Self = crate::layout::read_json_or_default(path);
        // Drop entries that do not validate (hand-edited file).
        c.items.retain(|i| {
            i.profile_bytes().is_some()
                && match i.kind {
                    ConnectionKind::Local => i.origin.is_none(),
                    ConnectionKind::Remote => i.origin.as_deref().is_some_and(|o| {
                        parse_server_address(o).is_ok_and(|p| p.serialized() == o)
                    }),
                }
        });
        if c.active
            .as_ref()
            .is_some_and(|a| !c.items.iter().any(|i| &i.id == a))
        {
            c.active = None;
        }
        c
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        crate::layout::write_json(path, self)
    }

    pub fn get(&self, id: &str) -> Option<&Connection> {
        self.items.iter().find(|c| c.id == id)
    }

    pub fn active(&self) -> Option<&Connection> {
        self.active.as_deref().and_then(|id| self.get(id))
    }

    pub fn local(&self) -> Option<&Connection> {
        self.items.iter().find(|c| c.kind == ConnectionKind::Local)
    }

    fn new_entry(
        kind: ConnectionKind,
        name: String,
        origin: Option<String>,
        now: u64,
    ) -> Connection {
        Connection {
            id: uuid::Uuid::new_v4().simple().to_string(),
            kind,
            name,
            origin,
            profile: uuid::Uuid::new_v4().to_string(),
            added_at: now,
        }
    }

    pub fn add_local(&mut self, name: &str, now: u64) -> Result<Connection, ConnectionsError> {
        if self.local().is_some() {
            return Err(ConnectionsError::LocalExists);
        }
        let entry = Self::new_entry(ConnectionKind::Local, clean_name(name)?, None, now);
        self.items.insert(0, entry.clone());
        Ok(entry)
    }

    pub fn add_remote(
        &mut self,
        name: &str,
        origin: &Origin,
        now: u64,
    ) -> Result<Connection, ConnectionsError> {
        let serialized = origin.serialized();
        if self
            .items
            .iter()
            .any(|c| c.origin.as_deref() == Some(serialized.as_str()))
        {
            return Err(ConnectionsError::Duplicate);
        }
        let entry = Self::new_entry(
            ConnectionKind::Remote,
            clean_name(name)?,
            Some(serialized),
            now,
        );
        self.items.push(entry.clone());
        Ok(entry)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), ConnectionsError> {
        let name = clean_name(name)?;
        let c = self
            .items
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(ConnectionsError::NotFound)?;
        c.name = name;
        Ok(())
    }

    pub fn set_active(&mut self, id: &str) -> Result<(), ConnectionsError> {
        if self.get(id).is_none() {
            return Err(ConnectionsError::NotFound);
        }
        self.active = Some(id.to_owned());
        Ok(())
    }

    /// Removes the entry and returns it (the caller deletes its webview data).
    pub fn remove(&mut self, id: &str) -> Result<Connection, ConnectionsError> {
        let pos = self
            .items
            .iter()
            .position(|c| c.id == id)
            .ok_or(ConnectionsError::NotFound)?;
        let removed = self.items.remove(pos);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        Ok(removed)
    }
}

/// A suggested display name for a remote server (its host).
pub fn default_name(origin: &Origin) -> String {
    origin
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .chars()
        .take(MAX_NAME)
        .collect()
}

/// Where the connections file lives (re-exported for the app).
pub fn connections_path(layout: &crate::layout::DataLayout) -> PathBuf {
    layout.connections_path()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn address_matrix() {
        let ok = [
            ("mail.example.com", "https://mail.example.com"),
            ("https://mail.example.com/", "https://mail.example.com"),
            ("  https://Mail.Example.com  ", "https://mail.example.com"),
            (
                "https://mail.home.example.net",
                "https://mail.home.example.net",
            ),
            (
                "https://mail.example.com:8443",
                "https://mail.example.com:8443",
            ),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://localhost:8080/", "http://localhost:8080"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            ("https://192.0.2.20", "https://192.0.2.20"),
        ];
        for (input, expected) in ok {
            assert_eq!(
                parse_server_address(input).map(|o| o.serialized()),
                Ok(expected.to_owned()),
                "{input}"
            );
        }
        let bad = [
            ("", AddressError::Empty),
            ("   ", AddressError::Empty),
            ("http://mail.example.com", AddressError::NotHttps),
            ("http://192.0.2.20:8080", AddressError::NotHttps),
            ("ftp://mail.example.com", AddressError::UnsupportedScheme),
            ("file:///etc", AddressError::UnsupportedScheme),
            (
                "https://user:pw@mail.example.com",
                AddressError::Credentials,
            ),
            ("https://mail.example.com/inbox", AddressError::HasPath),
            ("https://mail.example.com/?x", AddressError::HasPath),
            ("https://mail.example.com/#x", AddressError::HasPath),
            ("https://", AddressError::Invalid),
            ("https://mail\u{202E}.example.com", AddressError::Invalid),
            ("not a host name", AddressError::Invalid),
        ];
        for (input, expected) in bad {
            assert_eq!(parse_server_address(input), Err(expected), "{input:?}");
        }
    }

    #[test]
    fn meta_validation() {
        let good = br#"{"product":"offtray","apiVersion":"v1","serverVersion":"0.1.0","mode":"headless","setup":"needs_owner","auth":{"passkeys":false,"enrollmentCode":true,"recoveryCode":false}}"#;
        let m = validate_meta(good, "v1").unwrap();
        assert_eq!(
            (m.mode, m.setup, m.auth.enrollment_code),
            (ServerMode::Headless, SetupState::NeedsOwner, true)
        );
        assert_eq!(
            validate_meta(good, "v2"),
            Err(MetaError::IncompatibleVersion {
                server: "v1".into(),
                app: "v2".into()
            })
        );
        assert_eq!(
            validate_meta(br#"{"product":"other"}"#, "v1"),
            Err(MetaError::NotOfftray)
        );
        assert_eq!(validate_meta(b"<html>", "v1"), Err(MetaError::NotOfftray));
        assert_eq!(
            validate_meta(br#"{"product":"offtray","apiVersion":"v1"}"#, "v1"),
            Err(MetaError::InvalidResponse)
        );
        let bad_mode = br#"{"product":"offtray","apiVersion":"v1","serverVersion":"0.1.0","mode":"cloud","setup":"ready","auth":{"passkeys":false,"enrollmentCode":true,"recoveryCode":false}}"#;
        assert_eq!(
            validate_meta(bad_mode, "v1"),
            Err(MetaError::InvalidResponse)
        );
        for e in [
            MetaError::Unreachable,
            MetaError::Tls,
            MetaError::NotOfftray,
        ] {
            assert_ne!(e.message(), "");
        }
    }

    #[test]
    fn connections_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connections.json");
        let mut c = Connections::default();
        let local = c.add_local("This Mac", 1).unwrap();
        assert_eq!(c.add_local("Again", 2), Err(ConnectionsError::LocalExists));
        let o = parse_server_address("https://mail.example.com").unwrap();
        let remote = c.add_remote(&default_name(&o), &o, 3).unwrap();
        assert_eq!(remote.name, "mail.example.com");
        assert_eq!(c.add_remote("dup", &o, 4), Err(ConnectionsError::Duplicate));
        assert_ne!(local.profile, remote.profile);
        c.set_active(&remote.id).unwrap();
        c.rename(&remote.id, "  Home server ").unwrap();
        assert_eq!(c.rename(&remote.id, ""), Err(ConnectionsError::BadName));
        assert_eq!(
            c.rename(&remote.id, &"x".repeat(65)),
            Err(ConnectionsError::BadName)
        );
        c.save(&path).unwrap();
        let loaded = Connections::load(&path);
        assert_eq!(loaded, c);
        assert_eq!(loaded.active().unwrap().name, "Home server");
        assert_eq!(loaded.active().unwrap().origin().unwrap(), o);
        let mut loaded = loaded;
        let removed = loaded.remove(&remote.id).unwrap();
        assert!(removed.profile_bytes().is_some());
        assert!(loaded.active().is_none());
        assert_eq!(loaded.remove("nope"), Err(ConnectionsError::NotFound));
        // Invalid hand-edited entries are dropped on load.
        std::fs::write(&path, br#"{"items":[{"id":"x","kind":"remote","name":"n","origin":"http://evil.example","profile":"nope","addedAt":1}],"active":"x"}"#).unwrap();
        assert_eq!(Connections::load(&path), Connections::default());
    }
}
