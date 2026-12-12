//! Test harness: a real encrypted `Store` in a temp dir, the real mock
//! provider (both mailbox models) behind a factory that hands out servers
//! the test controls, an in-memory secret store, and a `ManualClock` that
//! drives every timer of the engine (virtual time).
#![allow(
    dead_code,
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::assert_is_empty,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::api::{
    ActionRequest, ActionResult, ActionType, ConversationListQuery, CreateAccountRequest,
    MockAccountRequest, MockDataset, ReauthorizeAccountRequest, ViewId,
};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind, ProviderPreset};
use offtray_contracts::domain::{Account, ConversationSummary, EmailAddress, SyncPhase};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::ids::{
    AccountId, ConversationId, Instant, MailboxId, MessageId, OperationId,
};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, Clock, OAuthBegin, OAuthBeginRequest, OAuthCompletion,
    ProviderAccountSetup, ProviderAdapter, ProviderError, ProviderFactory, ProviderOAuthFlow,
    ProviderSetupContext, SecretJson,
};
use offtray_engine::{EngineDeps, EngineOptions, MailEngine, ManualClock, build_engine};
use offtray_provider_mock::{
    DEMO_REFERENCE_NOW, DatasetSpec, MockMailServer, MockProvider, MockTime, Operation, Persona,
    SystemFolder,
};
use offtray_security::secret_store::{MemorySecretStore, SecretStore};
use offtray_storage::repos::messages::LocalMessageState;
use offtray_storage::{OpenOptions, Store, StoreKeys};
use tempfile::TempDir;
use tokio::sync::broadcast;

pub const T0: Instant = DEMO_REFERENCE_NOW;

/* ------------------------------------------------------------- factory */

/// A `mock` factory that hands out servers registered by the test, so the
/// test can drive the provider side (deliver, fail, inspect).
pub struct TestFactory {
    clock: Arc<ManualClock>,
    /// When set, every sync batch carries an invalid change after its real
    /// ones, so committing it fails.
    pub poison: Arc<std::sync::atomic::AtomicBool>,
    /// When set, adapters rotate their credentials on connect.
    pub rotate: Arc<std::sync::atomic::AtomicBool>,
    servers: Mutex<BTreeMap<String, Arc<MockMailServer>>>,
    queue: Mutex<Vec<String>>,
    pub oauth: Option<FakeOAuth>,
    pub kind: ProviderKind,
    /// Calls of `reauthorize`.
    pub reauthorizations: std::sync::atomic::AtomicU32,
}

impl fmt::Debug for TestFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TestFactory")
    }
}

impl TestFactory {
    pub fn new(clock: Arc<ManualClock>) -> Arc<Self> {
        Self::of_kind(clock, ProviderKind::Mock, None)
    }

    /// A factory of another kind (e.g. a fake `gmail` with OAuth).
    pub fn of_kind(
        clock: Arc<ManualClock>,
        kind: ProviderKind,
        oauth: Option<FakeOAuth>,
    ) -> Arc<Self> {
        Arc::new(Self {
            clock,
            poison: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rotate: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            servers: Mutex::new(BTreeMap::new()),
            queue: Mutex::new(Vec::new()),
            oauth,
            kind,
            reauthorizations: std::sync::atomic::AtomicU32::new(0),
        })
    }

    /// Builds a server on the harness clock; the next `setup` uses it.
    pub fn server(
        &self,
        name: &str,
        dataset: DatasetSpec,
        model: MailboxModel,
    ) -> Arc<MockMailServer> {
        self.server_with(name, dataset, model, &[])
    }

    pub fn server_with(
        &self,
        name: &str,
        dataset: DatasetSpec,
        model: MailboxModel,
        omit: &[SystemFolder],
    ) -> Arc<MockMailServer> {
        let clock: Arc<dyn Clock> = self.clock.clone();
        let server = MockMailServer::builder()
            .dataset(dataset)
            .model(model)
            .time(MockTime::Host(clock))
            .anchor(T0)
            .omit_mailboxes(omit)
            .build()
            .unwrap();
        self.servers
            .lock()
            .unwrap()
            .insert(name.to_owned(), server.clone());
        self.queue.lock().unwrap().push(name.to_owned());
        server
    }

