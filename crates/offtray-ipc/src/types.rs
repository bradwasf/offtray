//! Message types of the desktop protocol, mirroring
//! `packages/contracts/src/desktop-ipc.ts` field for field.
//!
//! Every bounded field is a newtype that validates on deserialization and on
//! construction, so a value of these types is always within the contract's
//! bounds. String lengths are counted in UTF-16 code units, exactly as zod's
//! `.min()`/`.max()` count `String.prototype.length`.
//!
//! Secret-bearing values (`Base64Key`, `BootstrapSecret`, `SecretValue`,
//! `RedactedString`) print `<redacted>` in `Debug`, have no `Display`, and
//! are zeroized on drop.

use std::fmt;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Version carried in `init.protocol` and `ready.protocol`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Largest integer zod's `z.number().int()` accepts (`Number.MAX_SAFE_INTEGER`).
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// Upper bound of `secret.set.value` in UTF-16 code units.
pub const MAX_SECRET_VALUE_UTF16: usize = 65_536;
/// Upper bound of `notify.title` in UTF-16 code units.
pub const MAX_NOTIFY_TITLE_UTF16: usize = 120;
/// Upper bound of `notify.body` in UTF-16 code units.
pub const MAX_NOTIFY_BODY_UTF16: usize = 240;
/// Upper bound of `open_external.url` in UTF-16 code units.
pub const MAX_EXTERNAL_URL_UTF16: usize = 8192;

/// Why a value was rejected. Never contains the value itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ValueError {
    #[error("secret key does not match ^[a-z0-9][a-z0-9._/-]{{0,127}}$")]
    SecretKey,
    #[error("key is not 43-88 base64 characters")]
    Base64Key,
    #[error("bootstrap secret must be 43-256 characters")]
    BootstrapSecret,
    #[error("value is longer than allowed")]
    TooLong,
    #[error("value must not be empty")]
    Empty,
    #[error("integer out of range")]
    OutOfRange,
    #[error("value is not a URL")]
    NotAUrl,
}

/// Length in UTF-16 code units, i.e. JavaScript's `String.prototype.length`.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

// ------------------------------------------------------------------ helpers

/// Deserializes a JSON number the way `z.number().int()` accepts it: any
/// number with no fractional part within the safe-integer range (so `3.0`
/// is accepted, `3.5`, `true` and `"3"` are not).
fn de_safe_int<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let n = serde_json::Number::deserialize(d)?;
    let value = if let Some(i) = n.as_i64() {
        i
    } else if let Some(f) = n.as_f64() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let candidate = f as i64;
        #[allow(clippy::cast_precision_loss, clippy::float_cmp)]
        let exact = f.fract() == 0.0 && candidate as f64 == f;
        if !exact {
            return Err(de::Error::custom("expected an integer"));
        }
        candidate
    } else {
        return Err(de::Error::custom("expected an integer"));
    };
    if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        return Err(de::Error::custom("integer outside the safe range"));
    }
    Ok(value)
}

fn de_u16_in<'de, D: Deserializer<'de>>(d: D, min: u16) -> Result<u16, D::Error> {
    let v = de_safe_int(d)?;
    u16::try_from(v)
        .ok()
        .filter(|p| *p >= min)
        .ok_or_else(|| de::Error::custom(ValueError::OutOfRange))
}

fn de_port<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    de_u16_in(d, 1)
}

fn de_port_or_zero<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    de_u16_in(d, 0)
}

fn de_protocol<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = de_safe_int(d)?;
    if v == i64::from(PROTOCOL_VERSION) {
        Ok(PROTOCOL_VERSION)
    } else {
        Err(de::Error::custom("unsupported protocol version"))
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes fields by reference
fn ser_protocol<S: Serializer>(_: &u32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u32(PROTOCOL_VERSION)
}

fn de_nonneg<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = de_safe_int(d)?;
    u64::try_from(v).map_err(|_| de::Error::custom(ValueError::OutOfRange))
}

/// `value: z.string().nullable()`: the key must be present (null or string).
fn de_required_nullable<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<RedactedString>, D::Error> {
    Option::<String>::deserialize(d).map(|v| v.map(RedactedString::new))
}

