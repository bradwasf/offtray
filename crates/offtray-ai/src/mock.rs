//! A scripted in-memory backend for tests: no sockets at all. Each call
//! takes the next scripted reply (or repeats the last one) and records the
//! request, so tests can check prompts and prove what was (not) asked.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::ai::AiModel;
use offtray_contracts::provider::CancellationToken;

use crate::client::{Backend, ChatReply, ChatRequest};
use crate::endpoint::LoopbackEndpoint;
use crate::error::AiError;

/// One scripted answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockReply {
    /// `message.content`.
    Content(String),
    /// Content plus tool calls.
    ToolCalls(String),
    /// A failure.
    Fail(AiError),
    /// Wait (honouring cancellation), then answer with the content.
    Slow(Duration, String),
}

/// See the module docs.
#[derive(Debug, Default)]
pub struct MockBackend {
    script: Mutex<VecDeque<MockReply>>,
    last: Mutex<Option<MockReply>>,
    requests: Mutex<Vec<ChatRequest>>,
    endpoints: Mutex<Vec<LoopbackEndpoint>>,
    models: Mutex<Vec<AiModel>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl MockBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends answers to the script.
    pub fn push(&self, reply: MockReply) {
        lock(&self.script).push_back(reply);
    }

    pub fn set_models(&self, models: Vec<AiModel>) {
        *lock(&self.models) = models;
    }

    /// Every chat request so far.
    pub fn requests(&self) -> Vec<ChatRequest> {
        lock(&self.requests).clone()
    }

    /// Every endpoint a request was addressed to.
    pub fn endpoints(&self) -> Vec<LoopbackEndpoint> {
        lock(&self.endpoints).clone()
    }

    fn next(&self) -> MockReply {
        let next = lock(&self.script).pop_front();
        let mut last = lock(&self.last);
        if let Some(n) = next {
            *last = Some(n.clone());
            return n;
        }
        last.clone()
            .unwrap_or(MockReply::Fail(AiError::Unreachable))
    }
}

#[async_trait]
impl Backend for MockBackend {
    async fn list_models(
        &self,
        endpoint: &LoopbackEndpoint,
        cancel: &CancellationToken,
    ) -> Result<Vec<AiModel>, AiError> {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        lock(&self.endpoints).push(*endpoint);
        Ok(lock(&self.models).clone())
    }

    async fn chat(
        &self,
        endpoint: &LoopbackEndpoint,
        request: &ChatRequest,
        cancel: &CancellationToken,
    ) -> Result<ChatReply, AiError> {
        lock(&self.endpoints).push(*endpoint);
        lock(&self.requests).push(request.clone());
        let content = match self.next() {
            MockReply::Content(c) => c,
            MockReply::ToolCalls(c) => {
                return Ok(ChatReply {
                    content: c,
                    tool_calls: true,
                });
            }
            MockReply::Fail(e) => return Err(e),
            MockReply::Slow(d, c) => {
                tokio::select! {
                    () = cancel.cancelled() => return Err(AiError::Cancelled),
                    () = tokio::time::sleep(d) => c,
                }
            }
        };
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        Ok(ChatReply {
            content,
            tool_calls: false,
        })
    }
}
