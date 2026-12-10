//! Backup and restore through the real `offtray-server` binary: init, write
//! synthetic data with canaries, back up, restore onto a "new machine" and
//! check the data; tampered and truncated backups are refused; backups
//! encrypted to a recipient key round-trip and refuse the wrong key,
//! passphrase or bytes; restore honours the instance lock; scheduled
//! backups run; a restore signs every device out. No network, no real data.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::assert_is_empty
)]

mod common;

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind,
};
use offtray_contracts::domain::{DraftKind, EmailAddress, MailboxKind, MailboxRole};
use offtray_contracts::ids::{AccountId, Instant, MessageId, SessionId};
use offtray_contracts::provider::{
    Clock, ProviderIdentity, ProviderMailbox, ProviderMessage, ProviderMessageFlags,
    ProviderMessageHeaders, SystemClock,
};
use offtray_contracts::push::PushServiceName;
use offtray_storage::repos::accounts::NewAccount;
use offtray_storage::repos::auth::CodePurpose;
use offtray_storage::repos::drafts::NewDraft;
use offtray_storage::repos::messages::{BodyInput, UpsertOptions};
use offtray_storage::repos::push::{NewPushSubscription, Registered};
use offtray_storage::{BlobId, BlobKind, Key256, OpenOptions, Store, StoreKeys};

const BIN: &str = env!("CARGO_BIN_EXE_offtray-server");
const PASS: &str = "synthetic test passphrase 42";

struct Out {
    ok: bool,
    stderr: String,
}

