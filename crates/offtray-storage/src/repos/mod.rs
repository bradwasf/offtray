//! Repositories. Each has a read half (on [`Rx`](crate::Rx)) and a write half
//! (on [`Tx`](crate::Tx)) that dereferences to the read half.
//!
//! Every lookup by id takes an optional account scope: an id from another
//! account behaves exactly like a missing one (`None`, `false` or
//! `StorageError::NotFound`).

use offtray_contracts::domain::MailboxRole;
use offtray_contracts::ids::{AccountId, is_opaque_id};
use rusqlite::types::ToSql;
use rusqlite::{Connection, Row};

use crate::error::{Result, StorageError};

pub mod accounts;
pub mod ai_settings;
pub mod auth;
pub mod blobs;
pub mod conversations;
pub mod correspondents;
pub mod drafts;
pub mod folders;
pub mod mailboxes;
pub mod messages;
pub mod push;
pub mod queues;
pub mod search;
pub mod settings;
pub mod snoozes;
pub mod sync;

/// Defines the read/write pair of a repository.
macro_rules! repo {
    ($(#[$m:meta])* $read:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone)]
        pub struct $read<'a> {
            pub(crate) rx: &'a crate::tx::Rx<'a>,
        }
    };
    ($(#[$m:meta])* $read:ident, $write:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone)]
        pub struct $read<'a> {
            pub(crate) rx: &'a crate::tx::Rx<'a>,
        }

        $(#[$m])*
        ///
        /// Write half; dereferences to the read half.
        #[derive(Debug, Clone)]
        pub struct $write<'a> {
            pub(crate) tx: &'a crate::tx::Tx<'a>,
            read: $read<'a>,
        }

        impl<'a> $write<'a> {
            pub(crate) fn new(tx: &'a crate::tx::Tx<'a>) -> Self {
                Self { tx, read: $read { rx: tx } }
            }
        }

        impl<'a> ::std::ops::Deref for $write<'a> {
            type Target = $read<'a>;
            fn deref(&self) -> &$read<'a> {
                &self.read
            }
        }
    };
}
pub(crate) use repo;

/// Optional account scope of a lookup.
pub type Scope<'a> = Option<&'a AccountId>;

/// True when `account` is allowed by `scope`.
pub(crate) fn in_scope(scope: Scope<'_>, account: &str) -> bool {
    scope.is_none_or(|s| s.as_str() == account)
}

/* ----------------------------------------------------------- query helper */

/// A named parameter list. Names absent from the statement are skipped, so
/// one list can serve several constant SQL variants.
pub(crate) type Named<'a> = [(&'a str, &'a dyn ToSql)];

/// Run a cached statement with named parameters and map every row.
pub(crate) fn query_named<T>(
    conn: &Connection,
    sql: &str,
    params: &Named<'_>,
    mut f: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = conn.prepare_cached(sql)?;
    stmt.clear_bindings();
    for (name, value) in params {
        if let Some(idx) = stmt.parameter_index(name)? {
            stmt.raw_bind_parameter(idx, value)?;
        }
    }
    let mut rows = stmt.raw_query();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(f(row)?);
    }
    Ok(out)
}

/// Execute a cached statement with named parameters; returns changed rows.
pub(crate) fn execute_named(conn: &Connection, sql: &str, params: &Named<'_>) -> Result<usize> {
    let mut stmt = conn.prepare_cached(sql)?;
    stmt.clear_bindings();
    for (name, value) in params {
        if let Some(idx) = stmt.parameter_index(name)? {
            stmt.raw_bind_parameter(idx, value)?;
        }
    }
    Ok(stmt.raw_execute()?)
}

/* -------------------------------------------------------------- placement */

/// A message's single placement. The same six values as the search filter.
pub use offtray_contracts::search::SearchPlacement as Placement;

/// Exactly one placement per message, from the roles of the mailboxes
/// holding it, with precedence trash > junk > drafts > inbox > sent >
/// archive. A message in no special mailbox (a Gmail message without INBOX,
/// an IMAP message in a user folder or in the Archive folder) is `archive`.
/// Roles `all`, `starred` and `important` do not affect placement.
pub fn placement_for_roles(roles: impl IntoIterator<Item = Option<MailboxRole>>) -> Placement {
    const ORDER: [Placement; 5] = [
        Placement::Trash,
        Placement::Junk,
        Placement::Drafts,
        Placement::Inbox,
        Placement::Sent,
    ];
    let mut has = [false; 5];
    for r in roles.into_iter().flatten() {
        match r {
            MailboxRole::Trash => has[0] = true,
            MailboxRole::Junk => has[1] = true,
            MailboxRole::Drafts => has[2] = true,
            MailboxRole::Inbox => has[3] = true,
            MailboxRole::Sent => has[4] = true,
            MailboxRole::Archive
            | MailboxRole::All
            | MailboxRole::Starred
            | MailboxRole::Important => {}
        }
    }
    ORDER
        .iter()
        .zip(has)
        .find_map(|(p, h)| h.then_some(*p))
        .unwrap_or(Placement::Archive)
}

/// The same rule in SQL, recomputing one message's placement. Binds `?1` =
/// message id.
pub(crate) const PLACEMENT_SQL: &str = "
UPDATE messages SET placement = coalesce((
  SELECT CASE
    WHEN sum(mb.role = 'trash') > 0 THEN 'trash'
    WHEN sum(mb.role = 'junk') > 0 THEN 'junk'
    WHEN sum(mb.role = 'drafts') > 0 THEN 'drafts'
    WHEN sum(mb.role = 'inbox') > 0 THEN 'inbox'
    WHEN sum(mb.role = 'sent') > 0 THEN 'sent'
    ELSE 'archive' END
  FROM message_mailboxes mm JOIN mailboxes mb ON mb.id = mm.mailbox_id
  WHERE mm.message_id = messages.id), 'archive')
WHERE id = ?1";

/* ---------------------------------------------------------- keyset cursor */

/// Position after which the next page starts: (last_message_at, id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Keyset {
    pub(crate) t: i64,
    pub(crate) id: String,
}

impl Keyset {
    /// Sorts after every real row (`~` is above every opaque-id character).
    pub(crate) fn first_page() -> Self {
        Self {
            t: i64::MAX,
            id: "~".to_owned(),
        }
    }

    pub(crate) fn encode(&self) -> Result<offtray_contracts::Cursor> {
        offtray_contracts::Cursor::new(format!("1.{}.{}", self.t, self.id))
            .map_err(|_| StorageError::InvalidCursor)
    }

    /// Decode an opaque cursor; anything malformed is `InvalidCursor`.
    pub(crate) fn decode(cursor: Option<&offtray_contracts::Cursor>) -> Result<Self> {
        let Some(c) = cursor else {
            return Ok(Self::first_page());
        };
        let mut parts = c.as_str().splitn(3, '.');
        let (Some("1"), Some(t), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(StorageError::InvalidCursor);
        };
        let valid_t = !t.is_empty()
            && t.len() <= 20
            && t.strip_prefix('-')
                .unwrap_or(t)
                .bytes()
                .all(|b| b.is_ascii_digit());
        if !valid_t || !is_opaque_id(id) {
            return Err(StorageError::InvalidCursor);
        }
        let t = t.parse::<i64>().map_err(|_| StorageError::InvalidCursor)?;
        Ok(Self {
            t,
            id: id.to_owned(),
        })
    }
}

/// Clamp a page size to 1..=max.
pub(crate) fn clamp_limit(limit: u32, max: u32) -> i64 {
    i64::from(limit.clamp(1, max))
}
