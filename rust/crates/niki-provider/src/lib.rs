//! Model provider clients: OpenAI-compatible Chat Completions and Anthropic
//! Messages, streamed over SSE.
//!
//! ADR-004: the clients speak the endpoints and request shapes a user's
//! existing provider block names, so it works unchanged. Two adapters cover
//! every built-in provider: everything except Anthropic speaks the OpenAI
//! shape.
//!
//! A turn is a stream of [`StreamEvent`]s. Tool calls arrive as fragments; the
//! assembler in each adapter turns them back into one [`ToolCall`] because the
//! wire formats split an argument object across chunks.

#![forbid(unsafe_code)]

use std::fmt;

use futures_util::stream::BoxStream;
use serde_json::Value;

pub mod anthropic;
pub mod error;
pub mod image;
pub mod models;
pub mod openai;
pub mod retry;
pub mod sse;

pub use anthropic::AnthropicProvider;
pub use error::ProviderError;
pub use image::{Image, ImageError, MAX_IMAGE_BYTES, MAX_IMAGES, MediaType};
pub use niki_config::ReasoningEffort;
pub use openai::OpenAiProvider;
pub use retry::RetryPolicy;

/// Who produced a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The person running the agent.
    User,
    /// The model.
    Assistant,
    /// A tool result, which both wire formats attach to a tool call id.
    Tool,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        })
    }
}

/// One tool call the model asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolCall {
    /// Provider-assigned id, echoed back with the result.
    pub id: String,
    /// Tool name as the registry knows it.
    pub name: String,
    /// Arguments as the model sent them: a JSON object in a string.
    pub arguments: String,
}

/// One message in the conversation sent to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Who produced it.
    pub role: Role,
    /// Text content; empty for an assistant message that only calls tools.
    pub content: String,
    /// Images the model should see with this message.
    ///
    /// Empty for every message that carries text only, which is what keeps a
    /// text-only request wire-identical to what it was before images existed.
    pub images: Vec<Image>,
    /// Tool calls this message carries. Only assistant messages use it.
    pub tool_calls: Vec<ToolCall>,
    /// The call this message answers. Only tool messages use it.
    pub tool_call_id: Option<String>,
}

impl Message {
    /// A user message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// A user message with images attached.
    #[must_use]
    pub fn user_with_images(content: impl Into<String>, images: Vec<Image>) -> Self {
        Self {
            images,
            ..Self::user(content)
        }
    }

    /// An assistant message with plain text and no tool calls.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// A tool result answering `call`.
    #[must_use]
    pub fn tool_result(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call.id.clone()),
        }
    }

    /// A tool result answering `call`, with images the tool produced.
    #[must_use]
    pub fn tool_result_with_images(
        call: &ToolCall,
        content: impl Into<String>,
        images: Vec<Image>,
    ) -> Self {
        Self {
            images,
            ..Self::tool_result(call, content)
        }
    }

    /// Estimated prompt tokens this message adds, text plus images.
    #[must_use]
    pub fn token_cost(&self) -> usize {
        let chars = self.content.chars().count()
            + self
                .tool_calls
                .iter()
                .map(|call| call.name.chars().count() + call.arguments.chars().count())
                .sum::<usize>();
        chars.div_ceil(4) + self.images.iter().map(Image::token_cost).sum::<usize>()
    }
}

/// One tool the model may call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// Name the model uses.
    pub name: String,
    /// What the tool does, for the model.
    pub description: String,
    /// JSON Schema for the arguments object.
    pub schema: Value,
}

/// One request for one model turn.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// Model identifier as the provider names it.
    pub model: String,
    /// System prompt, sent separately by both wire formats.
    pub system: String,
    /// Conversation so far.
    pub messages: Vec<Message>,
    /// Tools the model may call.
    pub tools: Vec<ToolSpec>,
    /// Upper bound on the answer.
    pub max_tokens: u32,
    /// Reasoning effort to request, or the provider's own default when unset.
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Token accounting for the turn, when the provider reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
}

/// Why the model stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// The model finished its answer.
    EndTurn,
    /// The model wants tool results before continuing.
    ToolUse,
    /// The token budget ran out.
    MaxTokens,
    /// Anything else the provider reported.
    Other(String),
}

/// What a [`StopReason`] means for the work the turn was doing.
///
/// The loop emits free-form reasons and every surface (terminal, journal,
/// headless output, editors, delegated agents) used to re-derive its own
/// meaning from the raw strings. One classification here keeps them agreeing:
/// a step or token limit is an incomplete turn everywhere, a cancellation is a
/// stop, and the rest ended on their own terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopKind {
    /// The turn ended on its own terms.
    Normal,
    /// The model asked for tool results; the loop continues.
    ToolContinuation,
    /// The step budget ran out before the model finished.
    StepLimit,
    /// The output token budget ran out.
    OutputLimit,
    /// The person or a host stopped the turn.
    Cancelled,
    /// A reason nothing classified; the turn's state is not asserted.
    Unknown,
}