    pub fn get(&self, name: &str) -> Arc<MockMailServer> {
        self.servers.lock().unwrap()[name].clone()
    }
}

#[async_trait]
impl ProviderFactory for TestFactory {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        vec![offtray_provider_mock::mock_preset()]
    }

    async fn setup(
        &self,
        _request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        let name = {
            let mut q = self.queue.lock().unwrap();
            if q.is_empty() {
                return Err(ProviderError::permanent("No test server queued."));
            }
            q.remove(0)
        };
        let server = self.get(&name);
        let mut credentials = serde_json::json!({});
        if let Some(auth) = &ctx.authorization {
            credentials = auth.expose().clone();
        } else if self.kind == ProviderKind::ImapSmtp {
            credentials = serde_json::json!({ "password": IMAP_PASSWORD });
        }
        Ok(ProviderAccountSetup {
            config: serde_json::json!({ "server": name }),
            credentials: SecretJson::new(credentials),
            display_name: format!("Test {name}"),
            email_address: server.owner().address,
            preset_id: None,
        })
    }

    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        // A provider with credentials cannot connect without them (an
        // account restored from a backup, whose secrets never travel).
        if self.kind != ProviderKind::Mock
            && ctx
                .credentials
                .expose()
                .as_object()
                .is_none_or(serde_json::Map::is_empty)
        {
            return Err(ProviderError::auth("No credentials are stored."));
        }
        let name = ctx.config["server"]
            .as_str()
            .ok_or_else(|| ProviderError::permanent("config"))?
            .to_owned();
        let server = self
            .servers
            .lock()
            .unwrap()
            .get(&name)
            .cloned()
            .ok_or_else(|| ProviderError::permanent("unknown server"))?;
        Ok(Arc::new(PoisonAdapter {
            inner: MockProvider::new(server),
            poison: self.poison.clone(),
            rotate: self
                .rotate
                .load(std::sync::atomic::Ordering::SeqCst)
                .then(|| ctx.credential_sink.clone()),
        }))
    }

    fn oauth(&self) -> Option<&dyn ProviderOAuthFlow> {
        self.oauth.as_ref().map(|o| o as &dyn ProviderOAuthFlow)
    }

    /// Like a real provider: the password must be [`IMAP_PASSWORD_NEW`],
    /// an OAuth grant is accepted as it is, and the address returned is the
    /// one the credentials are for (the OAuth grant's own address), so the
    /// engine's same-mailbox check is exercised.
    async fn reauthorize(
        &self,
        config: &serde_json::Value,
        request: &ReauthorizeAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        self.reauthorizations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let name = config["server"]
            .as_str()
            .ok_or_else(|| ProviderError::permanent("config"))?
            .to_owned();
        let server = self
            .servers
            .lock()
            .unwrap()
            .get(&name)
            .cloned()
            .ok_or_else(|| ProviderError::permanent("unknown server"))?;
        let (credentials, email) = match request {
            ReauthorizeAccountRequest::ImapSmtp(r) => {
                if r.password != IMAP_PASSWORD_NEW {
                    return Err(ProviderError::auth("The server rejected the password."));
                }
                (
                    serde_json::json!({ "password": r.password }),
                    server.owner().address,
                )
            }
            ReauthorizeAccountRequest::Gmail(_) | ReauthorizeAccountRequest::MicrosoftGraph(_) => {
                let auth = ctx
                    .authorization
                    .as_ref()
                    .ok_or_else(|| ProviderError::permanent("authorization missing"))?
                    .expose()
                    .clone();
                let email = auth["emailAddress"]
                    .as_str()
                    .map_or_else(|| server.owner().address, str::to_owned);
                (auth, email)
            }
        };
        Ok(ProviderAccountSetup {
            config: config.clone(),
            credentials: SecretJson::new(credentials),
            display_name: format!("Test {name}"),
            email_address: email,
            preset_id: None,
        })
    }
}

