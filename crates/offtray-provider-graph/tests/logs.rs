//! Log hygiene: every `tracing` event (and every `log` record, bridged) at
//! TRACE level is captured while the adapter runs OAuth, sync, mutations,
//! drafts, sends, refreshes and failures with canary values. None of the
//! tokens, codes, client ids, addresses, subjects, folder names, message or
//! folder ids, delta links or URLs with query strings may appear. Error
//! messages and diagnostics are checked too.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use offtray_contracts::provider::{
    CancellationToken, Envelope, MutableFlag, OAuthBeginRequest, ProviderAdapter, ProviderError,
    ProviderFactory, ProviderMutation, SaveDraftRequest, SendRequest,
};
use offtray_provider_graph::GraphProviderFactory;
use offtray_testkit_graph::{DeliverOptions, Fault, FaultAction, FaultMatch, Route};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

const SUBJECT: &str = "Canary subject 7f3a";
const FOLDER: &str = "Canary folder 7f3a";
const PEER: &str = "canary-peer-7f3a@mailbox.example";

fn raw(id: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: <{id}@canary.example>\r\nFrom: {o}\r\nTo: {PEER}\r\nSubject: {SUBJECT}\r\nDate: Thu, 15 Jan 2026 12:00:00 +0000\r\n\r\nCanary body.\r\n",
        o = common::OWNER
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_sensitive_reaches_the_logs() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    tracing_log::LogTracer::init().unwrap();
    log::set_max_level(log::LevelFilter::Trace);

    let fake = common::fake().await;
    let cancel = CancellationToken::new();
    let mut errors: Vec<ProviderError> = Vec::new();

    // OAuth.
    let factory = GraphProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let begin = flow
        .begin(&OAuthBeginRequest {
            client_id: common::CLIENT_ID.to_owned(),
            client_secret: None,
            redirect_uri: "http://127.0.0.1:47011/api/v1/oauth/callback".to_owned(),
            tenant: Some("consumers".to_owned()),
        })
        .unwrap();
    let consent = fake.consent(&begin.authorization_url).unwrap();
    let done = flow
        .complete(&begin.pending, &consent.code, &cancel)
        .await
        .unwrap();
    errors.extend(
        flow.complete(&begin.pending, &consent.code, &cancel)
            .await
            .err(),
    );
    let mut secrets: Vec<String> = vec![
        begin.state.clone(),
        begin.pending.expose()["codeVerifier"]
            .as_str()
            .unwrap()
            .to_owned(),
        consent.code.clone(),
        done.authorization.expose()["credentials"]["refreshToken"]
            .as_str()
            .unwrap()
            .to_owned(),
        done.authorization.expose()["credentials"]["accessToken"]
            .as_str()
            .unwrap()
            .to_owned(),
    ];

    // Mail with canary content in a canary folder.
    let folder = fake.create_folder(FOLDER);
    for i in 0..5 {
        fake.deliver(
            raw(&format!("canary-mid-{i}")),
            &DeliverOptions {
                folder: folder.clone(),
                ..DeliverOptions::default()
            },
        );
    }
    let a = common::connected(&fake).await;
    secrets.push(a.tokens.access_token.clone());
    secrets.push(a.tokens.refresh_token.clone());
    let batches = common::pull_all(&*a.adapter, None, 3).await;
    let id = fake.find_by_message_id("<canary-mid-0@canary.example>")[0].clone();
    let key = format!("{folder}~{id}");
    a.adapter.fetch_raw(&key, &cancel).await.unwrap();
    a.adapter
        .mutate(
            &ProviderMutation::SetFlags {
                keys: vec![key.clone()],
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &cancel,
        )
        .await
        .unwrap();
    a.adapter
        .mutate(&ProviderMutation::Trash { keys: vec![key] }, &cancel)
        .await
        .unwrap();
    errors.extend(
        a.adapter
            .mutate(
                &ProviderMutation::RemoveMailbox {
                    keys: vec![format!("{folder}~{id}")],
                    mailbox_key: folder.clone(),
                },
                &cancel,
            )
            .await
            .err(),
    );
    common::pull_all(&*a.adapter, batches.last().map(|b| b.cursor.clone()), 3).await;

    // Refresh after a 401, then failures.
    fake.expire_access_tokens();
    a.adapter.list_mailboxes(&cancel).await.unwrap();
    secrets.push(a.sink.last().unwrap().access_token.unwrap());
    secrets.push(a.sink.last().unwrap().refresh_token);
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::throttled(Some("0")),
        )
        .once(),
    );
    errors.extend(a.adapter.list_mailboxes(&cancel).await.err());
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::GraphError {
                status: 400,
                code: "ErrorInvalidRequest".to_owned(),
                message: format!("bad folder {FOLDER} for {PEER}"),
                retry_after: None,
            },
        )
        .once(),
    );
    errors.extend(a.adapter.list_mailboxes(&cancel).await.err());
    // A foreign delta link.
    fake.set_link_origin(Some("https://graph.evil.example"));
    let mut cursor = None;
    loop {
        match common::pull(&*a.adapter, cursor.clone(), 50).await {
            Ok(b) if b.more => cursor = Some(b.cursor),
            Ok(_) => break,
            Err(e) => {
                errors.push(e);
                break;
            }
        }
    }
    fake.set_link_origin(None);

    // Drafts and sends (accepted, rejected, unknown).
    let draft = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: raw("canary-draft"),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    a.adapter.delete_draft(&draft.key, &cancel).await.unwrap();
    let request = |id: &str| SendRequest {
        raw: raw(id),
        envelope: Envelope {
            from: common::OWNER.to_owned(),
            to: vec![PEER.to_owned()],
        },
        identity_key: common::OWNER.to_owned(),
        draft_key: None,
        message_id: format!("<{id}@canary.example>"),
    };
    a.adapter
        .send(request("canary-send-1"), &cancel)
        .await
        .unwrap();
    let mut bad = request("canary-send-2");
    bad.identity_key = PEER.to_owned();
    a.adapter.send(bad, &cancel).await.unwrap();
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::SendMail),
            FaultAction::DropAfterBody { process: true },
        )
        .once(),
    );
    a.adapter
        .send(request("canary-send-3"), &cancel)
        .await
        .unwrap();

    // Revocation leads to invalid_grant.
    fake.revoke_all_tokens();
    fake.expire_access_tokens();
    errors.extend(a.adapter.list_mailboxes(&cancel).await.err());

    let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("graph request"), "nothing was captured");
    let mut forbidden: Vec<String> = secrets;
    forbidden.extend(
        [
            common::CLIENT_ID,
            common::OWNER,
            PEER,
            SUBJECT,
            FOLDER,
            "canary-mid",
            "canary-send",
            "canary-draft",
            "Canary body",
            "fake-ms-",
            "-fake_",
            "Bearer",
            "skiptoken",
            "deltatoken",
            "mailfolders",
            "mailFolders",
            "/v1.0/me",
            "oauth2",
            "evil",
            "?",
        ]
        .iter()
        .map(|s| (*s).to_owned()),
    );
    for f in &forbidden {
        assert!(!text.contains(f.as_str()), "log contains {f:?}");
    }
    for e in &errors {
        let rendered = format!("{e:?} {e}");
        for f in &forbidden {
            assert!(
                !rendered.contains(f.as_str()),
                "error {rendered} contains {f:?}"
            );
        }
    }
    assert!(errors.len() >= 5, "{}", errors.len());
}