fn run(home: &Path, args: &[&str], stdin: Option<&str>) -> Out {
    let mut c = Command::new(BIN);
    c.args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("TMPDIR", home)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    Out {
        ok: out.status.success(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn read_key(path: &Path) -> [u8; 32] {
    fs::read(path).unwrap().try_into().unwrap()
}

fn store_keys(key_dir: &Path) -> StoreKeys {
    StoreKeys::new(
        Key256::from_bytes(&read_key(&key_dir.join("database.key"))).unwrap(),
        Key256::from_bytes(&read_key(&key_dir.join("blob.key"))).unwrap(),
    )
    .unwrap()
}

async fn open(data: &Path, key_dir: &Path) -> Store {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    Store::open(OpenOptions::new(data, store_keys(key_dir)).clock(clock))
        .await
        .unwrap()
}

struct Seeded {
    canary: String,
    message: MessageId,
    blob: BlobId,
    blob_plain: Vec<u8>,
}

fn caps() -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Labels,
        native_threads: true,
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
        incremental_sync: IncrementalSync::History,
    }
}

/// An account, a message with a body, a raw-message blob and a draft, each
/// carrying the canary.
async fn seed(data: &Path, key_dir: &Path) -> Seeded {
    let canary = format!(
        "CANARYSRV{}",
        offtray_security::tokens::random_id().unwrap()
    );
    let store = open(data, key_dir).await;
    let c = canary.clone();
    let (account, message): (AccountId, MessageId) = store
        .transaction(move |tx| {
            let a = tx.accounts().create(NewAccount {
                provider: ProviderKind::Mock,
                preset_id: None,
                display_name: "Synthetic".into(),
                email_address: "owner@example.com".into(),
                color_index: 0,
                config: serde_json::json!({}),
                capabilities: caps(),
            })?;
            tx.mailboxes().upsert(
                &a.id,
                &ProviderMailbox {
                    key: "INBOX".into(),
                    kind: MailboxKind::Label,
                    role: Some(MailboxRole::Inbox),
                    name: "INBOX".into(),
                    path: vec!["INBOX".into()],
                    parent_key: None,
                    selectable: true,
                },
            )?;
            tx.accounts().set_identities(
                &a.id,
                &[ProviderIdentity {
                    key: "owner@example.com".into(),
                    name: "Owner".into(),
                    address: "owner@example.com".into(),
                    is_default: true,
                    provider_confirmed: true,
                }],
            )?;
            let t = Instant::try_from(1_768_478_400_000).unwrap();
            let m = ProviderMessage {
                key: "k1".into(),
                thread_key: None,
                mailbox_keys: vec!["INBOX".into()],
                flags: ProviderMessageFlags::default(),
                received_at: t,
                size_bytes: 1234,
                headers: ProviderMessageHeaders {
                    message_id: Some("<k1@example.com>".into()),
                    in_reply_to: None,
                    references: Vec::new(),
                    subject: format!("Subject {c}"),
                    date: Some(t),
                    from: vec![EmailAddress {
                        name: Some("Sender".into()),
                        address: "sender@example.com".into(),
                    }],
                    to: vec![EmailAddress {
                        name: None,
                        address: "owner@example.com".into(),
                    }],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    reply_to: Vec::new(),
                    ..ProviderMessageHeaders::default()
                },
                snippet: Some(format!("snippet {c}")),
                has_attachments: Some(false),
            };
            let r = tx.messages().upsert(&a.id, &m, &UpsertOptions::default())?;
            tx.messages().put_body(
                &r.message_id,
                &BodyInput {
                    text: Some(format!("body {c}")),
                    ..BodyInput::default()
                },
                None,
            )?;
            let ident = tx.accounts().identities(&a.id)?.remove(0);
            let mut d = NewDraft::new(a.id.clone(), DraftKind::New, ident.id);
            d.subject = format!("draft {c}");
            tx.drafts().create(d)?;
            Ok::<_, offtray_storage::StorageError>((a.id, r.message_id))
        })
        .await
        .unwrap();
    let blob_plain = format!("raw message {canary} ").repeat(12_000).into_bytes();
    let blob = store
        .put_blob(Some(account), BlobKind::RawMessage, blob_plain.clone())
        .await
        .unwrap();
    let (m, b) = (message.clone(), blob.id.clone());
    store
        .transaction(move |tx| tx.messages().set_raw_blob(&m, Some(&b), None))
        .await
        .unwrap();
    store.close().await.unwrap();
    Seeded {
        canary,
        message,
        blob: blob.id,
        blob_plain,
    }
}

async fn assert_restored(data: &Path, key_dir: &Path, seeded: &Seeded) {
    let store = open(data, key_dir).await;
    let mid = seeded.message.clone();
    let body = store
        .read(move |rx| rx.messages().body(&mid, None))
        .await
        .unwrap()
        .unwrap();
    assert!(body.text.unwrap().contains(&seeded.canary));
    assert_eq!(
        store.read_blob(&seeded.blob, 16 << 20).await.unwrap(),
        seeded.blob_plain
    );
    let drafts = store.read(|rx| rx.drafts().list(None)).await.unwrap();
    assert_eq!(drafts.len(), 1);
    assert!(drafts[0].subject.contains(&seeded.canary));
    store.close().await.unwrap();
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_under(&p));
        } else {
            out.push(p);
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// No file under `path` holds the canary (or a plaintext SQLite header).
fn assert_no_plaintext(path: &Path, canary: &str) {
    let files = if path.is_dir() {
        files_under(path)
    } else {
        vec![path.to_path_buf()]
    };
    assert!(!files.is_empty());
    for f in files {
        let bytes = fs::read(&f).unwrap();
        assert!(
            !contains(&bytes, canary.as_bytes()),
            "canary in {}",
            f.display()
        );
        assert!(
            !contains(&bytes, b"SQLite format 3"),
            "plaintext database in {}",
            f.display()
        );
    }
}

fn assert_private_tree(dir: &Path) {
    assert_eq!(
        fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            assert_private_tree(&p);
        } else {
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600,
                "{}",
                p.display()
            );
        }
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    fs::set_permissions(to, fs::Permissions::from_mode(0o700)).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let dst = to.join(e.file_name());
        fs::copy(e.path(), &dst).unwrap();
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

/// `init --key-files` in `<home>/data`, keys in `<home>/data.keys`.
fn init(home: &Path) -> (PathBuf, PathBuf) {
    let data = home.join("data");
    let o = run(
        home,
        &[
            "init",
            "--data-dir",
            s(&data),
            "--key-files",
            "--listen",
            "127.0.0.1:0",
        ],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    (data, home.join("data.keys"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_restores_onto_a_new_machine_and_over_an_installation() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (data, keys) = init(home);
    let seeded = seed(&data, &keys).await;

    let backup = home.join("backup-1");
    let o = run(
        home,
        &["backup", "--data-dir", s(&data), "--out", s(&backup)],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    assert!(o.stderr.contains("NOT included"), "{}", o.stderr);
    assert_no_plaintext(&backup, &seeded.canary);
    assert_no_plaintext(&data, &seeded.canary);
    assert_private_tree(&backup);

    // A new machine: only the backup and a copy of the key files.
    let new_keys = home.join("restored.keys");
    copy_dir(&keys, &new_keys);
    let target = home.join("machine-2").join("data");
    let dry = run(
        home,
        &[
            "restore",
            "--from",
            s(&backup),
            "--data-dir",
            s(&target),
            "--key-dir",
            s(&new_keys),
            "--dry-run",
        ],
        None,
    );
    assert!(dry.ok, "{}", dry.stderr);
    assert!(dry.stderr.contains("Dry run"), "{}", dry.stderr);
    assert!(
        dry.stderr
            .contains("1 account(s), 1 message(s), 1 draft(s)"),
        "{}",
        dry.stderr
    );
    assert!(dry.stderr.contains("compatible"), "{}", dry.stderr);
    assert!(!target.exists(), "a dry run changes nothing");

    let o = run(
        home,
        &[
            "restore",
            "--from",
            s(&backup),
            "--data-dir",
            s(&target),
            "--key-dir",
            s(&new_keys),
        ],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    assert!(
        o.stderr.contains("Re-authorise every account"),
        "{}",
        o.stderr
    );
    assert!(target.join("offtray.toml").exists());
    assert_private_tree(&target);
    assert_restored(&target, &new_keys, &seeded).await;
    let doc = run(home, &["doctor", "--data-dir", s(&target)], None);
    assert!(doc.ok, "{}", doc.stderr);
    let doc = run(
        home,
        &["doctor", "--data-dir", s(&target), "--backup", s(&backup)],
        None,
    );
    assert!(doc.ok, "{}", doc.stderr);
    assert!(doc.stderr.contains("manifest verifies"), "{}", doc.stderr);

    // Over an installation that holds data: refused, then moved aside.
    let o = run(
        home,
        &["restore", "--from", s(&backup), "--data-dir", s(&target)],
        None,
    );
    assert!(!o.ok);
    assert!(o.stderr.contains("already holds data"), "{}", o.stderr);
    // This machine's provider credentials stay with the installation.
    let secrets = target.join("secrets.json");
    if !secrets.exists() {
        fs::write(&secrets, b"synthetic secret store").unwrap();
    }
    let secrets_before = fs::read(&secrets).unwrap();
    let o = run(
        home,
        &[
            "restore",
            "--from",
            s(&backup),
            "--data-dir",
            s(&target),
            "--replace",
        ],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    let aside: Vec<_> = fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("before-restore-"))
        .collect();
    assert_eq!(aside.len(), 1);
    assert!(aside[0].path().join("mail.db").exists(), "old data kept");
    assert!(
        target.join("offtray.toml").exists(),
        "configuration carried over"
    );
    assert_eq!(
        fs::read(&secrets).unwrap(),
        secrets_before,
        "credentials kept"
    );
    assert!(o.stderr.contains("was\n     kept"), "{}", o.stderr);
    assert_restored(&target, &new_keys, &seeded).await;

    // The other keys of another installation cannot open it.
    let other = home.join("other");
    fs::create_dir(&other).unwrap();
    let (other_data, _) = init(&other);
    let o = run(
        home,
        &[
            "restore",
            "--from",
            s(&backup),
            "--data-dir",
            s(&other_data),
            "--dry-run",
        ],
        None,
    );
    assert!(!o.ok);
    assert!(
        o.stderr.contains("does not verify with these keys"),
        "{}",
        o.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tampered_truncated_and_locked_restores_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (data, keys) = init(home);
    let _seeded = seed(&data, &keys).await;
    let backup = home.join("backup");
    assert!(
        run(
            home,
            &["backup", "--data-dir", s(&data), "--out", s(&backup)],
            None
        )
        .ok
    );
    let target = home.join("t");
    let restore = |home: &Path| {
        run(
            home,
            &[
                "restore",
                "--from",
                s(&backup),
                "--data-dir",
                s(&target),
                "--key-dir",
                s(&keys),
            ],
            None,
        )
    };

    let blob = files_under(&backup.join("blobs"))
        .into_iter()
        .find(|p| p.extension().is_some_and(|e| e == "otb"))
        .unwrap();
    let original = fs::read(&blob).unwrap();
    let mut flipped = original.clone();
    flipped[200] ^= 0x01;
    fs::write(&blob, &flipped).unwrap();
    let o = restore(home);
    assert!(!o.ok);
    assert!(o.stderr.contains("modified or truncated"), "{}", o.stderr);
    assert!(!target.exists());
    fs::write(&blob, &original).unwrap();

    let db = backup.join("mail.db");
    let db_bytes = fs::read(&db).unwrap();
    fs::write(&db, &db_bytes[..db_bytes.len() / 2]).unwrap();
    let o = restore(home);
    assert!(!o.ok);
    assert!(
        o.stderr.contains("modified or truncated: mail.db"),
        "{}",
        o.stderr
    );
    fs::write(&db, &db_bytes).unwrap();

    let manifest = backup.join("manifest.json");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        text.replacen("\"schemaVersion\": ", "\"schemaVersion\": 9", 1),
    )
    .unwrap();
    let o = restore(home);
    assert!(!o.ok);
    assert!(o.stderr.contains("does not verify"), "{}", o.stderr);
    fs::write(&manifest, &text).unwrap();
    assert!(!target.exists());

    // Not while a server holds the data directory.
    let o = restore(home);
    assert!(o.ok, "{}", o.stderr);
    let held = offtray_server::commands::lock::try_acquire(&target).unwrap();
    let o = run(
        home,
        &[
            "restore",
            "--from",
            s(&backup),
            "--data-dir",
            s(&target),
            "--replace",
        ],
        None,
    );
    assert!(!o.ok);
    assert!(o.stderr.contains("Stop it first"), "{}", o.stderr);
    drop(held);
}

#[tokio::test(flavor = "multi_thread")]
async fn backups_encrypted_to_a_recipient_key_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (data, keys) = init(home);
    let seeded = seed(&data, &keys).await;

    let (sk, pk) = (home.join("recipient.key"), home.join("recipient.pub"));
    let o = run(
        home,
        &[
            "backup-key",
            "--private-out",
            s(&sk),
            "--public-out",
            s(&pk),
            "--passphrase-fd",
            "0",
        ],
        Some(&format!("{PASS}\n")),
    );
    assert!(o.ok, "{}", o.stderr);
    assert_eq!(
        fs::metadata(&sk).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let sk_text = fs::read_to_string(&sk).unwrap();
    assert!(sk_text.starts_with("-----BEGIN OFFTRAY BACKUP RECIPIENT PRIVATE KEY-----"));
    assert!(!o.stderr.contains(sk_text.lines().nth(5).unwrap()));
    // A short passphrase is refused.
    let o = run(
        home,
        &[
            "backup-key",
            "--private-out",
            s(&home.join("weak.key")),
            "--public-out",
            s(&home.join("weak.pub")),
            "--passphrase-fd",
            "0",
        ],
        Some("short\n"),
    );
    assert!(!o.ok);
    assert!(!home.join("weak.key").exists());

    let archive = home.join("backup.otbk");
    let o = run(
        home,
        &[
            "backup",
            "--data-dir",
            s(&data),
            "--out",
            s(&archive),
            "--recipient",
            s(&pk),
        ],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    assert!(o.stderr.contains("X-Wing"), "{}", o.stderr);
    assert_no_plaintext(&archive, &seeded.canary);
    let bytes = fs::read(&archive).unwrap();
    assert_eq!(&bytes[..4], b"OTBK");
    for magic in [&b"OTBA"[..], b"OTBL", b"manifest.json", b"mail.db"] {
        assert!(!contains(&bytes[4..], magic), "plaintext structure visible");
    }
    assert_eq!(
        fs::metadata(&archive).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Nothing left behind next to it.
    let siblings: Vec<_> = fs::read_dir(home)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".backup.otbk"))
        .collect();
    assert!(siblings.is_empty());

    let target = home.join("restored");
    let restore = |from: &Path, key: &Path, pass: &str, dry: bool| {
        let mut args = vec![
            "restore",
            "--from",
            s(from),
            "--data-dir",
            s(&target),
            "--key-dir",
            s(&keys),
            "--private-key",
            s(key),
            "--passphrase-fd",
            "0",
        ];
        if dry {
            args.push("--dry-run");
        }
        run(home, &args, Some(&format!("{pass}\n")))
    };

    let o = restore(&archive, &sk, "not the passphrase at all", true);
    assert!(!o.ok);
    assert!(o.stderr.contains("Wrong passphrase"), "{}", o.stderr);

    let (sk2, pk2) = (home.join("other.key"), home.join("other.pub"));
    assert!(
        run(
            home,
            &[
                "backup-key",
                "--private-out",
                s(&sk2),
                "--public-out",
                s(&pk2),
                "--passphrase-fd",
                "0"
            ],
            Some(&format!("{PASS}\n"))
        )
        .ok
    );
    let o = restore(&archive, &sk2, PASS, true);
    assert!(!o.ok);
    assert!(o.stderr.contains("different recipient key"), "{}", o.stderr);

    for (what, mutate) in [
        ("header", 600usize),
        ("first segment", 1300),
        ("last byte", bytes.len() - 1),
    ] {
        let mut bad = bytes.clone();
        bad[mutate] ^= 0x10;
        let p = home.join(format!("bad-{mutate}.otbk"));
        fs::write(&p, &bad).unwrap();
        let o = restore(&p, &sk, PASS, false);
        assert!(!o.ok, "{what}");
        assert!(!target.exists(), "{what}");
    }
    for cut in [100usize, 1200, bytes.len() / 2, bytes.len() - 1] {
        let p = home.join(format!("cut-{cut}.otbk"));
        fs::write(&p, &bytes[..cut]).unwrap();
        let o = restore(&p, &sk, PASS, false);
        assert!(!o.ok, "cut {cut}");
        assert!(!target.exists(), "cut {cut}");
    }

    let o = restore(&archive, &sk, PASS, false);
    assert!(o.ok, "{}", o.stderr);
    assert!(o.stderr.contains("recipient key"), "{}", o.stderr);
    assert_private_tree(&target);
    assert_restored(&target, &keys, &seeded).await;
    // Staging directories are gone.
    let stray: Vec<_> = fs::read_dir(home)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".restore-"))
        .collect();
    assert!(stray.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn run_writes_scheduled_backups() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (data, keys) = init(home);
    let seeded = seed(&data, &keys).await;
    let dir = home.join("scheduled");
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(data.join("offtray.toml"))
        .unwrap();
    writeln!(
        config,
        "\n[backup]\ndirectory = \"{}\"\ninterval_hours = 24\nkeep = 2",
        s(&dir)
    )
    .unwrap();
    drop(config);
    let mut child = Command::new(BIN)
        .args(["run", "--data-dir", s(&data), "--log", "quiet"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("TMPDIR", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut found = None;
    for _ in 0..200 {
        if let Some(e) = fs::read_dir(&dir).ok().and_then(|mut d| {
            d.find(|e| {
                e.as_ref().is_ok_and(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("offtray-backup-")
                })
            })
        }) {
            let p = e.unwrap().path();
            if p.join("manifest.hmac").exists() {
                found = Some(p);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // A second server on the same directory is refused while this one runs.
    let second = run(home, &["run", "--data-dir", s(&data)], None);
    let _ = child.kill();
    let _ = child.wait();
    let found = found.expect("a scheduled backup appears");
    assert!(!second.ok);
    assert!(second.stderr.contains("Stop it first"), "{}", second.stderr);
    assert_no_plaintext(&found, &seeded.canary);
    let o = run(
        home,
        &[
            "restore",
            "--from",
            s(&found),
            "--data-dir",
            s(&data),
            "--dry-run",
        ],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    let _ = keys;
}

/// `run` on `data` with stderr in a file; waits for the port.
struct Server {
    child: std::process::Child,
    log: PathBuf,
    port: u16,
}

impl Server {
    async fn start(home: &Path, data: &Path, name: &str) -> Self {
        let log = home.join(format!("{name}.log"));
        let mut child = Command::new(BIN)
            .args(["run", "--data-dir", s(data)])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("TMPDIR", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let text = fs::read_to_string(&log).unwrap_or_default();
            if let Some(rest) = text.split("is running at http://127.0.0.1:").nth(1)
                && let Ok(port) = rest
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
            {
                return Self { child, log, port };
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("no port:\n{}", fs::read_to_string(&log).unwrap_or_default());
    }

    fn addr(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], self.port))
    }

    fn stop(mut self) {
        let pid = self.child.id().to_string();
        Command::new("kill").args(["-TERM", &pid]).status().unwrap();
        let status = self.child.wait().unwrap();
        assert!(
            status.success(),
            "{}",
            fs::read_to_string(&self.log).unwrap_or_default()
        );
    }
}

/// The code in `<data>/setup-code.txt` (`<label>: <code>` on the first line).
async fn code_in_file(data: &Path, label: &str) -> String {
    for _ in 0..100 {
        if let Some(code) = fs::read_to_string(data.join("setup-code.txt"))
            .ok()
            .and_then(|t| {
                let rest = t.split(&format!("{label}: ")).nth(1)?.to_owned();
                let (line, _) = rest.split_once('\n')?;
                Some(line.split_whitespace().next()?.to_owned())
            })
        {
            return code;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no {label} in {}", data.display());
}

/// F-13: a restore never brings back a session, an unused pairing code or a
/// push subscription; the owner gets back in with a pairing code from
/// `setup-code`.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_signs_every_device_out() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (data, keys) = init(home);

    // The owner enrols a laptop, then mints a pairing code it never uses.
    let server = Server::start(home, &data, "first").await;
    let setup = code_in_file(&data, "Owner setup code").await;
    let mut laptop = common::Client::loopback(server.addr());
    let r = laptop.enroll(&setup, "Laptop").await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(laptop.get("/api/v1/auth/session").await.status, 200);
    let o = run(home, &["setup-code", "--data-dir", s(&data)], None);
    assert!(o.ok, "{}", o.stderr);
    let stale_pairing = code_in_file(&data, "Pairing code").await;
    server.stop();

    // The laptop's session has a push subscription.
    let store = open(&data, &keys).await;
    let session = SessionId::new(laptop.session_id.clone().unwrap()).unwrap();
    let registered = store
        .transaction(move |tx| {
            tx.push_subscriptions().register(
                &NewPushSubscription {
                    session_id: session,
                    endpoint: "https://fcm.googleapis.com/fcm/send/synthetic-restore".into(),
                    service: PushServiceName::Google,
                    p256dh: vec![4; 65],
                    auth: vec![7; 16],
                },
                10,
            )
        })
        .await
        .unwrap();
    assert!(matches!(registered, Registered::Stored { .. }));
    store.close().await.unwrap();

    let backup = home.join("backup");
    let o = run(
        home,
        &["backup", "--data-dir", s(&data), "--out", s(&backup)],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    let o = run(
        home,
        &[
            "restore",
            "--from",
            s(&backup),
            "--data-dir",
            s(&data),
            "--replace",
        ],
        None,
    );
    assert!(o.ok, "{}", o.stderr);
    assert!(
        o.stderr
            .contains("1 session(s) revoked, 1 unused setup/pairing")
            && o.stderr.contains("1 push subscription(s) removed"),
        "{}",
        o.stderr
    );
    assert!(o.stderr.contains("WARNING: passkeys (0)"), "{}", o.stderr);
    assert!(o.stderr.contains("setup-code"), "{}", o.stderr);

    // Nothing in the restored database lets the old devices in.
    let store = open(&data, &keys).await;
    let (active, pushes, pairing) = store
        .read(|rx| {
            Ok::<_, offtray_storage::StorageError>((
                rx.sessions().list_active()?.len(),
                rx.push_subscriptions().count()?,
                rx.one_time_codes().active_count(CodePurpose::Pairing)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!((active, pushes, pairing), (0, 0, 0));
    store.close().await.unwrap();

    // The old session token and the old pairing code are refused; a new
    // pairing code from the console signs a device in.
    let server = Server::start(home, &data, "restored").await;
    laptop.addr = server.addr();
    laptop.host = format!("127.0.0.1:{}", server.port);
    laptop.origin = format!("http://{}", laptop.host);
    assert_eq!(laptop.get("/api/v1/auth/session").await.status, 401);
    let mut phone = common::Client::loopback(server.addr());
    assert_ne!(phone.enroll(&stale_pairing, "Phone").await.status, 200);
    let o = run(home, &["setup-code", "--data-dir", s(&data)], None);
    assert!(o.ok, "{}", o.stderr);
    let pairing = code_in_file(&data, "Pairing code").await;
    assert_ne!(pairing, stale_pairing);
    let r = phone.enroll(&pairing, "Phone").await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(phone.get("/api/v1/auth/session").await.status, 200);
    server.stop();
}
