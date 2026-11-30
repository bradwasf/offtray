//! Structured search (`search.ts`).
//!
//! Produced by the query parser in `offtray-mail` and executed by
//! `offtray-storage`. It carries values only: the storage layer binds every
//! value as a parameter and quotes full-text terms itself. This is an internal
//! type (a TypeScript interface, not an HTTP schema); its JSON form matches the
//! interface, with `after`/`before` as epoch milliseconds.

use serde::{Deserialize, Serialize};

use crate::ids::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchPlacement {
    Inbox,
    Archive,
    Sent,
    Drafts,
    Trash,
    Junk,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchFilter {
    /// Free-text terms and quoted phrases (AND), matched against subject,
    /// sender, recipients and body.
    pub text: Vec<String>,
    /// Each entry must match (AND).
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub has_attachment: Option<bool>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub unread: Option<bool>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub starred: Option<bool>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub placement: Option<SearchPlacement>,
    /// On received time.
    #[serde(with = "epoch_millis")]
    pub after: Option<Instant>,
    #[serde(with = "epoch_millis")]
    pub before: Option<Instant>,
}

/// `number | null` epoch milliseconds <-> `Option<Instant>`.
mod epoch_millis {
    use serde::{Deserialize, Deserializer, Serializer, de};

    use crate::ids::Instant;

    #[allow(clippy::ref_option, clippy::trivially_copy_pass_by_ref)]
    pub fn serialize<S: Serializer>(value: &Option<Instant>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(i) => s.serialize_i64(i.as_millis()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Instant>, D::Error> {
        Option::<i64>::deserialize(d)?
            .map(|ms| Instant::from_millis(ms).map_err(de::Error::custom))
            .transpose()
    }
}
