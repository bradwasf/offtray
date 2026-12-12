//! Accounts: creation through the provider factory (credentials only in the
//! secret store, nothing left behind on failure), re-authorisation in place
//! (new credentials for the same mailbox, local data kept), updates incl.
//! pause and resume, removal (local purge; provider mail is never touched).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use offtray_contracts::Validate;
use offtray_contracts::api::{
    AccountTestResult, CreateAccountRequest, ImapSmtpSettings, ProviderCatalog,
    ReauthorizeAccountRequest, UpdateAccountRequest,
};
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind,
};
use offtray_contracts::domain::{Account, SyncPhase};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::AccountId;
use offtray_contracts::provider::{
    CancellationToken, ProviderAccountSetup, ProviderFactory, ProviderSetupContext,
};
use offtray_storage::StorageError;
use offtray_storage::repos::accounts::{AccountPatch, AccountRecord, NewAccount};
use offtray_storage::repos::sync::SyncStatePatch;

use crate::error::{self, Result};
use crate::events::Affected;
use crate::runtime::{AccountRuntime, store_credentials};
use crate::shared::{Shared, account_alias, credentials_key, with_timeout};

/// Starts the workers of an account (no-op when the engine is not running).
pub(crate) fn start_runtime(shared: &Arc<Shared>, rt: &Arc<AccountRuntime>) {
    shared.insert_runtime(Arc::clone(rt));
    let sync = tokio::spawn(crate::sync::sync_worker(Arc::clone(shared), Arc::clone(rt)));
    let mutations = tokio::spawn(crate::actions::mutation_worker(
        Arc::clone(shared),
        Arc::clone(rt),
    ));
    let drafts = tokio::spawn(crate::drafts_sync::drafts_worker(
        Arc::clone(shared),
        Arc::clone(rt),
    ));
    rt.push_task(sync);
    rt.push_task(mutations);
    rt.push_task(drafts);
}

/// Placeholder until the adapter reports the account's real capabilities.
fn placeholder_capabilities() -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Folders,
        native_threads: false,
        archive: false,
        trash: false,
        spam: false,
        r#move: false,
        copy: false,
        star: false,
        server_drafts: false,
        server_search: false,
        push: false,
        automatic_sent_copy: false,
        create_mailbox: false,
        send_as: false,
        incremental_sync: IncrementalSync::None,
    }
}

pub(crate) fn provider_catalog(shared: &Shared) -> ProviderCatalog {
    let mut presets = Vec::new();
    for f in &shared.factories {
        for p in f.presets() {
            if !presets
                .iter()
                .any(|q: &offtray_contracts::capabilities::ProviderPreset| q.id == p.id)
            {
                presets.push(p);
            }
        }
    }
    ProviderCatalog { presets }
}

pub(crate) async fn test_imap_smtp(
    shared: &Shared,
    settings: ImapSmtpSettings,
) -> Result<AccountTestResult> {
    settings.validate().map_err(|e| error::validation(&e))?;
    let factory = shared
        .factory(ProviderKind::ImapSmtp)
        .ok_or_else(|| error::unsupported("IMAP/SMTP accounts are not available."))?;
    let cancel = shared
        .root_token()
        .map_or_else(CancellationToken::new, |t| t.child_token());
    let f = Arc::clone(&factory);
    with_timeout(shared, &cancel, |t| async move {
        f.test_connection(&settings, &t).await
    })
    .await
    .map_err(|e| error::provider_error(&e))
}

pub(crate) async fn list_accounts(shared: &Shared) -> Result<Vec<Account>> {
    Ok(shared
        .store
        .read(|rx| rx.accounts().list_accounts())
        .await?)
}

async fn account(shared: &Shared, id: &AccountId) -> Result<Account> {
    let a = id.clone();
    shared
        .store
        .read(move |rx| rx.accounts().to_account(&a))
        .await?
        .ok_or_else(|| error::not_found("Account"))
}