/// The password an `imap-smtp` test account is created with.
pub const IMAP_PASSWORD: &str = "synthetic-first-pass";
/// The only password `TestFactory::reauthorize` accepts.
pub const IMAP_PASSWORD_NEW: &str = "synthetic-renewed-pass";

/// The mock adapter, optionally appending an invalid change to sync batches.
#[derive(Debug)]
pub struct PoisonAdapter {
    inner: MockProvider,
    poison: Arc<std::sync::atomic::AtomicBool>,
    rotate: Option<Arc<dyn offtray_contracts::provider::CredentialSink>>,
}

#[async_trait]
impl ProviderAdapter for PoisonAdapter {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }
    fn capabilities(&self) -> offtray_contracts::capabilities::ProviderCapabilities {
        self.inner.capabilities()
    }
    async fn connect(&self, c: &CancellationToken) -> Result<(), ProviderError> {
        self.inner.connect(c).await?;
        if let Some(sink) = &self.rotate {
            sink.save(SecretJson::new(
                serde_json::json!({ "accessToken": "rotated-synthetic" }),
            ))
            .await?;
        }
        Ok(())
    }
    async fn disconnect(&self, c: &CancellationToken) {
        self.inner.disconnect(c).await;
    }
    fn tls_info(&self) -> Option<offtray_contracts::capabilities::TlsInfo> {
        self.inner.tls_info()
    }
    async fn list_mailboxes(
        &self,
        c: &CancellationToken,
    ) -> Result<Vec<offtray_contracts::provider::ProviderMailbox>, ProviderError> {
        self.inner.list_mailboxes(c).await
    }
    async fn list_identities(
        &self,
        c: &CancellationToken,
    ) -> Result<Vec<offtray_contracts::provider::ProviderIdentity>, ProviderError> {
        self.inner.list_identities(c).await
    }
    async fn sync(
        &self,
        r: offtray_contracts::provider::SyncRequest,
        c: &CancellationToken,
    ) -> Result<offtray_contracts::provider::SyncBatch, ProviderError> {
        let mut b = self.inner.sync(r, c).await?;
        if self.poison.load(std::sync::atomic::Ordering::SeqCst)
            && let Some(offtray_contracts::provider::SyncChange::MessageUpsert { message }) = b
                .changes
                .iter()
                .find(|c| {
                    matches!(
                        c,
                        offtray_contracts::provider::SyncChange::MessageUpsert { .. }
                    )
                })
                .cloned()
        {
            let mut bad = message;
            bad.key = String::new();
            b.changes
                .push(offtray_contracts::provider::SyncChange::MessageUpsert { message: bad });
        }
        Ok(b)
    }
    async fn fetch_raw(
        &self,
        k: &str,
        c: &CancellationToken,
    ) -> Result<bytes::Bytes, ProviderError> {
        self.inner.fetch_raw(k, c).await
    }
    async fn mutate(
        &self,
        m: &offtray_contracts::provider::ProviderMutation,
        c: &CancellationToken,
    ) -> Result<offtray_contracts::provider::MutationOutcome, ProviderError> {
        self.inner.mutate(m, c).await
    }
    async fn save_draft(
        &self,
        r: offtray_contracts::provider::SaveDraftRequest,
        c: &CancellationToken,
    ) -> Result<offtray_contracts::provider::SavedDraft, ProviderError> {
        self.inner.save_draft(r, c).await
    }
    async fn delete_draft(&self, k: &str, c: &CancellationToken) -> Result<(), ProviderError> {
        self.inner.delete_draft(k, c).await
    }
    async fn send(
        &self,
        r: offtray_contracts::provider::SendRequest,
        c: &CancellationToken,
    ) -> Result<offtray_contracts::provider::SendOutcome, ProviderError> {
        self.inner.send(r, c).await
    }
    async fn wait_for_changes(
        &self,
        c: &CancellationToken,
    ) -> Result<offtray_contracts::provider::ChangeWait, ProviderError> {
        self.inner.wait_for_changes(c).await
    }
}

/// A fake OAuth flow: accepts code `good-code`.
#[derive(Debug, Default)]
pub struct FakeOAuth {
    pub begun: Mutex<u32>,
    /// The tenant of every `begin` request, in order.
    pub tenants: Mutex<Vec<Option<String>>>,
    /// The address the next completed authorization is for (default: the
    /// personal demo persona's).
    pub email: Mutex<Option<String>>,
}

