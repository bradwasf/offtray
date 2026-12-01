//! The conformance cases, ported from the TypeScript suite
//! (`packages/testing/src/conformance/suite.ts`) to the pull-based sync
//! contract. Each case gets a fresh account; assertions return a
//! [`CaseFailure`] instead of panicking.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use offtray_contracts::Validate;
use offtray_contracts::capabilities::{MailboxModel, ProviderCapabilities};
use offtray_contracts::domain::{EmailAddress, MailboxKind, MailboxRole};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, ChangeWait, Envelope, MutableFlag, MutationItemStatus, MutationOutcome,
    ProviderAdapter, ProviderError, ProviderIdentity, ProviderMutation, SaveDraftRequest,
    SendRequest, SendStatus, SentCopy, SyncChange, SyncRequest,
};

use super::harness::{
    ConformanceControl, ConformanceFixture, ConformanceHarness, Features, FixtureMailbox,
    FixtureMessage, RawFidelity, StallOperation, correspondent, fresh_message,
};
use super::mirror::{Mirror, SyncRun, pull_all, run_sync, run_sync_from, upsert_ids};

/// Why a case failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseFailure(pub String);

impl std::fmt::Display for CaseFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub type CaseResult<T = ()> = Result<T, CaseFailure>;

macro_rules! fail {
    ($($fmt:tt)+) => { CaseFailure(format!($($fmt)+)) };
}

macro_rules! check {
    ($cond:expr, $($fmt:tt)+) => {
        if !$cond {
            return Err(fail!($($fmt)+));
        }
    };
}

macro_rules! check_eq {
    ($left:expr, $right:expr, $($fmt:tt)+) => {{
        let (l, r) = (&$left, &$right);
        if l != r {
            return Err(fail!("{}: expected {:?}, got {:?}", format!($($fmt)+), r, l));
        }
    }};
}

fn perr(what: &str) -> impl FnOnce(ProviderError) -> CaseFailure + '_ {
    move |e| {
        fail!(
            "{what} failed: {:?} ({}){}",
            e.category,
            e.message,
            if e.is_cancelled() { " [cancelled]" } else { "" }
        )
    }
}

fn herr(what: &str) -> impl FnOnce(super::HarnessError) -> CaseFailure + '_ {
    move |e| fail!("harness control {what} failed: {e}")
}

/// Expects an error of `category` that is not a cancellation.
fn expect_category<T: std::fmt::Debug>(
    result: Result<T, ProviderError>,
    category: ErrorCategory,
    what: &str,
) -> CaseResult {
    match result {
        Ok(v) => Err(fail!(
            "{what}: expected a {category:?} error, got Ok({v:?})"
        )),
        Err(e) if e.is_cancelled() => Err(fail!(
            "{what}: expected a {category:?} error, got a cancellation"
        )),
        Err(e) if e.category == category => Ok(()),
        Err(e) => Err(fail!(
            "{what}: expected a {category:?} error, got {:?} ({})",
            e.category,
            e.message
        )),
    }
}

/// Expects `ProviderError::cancelled()`.
fn expect_cancelled<T: std::fmt::Debug>(
    result: Result<T, ProviderError>,
    what: &str,
) -> CaseResult {
    match result {
        Err(e) if e.is_cancelled() => Ok(()),
        Err(e) => Err(fail!(
            "{what}: expected ProviderError::cancelled(), got {:?} ({}) without the cancellation marker",
            e.category,
            e.message
        )),
        Ok(v) => Err(fail!("{what}: expected a cancellation, got Ok({v:?})")),
    }
}

/// Everything a case works with.
pub struct Ctx {
    pub adapter: Arc<dyn ProviderAdapter>,
    pub control: Arc<dyn ConformanceControl>,
    pub fixture: Arc<ConformanceFixture>,
    pub caps: ProviderCapabilities,
    pub features: Features,
    pub fidelity: RawFidelity,
    pub mirror: Mirror,
    pub cancel: CancellationToken,
}

impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("caps", &self.caps)
            .field("features", &self.features)
            .finish_non_exhaustive()
    }
}

const BATCH: usize = 7;

impl Ctx {
    fn folders(&self) -> bool {
        self.caps.mailbox_model == MailboxModel::Folders
    }

    fn fx(&self, i: usize) -> CaseResult<FixtureMessage> {
        self.fixture
            .messages
            .get(i)
            .cloned()
            .ok_or_else(|| fail!("fixture has no message {i}"))
    }

    fn key_of(&self, message_id: &str) -> CaseResult<String> {
        self.mirror
            .by_message_id(message_id)
            .first()
            .map(|m| m.key.clone())
            .ok_or_else(|| fail!("message {message_id} is not in the mirror"))
    }

    fn user_mailbox(&self) -> CaseResult<String> {
        self.mirror
            .mailbox_key_by_name(&self.fixture.user_mailbox_name)
            .ok_or_else(|| fail!("user mailbox is not in the mirror"))
    }

    async fn initial(&mut self) -> CaseResult<SyncRun> {
        run_sync_from(
            &*self.adapter,
            &mut self.mirror,
            None,
            BATCH,
            None,
            &self.cancel,
        )
        .await
        .map_err(perr("initial sync"))
    }

    async fn incremental(&mut self) -> CaseResult<SyncRun> {
        run_sync(&*self.adapter, &mut self.mirror, BATCH, &self.cancel)
            .await
            .map_err(perr("incremental sync"))
    }

    async fn mutate(&self, m: &ProviderMutation) -> CaseResult<MutationOutcome> {
        self.adapter
            .mutate(m, &self.cancel)
            .await
            .map_err(perr("mutate"))
    }

    async fn status(&self, m: &ProviderMutation) -> CaseResult<MutationItemStatus> {
        let out = self.mutate(m).await?;
        check_eq!(out.items.len(), 1, "one outcome per key");
        Ok(out.items[0].status)
    }

    async fn deliver_fresh(&self, label: &str) -> CaseResult<String> {
        let (raw, id) = fresh_message(
            self.fixture.now,
            label,
            &correspondent(),
            std::slice::from_ref(&self.fixture.owner),
            &format!("Conformance {label}"),
        );
        self.control.deliver(raw).await.map_err(herr("deliver"))?;
        Ok(id)
    }

    async fn identities(&self) -> CaseResult<Vec<ProviderIdentity>> {
        self.adapter
            .list_identities(&self.cancel)
            .await
            .map_err(perr("list_identities"))
    }
}

