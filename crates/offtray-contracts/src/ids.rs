//! Identifiers, cursors and timestamps (`ids.ts`).
//!
//! Every identifier is a validated newtype: the only ways to obtain one are
//! the fallible constructor, `FromStr`, `TryFrom` and `Deserialize`, which all
//! apply the same check as the TypeScript pattern (1-64 characters of
//! `[A-Za-z0-9_-]`). Holding an `AccountId` therefore proves it is well formed.

mod instant;

pub use instant::{Instant, InstantError};

use crate::validate::utf16_len;

/// A string that failed the syntax check of a validated newtype.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {kind}: {reason}")]
pub struct InvalidId {
    /// Name of the type, e.g. `AccountId`.
    pub kind: &'static str,
    /// Display-safe reason. Never contains the rejected value.
    pub reason: &'static str,
}

/// True for 1-64 characters of `[A-Za-z0-9_-]` (the opaque id pattern).
pub fn is_opaque_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Defines a validated string newtype with the usual trait set.
macro_rules! validated_string {
    ($(#[$meta:meta])* $name:ident, $check:expr, $reason:literal) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, ::serde::Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Validate and wrap `value`.
            pub fn new(value: impl Into<String>) -> Result<Self, $crate::ids::InvalidId> {
                let value = value.into();
                let check: fn(&str) -> bool = $check;
                if check(&value) {
                    Ok(Self(value))
                } else {
                    Err($crate::ids::InvalidId { kind: stringify!($name), reason: $reason })
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl ::std::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.debug_tuple(stringify!($name)).field(&self.0).finish()
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::ids::InvalidId;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = $crate::ids::InvalidId;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = $crate::ids::InvalidId;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = <String as ::serde::Deserialize>::deserialize(deserializer)?;
                Self::new(raw).map_err(serde::de::Error::custom)
            }
        }

        impl $crate::validate::Validate for $name {
            fn validate_into(&self, _: &mut $crate::validate::Validator) {}
        }
    };
}

pub(crate) use validated_string;

macro_rules! opaque_ids {
    ($($(#[$meta:meta])* $name:ident;)*) => {
        $(
            validated_string!(
                $(#[$meta])*
                $name,
                is_opaque_id,
                "expected 1-64 characters of A-Z, a-z, 0-9, '_' or '-'"
            );
        )*
    };
}

opaque_ids! {
    /// Account identifier minted by the server.
    AccountId;
    /// Sending identity of an account.
    IdentityId;
    /// Folder or label of an account.
    MailboxId;
    ConversationId;
    MessageId;
    AttachmentId;
    DraftId;
    OutboxId;
    /// An app-only folder (ADR 0025).
    FolderId;
    /// A routing rule of an app-only folder (ADR 0025).
    FolderRuleId;
    /// Client-generated idempotency key for a mutation.
    OperationId;
    SessionId;
}

validated_string!(
    /// Opaque keyset-pagination cursor (1-1024 characters). Clients must not parse it.
    Cursor,
    |s| (1..=1024).contains(&utf16_len(s)),
    "expected 1-1024 characters"
);
