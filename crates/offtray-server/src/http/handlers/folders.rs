//! App-only folders and their routing rules (ADR 0025). Nothing here reaches
//! a provider: folders, rules and memberships live only in this server's
//! store. Every change emits `changed` with scope `folders`, and
//! `conversations` when conversations entered or left a folder.

use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_contracts::folders::{
    CreateFolderRequest, CreateFolderRuleRequest, CreateFolderRuleResult, FolderList, FolderPath,
    FolderRulePath, UpdateFolderRequest,
};
use offtray_contracts::ids::ConversationId;
use offtray_mail::folders::{RuleValueError, normalize_rule_value};
use offtray_storage::repos::folders::{FolderPatch, NewFolderRule};

use super::{HandlerResult, ok};
use crate::http::dispatch::Ctx;
use crate::http::error::ApiFailure;
use crate::http::{no_content, request};

/// Up to this many ids travel in a `changed` event; more means "refetch".
const MAX_EVENT_CONVERSATIONS: usize = 50;

/// Announces a folder change, plus the conversations it filed or released.
fn announce(ctx: &Ctx, conversations: Vec<ConversationId>) {
    ctx.state.counts.invalidate();
    let _ = ctx.state.server_events.send(ServerEvent::Changed {
        scope: ChangeScope::Folders,
        account_id: None,
        conversation_ids: None,
    });
    if !conversations.is_empty() {
        let ids = (conversations.len() <= MAX_EVENT_CONVERSATIONS).then_some(conversations);
        let _ = ctx.state.server_events.send(ServerEvent::Changed {
            scope: ChangeScope::Conversations,
            account_id: None,
            conversation_ids: ids,
        });
    }
}

/// A folder name the store will accept, trimmed (`validation_failed` at `name`).
fn folder_name(raw: &str) -> Result<String, ApiFailure> {
    let name = raw.trim();
    if name.chars().any(char::is_control) {
        return Err(ApiFailure::invalid(
            "name",
            "must not contain control characters",
        ));
    }
    Ok(name.to_owned())
}

const fn rule_value_message(e: RuleValueError) -> &'static str {
    match e {
        RuleValueError::Empty => "must not be empty",
        RuleValueError::TooLong => "is too long",
        RuleValueError::NotAnAddress => "must be an email address",
        RuleValueError::NotADomain => "must be a domain name without @",
        RuleValueError::NotATopic => "must be newsletter, notification or mailing_list",
    }
}

pub async fn list_folders(ctx: &Ctx) -> HandlerResult {
    let items = ctx.state.store.read(|rx| rx.folders().list()).await?;
    ok(&FolderList { items })
}

pub async fn create_folder(ctx: &Ctx) -> HandlerResult {
    let req: CreateFolderRequest = request::json(&ctx.body)?;
    let name = folder_name(req.name.as_str())?;
    let folder = ctx
        .state
        .store
        .transaction(move |tx| tx.folders().create(&name, req.color_index, req.skip_inbox))
        .await?;
    announce(ctx, Vec::new());
    ok(&folder)
}

pub async fn update_folder(ctx: &Ctx) -> HandlerResult {
    let target: FolderPath = request::path(&ctx.params)?;
    let req: UpdateFolderRequest = request::json(&ctx.body)?;
    let patch = FolderPatch {
        name: req
            .name
            .as_ref()
            .map(|n| folder_name(n.as_str()))
            .transpose()?,
        color_index: req.color_index,
        skip_inbox: req.skip_inbox,
        position: req.position,
    };
    let folder = ctx
        .state
        .store
        .transaction(move |tx| tx.folders().update(&target.folder_id, &patch))
        .await?;
    announce(ctx, Vec::new());
    ok(&folder)
}

pub async fn delete_folder(ctx: &Ctx) -> HandlerResult {
    let path: FolderPath = request::path(&ctx.params)?;
    let released = ctx
        .state
        .store
        .transaction(move |tx| tx.folders().delete(&path.folder_id))
        .await?;
    announce(ctx, released);
    Ok(no_content())
}

pub async fn create_folder_rule(ctx: &Ctx) -> HandlerResult {
    let path: FolderPath = request::path(&ctx.params)?;
    let req: CreateFolderRuleRequest = request::json(&ctx.body)?;
    let value = normalize_rule_value(req.kind, &req.value)
        .map_err(|e| ApiFailure::invalid("value", rule_value_message(e)))?;
    let rule = NewFolderRule {
        kind: req.kind,
        value,
        account_id: req.account_id,
        apply_to_existing: req.apply_to_existing,
    };
    let created = ctx
        .state
        .store
        .transaction(move |tx| tx.folders().create_rule(&path.folder_id, &rule))
        .await?;
    let filed = u64::try_from(created.filed.len()).unwrap_or(u64::MAX);
    announce(ctx, created.filed);
    ok(&CreateFolderRuleResult {
        rule: created.rule,
        filed_conversations: filed,
    })
}

pub async fn delete_folder_rule(ctx: &Ctx) -> HandlerResult {
    let path: FolderRulePath = request::path(&ctx.params)?;
    ctx.state
        .store
        .transaction(move |tx| tx.folders().delete_rule(&path.folder_id, &path.rule_id))
        .await?;
    announce(ctx, Vec::new());
    Ok(no_content())
}
