//! Full-text and structured search over locally held mail.
//!
//! FTS5 (contentless, `unicode61 remove_diacritics 2`) over subject, sender,
//! recipients (to/cc/bcc names and addresses) and body text (first 200 000
//! characters; `search_text` when given). Every term is passed as a
//! double-quoted FTS5 string with embedded quotes doubled, so FTS5 operators
//! (`OR`, `NOT`, `NEAR(`, `*`, `:`, `^`, column filters) are inert text; the
//! whole MATCH expression is a bound parameter. Control characters become
//! spaces; terms are capped at 200 characters and 32 per field.

use offtray_contracts::api::{ConversationPage, SearchCoverage};
use offtray_contracts::ids::{AccountId, Cursor, Instant};
use offtray_contracts::search::SearchFilter;

use super::conversations::{SUMMARY_SELECT, page_from_rows, summary_row};
use super::{Keyset, clamp_limit, messages, query_named, repo};
use crate::error::Result;
use crate::util::{self, enum_str, opt_bool};

repo!(
    /// Search and the full-text index.
    Search,
    SearchMut
);

const MAX_TERM_CHARS: usize = 200;
const MAX_TERMS: usize = 32;
/// Below this many matching messages, matching conversations are collected
/// first; at or above it, conversations are walked newest first.
pub const COLLECT_THRESHOLD: i64 = 2000;

/// Local index coverage (for `SearchPage.coverage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageInfo {
    pub message_count: u64,
    pub bodies_indexed: u64,
    /// Received time of the oldest locally held (and therefore indexed) message.
    pub oldest_indexed_at: Option<Instant>,
    /// True only when every account in scope reports complete history coverage.
    pub complete: bool,
}

impl From<CoverageInfo> for SearchCoverage {
    fn from(c: CoverageInfo) -> Self {
        Self {
            complete: c.complete,
            oldest_indexed_at: c.oldest_indexed_at,
        }
    }
}

/// One user term as a safely quoted FTS5 string, or `None` when it has no
/// letter or digit (it could never match a token).
pub fn quote_fts_term(term: &str) -> Option<String> {
    let cleaned: String = term
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let t = util::truncate_chars(cleaned.trim(), MAX_TERM_CHARS).trim();
    if !t.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some(format!("\"{}\"", t.replace('"', "\"\"")))
}

/// The full-text part of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchExpression {
    /// No text to match: a filter-only search.
    None,
    /// An FTS5 MATCH expression built only from quoted terms.
    Match(String),
    /// A from/to/subject term has no letter or digit: nothing can match.
    Impossible,
}

/// The MATCH expression of a filter.
pub fn build_match_expression(filter: &SearchFilter) -> MatchExpression {
    let mut parts: Vec<String> = Vec::new();
    for t in filter.text.iter().take(MAX_TERMS) {
        if let Some(q) = quote_fts_term(t) {
            parts.push(q);
        }
    }
    for (column, terms) in [
        ("sender", &filter.from),
        ("recipients", &filter.to),
        ("subject", &filter.subject),
    ] {
        for t in terms.iter().take(MAX_TERMS) {
            let Some(q) = quote_fts_term(t) else {
                return MatchExpression::Impossible;
            };
            parts.push(format!("{column} : {q}"));
        }
    }
    if parts.is_empty() {
        MatchExpression::None
    } else {
        MatchExpression::Match(parts.join(" AND "))
    }
}

const MESSAGE_FILTERS: &str = "
  AND (:acct IS NULL OR m.account_id = :acct)
  AND (:has_att IS NULL OR m.has_attachments = :has_att)
  AND (:unread IS NULL OR m.unread = :unread)
  AND (:starred IS NULL OR m.starred = :starred)
  AND (CASE WHEN :placement IS NULL THEN m.placement NOT IN ('trash','junk')
            ELSE m.placement = :placement END)
  AND (:after IS NULL OR m.received_at >= :after)
  AND (:before IS NULL OR m.received_at < :before)";

const OUTER: &str = "AND c.message_count > 0 AND (:acct IS NULL OR c.account_id = :acct)
  AND (c.last_message_at, c.id) < (:cur_t, :cur_id)
  ORDER BY c.last_message_at DESC, c.id DESC LIMIT :limit";

const FTS_ROWIDS: &str = "SELECT rowid FROM messages_fts WHERE messages_fts MATCH :match";