/// Declares a validated string newtype that (de)serializes as a JSON string.
macro_rules! string_newtype {
    ($(#[$meta:meta])* $name:ident, secret = $secret:tt, $check:expr) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            /// Validates and wraps `value`.
            pub fn new(value: impl Into<String>) -> Result<Self, ValueError> {
                let value = value.into();
                let check: fn(&str) -> Result<(), ValueError> = $check;
                match check(&value) {
                    Ok(()) => Ok(Self(value)),
                    Err(e) => {
                        let mut value = value;
                        value.zeroize();
                        Err(e)
                    }
                }
            }

            /// The validated value.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = ValueError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(d)?;
                Self::new(raw).map_err(de::Error::custom)
            }
        }

        string_newtype!(@debug $name, $secret);
    };
    (@debug $name:ident, true) => {
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("<redacted>")
            }
        }
        impl Drop for $name {
            fn drop(&mut self) {
                self.0.zeroize();
            }
        }
        impl ZeroizeOnDrop for $name {}
    };
    (@debug $name:ident, false) => {
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }
    };
}

fn check_secret_key(s: &str) -> Result<(), ValueError> {
    let bytes = s.as_bytes();
    let first_ok = bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes.iter().skip(1).all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'/' | b'-')
    });
    if first_ok && rest_ok && bytes.len() <= 128 {
        Ok(())
    } else {
        Err(ValueError::SecretKey)
    }
}

fn check_base64_key(s: &str) -> Result<(), ValueError> {
    let body = s.trim_end_matches('=');
    let padding = s.len() - body.len();
    let alphabet = body
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'_' | b'-'));
    if padding <= 2 && (43..=88).contains(&body.len()) && alphabet {
        Ok(())
    } else {
        Err(ValueError::Base64Key)
    }
}

fn check_bootstrap(s: &str) -> Result<(), ValueError> {
    if (43..=256).contains(&utf16_len(s)) {
        Ok(())
    } else {
        Err(ValueError::BootstrapSecret)
    }
}

fn check_max(s: &str, max: usize) -> Result<(), ValueError> {
    if utf16_len(s) <= max {
        Ok(())
    } else {
        Err(ValueError::TooLong)
    }
}

fn check_non_empty(s: &str) -> Result<(), ValueError> {
    if s.is_empty() {
        Err(ValueError::Empty)
    } else {
        Ok(())
    }
}

string_newtype!(
    /// A secret-store key the server may ask the shell to hold
    /// (`^[a-z0-9][a-z0-9._/-]{0,127}$`). Keys can name accounts, so `Debug`
    /// prints only the length.
    SecretKey,
    secret = false,
    check_secret_key
);

string_newtype!(
    /// A 256-bit key, base64 or base64url (`^[A-Za-z0-9+/_-]{43,88}={0,2}$`).
    Base64Key,
    secret = true,
    check_base64_key
);

string_newtype!(
    /// The per-launch bootstrap secret (43-256 characters).
    BootstrapSecret,
    secret = true,
    check_bootstrap
);

string_newtype!(
    /// The value of `secret.set` (at most 65 536 UTF-16 code units).
    SecretValue,
    secret = true,
    |s| check_max(s, MAX_SECRET_VALUE_UTF16)
);

string_newtype!(
    /// `notify.title` (at most 120 UTF-16 code units).
    NotifyTitle,
    secret = false,
    |s| check_max(s, MAX_NOTIFY_TITLE_UTF16)
);

string_newtype!(
    /// `notify.body` (at most 240 UTF-16 code units; empty unless the owner
    /// opted into sender display).
    NotifyBody,
    secret = false,
    |s| check_max(s, MAX_NOTIFY_BODY_UTF16)
);

string_newtype!(
    /// A non-empty string (`z.string().min(1)`).
    NonEmptyString,
    secret = false,
    check_non_empty
);

fn check_has_scheme(s: &str) -> Result<(), ValueError> {
    match s.split_once(':') {
        Some((scheme, _))
            if scheme
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) =>
        {
            Ok(())
        }
        _ => Err(ValueError::NotAUrl),
    }
}

