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
];

/// Schema version this build creates and understands.
pub const SCHEMA_VERSION: i64 = 9;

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
