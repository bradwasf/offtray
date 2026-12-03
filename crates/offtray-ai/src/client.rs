//! The backend seam and the real client for an Ollama-compatible server.
//!
//! [`Backend`] has exactly two operations, list models and one chat
//! completion, and no way to declare tools. [`OllamaClient`] speaks plain
//! HTTP/1.1 to a [`LoopbackEndpoint`] only:
//!
//! - it dials the endpoint's own socket addresses (never a resolver) and
//!   drops the socket unless the peer is a loopback address;
//! - one fresh connection per request, closed afterwards (a cancelled or
//!   timed-out request closes it at once, which also stops generation);
//! - redirects are never followed; any status but 200 is an error;
//! - every phase has a timeout and honours the cancellation token;
//! - response bodies are read through a size limit.

use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::client::conn::http1;
use hyper::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, HOST, USER_AGENT};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use offtray_contracts::ai::AiModel;
use offtray_contracts::provider::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::net::TcpStream;

use crate::endpoint::{LoopbackEndpoint, is_loopback_peer};
use crate::error::AiError;
use crate::text::{clean_line, truncate};

/// One chat completion request. Built only by [`crate::prompt`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub model: String,
    /// Fixed instructions (never contains mail text).
    pub system: String,
    /// The task and the delimited, cleaned mail data.
    pub user: String,
    /// JSON schema the output must follow (Ollama's `format`).
    pub format: Value,
    /// Upper bound on generated tokens.
    pub max_output_tokens: u32,
}

/// The raw reply. Validated by [`crate::output`], never trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatReply {
    pub content: String,
    /// The reply carried tool calls (none were offered; the reply is refused).
    pub tool_calls: bool,
}

/// Where requests go. The real one is [`OllamaClient`]; tests use
/// [`crate::mock::MockBackend`].
#[async_trait]
pub trait Backend: Send + Sync + std::fmt::Debug {
    /// The models installed on the local server.
    async fn list_models(
        &self,
        endpoint: &LoopbackEndpoint,
        cancel: &CancellationToken,
    ) -> Result<Vec<AiModel>, AiError>;

    /// One non-streaming chat completion.
    async fn chat(
        &self,
        endpoint: &LoopbackEndpoint,
        request: &ChatRequest,
        cancel: &CancellationToken,
    ) -> Result<ChatReply, AiError>;
}

/// Largest `/api/tags` response read.
pub const MAX_TAGS_BYTES: usize = 1024 * 1024;
/// Largest `/api/chat` response read (the content itself is capped lower by
/// the output validator).
pub const MAX_CHAT_BYTES: usize = 256 * 1024;
/// Most models listed.
pub const MAX_MODELS: usize = 200;

/// Timeouts and the keep-alive sent with every chat request.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub connect_timeout: Duration,
    pub list_timeout: Duration,
    /// The whole chat exchange, including generation.
    pub chat_timeout: Duration,
    /// Ollama `keep_alive`: how long the model stays loaded after a request.
    /// Short, so a model does not sit in memory after the owner is done.
    pub keep_alive: &'static str,
    /// Ollama `num_ctx`.
    pub context_tokens: u32,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(2),
            list_timeout: Duration::from_secs(10),
            chat_timeout: Duration::from_secs(120),
            keep_alive: "60s",
            context_tokens: 8192,
        }
    }
}

/// The client for an Ollama-compatible server on loopback.
#[derive(Debug, Clone, Default)]
pub struct OllamaClient {
    config: ClientConfig,
}

impl OllamaClient {
    pub fn new(config: ClientConfig) -> Self {
        Self { config }
    }

