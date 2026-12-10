//! The one entry point the server uses: checks the settings, admits at most
//! one inference at a time behind a small bounded queue, builds the prompt,
//! calls the backend and validates the answer.
//!
//! The service holds no mail, mailbox, send or network capability of its
//! own: its inputs are plain text and label names, its only side effect is
//! the backend request to the configured loopback endpoint, and its output
//! is a validated [`AiTaskResult`]. Nothing is persisted and nothing is
//! logged except the task name, the outcome code and the duration.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use offtray_contracts::ai::{AiModel, AiSettings, AiTask, AiTaskResult};
use offtray_contracts::provider::CancellationToken;
use offtray_contracts::{FolderId, MailboxId};
use tokio::sync::Semaphore;

use crate::client::{Backend, is_valid_model_name};
use crate::endpoint::LoopbackEndpoint;
use crate::error::AiError;
use crate::output::{self, OutputContext};
use crate::prompt::{self, Choices, ConversationInput, FolderChoice, LabelChoice, PromptLimits};

/// Tasks that may wait behind the running one before new ones are refused.
pub const DEFAULT_QUEUE: usize = 2;

/// One task over one conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskInput {
    pub task: AiTask,
    pub conversation: ConversationInput,
    /// For [`AiTask::SuggestLabels`]: the account's user labels or folders.
    pub labels: Vec<LabelChoice>,
    /// For [`AiTask::SuggestLabels`]: those the conversation already has.
    pub applied: Vec<MailboxId>,
    /// For [`AiTask::SuggestFolder`]: every app-only folder.
    pub folders: Vec<FolderChoice>,
    /// For [`AiTask::SuggestFolder`]: the folder the conversation is in.
    pub current_folder: Option<FolderId>,
}

/// A source of per-request nonces (random in production, fixed in tests).
pub type NonceSource = Arc<dyn Fn() -> String + Send + Sync>;

/// See the module docs.
pub struct AiService {
    backend: Arc<dyn Backend>,
    gate: Arc<Semaphore>,
    /// Running plus waiting tasks.
    admitted: Mutex<usize>,
    capacity: usize,
    tasks: Mutex<HashMap<String, CancellationToken>>,
    nonce: NonceSource,
    limits: PromptLimits,
}

impl std::fmt::Debug for AiService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiService")
            .field("backend", &self.backend)
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Releases an admission and the task id when a task ends in any way.
struct Admission<'a> {
    service: &'a AiService,
    task_id: String,
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let mut n = lock(&self.service.admitted);
        *n = n.saturating_sub(1);
        drop(n);
        lock(&self.service.tasks).remove(&self.task_id);
    }
}

/// The endpoint and model of enabled settings, checked again (the stored
/// value is re-validated before every connection).
fn usable(settings: &AiSettings) -> Result<(LoopbackEndpoint, Option<&str>), AiError> {
    if !settings.enabled {
        return Err(AiError::Disabled);
    }
    let endpoint = LoopbackEndpoint::parse(&settings.endpoint)?;
    let model = settings.model.as_deref();
    if model.is_some_and(|m| !is_valid_model_name(m)) {
        return Err(AiError::InvalidModel);
    }
    Ok((endpoint, model))
}

impl AiService {
    /// `queue`: how many tasks may wait behind the running one.
    pub fn new(backend: Arc<dyn Backend>, nonce: NonceSource, queue: usize) -> Self {
        Self {
            backend,
            gate: Arc::new(Semaphore::new(1)),
            admitted: Mutex::new(0),
            capacity: queue.saturating_add(1),
            tasks: Mutex::new(HashMap::new()),
            nonce,
            limits: PromptLimits::default(),
        }
    }

