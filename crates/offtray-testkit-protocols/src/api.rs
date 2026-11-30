//! Typed requests and replies for every method of the control CLI
//! (`packages/testing-protocols/README.md`, "Methods").

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::process::{FakeServers, FakesError, Result};

/* ------------------------------------------------------------------ shared */

/// Default credentials of both fakes when `users` is omitted.
pub const DEFAULT_USER: &str = "user@example.test";
pub const DEFAULT_PASSWORD: &str = "app-password-1";
/// Host names in the default PKI (connect to 127.0.0.1, verify these).
pub const IMAP_HOST: &str = "imap.example.test";
pub const SMTP_HOST: &str = "smtp.example.test";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct User {
    pub username: String,
    pub password: String,
}

impl User {
    pub fn new(username: &str, password: &str) -> Self {
        Self {
            username: username.to_owned(),
            password: password.to_owned(),
        }
    }
}

/// Certificate variants for negative tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CertVariant {
    #[default]
    Valid,
    Expired,
    WrongHostname,
    UntrustedCa,
    SelfSigned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    Implicit,
    Starttls,
    Plaintext,
}

/// Server-side TLS settings of a fake.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TlsSpec {
    pub mode: TlsMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pki: Option<String>,
    /// `TLSv1`, `TLSv1.1`, `TLSv1.2` or `TLSv1.3`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_version: Option<String>,
    /// OpenSSL group list, e.g. `P-384` or `X25519`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecdh_curve: Option<String>,
}

impl TlsSpec {
    pub fn implicit(pki: &Pki) -> Self {
        Self::with_mode(TlsMode::Implicit, Some(pki))
    }
    pub fn starttls(pki: &Pki) -> Self {
        Self::with_mode(TlsMode::Starttls, Some(pki))
    }
    pub fn plaintext() -> Self {
        Self::with_mode(TlsMode::Plaintext, None)
    }
    pub fn with_mode(mode: TlsMode, pki: Option<&Pki>) -> Self {
        Self {
            mode,
            pki: pki.map(|p| p.pki.clone()),
            min_version: None,
            max_version: None,
            ecdh_curve: None,
        }
    }
    #[must_use]
    pub fn versions(mut self, min: &str, max: &str) -> Self {
        self.min_version = Some(min.to_owned());
        self.max_version = Some(max.to_owned());
        self
    }
    #[must_use]
    pub fn ecdh_curve(mut self, curve: &str) -> Self {
        self.ecdh_curve = Some(curve.to_owned());
        self
    }
}

/* --------------------------------------------------------------------- PKI */

/// `pki.create` request builder.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct PkiRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostnames: Option<Vec<String>>,
    pub variant: CertVariant,
}

impl PkiRequest {
    pub fn new() -> Self {
        Self::default()
    }
    #[must_use]
    pub fn hostnames(mut self, names: &[&str]) -> Self {
        self.hostnames = Some(names.iter().map(|s| (*s).to_owned()).collect());
        self
    }
    #[must_use]
    pub fn variant(mut self, variant: CertVariant) -> Self {
        self.variant = variant;
        self
    }
}

/// A throwaway PKI. Clients trust only `ca_cert_pem`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Pki {
    pub pki: String,
    pub variant: CertVariant,
    pub hostnames: Vec<String>,
    pub ca_cert_pem: String,
    pub server_cert_pem: String,
}

/* -------------------------------------------------------------------- IMAP */

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FolderSpec {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub special_use: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selectable: Option<bool>,
}

/// `imap.start` request builder: an IMAP server profile.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImapStartRequest {
    pub tls: TlsSpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub users: Option<Vec<User>>,
    /// Replaces the default capability list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_capabilities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_capabilities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_disabled_before_tls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_folders: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders: Option<Vec<FolderSpec>>,
}

