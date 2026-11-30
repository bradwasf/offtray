//! Correspondents index for recipient suggestions.
//!
//! Maintained when a message is first stored (re-upserts of the same
//! message do not count twice; removals do not decrement: the index answers
//! "who have I corresponded with"). Per account and lower-cased address it
//! keeps the latest display name, first/last seen time and three counters:
//! `sent_count` (the owner wrote to them: recipients of a message in Sent or
//! from one of the account's identities), `received_count` (they wrote to the
//! owner: the From of other mail) and `seen_count` (co-recipients and
//! Reply-To of other mail). The owner's own identity addresses are never
//! suggested.

use std::collections::BTreeSet;

use offtray_contracts::domain::EmailAddress;
use offtray_contracts::ids::{AccountId, Instant};
use rusqlite::{Connection, params};

use super::{query_named, repo};
use crate::error::Result;
use crate::util;

repo!(
    /// Recipient suggestions.
    Correspondents
);

/// One correspondent with its counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correspondent {
    pub address: String,
    pub name: Option<String>,
    pub first_seen_at: Instant,
    pub last_seen_at: Instant,
    pub sent_count: u64,
    pub received_count: u64,
    pub seen_count: u64,
}

/// Addresses of one stored message.
pub(crate) struct Occurrence<'a> {
    pub(crate) from: Vec<&'a EmailAddress>,
    pub(crate) to: &'a [EmailAddress],
    pub(crate) cc: &'a [EmailAddress],
    pub(crate) bcc: &'a [EmailAddress],
    pub(crate) reply_to: &'a [EmailAddress],
    pub(crate) at: i64,
    pub(crate) sent_placement: bool,
}

#[derive(Clone, Copy)]
enum Counter {
    Sent,
    Received,
    Seen,
}

fn normalize(address: &str) -> Option<String> {
    let a = address.trim();
    (!a.is_empty() && a.len() <= 320).then(|| a.to_lowercase())
}

/// Record the addresses of a newly stored message.
pub(crate) fn record(conn: &Connection, account: &str, occ: &Occurrence<'_>) -> Result<()> {
    let own: BTreeSet<String> = {
        let mut stmt =
            conn.prepare_cached("SELECT lower(address) FROM identities WHERE account_id = ?1")?;
        let it = stmt.query_map([account], |r| r.get::<_, String>(0))?;
        it.collect::<rusqlite::Result<_>>()?
    };
    let from_owner = occ
        .from
        .iter()
        .any(|f| normalize(&f.address).is_some_and(|a| own.contains(&a)));
    let outgoing = occ.sent_placement || from_owner;
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut bump = |a: &EmailAddress, counter: Counter| -> Result<()> {
        let Some(lc) = normalize(&a.address) else {
            return Ok(());
        };
        if own.contains(&lc) || !done.insert(lc.clone()) {
            return Ok(());
        }
        let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let (s, r, n) = match counter {
            Counter::Sent => (1, 0, 0),
            Counter::Received => (0, 1, 0),
            Counter::Seen => (0, 0, 1),
        };
        conn.prepare_cached(
            "INSERT INTO correspondents (account_id, address_lc, address, name, name_lc, first_seen_at,
               last_seen_at, sent_count, received_count, seen_count)
             VALUES (?1, ?2, ?3, ?4, lower(coalesce(?4, '')), ?5, ?5, ?6, ?7, ?8)
             ON CONFLICT (account_id, address_lc) DO UPDATE SET
               name = CASE WHEN excluded.name IS NOT NULL AND (name IS NULL OR excluded.last_seen_at >= last_seen_at)
                           THEN excluded.name ELSE name END,
               name_lc = CASE WHEN excluded.name IS NOT NULL AND (name IS NULL OR excluded.last_seen_at >= last_seen_at)
                           THEN excluded.name_lc ELSE name_lc END,
               address = CASE WHEN excluded.last_seen_at >= last_seen_at THEN excluded.address ELSE address END,
               first_seen_at = min(first_seen_at, excluded.first_seen_at),
               last_seen_at = max(last_seen_at, excluded.last_seen_at),
               sent_count = sent_count + excluded.sent_count,
               received_count = received_count + excluded.received_count,
               seen_count = seen_count + excluded.seen_count",
        )?
        .execute(params![account, lc, a.address.trim(), name, occ.at, s, r, n])?;
        Ok(())
    };
    if outgoing {
        for a in occ.to.iter().chain(occ.cc).chain(occ.bcc) {
            bump(a, Counter::Sent)?;
        }
    } else {
        for a in &occ.from {
            bump(a, Counter::Received)?;
        }
        for a in occ
            .to
            .iter()
            .chain(occ.cc)
            .chain(occ.bcc)
            .chain(occ.reply_to)
        {
            bump(a, Counter::Seen)?;
        }
    }
    Ok(())
}

