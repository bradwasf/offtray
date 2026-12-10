//! Shared helpers for the integration tests: real encrypted stores in temp
//! directories, a controllable clock and synthetic message builders.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind,
};
use offtray_contracts::domain::{EmailAddress, MailboxKind, MailboxRole};
use offtray_contracts::ids::{AccountId, Instant};
use offtray_contracts::provider::{
    Clock, ProviderIdentity, ProviderMailbox, ProviderMessage, ProviderMessageFlags,
    ProviderMessageHeaders,
};
use offtray_storage::repos::accounts::NewAccount;
use offtray_storage::{Key256, OpenOptions, Rx, StorageError, Store, StoreKeys, Tx};
use rusqlite::Connection;
use tempfile::TempDir;

/// 2026-01-15T12:00:00Z.
pub const T0: i64 = 1_768_478_400_000;
pub const DAY: i64 = 86_400_000;
pub const HOUR: i64 = 3_600_000;

#[derive(Debug)]
pub struct TestClock(AtomicI64);

impl TestClock {
    pub fn new(ms: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(ms)))
    }
    pub fn ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn set(&self, ms: i64) {
        self.0.store(ms, Ordering::SeqCst);
    }
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.ms()).unwrap()
    }
}

pub fn at(ms: i64) -> Instant {
    Instant::from_millis(ms).unwrap()
}

/// A store in its own temp directory, with the raw key bytes kept for raw
/// (keyed) access in assertions.
pub struct TestStore {
    pub store: Store,
    pub dir: TempDir,
    pub data_dir: PathBuf,
    pub db_key: [u8; 32],
    pub blob_key: [u8; 32],
    pub clock: Arc<TestClock>,
}

pub fn random_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    aws_lc_rs::rand::fill(&mut k).unwrap();
    k
}

pub fn keys_from(db: &[u8; 32], blob: &[u8; 32]) -> StoreKeys {
    StoreKeys::new(
        Key256::from_bytes(db).unwrap(),
        Key256::from_bytes(blob).unwrap(),
    )
    .unwrap()
}

pub fn options(
    data_dir: &Path,
    db: &[u8; 32],
    blob: &[u8; 32],
    clock: &Arc<TestClock>,
) -> OpenOptions {
    OpenOptions::new(data_dir, keys_from(db, blob)).clock(Arc::clone(clock) as Arc<dyn Clock>)
}

pub async fn open_test_store() -> TestStore {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let db_key = random_key();
    let blob_key = random_key();
    let clock = TestClock::new(T0);
    let store = Store::open(options(&data_dir, &db_key, &blob_key, &clock))
        .await
        .unwrap();
    TestStore {
        store,
        dir,
        data_dir,
        db_key,
        blob_key,
        clock,
    }
}

impl TestStore {
    /// Open another handle on the same files (another "process").
    pub async fn open_again(&self) -> Store {
        Store::open(options(
            &self.data_dir,
            &self.db_key,
            &self.blob_key,
            &self.clock,
        ))
        .await
        .unwrap()
    }

    /// A keyed raw connection for assertions on tables.
    pub fn raw(&self) -> Connection {
        raw_conn(&self.data_dir.join("mail.db"), &self.db_key)
    }

