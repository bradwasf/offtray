//! [`MockProviderFactory`]: account setup and adapter construction for
//! provider kind `mock` (demo mode).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::Validate;
use offtray_contracts::api::{CreateAccountRequest, MockDataset};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind, ProviderPreset, SupportStatus};
use offtray_contracts::provider::{
    AdapterContext, ProviderAccountSetup, ProviderAdapter, ProviderError, ProviderFactory,
    ProviderSetupContext, SecretJson,
};
use serde::{Deserialize, Serialize};

use crate::adapter::{AdapterOptions, MockProvider};
use crate::data::DatasetSpec;
use crate::data::large::LARGE_MAX;
use crate::live::LiveDemoOptions;
use crate::server::MockMailServer;
use crate::time::MockTime;
use crate::{DEFAULT_SEED, Persona};

/// Id of the one preset this factory offers.
pub const MOCK_PRESET_ID: &str = "mock-demo";

/// Persona and mailbox model of one demo account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AccountProfile {
    pub persona: Persona,
    pub model: MailboxModel,
}

/// Construction options of [`MockProviderFactory`].
#[derive(Clone)]
pub struct MockFactoryOptions {
    /// Profiles handed to successive `setup` calls, in order (wrapping).
    /// Default: `personal` + `labels`, then `work` + `folders`.
    pub profiles: Vec<AccountProfile>,
    /// Seed written into new account configs.
    pub seed: String,
    /// Messages of a new `large` account (1 to 100 000).
    pub large_count: u32,
    /// Deliver a synthetic message now and then while connected. Off by default.
    pub live_demo: Option<LiveDemoOptions>,
    /// Quiet time after a change before the account's snapshot is saved.
    pub persist_debounce: Duration,
    /// `wait_for_changes` returns `Quiet` after this long; `None` never.
    pub wait_window: Option<Duration>,
    /// Time source override (tests); default: the host clock from the context.
    pub time: Option<MockTime>,
}

impl Default for MockFactoryOptions {
    fn default() -> Self {
        Self {
            profiles: vec![
                AccountProfile {
                    persona: Persona::Personal,
                    model: MailboxModel::Labels,
                },
                AccountProfile {
                    persona: Persona::Work,
                    model: MailboxModel::Folders,
                },
            ],
            seed: DEFAULT_SEED.to_owned(),
            large_count: 10_000,
            live_demo: None,
            persist_debounce: Duration::from_secs(2),
            wait_window: None,
            time: None,
        }
    }
}

impl fmt::Debug for MockFactoryOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockFactoryOptions")
            .field("profiles", &self.profiles)
            .field("seed", &self.seed)
            .field("large_count", &self.large_count)
            .field("live_demo", &self.live_demo)
            .field("persist_debounce", &self.persist_debounce)
            .field("wait_window", &self.wait_window)
            .field("time", &self.time)
            .finish()
    }
}

/// Persisted, secret-free account configuration (`AdapterContext.config`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MockAccountConfig {
    pub dataset: MockDataset,
    pub persona: Persona,
    pub model: MailboxModel,
    pub seed: String,
    /// `large` only: number of messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

impl MockAccountConfig {
    pub fn validate(&self) -> Result<(), ProviderError> {
        let bad = |what: &str| {
            ProviderError::permanent("The demo account configuration is invalid.")
                .with_diagnostic(format!("config:{what}"))
        };
        if self.seed.is_empty() || self.seed.len() > 128 {
            return Err(bad("seed"));
        }
        match (self.dataset, self.count) {
            (MockDataset::Large, Some(n)) if (1..=LARGE_MAX).contains(&n) => Ok(()),
            (MockDataset::Large, _) | (_, Some(_)) => Err(bad("count")),
            (_, None) => Ok(()),
        }
    }

    /// The dataset this config describes.
    pub fn dataset_spec(&self) -> DatasetSpec {
        match self.dataset {
            MockDataset::Demo => DatasetSpec::Demo(self.persona),
            MockDataset::Empty => DatasetSpec::Empty(self.persona),
            MockDataset::Large => DatasetSpec::Large {
                persona: self.persona,
                count: self.count.unwrap_or(1),
            },
        }
    }
}

/// The `mock` provider factory.
#[derive(Debug)]
pub struct MockProviderFactory {
    options: MockFactoryOptions,
    next_profile: AtomicUsize,
}

impl Default for MockProviderFactory {
    fn default() -> Self {
        Self::new(MockFactoryOptions::default())
    }
}

