//! Numbered, forward-only migrations. Each runs in one `BEGIN IMMEDIATE`
//! transaction together with its `schema_version` row (mirrored to
//! `PRAGMA user_version`). Preflight refuses a database newer than the code.
//! Never edit a released migration: append one.

use rusqlite::{Connection, TransactionBehavior};

use crate::error::{Result, StorageError};
use crate::schema;

/// One migration step.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub(crate) up: fn(&Connection) -> Result<()>,
}

/// The migration list. `MIGRATIONS[i].version == i + 1`.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "mail model",
        up: |c| c.execute_batch(schema::MIGRATION_1).map_err(Into::into),
    },
    Migration {
        version: 2,
        name: "blobs, references, correspondents, adapter state, authentication",
        up: migration_2,
    },
    Migration {
        version: 3,
        name: "engine: reconciliation generations, folder copies, drafts in the outbox",
        up: |c| c.execute_batch(schema::MIGRATION_3).map_err(Into::into),
    },
    Migration {
        version: 4,
        name: "authentication: caller ids, sign-in times, codes without attempt counting",
        up: |c| c.execute_batch(schema::MIGRATION_4).map_err(Into::into),
    },
    Migration {
        version: 5,
        name: "messages too expensive to display",
        up: |c| c.execute_batch(schema::MIGRATION_5).map_err(Into::into),
    },
    Migration {
        version: 6,
        name: "local AI settings",
        up: |c| c.execute_batch(schema::MIGRATION_AI).map_err(Into::into),
    },
    Migration {
        version: 7,
        name: "web push subscriptions and preferences",
        up: |c| c.execute_batch(schema::MIGRATION_PUSH).map_err(Into::into),
    },
    Migration {
        version: 8,
        name: "provider draft synchronization",
        up: |c| {
            c.execute_batch(schema::MIGRATION_DRAFT_SYNC)
                .map_err(Into::into)
        },
    },
    Migration {
        version: 9,
        name: "app-only folders and routing rules",
        up: migration_9,
    },
    Migration {
        version: 10,
        name: "per-account message, search and unread counts",
        up: migration_10,
    },
];

/// Schema version this build creates and understands.
pub const SCHEMA_VERSION: i64 = 10;

fn migration_10(c: &Connection) -> Result<()> {
    c.execute_batch(schema::MIGRATION_COUNTS)?;
    // The same contribution is added for a new row and subtracted for an
    // old one. Only fixed SQL fragments from this migration enter the DDL.
    for (name, event, row, op) in [
        ("insert", "INSERT", "NEW", "+"),
        ("delete", "DELETE", "OLD", "-"),
        ("subtract", "UPDATE", "OLD", "-"),
        ("add", "UPDATE", "NEW", "+"),
    ] {
        c.execute_batch(&format!(
            "CREATE TRIGGER stats_conversation_{name} AFTER {event} ON conversations
             WHEN {row}.unread_count > 0 AND {row}.message_count > 0 BEGIN
               UPDATE account_stats SET
                 inbox = inbox {op} ({row}.n_inbox > 0),
                 done = done {op} ({row}.n_archive > 0 AND {row}.n_inbox = 0),
                 drafts = drafts {op} ({row}.n_drafts > 0),
                 sent = sent {op} ({row}.n_sent > 0),
                 junk = junk {op} ({row}.n_junk > 0),
                 trash = trash {op} ({row}.n_trash > 0),
                 all_mail = all_mail {op} ({row}.message_count > {row}.n_trash + {row}.n_junk)
               WHERE account_id = {row}.account_id;
             END;"
        ))?;
    }
    Ok(())
}

fn migration_9(c: &Connection) -> Result<()> {
    c.execute_batch(schema::MIGRATION_FOLDERS)?;
    crate::repos::folders::backfill_senders(c)
}

fn migration_2(c: &Connection) -> Result<()> {
    c.execute_batch(schema::MIGRATION_2)?;
    crate::repos::correspondents::backfill(c)
}

/// What `migrate` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub from: i64,
    pub to: i64,
    pub applied: Vec<i64>,
}

const VERSION_TABLE: &str = "CREATE TABLE IF NOT EXISTS schema_version (
  version INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  applied_at INTEGER NOT NULL
) STRICT";

pub(crate) fn current_version(c: &Connection) -> Result<i64> {
    c.execute_batch(VERSION_TABLE)?;
    let v: Option<i64> =
        c.query_row("SELECT max(version) FROM schema_version", [], |r| r.get(0))?;
    Ok(v.unwrap_or(0))
}

/// Apply pending migrations up to `target` (head when `None`).
pub(crate) fn migrate(
    c: &mut Connection,
    target: Option<i64>,
    now_ms: i64,
) -> Result<MigrationReport> {
    let head = i64::try_from(MIGRATIONS.len()).unwrap_or(i64::MAX);
    debug_assert_eq!(head, SCHEMA_VERSION);
    let target = target.unwrap_or(head).min(head);
    let from = current_version(c)?;
    if from > head {
        return Err(StorageError::SchemaTooNew {
            found: from,
            supported: head,
        });
    }
    let mut applied = Vec::new();
    for m in MIGRATIONS {
        if m.version <= from || m.version > target {
            continue;
        }
        let run = |c: &mut Connection| -> Result<()> {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            (m.up)(&tx)?;
            tx.execute(
                "INSERT INTO schema_version (version, name, applied_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![m.version, m.name, now_ms],
            )?;
            // Mirrors schema_version for external tooling; an integer from code.
            tx.pragma_update(None, "user_version", m.version)?;
            tx.commit()?;
            Ok(())
        };
        run(c).map_err(|e| StorageError::Migration {
            version: m.version,
            source: Box::new(e),
        })?;
        applied.push(m.version);
    }
    Ok(MigrationReport {
        from,
        to: current_version(c)?,
        applied,
    })
}