#[async_trait]
impl ProviderOAuthFlow for FakeOAuth {
    fn begin(&self, request: &OAuthBeginRequest) -> Result<OAuthBegin, ProviderError> {
        self.tenants.lock().unwrap().push(request.tenant.clone());
        let mut n = self.begun.lock().unwrap();
        *n += 1;
        Ok(OAuthBegin {
            authorization_url: format!("https://accounts.example.test/auth?n={n}"),
            state: format!("state-{n}-unguessable"),
            pending: SecretJson::new(serde_json::json!({
                "verifier": "pkce-verifier",
                "clientId": request.client_id,
                "clientSecret": request.client_secret,
            })),
        })
    }

    async fn complete(
        &self,
        pending: &SecretJson,
        code: &str,
        _cancel: &CancellationToken,
    ) -> Result<OAuthCompletion, ProviderError> {
        if code != "good-code" {
            return Err(ProviderError::auth("The authorization code was refused."));
        }
        let email = self
            .email
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "nora.castellan@example.com".to_owned());
        Ok(OAuthCompletion {
            authorization: SecretJson::new(serde_json::json!({
                "refreshToken": format!("synthetic-refresh-token-{}", *self.begun.lock().unwrap()),
                "clientSecret": pending.expose()["clientSecret"],
                "emailAddress": email,
            })),
            email_address: email,
        })
    }
}

/* --------------------------------------------------------------- secrets */

/// The in-memory secret store, remembering which keys hold a value.
#[derive(Debug, Default)]
pub struct RecordingSecrets {
    inner: MemorySecretStore,
    keys: Mutex<BTreeSet<String>>,
}

impl RecordingSecrets {
    pub fn keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().iter().cloned().collect()
    }

    pub async fn value(&self, key: &str) -> Option<String> {
        let k = offtray_contracts::provider::SecretKey::new(key).unwrap();
        self.inner
            .get(&k)
            .await
            .unwrap()
            .map(|v| v.expose().to_owned())
    }
}

#[async_trait]
impl SecretStore for RecordingSecrets {
    async fn get(
        &self,
        key: &offtray_contracts::provider::SecretKey,
    ) -> Result<
        Option<offtray_security::SecretString>,
        offtray_security::secret_store::SecretStoreError,
    > {
        self.inner.get(key).await
    }
    async fn set(
        &self,
        key: &offtray_contracts::provider::SecretKey,
        value: &offtray_security::SecretString,
    ) -> Result<(), offtray_security::secret_store::SecretStoreError> {
        self.keys.lock().unwrap().insert(key.as_str().to_owned());
        self.inner.set(key, value).await
    }
    async fn delete(
        &self,
        key: &offtray_contracts::provider::SecretKey,
    ) -> Result<(), offtray_security::secret_store::SecretStoreError> {
        self.keys.lock().unwrap().remove(key.as_str());
        self.inner.delete(key).await
    }
}

/* -------------------------------------------------------------- harness */

pub struct Harness {
    pub dir: TempDir,
    pub keys: StoreKeys,
    pub clock: Arc<ManualClock>,
    pub store: Store,
    pub secrets: Arc<RecordingSecrets>,
    pub factory: Arc<TestFactory>,
    pub extra: Vec<Arc<TestFactory>>,
    pub engine: Arc<dyn MailEngine>,
    pub options: EngineOptions,
}

pub fn options(clock: &Arc<ManualClock>) -> EngineOptions {
    EngineOptions {
        timer: Some(clock.clone()),
        initial_sync_window: None,
        sync_batch_size: 25,
        ..EngineOptions::default()
    }
}

impl Harness {
    pub async fn new() -> Self {
        let clock = ManualClock::new(T0);
        Self::with(clock.clone(), options(&clock), TestFactory::new(clock)).await
    }

    pub async fn with_options(f: impl FnOnce(&mut EngineOptions)) -> Self {
        let clock = ManualClock::new(T0);
        let mut o = options(&clock);
        f(&mut o);
        Self::with(clock.clone(), o, TestFactory::new(clock)).await
    }

