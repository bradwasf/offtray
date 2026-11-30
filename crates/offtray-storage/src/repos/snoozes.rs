//! App-only snoozes. A conversation is "snoozed" while it has an active
//! snooze whose wake time is in the future; an overdue snooze no longer hides
//! it even before the waker marks it woken, so a restart can never lose a
//! wake-up. Wake times are UTC; the owner's IANA timezone is kept for display
//! and preset rules.

use offtray_contracts::ids::{AccountId, ConversationId, Instant};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{Scope, query_named, repo};
use crate::error::{Result, StorageError};
use crate::util::{self, id_col};

repo!(
    /// Snoozes.
    Snoozes,
    SnoozesMut
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnoozeState {
    Active,
    Woken,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snooze {
    pub id: String,
    pub conversation_id: ConversationId,
    pub account_id: AccountId,
    pub wake_at: Instant,
    pub timezone: String,
    pub state: SnoozeState,
    pub created_at: Instant,
}

const COLS: &str = "id, conversation_id, account_id, wake_at, timezone, state, created_at";

fn snooze_row(r: &Row<'_>) -> rusqlite::Result<Snooze> {
    Ok(Snooze {
        id: r.get(0)?,
        conversation_id: id_col(r, 1)?,
        account_id: id_col(r, 2)?,
        wake_at: util::instant(r.get(3)?),
        timezone: r.get(4)?,
        state: util::enum_col(r, 5)?,
        created_at: util::instant(r.get(6)?),
    })
}

impl Snoozes<'_> {
    pub fn active(&self, conversation: &ConversationId) -> Result<Option<Snooze>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "SELECT {COLS} FROM snoozes WHERE conversation_id = ?1 AND state = 'active'"
            ))?
            .query_row([conversation.as_str()], snooze_row)
            .optional()?)
    }

    /// Active snoozes whose wake time has passed, including ones that came
    /// due while the server was down.
    pub fn list_due(&self, now: Option<Instant>) -> Result<Vec<Snooze>> {
        let now = now.map_or(self.rx.now, Instant::as_millis);
        query_named(
            self.rx.conn,
            &format!(
                "SELECT {COLS} FROM snoozes WHERE state = 'active' AND wake_at <= :now ORDER BY wake_at, id"
            ),
            &[(":now", &now)],
            snooze_row,
        )
    }

    /// The earliest active wake time (for scheduling one timer, not polling).
    pub fn next_wake_at(&self) -> Result<Option<Instant>> {
        let v: Option<i64> = self.rx.conn.query_row(
            "SELECT min(wake_at) FROM snoozes WHERE state = 'active'",
            [],
            |r| r.get(0),
        )?;
        Ok(util::opt_instant(v))
    }

    pub fn list_active(&self, account: Option<&AccountId>) -> Result<Vec<Snooze>> {
        query_named(
            self.rx.conn,
            &format!(
                "SELECT {COLS} FROM snoozes WHERE state = 'active' AND (:acct IS NULL OR account_id = :acct)
                 ORDER BY wake_at, id"
            ),
            &[(":acct", &account.map(AccountId::as_str))],
            snooze_row,
        )
    }
}

impl SnoozesMut<'_> {
    /// Snooze (or re-snooze) a conversation; any previous active snooze is cancelled.
    pub fn snooze(
        &self,
        conversation: &ConversationId,
        wake_at: Instant,
        timezone: &str,
        scope: Scope<'_>,
    ) -> Result<Snooze> {
        if timezone.is_empty() || timezone.chars().count() > 64 {
            return Err(StorageError::Validation("invalid timezone"));
        }
        let account = self
            .tx
            .conversations()
            .require_in_scope(conversation, scope)?;
        let now = self.tx.now;
        self.tx.conn.execute(
            "UPDATE snoozes SET state = 'cancelled', updated_at = ?1 WHERE conversation_id = ?2 AND state = 'active'",
            params![now, conversation.as_str()],
        )?;
        let id = util::new_id()?;
        self.tx.conn.execute(
            "INSERT INTO snoozes (id, conversation_id, account_id, wake_at, timezone, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?6)",
            params![
                id,
                conversation.as_str(),
                account.as_str(),
                wake_at.as_millis(),
                timezone,
                now
            ],
        )?;
        self.tx.mark_dirty(conversation.as_str());
        self.active(conversation)?
            .ok_or(StorageError::NotFound("snooze"))
    }

    /// Cancel the active snooze of a conversation. False if there was none.
    pub fn cancel(&self, conversation: &ConversationId, scope: Scope<'_>) -> Result<bool> {
        self.tx
            .conversations()
            .require_in_scope(conversation, scope)?;
        let n = self.tx.conn.execute(
            "UPDATE snoozes SET state = 'cancelled', updated_at = ?1 WHERE conversation_id = ?2 AND state = 'active'",
            params![self.tx.now, conversation.as_str()],
        )?;
        self.tx.mark_dirty(conversation.as_str());
        Ok(n > 0)
    }

    /// Mark a due snooze woken. False if it was no longer active.
    pub fn mark_woken(&self, id: &str) -> Result<bool> {
        let conv: Option<String> = self
            .tx
            .conn
            .prepare_cached(
                "SELECT conversation_id FROM snoozes WHERE id = ?1 AND state = 'active'",
            )?
            .query_row([id], |r| r.get(0))
            .optional()?;
        let Some(conv) = conv else {
            return Ok(false);
        };
        self.tx.conn.execute(
            "UPDATE snoozes SET state = 'woken', updated_at = ?1 WHERE id = ?2",
            params![self.tx.now, id],
        )?;
        self.tx.mark_dirty(&conv);
        Ok(true)
    }
}
