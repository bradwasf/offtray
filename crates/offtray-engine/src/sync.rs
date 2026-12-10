//! The per-account sync worker and the application of sync batches.
//!
//! Loop: connect, reconcile mailboxes and identities, pull `adapter.sync`
//! batches (each committed together with its cursor), then park on
//! `wait_for_changes` (or one poll timer without push) until the provider
//! signals, a sync is requested, or the worker is stopped.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use offtray_contracts::capabilities::{MailboxModel, ProviderCapabilities};
use offtray_contracts::domain::{OutboxStatus, SyncPhase};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::{AccountId, ConversationId, Instant, MessageId};
use offtray_contracts::provider::{
    ChangeWait, ProviderAdapter, ProviderError, ProviderMessage, SyncBatch, SyncChange, SyncRequest,
};
use offtray_mail::retry::{RetryDecision, StopReason, next_retry_delay_with};
use offtray_mail::threading::{
    ThreadDecision, ThreadLookup, ThreadingInput, ThreadingOptions, assign_conversation,
    native_thread_key,
};
use offtray_storage::repos::Placement;
use offtray_storage::repos::messages::{RfcMatch, UpsertOptions};
use offtray_storage::repos::sync::{ReconcileState, SyncStatePatch};
use offtray_storage::{StorageError, Tx};

use crate::actions::{Expected, expectations};
use crate::events::Affected;
use crate::runtime::AccountRuntime;
use crate::shared::{Shared, random_unit, with_timeout};
use crate::time::after;

/// Messages removed per transaction at the end of a full reconciliation.
const REMOVE_CHUNK: u32 = 500;

/* ================================================================ worker */

enum Park {
    /// Sync now.
    Sync,
    /// The worker is stopping.
    Stop,
}

pub(crate) async fn sync_worker(shared: Arc<Shared>, rt: Arc<AccountRuntime>) {
    let mut attempt: u32 = 0;
    let mut reconcile_mailboxes = true;
    let mut push_supported = true;
    loop {
        if rt.cancel.is_cancelled() {
            break;
        }
        if rt.is_paused() {
            shared
                .update_sync_state(&rt.id, phase_patch(SyncPhase::Paused))
                .await;
            rt.mark_disconnected().await;
            if matches!(wait_for_wake(&rt).await, Park::Stop) {
                break;
            }
            reconcile_mailboxes = true;
            continue;
        }
        shared
            .update_sync_state(
                &rt.id,
                SyncStatePatch {
                    last_attempt_at: Some(Some(shared.now())),
                    ..SyncStatePatch::default()
                },
            )
            .await;
        let result = run_cycle(&shared, &rt, reconcile_mailboxes).await;
        let adapter = match result {
            Ok(adapter) => {
                attempt = 0;
                reconcile_mailboxes = false;
                // Caught up: provider drafts are compared with local ones.
                crate::drafts_sync::request_reconcile(&rt);
                shared
                    .update_sync_state(
                        &rt.id,
                        SyncStatePatch {
                            phase: Some(SyncPhase::Idle),
                            last_success_at: Some(Some(shared.now())),
                            next_retry_at: Some(None),
                            error_category: Some(None),
                            error_message: Some(None),
                            ..SyncStatePatch::default()
                        },
                    )
                    .await;
                adapter
            }
            Err(e) if e.is_cancelled() || rt.cancel.is_cancelled() => {
                if rt.cancel.is_cancelled() {
                    break;
                }
                continue;
            }
            Err(e) => {
                rt.mark_disconnected().await;
                reconcile_mailboxes = true;
                match handle_failure(&shared, &rt, &e, attempt).await {
                    Park::Stop => break,
                    Park::Sync => {
                        attempt = attempt.saturating_add(1);
                        continue;
                    }
                }
            }
        };
        // Caught up: park until the provider signals or someone asks.
        let parked = if push_supported {
            match wait_for_provider(&shared, &rt, &adapter).await {
                Ok(Some(p)) => p,
                Ok(None) => {
                    push_supported = false;
                    wait_poll(&shared, &rt).await
                }
                Err(e) if rt.cancel.is_cancelled() || e.is_cancelled() => {
                    if rt.cancel.is_cancelled() {
                        Park::Stop
                    } else {
                        Park::Sync
                    }
                }
                Err(e) => {
                    rt.mark_disconnected().await;
                    reconcile_mailboxes = true;
                    let p = handle_failure(&shared, &rt, &e, attempt).await;
                    attempt = attempt.saturating_add(1);
                    p
                }
            }
        } else {
            wait_poll(&shared, &rt).await
        };
        if matches!(parked, Park::Stop) {
            break;
        }
    }
    tracing::debug!(event = "sync_worker_stopped", account = %rt.alias);
}