string_newtype!(
    /// `open_external.url`: at most 8192 UTF-16 code units with a scheme.
    /// Consumers must still apply their own URL policy (allowed schemes,
    /// credentials, whitespace); this type only enforces the contract bounds.
    ExternalUrl,
    secret = false,
    |s| {
        check_max(s, MAX_EXTERNAL_URL_UTF16)?;
        check_has_scheme(s)
    }
);

string_newtype!(
    /// A URL string (`z.string().url()`, approximated as "starts with a
    /// scheme"). Used for `ready.origin`, which the shell validates strictly.
    UrlString,
    secret = false,
    check_has_scheme
);

impl SecretKey {
    /// `Debug` must not reveal the key; this is the safe summary.
    pub fn redacted_len(&self) -> usize {
        self.0.len()
    }
}

/// A secret string without a length bound (`secret.result.value`).
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedString(String);

impl Drop for RedactedString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for RedactedString {}

impl RedactedString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Serialize for RedactedString {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

/// A request or reply id (`z.number().int()`, safe-integer range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct RequestId(i64);

impl RequestId {
    pub fn new(value: i64) -> Result<Self, ValueError> {
        if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
            Ok(Self(value))
        } else {
            Err(ValueError::OutOfRange)
        }
    }
    pub fn get(self) -> i64 {
        self.0
    }
}

impl<'de> Deserialize<'de> for RequestId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        de_safe_int(d).map(Self)
    }
}

// ------------------------------------------------------------ shell -> server

/// `init`: everything the server needs to start. Sent once, first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Init {
    #[serde(serialize_with = "ser_protocol", deserialize_with = "de_protocol")]
    pub protocol: u32,
    /// Absolute path of the per-install data directory.
    pub data_dir: NonEmptyString,
    /// `embedded` to serve the UI built into the server, or a directory path
    /// (development only).
    pub web_root: NonEmptyString,
    /// 256-bit database key from the Keychain, base64.
    pub database_key: Base64Key,
    /// Independent 256-bit key for the attachment and raw-message store
    /// (AES-256-GCM blob store), base64.
    pub blob_key: Base64Key,
    /// Per-launch secret the shell later exchanges for its session cookie.
    pub bootstrap_secret: BootstrapSecret,
    /// Preferred loopback port from the previous run, or 0 for any free port.
    #[serde(deserialize_with = "de_port_or_zero")]
    pub preferred_port: u16,
    /// Start on synthetic demo data with no real accounts.
    pub demo: bool,
}

/// `secret.result`: the shell's answer to a `secret.*` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretResult {
    pub id: RequestId,
    pub ok: bool,
    /// Present for a successful `secret.get` of an existing key; `null` when
    /// the key does not exist and for `set`/`delete`. Always serialized,
    /// never omitted.
    #[serde(deserialize_with = "de_required_nullable")]
    pub value: Option<RedactedString>,
}

/// Messages from the desktop app (shell) to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ShellToServer {
    #[serde(rename = "init")]
    Init(Init),
    #[serde(rename = "secret.result")]
    SecretResult(SecretResult),
    #[serde(rename = "shutdown")]
    Shutdown,
}

// ------------------------------------------------------------ server -> shell

/// `ready`: the server is listening.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ready {
    #[serde(serialize_with = "ser_protocol", deserialize_with = "de_protocol")]
    pub protocol: u32,
    #[serde(deserialize_with = "de_port")]
    pub port: u16,
    /// Exact origin the shell must load: always `http://127.0.0.1:<port>`.
    /// Only the contract's bound (`z.string().url()`, approximated as "has a
    /// scheme") is checked here; the shell validates it strictly.
    pub origin: UrlString,
    pub server_version: String,
}

/// `fatal.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FatalCode {
    BadInit,
    DatabaseKeyRejected,
    MigrationFailed,
    PortUnavailable,
    Internal,
}

impl FatalCode {
    pub const ALL: [Self; 5] = [
        Self::BadInit,
        Self::DatabaseKeyRejected,
        Self::MigrationFailed,
        Self::PortUnavailable,
        Self::Internal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadInit => "bad_init",
            Self::DatabaseKeyRejected => "database_key_rejected",
            Self::MigrationFailed => "migration_failed",
            Self::PortUnavailable => "port_unavailable",
            Self::Internal => "internal",
        }
    }
}