pub(crate) async fn create_account(
    shared: &Arc<Shared>,
    request: CreateAccountRequest,
) -> Result<Account> {
    request.validate().map_err(|e| error::validation(&e))?;
    let _admin = shared.admin.lock().await;
    let kind = request.provider();
    let factory = shared
        .factory(kind)
        .ok_or_else(|| error::unsupported("This provider is not available."))?;
    let now = shared.now();
    let authorization = match request.authorization_id() {
        Some(authorization_id) => {
            let (auth_kind, auth) = shared
                .oauth
                .completed(authorization_id, now)
                .ok_or_else(|| error::not_found("Authorization"))?;
            if auth_kind != kind {
                return Err(error::invalid(
                    "The authorization belongs to another provider.",
                ));
            }
            Some(auth)
        }
        None => None,
    };
    let cancel = shared
        .root_token()
        .map_or_else(CancellationToken::new, |t| t.child_token());
    let ctx = ProviderSetupContext {
        cancel: cancel.clone(),
        clock: Arc::clone(&shared.clock),
        authorization,
    };
    let f = Arc::clone(&factory);
    let req = request.clone();
    let setup: ProviderAccountSetup =
        with_timeout(
            shared,
            &cancel,
            |_| async move { f.setup(&req, &ctx).await },
        )
        .await
        .map_err(|e| error::provider_error(&e))?;
    let address = setup.email_address.trim().to_lowercase();
    let existing = shared.store.read(|rx| rx.accounts().list()).await?;
    if existing
        .iter()
        .any(|a| a.provider == kind && a.email_address.trim().to_lowercase() == address)
    {
        return Err(error::conflict("This account is already set up."));
    }
    let color_index = u8::try_from(existing.len() % 8).unwrap_or(0);
    let new = NewAccount {
        provider: kind,
        preset_id: setup.preset_id.clone(),
        display_name: setup.display_name.chars().take(128).collect(),
        email_address: setup.email_address.clone(),
        color_index,
        config: setup.config.clone(),
        capabilities: placeholder_capabilities(),
    };
    let record = shared
        .store
        .transaction(move |tx| tx.accounts().create(new))
        .await
        .map_err(|e| match e {
            StorageError::Validation(_) => {
                error::internal("The provider produced an invalid account configuration.")
            }
            other => other.into(),
        })?;
    let id = record.id.clone();
    let parent = shared.root_token().unwrap_or_else(|| cancel.clone());
    let rt = AccountRuntime::new(id.clone(), factory, false, &parent);
    match finish_create(shared, &rt, &setup, &cancel).await {
        Ok(()) => {
            if let Some(authorization_id) = request.authorization_id() {
                shared.oauth.remove(authorization_id);
            }
            if shared.is_started() && shared.root_token().is_some() {
                start_runtime(shared, &rt);
            } else {
                rt.shutdown(shared).await;
            }
            tracing::info!(event = "account_created", provider = kind.as_str());
            shared
                .events
                .changed(ChangeScope::Accounts, Some(&id), &Affected::all());
            shared
                .events
                .changed(ChangeScope::Mailboxes, Some(&id), &Affected::all());
            shared.invalidate_counts();
            account(shared, &id).await
        }
        Err(e) => {
            // Leave nothing behind: secrets, rows, adapter state.
            rt.shutdown(shared).await;
            let _ = purge(shared, &id).await;
            Err(e)
        }
    }
}

/// Lower-cased, trimmed address for the same-mailbox comparison.
fn mailbox_key(address: &str) -> String {
    address.trim().to_lowercase()
}

