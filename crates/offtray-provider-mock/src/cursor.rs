//! Opaque sync cursors. The engine never parses them; the adapter validates
//! them like any external input and reports `invalid_cursor` for anything it
//! cannot honour.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use offtray_contracts::provider::ProviderError;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "mock1.";
const MAX_LEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "p", deny_unknown_fields)]
pub(crate) enum CursorState {
    /// Initial sync in progress.
    #[serde(rename = "i")]
    Initial {
        /// Server generation (dataset anchor); a reseeded server rejects old cursors.
        g: i64,
        /// Cursor epoch; bumped by `expire_cursors`.
        e: u32,
        /// Baseline: change-log sequence when the initial sync started.
        b: u64,
        /// Last row emitted (`-1` before the first).
        r: i64,
        /// Messages emitted so far.
        d: u64,
        /// Messages to emit in total (fixed at the start).
        t: u64,
        /// Highest mailbox ordinal announced.
        mk: u32,
        /// `since` of this initial sync, epoch ms.
        sn: Option<i64>,
    },
    /// Incremental: replaying the change log.
    #[serde(rename = "h")]
    History {
        g: i64,
        e: u32,
        /// Last change-log sequence delivered.
        s: u64,
        sn: Option<i64>,
    },
}

impl CursorState {
    pub(crate) const fn generation(&self) -> (i64, u32) {
        match *self {
            Self::Initial { g, e, .. } | Self::History { g, e, .. } => (g, e),
        }
    }
}

pub(crate) fn invalid(diagnostic: &str) -> ProviderError {
    ProviderError::invalid_cursor("The sync position is no longer valid for this account.")
        .with_diagnostic(diagnostic)
}

pub(crate) fn encode(state: &CursorState) -> String {
    let json = serde_json::to_vec(state).unwrap_or_default();
    format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
}

pub(crate) fn decode(cursor: &str) -> Result<CursorState, ProviderError> {
    if cursor.len() > MAX_LEN {
        return Err(invalid("cursor:length"));
    }
    let body = cursor
        .strip_prefix(PREFIX)
        .ok_or_else(|| invalid("cursor:prefix"))?;
    let json = URL_SAFE_NO_PAD
        .decode(body.as_bytes())
        .map_err(|_| invalid("cursor:encoding"))?;
    let state: CursorState = serde_json::from_slice(&json).map_err(|_| invalid("cursor:shape"))?;
    if let CursorState::Initial { r, d, t, .. } = state
        && (r < -1 || d > t)
    {
        return Err(invalid("cursor:range"));
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn round_trip_and_rejections() {
        let s = CursorState::History {
            g: 5,
            e: 1,
            s: 9,
            sn: None,
        };
        assert_eq!(decode(&encode(&s)).unwrap(), s);
        for bad in ["", "mock1.", "mock1.!!!", "nope", "mock1.e30"] {
            assert!(decode(bad).is_err(), "{bad}");
        }
        let long = format!("mock1.{}", "A".repeat(2000));
        assert!(decode(&long).is_err());
    }
}
