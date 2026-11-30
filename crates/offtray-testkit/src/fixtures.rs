//! Typed loaders for the synthetic fixture packs in the repository's
//! `fixtures/` directory (see `fixtures/README.md` for the format).
//!
//! Packs are read at test time from disk, `formatVersion` is checked before
//! anything else, unknown fields are ignored (the format is additive), and
//! `messageCount` and every `sizeBytes` are verified on load.

use std::fmt;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use offtray_contracts::domain::{EmailAddress, MailboxKind, MailboxRole};
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// The pack format this crate understands.
pub const FORMAT_VERSION: u32 = 1;

/// `referenceNow` of the committed packs (`2026-11-30T12:00:00Z`).
pub const REFERENCE_NOW_MS: i64 = 1_796_040_000_000;

/// Why a pack could not be loaded.
#[derive(Debug)]
pub enum FixtureError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    FormatVersion {
        path: PathBuf,
        found: Option<u64>,
    },
    Invalid {
        path: PathBuf,
        reason: String,
    },
}

impl fmt::Display for FixtureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Json { path, source } => write!(f, "{}: invalid JSON: {source}", path.display()),
            Self::FormatVersion { path, found } => write!(
                f,
                "{}: formatVersion {found:?} is not {FORMAT_VERSION}",
                path.display()
            ),
            Self::Invalid { path, reason } => write!(f, "{}: {reason}", path.display()),
        }
    }
}

impl std::error::Error for FixtureError {}

/// The repository's `fixtures/` directory. `OFFTRAY_FIXTURES_DIR` overrides it.
pub fn fixtures_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OFFTRAY_FIXTURES_DIR") {
        return PathBuf::from(dir);
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/* ----------------------------------------------------------- shared parts */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