    pub async fn with(
        clock: Arc<ManualClock>,
        options: EngineOptions,
        factory: Arc<TestFactory>,
    ) -> Self {
        Self::with_extra(clock, options, factory, Vec::new()).await
    }

    pub async fn with_extra(
        clock: Arc<ManualClock>,
        options: EngineOptions,
        factory: Arc<TestFactory>,
        extra: Vec<Arc<TestFactory>>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keys = StoreKeys::generate().unwrap();
        let store = open_store(dir.path(), &keys, &clock).await;
        let secrets = Arc::new(RecordingSecrets::default());
        let engine = build(&store, &secrets, &factory, &extra, &clock, options.clone());
        Self {
            dir,
            keys,
            clock,
            store,
            secrets,
            factory,
            extra,
            engine,
            options,
        }
    }

    /// Stops the engine and builds a new one on the same store (a restart).
    pub async fn restart(&mut self) {
        self.engine.stop().await;
        self.engine = build(
            &self.store,
            &self.secrets,
            &self.factory,
            &self.extra,
            &self.clock,
            self.options.clone(),
        );
    }

    pub async fn start(&self) {
        self.engine.start().await.unwrap();
    }

    /// Adds an account for the server `name` (built with `factory.server`).
    pub async fn add_account(
        &self,
        name: &str,
        dataset: DatasetSpec,
        model: MailboxModel,
    ) -> (AccountId, Arc<MockMailServer>) {
        let server = self.factory.server(name, dataset, model);
        let account = self
            .engine
            .create_account(CreateAccountRequest::Mock(MockAccountRequest {
                display_name: None,
                dataset: MockDataset::Demo,
            }))
            .await
            .unwrap();
        (account.id, server)
    }

    pub async fn add_server(&self, server: Arc<MockMailServer>) -> AccountId {
        let _ = server;
        self.engine
            .create_account(CreateAccountRequest::Mock(MockAccountRequest {
                display_name: None,
                dataset: MockDataset::Demo,
            }))
            .await
            .unwrap()
            .id
    }

    pub async fn labels(&self) -> (AccountId, Arc<MockMailServer>) {
        self.add_account(
            "labels",
            DatasetSpec::Demo(Persona::Personal),
            MailboxModel::Labels,
        )
        .await
    }

    pub async fn folders(&self) -> (AccountId, Arc<MockMailServer>) {
        self.add_account(
            "folders",
            DatasetSpec::Demo(Persona::Work),
            MailboxModel::Folders,
        )
        .await
    }

    pub async fn account(&self, id: &AccountId) -> Account {
        let a = id.clone();
        self.store
            .read(move |rx| rx.accounts().to_account(&a))
            .await
            .unwrap()
            .unwrap()
    }

    pub async fn phase(&self, id: &AccountId) -> SyncPhase {
        self.account(id).await.sync.phase
    }

    /// Waits (real time, short steps) until the local mirror equals the
    /// provider and the worker is idle.
    pub async fn synced(&self, id: &AccountId, server: &MockMailServer) {
        let id2 = id.clone();
        eventually("local state equals provider state", || async {
            self.phase(&id2).await == SyncPhase::Idle
                && self.diff(&id2, server).await.is_empty()
                && self.drafts_held(&id2, server).await
        })
        .await;
    }

    /// Every provider draft (within the size limit) is held as a local draft.
    pub async fn drafts_held(&self, id: &AccountId, server: &MockMailServer) -> bool {
        let Some(drafts_key) = server.role_key(offtray_contracts::domain::MailboxRole::Drafts)
        else {
            return true;
        };
        let max = self.options.max_message_bytes;
        let want: Vec<String> = server
            .all_messages()
            .into_iter()
            .filter(|m| m.mailbox_keys.contains(&drafts_key) && m.size_bytes <= max)
            .map(|m| m.key)
            .collect();
        let a = id.clone();
        let held: std::collections::HashSet<String> = self
            .store
            .read(move |rx| rx.drafts().sync_infos(&a))
            .await
            .unwrap()
            .into_iter()
            .flat_map(|d| [d.provider_linked_key, d.provider_draft_key])
            .flatten()
            .collect();
        want.iter().all(|k| held.contains(k))
    }

