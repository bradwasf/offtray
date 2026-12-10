//! Triage actions through the durable mutation outbox.
//!
//! `perform_action` expands the request into a precise message set per
//! action (see the README), records the idempotent operation, applies the
//! expected result locally (optimistic state), and enqueues one provider
//! mutation per account. A per-account worker applies queued mutations in
//! order through `adapter.mutate`, records per-item outcomes (re-keying
//! folder moves), retries by category, and on final failure rolls the local
//! state of the failed messages back. While a mutation is pending, sync data
//! that still shows the old state does not undo the expected state
//! ([`expectations`]); once it is applied the provider is authoritative.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use offtray_contracts::api::{
    ActionFailure, ActionRequest, ActionResult, ActionStatus, ActionType,
};
use offtray_contracts::capabilities::{MailboxModel, ProviderCapabilities};
use offtray_contracts::domain::{MailboxKind, MailboxRole, Priority};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::{
    AccountId, ConversationId, FolderId, Instant, MailboxId, MessageId, OperationId,
};
use offtray_contracts::provider::{
    MutableFlag, MutationItemStatus, ProviderError, ProviderMessageFlags, ProviderMutation,
};
use offtray_contracts::{ApiErrorCode, Validate};
use offtray_mail::retry::{RetryDecision, StopReason, next_retry_delay_with};
use offtray_storage::repos::Placement;
use offtray_storage::repos::folders::Membership;
use offtray_storage::repos::messages::{LocalFlags, LocalMessageState};
use offtray_storage::repos::queues::{MutationStatus, NewMutation, PendingMutation};
use offtray_storage::{StorageError, Tx};
use serde::{Deserialize, Serialize};

use crate::api::EngineError;
use crate::error::{self, Result};
use crate::events::Affected;
use crate::runtime::AccountRuntime;
use crate::shared::{Shared, random_unit, with_timeout};
use crate::time::after;

/* ================================================================ payload */

/// Flags and membership of one message: what an action expects, or what was
/// there before. `None` fields are not touched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Expected {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starred: Option<bool>,
    /// Provider keys of the mailboxes, sorted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox_keys: Option<Vec<String>>,
}

impl Expected {
    pub(crate) fn overlay_flags(&self, flags: &mut ProviderMessageFlags) {
        if let Some(u) = self.unread {
            flags.seen = !u;
        }
        if let Some(s) = self.starred {
            flags.flagged = s;
        }
    }

