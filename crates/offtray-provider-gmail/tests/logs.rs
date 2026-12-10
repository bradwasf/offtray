//! Log hygiene: every `tracing` event (and every `log` record, bridged) at
//! TRACE level is captured while the adapter runs OAuth, sync, mutations,
//! drafts, sends, refreshes and failures with canary values. None of the
//! tokens, codes, secrets, addresses, subjects, label names, Message-IDs or
//! URLs with query strings may appear. Error messages and diagnostics are
//! checked too.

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
use offtray_provider_gmail::GmailProviderFactory;
use offtray_testkit_gmail::{DeliverOptions, Fault, FaultAction, FaultMatch, Route};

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
const LABEL: &str = "Canary label 7f3a";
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
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let begin = flow
        .begin(&OAuthBeginRequest {
            client_id: common::CLIENT_ID.to_owned(),
            client_secret: Some(common::CLIENT_SECRET.to_owned()),
            redirect_uri: "http://127.0.0.1:47011/api/v1/oauth/callback".to_owned(),
            tenant: None,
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

    // Mail with canary content.
    let label = fake.create_label(LABEL);
    for i in 0..5 {
        let id = fake.deliver(raw(&format!("canary-mid-{i}")), &DeliverOptions::default());
        fake.set_labels(&id, &[&label], &[]).unwrap();
    }
    let a = common::connected(&fake).await;
    secrets.push(a.tokens.access_token.clone());
    secrets.push(a.tokens.refresh_token.clone());
    let batches = common::pull_all(&*a.adapter, None, 3).await;
    let key = fake.find_by_message_id("<canary-mid-0@canary.example>")[0].clone();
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
        .mutate(
            &ProviderMutation::Move {
                keys: vec![key.clone()],
                to_mailbox_key: label.clone(),
            },
            &cancel,
        )
        .await
        .unwrap();
    errors.extend(
        a.adapter
            .mutate(
                &ProviderMutation::Move {
                    keys: vec![key.clone()],
                    to_mailbox_key: "SENT".to_owned(),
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
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::too_many_requests(Some("0")),
        )
        .once(),
    );
    errors.extend(a.adapter.list_mailboxes(&cancel).await.err());
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::GoogleError {
                status: 400,
                reason: "badRequest".to_owned(),
                message: format!("bad label {LABEL} for {PEER}"),
                retry_after: None,
            },
        )
        .once(),
    );
    errors.extend(a.adapter.list_mailboxes(&cancel).await.err());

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
            FaultMatch::route(Route::MessagesSend),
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
    assert!(text.contains("gmail request"), "nothing was captured");
    let mut forbidden: Vec<String> = secrets;
    forbidden.extend(
        [
            common::CLIENT_SECRET,
            common::OWNER,
            PEER,
            SUBJECT,
            LABEL,
            "canary-mid",
            "canary-send",
            "canary-draft",
            "Canary body",
            "fake-access-",
            "fake-refresh-",
            "fake-code-",
            "Bearer",
            "format=",
            "pageToken",
            "startHistoryId",
            "rfc822msgid",
            "/gmail/v1/users",
            "o/oauth2",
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
    assert!(errors.len() >= 5);
}