/// `fatal`: the server cannot start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fatal {
    pub code: FatalCode,
    /// Display-safe explanation.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretGet {
    pub id: RequestId,
    pub key: SecretKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretSet {
    pub id: RequestId,
    pub key: SecretKey,
    pub value: SecretValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretDelete {
    pub id: RequestId,
    pub key: SecretKey,
}

/// Unread inbox count for the Dock badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Badge {
    #[serde(deserialize_with = "de_nonneg")]
    pub count: u64,
}

/// `activity.state`: coarse activity for the menu-bar item. Never carries
/// account or mail detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    /// Nothing in progress and nothing needs the owner.
    Idle,
    /// At least one account is synchronizing.
    Syncing,
    /// At least one account needs the owner (authorization or a persistent error).
    Attention,
}

impl ActivityState {
    pub const ALL: [Self; 3] = [Self::Idle, Self::Syncing, Self::Attention];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Syncing => "syncing",
            Self::Attention => "attention",
        }
    }
}

/// Coarse activity for the menu-bar item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub state: ActivityState,
}

/// A native notification request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notify {
    pub title: NotifyTitle,
    pub body: NotifyBody,
}

/// Messages from the server to the desktop app (shell).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerToShell {
    #[serde(rename = "ready")]
    Ready(Ready),
    #[serde(rename = "fatal")]
    Fatal(Fatal),
    #[serde(rename = "secret.get")]
    SecretGet(SecretGet),
    #[serde(rename = "secret.set")]
    SecretSet(SecretSet),
    #[serde(rename = "secret.delete")]
    SecretDelete(SecretDelete),
    #[serde(rename = "activity")]
    Activity(Activity),
    #[serde(rename = "badge")]
    Badge(Badge),
    #[serde(rename = "notify")]
    Notify(Notify),
}

// --------------------------------------------------------------- web -> shell

/// `remote_images`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteImages {
    pub enabled: bool,
}

/// `open_external`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenExternal {
    pub url: ExternalUrl,
}

/// Messages the web UI may post to the shell. This type mirrors the zod
/// schema (unknown keys are ignored, as zod strips them); the desktop app's
/// bridge applies a stricter, field-exact check on top.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WebToShell {
    #[serde(rename = "open_external")]
    OpenExternal(OpenExternal),
    #[serde(rename = "ui_ready")]
    UiReady,
    #[serde(rename = "show_host_settings")]
    ShowHostSettings,
    #[serde(rename = "remote_images")]
    RemoteImages(RemoteImages),
}

/// Commands the shell dispatches into the web UI (menu items, shortcuts) as a
/// `shell-command` `CustomEvent` whose `detail` is the string value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellCommand {
    Compose,
    Search,
    CommandPalette,
    Reply,
    ReplyAll,
    Forward,
    Done,
    ToggleRead,
    Undo,
    Next,
    Previous,
    Settings,
    Shortcuts,
    ToggleSidebar,
    Refresh,
}

impl ShellCommand {
    /// Every command, in contract order.
    pub const ALL: [Self; 15] = [
        Self::Compose,
        Self::Search,
        Self::CommandPalette,
        Self::Reply,
        Self::ReplyAll,
        Self::Forward,
        Self::Done,
        Self::ToggleRead,
        Self::Undo,
        Self::Next,
        Self::Previous,
        Self::Settings,
        Self::Shortcuts,
        Self::ToggleSidebar,
        Self::Refresh,
    ];

    /// The wire value (`detail` of the `shell-command` event).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compose => "compose",
            Self::Search => "search",
            Self::CommandPalette => "command_palette",
            Self::Reply => "reply",
            Self::ReplyAll => "reply_all",
            Self::Forward => "forward",
            Self::Done => "done",
            Self::ToggleRead => "toggle_read",
            Self::Undo => "undo",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Settings => "settings",
            Self::Shortcuts => "shortcuts",
            Self::ToggleSidebar => "toggle_sidebar",
            Self::Refresh => "refresh",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == value)
    }
}
