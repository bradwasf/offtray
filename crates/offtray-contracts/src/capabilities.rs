//! Provider kinds, capabilities and presets (`capabilities.ts`).

use serde::{Deserialize, Serialize};

use crate::validate::{Validate, Validator};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    Mock,
    ImapSmtp,
    Gmail,
    MicrosoftGraph,
}

impl ProviderKind {
    pub const ALL: [Self; 4] = [
        Self::Mock,
        Self::ImapSmtp,
        Self::Gmail,
        Self::MicrosoftGraph,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::ImapSmtp => "imap-smtp",
            Self::Gmail => "gmail",
            Self::MicrosoftGraph => "microsoft-graph",
        }
    }
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `labels`: many-to-many membership (Gmail). `folders`: a message copy lives
/// in exactly one mailbox (IMAP, Graph).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailboxModel {
    Folders,
    Labels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IncrementalSync {
    History,
    Delta,
    Condstore,
    UidPoll,
    None,
}

/// What a connected account can actually do. The UI must consult these flags
/// instead of assuming every provider behaves like Gmail.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderCapabilities {
    pub mailbox_model: MailboxModel,
    /// Provider exposes native conversation identifiers; otherwise threading
    /// is computed from RFC 5322 headers.
    pub native_threads: bool,
    pub archive: bool,
    pub trash: bool,
    pub spam: bool,
    pub r#move: bool,
    pub copy: bool,
    pub star: bool,
    /// Drafts are stored with the provider and visible in other clients.
    pub server_drafts: bool,
    /// Queries can be delegated to the provider (the query then leaves the host).
    pub server_search: bool,
    /// The provider can notify of changes without polling (IMAP IDLE and similar).
    pub push: bool,
    /// The provider saves a Sent copy on its own; the adapter must not append another.
    pub automatic_sent_copy: bool,
    pub create_mailbox: bool,
    /// Supports sending as provider-confirmed alternative identities.
    pub send_as: bool,
    pub incremental_sync: IncrementalSync,
}

/// Honest support status. A hostname in a dropdown is not "supported".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SupportStatus {
    LiveTested,
    FixtureTested,
    Implemented,
    Planned,
    Unsupported,
}

/// `tls` is implicit TLS; `starttls` is mandatory STARTTLS. There is no plaintext option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportSecurity {
    Tls,
    Starttls,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerEndpoint {
    /// 1-253 characters.
    pub host: String,
    /// 1-65535.
    pub port: u16,
    pub security: TransportSecurity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMethod {
    AppPassword,
    Password,
    Oauth2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderPreset {
    /// `^[a-z0-9-]+$`.
    pub id: String,
    pub name: String,
    pub provider: ProviderKind,
    pub status: SupportStatus,
    /// Mail domains that select this preset during onboarding.
    pub domains: Vec<String>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub imap: Option<ServerEndpoint>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub smtp: Option<ServerEndpoint>,
    pub auth_methods: Vec<AuthMethod>,
    /// Official provider help page for creating credentials (a URL).
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub help_url: Option<String>,
    /// Short, factual setup guidance and known limits.
    pub notes: Vec<String>,
    /// True only when the provider documents that it saves SMTP submissions to Sent itself.
    pub automatic_sent_copy: bool,
}

/// Negotiated transport security of a provider connection, for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TlsInfo {
    pub protocol: String,
    pub cipher: String,
    /// Key-exchange group, e.g. `X25519MLKEM768`. `None` when the runtime cannot report it.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub key_exchange_group: Option<String>,
    /// True when a hybrid post-quantum key exchange was negotiated.
    pub post_quantum: bool,
}

crate::no_bounds!(
    ProviderKind,
    MailboxModel,
    IncrementalSync,
    ProviderCapabilities,
    SupportStatus,
    TransportSecurity,
    AuthMethod,
    TlsInfo,
);

impl Validate for ServerEndpoint {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("host", &self.host, 1, 253);
        v.uint("port", u64::from(self.port), 1, 65_535);
    }
}

impl Validate for ProviderPreset {
    fn validate_into(&self, v: &mut Validator) {
        let id_ok = !self.id.is_empty()
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        v.at("id", |v| {
            v.check(id_ok, || "must match ^[a-z0-9-]+$".to_owned());
        });
        v.child("imap", &self.imap);
        v.child("smtp", &self.smtp);
        if let Some(url) = &self.help_url {
            v.url("helpUrl", url);
        }
    }
}