    /// Differences between provider truth and the local mirror (empty when equal).
    pub async fn diff(&self, id: &AccountId, server: &MockMailServer) -> Vec<String> {
        let provider = server.all_messages();
        let a = id.clone();
        let keys: Vec<String> = provider.iter().map(|m| m.key.clone()).collect();
        let (local, count): (HashMap<String, LocalMessageState>, u64) = self
            .store
            .read(move |rx| {
                let mut out = HashMap::new();
                for k in keys {
                    if let Some(mid) = rx.messages().id_by_key(&a, &k)?
                        && let Some(s) = rx.messages().local_state(&mid, Some(&a))?
                    {
                        out.insert(k, s);
                    }
                }
                let n = rx.search().coverage(Some(&a))?.message_count;
                Ok::<_, offtray_storage::StorageError>((out, n))
            })
            .await
            .unwrap();
        let mut diffs = Vec::new();
        for m in &provider {
            match local.get(&m.key) {
                None => diffs.push(format!("missing {}", m.key)),
                Some(s) => {
                    let mut want: Vec<String> = m.mailbox_keys.clone();
                    want.sort();
                    want.dedup();
                    if s.unread == m.flags.seen {
                        diffs.push(format!("unread {}", m.key));
                    }
                    if s.starred != m.flags.flagged {
                        diffs.push(format!("starred {}", m.key));
                    }
                    if s.mailbox_keys != want {
                        diffs.push(format!(
                            "mailboxes {} {:?} != {:?}",
                            m.key, s.mailbox_keys, want
                        ));
                    }
                }
            }
        }
        if count != provider.len() as u64 {
            diffs.push(format!("count {} != {}", count, provider.len()));
        }
        diffs
    }

    pub async fn conversations(
        &self,
        view: ViewId,
        account: Option<&AccountId>,
    ) -> Vec<ConversationSummary> {
        let mut out = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .store
                .list_conversations(ConversationListQuery {
                    view: Some(view),
                    account_id: account.cloned(),
                    cursor: cursor.clone(),
                    limit: 200,
                    ..ConversationListQuery::default()
                })
                .await
                .unwrap();
            out.extend(page.items);
            match page.next_cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        out
    }

    pub async fn conversation(&self, id: &ConversationId) -> Option<ConversationSummary> {
        let c = id.clone();
        self.store
            .read(move |rx| rx.conversations().get(&c, None))
            .await
            .unwrap()
    }

    pub async fn states(&self, conversation: &ConversationId) -> Vec<LocalMessageState> {
        let c = conversation.clone();
        self.store
            .read(move |rx| rx.messages().states_of_conversation(&c, None))
            .await
            .unwrap()
    }

    pub async fn state(&self, message: &MessageId) -> Option<LocalMessageState> {
        let m = message.clone();
        self.store
            .read(move |rx| rx.messages().local_state(&m, None))
            .await
            .unwrap()
    }

    pub async fn message_by_key(&self, account: &AccountId, key: &str) -> Option<MessageId> {
        let (a, k) = (account.clone(), key.to_owned());
        self.store
            .read(move |rx| rx.messages().id_by_key(&a, &k))
            .await
            .unwrap()
    }

    pub async fn mailbox_id(&self, account: &AccountId, key: &str) -> MailboxId {
        let (a, k) = (account.clone(), key.to_owned());
        self.store
            .read(move |rx| rx.mailboxes().id_by_key(&a, &k))
            .await
            .unwrap()
            .unwrap()
    }

    pub async fn action(
        &self,
        action: ActionType,
        conversations: &[ConversationId],
    ) -> ActionResult {
        self.engine
            .perform_action(request(action, conversations))
            .await
            .unwrap()
    }

    /// Waits until no mutation of the account is queued or in flight.
    pub async fn mutations_settled(&self, id: &AccountId) {
        let a = id.clone();
        eventually("mutations settled", || async {
            let a = a.clone();
            self.store
                .read(move |rx| rx.mutations().counts(Some(&a)))
                .await
                .is_ok_and(|c| c.queued + c.in_flight == 0)
        })
        .await;
    }