/// New credentials for an existing account, keeping every local row.
///
/// Order: the provider checks the new credentials against the stored
/// config (a full sign-in, or the profile behind the OAuth grant) and must
/// report the account's own address; only then are the credentials written
/// to the secret store (as `create_account` writes them) and the config
/// updated. Any failure before that leaves the account exactly as it was.
pub(crate) async fn reauthorize_account(
    shared: &Arc<Shared>,
    id: &AccountId,
    request: ReauthorizeAccountRequest,
) -> Result<Account> {
    request.validate().map_err(|e| error::validation(&e))?;
    let _admin = shared.admin.lock().await;
    let a = id.clone();
    let record = shared
        .store
        .read(move |rx| rx.accounts().get(&a))
        .await?
        .ok_or_else(|| error::not_found("Account"))?;
    let kind = record.provider;
    if request.provider() != kind {
        return Err(error::invalid(
            "These credentials are for another kind of account.",
        ));
    }
    let factory = shared
        .factory(kind)
        .ok_or_else(|| error::unsupported("This provider is not available."))?;
    let setup = check_reauthorization(shared, &factory, &record, &request).await?;
    persist_reauthorization(shared, &record, &setup).await?;
    if let Some(authorization_id) = request.authorization_id() {
        shared.oauth.remove(authorization_id);
    }
    tracing::info!(event = "account_reauthorized", account = %account_alias(id), provider = kind.as_str());

    // The workers rebuild their adapter from the new secret and resume.
    if let Some(rt) = shared.runtime(id) {
        rt.rebuild.store(true, Ordering::SeqCst);
        rt.wake_all();
    } else if shared.is_started()
        && let Some(root) = shared.root_token()
    {
        let rt = AccountRuntime::new(id.clone(), factory, record.paused, &root);
        start_runtime(shared, &rt);
    }
    if let Some(state) = shared.sync_state(id).await {
        shared.events.sync(id, state);
    }
    shared
        .events
        .changed(ChangeScope::Accounts, Some(id), &Affected::all());
    account(shared, id).await
}

/// The provider's check of new credentials: they must sign in, and for the
/// account's own mailbox. A grant for another mailbox is dropped.
async fn check_reauthorization(
    shared: &Arc<Shared>,
    factory: &Arc<dyn ProviderFactory>,
    record: &AccountRecord,
    request: &ReauthorizeAccountRequest,
) -> Result<ProviderAccountSetup> {
    let kind = record.provider;
    let authorization = match request.authorization_id() {
        Some(authorization_id) => {
            let (auth_kind, auth) = shared
                .oauth
                .completed(authorization_id, shared.now())
                .ok_or_else(|| error::not_found("Authorization"))?;
            if auth_kind != kind {
                return Err(error::invalid(
                    "The authorization belongs to another provider.",
                ));
            }
            Some(auth)
        }
        None => None,
    };
    let alias = account_alias(&record.id);
    let refused = |category: &str| {
        tracing::info!(
            event = "account_reauthorize_failed",
            account = %alias,
            provider = kind.as_str(),
            category
        );
    };
    let drop_grant = || {
        if let Some(authorization_id) = request.authorization_id() {
            shared.oauth.remove(authorization_id);
        }
    };
    let cancel = shared
        .root_token()
        .map_or_else(CancellationToken::new, |t| t.child_token());
    let ctx = ProviderSetupContext {
        cancel: cancel.clone(),
        clock: Arc::clone(&shared.clock),
        authorization,
    };
    let f = Arc::clone(factory);
    let req = request.clone();
    let config = record.config.clone();
    let setup = with_timeout(shared, &cancel, |_| async move {
        f.reauthorize(&config, &req, &ctx).await
    })
    .await
    .map_err(|e| {
        refused(e.category.as_str());
        if e.category == ErrorCategory::Conflict {
            // Another mailbox's grant is useless here.
            drop_grant();
        }
        error::provider_error(&e)
    })?;
    if mailbox_key(&setup.email_address) != mailbox_key(&record.email_address) {
        refused("conflict");
        drop_grant();
        return Err(error::conflict(
            "These credentials are for a different mailbox than this account. Sign in with the account's own address and try again.",
        ));
    }
    Ok(setup)
}