impl MockProviderFactory {
    pub fn new(options: MockFactoryOptions) -> Self {
        Self {
            options,
            next_profile: AtomicUsize::new(0),
        }
    }

    /// Which profile the next `setup` uses (the host sets this to the
    /// number of mock accounts that already exist after a restart).
    pub fn set_next_profile_index(&self, index: usize) {
        self.next_profile.store(index, Ordering::SeqCst);
    }

    fn take_profile(&self) -> AccountProfile {
        let i = self.next_profile.fetch_add(1, Ordering::SeqCst);
        let n = self.options.profiles.len();
        if n == 0 {
            return MockFactoryOptions::default().profiles[0];
        }
        self.options.profiles[i % n]
    }

    /// Like [`ProviderFactory::create_adapter`], keeping the concrete type
    /// (for demo controls and tests).
    pub fn create_mock(&self, ctx: &AdapterContext) -> Result<Arc<MockProvider>, ProviderError> {
        let config: MockAccountConfig =
            serde_json::from_value(ctx.config.clone()).map_err(|_| {
                ProviderError::permanent("The demo account configuration is invalid.")
                    .with_diagnostic("config:shape")
            })?;
        config.validate()?;
        let credentials_ok = match ctx.credentials.expose() {
            serde_json::Value::Null => true,
            serde_json::Value::Object(map) => map.is_empty(),
            _ => false,
        };
        if !credentials_ok {
            return Err(
                ProviderError::permanent("Demo accounts take no credentials.")
                    .with_diagnostic("credentials"),
            );
        }
        let time = self
            .options
            .time
            .clone()
            .unwrap_or_else(|| MockTime::Host(Arc::clone(&ctx.clock)));
        let server = MockMailServer::builder()
            .dataset(config.dataset_spec())
            .model(config.model)
            .seed(config.seed.clone())
            .time(time)
            .build()?;
        Ok(Arc::new(MockProvider::with_options(
            server,
            AdapterOptions {
                wait_window: self.options.wait_window,
                persist_debounce: self.options.persist_debounce,
                live_demo: self.options.live_demo,
            },
            Some(Arc::clone(&ctx.state)),
        )))
    }
}

/// The preset shown in onboarding.
pub fn mock_preset() -> ProviderPreset {
    ProviderPreset {
        id: MOCK_PRESET_ID.to_owned(),
        name: "Demo mailbox (synthetic mail)".to_owned(),
        provider: ProviderKind::Mock,
        status: SupportStatus::FixtureTested,
        domains: Vec::new(),
        imap: None,
        smtp: None,
        auth_methods: Vec::new(),
        help_url: None,
        notes: vec![
            "Fabricated mail for trying Offtray. Nothing is fetched or sent over the network."
                .to_owned(),
            "Changes you make are kept with the account and survive a restart.".to_owned(),
        ],
        automatic_sent_copy: false,
    }
}

#[async_trait]
impl ProviderFactory for MockProviderFactory {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Mock
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        vec![mock_preset()]
    }

    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        if ctx.cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let CreateAccountRequest::Mock(req) = request else {
            return Err(
                ProviderError::permanent("This is not a demo account request.")
                    .with_diagnostic("provider"),
            );
        };
        req.validate().map_err(|_| {
            ProviderError::permanent("The demo account request is invalid.")
                .with_diagnostic("request")
        })?;
        let profile = self.take_profile();
        let config = MockAccountConfig {
            dataset: req.dataset,
            persona: profile.persona,
            model: profile.model,
            seed: self.options.seed.clone(),
            count: (req.dataset == MockDataset::Large)
                .then_some(self.options.large_count.clamp(1, LARGE_MAX)),
        };
        config.validate()?;
        let owner = crate::data::pack::profile(profile.persona)?.owner;
        let display_name = req
            .display_name
            .clone()
            .unwrap_or_else(|| format!("Demo ({})", profile.persona.title()));
        Ok(ProviderAccountSetup {
            config: serde_json::to_value(&config).map_err(|_| {
                ProviderError::permanent("The demo account configuration is invalid.")
            })?,
            credentials: SecretJson::new(serde_json::json!({})),
            display_name,
            email_address: owner.address,
            preset_id: Some(MOCK_PRESET_ID.to_owned()),
        })
    }

    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        let adapter: Arc<dyn ProviderAdapter> = self.create_mock(&ctx)?;
        Ok(adapter)
    }
}