fn phase_patch(phase: SyncPhase) -> SyncStatePatch {
    SyncStatePatch {
        phase: Some(phase),
        ..SyncStatePatch::default()
    }
}

async fn wait_for_wake(rt: &AccountRuntime) -> Park {
    tokio::select! {
        () = rt.cancel.cancelled() => Park::Stop,
        () = rt.wake_sync.notified() => Park::Sync,
    }
}

async fn wait_poll(shared: &Shared, rt: &AccountRuntime) -> Park {
    // Jitter of up to a tenth spreads accounts apart.
    let base = shared.options.poll_interval;
    let jitter = base.mul_f64(0.1 * random_unit());
    tokio::select! {
        () = rt.cancel.cancelled() => Park::Stop,
        () = rt.wake_sync.notified() => Park::Sync,
        () = shared.sleep(base + jitter) => Park::Sync,
    }
}

/// `Ok(None)`: the adapter cannot wait (no push).
async fn wait_for_provider(
    shared: &Shared,
    rt: &AccountRuntime,
    adapter: &Arc<dyn ProviderAdapter>,
) -> Result<Option<Park>, ProviderError> {
    let _ = shared;
    loop {
        let token = rt.cancel.child_token();
        let waiting = adapter.wait_for_changes(&token);
        let mut waiting = std::pin::pin!(waiting);
        let outcome = tokio::select! {
            r = &mut waiting => Some(r),
            () = rt.wake_sync.notified() => None,
        };
        let Some(r) = outcome else {
            // Cancel the wait cleanly and let the adapter finish it.
            token.cancel();
            let _ = waiting.await;
            return Ok(Some(Park::Sync));
        };
        match r {
            Ok(ChangeWait::Changed) => return Ok(Some(Park::Sync)),
            Ok(ChangeWait::Quiet) => {}
            Ok(ChangeWait::Unsupported) => return Ok(None),
            Err(e) if e.is_cancelled() && rt.cancel.is_cancelled() => {
                return Ok(Some(Park::Stop));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Records the failure, then waits as the category demands.
async fn handle_failure(
    shared: &Shared,
    rt: &AccountRuntime,
    e: &ProviderError,
    attempt: u32,
) -> Park {
    let message = crate::error::redact(&e.message);
    tracing::info!(
        event = "sync_failed",
        account = %rt.alias,
        category = e.category.as_str(),
        attempt
    );
    if e.category == ErrorCategory::InvalidCursor {
        // Full reconciliation from a null cursor; app-local data is kept.
        let a = rt.id.clone();
        let r = shared
            .store
            .transaction(move |tx| tx.sync().set_cursor(&a, None))
            .await;
        if r.is_err() {
            return wait_backoff(
                shared,
                rt,
                std::time::Duration::from_secs(30),
                e,
                SyncPhase::Backoff,
                &message,
            )
            .await;
        }
        if attempt == 0 {
            return Park::Sync;
        }
    }
    let mut rng = random_unit;
    let decision = next_retry_delay_with(
        attempt,
        e.category,
        e.retry_after,
        &mut rng,
        &shared.options.retry_policy,
    );
    match decision {
        RetryDecision::Retry { delay } | RetryDecision::Reconcile { delay } => {
            wait_backoff(shared, rt, delay, e, SyncPhase::Backoff, &message).await
        }
        RetryDecision::Stop {
            reason: StopReason::AttemptsExhausted,
        } => {
            // A long outage: keep trying, slowly, and say so (`error`).
            let delay = shared.options.retry_policy.cap.saturating_mul(3);
            wait_backoff(shared, rt, delay, e, SyncPhase::Error, &message).await
        }
        RetryDecision::Stop { .. } => {
            let phase = if e.category == ErrorCategory::Auth {
                SyncPhase::AuthRequired
            } else {
                SyncPhase::Error
            };
            shared
                .update_sync_state(
                    &rt.id,
                    SyncStatePatch {
                        phase: Some(phase),
                        next_retry_at: Some(None),
                        error_category: Some(Some(e.category)),
                        error_message: Some(Some(message)),
                        ..SyncStatePatch::default()
                    },
                )
                .await;
            // Parked until credentials change, the owner retries or resumes.
            let p = wait_for_wake(rt).await;
            rt.rebuild.store(true, Ordering::SeqCst);
            p
        }
    }
}

async fn wait_backoff(
    shared: &Shared,
    rt: &AccountRuntime,
    delay: std::time::Duration,
    e: &ProviderError,
    phase: SyncPhase,
    message: &str,
) -> Park {
    let at = after(shared.now(), delay);
    shared
        .update_sync_state(
            &rt.id,
            SyncStatePatch {
                phase: Some(phase),
                next_retry_at: Some(Some(at)),
                error_category: Some(Some(e.category)),
                error_message: Some(Some(message.to_owned())),
                ..SyncStatePatch::default()
            },
        )
        .await;
    tokio::select! {
        () = rt.cancel.cancelled() => Park::Stop,
        () = rt.wake_sync.notified() => Park::Sync,
        () = shared.sleep_until(at) => Park::Sync,
    }
}

/* ================================================================= cycle */

/// One sync: connect, optionally reconcile mailboxes, pull until caught up.
async fn run_cycle(
    shared: &Arc<Shared>,
    rt: &Arc<AccountRuntime>,
    reconcile_mailboxes: bool,
) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
    let adapter = rt.adapter(shared, &rt.cancel).await?;
    let caps = adapter.capabilities();
    if reconcile_mailboxes {
        reconcile_structure(shared, rt, &adapter, &caps).await?;
    }
    let mut phase: Option<SyncPhase> = None;
    loop {
        let a = rt.id.clone();
        let (cursor, mut state) = shared
            .store
            .read(move |rx| {
                Ok::<_, StorageError>((rx.sync().cursor(&a)?, rx.sync().reconcile_state(&a)?))
            })
            .await
            .map_err(storage_to_provider)?;
        if cursor.is_none() && !state.reconciling {
            state = start_pass(shared, rt, state).await?;
        }
        let pass_active = state.reconciling;
        let wanted = if pass_active {
            SyncPhase::Initial
        } else {
            SyncPhase::Incremental
        };
        if phase != Some(wanted) {
            phase = Some(wanted);
            shared.update_sync_state(&rt.id, phase_patch(wanted)).await;
        }
        let request = SyncRequest {
            cursor,
            since: state.window_since,
            batch_size: shared.options.sync_batch_size.clamp(1, 10_000),
        };
        let guard = rt.provider_lock.lock().await;
        let started = std::time::Instant::now();
        let batch = with_timeout(shared, &rt.cancel, |t| {
            let adapter = Arc::clone(&adapter);
            async move { adapter.sync(request, &t).await }
        })
        .await?;
        let more = batch.more;
        let n = batch.changes.len();
        let outcome = commit_batch(shared, rt, &caps, state, batch).await?;
        drop(guard);
        tracing::debug!(
            event = "sync_batch",
            account = %rt.alias,
            changes = n,
            more,
            ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        );
        publish_outcome(shared, rt, &outcome);
        if !more {
            if pass_active {
                if finish_pass(shared, rt, state).await? {
                    // A backfill pass starts from a null cursor.
                    continue;
                }
                phase = None;
                continue;
            }
            return Ok(adapter);
        }
    }
}

#[allow(clippy::needless_pass_by_value)] // used as `map_err(storage_to_provider)`
fn storage_to_provider(e: StorageError) -> ProviderError {
    if matches!(e, StorageError::Closed) {
        return ProviderError::cancelled();
    }
    ProviderError::transient("The local store failed.").with_diagnostic(e.code())
}

/// Mailboxes and identities from the provider; removes mailboxes the
/// provider no longer reports; records capabilities.
async fn reconcile_structure(
    shared: &Shared,
    rt: &AccountRuntime,
    adapter: &Arc<dyn ProviderAdapter>,
    caps: &ProviderCapabilities,
) -> Result<(), ProviderError> {
    let mailboxes = with_timeout(shared, &rt.cancel, |t| {
        let a = Arc::clone(adapter);
        async move { a.list_mailboxes(&t).await }
    })
    .await?;
    let identities = with_timeout(shared, &rt.cancel, |t| {
        let a = Arc::clone(adapter);
        async move { a.list_identities(&t).await }
    })
    .await?;
    let account = rt.id.clone();
    let caps = caps.clone();
    let _guard = rt.provider_lock.lock().await;
    let changed = shared
        .store
        .transaction(move |tx| {
            let before: Vec<String> = tx
                .mailboxes()
                .list(Some(&account))?
                .into_iter()
                .filter_map(|m| {
                    tx.mailboxes()
                        .key_of(&m.id, Some(&account))
                        .ok()
                        .flatten()
                        .map(|(_, k)| k)
                })
                .collect();
            let keep: HashSet<&str> = mailboxes.iter().map(|m| m.key.as_str()).collect();
            let mut changed = false;
            for key in before.iter().filter(|k| !keep.contains(k.as_str())) {
                changed |= tx.mailboxes().remove(&account, key)?;
            }
            for m in &mailboxes {
                tx.mailboxes().upsert(&account, m)?;
            }
            tx.accounts().set_identities(&account, &identities)?;
            tx.accounts().update(
                &account,
                offtray_storage::repos::accounts::AccountPatch {
                    capabilities: Some(caps),
                    ..Default::default()
                },
            )?;
            Ok::<_, StorageError>(changed || before.len() != mailboxes.len())
        })
        .await
        .map_err(storage_to_provider)?;
    shared
        .events
        .changed(ChangeScope::Mailboxes, Some(&rt.id), &Affected::all());
    if changed {
        shared
            .events
            .changed(ChangeScope::Conversations, Some(&rt.id), &Affected::all());
        shared.invalidate_counts();
    }
    shared
        .events
        .changed(ChangeScope::Accounts, Some(&rt.id), &Affected::all());
    Ok(())
}

/// Starts a full pass from a null cursor: a fresh account (initial window),
/// a reconciliation after `invalid_cursor` (same window as before), or the
/// history backfill.
async fn start_pass(
    shared: &Shared,
    rt: &AccountRuntime,
    state: ReconcileState,
) -> Result<ReconcileState, ProviderError> {
    let window_since = if state.generation == 0 {
        shared
            .options
            .initial_sync_window
            .map(|w| shared.now().checked_sub(w).unwrap_or(Instant::MIN))
    } else {
        state.window_since
    };
    let next = ReconcileState {
        generation: state.generation + 1,
        reconciling: true,
        window_since,
        backfill: state.backfill,
    };
    let a = rt.id.clone();
    shared
        .store
        .transaction(move |tx| {
            tx.sync().set_reconcile_state(&a, &next)?;
            tx.sync().update(
                &a,
                &SyncStatePatch {
                    progress: Some(None),
                    ..SyncStatePatch::default()
                },
            )
        })
        .await
        .map_err(storage_to_provider)?;
    tracing::info!(
        event = "sync_pass_started",
        account = %rt.alias,
        generation = next.generation,
        windowed = window_since.is_some(),
        backfill = next.backfill
    );
    Ok(next)
}

/// Ends a full pass: removes mail the provider no longer has (inside the
/// pass's window), records coverage. Returns true when a backfill pass
/// starts next.
async fn finish_pass(
    shared: &Shared,
    rt: &AccountRuntime,
    state: ReconcileState,
) -> Result<bool, ProviderError> {
    let mut removed = 0u64;
    loop {
        let a = rt.id.clone();
        let n = shared
            .store
            .transaction(move |tx| {
                tx.messages()
                    .remove_unseen(&a, state.generation, state.window_since, REMOVE_CHUNK)
            })
            .await
            .map_err(storage_to_provider)?;
        removed += n;
        if n < u64::from(REMOVE_CHUNK) {
            break;
        }
    }
    let backfill_next = state.window_since.is_some() && shared.options.backfill_history;
    let next = ReconcileState {
        generation: state.generation,
        reconciling: backfill_next,
        window_since: if backfill_next {
            None
        } else {
            state.window_since
        },
        backfill: backfill_next,
    };
    let next = if backfill_next {
        ReconcileState {
            generation: state.generation + 1,
            ..next
        }
    } else {
        next
    };
    let a = rt.id.clone();
    let complete = next.window_since.is_none() && !backfill_next;
    shared
        .store
        .transaction(move |tx| {
            tx.sync().set_reconcile_state(&a, &next)?;
            if backfill_next {
                tx.sync().set_cursor(&a, None)?;
            }
            tx.sync().update(
                &a,
                &SyncStatePatch {
                    progress: Some(None),
                    coverage_complete: Some(complete),
                    ..SyncStatePatch::default()
                },
            )
        })
        .await
        .map_err(storage_to_provider)?;
    tracing::info!(
        event = "sync_pass_finished",
        account = %rt.alias,
        removed,
        backfill_next
    );
    if removed > 0 {
        shared
            .events
            .changed(ChangeScope::Conversations, Some(&rt.id), &Affected::all());
        shared.invalidate_counts();
    }
    shared.publish_sync_state(&rt.id).await;
    Ok(backfill_next)
}

/* ================================================================= batch */

/// What a committed batch did.
#[derive(Debug, Default)]
pub(crate) struct BatchOutcome {
    pub affected: Affected,
    pub mailboxes_changed: bool,
    pub new_inbox_unread: u64,
    pub created: u64,
    /// New mail was filed into an app-only folder by a rule (ADR 0025).
    pub folders_changed: bool,
    pub snoozes_cancelled: bool,
    pub resolved_sends: Vec<offtray_contracts::domain::OutboxItem>,
}

#[derive(Debug, Clone)]
struct BatchContext {
    account: AccountId,
    model: MailboxModel,
    native_threads: bool,
    /// Generation of the running full pass.
    pass: Option<u64>,
}

async fn commit_batch(
    shared: &Shared,
    rt: &AccountRuntime,
    caps: &ProviderCapabilities,
    state: ReconcileState,
    batch: SyncBatch,
) -> Result<BatchOutcome, ProviderError> {
    let ctx = BatchContext {
        account: rt.id.clone(),
        model: caps.mailbox_model,
        native_threads: caps.native_threads,
        pass: state.reconciling.then_some(state.generation),
    };
    let SyncBatch {
        changes,
        cursor,
        progress,
        ..
    } = batch;
    let account = rt.id.clone();
    shared
        .store
        .commit_sync_batch(account, cursor, progress, move |tx| {
            apply_batch(tx, &ctx, changes)
        })
        .await
        .map_err(storage_to_provider)
}

fn publish_outcome(shared: &Shared, rt: &AccountRuntime, outcome: &BatchOutcome) {
    if outcome.mailboxes_changed {
        shared
            .events
            .changed(ChangeScope::Mailboxes, Some(&rt.id), &Affected::all());
    }
    if !outcome.affected.is_empty() {
        shared
            .events
            .changed(ChangeScope::Conversations, Some(&rt.id), &outcome.affected);
        shared.invalidate_counts();
    }
    if outcome.folders_changed {
        shared
            .events
            .changed(ChangeScope::Folders, None, &Affected::all());
    }
    shared.events.new_mail(&rt.id, outcome.new_inbox_unread);
    if outcome.snoozes_cancelled {
        shared.wake_snoozes.notify_one();
    }
    for item in &outcome.resolved_sends {
        shared.events.outbox(item.clone());
    }
    if !outcome.resolved_sends.is_empty() {
        shared
            .events
            .changed(ChangeScope::Outbox, Some(&rt.id), &Affected::all());
        shared
            .events
            .changed(ChangeScope::Drafts, Some(&rt.id), &Affected::all());
    }
    if outcome.created > 0 {
        shared.wake_prefetch.notify_one();
    }
}

/// The key a change is about, for "removal wins" within a batch.
fn message_key(c: &SyncChange) -> Option<&str> {
    match c {
        SyncChange::MessageUpsert { message } => Some(message.key.as_str()),
        SyncChange::MessageFlags { key, .. }
        | SyncChange::MessageMailboxes { key, .. }
        | SyncChange::MessageRemove { key } => Some(key.as_str()),
        _ => None,
    }
}

/// Applies one batch inside its transaction. Robust against duplicated and
/// reordered delivery: mailbox upserts go first (a message never refers to
/// a mailbox announced later in its own batch), a key removed anywhere in
/// the batch is not resurrected by an upsert or flag change of the same
/// batch (provider keys are never reused), and every other change is
/// idempotent.
fn apply_batch(
    tx: &Tx<'_>,
    ctx: &BatchContext,
    changes: Vec<SyncChange>,
) -> Result<BatchOutcome, StorageError> {
    let mut out = BatchOutcome {
        affected: Affected::new(),
        ..BatchOutcome::default()
    };
    if changes.is_empty() {
        return Ok(out);
    }
    let account = &ctx.account;
    let pending = tx.mutations().list_pending(account)?;
    let expected = expectations(&pending);
    let unknown_sends: Vec<_> = tx
        .outbox()
        .list(Some(account), false)?
        .into_iter()
        .filter(|j| j.item.status == OutboxStatus::Unknown && j.rfc_message_id.is_some())
        .collect();
    let removed: HashSet<String> = changes
        .iter()
        .filter_map(|c| match c {
            SyncChange::MessageRemove { key } => Some(key.clone()),
            _ => None,
        })
        .collect();
    let (mailbox_upserts, rest): (Vec<SyncChange>, Vec<SyncChange>) = changes
        .into_iter()
        .partition(|c| matches!(c, SyncChange::MailboxUpsert { .. }));
    for c in &mailbox_upserts {
        tx.sync().apply(account, c)?;
        out.mailboxes_changed = true;
    }
    let mut cx = Apply {
        tx,
        ctx,
        expected: &expected,
        unknown_sends: &unknown_sends,
        resolved: HashSet::new(),
        out,
    };
    for change in rest {
        let superseded = matches!(
            change,
            SyncChange::MessageUpsert { .. }
                | SyncChange::MessageFlags { .. }
                | SyncChange::MessageMailboxes { .. }
        ) && message_key(&change).is_some_and(|k| removed.contains(k));
        if superseded {
            continue;
        }
        cx.apply(change)?;
    }
    Ok(cx.out)
}

struct Apply<'a, 't> {
    tx: &'a Tx<'t>,
    ctx: &'a BatchContext,
    expected: &'a HashMap<MessageId, Expected>,
    unknown_sends: &'a [offtray_storage::repos::queues::SendJob],
    resolved: HashSet<String>,
    out: BatchOutcome,
}

impl Apply<'_, '_> {
    fn account(&self) -> &AccountId {
        &self.ctx.account
    }

    fn touch(&mut self, conversation: &ConversationId) {
        self.out.affected.add(conversation);
    }

    fn apply(&mut self, change: SyncChange) -> Result<(), StorageError> {
        match change {
            SyncChange::MessageUpsert { message } => self.upsert(*message),
            SyncChange::MessageFlags { key, mut flags } => {
                let Some(state) = self.state_by_key(&key)? else {
                    return Ok(());
                };
                if let Some(exp) = self.expected.get(&state.id) {
                    exp.overlay_flags(&mut flags);
                }
                self.tx.messages().set_flags(self.account(), &key, flags)?;
                self.touch(&state.conversation_id);
                Ok(())
            }
            SyncChange::MessageMailboxes { key, add, remove } => {
                let Some(state) = self.state_by_key(&key)? else {
                    return Ok(());
                };
                let protected = self
                    .expected
                    .get(&state.id)
                    .is_some_and(|e| e.mailbox_keys.is_some());
                if !protected {
                    self.tx
                        .messages()
                        .apply_mailbox_delta(self.account(), &key, &add, &remove)?;
                    self.touch(&state.conversation_id);
                }
                Ok(())
            }
            SyncChange::MessageRemove { key } => {
                if let Some(state) = self.state_by_key(&key)? {
                    self.tx.messages().remove(self.account(), &key)?;
                    self.touch(&state.conversation_id);
                }
                Ok(())
            }
            SyncChange::MailboxUpsert { .. } => {
                self.tx.sync().apply(self.account(), &change)?;
                self.out.mailboxes_changed = true;
                Ok(())
            }
            SyncChange::MailboxRemove { .. } | SyncChange::MailboxReset { .. } => {
                self.tx.sync().apply(self.account(), &change)?;
                self.out.mailboxes_changed = true;
                self.out.affected = Affected::all();
                Ok(())
            }
        }
    }

    fn state_by_key(
        &self,
        key: &str,
    ) -> Result<Option<offtray_storage::repos::messages::LocalMessageState>, StorageError> {
        match self.tx.messages().id_by_key(self.account(), key)? {
            Some(id) => self.tx.messages().local_state(&id, Some(self.account())),
            None => Ok(None),
        }
    }

    fn upsert(&mut self, mut msg: ProviderMessage) -> Result<(), StorageError> {
        let account = self.ctx.account.clone();
        let existing = self.tx.messages().id_by_key(&account, &msg.key)?;
        if let Some(id) = &existing
            && let Some(exp) = self.expected.get(id)
        {
            // Stale-state protection: while our mutation is pending, sync data
            // still showing the old state does not undo the optimistic state.
            exp.overlay_flags(&mut msg.flags);
            if let Some(keys) = &exp.mailbox_keys {
                msg.mailbox_keys.clone_from(keys);
            }
        }
        msg.thread_key = if self.ctx.native_threads {
            msg.thread_key
                .as_deref()
                .and_then(|t| native_thread_key(&account, t))
        } else {
            None
        };
        let rfc_id = msg.headers.message_id.clone();
        let mut options = UpsertOptions::default();
        if existing.is_none() {
            // Detected once, when the message is first stored (ADR 0025).
            options.topic = offtray_mail::folders::classify_topic(&msg.headers);
        }
        let mut copy_of: Option<MessageId> = None;
        if existing.is_none() && msg.thread_key.is_none() {
            let (conversation, copy) = self.assign(&mut msg)?;
            options.conversation_id = Some(conversation);
            copy_of = copy;
        }
        let res = self.tx.messages().upsert(&account, &msg, &options)?;
        if let Some(generation) = self.ctx.pass {
            self.tx
                .messages()
                .mark_seen(&account, &msg.key, generation)?;
        }
        if let Some(primary) = &copy_of {
            self.tx
                .messages()
                .set_copy_of(&res.message_id, Some(primary))?;
        }
        self.touch(&res.conversation_id);
        if res.created {
            self.out.created += 1;
            // Routing runs in this batch's transaction: a routed
            // conversation never shows in the Inbox first.
            if self
                .tx
                .folders()
                .route_new_message(&res.message_id)?
                .is_some()
            {
                self.out.folders_changed = true;
            }
            self.after_create(
                &res.message_id,
                &res.conversation_id,
                &msg,
                rfc_id.as_deref(),
            )?;
        }
        Ok(())
    }

    /// Conversation of a new message without a native thread key. Folder
    /// copies of an already stored message join its conversation; otherwise
    /// header threading decides, with a Message-ID reused by a different
    /// message treated as a collision (neither looked up nor indexed).
    fn assign(
        &mut self,
        msg: &mut ProviderMessage,
    ) -> Result<(ConversationId, Option<MessageId>), StorageError> {
        let account = self.ctx.account.clone();
        let matches: Vec<RfcMatch> = match msg.headers.message_id.as_deref() {
            Some(id) if !id.is_empty() => self.tx.messages().by_rfc_message_id(&account, id)?,
            _ => Vec::new(),
        };
        if self.ctx.model == MailboxModel::Folders
            && let Some(m) = matches.iter().find(|m| is_same_message(m, msg))
        {
            let primary = m.copy_of.clone().unwrap_or_else(|| m.id.clone());
            return Ok((m.conversation_id.clone(), Some(primary)));
        }
        let collision = !matches.is_empty();
        if collision {
            // Keep a reused Message-ID out of the threading index.
            msg.headers.message_id = None;
        }
        let input = ThreadingInput {
            account_id: &account,
            message_id: if collision {
                None
            } else {
                msg.headers.message_id.as_deref()
            },
            in_reply_to: msg.headers.in_reply_to.as_deref(),
            references: &msg.headers.references,
            message_id_collision: collision,
        };
        let lookup = StoreLookup { tx: self.tx };
        let result = assign_conversation(&input, &lookup, ThreadingOptions::default())?;
        let conversation = match result.decision {
            ThreadDecision::Create { .. } => self.tx.conversations().create(&account, None)?,
            ThreadDecision::Join {
                conversation_id, ..
            } => conversation_id,
            ThreadDecision::Merge {
                conversation_id,
                merge,
                ..
            } => {
                self.tx
                    .conversations()
                    .merge(&account, &conversation_id, &merge)?;
                self.out.affected = Affected::all();
                conversation_id
            }
        };
        Ok((conversation, None))
    }

    fn after_create(
        &mut self,
        id: &MessageId,
        conversation: &ConversationId,
        msg: &ProviderMessage,
        rfc_id: Option<&str>,
    ) -> Result<(), StorageError> {
        let account = self.ctx.account.clone();
        let snoozed = self.tx.snoozes().active(conversation)?.is_some();
        let resolvable = rfc_id.is_some_and(|r| {
            self.unknown_sends
                .iter()
                .any(|j| j.rfc_message_id.as_deref() == Some(r) && !self.resolved.contains(r))
        });
        let interesting = snoozed || resolvable || self.ctx.pass.is_none();
        if !interesting {
            return Ok(());
        }
        let Some(state) = self.tx.messages().local_state(id, Some(&account))? else {
            return Ok(());
        };
        if state.placement == Placement::Inbox {
            if snoozed {
                // New mail on a snoozed conversation ends the snooze.
                self.tx.snoozes().cancel(conversation, Some(&account))?;
                self.out.snoozes_cancelled = true;
            }
            // Mail in a folder that skips the Inbox does not notify.
            if self.ctx.pass.is_none()
                && !msg.flags.seen
                && state.copy_of.is_none()
                && !self.tx.folders().skips_inbox(conversation)?
            {
                self.out.new_inbox_unread += 1;
            }
        }
        if resolvable
            && state.placement == Placement::Sent
            && let Some(rfc) = rfc_id
        {
            for job in self
                .unknown_sends
                .iter()
                .filter(|j| j.rfc_message_id.as_deref() == Some(rfc))
            {
                let resolved = crate::outbox::resolve_unknown_as_sent(self.tx, job)?;
                if let Some(item) = resolved {
                    self.out.resolved_sends.push(item);
                }
            }
            self.resolved.insert(rfc.to_owned());
        }
        Ok(())
    }
}

/// Two rows are copies of one message (same message in two folders) when
/// Message-ID, Date, From and Subject all agree. A Message-ID alone never
/// decides identity.
fn is_same_message(stored: &RfcMatch, incoming: &ProviderMessage) -> bool {
    let from = incoming
        .headers
        .from
        .first()
        .map(|a| a.address.to_lowercase());
    stored.from_address == from
        && stored.sent_at == incoming.headers.date
        && stored.subject == incoming.headers.subject
}

/// Header-threading lookup over the open transaction (account-scoped).
struct StoreLookup<'a, 't> {
    tx: &'a Tx<'t>,
}

impl ThreadLookup for StoreLookup<'_, '_> {
    type Error = StorageError;

    fn find_conversations_by_message_ids(
        &self,
        account: &AccountId,
        ids: &[String],
    ) -> Result<Vec<ConversationId>, StorageError> {
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        self.tx.conversations().find_by_message_ids(account, &refs)
    }
}