/// Writes checked credentials: the secret first, then the config with a
/// cleared error. Should the database write fail, the previous secret is put
/// back, so the account is left as it was.
async fn persist_reauthorization(
    shared: &Arc<Shared>,
    record: &AccountRecord,
    setup: &ProviderAccountSetup,
) -> Result<()> {
    let id = &record.id;
    let key = credentials_key(id)?;
    let previous = shared
        .secrets
        .get(&key)
        .await
        .map_err(|_| error::unavailable("The secret store is unavailable."))?;
    store_credentials(shared.secrets.as_ref(), &key, &setup.credentials)
        .await
        .map_err(|e| error::provider_error(&e))?;
    let had_success = shared
        .sync_state(id)
        .await
        .and_then(|s| s.last_success_at)
        .is_some();
    let resumed = if record.paused {
        None
    } else if had_success {
        Some(SyncPhase::Incremental)
    } else {
        Some(SyncPhase::Initial)
    };
    let a = id.clone();
    let patch = AccountPatch {
        config: Some(setup.config.clone()),
        ..AccountPatch::default()
    };
    let stored = shared
        .store
        .transaction(move |tx| {
            tx.accounts().update(&a, patch)?;
            tx.sync().update(
                &a,
                &SyncStatePatch {
                    phase: resumed,
                    next_retry_at: Some(None),
                    error_category: Some(None),
                    error_message: Some(None),
                    ..SyncStatePatch::default()
                },
            )
        })
        .await;
    if let Err(e) = stored {
        let restored = match previous {
            Some(old) => shared.secrets.set(&key, &old).await,
            None => shared.secrets.delete(&key).await,
        };
        if restored.is_err() {
            tracing::warn!(event = "account_reauthorize_rollback_failed", account = %account_alias(id));
        }
        return Err(e.into());
    }
    Ok(())
}

/// Secrets, connection, capabilities, mailboxes and identities of a new account.
async fn finish_create(
    shared: &Arc<Shared>,
    rt: &Arc<AccountRuntime>,
    setup: &ProviderAccountSetup,
    cancel: &CancellationToken,
) -> Result<()> {
    let id = &rt.id;
    let key = credentials_key(id)?;
    store_credentials(shared.secrets.as_ref(), &key, &setup.credentials)
        .await
        .map_err(|e| error::provider_error(&e))?;
    // The runtime builds the adapter from the stored config and secret, as
    // it will after every restart.
    let adapter = rt
        .adapter(shared, cancel)
        .await
        .map_err(|e| error::provider_error(&e))?;
    let caps = adapter.capabilities();
    let a = Arc::clone(&adapter);
    let mailboxes = with_timeout(
        shared,
        cancel,
        |t| async move { a.list_mailboxes(&t).await },
    )
    .await;
    let a = Arc::clone(&adapter);
    let identities = with_timeout(
        shared,
        cancel,
        |t| async move { a.list_identities(&t).await },
    )
    .await;
    let (mailboxes, identities) = match (mailboxes, identities) {
        (Ok(m), Ok(i)) => (m, i),
        (Err(e), _) | (_, Err(e)) => return Err(error::provider_error(&e)),
    };
    let tls = adapter.tls_info();
    let account = id.clone();
    let stored = shared
        .store
        .transaction(move |tx| {
            for m in &mailboxes {
                tx.mailboxes().upsert(&account, m)?;
            }
            tx.accounts().set_identities(&account, &identities)?;
            tx.accounts().update(
                &account,
                AccountPatch {
                    capabilities: Some(caps),
                    ..AccountPatch::default()
                },
            )?;
            tx.sync().update(
                &account,
                &SyncStatePatch {
                    phase: Some(SyncPhase::Initial),
                    tls: Some(tls),
                    ..SyncStatePatch::default()
                },
            )
        })
        .await;
    stored?;
    Ok(())
}