    pub async fn w<T, F>(&self, f: F) -> T
    where
        F: FnOnce(&Tx<'_>) -> Result<T, StorageError> + Send + 'static,
        T: Send + 'static,
    {
        self.store.transaction(f).await.unwrap()
    }

    pub async fn r<T, F>(&self, f: F) -> T
    where
        F: FnOnce(&Rx<'_>) -> Result<T, StorageError> + Send + 'static,
        T: Send + 'static,
    {
        self.store.read(f).await.unwrap()
    }
}

pub fn hex(key: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    key.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub fn raw_conn(path: &Path, key: &[u8; 32]) -> Connection {
    let c = Connection::open(path).unwrap();
    c.pragma_update(None, "key", format!("x'{}'", hex(key)))
        .unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

pub fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Every file under `dir`, recursively.
pub fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for e in rd {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            out.extend(files_in(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

/* ------------------------------------------------------------ accounts */

pub fn caps(model: MailboxModel) -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: model,
        native_threads: model == MailboxModel::Labels,
        archive: true,
        trash: true,
        spam: true,
        r#move: true,
        copy: false,
        star: true,
        server_drafts: true,
        server_search: false,
        push: false,
        automatic_sent_copy: true,
        create_mailbox: true,
        send_as: true,
        incremental_sync: if model == MailboxModel::Labels {
            IncrementalSync::History
        } else {
            IncrementalSync::Condstore
        },
    }
}

pub fn mailbox(key: &str, kind: MailboxKind, role: Option<MailboxRole>) -> ProviderMailbox {
    ProviderMailbox {
        key: key.to_owned(),
        kind,
        role,
        name: key.to_owned(),
        path: vec![key.to_owned()],
        parent_key: None,
        selectable: true,
    }
}

pub fn new_account(provider: ProviderKind, name: &str, model: MailboxModel) -> NewAccount {
    NewAccount {
        provider,
        preset_id: None,
        display_name: name.to_owned(),
        email_address: format!("{name}@example.com"),
        color_index: 0,
        config: serde_json::json!({}),
        capabilities: caps(model),
    }
}

/// A labels account (Gmail-like): system labels keyed by upper-case role names.
pub fn labels_account(tx: &Tx<'_>, name: &str) -> AccountId {
    let a = tx
        .accounts()
        .create(new_account(ProviderKind::Mock, name, MailboxModel::Labels))
        .unwrap();
    for (key, role) in [
        ("INBOX", MailboxRole::Inbox),
        ("SENT", MailboxRole::Sent),
        ("DRAFTS", MailboxRole::Drafts),
        ("TRASH", MailboxRole::Trash),
        ("JUNK", MailboxRole::Junk),
        ("STARRED", MailboxRole::Starred),
    ] {
        tx.mailboxes()
            .upsert(&a.id, &mailbox(key, MailboxKind::Label, Some(role)))
            .unwrap();
    }
    tx.mailboxes()
        .upsert(&a.id, &mailbox("Label_work", MailboxKind::Label, None))
        .unwrap();
    a.id
}

/// A folders account (IMAP-like).
pub fn folders_account(tx: &Tx<'_>, name: &str) -> AccountId {
    let mut na = new_account(ProviderKind::ImapSmtp, name, MailboxModel::Folders);
    na.email_address = format!("{name}@example.org");
    na.config = serde_json::json!({ "imap": { "host": "imap.example.org", "port": 993 } });
    let a = tx.accounts().create(na).unwrap();
    for (key, role) in [
        ("INBOX", Some(MailboxRole::Inbox)),
        ("Archive", Some(MailboxRole::Archive)),
        ("Sent", Some(MailboxRole::Sent)),
        ("Drafts", Some(MailboxRole::Drafts)),
        ("Trash", Some(MailboxRole::Trash)),
        ("Junk", Some(MailboxRole::Junk)),
        ("Projects", None),
    ] {
        tx.mailboxes()
            .upsert(&a.id, &mailbox(key, MailboxKind::Folder, role))
            .unwrap();
    }
    a.id
}

pub fn identity(address: &str) -> ProviderIdentity {
    ProviderIdentity {
        key: address.to_owned(),
        name: "Owner".to_owned(),
        address: address.to_owned(),
        is_default: true,
        provider_confirmed: true,
    }
}

/* ------------------------------------------------------------ messages */

static SEQ: AtomicI64 = AtomicI64::new(0);

pub fn addr(local: &str, name: Option<&str>) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: format!("{local}@example.com"),
    }
}

/// Builder for a synthetic `ProviderMessage`.
#[derive(Debug, Clone)]
pub struct M(pub ProviderMessage);

pub fn msg(key: &str) -> M {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let t = T0 - 30 * DAY + seq * 60_000;
    M(ProviderMessage {
        key: key.to_owned(),
        thread_key: None,
        mailbox_keys: vec!["INBOX".to_owned()],
        flags: ProviderMessageFlags::default(),
        received_at: at(t),
        size_bytes: 1234,
        headers: ProviderMessageHeaders {
            message_id: Some(format!("<{key}.{seq}@example.com>")),
            in_reply_to: None,
            references: Vec::new(),
            subject: format!("Subject {key}"),
            date: Some(at(t)),
            from: vec![addr(
                &format!("sender{}", seq % 7),
                Some(&format!("Sender {}", seq % 7)),
            )],
            to: vec![addr("owner", Some("Owner"))],
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            ..ProviderMessageHeaders::default()
        },
        snippet: Some(format!("Snippet {key}")),
        has_attachments: Some(false),
    })
}

impl M {
    pub fn mailboxes(mut self, keys: &[&str]) -> Self {
        self.0.mailbox_keys = keys.iter().map(|k| (*k).to_owned()).collect();
        self
    }
    pub fn seen(mut self, seen: bool) -> Self {
        self.0.flags.seen = seen;
        self
    }
    pub fn flagged(mut self, f: bool) -> Self {
        self.0.flags.flagged = f;
        self
    }
    pub fn thread(mut self, t: &str) -> Self {
        self.0.thread_key = Some(t.to_owned());
        self
    }
    pub fn received(mut self, ms: i64) -> Self {
        self.0.received_at = at(ms);
        self
    }
    pub fn subject(mut self, s: &str) -> Self {
        s.clone_into(&mut self.0.headers.subject);
        self
    }
    pub fn message_id(mut self, id: &str) -> Self {
        self.0.headers.message_id = Some(id.to_owned());
        self
    }
    pub fn in_reply_to(mut self, id: &str) -> Self {
        self.0.headers.in_reply_to = Some(id.to_owned());
        self
    }
    pub fn references(mut self, ids: &[&str]) -> Self {
        self.0.headers.references = ids.iter().map(|s| (*s).to_owned()).collect();
        self
    }
    pub fn from(mut self, a: EmailAddress) -> Self {
        self.0.headers.from = vec![a];
        self
    }
    pub fn to(mut self, list: Vec<EmailAddress>) -> Self {
        self.0.headers.to = list;
        self
    }
    pub fn cc(mut self, list: Vec<EmailAddress>) -> Self {
        self.0.headers.cc = list;
        self
    }
    pub fn has_att(mut self, b: bool) -> Self {
        self.0.has_attachments = Some(b);
        self
    }
    pub fn build(self) -> ProviderMessage {
        self.0
    }
}