    /// Overrides the prompt limits (tests).
    #[must_use]
    pub fn with_limits(mut self, limits: PromptLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Checks settings before they are saved: a loopback endpoint (returned
    /// in its canonical form) and a well-formed model name. Makes no request.
    pub fn check_settings(settings: &AiSettings) -> Result<AiSettings, AiError> {
        let endpoint = LoopbackEndpoint::parse(&settings.endpoint)?;
        if settings
            .model
            .as_deref()
            .is_some_and(|m| !is_valid_model_name(m))
        {
            return Err(AiError::InvalidModel);
        }
        Ok(AiSettings {
            enabled: settings.enabled,
            endpoint: endpoint.to_string(),
            model: settings.model.clone(),
        })
    }

    /// The models of the local server. Refused while AI is off.
    pub async fn list_models(
        &self,
        settings: &AiSettings,
        cancel: &CancellationToken,
    ) -> Result<Vec<AiModel>, AiError> {
        let (endpoint, _) = usable(settings)?;
        let started = Instant::now();
        let r = self.backend.list_models(&endpoint, cancel).await;
        log_outcome("list_models", started, r.as_ref().err());
        r
    }

    /// Stops the task with this id, if it is running or queued.
    pub fn cancel(&self, task_id: &str) -> bool {
        lock(&self.tasks)
            .get(task_id)
            .map(CancellationToken::cancel)
            .is_some()
    }

    /// Tasks running or waiting.
    pub fn in_flight(&self) -> usize {
        *lock(&self.admitted)
    }

    /// Runs one task. `cancel` (for example server shutdown) and
    /// [`Self::cancel`] both stop it.
    pub async fn run(
        &self,
        settings: &AiSettings,
        task_id: &str,
        input: TaskInput,
        cancel: &CancellationToken,
    ) -> Result<AiTaskResult, AiError> {
        let (endpoint, model) = usable(settings)?;
        let model = model.ok_or(AiError::NoModel)?.to_owned();
        let started = Instant::now();
        let task = input.task;

        // Nothing to choose from: answer without a request.
        if task == AiTask::SuggestLabels
            && prompt::offered_labels(&input.labels, &self.limits).is_empty()
        {
            return Ok(AiTaskResult::SuggestLabels {
                model,
                input_truncated: false,
                labels: Vec::new(),
                dropped: 0,
            });
        }
        if task == AiTask::SuggestFolder
            && prompt::offered_folders(&input.folders, &self.limits).is_empty()
        {
            return Ok(AiTaskResult::SuggestFolder {
                model,
                input_truncated: false,
                folder: None,
                dropped: 0,
            });
        }

        let token = cancel.child_token();
        let _admission = self.admit(task_id, &token)?;
        let result = async {
            let _permit = tokio::select! {
                biased;
                () = token.cancelled() => return Err(AiError::Cancelled),
                p = Arc::clone(&self.gate).acquire_owned() => p.map_err(|_| AiError::Cancelled)?,
            };
            let nonce = (self.nonce)();
            let prompt = prompt::build(
                task,
                &model,
                &input.conversation,
                Choices {
                    labels: &input.labels,
                    folders: &input.folders,
                },
                &nonce,
                &self.limits,
            );
            let reply = self
                .backend
                .chat(&endpoint, &prompt.request, &token)
                .await?;
            output::validate(
                &reply,
                &OutputContext {
                    task,
                    model: &model,
                    input_truncated: prompt.input_truncated,
                    labels: &prompt.labels,
                    applied: &input.applied,
                    folders: &prompt.folders,
                    current_folder: input.current_folder.as_ref(),
                },
            )
        }
        .await;
        log_outcome(task.as_str(), started, result.as_ref().err());
        result
    }

    fn admit(&self, task_id: &str, token: &CancellationToken) -> Result<Admission<'_>, AiError> {
        let mut tasks = lock(&self.tasks);
        if tasks.contains_key(task_id) {
            return Err(AiError::Duplicate);
        }
        let mut n = lock(&self.admitted);
        if *n >= self.capacity {
            return Err(AiError::Busy);
        }
        *n += 1;
        drop(n);
        tasks.insert(task_id.to_owned(), token.clone());
        Ok(Admission {
            service: self,
            task_id: task_id.to_owned(),
        })
    }
}

fn log_outcome(what: &'static str, started: Instant, error: Option<&AiError>) {
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match error {
        None => tracing::info!(target: "offtray_ai", task = what, ms, "ai request done"),
        Some(e) => {
            tracing::info!(target: "offtray_ai", task = what, ms, outcome = e.code(), "ai request failed");
        }
    }
}