impl StopKind {
    /// The reason's name in the JSON output's vocabulary.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "end_turn",
            Self::ToolContinuation => "tool_use",
            Self::StepLimit => "step_limit",
            Self::OutputLimit => "max_tokens",
            Self::Cancelled => "cancelled",
            Self::Unknown => "other",
        }
    }

    /// Whether the turn stopped short of its own end.
    #[must_use]
    pub fn is_incomplete(self) -> bool {
        matches!(self, Self::StepLimit | Self::OutputLimit)
    }
}

impl From<&StopReason> for StopKind {
    fn from(stop: &StopReason) -> Self {
        match stop {
            StopReason::EndTurn => Self::Normal,
            StopReason::ToolUse => Self::ToolContinuation,
            StopReason::MaxTokens => Self::OutputLimit,
            StopReason::Other(reason) if reason == "cancelled" => Self::Cancelled,
            StopReason::Other(reason) if reason.starts_with("step limit") => Self::StepLimit,
            StopReason::Other(_) => Self::Unknown,
        }
    }
}

impl From<StopReason> for StopKind {
    fn from(stop: StopReason) -> Self {
        Self::from(&stop)
    }
}

impl StopReason {
    /// What this reason means for the work the turn was doing.
    #[must_use]
    pub fn kind(&self) -> StopKind {
        StopKind::from(self)
    }
}

/// One event from a streaming turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// A piece of answer text, to append to the transcript.
    TextDelta(String),
    /// A piece of a tool call, or the start of one.
    ToolCallDelta {
        /// Position in the request's tool-call list.
        index: usize,
        /// Set on the first fragment and repeated by some providers.
        id: Option<String>,
        /// Set on the first fragment.
        name: Option<String>,
        /// Argument text appended to this call's buffer.
        arguments: String,
    },
    /// Token accounting, usually the last event before the stop.
    Usage(Usage),
    /// The turn is over.
    Done(StopReason),
}

/// A streaming model client.
///
/// Implementations are `Send + Sync` so a turn can run on a worker while the
/// UI reads it.
pub trait Provider: Send + Sync {
    /// Name used in error messages and logs.
    fn name(&self) -> &str;

    /// Run one turn, returning its events in arrival order.
    ///
    /// The stream ends after a [`StreamEvent::Done`]; a transport or decode
    /// failure ends it with an [`ProviderError`] instead.
    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>>;

    /// Whether the server may cut an oversized prompt without an error.
    ///
    /// A hosted API refuses a request longer than its context; a local
    /// server (Ollama, a llama.cpp server) may keep the end and drop the
    /// rest, which only its reported input count reveals. The default is
    /// `false`.
    fn may_truncate_silently(&self) -> bool {
        false
    }
}

/// The base URL to use for `provider`, or `default` when the block does not set
/// one.
#[must_use]
pub fn base_url(provider: &niki_config::Provider, default: &str) -> String {
    provider.base_url.as_deref().map_or_else(
        || default.to_owned(),
        |url| url.trim_end_matches('/').to_owned(),
    )
}

/// The API key named by `provider`, read from the environment.
///
/// # Errors
///
/// Returns [`ProviderError::MissingKey`] when the variable is unset or empty,
/// naming both the variable and the provider so the user can fix the shell.
pub fn api_key(provider: &niki_config::Provider, name: &str) -> Result<String, ProviderError> {
    // A key pasted in the connect screen outranks the environment: the person
    // just stored it, and a stale variable should not shadow it.
    if let Some(stored) = provider
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        return Ok(stored.to_owned());
    }
    // A local daemon ignores the credential it is sent. If the user named a
    // variable and set it anyway (a proxy in front of the daemon), use it.
    if provider.keyless() {
        return Ok(provider
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|var| !var.is_empty())
            .and_then(|var| std::env::var(var).ok())
            .unwrap_or_default());
    }
    let var = provider
        .api_key_env
        .as_deref()
        .ok_or_else(|| ProviderError::MissingKey {
            provider: name.to_owned(),
            var: "(none configured)".to_owned(),
        })?;
    let value = std::env::var(var).unwrap_or_default();
    if value.trim().is_empty() {
        return Err(ProviderError::MissingKey {
            provider: name.to_owned(),
            var: var.to_owned(),
        });
    }
    Ok(value)
}