/// When a case applies.
#[derive(Debug, Clone, Copy)]
pub enum Requirement {
    Always,
    Capability(&'static str, fn(&ProviderCapabilities) -> bool),
    Feature(&'static str, fn(&Features) -> bool),
    Custom(&'static str, fn(&ProviderCapabilities, &Features) -> bool),
}

impl Requirement {
    /// `None` when the case applies, else the visible skip reason.
    pub fn skip_reason(&self, caps: &ProviderCapabilities, features: &Features) -> Option<String> {
        match self {
            Self::Always => None,
            Self::Capability(why, f) => (!f(caps)).then(|| (*why).to_owned()),
            Self::Feature(name, f) => {
                (!f(features)).then(|| format!("harness lacks control feature {name}"))
            }
            Self::Custom(why, f) => (!f(caps, features)).then(|| (*why).to_owned()),
        }
    }
}

type CaseFuture = Pin<Box<dyn Future<Output = CaseResult> + Send>>;

/// One conformance case.
#[derive(Clone, Copy)]
pub struct Case {
    /// Stable identifier, the test name suffix.
    pub id: &'static str,
    pub requirement: Requirement,
    /// Whether the runner connects the adapter before the case.
    pub connect: bool,
    run: fn(Ctx) -> CaseFuture,
}

impl std::fmt::Debug for Case {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Case")
            .field("id", &self.id)
            .field("requirement", &self.requirement)
            .finish_non_exhaustive()
    }
}

/// Result of one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseOutcome {
    Passed,
    Skipped(String),
    Failed(String),
}

macro_rules! case {
    ($id:ident, $req:expr) => {
        case!($id, $req, true)
    };
    ($id:ident, $req:expr, $connect:expr) => {
        Case {
            id: stringify!($id),
            requirement: $req,
            connect: $connect,
            run: |ctx| Box::pin($id(ctx)),
        }
    };
}

const ALWAYS: Requirement = Requirement::Always;

/// Every case, in a stable order.
#[allow(clippy::too_many_lines)] // one entry per case
pub fn cases() -> Vec<Case> {
    use Requirement::{Capability, Custom, Feature};
    vec![
        case!(connect_and_disconnect_are_idempotent, ALWAYS),
        case!(calls_before_connect_are_transient, ALWAYS, false),
        case!(reports_expected_valid_capabilities, ALWAYS),
        case!(mailbox_invariants, ALWAYS),
        case!(identities_have_one_confirmed_default, ALWAYS),
        case!(initial_sync_delivers_every_message_once, ALWAYS),
        case!(initial_sync_resumes_from_every_cursor, ALWAYS),
        case!(initial_sync_honours_since, ALWAYS),
        case!(mail_delivered_during_initial_sync_is_not_lost, ALWAYS),
        case!(incremental_sync_reports_new_mail, ALWAYS),
        case!(incremental_sync_reports_external_flags, ALWAYS),
        case!(incremental_sync_reports_removals, ALWAYS),
        case!(idle_incremental_sync_yields_nothing, ALWAYS),
        case!(malformed_cursor_is_invalid_cursor, ALWAYS),
        case!(
            expired_cursor_is_invalid_cursor_and_resync_recovers,
            Feature("expire_cursor", |f| f.expire_cursor)
        ),
        case!(
            mailbox_reset_rekeys_and_reannounces,
            Custom(
                "requires folders model and control feature reset_inbox",
                |c, f| { c.mailbox_model == MailboxModel::Folders && f.reset_inbox }
            )
        ),
        case!(fetch_raw_is_faithful_and_keeps_flags, ALWAYS),
        case!(fetch_raw_of_vanished_message_is_not_found, ALWAYS),
        case!(set_flags_applies_then_noops, ALWAYS),
        case!(
            archive_leaves_inbox_never_deletes_and_is_idempotent,
            Capability("requires capability archive", |c| c.archive)
        ),
        case!(
            restore_to_inbox_brings_archived_mail_back,
            Capability("requires capability archive", |c| c.archive)
        ),
        case!(
            trash_keeps_the_message,
            Capability("requires capability trash", |c| c.trash)
        ),
        case!(
            spam_moves_to_junk,
            Capability("requires capability spam", |c| c.spam)
        ),
        case!(
            move_to_user_mailbox_reports_new_location,
            Capability("requires capability move", |c| c.r#move)
        ),
        case!(
            labels_are_added_and_removed_independently,
            Custom("labels model only", |c, _| c.mailbox_model
                == MailboxModel::Labels)
        ),
        case!(
            add_mailbox_copies_into_folder_with_new_key,
            Custom("folders model with capability copy only", |c, _| {
                c.mailbox_model == MailboxModel::Folders && c.copy
            })
        ),
        case!(mutations_on_vanished_message_are_not_found_in_order, ALWAYS),
        case!(
            missing_archive_is_unsupported_and_changes_nothing,
            Capability("capability archive is present", |c| !c.archive)
        ),
        case!(
            missing_trash_is_unsupported_and_changes_nothing,
            Capability("capability trash is present", |c| !c.trash)
        ),
        case!(
            missing_spam_is_unsupported_and_changes_nothing,
            Capability("capability spam is present", |c| !c.spam)
        ),
        case!(
            missing_move_is_unsupported_and_changes_nothing,
            Capability("capability move is present", |c| !c.r#move)
        ),
        case!(
            folder_remove_mailbox_is_unsupported,
            Custom("folders model only", |c, _| c.mailbox_model
                == MailboxModel::Folders)
        ),
        case!(
            save_draft_without_server_drafts_is_unsupported,
            Capability("capability server_drafts is present", |c| !c.server_drafts)
        ),
        case!(cancelled_token_rejects_every_operation, ALWAYS),
        case!(
            cancellation_during_a_stalled_call_is_prompt,
            Feature("stall", |f| f.stall)
        ),
        case!(send_is_accepted_with_one_sent_copy, ALWAYS),
        case!(
            send_hands_every_envelope_recipient_to_provider,
            Feature("sent_envelopes", |f| f.sent_envelopes)
        ),
        case!(
            unconfirmed_identity_is_rejected_and_nothing_sent,
            Feature("unconfirmed_identity", |f| f.unconfirmed_identity)
        ),
        case!(
            drafts_are_saved_replaced_and_deleted,
            Capability("requires capability server_drafts", |c| c.server_drafts)
        ),
        case!(
            wait_for_changes_signals_and_honours_cancel,
            Capability("requires capability push", |c| c.push)
        ),
        case!(
            wait_for_changes_is_unsupported_without_push,
            Capability("capability push is present", |c| !c.push)
        ),
    ]
}

/// Runs one case on a fresh account: create, connect (unless the case
/// opts out), run, disconnect, dispose.
pub async fn run_case(harness: &dyn ConformanceHarness, case: &Case) -> CaseOutcome {
    let caps = harness.capabilities();
    let features = harness.features();
    if let Some(reason) = case.requirement.skip_reason(&caps, &features) {
        return CaseOutcome::Skipped(reason);
    }
    let fixture = Arc::new(super::harness::build_fixture(harness.now()));
    let subject = match harness.create_adapter(&fixture).await {
        Ok(s) => s,
        Err(e) => return CaseOutcome::Failed(format!("harness create_adapter failed: {e}")),
    };
    let cancel = CancellationToken::new();
    let adapter = Arc::clone(&subject.adapter);
    let control = Arc::clone(&subject.control);
    if case.connect
        && let Err(e) = adapter.connect(&cancel).await
    {
        return CaseOutcome::Failed(format!("connect failed: {:?} ({})", e.category, e.message));
    }
    let ctx = Ctx {
        adapter: Arc::clone(&adapter),
        control: Arc::clone(&control),
        fixture,
        caps,
        features,
        fidelity: harness.raw_fidelity(),
        mirror: Mirror::new(),
        cancel: CancellationToken::new(),
    };
    let result = (case.run)(ctx).await;
    adapter.disconnect(&cancel).await;
    control.dispose().await;
    match result {
        Ok(()) => CaseOutcome::Passed,
        Err(e) => CaseOutcome::Failed(e.0),
    }
}

/* ================================================================ cases */

async fn connect_and_disconnect_are_idempotent(c: Ctx) -> CaseResult {
    let a = &c.adapter;
    a.connect(&c.cancel).await.map_err(perr("second connect"))?;
    a.disconnect(&c.cancel).await;
    a.disconnect(&c.cancel).await;
    a.connect(&c.cancel).await.map_err(perr("reconnect"))?;
    a.connect(&c.cancel).await.map_err(perr("connect again"))?;
    let mailboxes = a
        .list_mailboxes(&c.cancel)
        .await
        .map_err(perr("list_mailboxes"))?;
    check!(!mailboxes.is_empty(), "no mailboxes after reconnecting");
    Ok(())
}

async fn calls_before_connect_are_transient(c: Ctx) -> CaseResult {
    let a = &c.adapter;
    expect_category(
        a.list_mailboxes(&c.cancel).await,
        ErrorCategory::Transient,
        "list_mailboxes before connect",
    )?;
    expect_category(
        a.sync(
            SyncRequest {
                cursor: None,
                since: None,
                batch_size: 5,
            },
            &c.cancel,
        )
        .await,
        ErrorCategory::Transient,
        "sync before connect",
    )?;
    expect_category(
        a.fetch_raw("unknown", &c.cancel).await,
        ErrorCategory::Transient,
        "fetch_raw before connect",
    )?;
    a.connect(&c.cancel).await.map_err(perr("connect"))?;
    a.list_mailboxes(&c.cancel)
        .await
        .map_err(perr("list_mailboxes after connect"))?;
    Ok(())
}

async fn reports_expected_valid_capabilities(c: Ctx) -> CaseResult {
    let reported = c.adapter.capabilities();
    check!(reported.validate().is_ok(), "capabilities fail validation");
    let json = serde_json::to_value(&reported).map_err(|e| fail!("serialize: {e}"))?;
    let back: ProviderCapabilities =
        serde_json::from_value(json).map_err(|e| fail!("capabilities do not round-trip: {e}"))?;
    check_eq!(back, reported, "round trip");
    check_eq!(reported, c.caps, "reported capabilities");
    Ok(())
}

async fn mailbox_invariants(c: Ctx) -> CaseResult {
    let list = c
        .adapter
        .list_mailboxes(&c.cancel)
        .await
        .map_err(perr("list_mailboxes"))?;
    let keys: BTreeSet<&str> = list.iter().map(|m| m.key.as_str()).collect();
    check_eq!(keys.len(), list.len(), "mailbox keys are unique");
    let roles: Vec<MailboxRole> = list.iter().filter_map(|m| m.role).collect();
    let unique: BTreeSet<String> = roles.iter().map(|r| format!("{r:?}")).collect();
    check_eq!(unique.len(), roles.len(), "at most one mailbox per role");
    check!(roles.contains(&MailboxRole::Inbox), "there is no inbox");
    let kind = if c.folders() {
        MailboxKind::Folder
    } else {
        MailboxKind::Label
    };
    for m in &list {
        check_eq!(m.kind, kind, "kind of mailbox {}", m.key);
        if let Some(parent) = &m.parent_key {
            check!(
                keys.contains(parent.as_str()),
                "parent of {} is unknown",
                m.key
            );
        }
        check!(!m.path.is_empty(), "mailbox {} has an empty path", m.key);
    }
    if !c.folders() {
        check!(
            !roles.contains(&MailboxRole::Archive),
            "a labels provider has no archive mailbox"
        );
    }
    check!(
        list.iter()
            .any(|m| m.role.is_none() && m.name == c.fixture.user_mailbox_name),
        "the user mailbox is missing"
    );
    Ok(())
}

async fn identities_have_one_confirmed_default(c: Ctx) -> CaseResult {
    let ids = c.identities().await?;
    let defaults: Vec<&ProviderIdentity> = ids.iter().filter(|i| i.is_default).collect();
    check_eq!(defaults.len(), 1, "number of default identities");
    check!(
        defaults[0].provider_confirmed,
        "the default identity is not confirmed"
    );
    let keys: BTreeSet<&str> = ids.iter().map(|i| i.key.as_str()).collect();
    check_eq!(keys.len(), ids.len(), "identity keys are unique");
    Ok(())
}

fn exactly_once(ids: &[String], fixture: &ConformanceFixture, context: &str) -> CaseResult {
    for m in &fixture.messages {
        let n = ids.iter().filter(|id| **id == m.message_id).count();
        check_eq!(n, 1, "{context}: upserts of {}", m.message_id);
    }
    Ok(())
}

/// Flags, time, placement and thread key of one fixture message after the
/// initial sync.
fn check_initial_message(c: &Ctx, m: &FixtureMessage) -> CaseResult {
    let copies = c.mirror.by_message_id(&m.message_id);
    let got = copies
        .first()
        .ok_or_else(|| fail!("{} missing from the mirror", m.message_id))?;
    check_eq!(got.flags.seen, m.seen, "seen of {}", m.message_id);
    check_eq!(got.flags.flagged, m.flagged, "flagged of {}", m.message_id);
    check_eq!(
        got.received_at,
        m.received_at,
        "received_at of {}",
        m.message_id
    );
    check_eq!(
        got.headers.message_id.as_deref(),
        Some(m.message_id.as_str()),
        "Message-ID with angle brackets"
    );
    for key in &got.mailbox_keys {
        check!(
            c.mirror.mailboxes.contains_key(key),
            "{} is in mailbox {key}, which was never announced",
            m.message_id
        );
    }
    match m.mailbox {
        FixtureMailbox::Inbox => {
            check!(
                c.mirror.in_role(&m.message_id, MailboxRole::Inbox),
                "{} not in inbox",
                m.message_id
            );
        }
        FixtureMailbox::Sent => {
            check!(
                c.mirror.in_role(&m.message_id, MailboxRole::Sent),
                "{} not in sent",
                m.message_id
            );
        }
        FixtureMailbox::Archive if c.caps.archive => {
            check!(
                !c.mirror.in_role(&m.message_id, MailboxRole::Inbox),
                "archived {} is in the inbox",
                m.message_id
            );
            if c.folders() {
                check!(
                    c.mirror.in_role(&m.message_id, MailboxRole::Archive),
                    "archived {} is not in the archive folder",
                    m.message_id
                );
            }
        }
        FixtureMailbox::Archive => {}
    }
    if c.caps.native_threads {
        check!(
            got.thread_key.is_some(),
            "{} has no native thread key",
            m.message_id
        );
    } else {
        check!(
            got.thread_key.is_none(),
            "{} has a thread key without native_threads",
            m.message_id
        );
    }
    Ok(())
}

async fn initial_sync_delivers_every_message_once(mut c: Ctx) -> CaseResult {
    let run = run_sync_from(&*c.adapter, &mut c.mirror, None, 5, None, &c.cancel)
        .await
        .map_err(perr("initial sync"))?;
    for (i, b) in run.batches.iter().enumerate() {
        check!(
            b.changes.len() <= 5,
            "batch {i} has {} changes > batch_size 5",
            b.changes.len()
        );
        check!(!b.cursor.is_empty(), "batch {i} has an empty cursor");
        check!(
            b.more || i + 1 == run.batches.len(),
            "batch {i} says caught up but more followed"
        );
    }
    exactly_once(&run.upsert_ids(), &c.fixture, "initial sync")?;
    let fixture = Arc::clone(&c.fixture);
    for m in &fixture.messages {
        check_initial_message(&c, m)?;
    }
    if c.caps.native_threads {
        let mut threads = BTreeSet::new();
        for i in [9, 10, 11] {
            let id = c.fx(i)?.message_id;
            let key = c
                .mirror
                .by_message_id(&id)
                .first()
                .and_then(|m| m.thread_key.clone());
            threads.insert(key);
        }
        check_eq!(
            threads.len(),
            1,
            "the three-message thread shares one thread key"
        );
    }
    let done: Vec<u64> = run
        .batches
        .iter()
        .map(|b| b.progress.map_or(0, |p| p.done))
        .collect();
    check!(
        done.windows(2).all(|w| w[0] <= w[1]),
        "progress went backwards: {done:?}"
    );
    Ok(())
}

async fn initial_sync_resumes_from_every_cursor(c: Ctx) -> CaseResult {
    let full = pull_all(&*c.adapter, None, 4, None, &c.cancel)
        .await
        .map_err(perr("initial sync"))?;
    check!(
        full.len() > 2,
        "expected more than two batches of 4, got {}",
        full.len()
    );
    for i in 0..full.len() - 1 {
        let resumed = pull_all(
            &*c.adapter,
            Some(full[i].cursor.clone()),
            4,
            None,
            &c.cancel,
        )
        .await
        .map_err(perr("resumed sync"))?;
        let mut ids = upsert_ids(&full[..=i]);
        ids.extend(upsert_ids(&resumed));
        exactly_once(&ids, &c.fixture, &format!("resume after batch {i}"))?;
    }
    Ok(())
}

async fn initial_sync_honours_since(mut c: Ctx) -> CaseResult {
    let mut times: Vec<_> = c.fixture.messages.iter().map(|m| m.received_at).collect();
    times.sort();
    let since = times[times.len() / 2];
    let run = run_sync_from(&*c.adapter, &mut c.mirror, None, 50, Some(since), &c.cancel)
        .await
        .map_err(perr("initial sync with since"))?;
    let ids: BTreeSet<String> = run.upsert_ids().into_iter().collect();
    for m in &c.fixture.messages {
        check_eq!(
            ids.contains(&m.message_id),
            m.received_at >= since,
            "{} reported with since",
            m.message_id
        );
    }
    Ok(())
}

async fn mail_delivered_during_initial_sync_is_not_lost(mut c: Ctx) -> CaseResult {
    // The engine keeps pulling after the delivery.
    let first = c
        .adapter
        .sync(
            SyncRequest {
                cursor: None,
                since: None,
                batch_size: 3,
            },
            &c.cancel,
        )
        .await
        .map_err(perr("first batch"))?;
    check!(first.more, "the first batch of 3 should not be the last");
    c.mirror.apply_batch(&first);
    let fresh = c.deliver_fresh("mid-initial-a").await?;
    run_sync(&*c.adapter, &mut c.mirror, 3, &c.cancel)
        .await
        .map_err(perr("rest of initial sync"))?;
    c.incremental().await?;
    check!(
        !c.mirror.by_message_id(&fresh).is_empty(),
        "mail delivered during the initial sync was lost"
    );
    // The engine stops after one batch and resumes from its cursor later.
    let mut second = Mirror::new();
    let b1 = c
        .adapter
        .sync(
            SyncRequest {
                cursor: None,
                since: None,
                batch_size: 3,
            },
            &c.cancel,
        )
        .await
        .map_err(perr("first batch (second run)"))?;
    second.apply_batch(&b1);
    let fresh2 = c.deliver_fresh("mid-initial-b").await?;
    run_sync(&*c.adapter, &mut second, 3, &c.cancel)
        .await
        .map_err(perr("resumed initial sync"))?;
    check!(
        !second.by_message_id(&fresh2).is_empty(),
        "mail delivered before resuming an initial sync was lost"
    );
    for m in &c.fixture.messages {
        check_eq!(
            second.by_message_id(&m.message_id).len(),
            1,
            "copies of {}",
            m.message_id
        );
    }
    check_eq!(
        second.by_message_id(&fresh2).len(),
        1,
        "copies of the fresh message"
    );
    Ok(())
}

async fn incremental_sync_reports_new_mail(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let fresh = c.deliver_fresh("incremental-new").await?;
    let run = c.incremental().await?;
    check!(
        run.upsert_ids().contains(&fresh),
        "no message_upsert for the delivered message"
    );
    check!(
        c.mirror.in_role(&fresh, MailboxRole::Inbox),
        "new mail is not in the inbox"
    );
    let seen = c.mirror.by_message_id(&fresh).first().map(|m| m.flags.seen);
    check_eq!(seen, Some(false), "new mail is unread");
    // Several changes are split into batches of at most batch_size.
    let mut ids = Vec::new();
    for i in 0..5 {
        ids.push(c.deliver_fresh(&format!("incremental-batch-{i}")).await?);
    }
    let run = run_sync(&*c.adapter, &mut c.mirror, 2, &c.cancel)
        .await
        .map_err(perr("incremental sync, batches of 2"))?;
    for (i, b) in run.batches.iter().enumerate() {
        check!(
            b.changes.len() <= 2,
            "incremental batch {i} exceeds batch_size 2"
        );
    }
    for id in &ids {
        check!(
            !c.mirror.by_message_id(id).is_empty(),
            "{id} missing after batched sync"
        );
    }
    Ok(())
}

async fn incremental_sync_reports_external_flags(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.fx(12)?;
    c.control
        .set_flags_externally(
            &target.message_id,
            &[MutableFlag::Seen, MutableFlag::Flagged],
            &[],
        )
        .await
        .map_err(herr("set_flags_externally"))?;
    let run = c.incremental().await?;
    check!(
        run.changes().count() > 0,
        "no changes after an external flag change"
    );
    let flags = c
        .mirror
        .by_message_id(&target.message_id)
        .first()
        .map(|m| m.flags);
    check!(
        flags.is_some_and(|f| f.seen && f.flagged),
        "flags not updated: {flags:?}"
    );
    Ok(())
}

async fn incremental_sync_reports_removals(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.fx(13)?;
    let key = c.key_of(&target.message_id)?;
    c.control
        .remove_externally(&target.message_id)
        .await
        .map_err(herr("remove_externally"))?;
    let run = c.incremental().await?;
    check!(
        run.changes()
            .any(|ch| matches!(ch, SyncChange::MessageRemove { key: k } if *k == key)),
        "no message_remove for {key}"
    );
    check!(
        c.mirror.by_message_id(&target.message_id).is_empty(),
        "removed message still mirrored"
    );
    Ok(())
}

async fn idle_incremental_sync_yields_nothing(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    c.incremental().await?;
    let run = c.incremental().await?;
    check_eq!(run.changes().count(), 0, "changes of an idle sync");
    check!(
        run.batches.last().is_some_and(|b| !b.more),
        "an idle sync must end with more: false"
    );
    Ok(())
}

async fn malformed_cursor_is_invalid_cursor(c: Ctx) -> CaseResult {
    for bad in ["not-a-valid-cursor", "", "\u{0}\u{1}"] {
        expect_category(
            c.adapter
                .sync(
                    SyncRequest {
                        cursor: Some(bad.to_owned()),
                        since: None,
                        batch_size: 10,
                    },
                    &c.cancel,
                )
                .await,
            ErrorCategory::InvalidCursor,
            &format!("sync with cursor {bad:?}"),
        )?;
    }
    Ok(())
}

async fn expired_cursor_is_invalid_cursor_and_resync_recovers(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    c.control
        .expire_cursor()
        .await
        .map_err(herr("expire_cursor"))?;
    expect_category(
        run_sync(&*c.adapter, &mut c.mirror, BATCH, &c.cancel).await,
        ErrorCategory::InvalidCursor,
        "incremental sync after expiry",
    )?;
    let mut recovered = Mirror::new();
    run_sync_from(&*c.adapter, &mut recovered, None, BATCH, None, &c.cancel)
        .await
        .map_err(perr("full resync"))?;
    for m in &c.fixture.messages {
        check_eq!(
            recovered.by_message_id(&m.message_id).len(),
            1,
            "copies of {}",
            m.message_id
        );
    }
    Ok(())
}

async fn mailbox_reset_rekeys_and_reannounces(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.fx(14)?;
    let old_key = c.key_of(&target.message_id)?;
    c.control.reset_inbox().await.map_err(herr("reset_inbox"))?;
    let run = c.incremental().await?;
    let inbox = c.mirror.role_key(MailboxRole::Inbox);
    check!(
        run.changes().any(|ch| matches!(ch, SyncChange::MailboxReset { mailbox_key } if Some(mailbox_key) == inbox.as_ref())),
        "no mailbox_reset for the inbox"
    );
    let fixture = Arc::clone(&c.fixture);
    for m in fixture
        .messages
        .iter()
        .filter(|m| m.mailbox == FixtureMailbox::Inbox)
    {
        check_eq!(
            c.mirror.by_message_id(&m.message_id).len(),
            1,
            "copies of {}",
            m.message_id
        );
    }
    check!(
        c.key_of(&target.message_id)? != old_key,
        "the key did not change on reset"
    );
    expect_category(
        c.adapter.fetch_raw(&old_key, &c.cancel).await,
        ErrorCategory::NotFound,
        "fetch_raw of a pre-reset key",
    )
}

async fn fetch_raw_is_faithful_and_keeps_flags(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.fx(12)?;
    check!(!target.seen, "fixture message 12 must start unread");
    let key = c.key_of(&target.message_id)?;
    let raw = c
        .adapter
        .fetch_raw(&key, &c.cancel)
        .await
        .map_err(perr("fetch_raw"))?;
    match c.fidelity {
        RawFidelity::Exact => check!(raw == target.raw, "fetch_raw bytes differ from the fixture"),
        RawFidelity::Headers => check!(
            String::from_utf8_lossy(&raw).contains(&target.message_id),
            "fetch_raw lost the Message-ID"
        ),
    }
    let run = c.incremental().await?;
    check_eq!(run.changes().count(), 0, "changes after fetch_raw");
    let seen = c
        .mirror
        .by_message_id(&target.message_id)
        .first()
        .map(|m| m.flags.seen);
    check_eq!(seen, Some(false), "seen after fetch_raw");
    let mut fresh = Mirror::new();
    run_sync_from(&*c.adapter, &mut fresh, None, 50, None, &c.cancel)
        .await
        .map_err(perr("full resync"))?;
    let seen = fresh
        .by_message_id(&target.message_id)
        .first()
        .map(|m| m.flags.seen);
    check_eq!(seen, Some(false), "provider-side seen after fetch_raw");
    Ok(())
}

async fn fetch_raw_of_vanished_message_is_not_found(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.fx(16)?;
    let key = c.key_of(&target.message_id)?;
    c.control
        .remove_externally(&target.message_id)
        .await
        .map_err(herr("remove_externally"))?;
    expect_category(
        c.adapter.fetch_raw(&key, &c.cancel).await,
        ErrorCategory::NotFound,
        "fetch_raw of a removed message",
    )
}

async fn set_flags_applies_then_noops(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let id = c.fx(12)?.message_id;
    let key = c.key_of(&id)?;
    let add = if c.caps.star {
        vec![MutableFlag::Seen, MutableFlag::Flagged]
    } else {
        vec![MutableFlag::Seen]
    };
    let set = ProviderMutation::SetFlags {
        keys: vec![key.clone()],
        add,
        remove: Vec::new(),
    };
    let first = c.mutate(&set).await?;
    check_eq!(first.items.len(), 1, "outcomes");
    check_eq!(first.items[0].key, key, "outcome key");
    check_eq!(
        first.items[0].status,
        MutationItemStatus::Applied,
        "first set_flags"
    );
    check_eq!(
        c.status(&set).await?,
        MutationItemStatus::Noop,
        "repeated set_flags"
    );
    c.incremental().await?;
    let seen = c.mirror.by_message_id(&id).first().map(|m| m.flags.seen);
    check_eq!(seen, Some(true), "seen after set_flags");
    let off = ProviderMutation::SetFlags {
        keys: vec![key],
        add: Vec::new(),
        remove: vec![MutableFlag::Seen],
    };
    check_eq!(
        c.status(&off).await?,
        MutationItemStatus::Applied,
        "clearing seen"
    );
    Ok(())
}

async fn archive_leaves_inbox_never_deletes_and_is_idempotent(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let id = c.fx(17)?.message_id;
    let key = c.key_of(&id)?;
    let out = c
        .mutate(&ProviderMutation::Archive {
            keys: vec![key.clone()],
        })
        .await?;
    let item = out
        .items
        .first()
        .ok_or_else(|| fail!("no outcome"))?
        .clone();
    check_eq!(item.status, MutationItemStatus::Applied, "archive");
    if c.folders() {
        check!(
            item.new_key.as_ref().is_some_and(|k| *k != key),
            "a folder move must report a different new_key, got {:?}",
            item.new_key
        );
        check_eq!(
            item.new_mailbox_key,
            c.mirror.role_key(MailboxRole::Archive),
            "new_mailbox_key"
        );
    }
    c.incremental().await?;
    check!(
        !c.mirror.in_role(&id, MailboxRole::Inbox),
        "archived mail is still in the inbox"
    );
    let copies = c.mirror.by_message_id(&id);
    check_eq!(
        copies.len(),
        1,
        "copies after archive (archive must never delete)"
    );
    let current = copies[0].key.clone();
    if c.folders() {
        check_eq!(
            Some(current.clone()),
            item.new_key,
            "mirrored key equals new_key"
        );
    }
    let raw = c
        .adapter
        .fetch_raw(&current, &c.cancel)
        .await
        .map_err(perr("fetch archived"))?;
    check!(!raw.is_empty(), "archived message has no content");
    let again = c
        .status(&ProviderMutation::Archive {
            keys: vec![current],
        })
        .await?;
    check_eq!(again, MutationItemStatus::Noop, "repeated archive");
    Ok(())
}

async fn restore_to_inbox_brings_archived_mail_back(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let id = c.fx(1)?.message_id;
    let restore = |key: String| ProviderMutation::RestoreToInbox { keys: vec![key] };
    check_eq!(
        c.status(&restore(c.key_of(&id)?)).await?,
        MutationItemStatus::Applied,
        "restore"
    );
    c.incremental().await?;
    check!(
        c.mirror.in_role(&id, MailboxRole::Inbox),
        "restored mail is not in the inbox"
    );
    check_eq!(c.mirror.by_message_id(&id).len(), 1, "copies after restore");
    check_eq!(
        c.status(&restore(c.key_of(&id)?)).await?,
        MutationItemStatus::Noop,
        "repeated restore"
    );
    Ok(())
}

async fn trash_keeps_the_message(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let id = c.fx(18)?.message_id;
    let trash = |key: String| ProviderMutation::Trash { keys: vec![key] };
    check_eq!(
        c.status(&trash(c.key_of(&id)?)).await?,
        MutationItemStatus::Applied,
        "trash"
    );
    c.incremental().await?;
    check!(
        c.mirror.in_role(&id, MailboxRole::Trash),
        "not in the trash"
    );
    check!(
        !c.mirror.in_role(&id, MailboxRole::Inbox),
        "still in the inbox"
    );
    let raw = c
        .adapter
        .fetch_raw(&c.key_of(&id)?, &c.cancel)
        .await
        .map_err(perr("fetch trashed"))?;
    check!(!raw.is_empty(), "trashed message has no content");
    check_eq!(
        c.status(&trash(c.key_of(&id)?)).await?,
        MutationItemStatus::Noop,
        "repeated trash"
    );
    Ok(())
}

async fn spam_moves_to_junk(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let id = c.fx(19)?.message_id;
    let spam = |key: String| ProviderMutation::Spam { keys: vec![key] };
    check_eq!(
        c.status(&spam(c.key_of(&id)?)).await?,
        MutationItemStatus::Applied,
        "spam"
    );
    c.incremental().await?;
    check!(c.mirror.in_role(&id, MailboxRole::Junk), "not in junk");
    check!(
        !c.mirror.in_role(&id, MailboxRole::Inbox),
        "still in the inbox"
    );
    check_eq!(
        c.status(&spam(c.key_of(&id)?)).await?,
        MutationItemStatus::Noop,
        "repeated spam"
    );
    Ok(())
}

async fn move_to_user_mailbox_reports_new_location(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.user_mailbox()?;
    let id = c.fx(20)?.message_id;
    let key = c.key_of(&id)?;
    let mv = |key: String| ProviderMutation::Move {
        keys: vec![key],
        to_mailbox_key: target.clone(),
    };
    let out = c.mutate(&mv(key.clone())).await?;
    let item = out
        .items
        .first()
        .ok_or_else(|| fail!("no outcome"))?
        .clone();
    check_eq!(item.status, MutationItemStatus::Applied, "move");
    if c.folders() {
        check!(
            item.new_key.as_ref().is_some_and(|k| *k != key),
            "a folder move must report a different new_key, got {:?}",
            item.new_key
        );
        check_eq!(
            item.new_mailbox_key.as_ref(),
            Some(&target),
            "new_mailbox_key"
        );
    }
    c.incremental().await?;
    let copies = c.mirror.by_message_id(&id);
    check_eq!(copies.len(), 1, "copies after move");
    check!(
        copies[0].mailbox_keys.contains(&target),
        "moved mail is not in the target"
    );
    check!(
        !c.mirror.in_role(&id, MailboxRole::Inbox),
        "moved mail is still in the inbox"
    );
    check_eq!(
        c.status(&mv(c.key_of(&id)?)).await?,
        MutationItemStatus::Noop,
        "repeated move"
    );
    Ok(())
}

async fn labels_are_added_and_removed_independently(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.user_mailbox()?;
    let id = c.fx(21)?.message_id;
    let key = c.key_of(&id)?;
    let add = ProviderMutation::AddMailbox {
        keys: vec![key.clone()],
        mailbox_key: target.clone(),
    };
    check_eq!(
        c.status(&add).await?,
        MutationItemStatus::Applied,
        "add_mailbox"
    );
    check_eq!(
        c.status(&add).await?,
        MutationItemStatus::Noop,
        "repeated add_mailbox"
    );
    c.incremental().await?;
    let keys = c
        .mirror
        .by_message_id(&id)
        .first()
        .map_or_default(|m| m.mailbox_keys.clone());
    check!(keys.contains(&target), "label not added");
    check!(
        c.mirror.in_role(&id, MailboxRole::Inbox),
        "adding a label removed the inbox"
    );
    let remove = ProviderMutation::RemoveMailbox {
        keys: vec![key],
        mailbox_key: target.clone(),
    };
    check_eq!(
        c.status(&remove).await?,
        MutationItemStatus::Applied,
        "remove_mailbox"
    );
    check_eq!(
        c.status(&remove).await?,
        MutationItemStatus::Noop,
        "repeated remove_mailbox"
    );
    c.incremental().await?;
    let keys = c
        .mirror
        .by_message_id(&id)
        .first()
        .map_or_default(|m| m.mailbox_keys.clone());
    check!(!keys.contains(&target), "label not removed");
    check!(
        c.mirror.in_role(&id, MailboxRole::Inbox),
        "removing a label removed the inbox"
    );
    Ok(())
}

async fn add_mailbox_copies_into_folder_with_new_key(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let target = c.user_mailbox()?;
    let id = c.fx(21)?.message_id;
    let key = c.key_of(&id)?;
    let out = c
        .mutate(&ProviderMutation::AddMailbox {
            keys: vec![key.clone()],
            mailbox_key: target.clone(),
        })
        .await?;
    let item = out
        .items
        .first()
        .ok_or_else(|| fail!("no outcome"))?
        .clone();
    check_eq!(item.status, MutationItemStatus::Applied, "copy");
    check!(
        item.new_key.as_ref().is_some_and(|k| *k != key),
        "a copy must report a different new_key, got {:?}",
        item.new_key
    );
    c.incremental().await?;
    check_eq!(
        c.mirror.by_message_id(&id).len(),
        2,
        "copies after add_mailbox"
    );
    check!(
        c.mirror.in_role(&id, MailboxRole::Inbox),
        "the original left the inbox"
    );
    Ok(())
}

async fn mutations_on_vanished_message_are_not_found_in_order(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let gone_id = c.fx(22)?.message_id;
    let gone = c.key_of(&gone_id)?;
    let a = c.key_of(&c.fx(12)?.message_id)?;
    let b = c.key_of(&c.fx(14)?.message_id)?;
    c.control
        .remove_externally(&gone_id)
        .await
        .map_err(herr("remove_externally"))?;
    let out = c
        .mutate(&ProviderMutation::SetFlags {
            keys: vec![a.clone(), gone.clone(), b.clone()],
            add: vec![MutableFlag::Seen],
            remove: Vec::new(),
        })
        .await?;
    let keys: Vec<&str> = out.items.iter().map(|i| i.key.as_str()).collect();
    check_eq!(
        keys,
        vec![a.as_str(), gone.as_str(), b.as_str()],
        "outcome order"
    );
    check_eq!(
        out.items[1].status,
        MutationItemStatus::NotFound,
        "vanished key"
    );
    check_eq!(
        out.items[0].status,
        MutationItemStatus::Applied,
        "unread key"
    );
    check!(
        matches!(
            out.items[2].status,
            MutationItemStatus::Applied | MutationItemStatus::Noop
        ),
        "third key: {:?}",
        out.items[2].status
    );
    if c.caps.archive {
        check_eq!(
            c.status(&ProviderMutation::Archive { keys: vec![gone] })
                .await?,
            MutationItemStatus::NotFound,
            "archive of a vanished key"
        );
    }
    Ok(())
}

async fn missing_capability_is_unsupported(
    mut c: Ctx,
    make: fn(String, String) -> ProviderMutation,
) -> CaseResult {
    c.initial().await?;
    c.incremental().await?;
    let mailbox = c.user_mailbox().unwrap_or_default();
    let key = c.key_of(&c.fx(12)?.message_id)?;
    expect_category(
        c.adapter.mutate(&make(key, mailbox), &c.cancel).await,
        ErrorCategory::Unsupported,
        "mutation without the capability",
    )?;
    let run = c.incremental().await?;
    check_eq!(
        run.changes().count(),
        0,
        "changes after an unsupported mutation"
    );
    Ok(())
}

async fn missing_archive_is_unsupported_and_changes_nothing(c: Ctx) -> CaseResult {
    missing_capability_is_unsupported(c, |k, _| ProviderMutation::Archive { keys: vec![k] }).await
}

async fn missing_trash_is_unsupported_and_changes_nothing(c: Ctx) -> CaseResult {
    missing_capability_is_unsupported(c, |k, _| ProviderMutation::Trash { keys: vec![k] }).await
}

async fn missing_spam_is_unsupported_and_changes_nothing(c: Ctx) -> CaseResult {
    missing_capability_is_unsupported(c, |k, _| ProviderMutation::Spam { keys: vec![k] }).await
}

async fn missing_move_is_unsupported_and_changes_nothing(c: Ctx) -> CaseResult {
    missing_capability_is_unsupported(c, |k, m| ProviderMutation::Move {
        keys: vec![k],
        to_mailbox_key: m,
    })
    .await
}

async fn folder_remove_mailbox_is_unsupported(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let id = c.fx(12)?.message_id;
    let inbox = c.mirror.role_key(MailboxRole::Inbox).unwrap_or_default();
    expect_category(
        c.adapter
            .mutate(
                &ProviderMutation::RemoveMailbox {
                    keys: vec![c.key_of(&id)?],
                    mailbox_key: inbox,
                },
                &c.cancel,
            )
            .await,
        ErrorCategory::Unsupported,
        "remove_mailbox on a folders provider",
    )?;
    let run = c.incremental().await?;
    check_eq!(
        run.changes().count(),
        0,
        "changes after the refused remove_mailbox"
    );
    check!(
        c.mirror.in_role(&id, MailboxRole::Inbox),
        "the message left the inbox"
    );
    Ok(())
}

async fn save_draft_without_server_drafts_is_unsupported(c: Ctx) -> CaseResult {
    let (raw, _) = fresh_message(
        c.fixture.now,
        "draft-unsupported",
        &c.fixture.owner,
        &[correspondent()],
        "Draft",
    );
    expect_category(
        c.adapter
            .save_draft(
                SaveDraftRequest {
                    raw,
                    replace_key: None,
                },
                &c.cancel,
            )
            .await,
        ErrorCategory::Unsupported,
        "save_draft",
    )
}

async fn cancelled_token_rejects_every_operation(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let gone = CancellationToken::new();
    gone.cancel();
    let a = Arc::clone(&c.adapter);
    let key = c.key_of(&c.fx(12)?.message_id)?;
    expect_cancelled(a.connect(&gone).await, "connect")?;
    expect_cancelled(a.list_mailboxes(&gone).await, "list_mailboxes")?;
    expect_cancelled(a.list_identities(&gone).await, "list_identities")?;
    expect_cancelled(a.fetch_raw(&key, &gone).await, "fetch_raw")?;
    expect_cancelled(
        a.mutate(
            &ProviderMutation::SetFlags {
                keys: vec![key],
                add: vec![MutableFlag::Seen],
                remove: Vec::new(),
            },
            &gone,
        )
        .await,
        "mutate",
    )?;
    for cursor in [c.mirror.cursor.clone(), None] {
        expect_cancelled(
            a.sync(
                SyncRequest {
                    cursor,
                    since: None,
                    batch_size: 5,
                },
                &gone,
            )
            .await,
            "sync",
        )?;
    }
    let identity = c
        .identities()
        .await?
        .into_iter()
        .find(|i| i.is_default)
        .ok_or_else(|| fail!("no default identity"))?;
    let (request, _) = send_request(&c, &identity, "cancelled");
    expect_cancelled(a.send(request, &gone).await, "send")?;
    if c.caps.server_drafts {
        let (raw, _) = fresh_message(
            c.fixture.now,
            "draft-cancelled",
            &c.fixture.owner,
            &[correspondent()],
            "Draft",
        );
        expect_cancelled(
            a.save_draft(
                SaveDraftRequest {
                    raw,
                    replace_key: None,
                },
                &gone,
            )
            .await,
            "save_draft",
        )?;
    }
    if c.caps.push {
        expect_cancelled(a.wait_for_changes(&gone).await, "wait_for_changes")?;
    }
    let run = c.incremental().await?;
    check_eq!(run.changes().count(), 0, "changes after cancelled calls");
    Ok(())
}

async fn cancellation_during_a_stalled_call_is_prompt(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let key = c.key_of(&c.fx(12)?.message_id)?;
    let release = c
        .control
        .stall(StallOperation::FetchRaw)
        .await
        .map_err(herr("stall"))?;
    let cancel = CancellationToken::new();
    let adapter = Arc::clone(&c.adapter);
    let token = cancel.clone();
    let pending = tokio::spawn(async move { adapter.fetch_raw(&key, &token).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    check!(
        !pending.is_finished(),
        "the stalled call finished before cancellation"
    );
    let started = std::time::Instant::now();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), pending).await;
    release.release();
    let joined = result.map_err(|_| fail!("cancellation was not honoured within 1 s"))?;
    let outcome = joined.map_err(|e| fail!("the call panicked: {e}"))?;
    check!(
        started.elapsed() < Duration::from_secs(1),
        "cancellation took {:?}",
        started.elapsed()
    );
    expect_cancelled(outcome, "stalled fetch_raw")
}

fn send_request(c: &Ctx, identity: &ProviderIdentity, label: &str) -> (SendRequest, String) {
    let from = EmailAddress {
        name: None,
        address: identity.address.clone(),
    };
    let (raw, message_id): (Bytes, String) = fresh_message(
        c.fixture.now,
        label,
        &from,
        &[correspondent()],
        &format!("Sent by the conformance suite ({label})"),
    );
    (
        SendRequest {
            raw,
            envelope: Envelope {
                from: identity.address.clone(),
                to: vec![
                    "rowan@conformance.example".to_owned(),
                    "hidden-bcc@conformance.example".to_owned(),
                ],
            },
            identity_key: identity.key.clone(),
            draft_key: None,
            message_id: message_id.clone(),
        },
        message_id,
    )
}

async fn default_identity(c: &Ctx) -> CaseResult<ProviderIdentity> {
    c.identities()
        .await?
        .into_iter()
        .find(|i| i.is_default && i.provider_confirmed)
        .ok_or_else(|| fail!("no confirmed default identity"))
}

async fn send_is_accepted_with_one_sent_copy(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let identity = default_identity(&c).await?;
    let (request, message_id) = send_request(&c, &identity, "send");
    let outcome = c
        .adapter
        .send(request, &c.cancel)
        .await
        .map_err(perr("send"))?;
    check_eq!(outcome.status, SendStatus::Accepted, "send status");
    let expected = if c.caps.automatic_sent_copy {
        SentCopy::Provider
    } else {
        SentCopy::Appended
    };
    check_eq!(outcome.sent_copy, expected, "sent_copy");
    c.incremental().await?;
    let sent = c.mirror.role_key(MailboxRole::Sent);
    let copies = c.mirror.by_message_id(&message_id);
    let in_sent = copies
        .iter()
        .filter(|m| sent.as_ref().is_some_and(|s| m.mailbox_keys.contains(s)))
        .count();
    check_eq!(in_sent, 1, "Sent copies");
    check_eq!(copies.len(), 1, "copies of the sent message");
    Ok(())
}

async fn send_hands_every_envelope_recipient_to_provider(c: Ctx) -> CaseResult {
    let identity = default_identity(&c).await?;
    let (request, message_id) = send_request(&c, &identity, "bcc");
    let expected = request.envelope.to.clone();
    let outcome = c
        .adapter
        .send(request, &c.cancel)
        .await
        .map_err(perr("send"))?;
    check_eq!(outcome.status, SendStatus::Accepted, "send status");
    let envelopes = c
        .control
        .sent_envelopes()
        .await
        .map_err(herr("sent_envelopes"))?;
    let env = envelopes
        .iter()
        .find(|e| e.message_id == message_id)
        .ok_or_else(|| fail!("the provider has no envelope for the message"))?;
    for rcpt in &expected {
        check!(
            env.to.contains(rcpt),
            "envelope recipient {rcpt} was not handed over"
        );
    }
    Ok(())
}

async fn unconfirmed_identity_is_rejected_and_nothing_sent(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let identity = c
        .identities()
        .await?
        .into_iter()
        .find(|i| !i.provider_confirmed)
        .ok_or_else(|| fail!("the harness must expose an unconfirmed identity"))?;
    let (request, message_id) = send_request(&c, &identity, "unconfirmed");
    match c.adapter.send(request, &c.cancel).await {
        Ok(outcome) => {
            check_eq!(outcome.status, SendStatus::Rejected, "send status");
            check!(outcome.error.is_some(), "a rejected send must explain why");
        }
        Err(e) => {
            return Err(fail!(
                "a refused identity must be returned as Ok(rejected), not Err({:?})",
                e.category
            ));
        }
    }
    c.incremental().await?;
    check!(
        c.mirror.by_message_id(&message_id).is_empty(),
        "a Sent copy appeared"
    );
    if c.features.sent_envelopes {
        let envelopes = c
            .control
            .sent_envelopes()
            .await
            .map_err(herr("sent_envelopes"))?;
        check!(
            !envelopes.iter().any(|e| e.message_id == message_id),
            "the provider accepted the message"
        );
    }
    Ok(())
}

async fn drafts_are_saved_replaced_and_deleted(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    let fixture = Arc::clone(&c.fixture);
    let draft = move |label: &str| {
        fresh_message(
            fixture.now,
            label,
            &fixture.owner,
            &[correspondent()],
            "Draft from the conformance suite",
        )
    };
    let (v1, id1) = draft("draft-v1");
    let saved = c
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: v1,
                replace_key: None,
            },
            &c.cancel,
        )
        .await
        .map_err(perr("save_draft"))?;
    check!(!saved.key.is_empty(), "empty draft key");
    c.incremental().await?;
    check!(
        c.mirror.in_role(&id1, MailboxRole::Drafts),
        "draft not in drafts"
    );
    let (v2, id2) = draft("draft-v2");
    let replaced = c
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: v2,
                replace_key: Some(saved.key.clone()),
            },
            &c.cancel,
        )
        .await
        .map_err(perr("replace draft"))?;
    c.incremental().await?;
    check!(
        c.mirror.by_message_id(&id1).is_empty(),
        "the replaced draft is still there"
    );
    check!(
        c.mirror.in_role(&id2, MailboxRole::Drafts),
        "replacement draft not in drafts"
    );
    c.adapter
        .delete_draft(&replaced.key, &c.cancel)
        .await
        .map_err(perr("delete_draft"))?;
    c.incremental().await?;
    check!(
        c.mirror.by_message_id(&id2).is_empty(),
        "the deleted draft is still there"
    );
    c.adapter
        .delete_draft(&replaced.key, &c.cancel)
        .await
        .map_err(perr("deleting an unknown draft must be a no-op"))?;
    Ok(())
}