/// Deletes the account's secret and every local row (blobs, FTS, adapter
/// state included). Provider mail is never touched.
/// Best effort: asks the provider to revoke the account's credentials (an
/// OAuth refresh token, for example) before they are deleted here. A
/// failure is logged by category and never blocks the removal.
async fn revoke_at_provider(shared: &Shared, id: &AccountId) {
    let a = id.clone();
    let Ok(Some(account)) = shared.store.read(move |rx| rx.accounts().get(&a)).await else {
        return;
    };
    let Some(factory) = shared.factory(account.provider) else {
        return;
    };
    let Ok(key) = credentials_key(id) else { return };
    let Ok(credentials) = crate::runtime::load_credentials(shared.secrets.as_ref(), &key).await
    else {
        return;
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let call = factory.revoke(&credentials, &cancel);
    match tokio::time::timeout(std::time::Duration::from_secs(20), call).await {
        Ok(Ok(())) => tracing::info!(event = "credentials_revoked"),
        Ok(Err(e)) => {
            tracing::warn!(event = "credentials_revoke_failed", category = ?e.category);
        }
        Err(_) => {
            cancel.cancel();
            tracing::warn!(event = "credentials_revoke_timed_out");
        }
    }
}

async fn purge(shared: &Shared, id: &AccountId) -> Result<()> {
    if let Ok(key) = credentials_key(id) {
        shared
            .secrets
            .delete(&key)
            .await
            .map_err(|_| error::unavailable("The secret store is unavailable."))?;
    }
    let a = id.clone();
    shared
        .store
        .transaction(move |tx| tx.accounts().delete(&a))
        .await?;
    Ok(())
}

pub(crate) async fn remove_account(shared: &Arc<Shared>, id: &AccountId) -> Result<()> {
    let _admin = shared.admin.lock().await;
    let a = id.clone();
    let exists = shared
        .store
        .read(move |rx| rx.accounts().exists(&a))
        .await?;
    if !exists {
        return Err(error::not_found("Account"));
    }
    if let Some(rt) = shared.take_runtime(id) {
        rt.shutdown(shared).await;
    }
    revoke_at_provider(shared, id).await;
    purge(shared, id).await?;
    shared.events.forget_account(id);
    tracing::info!(event = "account_removed");
    shared
        .events
        .changed(ChangeScope::Accounts, Some(id), &Affected::all());
    shared
        .events
        .changed(ChangeScope::Conversations, None, &Affected::all());
    shared.invalidate_counts();
    shared.wake_sends.notify_one();
    Ok(())
}

pub(crate) async fn update_account(
    shared: &Arc<Shared>,
    id: &AccountId,
    patch: UpdateAccountRequest,
) -> Result<Account> {
    patch.validate().map_err(|e| error::validation(&e))?;
    let a = id.clone();
    let p = AccountPatch {
        display_name: patch.display_name.clone(),
        color_index: patch.color_index,
        paused: patch.paused,
        ..AccountPatch::default()
    };
    shared
        .store
        .transaction(move |tx| tx.accounts().update(&a, p))
        .await
        .map_err(|e| match e {
            StorageError::NotFound(_) => error::not_found("Account"),
            other => other.into(),
        })?;
    if let Some(paused) = patch.paused
        && let Some(rt) = shared.runtime(id)
    {
        let was = rt.paused.swap(paused, Ordering::SeqCst);
        if was != paused {
            tracing::info!(event = if paused { "account_paused" } else { "account_resumed" }, account = %rt.alias);
            if !paused {
                // Resuming also retries after an auth or permanent failure.
                rt.rebuild.store(true, Ordering::SeqCst);
            }
            rt.wake_all();
        }
    }
    shared
        .events
        .changed(ChangeScope::Accounts, Some(id), &Affected::all());
    account(shared, id).await
}

pub(crate) async fn request_sync(shared: &Arc<Shared>, id: &AccountId) -> Result<()> {
    let a = id.clone();
    let exists = shared
        .store
        .read(move |rx| rx.accounts().exists(&a))
        .await?;
    if !exists {
        return Err(error::not_found("Account"));
    }
    let rt = shared
        .runtime(id)
        .ok_or_else(|| error::unavailable("The engine is not running."))?;
    if let Some(state) = shared.sync_state(id).await
        && matches!(state.phase, SyncPhase::AuthRequired | SyncPhase::Error)
    {
        // An explicit retry re-reads the credentials.
        rt.rebuild.store(true, Ordering::SeqCst);
    }
    rt.wake_sync.notify_one();
    rt.wake_mutations.notify_one();
    Ok(())
}