    pub async fn pending_mutations(&self, id: &AccountId) -> u64 {
        let a = id.clone();
        let c = self
            .store
            .read(move |rx| rx.mutations().counts(Some(&a)))
            .await
            .unwrap();
        c.queued + c.in_flight
    }

    /// Waits until the background prefetch has nothing left to fetch.
    pub async fn bodies_prefetched(&self, id: &AccountId) {
        let a = id.clone();
        let window = self.options.prefetch_window;
        let max = self.options.prefetch_max_bytes;
        eventually("bodies prefetched", || async {
            let a = a.clone();
            let since = self.clock.now().checked_sub(window).unwrap();
            self.store
                .read(move |rx| rx.messages().pending_bodies(&a, since, max, 1))
                .await
                .unwrap()
                .is_empty()
        })
        .await;
        settle().await;
    }

    /// Total adapter calls the provider saw (all operations).
    pub fn calls(server: &MockMailServer) -> u64 {
        Operation::ALL
            .iter()
            .map(|op| server.failures().calls(*op))
            .sum()
    }

    /// Advances virtual time in steps, letting tasks run in between.
    pub async fn advance(&self, total: Duration, step: Duration) {
        let mut left = total;
        while !left.is_zero() {
            let d = left.min(step);
            self.clock.advance(d);
            left -= d;
            settle().await;
        }
    }
}

pub async fn open_store(
    path: &std::path::Path,
    keys: &StoreKeys,
    clock: &Arc<ManualClock>,
) -> Store {
    let c: Arc<dyn Clock> = clock.clone();
    Store::open(OpenOptions::new(path.join("data"), keys.clone()).clock(c))
        .await
        .unwrap()
}

pub fn build(
    store: &Store,
    secrets: &Arc<RecordingSecrets>,
    factory: &Arc<TestFactory>,
    extra: &[Arc<TestFactory>],
    clock: &Arc<ManualClock>,
    options: EngineOptions,
) -> Arc<dyn MailEngine> {
    let s: Arc<dyn SecretStore> = secrets.clone();
    let mut providers: Vec<Arc<dyn ProviderFactory>> = vec![factory.clone()];
    for e in extra {
        providers.push(e.clone());
    }
    let c: Arc<dyn Clock> = clock.clone();
    build_engine(EngineDeps {
        store: store.clone(),
        secrets: s,
        providers,
        clock: c,
        options,
    })
}

pub fn op(name: &str) -> OperationId {
    OperationId::new(name).unwrap()
}

static NEXT_OP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn fresh_op() -> OperationId {
    let n = NEXT_OP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    op(&format!("op-{n}"))
}

pub fn request(action: ActionType, conversations: &[ConversationId]) -> ActionRequest {
    ActionRequest {
        operation_id: fresh_op(),
        action,
        conversation_ids: conversations.to_vec(),
        message_ids: Vec::new(),
        mailbox_id: None,
        snooze_until: None,
        priority: None,
        folder_id: None,
    }
}

pub fn addr(address: &str) -> EmailAddress {
    EmailAddress {
        name: None,
        address: address.to_owned(),
    }
}

/// Lets spawned tasks and blocking store work run (real time, a few ms).
pub async fn settle() {
    for _ in 0..3 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(2)).await;
}

/// Polls `check` in short real-time steps until it holds (fails after 20 s).
pub async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if check().await {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
}

/// Collects events until `pred` matches one (fails after 10 s).
pub async fn wait_event(
    rx: &mut broadcast::Receiver<ServerEvent>,
    mut pred: impl FnMut(&ServerEvent) -> bool,
) -> ServerEvent {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(e)) if pred(&e) => return e,
            Ok(Ok(_) | Err(broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => panic!("no matching event"),
        }
    }
}

/// Everything received so far, without waiting.
pub fn drain(rx: &mut broadcast::Receiver<ServerEvent>) -> Vec<ServerEvent> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(e) => out.push(e),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => return out,
        }
    }
}