    async fn connect(&self, endpoint: &LoopbackEndpoint) -> Result<TcpStream, AiError> {
        let mut last = AiError::Unreachable;
        for addr in endpoint.socket_addrs() {
            // Defence in depth: socket_addrs only yields loopback addresses.
            if !is_loopback_peer(&addr) {
                return Err(AiError::NotLoopback);
            }
            match tokio::time::timeout(self.config.connect_timeout, TcpStream::connect(addr)).await
            {
                Ok(Ok(stream)) => {
                    let peer = stream.peer_addr().map_err(|_| AiError::Unreachable)?;
                    if !is_loopback_peer(&peer) {
                        return Err(AiError::NotLoopback);
                    }
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Ok(Err(_)) => last = AiError::Unreachable,
                Err(_) => last = AiError::Timeout,
            }
        }
        Err(last)
    }

    /// One exchange on a fresh connection: `(status, body)`.
    async fn exchange(
        &self,
        endpoint: &LoopbackEndpoint,
        req: Exchange,
        cancel: &CancellationToken,
    ) -> Result<(u16, Bytes), AiError> {
        let Exchange {
            method,
            path,
            body,
            max_body,
            timeout,
        } = req;
        let work = async {
            let stream = self.connect(endpoint).await?;
            let (mut sender, connection) = http1::Builder::new()
                .handshake::<_, Full<Bytes>>(TokioIo::new(stream))
                .await
                .map_err(|_| AiError::Unreachable)?;
            // Dropped (and so the socket closed) when this future ends for
            // any reason: completion, timeout or cancellation.
            let conn = AbortOnDrop(tokio::spawn(async move {
                let _ = connection.await;
            }));
            let body = Bytes::from(body.unwrap_or_default());
            let mut builder = Request::builder()
                .method(method)
                .uri(path)
                .header(HOST, endpoint.authority())
                .header(USER_AGENT, "offtray")
                .header(ACCEPT, "application/json")
                .header(CONTENT_LENGTH, body.len());
            if !body.is_empty() {
                builder = builder.header(CONTENT_TYPE, "application/json");
            }
            let request = builder
                .body(Full::new(body))
                .map_err(|_| AiError::InvalidOutput("request"))?;
            let response = sender
                .send_request(request)
                .await
                .map_err(|_| AiError::Unreachable)?;
            let status = response.status().as_u16();
            let declared = response
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<usize>().ok());
            if declared.is_some_and(|n| n > max_body) {
                return Err(AiError::TooLarge);
            }
            let bytes = Limited::new(response.into_body(), max_body)
                .collect()
                .await
                .map_err(|e| {
                    if e.downcast_ref::<http_body_util::LengthLimitError>()
                        .is_some()
                    {
                        AiError::TooLarge
                    } else {
                        AiError::Unreachable
                    }
                })?
                .to_bytes();
            drop(conn);
            Ok((status, bytes))
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(AiError::Cancelled),
            r = tokio::time::timeout(timeout, work) => r.unwrap_or(Err(AiError::Timeout)),
        }
    }
}

/// One request of [`OllamaClient::exchange`].
struct Exchange {
    method: Method,
    path: &'static str,
    body: Option<Vec<u8>>,
    max_body: usize,
    timeout: Duration,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn status_error(status: u16, not_found: AiError) -> AiError {
    match status {
        300..=399 => AiError::Redirect,
        404 => not_found,
        _ => AiError::Upstream(status),
    }
}

/* ------------------------------------------------------------ wire shapes */

#[derive(Debug, Deserialize)]
struct Tags {
    models: Vec<TagModel>,
}

#[derive(Debug, Deserialize)]
struct TagModel {
    name: Option<String>,
    model: Option<String>,
    size: Option<u64>,
    details: Option<TagDetails>,
}

#[derive(Debug, Deserialize)]
struct TagDetails {
    family: Option<String>,
    parameter_size: Option<String>,
}

#[derive(Debug, Serialize)]
struct ChatBody<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 2],
    stream: bool,
    format: &'a Value,
    keep_alive: &'a str,
    options: ChatOptions,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct ChatOptions {
    temperature: f32,
    num_predict: u32,
    num_ctx: u32,
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    message: Option<ChatResponseMessage>,
    done: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ChatResponseMessage {
    content: Option<String>,
    tool_calls: Option<Value>,
}

/// Model names as Ollama writes them (`name:tag`, `namespace/name:tag`,
/// `host/namespace/name:tag`): 1-200 ASCII letters, digits and `._-:/+`,
/// starting with a letter or digit.
pub fn is_valid_model_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'/' | b'+')
        })
}