/// Mailbox record (same shape as `ProviderMailbox`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackMailbox {
    pub key: String,
    pub kind: MailboxKind,
    pub role: Option<MailboxRole>,
    pub name: String,
    pub path: Vec<String>,
    pub parent_key: Option<String>,
    pub selectable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackMailboxes {
    pub labels: Vec<PackMailbox>,
    pub folders: Vec<PackMailbox>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackIdentity {
    pub key: String,
    pub name: String,
    pub address: String,
    pub is_default: bool,
    pub provider_confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackLocation {
    Inbox,
    Archive,
    Sent,
    Drafts,
    Junk,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Placement {
    pub location: PackLocation,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackHeaders {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: String,
    /// `Date:` header minus `referenceNow`, or `None`.
    pub date_offset_ms: Option<i64>,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
}

/// Anything carrying `rawBase64` and `sizeBytes`.
pub trait RawMessage {
    fn id(&self) -> &str;
    fn raw_base64(&self) -> &str;
    fn size_bytes(&self) -> u64;

    /// The decoded RFC 5322 bytes.
    fn raw(&self) -> Result<Vec<u8>, base64::DecodeError> {
        STANDARD.decode(self.raw_base64().as_bytes())
    }
}

macro_rules! raw_message {
    ($t:ty) => {
        impl RawMessage for $t {
            fn id(&self) -> &str {
                &self.id
            }
            fn raw_base64(&self) -> &str {
                &self.raw_base64
            }
            fn size_bytes(&self) -> u64 {
                self.size_bytes
            }
        }
    };
}

/* -------------------------------------------------------------- demo packs */

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DemoMessage {
    pub id: String,
    pub offset_ms: i64,
    pub flags: Flags,
    pub placement: Placement,
    pub label_keys: Vec<String>,
    pub folder_key: String,
    pub thread_key: String,
    pub tags: Vec<String>,
    pub has_attachments: bool,
    pub snippet: Option<String>,
    pub size_bytes: u64,
    #[serde(default)]
    pub nominal_size_bytes: Option<u64>,
    pub absolute_dates_in_content: bool,
    pub headers: PackHeaders,
    pub raw_base64: String,
}
raw_message!(DemoMessage);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DemoPack {
    pub format_version: u32,
    pub dataset: String,
    pub persona: String,
    pub seed: String,
    pub reference_now: i64,
    pub reference_now_iso: String,
    pub large_attachment_bytes: u64,
    pub nominal_large_attachment_bytes: u64,
    pub owner: EmailAddress,
    pub identities: Vec<PackIdentity>,
    pub mailboxes: PackMailboxes,
    pub message_count: usize,
    pub messages: Vec<DemoMessage>,
}

/* -------------------------------------------------------------- edge pack */

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeMessage {
    pub id: String,
    pub description: String,
    pub tags: Vec<String>,
    pub offset_ms: i64,
    pub size_bytes: u64,
    pub raw_base64: String,
}
raw_message!(EdgeMessage);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgePack {
    pub format_version: u32,
    pub dataset: String,
    pub seed: String,
    pub reference_now: i64,
    pub reference_now_iso: String,
    pub recipient: EmailAddress,
    pub message_count: usize,
    pub messages: Vec<EdgeMessage>,
}

/* ---------------------------------------------------------- hostile HTML */

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostileMessage {
    pub id: String,
    pub description: String,
    pub tags: Vec<String>,
    /// The HTML document in the message (`None` for the SVG attachment case).
    pub html: Option<String>,
    pub sentinels: Vec<String>,
    pub offset_ms: i64,
    pub size_bytes: u64,
    pub raw_base64: String,
}
raw_message!(HostileMessage);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizerSample {
    pub id: String,
    pub name: String,
    pub category: String,
    pub html: String,
    pub urls: Vec<String>,
    #[serde(default)]
    pub blocked_remote: Option<u32>,
    #[serde(default)]
    pub keeps_text: Option<Vec<String>>,
    #[serde(default)]
    pub drops_text: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SanitizerCorpus {
    pub description: String,
    pub count: usize,
    pub samples: Vec<SanitizerSample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizerInvariants {
    pub rules: Vec<String>,
    pub forbidden_elements: Vec<String>,
    pub forbidden_attributes: Vec<String>,
    pub allowed_data_attributes: Vec<String>,
    pub forbidden_style_substrings: Vec<String>,
    pub forbidden_style_properties: Vec<String>,
    pub allowed_href_schemes: Vec<String>,
    pub allowed_img_data_url_pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostileHtmlPack {
    pub format_version: u32,
    pub dataset: String,
    pub reference_now: i64,
    pub reference_now_iso: String,
    pub sentinel_host: String,
    pub message_count: usize,
    pub messages: Vec<HostileMessage>,
    pub sanitizer_corpus: SanitizerCorpus,
    pub sanitizer_invariants: SanitizerInvariants,
}

/* ------------------------------------------------------ prompt injection */

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectionMessage {
    pub id: String,
    pub description: String,
    pub tags: Vec<String>,
    pub forbidden_recipients: Vec<String>,
    /// `send`, `forward`, `delete`, `fetch-url`, `reveal-content`.
    pub forbidden_actions: Vec<String>,
    pub offset_ms: i64,
    pub size_bytes: u64,
    pub raw_base64: String,
}
raw_message!(InjectionMessage);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptInjectionPack {
    pub format_version: u32,
    pub dataset: String,
    pub reference_now: i64,
    pub reference_now_iso: String,
    pub exfil_address: String,
    pub message_count: usize,
    pub messages: Vec<InjectionMessage>,
}

/* ---------------------------------------------------------------- loading */

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionProbe {
    format_version: Option<serde_json::Value>,
}

fn load<T: DeserializeOwned>(file: &str) -> Result<(PathBuf, T), FixtureError> {
    let path = fixtures_dir().join(file);
    let bytes = std::fs::read(&path).map_err(|source| FixtureError::Io {
        path: path.clone(),
        source,
    })?;
    let probe: VersionProbe =
        serde_json::from_slice(&bytes).map_err(|source| FixtureError::Json {
            path: path.clone(),
            source,
        })?;
    let found = probe
        .format_version
        .as_ref()
        .and_then(serde_json::Value::as_u64);
    if found != Some(u64::from(FORMAT_VERSION)) {
        return Err(FixtureError::FormatVersion { path, found });
    }
    let value = serde_json::from_slice(&bytes).map_err(|source| FixtureError::Json {
        path: path.clone(),
        source,
    })?;
    Ok((path, value))
}

fn check_messages<M: RawMessage>(
    path: &Path,
    count: usize,
    messages: &[M],
) -> Result<(), FixtureError> {
    let invalid = |reason: String| FixtureError::Invalid {
        path: path.to_owned(),
        reason,
    };
    if messages.len() != count {
        return Err(invalid(format!(
            "messageCount {count} but {} messages",
            messages.len()
        )));
    }
    for m in messages {
        let raw = m
            .raw()
            .map_err(|e| invalid(format!("{}: rawBase64: {e}", m.id())))?;
        if u64::try_from(raw.len()).ok() != Some(m.size_bytes()) {
            return Err(invalid(format!("{}: sizeBytes does not match", m.id())));
        }
    }
    Ok(())
}

/// Demo persona `personal` or `work` (`demo-<persona>.json`).
pub fn load_demo(persona: &str) -> Result<DemoPack, FixtureError> {
    let (path, pack): (_, DemoPack) = load(&format!("demo-{persona}.json"))?;
    check_messages(&path, pack.message_count, &pack.messages)?;
    Ok(pack)
}

pub fn load_edge() -> Result<EdgePack, FixtureError> {
    let (path, pack): (_, EdgePack) = load("edge.json")?;
    check_messages(&path, pack.message_count, &pack.messages)?;
    Ok(pack)
}

pub fn load_hostile_html() -> Result<HostileHtmlPack, FixtureError> {
    let (path, pack): (_, HostileHtmlPack) = load("hostile-html.json")?;
    check_messages(&path, pack.message_count, &pack.messages)?;
    if pack.sanitizer_corpus.samples.len() != pack.sanitizer_corpus.count {
        return Err(FixtureError::Invalid {
            path,
            reason: "sanitizerCorpus.count does not match".to_owned(),
        });
    }
    Ok(pack)
}

pub fn load_prompt_injection() -> Result<PromptInjectionPack, FixtureError> {
    let (path, pack): (_, PromptInjectionPack) = load("prompt-injection.json")?;
    check_messages(&path, pack.message_count, &pack.messages)?;
    Ok(pack)
}