impl Search<'_> {
    /// Conversations with at least one message matching every part of the
    /// filter, keyset-paginated like the lists (limit 1..=100).
    ///
    /// Two plans with identical results, picked by a capped count of FTS
    /// matches: few matches collect the matching conversations first (cost
    /// grows with matches); many matches, or no text at all, walk
    /// conversations newest first with an `EXISTS` probe that stops after
    /// one page (cost grows with how far the walk goes).
    pub fn search(
        &self,
        filter: &SearchFilter,
        account: Option<&AccountId>,
        cursor: Option<&Cursor>,
        limit: u32,
    ) -> Result<ConversationPage> {
        let empty = ConversationPage {
            items: Vec::new(),
            next_cursor: None,
        };
        let limit = clamp_limit(limit, 100);
        let matched = match build_match_expression(filter) {
            MatchExpression::Impossible => return Ok(empty),
            MatchExpression::None => None,
            MatchExpression::Match(m) => Some(m),
        };
        let cur = Keyset::decode(cursor)?;
        let sql = match &matched {
            None => format!(
                "{SUMMARY_SELECT} WHERE EXISTS (
                   SELECT 1 FROM messages m WHERE m.conversation_id = c.id {MESSAGE_FILTERS})
                 {OUTER}"
            ),
            Some(m) => {
                let n = query_named(
                    self.rx.conn,
                    &format!("SELECT count(*) FROM ({FTS_ROWIDS} LIMIT :cap)"),
                    &[(":match", m), (":cap", &COLLECT_THRESHOLD)],
                    |r| r.get::<_, i64>(0),
                )?
                .first()
                .copied()
                .unwrap_or(0);
                if n == 0 {
                    return Ok(empty);
                }
                if n < COLLECT_THRESHOLD {
                    format!(
                        "{SUMMARY_SELECT} WHERE c.id IN (
                           SELECT m.conversation_id FROM messages m
                           WHERE m.pk IN ({FTS_ROWIDS}) {MESSAGE_FILTERS})
                         {OUTER}"
                    )
                } else {
                    format!(
                        "{SUMMARY_SELECT} WHERE EXISTS (
                           SELECT 1 FROM messages m WHERE m.conversation_id = c.id
                           AND m.pk IN ({FTS_ROWIDS}) {MESSAGE_FILTERS})
                         {OUTER}"
                    )
                }
            }
        };
        let acct = account.map(AccountId::as_str);
        let placement = filter.placement.map(|p| enum_str(&p));
        let after = filter.after.map(Instant::as_millis);
        let before = filter.before.map(Instant::as_millis);
        let fetch = limit + 1;
        let rows = query_named(
            self.rx.conn,
            &sql,
            &[
                (":match", &matched),
                (":acct", &acct),
                (":has_att", &opt_bool(filter.has_attachment)),
                (":unread", &opt_bool(filter.unread)),
                (":starred", &opt_bool(filter.starred)),
                (":placement", &placement),
                (":after", &after),
                (":before", &before),
                (":cur_t", &cur.t),
                (":cur_id", &cur.id),
                (":limit", &fetch),
            ],
            summary_row,
        )?;
        page_from_rows(self.rx, rows, limit)
    }

    /// How much mail the index covers.
    pub fn coverage(&self, account: Option<&AccountId>) -> Result<CoverageInfo> {
        let acct = account.map(AccountId::as_str);
        let (n, b, oldest): (i64, Option<i64>, Option<i64>) = self.rx.conn.query_row(
            "SELECT count(*), sum(body_indexed), min(received_at) FROM messages
             WHERE (?1 IS NULL OR account_id = ?1)",
            [acct],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let incomplete: i64 = self.rx.conn.query_row(
            "SELECT count(*) FROM sync_cursors WHERE coverage_complete = 0
             AND (?1 IS NULL OR account_id = ?1)",
            [acct],
            |r| r.get(0),
        )?;
        Ok(CoverageInfo {
            message_count: util::count(n),
            bodies_indexed: util::count(b.unwrap_or(0)),
            oldest_indexed_at: util::opt_instant(oldest),
            complete: incomplete == 0,
        })
    }
}

impl SearchMut<'_> {
    /// Drop every entry of the index (first step of a rebuild).
    pub fn clear_index(&self) -> Result<()> {
        self.tx.conn.execute(
            "INSERT INTO messages_fts (messages_fts) VALUES ('delete-all')",
            [],
        )?;
        Ok(())
    }

    /// Re-index up to `batch` messages with `pk > after_pk`. Returns the last
    /// pk processed and the count (0 when done).
    pub fn reindex_batch(&self, after_pk: i64, batch: u32) -> Result<(i64, u64)> {
        let pks: Vec<i64> = {
            let mut stmt = self
                .tx
                .conn
                .prepare_cached("SELECT pk FROM messages WHERE pk > ?1 ORDER BY pk LIMIT ?2")?;
            let it = stmt.query_map([after_pk, i64::from(batch.max(1))], |r| r.get(0))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        for pk in &pks {
            messages::reindex_pk(self.tx, *pk)?;
        }
        Ok((pks.last().copied().unwrap_or(after_pk), pks.len() as u64))
    }

    /// Merge index segments (physically drops deleted entries).
    pub fn optimize(&self) -> Result<()> {
        self.tx.conn.execute(
            "INSERT INTO messages_fts (messages_fts) VALUES ('optimize')",
            [],
        )?;
        Ok(())
    }
}