fn model_of(t: TagModel) -> Option<AiModel> {
    let name = t.name.or(t.model)?;
    if !is_valid_model_name(&name) {
        return None;
    }
    let details = t.details;
    let short = |s: Option<String>, max: usize| {
        s.map(|s| truncate(&clean_line(&s), max).to_owned())
            .filter(|s| !s.is_empty())
    };
    Some(AiModel {
        name,
        size_bytes: t.size.filter(|n| *n <= 9_007_199_254_740_991),
        parameter_size: short(details.as_ref().and_then(|d| d.parameter_size.clone()), 32),
        family: short(details.and_then(|d| d.family), 64),
    })
}

#[async_trait]
impl Backend for OllamaClient {
    async fn list_models(
        &self,
        endpoint: &LoopbackEndpoint,
        cancel: &CancellationToken,
    ) -> Result<Vec<AiModel>, AiError> {
        let (status, body) = self
            .exchange(
                endpoint,
                Exchange {
                    method: Method::GET,
                    path: "/api/tags",
                    body: None,
                    max_body: MAX_TAGS_BYTES,
                    timeout: self.config.list_timeout,
                },
                cancel,
            )
            .await?;
        if status != 200 {
            return Err(status_error(status, AiError::Upstream(404)));
        }
        let tags: Tags =
            serde_json::from_slice(&body).map_err(|_| AiError::InvalidOutput("model_list"))?;
        let mut models: Vec<AiModel> = tags.models.into_iter().filter_map(model_of).collect();
        models.sort_by(|a, b| a.name.cmp(&b.name));
        models.dedup_by(|a, b| a.name == b.name);
        models.truncate(MAX_MODELS);
        Ok(models)
    }

    async fn chat(
        &self,
        endpoint: &LoopbackEndpoint,
        request: &ChatRequest,
        cancel: &CancellationToken,
    ) -> Result<ChatReply, AiError> {
        let body = ChatBody {
            model: &request.model,
            messages: [
                ChatMessage {
                    role: "system",
                    content: &request.system,
                },
                ChatMessage {
                    role: "user",
                    content: &request.user,
                },
            ],
            stream: false,
            format: &request.format,
            keep_alive: self.config.keep_alive,
            options: ChatOptions {
                temperature: 0.2,
                num_predict: request.max_output_tokens,
                num_ctx: self.config.context_tokens,
            },
        };
        let body = serde_json::to_vec(&body).map_err(|_| AiError::InvalidOutput("request"))?;
        let (status, bytes) = self
            .exchange(
                endpoint,
                Exchange {
                    method: Method::POST,
                    path: "/api/chat",
                    body: Some(body),
                    max_body: MAX_CHAT_BYTES,
                    timeout: self.config.chat_timeout,
                },
                cancel,
            )
            .await?;
        if status != 200 {
            return Err(status_error(status, AiError::ModelMissing));
        }
        let parsed: ChatResponse =
            serde_json::from_slice(&bytes).map_err(|_| AiError::InvalidOutput("response"))?;
        if parsed.done == Some(false) {
            return Err(AiError::InvalidOutput("incomplete"));
        }
        let message = parsed.message.ok_or(AiError::InvalidOutput("no_message"))?;
        let tool_calls = message
            .tool_calls
            .as_ref()
            .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()));
        Ok(ChatReply {
            content: message.content.unwrap_or_default(),
            tool_calls,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names() {
        for ok in [
            "llama3.1:8b",
            "qwen2.5:7b-instruct-q4_K_M",
            "hf.co/example/model-GGUF:Q4_K_M",
            "synthetic-model:latest",
            "a",
        ] {
            assert!(is_valid_model_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "/x",
            ".x",
            "x y",
            "x\n",
            "x?y",
            "x#y",
            "<script>",
            "ｍodel",
            &"a".repeat(201),
        ] {
            assert!(!is_valid_model_name(bad), "{bad}");
        }
    }
}
