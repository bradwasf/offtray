//! The blob registry (the `blobs` table). Files are written and fsynced by
//! the store before their row is inserted; deleting a row releases its file,
//! which is removed only after the transaction commits.

use offtray_contracts::ids::AccountId;
use rusqlite::{OptionalExtension, Row, params};

use super::repo;
use crate::blobs::{BlobId, BlobInfo, BlobKind};
use crate::error::{Result, StorageError};
use crate::tx::Tx;
use crate::util::{self, enum_str, opt_id_col};

repo!(
    /// Blob metadata and size accounting.
    Blobs,
    BlobsMut
);

/// Count and plaintext bytes of registered blobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlobUsage {
    pub count: u64,
    pub bytes: u64,
    /// Bytes on disk (headers, tags).
    pub stored_bytes: u64,
}

fn info_row(r: &Row<'_>) -> rusqlite::Result<(String, BlobInfoRaw)> {
    Ok((
        r.get(0)?,
        BlobInfoRaw {
            account_id: opt_id_col(r, 1)?,
            kind: util::enum_col(r, 2)?,
            size: r.get(3)?,
            stored: r.get(4)?,
            created: r.get(5)?,
        },
    ))
}

struct BlobInfoRaw {
    account_id: Option<AccountId>,
    kind: BlobKind,
    size: i64,
    stored: i64,
    created: i64,
}

impl Blobs<'_> {
    pub fn info(&self, id: &BlobId) -> Result<Option<BlobInfo>> {
        let row = self
            .rx
            .conn
            .prepare_cached(
                "SELECT id, account_id, kind, size_bytes, stored_bytes, created_at FROM blobs WHERE id = ?1",
            )?
            .query_row([id.as_str()], info_row)
            .optional()?;
        row.map(|(id, r)| {
            Ok(BlobInfo {
                id: BlobId::new(id)?,
                account_id: r.account_id,
                kind: r.kind,
                size_bytes: util::count(r.size),
                stored_bytes: util::count(r.stored),
                created_at: util::instant(r.created),
            })
        })
        .transpose()
    }

    /// Size accounting, optionally per account.
    pub fn usage(&self, account: Option<&AccountId>) -> Result<BlobUsage> {
        let (n, b, s): (i64, i64, i64) = self.rx.conn.query_row(
            "SELECT count(*), coalesce(sum(size_bytes), 0), coalesce(sum(stored_bytes), 0)
             FROM blobs WHERE (?1 IS NULL OR account_id = ?1)",
            [account.map(AccountId::as_str)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(BlobUsage {
            count: util::count(n),
            bytes: util::count(b),
            stored_bytes: util::count(s),
        })
    }

    /// Registered blobs created before `cutoff_ms` that nothing references.
    pub(crate) fn unreferenced(&self, cutoff_ms: i64) -> Result<Vec<BlobId>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT b.id FROM blobs b WHERE b.created_at < ?1
               AND NOT EXISTS (SELECT 1 FROM messages WHERE raw_blob_id = b.id)
               AND NOT EXISTS (SELECT 1 FROM attachments WHERE blob_id = b.id)
               AND NOT EXISTS (SELECT 1 FROM draft_attachments WHERE blob_id = b.id)
               AND NOT EXISTS (SELECT 1 FROM send_jobs WHERE raw_blob_id = b.id)",
        )?;
        let it = stmt.query_map([cutoff_ms], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for id in it {
            out.push(BlobId::new(id?)?);
        }
        Ok(out)
    }

    pub(crate) fn is_registered(&self, id: &BlobId) -> Result<bool> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT 1 FROM blobs WHERE id = ?1")?
            .exists([id.as_str()])?)
    }
}

impl BlobsMut<'_> {
    /// Register a written file. Used by the store after the file is in place.
    pub(crate) fn register(
        &self,
        id: &BlobId,
        account: Option<&AccountId>,
        kind: BlobKind,
        size: u64,
        stored: u64,
    ) -> Result<BlobInfo> {
        self.tx.conn.execute(
            "INSERT INTO blobs (id, account_id, kind, size_bytes, stored_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id.as_str(),
                account.map(AccountId::as_str),
                enum_str(&kind),
                util::sql_u64(size),
                util::sql_u64(stored),
                self.tx.now
            ],
        )?;
        Ok(BlobInfo {
            id: id.clone(),
            account_id: account.cloned(),
            kind,
            size_bytes: size,
            stored_bytes: stored,
            created_at: util::instant(self.tx.now),
        })
    }

    /// Register a blob sealed with `BlobWriter::seal` in this transaction.
    pub fn register_sealed(&self, sealed: &crate::store::SealedBlob) -> Result<BlobInfo> {
        self.register(
            &sealed.id,
            sealed.account.as_ref(),
            sealed.kind,
            sealed.size,
            sealed.stored,
        )
    }

    /// Unregister a blob; its file is deleted after commit. Callers must
    /// have removed every reference first.
    pub fn delete(&self, id: &BlobId) -> Result<bool> {
        let existed = self.is_registered(id)?;
        forget(self.tx, id)?;
        Ok(existed)
    }
}

/// Unregister `id` and release its file (after commit).
pub(crate) fn forget(tx: &Tx<'_>, id: &BlobId) -> Result<()> {
    tx.conn
        .prepare_cached("DELETE FROM blobs WHERE id = ?1")?
        .execute([id.as_str()])?;
    tx.release_blob(id.clone());
    Ok(())
}

/// The blob must be registered for `account` (or for no account). Returns its size.
pub(crate) fn require_for_account(tx: &Tx<'_>, id: &BlobId, account: &str) -> Result<u64> {
    let row: Option<(Option<String>, i64)> = tx
        .conn
        .prepare_cached("SELECT account_id, size_bytes FROM blobs WHERE id = ?1")?
        .query_row([id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    match row {
        Some((a, size)) if a.as_deref().is_none_or(|a| a == account) => Ok(util::count(size)),
        Some(_) => Err(StorageError::Validation("blob belongs to another account")),
        None => Err(StorageError::NotFound("blob")),
    }
}
