//! The sync cursor: `m1.` followed by base64url JSON. It holds, per folder,
//! the Graph link to continue from (an `@odata.nextLink` mid-round, an
//! `@odata.deltaLink` between rounds), how much of the current page was
//! already reported, and the mailboxes already announced. Decoding is
//! strict: unknown fields, bad ids, links that do not point at the
//! configured Graph origin, or oversized values are `invalid_cursor`.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use offtray_contracts::provider::ProviderError;
use serde::{Deserialize, Serialize};

use crate::api::{LinkKind, MAX_LINK_LEN, is_graph_id, link_target};
use crate::endpoints::Origin;

const PREFIX: &str = "m1.";
/// Largest encoded cursor accepted.
const MAX_CURSOR_LEN: usize = 8 * 1024 * 1024;
/// Most folders tracked.
pub(crate) const MAX_FOLDERS: usize = 5000;

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_false(b: &bool) -> bool {
    !*b
}

/// Sync state of one folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FolderState {
    /// Where to continue: a `nextLink` while `p`, else a `deltaLink`. `None`
    /// before the folder's first round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l: Option<String>,
    /// A round is in progress (or due) for this folder.
    #[serde(default, skip_serializing_if = "is_false")]
    pub p: bool,
    /// Items of the page at `l` already reported.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub s: u32,
    /// Page size the page at `l` was requested with (set while `s > 0`, so
    /// the page is requested again with the same size).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub z: u32,
    /// The folder's delta uses the `receivedDateTime` filter.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fl: bool,
    /// Never use the filter for this folder (a filtered round hit Graph's cap).
    #[serde(default, skip_serializing_if = "is_false")]
    pub nf: bool,
    /// Items seen in the current filtered first round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u64>,
}

/// The whole cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cursor {
    /// The initial-sync lower bound (epoch milliseconds), fixed by the
    /// first call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// Still in the first pass over every folder.
    #[serde(default, skip_serializing_if = "is_false")]
    pub initial: bool,
    /// Messages reported in the first pass (progress).
    #[serde(default)]
    pub done: u64,
    /// Announced mailboxes: folder id to fingerprint.
    #[serde(default)]
    pub mb: BTreeMap<String, u32>,
    /// Per-folder sync state.
    #[serde(default)]
    pub f: BTreeMap<String, FolderState>,
}

impl Cursor {
    pub(crate) fn new(since: Option<i64>) -> Self {
        Self {
            since,
            initial: true,
            ..Self::default()
        }
    }

    pub(crate) fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    pub(crate) fn decode(text: &str, graph: &Origin) -> Result<Self, ProviderError> {
        let bad = |why: &str| {
            ProviderError::invalid_cursor("The sync position is not valid; a full sync is needed.")
                .with_diagnostic(format!("cursor:{why}"))
        };
        if text.len() > MAX_CURSOR_LEN {
            return Err(bad("size"));
        }
        let body = text.strip_prefix(PREFIX).ok_or_else(|| bad("prefix"))?;
        let bytes = URL_SAFE_NO_PAD.decode(body).map_err(|_| bad("encoding"))?;
        let c: Self = serde_json::from_slice(&bytes).map_err(|_| bad("json"))?;
        if c.f.len() > MAX_FOLDERS || c.mb.len() > MAX_FOLDERS {
            return Err(bad("folders"));
        }
        if !c.mb.keys().chain(c.f.keys()).all(|id| is_graph_id(id)) {
            return Err(bad("folder-id"));
        }
        for s in c.f.values() {
            if s.s > 10_000 || s.z > 1000 || (s.s > 0 && s.z == 0) {
                return Err(bad("skip"));
            }
            if let Some(l) = &s.l
                && (l.len() > MAX_LINK_LEN || link_target(graph, l, LinkKind::Messages).is_none())
            {
                return Err(bad("link"));
            }
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoints::MicrosoftEndpoints;

    #[test]
    fn round_trips_and_rejects_foreign_links() {
        let graph = MicrosoftEndpoints::microsoft().graph;
        let mut c = Cursor::new(Some(5));
        c.mb.insert("AAMk=".to_owned(), 7);
        c.f.insert(
            "AAMk=".to_owned(),
            FolderState {
                l: Some("https://graph.microsoft.com/v1.0/me/mailfolders('AAMk=')/messages/delta?$deltatoken=x".to_owned()),
                ..FolderState::default()
            },
        );
        let text = c.encode();
        assert_eq!(Cursor::decode(&text, &graph).ok(), Some(c.clone()));
        let mut evil = c;
        if let Some(s) = evil.f.get_mut("AAMk=") {
            s.l = Some(
                "https://evil.example/v1.0/me/mailfolders('a')/messages/delta?$deltatoken=x"
                    .to_owned(),
            );
        }
        assert!(Cursor::decode(&evil.encode(), &graph).is_err());
        for bad in ["", "m1.", "m1.!!", "x1.e30", "m1.eyJ6IjoxfQ"] {
            assert!(Cursor::decode(bad, &graph).is_err(), "{bad}");
        }
    }
}