/// Migration 2 backfill: index every stored message, oldest first.
pub(crate) fn backfill(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT account_id, from_json, to_json, cc_json, bcc_json, reply_to_json, received_at, placement
         FROM messages ORDER BY received_at, pk",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let account: String = r.get(0)?;
        let from: Option<EmailAddress> =
            util::from_json_or(r.get::<_, Option<String>>(1)?.as_deref(), None);
        let to = util::addresses(&r.get::<_, String>(2)?);
        let cc = util::addresses(&r.get::<_, String>(3)?);
        let bcc = util::addresses(&r.get::<_, String>(4)?);
        let reply_to = util::addresses(&r.get::<_, String>(5)?);
        let placement: String = r.get(7)?;
        record(
            conn,
            &account,
            &Occurrence {
                from: from.iter().collect(),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                reply_to: &reply_to,
                at: r.get(6)?,
                sent_placement: placement == "sent",
            },
        )?;
    }
    Ok(())
}

/// Escape `%`, `_` and `\` for a LIKE pattern with `ESCAPE '\'`.
fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Thirty days, the recency half-scale of the ranking.
const RECENCY_SCALE_MS: f64 = 30.0 * 86_400_000.0;

impl Correspondents<'_> {
    /// Correspondents whose address, display name, or a word of the display
    /// name starts with `query` (case-insensitive), ranked by
    /// `(3 * sent + 2 * received + seen) / (1 + age / 30 days)`, then most
    /// recent. Across all accounts when `account` is `None`.
    pub fn suggest(
        &self,
        query: &str,
        account: Option<&AccountId>,
        limit: u32,
    ) -> Result<Vec<EmailAddress>> {
        Ok(self
            .ranked(query, account, limit)?
            .into_iter()
            .map(|c| EmailAddress {
                name: c.name,
                address: c.address,
            })
            .collect())
    }

    /// Like [`Self::suggest`], with the counters.
    pub fn ranked(
        &self,
        query: &str,
        account: Option<&AccountId>,
        limit: u32,
    ) -> Result<Vec<Correspondent>> {
        let q = util::truncate_chars(query.trim(), 128).to_lowercase();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let esc = like_escape(&q);
        let prefix = format!("{esc}%");
        let word = format!("% {esc}%");
        let acct = account.map(AccountId::as_str);
        let limit = i64::from(limit.clamp(1, 100));
        query_named(
            self.rx.conn,
            "SELECT address, name,
                    (SELECT min(c2.first_seen_at) FROM correspondents c2
                     WHERE c2.address_lc = g.address_lc AND (:acct IS NULL OR c2.account_id = :acct)),
                    last, s, r, n
             FROM (SELECT address_lc, address, name, max(last_seen_at) AS last,
                          sum(sent_count) AS s, sum(received_count) AS r, sum(seen_count) AS n
                   FROM correspondents
                   WHERE (:acct IS NULL OR account_id = :acct)
                     AND (address_lc LIKE :prefix ESCAPE '\\' OR name_lc LIKE :prefix ESCAPE '\\'
                          OR name_lc LIKE :word ESCAPE '\\')
                     AND address_lc NOT IN (SELECT lower(address) FROM identities)
                   GROUP BY address_lc) AS g
             ORDER BY (3.0 * s + 2.0 * r + n) / (1.0 + max(0, :now - last) / :scale) DESC,
                      last DESC, address_lc
             LIMIT :limit",
            &[
                (":acct", &acct),
                (":prefix", &prefix),
                (":word", &word),
                (":now", &self.rx.now),
                (":scale", &RECENCY_SCALE_MS),
                (":limit", &limit),
            ],
            |r| {
                Ok(Correspondent {
                    address: r.get(0)?,
                    name: r.get(1)?,
                    first_seen_at: util::instant(r.get(2)?),
                    last_seen_at: util::instant(r.get(3)?),
                    sent_count: util::count(r.get(4)?),
                    received_count: util::count(r.get(5)?),
                    seen_count: util::count(r.get(6)?),
                })
            },
        )
    }
}
