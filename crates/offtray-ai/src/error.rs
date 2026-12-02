//! Typed failures. Messages are display-safe: they never contain mail
//! content, prompts, model output or the endpoint.

use crate::endpoint::EndpointError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    /// AI is turned off: nothing was sent anywhere.
    #[error("Local AI is turned off.")]
    Disabled,
    /// No model is chosen yet.
    #[error("Choose a model in Settings first.")]
    NoModel,
    #[error("The model name is not valid.")]
    InvalidModel,
    #[error("The AI endpoint is not allowed: {0}.")]
    Endpoint(EndpointError),
    /// Nothing listens there, or the connection failed before a response.
    #[error("The local model server could not be reached. Is it running?")]
    Unreachable,
    /// The connected peer was not a loopback address.
    #[error("The connection did not stay on this machine and was closed.")]
    NotLoopback,
    #[error("The local model took too long to answer.")]
    Timeout,
    #[error("The request was cancelled.")]
    Cancelled,
    /// One task runs at a time and the small queue behind it is full.
    #[error("The local model is busy. Try again in a moment.")]
    Busy,
    /// A task with this id is already running.
    #[error("That request is already running.")]
    Duplicate,
    #[error("The model is not installed on the local server.")]
    ModelMissing,
    /// The server answered with a redirect, which is never followed.
    #[error("The local model server answered with a redirect, which is not followed.")]
    Redirect,
    /// Any other unsuccessful status.
    #[error("The local model server returned an error ({0}).")]
    Upstream(u16),
    #[error("The local model server sent a response that is too large.")]
    TooLarge,
    /// The response or the model output did not match what was asked for.
    /// The reason is a fixed code, never output text.
    #[error("The model's answer was not usable ({0}).")]
    InvalidOutput(&'static str),
}

impl AiError {
    /// A stable code for logs and tests.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NoModel => "no_model",
            Self::InvalidModel => "invalid_model",
            Self::Endpoint(_) => "endpoint",
            Self::Unreachable => "unreachable",
            Self::NotLoopback => "not_loopback",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Busy => "busy",
            Self::Duplicate => "duplicate",
            Self::ModelMissing => "model_missing",
            Self::Redirect => "redirect",
            Self::Upstream(_) => "upstream",
            Self::TooLarge => "too_large",
            Self::InvalidOutput(_) => "invalid_output",
        }
    }
}

impl From<EndpointError> for AiError {
    fn from(e: EndpointError) -> Self {
        Self::Endpoint(e)
    }
}