    fn merge(&mut self, later: &Self) {
        if later.unread.is_some() {
            self.unread = later.unread;
        }
        if later.starred.is_some() {
            self.starred = later.starred;
        }
        if later.mailbox_keys.is_some() {
            self.mailbox_keys.clone_from(&later.mailbox_keys);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Target {
    pub message_id: MessageId,
    pub conversation_id: ConversationId,
    pub before: Expected,
    pub expected: Expected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum StepOp {
    SetFlags {
        add: Vec<MutableFlag>,
        remove: Vec<MutableFlag>,
    },
    Archive,
    RestoreToInbox,
    Trash,
    Spam,
    Move {
        to: String,
    },
    AddMailbox {
        mailbox: String,
    },
    RemoveMailbox {
        mailbox: String,
    },
}

impl StepOp {
    fn to_mutation(&self, keys: Vec<String>) -> ProviderMutation {
        match self {
            Self::SetFlags { add, remove } => ProviderMutation::SetFlags {
                keys,
                add: add.clone(),
                remove: remove.clone(),
            },
            Self::Archive => ProviderMutation::Archive { keys },
            Self::RestoreToInbox => ProviderMutation::RestoreToInbox { keys },
            Self::Trash => ProviderMutation::Trash { keys },
            Self::Spam => ProviderMutation::Spam { keys },
            Self::Move { to } => ProviderMutation::Move {
                keys,
                to_mailbox_key: to.clone(),
            },
            Self::AddMailbox { mailbox } => ProviderMutation::AddMailbox {
                keys,
                mailbox_key: mailbox.clone(),
            },
            Self::RemoveMailbox { mailbox } => ProviderMutation::RemoveMailbox {
                keys,
                mailbox_key: mailbox.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Step {
    pub op: StepOp,
    pub messages: Vec<MessageId>,
}

/// The payload of one pending mutation (one account).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Payload {
    pub v: u32,
    pub steps: Vec<Step>,
    pub targets: Vec<Target>,
}

/// Expected state per message from the account's pending mutations, the
/// latest mutation winning per field.
pub(crate) fn expectations(pending: &[PendingMutation]) -> HashMap<MessageId, Expected> {
    let mut out: HashMap<MessageId, Expected> = HashMap::new();
    for m in pending {
        let Ok(p) = serde_json::from_value::<Payload>(m.payload.clone()) else {
            continue;
        };
        for t in &p.targets {
            out.entry(t.message_id.clone())
                .or_default()
                .merge(&t.expected);
        }
    }
    out
}

/* ========================================================== operation record */

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SnoozeRecord {
    wake_at: Instant,
    timezone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AppUndo {
    Pinned {
        conversation: ConversationId,
        pinned: bool,
    },
    Priority {
        conversation: ConversationId,
        priority: Priority,
    },
    Snooze {
        conversation: ConversationId,
        previous: Option<SnoozeRecord>,
    },
    /// App-only folder membership (ADR 0025): `None` means no row at all.
    Folder {
        conversation: ConversationId,
        previous: Option<FolderState>,
    },
}

/// A conversation's stored folder state, as an undo records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum FolderState {
    Folder { folder: FolderId },
    OptedOut,
}

impl FolderState {
    fn from_membership(m: Membership) -> Self {
        match m {
            Membership::Folder(folder) => Self::Folder { folder },
            Membership::OptedOut => Self::OptedOut,
        }
    }

    fn to_membership(&self) -> Membership {
        match self {
            Self::Folder { folder } => Membership::Folder(folder.clone()),
            Self::OptedOut => Membership::OptedOut,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AccountUndo {
    account: AccountId,
    payload: Payload,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct UndoPlan {
    app: Vec<AppUndo>,
    provider: Vec<AccountUndo>,
}

/// What `operations` stores for an action: the result returned to replays
/// and the inverse used by `undo_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredOperation {
    result: ActionResult,
    #[serde(default)]
    undo: Option<UndoPlan>,
    #[serde(default)]
    accounts: Vec<AccountId>,
}

/* ============================================================ perform_action */

/// What a committed action touched, for notifications.
struct Committed {
    stored: StoredOperation,
    replayed: bool,
    snoozes_changed: bool,
    /// App-only folder membership changed (folder counts move).
    folders_changed: bool,
}

pub(crate) async fn perform_action(
    shared: &Arc<Shared>,
    request: ActionRequest,
) -> Result<ActionResult> {
    request.validate().map_err(|e| error::validation(&e))?;
    check_arguments(&request, shared.now())?;
    let fingerprint = fingerprint(&request);
    let kind = format!("action:{}", action_name(request.action));
    let prefs = shared.preferences().await?;
    let tz = prefs.timezone;
    let op = request.operation_id.clone();
    let files = request.action == ActionType::SetFolder;
    let committed: Committed = shared
        .store
        .transaction(move |tx| {
            let mut snoozes_changed = false;
            let (stored, replayed) =
                tx.operations()
                    .run_once(&op, &kind, Some(&fingerprint), |tx| {
                        plan_and_apply(tx, &request, &tz, &mut snoozes_changed)
                    })?;
            Ok::<_, EngineError>(Committed {
                folders_changed: files && stored.result.undoable,
                stored,
                replayed,
                snoozes_changed,
            })
        })
        .await?;
    if !committed.replayed {
        notify_after_commit(shared, &committed);
    }
    Ok(committed.stored.result)
}

fn notify_after_commit(shared: &Shared, committed: &Committed) {
    let stored = &committed.stored;
    let snoozes_changed = committed.snoozes_changed;
    if committed.folders_changed {
        shared
            .events
            .changed(ChangeScope::Folders, None, &Affected::all());
    }
    let mut affected = Affected::new();
    for c in &stored.result.affected_conversation_ids {
        affected.add(c);
    }
    for a in &stored.accounts {
        shared
            .events
            .changed(ChangeScope::Conversations, Some(a), &affected);
        if let Some(rt) = shared.runtime(a) {
            rt.wake_mutations.notify_one();
        }
    }
    shared.invalidate_counts();
    if snoozes_changed {
        shared.wake_snoozes.notify_one();
    }
}

fn check_arguments(request: &ActionRequest, now: Instant) -> Result<()> {
    match request.action {
        ActionType::Move | ActionType::AddLabel | ActionType::RemoveLabel
            if request.mailbox_id.is_none() =>
        {
            Err(error::invalid("This action needs a mailboxId."))
        }
        ActionType::SetPriority if request.priority.is_none() => {
            Err(error::invalid("This action needs a priority."))
        }
        ActionType::SetFolder if request.folder_id.is_none() => Err(error::invalid(
            "This action needs a folderId (a folder id or null).",
        )),
        ActionType::Snooze => {
            let Some(until) = request.snooze_until else {
                return Err(error::invalid("Snoozing needs snoozeUntil."));
            };
            offtray_mail::time::validate_custom_time(
                until,
                now,
                offtray_mail::time::CustomTimeLimits::default(),
            )
            .map(|_| ())
            .map_err(|e| error::invalid(format!("snoozeUntil: {e}.")))
        }
        _ => Ok(()),
    }
}

fn action_name(action: ActionType) -> String {
    serde_json::to_value(action)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Identifies the request behind an operation id (everything but the id).
fn fingerprint(request: &ActionRequest) -> String {
    let mut conversations: Vec<&str> = request
        .conversation_ids
        .iter()
        .map(ConversationId::as_str)
        .collect();
    conversations.sort_unstable();
    let mut messages: Vec<&str> = request.message_ids.iter().map(MessageId::as_str).collect();
    messages.sort_unstable();
    let mut canonical = serde_json::json!({
        "type": request.action,
        "conversations": conversations,
        "messages": messages,
        "mailbox": request.mailbox_id,
        "snoozeUntil": request.snooze_until,
        "priority": request.priority,
    });
    // Only `set_folder` carries a folder: other fingerprints stay as they were.
    if let (Some(folder), Some(map)) = (&request.folder_id, canonical.as_object_mut()) {
        map.insert("folder".to_owned(), serde_json::json!(folder));
    }
    let digest = offtray_security::tokens::sha384(canonical.to_string().as_bytes());
    offtray_security::tokens::b64url(&digest)
}

/// Targets of one account.
#[derive(Debug, Default)]
struct AccountTargets {
    conversations: BTreeSet<ConversationId>,
    /// Explicit message targets (message-level actions).
    messages: BTreeSet<MessageId>,
}

/// Provider keys of the system mailboxes of one account.
#[derive(Debug, Default)]
struct Roles {
    inbox: Option<String>,
    archive: Option<String>,
    trash: Option<String>,
    junk: Option<String>,
}

fn role_key(tx: &Tx<'_>, account: &AccountId, role: MailboxRole) -> Result<Option<String>> {
    let Some(m) = tx.mailboxes().by_role(account, role)? else {
        return Ok(None);
    };
    Ok(tx.mailboxes().key_of(&m.id, Some(account))?.map(|(_, k)| k))
}

fn roles(tx: &Tx<'_>, account: &AccountId) -> Result<Roles> {
    Ok(Roles {
        inbox: role_key(tx, account, MailboxRole::Inbox)?,
        archive: role_key(tx, account, MailboxRole::Archive)?,
        trash: role_key(tx, account, MailboxRole::Trash)?,
        junk: role_key(tx, account, MailboxRole::Junk)?,
    })
}

const fn is_provider_action(action: ActionType) -> bool {
    !matches!(
        action,
        ActionType::Pin
            | ActionType::Unpin
            | ActionType::Snooze
            | ActionType::Unsnooze
            | ActionType::SetPriority
            | ActionType::SetFolder
    )
}

#[allow(clippy::too_many_lines)] // one pass over the accounts; splitting obscures the order
fn plan_and_apply(
    tx: &Tx<'_>,
    request: &ActionRequest,
    timezone: &str,
    snoozes_changed: &mut bool,
) -> Result<StoredOperation> {
    let mut by_account: BTreeMap<AccountId, AccountTargets> = BTreeMap::new();
    for c in &request.conversation_ids {
        let account = tx
            .conversations()
            .require_in_scope(c, None)
            .map_err(|_| error::not_found("Conversation"))?;
        by_account
            .entry(account)
            .or_default()
            .conversations
            .insert(c.clone());
    }
    for m in &request.message_ids {
        let state = tx
            .messages()
            .local_state(m, None)?
            .ok_or_else(|| error::not_found("Message"))?;
        let t = by_account.entry(state.account_id.clone()).or_default();
        t.messages.insert(m.clone());
    }
    let target_mailbox = match &request.mailbox_id {
        Some(id) => Some(resolve_mailbox(tx, id, &by_account)?),
        None => None,
    };
    if request.action == ActionType::SetFolder
        && let Some(Some(folder)) = &request.folder_id
        && !tx.folders().exists(folder)?
    {
        return Err(error::not_found("Folder"));
    }
    let mut undo = UndoPlan::default();
    let mut affected: BTreeSet<ConversationId> = BTreeSet::new();
    let mut queued = false;
    let action = request.action;
    // Capabilities first: a missing one refuses the whole request, nothing changes.
    let mut records = BTreeMap::new();
    for account in by_account.keys() {
        let record = tx
            .accounts()
            .get(account)?
            .ok_or_else(|| error::not_found("Account"))?;
        check_capability(action, &record.capabilities, target_mailbox.as_ref())?;
        records.insert(account.clone(), record);
    }
    for (account, targets) in &by_account {
        let record = &records[account];
        if is_provider_action(action) {
            let roles = roles(tx, account)?;
            let candidates = candidates(tx, account, targets)?;
            let plan = plan_provider(
                action,
                record.capabilities.mailbox_model,
                &roles,
                target_mailbox.as_ref().map(|m| m.key.as_str()),
                &candidates,
            )?;
            // Manual moves out of the inbox end a snooze.
            if matches!(
                action,
                ActionType::Done | ActionType::Trash | ActionType::Spam | ActionType::Move
            ) {
                for c in &targets.conversations {
                    if let Some(s) = tx.snoozes().active(c)? {
                        tx.snoozes().cancel(c, Some(account))?;
                        *snoozes_changed = true;
                        affected.insert(c.clone());
                        undo.app.push(AppUndo::Snooze {
                            conversation: c.clone(),
                            previous: Some(SnoozeRecord {
                                wake_at: s.wake_at,
                                timezone: s.timezone,
                            }),
                        });
                    }
                }
            }
            if plan.targets.is_empty() {
                continue;
            }
            apply_expected(tx, account, &plan.targets, |t| &t.expected)?;
            for t in &plan.targets {
                affected.insert(t.conversation_id.clone());
            }
            let inverse = inverse_payload(record.capabilities.mailbox_model, &plan);
            let conversation_ids: Vec<ConversationId> = plan
                .targets
                .iter()
                .map(|t| t.conversation_id.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            tx.mutations().enqueue(&NewMutation {
                operation_id: request.operation_id.clone(),
                account_id: account.clone(),
                kind: action_name(action),
                payload: serde_json::to_value(&plan).map_err(|_| error::internal("payload"))?,
                undo: None,
                conversation_ids,
                not_before: None,
            })?;
            queued = true;
            undo.provider.push(AccountUndo {
                account: account.clone(),
                payload: inverse,
            });
        } else {
            let conversations = app_conversations(tx, account, targets)?;
            for c in conversations {
                apply_app(tx, account, &c, request, timezone, &mut undo)?;
                if matches!(action, ActionType::Snooze | ActionType::Unsnooze) {
                    *snoozes_changed = true;
                }
                affected.insert(c);
            }
        }
    }
    let changed = !affected.is_empty();
    Ok(StoredOperation {
        result: ActionResult {
            operation_id: request.operation_id.clone(),
            status: if queued {
                ActionStatus::Queued
            } else {
                ActionStatus::Applied
            },
            affected_conversation_ids: affected.into_iter().collect(),
            undoable: changed,
            failures: Vec::new(),
        },
        undo: changed.then_some(undo),
        accounts: by_account.keys().cloned().collect(),
    })
}

#[derive(Debug)]
struct TargetMailbox {
    key: String,
    kind: MailboxKind,
}

fn resolve_mailbox(
    tx: &Tx<'_>,
    id: &MailboxId,
    by_account: &BTreeMap<AccountId, AccountTargets>,
) -> Result<TargetMailbox> {
    let mailbox = tx
        .mailboxes()
        .get(id, None)?
        .ok_or_else(|| error::not_found("Mailbox"))?;
    let (_, key) = tx
        .mailboxes()
        .key_of(id, None)?
        .ok_or_else(|| error::not_found("Mailbox"))?;
    if by_account.keys().any(|a| *a != mailbox.account_id) {
        return Err(error::invalid(
            "The mailbox belongs to another account than the targets.",
        ));
    }
    if !mailbox.selectable || matches!(mailbox.role, Some(MailboxRole::Sent | MailboxRole::Drafts))
    {
        return Err(error::invalid(
            "Messages cannot be moved into this mailbox.",
        ));
    }
    Ok(TargetMailbox {
        key,
        kind: mailbox.kind,
    })
}

/// A missing capability is `unsupported`, never a destructive substitute.
fn check_capability(
    action: ActionType,
    caps: &ProviderCapabilities,
    target: Option<&TargetMailbox>,
) -> Result<()> {
    let ok = match action {
        ActionType::Done => caps.archive,
        ActionType::Trash => caps.trash,
        ActionType::Spam | ActionType::NotSpam => caps.spam,
        ActionType::Star | ActionType::Unstar => caps.star,
        ActionType::Move => caps.r#move,
        ActionType::AddLabel | ActionType::RemoveLabel => {
            caps.mailbox_model == MailboxModel::Labels
                && target.is_none_or(|t| t.kind == MailboxKind::Label)
        }
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(error::unsupported(
            "This account does not support that action.",
        ))
    }
}

/// Every message of the targeted conversations, plus explicitly targeted
/// messages. With explicit messages only, just those.
fn candidates(
    tx: &Tx<'_>,
    account: &AccountId,
    targets: &AccountTargets,
) -> Result<Vec<(bool, LocalMessageState)>> {
    let mut out: Vec<(bool, LocalMessageState)> = Vec::new();
    let mut seen = BTreeSet::new();
    for c in &targets.conversations {
        for s in tx.messages().states_of_conversation(c, Some(account))? {
            if seen.insert(s.id.clone()) {
                out.push((false, s));
            }
        }
    }
    for m in &targets.messages {
        if let Some(s) = tx.messages().local_state(m, Some(account))?
            && seen.insert(s.id.clone())
        {
            out.push((true, s));
        } else if let Some(entry) = out.iter_mut().find(|(_, s)| s.id == *m) {
            entry.0 = true;
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ProviderPlan {
    steps: Vec<Step>,
    targets: Vec<Target>,
}

impl Serialize for ProviderPlan {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        Payload {
            v: 1,
            steps: self.steps.clone(),
            targets: self.targets.clone(),
        }
        .serialize(s)
    }
}

fn sorted(mut keys: Vec<String>) -> Vec<String> {
    keys.sort();
    keys.dedup();
    keys
}

/// Mirrors the provider semantics of each operation on local membership.
fn expected_keys(
    model: MailboxModel,
    op: &StepOp,
    before: &[String],
    roles: &Roles,
) -> Option<Vec<String>> {
    let mut set: BTreeSet<String> = before.iter().cloned().collect();
    let remove = |set: &mut BTreeSet<String>, k: &Option<String>| {
        if let Some(k) = k {
            set.remove(k);
        }
    };
    let add = |set: &mut BTreeSet<String>, k: &Option<String>| {
        if let Some(k) = k {
            set.insert(k.clone());
        }
    };
    match model {
        MailboxModel::Labels => match op {
            StepOp::SetFlags { .. } => return None,
            StepOp::Archive => remove(&mut set, &roles.inbox),
            StepOp::RestoreToInbox => {
                add(&mut set, &roles.inbox);
                remove(&mut set, &roles.trash);
                remove(&mut set, &roles.junk);
            }
            StepOp::Trash => {
                add(&mut set, &roles.trash);
                remove(&mut set, &roles.inbox);
                remove(&mut set, &roles.junk);
            }
            StepOp::Spam => {
                add(&mut set, &roles.junk);
                remove(&mut set, &roles.inbox);
                remove(&mut set, &roles.trash);
            }
            StepOp::Move { to } => {
                if Some(to) == roles.inbox.as_ref() {
                    add(&mut set, &roles.inbox);
                    remove(&mut set, &roles.trash);
                    remove(&mut set, &roles.junk);
                } else {
                    for k in [&roles.inbox, &roles.trash, &roles.junk] {
                        if k.as_ref() != Some(to) {
                            remove(&mut set, k);
                        }
                    }
                    set.insert(to.clone());
                }
            }
            StepOp::AddMailbox { mailbox } => {
                set.insert(mailbox.clone());
            }
            StepOp::RemoveMailbox { mailbox } => {
                set.remove(mailbox);
            }
        },
        MailboxModel::Folders => {
            let to = match op {
                StepOp::SetFlags { .. }
                | StepOp::AddMailbox { .. }
                | StepOp::RemoveMailbox { .. } => {
                    return None;
                }
                StepOp::Archive => roles.archive.clone(),
                StepOp::RestoreToInbox => roles.inbox.clone(),
                StepOp::Trash => roles.trash.clone(),
                StepOp::Spam => roles.junk.clone(),
                StepOp::Move { to } => Some(to.clone()),
            };
            return to.map(|k| vec![k]);
        }
    }
    Some(set.into_iter().collect())
}

/// The latest message that is not the owner's own sent mail or a draft
/// (falls back to the latest message).
fn latest_received(candidates: &[(bool, LocalMessageState)]) -> Option<&LocalMessageState> {
    candidates
        .iter()
        .map(|(_, s)| s)
        .filter(|s| !matches!(s.placement, Placement::Sent | Placement::Drafts) && !s.is_draft)
        .max_by_key(|s| s.received_at)
        .or_else(|| {
            candidates
                .iter()
                .map(|(_, s)| s)
                .max_by_key(|s| s.received_at)
        })
}

/// The precise message set of each provider action (documented in the README).
#[allow(clippy::too_many_lines)] // one arm per action, each a line or two
fn plan_provider(
    action: ActionType,
    model: MailboxModel,
    roles: &Roles,
    target_mailbox: Option<&str>,
    candidates: &[(bool, LocalMessageState)],
) -> Result<ProviderPlan> {
    let explicit = candidates.iter().any(|(e, _)| *e);
    let pick = |f: &dyn Fn(&LocalMessageState) -> bool| -> Vec<&LocalMessageState> {
        candidates
            .iter()
            .filter(|(e, _)| !explicit || *e)
            .map(|(_, s)| s)
            .filter(|s| f(s))
            .collect()
    };
    let flags = |add: Vec<MutableFlag>, remove: Vec<MutableFlag>| StepOp::SetFlags { add, remove };
    let (op, chosen): (StepOp, Vec<&LocalMessageState>) = match action {
        ActionType::Done => (StepOp::Archive, pick(&|s| s.placement == Placement::Inbox)),
        ActionType::Restore => (
            StepOp::RestoreToInbox,
            pick(&|s| {
                matches!(
                    s.placement,
                    Placement::Archive | Placement::Trash | Placement::Junk
                )
            }),
        ),
        ActionType::MarkRead => (flags(vec![MutableFlag::Seen], vec![]), pick(&|s| s.unread)),
        ActionType::MarkUnread => {
            let chosen = if explicit {
                pick(&|s| !s.unread)
            } else {
                latest_received(candidates)
                    .filter(|s| !s.unread)
                    .into_iter()
                    .collect()
            };
            (flags(vec![], vec![MutableFlag::Seen]), chosen)
        }
        ActionType::Star => {
            let chosen = if explicit {
                pick(&|s| !s.starred)
            } else if candidates.iter().any(|(_, s)| s.starred) {
                Vec::new()
            } else {
                latest_received(candidates).into_iter().collect()
            };
            (flags(vec![MutableFlag::Flagged], vec![]), chosen)
        }
        ActionType::Unstar => (
            flags(vec![], vec![MutableFlag::Flagged]),
            pick(&|s| s.starred),
        ),
        ActionType::Trash => (StepOp::Trash, pick(&|s| s.placement != Placement::Trash)),
        ActionType::Spam => (
            StepOp::Spam,
            pick(&|s| {
                !matches!(
                    s.placement,
                    Placement::Junk | Placement::Sent | Placement::Drafts
                )
            }),
        ),
        ActionType::NotSpam => (
            StepOp::RestoreToInbox,
            pick(&|s| s.placement == Placement::Junk),
        ),
        ActionType::Move => {
            let to = target_mailbox
                .ok_or_else(|| error::invalid("This action needs a mailboxId."))?
                .to_owned();
            let chosen = pick(&|s| {
                !s.mailbox_keys.contains(&to)
                    && !matches!(s.placement, Placement::Sent | Placement::Drafts)
            });
            (StepOp::Move { to }, chosen)
        }
        ActionType::AddLabel => {
            let k = target_mailbox
                .ok_or_else(|| error::invalid("This action needs a mailboxId."))?
                .to_owned();
            let chosen = pick(&|s| !s.mailbox_keys.contains(&k));
            (StepOp::AddMailbox { mailbox: k }, chosen)
        }
        ActionType::RemoveLabel => {
            let k = target_mailbox
                .ok_or_else(|| error::invalid("This action needs a mailboxId."))?
                .to_owned();
            let chosen = pick(&|s| s.mailbox_keys.contains(&k));
            (StepOp::RemoveMailbox { mailbox: k }, chosen)
        }
        ActionType::Pin
        | ActionType::Unpin
        | ActionType::Snooze
        | ActionType::Unsnooze
        | ActionType::SetPriority
        | ActionType::SetFolder => return Ok(ProviderPlan::default()),
    };
    if chosen.is_empty() {
        return Ok(ProviderPlan::default());
    }
    let mut targets = Vec::with_capacity(chosen.len());
    for s in &chosen {
        let (before, expected) = match &op {
            StepOp::SetFlags { add, remove } => {
                let mut before = Expected::default();
                let mut expected = Expected::default();
                for f in add.iter().chain(remove) {
                    let on = add.contains(f);
                    match f {
                        MutableFlag::Seen => {
                            before.unread = Some(s.unread);
                            expected.unread = Some(!on);
                        }
                        MutableFlag::Flagged => {
                            before.starred = Some(s.starred);
                            expected.starred = Some(on);
                        }
                    }
                }
                (before, expected)
            }
            other => {
                let keys = expected_keys(model, other, &s.mailbox_keys, roles);
                (
                    Expected {
                        mailbox_keys: keys.as_ref().map(|_| s.mailbox_keys.clone()),
                        ..Expected::default()
                    },
                    Expected {
                        mailbox_keys: keys.map(sorted),
                        ..Expected::default()
                    },
                )
            }
        };
        targets.push(Target {
            message_id: s.id.clone(),
            conversation_id: s.conversation_id.clone(),
            before,
            expected,
        });
    }
    Ok(ProviderPlan {
        steps: vec![Step {
            op,
            messages: chosen.iter().map(|s| s.id.clone()).collect(),
        }],
        targets,
    })
}

/// Flags to add and to remove.
type FlagChange = (Vec<MutableFlag>, Vec<MutableFlag>);

/// The inverse of a provider plan: restore what each target had before.
fn inverse_payload(model: MailboxModel, plan: &ProviderPlan) -> Payload {
    let targets: Vec<Target> = plan
        .targets
        .iter()
        .map(|t| Target {
            message_id: t.message_id.clone(),
            conversation_id: t.conversation_id.clone(),
            before: t.expected.clone(),
            expected: t.before.clone(),
        })
        .collect();
    let mut steps: Vec<Step> = Vec::new();
    // Flags: back to what they were.
    let mut flag_groups: Vec<(FlagChange, Vec<MessageId>)> = Vec::new();
    // Membership: labels are re-added/removed; folder copies move back.
    let mut adds: BTreeMap<String, Vec<MessageId>> = BTreeMap::new();
    let mut removes: BTreeMap<String, Vec<MessageId>> = BTreeMap::new();
    let mut moves: BTreeMap<String, Vec<MessageId>> = BTreeMap::new();
    for t in &plan.targets {
        let mut add = Vec::new();
        let mut remove = Vec::new();
        if let (Some(b), Some(e)) = (t.before.unread, t.expected.unread)
            && b != e
        {
            if b {
                remove.push(MutableFlag::Seen);
            } else {
                add.push(MutableFlag::Seen);
            }
        }
        if let (Some(b), Some(e)) = (t.before.starred, t.expected.starred)
            && b != e
        {
            if b {
                add.push(MutableFlag::Flagged);
            } else {
                remove.push(MutableFlag::Flagged);
            }
        }
        if !add.is_empty() || !remove.is_empty() {
            let key = (add, remove);
            match flag_groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, ids)) => ids.push(t.message_id.clone()),
                None => flag_groups.push((key, vec![t.message_id.clone()])),
            }
        }
        if let (Some(b), Some(e)) = (&t.before.mailbox_keys, &t.expected.mailbox_keys)
            && b != e
        {
            match model {
                MailboxModel::Labels => {
                    for k in b.iter().filter(|k| !e.contains(k)) {
                        adds.entry(k.clone())
                            .or_default()
                            .push(t.message_id.clone());
                    }
                    for k in e.iter().filter(|k| !b.contains(k)) {
                        removes
                            .entry(k.clone())
                            .or_default()
                            .push(t.message_id.clone());
                    }
                }
                MailboxModel::Folders => {
                    if let Some(k) = b.first() {
                        moves
                            .entry(k.clone())
                            .or_default()
                            .push(t.message_id.clone());
                    }
                }
            }
        }
    }
    for ((add, remove), messages) in flag_groups {
        steps.push(Step {
            op: StepOp::SetFlags { add, remove },
            messages,
        });
    }
    for (to, messages) in moves {
        steps.push(Step {
            op: StepOp::Move { to },
            messages,
        });
    }
    for (mailbox, messages) in adds {
        steps.push(Step {
            op: StepOp::AddMailbox { mailbox },
            messages,
        });
    }
    for (mailbox, messages) in removes {
        steps.push(Step {
            op: StepOp::RemoveMailbox { mailbox },
            messages,
        });
    }
    Payload {
        v: 1,
        steps,
        targets,
    }
}

/// Writes `pick(target)` (expected or before state) to the local messages.
fn apply_expected(
    tx: &Tx<'_>,
    account: &AccountId,
    targets: &[Target],
    pick: impl Fn(&Target) -> &Expected,
) -> std::result::Result<(), StorageError> {
    for t in targets {
        let e = pick(t);
        let Some(state) = tx.messages().local_state(&t.message_id, Some(account))? else {
            continue;
        };
        if e.unread.is_some() || e.starred.is_some() {
            tx.messages().set_local_flags(
                &t.message_id,
                LocalFlags {
                    unread: e.unread,
                    starred: e.starred,
                },
                Some(account),
            )?;
        }
        if let Some(keys) = &e.mailbox_keys
            && *keys != state.mailbox_keys
        {
            tx.messages().rekey(
                account,
                &state.provider_key,
                &state.provider_key,
                Some(keys),
            )?;
        }
    }
    Ok(())
}

/// Restores `before` for fields that still hold what this mutation expected
/// (a later change by someone else is left alone).
fn rollback(
    tx: &Tx<'_>,
    account: &AccountId,
    targets: &[&Target],
) -> std::result::Result<(), StorageError> {
    for t in targets {
        let Some(state) = tx.messages().local_state(&t.message_id, Some(account))? else {
            continue;
        };
        let unread = match (t.before.unread, t.expected.unread) {
            (Some(b), Some(e)) if state.unread == e => Some(b),
            _ => None,
        };
        let starred = match (t.before.starred, t.expected.starred) {
            (Some(b), Some(e)) if state.starred == e => Some(b),
            _ => None,
        };
        if unread.is_some() || starred.is_some() {
            tx.messages().set_local_flags(
                &t.message_id,
                LocalFlags { unread, starred },
                Some(account),
            )?;
        }
        if let (Some(b), Some(e)) = (&t.before.mailbox_keys, &t.expected.mailbox_keys)
            && state.mailbox_keys == *e
            && b != e
        {
            tx.messages()
                .rekey(account, &state.provider_key, &state.provider_key, Some(b))?;
        }
    }
    Ok(())
}

/* ------------------------------------------------------------ app-only */

fn app_conversations(
    tx: &Tx<'_>,
    account: &AccountId,
    targets: &AccountTargets,
) -> Result<BTreeSet<ConversationId>> {
    let mut out = targets.conversations.clone();
    for m in &targets.messages {
        if let Some(s) = tx.messages().local_state(m, Some(account))? {
            out.insert(s.conversation_id);
        }
    }
    Ok(out)
}

fn apply_app(
    tx: &Tx<'_>,
    account: &AccountId,
    conversation: &ConversationId,
    request: &ActionRequest,
    timezone: &str,
    undo: &mut UndoPlan,
) -> Result<()> {
    let summary = tx.conversations().get(conversation, Some(account))?;
    let scope = Some(account);
    match request.action {
        ActionType::Pin | ActionType::Unpin => {
            undo.app.push(AppUndo::Pinned {
                conversation: conversation.clone(),
                pinned: summary.as_ref().is_some_and(|s| s.pinned),
            });
            tx.conversations().set_pinned(
                conversation,
                request.action == ActionType::Pin,
                scope,
            )?;
        }
        ActionType::SetPriority => {
            undo.app.push(AppUndo::Priority {
                conversation: conversation.clone(),
                priority: summary.as_ref().map_or(Priority::Normal, |s| s.priority),
            });
            tx.conversations().set_priority(
                conversation,
                request.priority.unwrap_or(Priority::Normal),
                scope,
            )?;
        }
        ActionType::SetFolder => {
            let target = request
                .folder_id
                .as_ref()
                .ok_or_else(|| error::invalid("This action needs a folderId."))?
                .as_ref();
            undo.app.push(AppUndo::Folder {
                conversation: conversation.clone(),
                previous: tx
                    .folders()
                    .membership(conversation)?
                    .map(FolderState::from_membership),
            });
            // Filing replaces an opt-out; taking out records one.
            tx.folders().set_folder(conversation, target, scope)?;
        }
        ActionType::Snooze | ActionType::Unsnooze => {
            let previous = tx.snoozes().active(conversation)?.map(|s| SnoozeRecord {
                wake_at: s.wake_at,
                timezone: s.timezone,
            });
            undo.app.push(AppUndo::Snooze {
                conversation: conversation.clone(),
                previous,
            });
            if request.action == ActionType::Snooze {
                let until = request
                    .snooze_until
                    .ok_or_else(|| error::invalid("Snoozing needs snoozeUntil."))?;
                let tz = if offtray_mail::time::is_valid_time_zone(timezone) {
                    timezone
                } else {
                    "UTC"
                };
                tx.snoozes().snooze(conversation, until, tz, scope)?;
            } else {
                tx.snoozes().cancel(conversation, scope)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn apply_app_undo(tx: &Tx<'_>, item: &AppUndo) -> Result<()> {
    match item {
        AppUndo::Pinned {
            conversation,
            pinned,
        } => {
            if tx.conversations().account_of(conversation)?.is_some() {
                tx.conversations().set_pinned(conversation, *pinned, None)?;
            }
        }
        AppUndo::Priority {
            conversation,
            priority,
        } => {
            if tx.conversations().account_of(conversation)?.is_some() {
                tx.conversations()
                    .set_priority(conversation, *priority, None)?;
            }
        }
        AppUndo::Folder {
            conversation,
            previous,
        } => {
            let previous = previous.as_ref().map(FolderState::to_membership);
            tx.folders()
                .restore_membership(conversation, previous.as_ref())?;
        }
        AppUndo::Snooze {
            conversation,
            previous,
        } => {
            if tx.conversations().account_of(conversation)?.is_none() {
                return Ok(());
            }
            match previous {
                Some(p) => {
                    tx.snoozes()
                        .snooze(conversation, p.wake_at, &p.timezone, None)?;
                }
                None => {
                    tx.snoozes().cancel(conversation, None)?;
                }
            }
        }
    }
    Ok(())
}

/* ================================================================== undo */

/// Deterministic id of the undo of `op` (an undo is idempotent too).
pub(crate) fn undo_operation_id(op: &OperationId) -> Result<OperationId> {
    let digest = offtray_security::tokens::sha384(op.as_str().as_bytes());
    let enc = offtray_security::tokens::b64url(&digest);
    OperationId::new(format!("undo_{}", &enc[..40.min(enc.len())]))
        .map_err(|_| error::internal("undo id"))
}

pub(crate) async fn undo_action(shared: &Arc<Shared>, op: &OperationId) -> Result<ActionResult> {
    let undo_op = undo_operation_id(op)?;
    let original = op.clone();
    let committed: Committed = shared
        .store
        .transaction(move |tx| {
            let mut snoozes_changed = false;
            let mut folders_changed = false;
            let (stored, replayed) =
                tx.operations()
                    .run_once(&undo_op, "undo", Some(original.as_str()), |tx| {
                        plan_undo(
                            tx,
                            &original,
                            &undo_op,
                            &mut snoozes_changed,
                            &mut folders_changed,
                        )
                    })?;
            Ok::<_, EngineError>(Committed {
                stored,
                replayed,
                snoozes_changed,
                folders_changed,
            })
        })
        .await?;
    if !committed.replayed {
        notify_after_commit(shared, &committed);
    }
    Ok(committed.stored.result)
}

/// The conversation an app-only undo touches; flags which side tables moved.
fn undo_target<'a>(
    item: &'a AppUndo,
    snoozes_changed: &mut bool,
    folders_changed: &mut bool,
) -> &'a ConversationId {
    match item {
        AppUndo::Pinned { conversation, .. } | AppUndo::Priority { conversation, .. } => {
            conversation
        }
        AppUndo::Snooze { conversation, .. } => {
            *snoozes_changed = true;
            conversation
        }
        AppUndo::Folder { conversation, .. } => {
            *folders_changed = true;
            conversation
        }
    }
}

fn plan_undo(
    tx: &Tx<'_>,
    original: &OperationId,
    undo_op: &OperationId,
    snoozes_changed: &mut bool,
    folders_changed: &mut bool,
) -> Result<StoredOperation> {
    let (kind, value) = tx
        .operations()
        .get(original)?
        .ok_or_else(|| error::not_found("Operation"))?;
    if !kind.starts_with("action:") {
        return Err(EngineError::new(
            ApiErrorCode::PreconditionFailed,
            "This operation cannot be undone.",
        ));
    }
    let stored: StoredOperation = serde_json::from_value(value)
        .map_err(|_| error::internal("The stored operation is unreadable."))?;
    let plan = match (&stored.undo, stored.result.undoable) {
        (Some(p), true) => p.clone(),
        _ => {
            return Err(EngineError::new(
                ApiErrorCode::PreconditionFailed,
                "This action cannot be undone.",
            ));
        }
    };
    let mut affected: BTreeSet<ConversationId> = BTreeSet::new();
    for item in &plan.app {
        apply_app_undo(tx, item)?;
        affected.insert(undo_target(item, snoozes_changed, folders_changed).clone());
    }
    let originals = tx.mutations().by_operation(original)?;
    let mut queued = false;
    for au in &plan.provider {
        if tx.accounts().get(&au.account)?.is_none() {
            continue;
        }
        let mine: Vec<&PendingMutation> = originals
            .iter()
            .filter(|m| m.account_id == au.account && !m.kind.ends_with(":items"))
            .collect();
        let mut discarded = 0;
        for m in &mine {
            if m.status == MutationStatus::Queued && tx.mutations().discard(&m.id)? {
                discarded += 1;
            }
        }
        let all_failed =
            !mine.is_empty() && mine.iter().all(|m| m.status == MutationStatus::Failed);
        for t in &au.payload.targets {
            affected.insert(t.conversation_id.clone());
        }
        if all_failed {
            // Already rolled back by the worker.
            continue;
        }
        // Restore the previous local state (the inverse's expectation).
        apply_expected(tx, &au.account, &au.payload.targets, |t| &t.expected)?;
        if discarded == mine.len() && discarded > 0 {
            // Cancelled before it reached the provider: nothing to send.
            continue;
        }
        if au.payload.steps.is_empty() {
            continue;
        }
        let conversation_ids: Vec<ConversationId> = au
            .payload
            .targets
            .iter()
            .map(|t| t.conversation_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        tx.mutations().enqueue(&NewMutation {
            operation_id: undo_op.clone(),
            account_id: au.account.clone(),
            kind: "undo".to_owned(),
            payload: serde_json::to_value(&au.payload).map_err(|_| error::internal("payload"))?,
            undo: None,
            conversation_ids,
            not_before: None,
        })?;
        queued = true;
    }
    Ok(StoredOperation {
        result: ActionResult {
            operation_id: undo_op.clone(),
            status: if queued {
                ActionStatus::Queued
            } else {
                ActionStatus::Applied
            },
            affected_conversation_ids: affected.into_iter().collect(),
            undoable: false,
            failures: Vec::new(),
        },
        undo: None,
        accounts: plan.provider.iter().map(|p| p.account.clone()).collect(),
    })
}

/* ======================================================= mutation worker */

/// How long a queued action keeps retrying through transient failures
/// before it is rolled back.
const MAX_OUTAGE_RETENTION: std::time::Duration = std::time::Duration::from_hours(72);

enum Next {
    Continue,
    /// Credentials need attention: wait for a wake-up.
    Blocked,
    Stop,
}

pub(crate) async fn mutation_worker(shared: Arc<Shared>, rt: Arc<AccountRuntime>) {
    let mut blocked = false;
    loop {
        if rt.cancel.is_cancelled() {
            break;
        }
        if rt.is_paused() || blocked {
            tokio::select! {
                () = rt.cancel.cancelled() => break,
                () = rt.wake_mutations.notified() => {}
            }
            blocked = false;
            continue;
        }
        let a = rt.id.clone();
        let claimed = shared
            .store
            .transaction(move |tx| tx.mutations().claim_next(&a))
            .await;
        match claimed {
            Ok(Some(m)) => match process(&shared, &rt, m).await {
                Next::Continue => {}
                Next::Blocked => blocked = true,
                Next::Stop => break,
            },
            Ok(None) => {
                let a = rt.id.clone();
                let next = shared
                    .store
                    .read(move |rx| rx.mutations().next_attempt_at(&a))
                    .await
                    .ok()
                    .flatten();
                let timer = async {
                    match next {
                        Some(at) => shared.sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = rt.cancel.cancelled() => break,
                    () = rt.wake_mutations.notified() => {}
                    () = timer => {}
                }
            }
            Err(StorageError::Closed) => break,
            Err(e) => {
                tracing::warn!(event = "mutation_claim_failed", account = %rt.alias, code = e.code());
                tokio::select! {
                    () = rt.cancel.cancelled() => break,
                    () = shared.sleep(std::time::Duration::from_secs(30)) => {}
                }
            }
        }
    }
}

/// A per-item failure.
#[derive(Debug, Clone)]
struct ItemFailure {
    message: MessageId,
    category: ErrorCategory,
    text: String,
}

#[allow(clippy::too_many_lines)] // the steps of one mutation, in order
async fn process(shared: &Arc<Shared>, rt: &Arc<AccountRuntime>, m: PendingMutation) -> Next {
    let Ok(payload) = serde_json::from_value::<Payload>(m.payload.clone()) else {
        let e = ProviderError::permanent("The queued action is unreadable.");
        return final_failure(shared, rt, &m, &[], &e).await;
    };
    let adapter = match rt.adapter(shared, &rt.cancel).await {
        Ok(a) => a,
        Err(e) => return handle_error(shared, rt, &m, &payload, &e).await,
    };
    let mut failures: Vec<ItemFailure> = Vec::new();
    let mut gone = false;
    let started = std::time::Instant::now();
    for step in &payload.steps {
        let ids: Vec<MessageId> = step
            .messages
            .iter()
            .filter(|id| !failures.iter().any(|f| f.message == **id))
            .cloned()
            .collect();
        let a = rt.id.clone();
        let keyed = shared
            .store
            .read(move |rx| {
                let mut out = Vec::new();
                for id in ids {
                    if let Some((_, key)) = rx.messages().key_of(&id, Some(&a))? {
                        out.push((id, key));
                    }
                }
                Ok::<_, StorageError>(out)
            })
            .await;
        let Ok(keyed) = keyed else {
            let e = ProviderError::transient("The local store failed.");
            return handle_error(shared, rt, &m, &payload, &e).await;
        };
        if keyed.is_empty() {
            continue;
        }
        let mutation = step
            .op
            .to_mutation(keyed.iter().map(|(_, k)| k.clone()).collect());
        let guard = rt.provider_lock.lock().await;
        let result = with_timeout(shared, &rt.cancel, |t| {
            let adapter = Arc::clone(&adapter);
            async move { adapter.mutate(&mutation, &t).await }
        })
        .await;
        let outcome = match result {
            Ok(o) => o,
            Err(e) => {
                drop(guard);
                return handle_error(shared, rt, &m, &payload, &e).await;
            }
        };
        let by_key: HashMap<String, MessageId> = keyed.into_iter().map(|(id, k)| (k, id)).collect();
        let account = rt.id.clone();
        let committed = shared
            .store
            .transaction(move |tx| {
                let mut fails = Vec::new();
                let mut gone = false;
                for item in outcome.items {
                    let Some(id) = by_key.get(&item.key) else {
                        continue;
                    };
                    match item.status {
                        MutationItemStatus::Applied | MutationItemStatus::Noop => {
                            if let Some(new_key) = item.new_key.as_deref() {
                                let keys = item.new_mailbox_key.clone().map(|k| vec![k]);
                                tx.messages().rekey(
                                    &account,
                                    &item.key,
                                    new_key,
                                    keys.as_deref(),
                                )?;
                            }
                        }
                        MutationItemStatus::NotFound => gone = true,
                        MutationItemStatus::Failed => {
                            let (category, text) = item.error.map_or(
                                (
                                    ErrorCategory::Permanent,
                                    "The provider refused it.".to_owned(),
                                ),
                                |e| (e.category, error::redact(&e.message)),
                            );
                            fails.push(ItemFailure {
                                message: id.clone(),
                                category,
                                text,
                            });
                        }
                    }
                }
                Ok::<_, StorageError>((fails, gone))
            })
            .await;
        drop(guard);
        let Ok((fails, g)) = committed else {
            let e = ProviderError::transient("The local store failed.");
            return handle_error(shared, rt, &m, &payload, &e).await;
        };
        failures.extend(fails);
        gone |= g;
    }
    tracing::debug!(
        event = "mutation_applied",
        account = %rt.alias,
        kind = %m.kind,
        failed_items = failures.len(),
        ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
    );
    finish(shared, rt, &m, &payload, failures).await;
    if gone {
        // The message vanished at the provider: the next sync reconciles.
        rt.wake_sync.notify_one();
    }
    Next::Continue
}

async fn finish(
    shared: &Arc<Shared>,
    rt: &AccountRuntime,
    m: &PendingMutation,
    payload: &Payload,
    failures: Vec<ItemFailure>,
) {
    let account = rt.id.clone();
    let id = m.id.clone();
    let op = m.operation_id.clone();
    let kind = m.kind.clone();
    let targets = payload.targets.clone();
    let mut affected = Affected::new();
    for t in &targets {
        affected.add(&t.conversation_id);
    }
    let r = shared
        .store
        .transaction(move |tx| {
            if failures.is_empty() {
                tx.mutations().complete(&id)?;
            } else {
                let failed: Vec<&Target> = targets
                    .iter()
                    .filter(|t| failures.iter().any(|f| f.message == t.message_id))
                    .collect();
                rollback(tx, &account, &failed)?;
                let first = &failures[0];
                if failed.len() == targets.len() {
                    tx.mutations()
                        .fail(&id, first.category, &first.text, None)?;
                } else {
                    tx.mutations().complete(&id)?;
                    let conversations: BTreeSet<ConversationId> =
                        failed.iter().map(|t| t.conversation_id.clone()).collect();
                    tx.mutations().record_failed(
                        &NewMutation {
                            operation_id: op.clone(),
                            account_id: account.clone(),
                            kind: format!("{kind}:items"),
                            payload: serde_json::json!({
                                "failed": failed.iter().map(|t| t.message_id.as_str()).collect::<Vec<_>>()
                            }),
                            undo: None,
                            conversation_ids: conversations.into_iter().collect(),
                            not_before: None,
                        },
                        first.category,
                        &first.text,
                    )?;
                }
            }
            update_operation(tx, &op)
        })
        .await;
    if let Err(e) = r {
        tracing::warn!(event = "mutation_finish_failed", account = %rt.alias, code = e.code());
    }
    shared
        .events
        .changed(ChangeScope::Conversations, Some(&rt.id), &affected);
    shared.invalidate_counts();
    shared.publish_sync_state(&rt.id).await;
}

async fn handle_error(
    shared: &Arc<Shared>,
    rt: &Arc<AccountRuntime>,
    m: &PendingMutation,
    payload: &Payload,
    e: &ProviderError,
) -> Next {
    let id = m.id.clone();
    if e.is_cancelled() || rt.cancel.is_cancelled() {
        let now = shared.now();
        let _ = shared
            .store
            .transaction(move |tx| tx.mutations().requeue(&id, now))
            .await;
        return Next::Stop;
    }
    rt.mark_disconnected().await;
    tracing::info!(
        event = "mutation_failed",
        account = %rt.alias,
        category = e.category.as_str(),
        attempts = m.attempts
    );
    if e.category == ErrorCategory::Auth {
        // Keep it queued until the credentials work again.
        let now = shared.now();
        let _ = shared
            .store
            .transaction(move |tx| tx.mutations().requeue(&id, now))
            .await;
        return Next::Blocked;
    }
    let mut rng = random_unit;
    let mut decision = next_retry_delay_with(
        m.attempts.saturating_sub(1),
        e.category,
        e.retry_after,
        &mut rng,
        &shared.options.retry_policy,
    );
    // A long outage must not lose the owner's actions: past the retry
    // budget, transient failures keep retrying slowly for a while.
    if let RetryDecision::Stop {
        reason: StopReason::AttemptsExhausted,
    } = decision
        && shared
            .now()
            .duration_since(m.created_at)
            .is_some_and(|age| age < MAX_OUTAGE_RETENTION)
    {
        decision = RetryDecision::Retry {
            delay: shared.options.retry_policy.cap.saturating_mul(3),
        };
    }
    match decision {
        RetryDecision::Retry { delay } => {
            let at = after(shared.now(), delay);
            let category = e.category;
            let text = error::redact(&e.message);
            let r = shared
                .store
                .transaction(move |tx| tx.mutations().fail(&id, category, &text, Some(at)))
                .await;
            if r.is_err() {
                return Next::Stop;
            }
            shared.publish_sync_state(&rt.id).await;
            Next::Continue
        }
        RetryDecision::Reconcile { .. } => {
            rt.wake_sync.notify_one();
            final_failure(shared, rt, m, &payload.targets, e).await
        }
        RetryDecision::Stop { .. } => final_failure(shared, rt, m, &payload.targets, e).await,
    }
}

/// The whole mutation failed for good: roll every target back.
async fn final_failure(
    shared: &Arc<Shared>,
    rt: &AccountRuntime,
    m: &PendingMutation,
    targets: &[Target],
    e: &ProviderError,
) -> Next {
    let account = rt.id.clone();
    let id = m.id.clone();
    let op = m.operation_id.clone();
    let targets = targets.to_vec();
    let category = e.category;
    let text = error::redact(&e.message);
    let mut affected = Affected::new();
    for t in &targets {
        affected.add(&t.conversation_id);
    }
    let r = shared
        .store
        .transaction(move |tx| {
            let refs: Vec<&Target> = targets.iter().collect();
            rollback(tx, &account, &refs)?;
            tx.mutations().fail(&id, category, &text, None)?;
            update_operation(tx, &op)
        })
        .await;
    if let Err(err) = r {
        tracing::warn!(event = "mutation_fail_record_failed", account = %rt.alias, code = err.code());
    }
    shared
        .events
        .changed(ChangeScope::Conversations, Some(&rt.id), &affected);
    shared.invalidate_counts();
    shared.publish_sync_state(&rt.id).await;
    Next::Continue
}

/// Brings the stored result of an operation up to date with its mutations.
fn update_operation(tx: &Tx<'_>, op: &OperationId) -> std::result::Result<(), StorageError> {
    let Some((_, value)) = tx.operations().get(op)? else {
        return Ok(());
    };
    let Ok(mut stored) = serde_json::from_value::<StoredOperation>(value) else {
        return Ok(());
    };
    let muts = tx.mutations().by_operation(op)?;
    let open = muts
        .iter()
        .any(|m| matches!(m.status, MutationStatus::Queued | MutationStatus::InFlight));
    let mut failures: Vec<ActionFailure> = Vec::new();
    let mut applied = 0usize;
    for m in &muts {
        match m.status {
            MutationStatus::Failed => {
                for c in &m.conversation_ids {
                    if failures.len() < 500 && !failures.iter().any(|f| f.id == c.as_str()) {
                        failures.push(ActionFailure {
                            id: c.as_str().to_owned(),
                            category: m.error_category.unwrap_or(ErrorCategory::Permanent),
                            message: m
                                .error_message
                                .clone()
                                .unwrap_or_else(|| "The action failed.".to_owned()),
                        });
                    }
                }
            }
            MutationStatus::Applied => applied += 1,
            MutationStatus::Queued | MutationStatus::InFlight => {}
        }
    }
    stored.result.status = if open {
        ActionStatus::Queued
    } else if failures.is_empty() {
        ActionStatus::Applied
    } else if applied > 0 {
        ActionStatus::PartiallyFailed
    } else {
        ActionStatus::Failed
    };
    stored.result.failures = failures;
    let json =
        serde_json::to_value(&stored).map_err(|_| StorageError::Validation("operation result"))?;
    tx.operations().update_result(op, &json)
}