async fn wait_for_changes_signals_and_honours_cancel(mut c: Ctx) -> CaseResult {
    c.initial().await?;
    c.incremental().await?;
    if c.features.push_reports_connect {
        // The push channel reports one change as soon as it listens, since
        // it cannot know what arrived before. Take that signal and sync:
        // from here on the channel is open, so the delivery below cannot
        // fall into the gap before it was (no fixed delay to tune).
        let opened = tokio::time::timeout(
            Duration::from_secs(60),
            c.adapter.wait_for_changes(&c.cancel),
        )
        .await
        .map_err(|_| fail!("the push channel did not open"))?;
        check!(
            matches!(opened, Ok(ChangeWait::Changed)),
            "a newly opened push channel returned {opened:?}"
        );
        c.incremental().await?;
    }
    let adapter = Arc::clone(&c.adapter);
    let token = CancellationToken::new();
    // A failed check below must not leave the waiting task parked (it holds
    // the adapter's push connection, and teardown would wait for it).
    let _stop_waiting = token.clone().drop_guard();
    let t = token.clone();
    let waiting = tokio::spawn(async move {
        loop {
            match adapter.wait_for_changes(&t).await {
                Ok(ChangeWait::Quiet) => {}
                other => return other,
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    check!(
        !waiting.is_finished(),
        "wait_for_changes returned without a change"
    );
    c.deliver_fresh("push").await?;
    let result = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .map_err(|_| fail!("wait_for_changes did not wake on new mail"))?
        .map_err(|e| fail!("wait task panicked: {e}"))?;
    check!(
        matches!(result, Ok(ChangeWait::Changed)),
        "wait_for_changes returned {result:?}"
    );
    c.incremental().await?;
    let adapter = Arc::clone(&c.adapter);
    let token2 = CancellationToken::new();
    let t2 = token2.clone();
    let second = tokio::spawn(async move { adapter.wait_for_changes(&t2).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    token2.cancel();
    let result = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .map_err(|_| fail!("wait_for_changes ignored cancellation"))?
        .map_err(|e| fail!("wait task panicked: {e}"))?;
    expect_cancelled(result, "wait_for_changes")
}

async fn wait_for_changes_is_unsupported_without_push(c: Ctx) -> CaseResult {
    let result = c
        .adapter
        .wait_for_changes(&c.cancel)
        .await
        .map_err(perr("wait_for_changes"))?;
    check_eq!(
        result,
        ChangeWait::Unsupported,
        "wait_for_changes without push"
    );
    Ok(())
}