impl ImapStartRequest {
    pub fn new(tls: TlsSpec) -> Self {
        Self {
            tls,
            users: None,
            capabilities: None,
            enable_capabilities: None,
            disable_capabilities: None,
            login_disabled_before_tls: None,
            delimiter: None,
            default_folders: None,
            folders: None,
        }
    }
    #[must_use]
    pub fn users(mut self, users: Vec<User>) -> Self {
        self.users = Some(users);
        self
    }
    #[must_use]
    pub fn capabilities(mut self, caps: &[&str]) -> Self {
        self.capabilities = Some(caps.iter().map(|s| (*s).to_owned()).collect());
        self
    }
    #[must_use]
    pub fn disable(mut self, caps: &[&str]) -> Self {
        self.disable_capabilities = Some(caps.iter().map(|s| (*s).to_owned()).collect());
        self
    }
    #[must_use]
    pub fn enable(mut self, caps: &[&str]) -> Self {
        self.enable_capabilities = Some(caps.iter().map(|s| (*s).to_owned()).collect());
        self
    }
    #[must_use]
    pub fn delimiter(mut self, delimiter: &str) -> Self {
        self.delimiter = Some(delimiter.to_owned());
        self
    }
    #[must_use]
    pub fn default_folders(mut self, on: bool) -> Self {
        self.default_folders = Some(on);
        self
    }
    #[must_use]
    pub fn folder(mut self, path: &str, special_use: Option<&str>, selectable: bool) -> Self {
        self.folders.get_or_insert_with(Vec::new).push(FolderSpec {
            path: path.to_owned(),
            special_use: special_use.map(str::to_owned),
            selectable: Some(selectable),
        });
        self
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImapServer {
    pub server: String,
    pub host: String,
    pub port: u16,
    pub tls_mode: TlsMode,
    pub capabilities: Vec<String>,
    pub delimiter: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AddedMessage {
    pub uid: u32,
    pub modseq: u64,
    pub uid_validity: u32,
    pub uid_next: u32,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FlagMode {
    Set,
    Add,
    Remove,
}

/// IMAP fault actions.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum FaultAction {
    Respond {
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Bye {
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Drop {
        #[serde(rename = "afterUntagged", skip_serializing_if = "Option::is_none")]
        after_untagged: Option<u32>,
    },
    Delay {
        ms: u64,
    },
    Throttle,
    ThrottleBackoff {
        ms: u64,
    },
}

impl FaultAction {
    pub fn no(code: &str) -> Self {
        Self::Respond {
            status: "NO".to_owned(),
            code: Some(code.to_owned()),
            text: None,
        }
    }
}

/// `imap.injectFault` request.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Fault {
    pub command: String,
    pub action: FaultAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args_contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args_regex: Option<String>,
    /// `None` = once (the default), `Some(None)` = always.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<Option<u32>>,
}

impl Fault {
    pub fn new(command: &str, action: FaultAction) -> Self {
        Self {
            command: command.to_owned(),
            action,
            args_contains: None,
            args_regex: None,
            times: None,
        }
    }
    #[must_use]
    pub fn args_contains(mut self, text: &str) -> Self {
        self.args_contains = Some(text.to_owned());
        self
    }
    #[must_use]
    pub fn args_regex(mut self, regex: &str) -> Self {
        self.args_regex = Some(regex.to_owned());
        self
    }
    #[must_use]
    pub fn times(mut self, times: u32) -> Self {
        self.times = Some(Some(times));
        self
    }
    #[must_use]
    pub fn always(mut self) -> Self {
        self.times = Some(None);
        self
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommandLogEntry {
    pub session: u64,
    pub tag: String,
    pub command: String,
    pub args: String,
    pub tls: bool,
    pub selected: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SeenByFetchEntry {
    pub session: u64,
    pub folder: String,
    pub uid: u32,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImapAuthEntry {
    pub session: u64,
    pub mechanism: String,
    pub tls: bool,
    pub success: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImapStats {
    pub port: u16,
    pub tls_mode: TlsMode,
    pub connection_count: u64,
    pub open_sessions: u64,
    pub response_delay_ms: u64,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FolderInfo {
    pub path: String,
    pub special_use: Option<String>,
    pub selectable: bool,
    pub subscribed: bool,
    pub uid_validity: u32,
    pub uid_next: u32,
    pub highest_modseq: u64,
    pub message_count: u64,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub uid: u32,
    pub flags: Vec<String>,
    pub internal_date: String,
    pub size: u64,
    pub modseq: u64,
    #[serde(default)]
    pub raw_base64: Option<String>,
}

impl StoredMessage {
    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f.eq_ignore_ascii_case(flag))
    }
    pub fn raw(&self) -> Option<Vec<u8>> {
        self.raw_base64
            .as_ref()
            .and_then(|b| STANDARD.decode(b).ok())
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FolderMessages {
    #[serde(flatten)]
    pub folder: FolderInfo,
    pub messages: Vec<StoredMessage>,
}

/* -------------------------------------------------------------------- SMTP */

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SmtpStartRequest {
    pub tls: TlsSpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub users: Option<Vec<User>>,
}

impl SmtpStartRequest {
    pub fn new(tls: TlsSpec) -> Self {
        Self { tls, users: None }
    }
    #[must_use]
    pub fn users(mut self, users: Vec<User>) -> Self {
        self.users = Some(users);
        self
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SmtpServer {
    pub server: String,
    pub host: String,
    pub port: u16,
    pub tls_mode: TlsMode,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SmtpReply {
    pub code: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl SmtpReply {
    pub fn code(code: u16) -> Self {
        Self {
            code,
            message: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RcptFault {
    #[serde(flatten)]
    pub reply: SmtpReply,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address_contains: Option<String>,
}

/// `smtp.setFaults` (replaces all faults).
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SmtpFaults {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mail_from: Option<SmtpReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rcpt_to: Option<RcptFault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<SmtpReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_after_data: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_during_data: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_reply_delay_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedMessage {
    pub index: u64,
    pub mail_from: Option<String>,
    pub rcpt_to: Vec<String>,
    pub user: Option<String>,
    pub secure: bool,
    pub final_reply_sent: bool,
    pub raw_base64: String,
}

impl ReceivedMessage {
    pub fn raw(&self) -> Vec<u8> {
        STANDARD.decode(&self.raw_base64).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SmtpAuthEntry {
    pub method: String,
    pub username: String,
    pub success: bool,
    pub secure: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SmtpStats {
    pub port: u16,
    pub tls_mode: TlsMode,
    pub connection_count: u64,
    pub message_count: u64,
}

/* ------------------------------------------------------------ misc replies */

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub name: String,
    pub version: String,
    pub protocol_version: u32,
    pub node: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub struct StoppedCounts {
    pub imap: u64,
    pub smtp: u64,
}

#[derive(Deserialize)]
struct Entries<T> {
    entries: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    capabilities: Vec<String>,
}

#[derive(Deserialize)]
struct Empty {}

/* ----------------------------------------------------------------- methods */

impl FakeServers {
    pub async fn ping(&self) -> Result<bool> {
        #[derive(Deserialize)]
        struct Pong {
            pong: bool,
        }
        Ok(self.call::<_, Pong>("ping", &json!({})).await?.pong)
    }

    pub async fn version(&self) -> Result<VersionInfo> {
        self.call("version", &json!({})).await
    }

    pub async fn methods(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Methods {
            methods: Vec<String>,
        }
        Ok(self
            .call::<_, Methods>("methods", &json!({}))
            .await?
            .methods)
    }

    /// Stops every server and forgets every PKI.
    pub async fn reset(&self) -> Result<StoppedCounts> {
        #[derive(Deserialize)]
        struct Reset {
            stopped: StoppedCounts,
        }
        Ok(self.call::<_, Reset>("reset", &json!({})).await?.stopped)
    }

    pub async fn pki_create(&self, request: &PkiRequest) -> Result<Pki> {
        self.call("pki.create", request).await
    }

    pub async fn imap_start(&self, request: &ImapStartRequest) -> Result<ImapServer> {
        self.call("imap.start", request).await
    }

    pub async fn imap_stop(&self, server: &ImapServer) -> Result<()> {
        self.unit("imap.stop", json!({ "server": server.server }))
            .await
    }

    /// Delivers a message as another client would.
    pub async fn imap_add_message(
        &self,
        server: &ImapServer,
        folder: &str,
        raw: &[u8],
        flags: &[&str],
        internal_date_ms: Option<i64>,
    ) -> Result<AddedMessage> {
        let mut params = json!({
            "server": server.server,
            "folder": folder,
            "rawBase64": STANDARD.encode(raw),
            "flags": flags,
        });
        if let (Some(ms), Some(obj)) = (internal_date_ms, params.as_object_mut()) {
            obj.insert("internalDate".to_owned(), json!(ms));
        }
        self.call("imap.addMessage", &params).await
    }

    pub async fn imap_remove_message(
        &self,
        server: &ImapServer,
        folder: &str,
        uid: u32,
    ) -> Result<bool> {
        #[derive(Deserialize)]
        struct Removed {
            removed: bool,
        }
        let r: Removed = self
            .call(
                "imap.removeMessage",
                &json!({ "server": server.server, "folder": folder, "uid": uid }),
            )
            .await?;
        Ok(r.removed)
    }

    pub async fn imap_set_flags(
        &self,
        server: &ImapServer,
        folder: &str,
        uid: u32,
        flags: &[&str],
        mode: FlagMode,
    ) -> Result<bool> {
        #[derive(Deserialize)]
        struct Changed {
            changed: bool,
        }
        let r: Changed = self
            .call(
                "imap.setFlags",
                &json!({ "server": server.server, "folder": folder, "uid": uid, "flags": flags, "mode": mode }),
            )
            .await?;
        Ok(r.changed)
    }

    pub async fn imap_create_folder(
        &self,
        server: &ImapServer,
        path: &str,
        special_use: Option<&str>,
        selectable: bool,
    ) -> Result<()> {
        self.unit(
            "imap.createFolder",
            json!({ "server": server.server, "path": path, "specialUse": special_use, "selectable": selectable }),
        )
        .await
    }

    pub async fn imap_rename_folder(
        &self,
        server: &ImapServer,
        from: &str,
        to: &str,
    ) -> Result<()> {
        self.unit(
            "imap.renameFolder",
            json!({ "server": server.server, "from": from, "to": to }),
        )
        .await
    }

    pub async fn imap_delete_folder(&self, server: &ImapServer, path: &str) -> Result<()> {
        self.unit(
            "imap.deleteFolder",
            json!({ "server": server.server, "path": path }),
        )
        .await
    }

    /// Renumbers the folder; sessions with it selected get `BYE`.
    pub async fn imap_bump_uid_validity(&self, server: &ImapServer, path: &str) -> Result<u32> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Bumped {
            uid_validity: u32,
        }
        let r: Bumped = self
            .call(
                "imap.bumpUidValidity",
                &json!({ "server": server.server, "path": path }),
            )
            .await?;
        Ok(r.uid_validity)
    }

    pub async fn imap_set_capabilities(
        &self,
        server: &ImapServer,
        caps: &[&str],
    ) -> Result<Vec<String>> {
        self.caps(
            "imap.setCapabilities",
            json!({ "server": server.server, "capabilities": caps }),
        )
        .await
    }

    pub async fn imap_enable_capability(
        &self,
        server: &ImapServer,
        names: &[&str],
    ) -> Result<Vec<String>> {
        self.caps(
            "imap.enableCapability",
            json!({ "server": server.server, "names": names }),
        )
        .await
    }

    pub async fn imap_disable_capability(
        &self,
        server: &ImapServer,
        names: &[&str],
    ) -> Result<Vec<String>> {
        self.caps(
            "imap.disableCapability",
            json!({ "server": server.server, "names": names }),
        )
        .await
    }

    pub async fn imap_set_password(
        &self,
        server: &ImapServer,
        username: &str,
        password: &str,
    ) -> Result<()> {
        self.unit(
            "imap.setPassword",
            json!({ "server": server.server, "username": username, "password": password }),
        )
        .await
    }

    pub async fn imap_drop_connections(&self, server: &ImapServer) -> Result<()> {
        self.unit("imap.dropConnections", json!({ "server": server.server }))
            .await
    }

    pub async fn imap_set_response_delay(&self, server: &ImapServer, ms: u64) -> Result<()> {
        self.unit(
            "imap.setResponseDelay",
            json!({ "server": server.server, "ms": ms }),
        )
        .await
    }

    pub async fn imap_inject_fault(&self, server: &ImapServer, fault: &Fault) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Injected {
            fault_id: String,
        }
        let mut params =
            serde_json::to_value(fault).map_err(|e| FakesError::Protocol(e.to_string()))?;
        if let Some(obj) = params.as_object_mut() {
            obj.insert("server".to_owned(), json!(server.server));
        }
        let r: Injected = self.call("imap.injectFault", &params).await?;
        Ok(r.fault_id)
    }

    /// `NO [AUTHENTICATIONFAILED]` for LOGIN and AUTHENTICATE; `None` = always.
    pub async fn imap_fail_auth(
        &self,
        server: &ImapServer,
        times: Option<u32>,
    ) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Ids {
            fault_ids: Vec<String>,
        }
        let r: Ids = self
            .call(
                "imap.failAuth",
                &json!({ "server": server.server, "times": times }),
            )
            .await?;
        Ok(r.fault_ids)
    }

    pub async fn imap_remove_fault(&self, server: &ImapServer, fault_id: &str) -> Result<bool> {
        #[derive(Deserialize)]
        struct Removed {
            removed: bool,
        }
        let r: Removed = self
            .call(
                "imap.removeFault",
                &json!({ "server": server.server, "faultId": fault_id }),
            )
            .await?;
        Ok(r.removed)
    }

    pub async fn imap_clear_faults(&self, server: &ImapServer) -> Result<()> {
        self.unit("imap.clearFaults", json!({ "server": server.server }))
            .await
    }

    /// Command log, optionally filtered by exact command name (`UID FETCH`).
    pub async fn imap_command_log(
        &self,
        server: &ImapServer,
        command: Option<&str>,
    ) -> Result<Vec<CommandLogEntry>> {
        self.entries(
            "imap.commandLog",
            json!({ "server": server.server, "command": command }),
        )
        .await
    }

    /// `FETCH` commands that set `\Seen` (`BODY[...]`, `BINARY[...]`, `RFC822`, `RFC822.TEXT`).
    pub async fn imap_flag_setting_fetches(
        &self,
        server: &ImapServer,
    ) -> Result<Vec<CommandLogEntry>> {
        self.entries(
            "imap.flagSettingFetches",
            json!({ "server": server.server }),
        )
        .await
    }

    /// Plain `EXPUNGE` and `CLOSE` commands.
    pub async fn imap_global_expunges(&self, server: &ImapServer) -> Result<Vec<CommandLogEntry>> {
        self.entries("imap.globalExpunges", json!({ "server": server.server }))
            .await
    }

    pub async fn imap_seen_by_fetch(&self, server: &ImapServer) -> Result<Vec<SeenByFetchEntry>> {
        self.entries("imap.seenByFetch", json!({ "server": server.server }))
            .await
    }

    pub async fn imap_auth_log(&self, server: &ImapServer) -> Result<Vec<ImapAuthEntry>> {
        self.entries("imap.authLog", json!({ "server": server.server }))
            .await
    }

    pub async fn imap_clear_logs(&self, server: &ImapServer) -> Result<()> {
        self.unit("imap.clearLogs", json!({ "server": server.server }))
            .await
    }

    pub async fn imap_stats(&self, server: &ImapServer) -> Result<ImapStats> {
        self.call("imap.stats", &json!({ "server": server.server }))
            .await
    }

    pub async fn imap_folders(&self, server: &ImapServer) -> Result<Vec<FolderInfo>> {
        #[derive(Deserialize)]
        struct Folders {
            folders: Vec<FolderInfo>,
        }
        let r: Folders = self
            .call("imap.folders", &json!({ "server": server.server }))
            .await?;
        Ok(r.folders)
    }

    pub async fn imap_messages(
        &self,
        server: &ImapServer,
        folder: &str,
        include_raw: bool,
    ) -> Result<FolderMessages> {
        self.call(
            "imap.messages",
            &json!({ "server": server.server, "folder": folder, "includeRaw": include_raw }),
        )
        .await
    }

    pub async fn smtp_start(&self, request: &SmtpStartRequest) -> Result<SmtpServer> {
        self.call("smtp.start", request).await
    }

    pub async fn smtp_stop(&self, server: &SmtpServer) -> Result<()> {
        self.unit("smtp.stop", json!({ "server": server.server }))
            .await
    }

    /// Replaces every SMTP fault.
    pub async fn smtp_set_faults(&self, server: &SmtpServer, faults: &SmtpFaults) -> Result<()> {
        self.unit(
            "smtp.setFaults",
            json!({ "server": server.server, "faults": faults }),
        )
        .await
    }

    pub async fn smtp_clear_faults(&self, server: &SmtpServer) -> Result<()> {
        self.unit("smtp.clearFaults", json!({ "server": server.server }))
            .await
    }

    pub async fn smtp_drop_connections(&self, server: &SmtpServer) -> Result<()> {
        self.unit("smtp.dropConnections", json!({ "server": server.server }))
            .await
    }

    /// Received envelopes and messages.
    pub async fn smtp_messages(
        &self,
        server: &SmtpServer,
        clear: bool,
    ) -> Result<Vec<ReceivedMessage>> {
        #[derive(Deserialize)]
        struct Messages {
            messages: Vec<ReceivedMessage>,
        }
        let r: Messages = self
            .call(
                "smtp.messages",
                &json!({ "server": server.server, "clear": clear }),
            )
            .await?;
        Ok(r.messages)
    }

    pub async fn smtp_auth_log(&self, server: &SmtpServer) -> Result<Vec<SmtpAuthEntry>> {
        self.entries("smtp.authLog", json!({ "server": server.server }))
            .await
    }

    pub async fn smtp_clear_logs(&self, server: &SmtpServer) -> Result<()> {
        self.unit("smtp.clearLogs", json!({ "server": server.server }))
            .await
    }

    pub async fn smtp_stats(&self, server: &SmtpServer) -> Result<SmtpStats> {
        self.call("smtp.stats", &json!({ "server": server.server }))
            .await
    }

    async fn unit(&self, method: &str, params: serde_json::Value) -> Result<()> {
        self.call::<_, Empty>(method, &strip_nulls(params))
            .await
            .map(|_| ())
    }

    async fn caps(&self, method: &str, params: serde_json::Value) -> Result<Vec<String>> {
        Ok(self
            .call::<_, Capabilities>(method, &params)
            .await?
            .capabilities)
    }

    async fn entries<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<Vec<T>> {
        Ok(self
            .call::<_, Entries<T>>(method, &strip_nulls(params))
            .await?
            .entries)
    }
}

/// Removes top-level `null` values (the CLI treats absent and `null`
/// differently for some optional parameters).
fn strip_nulls(mut value: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = value.as_object_mut() {
        obj.retain(|_, v| !v.is_null());
    }
    value
}
