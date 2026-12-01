//! The opaque sync cursor: `g1.` + base64url(JSON). Validated strictly;
//! anything unexpected is `invalid_cursor`.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use offtray_contracts::provider::ProviderError;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "g1.";
const MAX_LEN: usize = 512 * 1024;

/// State of the initial listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Initial {
    /// Page token of the next `messages.list` page; `None` for the first page.
    pub page: Option<String>,
    /// Lower bound (epoch ms) of the initial sync.
    pub since: Option<i64>,
    pub done: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cursor {
    /// History id: the baseline recorded before the initial listing, then
    /// the `startHistoryId` of the next incremental call.
    pub h: u64,
    /// Present while the initial listing runs.
    pub init: Option<Initial>,
    /// History items of the page starting after `h` already reported.
    pub skip: u32,
    /// Mailboxes announced so far: label id to fingerprint.
    pub labels: BTreeMap<String, u64>,
    /// Message count of the finished initial listing, reported as progress
    /// until the first incremental catch-up completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fin: Option<u64>,
}

fn invalid(what: &str) -> ProviderError {
    ProviderError::invalid_cursor("The sync state is not usable; a full sync is needed.")
        .with_diagnostic(format!("cursor:{what}"))
}

fn valid_page_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= 2048 && t.bytes().all(|b| b.is_ascii_graphic())
}

impl Cursor {
    pub(crate) fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    pub(crate) fn decode(text: &str) -> Result<Self, ProviderError> {
        if text.len() > MAX_LEN {
            return Err(invalid("length"));
        }
        let body = text.strip_prefix(PREFIX).ok_or_else(|| invalid("prefix"))?;
        let json = URL_SAFE_NO_PAD
            .decode(body)
            .map_err(|_| invalid("encoding"))?;
        let cursor: Self = serde_json::from_slice(&json).map_err(|_| invalid("schema"))?;
        if cursor.h == 0 {
            return Err(invalid("history"));
        }
        if let Some(init) = &cursor.init
            && init.page.as_deref().is_some_and(|p| !valid_page_token(p))
        {
            return Err(invalid("page"));
        }
        if cursor.labels.keys().any(|k| !crate::api::is_gmail_id(k)) {
            return Err(invalid("labels"));
        }
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_garbage() {
        let c = Cursor {
            h: 42,
            init: Some(Initial {
                page: Some("p1".to_owned()),
                since: None,
                done: 3,
                total: Some(9),
            }),
            skip: 0,
            labels: BTreeMap::from([("INBOX".to_owned(), 7)]),
            fin: None,
        };
        assert_eq!(Cursor::decode(&c.encode()).ok(), Some(c));
        for bad in [
            "",
            "g1.",
            "g1.!!!",
            "x1.e30",
            "not-a-valid-cursor",
            "\u{0}\u{1}",
        ] {
            assert!(Cursor::decode(bad).is_err(), "{bad:?}");
        }
    }
}
