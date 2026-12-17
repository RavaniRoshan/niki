//! Anthropic Messages over SSE.
//!
//! Anthropic splits a tool call into a `content_block_start` that names it and
//! one or more `input_json_delta` frames that carry pieces of the argument
//! object, so the adapter buffers fragments the same way the OpenAI one does.

use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use serde_json::{Value, json};

use crate::error::ProviderError;
use crate::sse::{self, SseEvent};
use crate::{ChatRequest, Message, Provider, RetryPolicy, Role, StopReason, StreamEvent, Usage};

/// Endpoint used when the provider block sets no `base_url`.
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

/// API version header value.
pub const API_VERSION: &str = "2023-06-01";

/// A Messages client.
pub struct AnthropicProvider {
    name: String,
    base_url: String,
    api_key: String,
    client: reqwest::Client,
    retry: RetryPolicy,
    inactivity: Duration,
}

impl AnthropicProvider {
    /// Build a client for `name`.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError::Transport`] when the HTTP client cannot be
    /// created.
    pub fn new(
        name: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        retry: RetryPolicy,
    ) -> Result<Self, ProviderError> {
        let name = name.into();
        Ok(Self {
            client: sse::client(&name)?,
            name,
            base_url: base_url.into(),
            api_key: api_key.into(),
            retry,
            inactivity: sse::STREAM_INACTIVITY_TIMEOUT,
        })
    }

    /// Replace how long the client waits for the next chunk of a response
    /// stream before treating it as stalled.
    #[must_use]
    pub fn with_inactivity_timeout(mut self, inactivity: Duration) -> Self {
        self.inactivity = inactivity;
        self
    }

    /// Build a client from a `[providers.<name>]` block.
    ///
    /// # Errors
    ///
    /// As [`AnthropicProvider::new`], plus [`ProviderError::MissingKey`] when
    /// the block names no key variable or the variable is empty.
    pub fn from_config(
        name: &str,
        provider: &niki_config::Provider,
        retry: RetryPolicy,
    ) -> Result<Self, ProviderError> {
        let key = crate::api_key(provider, name)?;
        Self::new(
            name,
            crate::base_url(provider, DEFAULT_BASE_URL),
            key,
            retry,
        )
    }

    fn body(&self, request: &ChatRequest) -> Value {
        let mut tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.schema,
                })
            })
            .collect();
        // Prompt caching: the system text, the tool list and the conversation
        // so far are a stable prefix from one step to the next, so each gets a
        // breakpoint and a step pays for only what it added. Three of the four
        // breakpoints the API allows are used; a prompt below the model's
        // minimum cacheable size is simply not cached.
        if let Some(last) = tools.last_mut() {
            last["cache_control"] = ephemeral();
        }
        let mut messages: Vec<Value> = request.messages.iter().map(encode_message).collect();
        mark_last_block(&mut messages);
        let mut body = json!({
            "model": request.model,
            "max_tokens": request.max_tokens,
            "messages": messages,
            "tools": tools,
            "stream": true,
        });
        if !request.system.is_empty() {
            body["system"] = json!([{
                "type": "text",
                "text": request.system,
                "cache_control": ephemeral(),
            }]);
        }
        if let Some(effort) = request.reasoning_effort {
            body["output_config"] = json!({"effort": effort.label()});
        }
        body
    }
}

/// The cache breakpoint marker.
fn ephemeral() -> Value {
    json!({"type": "ephemeral"})
}

/// Put a cache breakpoint on the newest content block that can carry one.
///
/// An empty text block cannot, so it is skipped.
fn mark_last_block(messages: &mut [Value]) {
    let Some(blocks) = messages
        .last_mut()
        .and_then(|message| message.get_mut("content"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    if let Some(block) = blocks.iter_mut().rev().find(|block| {
        block.get("type").and_then(Value::as_str) != Some("text")
            || block
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty())
    }) {
        block["cache_control"] = ephemeral();
    }
}

fn encode_message(message: &Message) -> Value {
    let images: Vec<Value> = message
        .images
        .iter()
        .map(|image| {
            json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": image.media_type.as_str(),
                    "data": image.base64(),
                },
            })
        })
        .collect();
    let blocks: Vec<Value> = match message.role {
        Role::Tool => vec![json!({
            "type": "tool_result",
            "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
            // A tool result carries text and any image the tool produced.
            "content": if images.is_empty() {
                Value::String(message.content.clone())
            } else {
                let mut blocks = Vec::with_capacity(images.len() + 1);
                if !message.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": message.content}));
                }
                blocks.extend(images);
                Value::Array(blocks)
            },
        })],
        Role::Assistant => {
            let mut blocks = Vec::with_capacity(message.tool_calls.len() + 1);
            if !message.content.is_empty() {
                blocks.push(json!({"type": "text", "text": message.content}));
            }
            blocks.extend(message.tool_calls.iter().map(|call| {
                json!({
                    "type": "tool_use",
                    "id": call.id,
                    "name": call.name,
                    "input": serde_json::from_str::<Value>(&call.arguments)
                        .unwrap_or_else(|_| json!({})),
                })
            }));
            blocks
        }
        Role::User => {
            // A text-only message keeps the single-block shape it has always
            // had, including an empty one; images add blocks beside it.
            if message.images.is_empty() {
                vec![json!({"type": "text", "text": message.content})]
            } else {
                let mut blocks = Vec::with_capacity(message.images.len() + 1);
                if !message.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": message.content}));
                }
                blocks.extend(images);
                blocks
            }
        }
    };
    let role = if message.role == Role::Assistant {
        "assistant"
    } else {
        "user"
    };
    json!({"role": role, "content": blocks})
}

impl Provider for AnthropicProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let url = format!("{}/v1/messages", self.base_url);
        let body = self.body(&request);
        let client = self.client.clone();
        let key = self.api_key.clone();
        let name = self.name.clone();
        let retry = self.retry;
        let model = request.model.clone();
        let inactivity = self.inactivity;

        let response = async move {
            sse::send_with_retries(name.as_str(), &model, retry, move || {
                Ok(client
                    .post(&url)
                    .header("x-api-key", &key)
                    .header("anthropic-version", API_VERSION)
                    .header("accept", "text/event-stream")
                    .json(&body))
            })
            .await
        };

        let parse_name = self.name.clone();
        let stream = futures_util::stream::once(response).flat_map(move |response| {
            let parse_name = parse_name.clone();
            match response {
                Ok(response) => {
                    let mut state = ParseState::default();
                    sse::stream_events_with_timeout(
                        parse_name.clone(),
                        response,
                        move |event| state.parse(&parse_name, event),
                        inactivity,
                    )
                }
                Err(e) => {
                    let stream: BoxStream<'static, Result<StreamEvent, ProviderError>> =
                        Box::pin(futures_util::stream::once(async move { Err(e) }));
                    stream
                }
            }
        });
        Box::pin(stream)
    }
}

#[derive(Debug, Default)]
struct ParseState {
    input_tokens: u64,
    stop: Option<StopReason>,
}

impl ParseState {
    fn parse(
        &mut self,
        provider: &str,
        event: SseEvent,
    ) -> Result<Vec<StreamEvent>, ProviderError> {
        let value: Value =
            serde_json::from_str(&event.data).map_err(|e| ProviderError::Decode {
                provider: provider.to_owned(),
                detail: format!(
                    "{}: {}",
                    e,
                    event.data.chars().take(120).collect::<String>()
                ),
            })?;
        let kind = event
            .event
            .as_deref()
            .or_else(|| value.get("type").and_then(Value::as_str))
            .unwrap_or_default();
        match kind {
            "message_start" => {
                // Cached prompt tokens are reported apart from the rest; the
                // context the model read is all three together.
                if let Some(usage) = value.get("message").and_then(|m| m.get("usage")) {
                    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
                    self.input_tokens = count("input_tokens")
                        + count("cache_read_input_tokens")
                        + count("cache_creation_input_tokens");
                }
                Ok(Vec::new())
            }
            "content_block_start" => {
                let Some(block) = value.get("content_block") else {
                    return Ok(Vec::new());
                };
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    return Ok(Vec::new());
                }
                Ok(vec![StreamEvent::ToolCallDelta {
                    index: value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
                    id: block.get("id").and_then(Value::as_str).map(str::to_owned),
                    name: block.get("name").and_then(Value::as_str).map(str::to_owned),
                    arguments: String::new(),
                }])
            }
            "content_block_delta" => {
                let Some(delta) = value.get("delta") else {
                    return Ok(Vec::new());
                };
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => Ok(delta
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                        .map(|t| vec![StreamEvent::TextDelta(t.to_owned())])
                        .unwrap_or_default()),
                    Some("input_json_delta") => Ok(vec![StreamEvent::ToolCallDelta {
                        index: value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
                        id: None,
                        name: None,
                        arguments: delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    }]),
                    _ => Ok(Vec::new()),
                }
            }
            "message_delta" => {
                if let Some(reason) = value
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.stop = Some(match reason {
                        "end_turn" | "stop_sequence" => StopReason::EndTurn,
                        "tool_use" => StopReason::ToolUse,
                        "max_tokens" => StopReason::MaxTokens,
                        other => StopReason::Other(other.to_owned()),
                    });
                }
                let output = value
                    .get("usage")
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                Ok(vec![StreamEvent::Usage(Usage {
                    input_tokens: self.input_tokens,
                    output_tokens: output,
                })])
            }
            "message_stop" => Ok(vec![StreamEvent::Done(
                self.stop.clone().unwrap_or(StopReason::EndTurn),
            )]),
            "error" => {
                let error = value.get("error");
                let message = error
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("stream error")
                    .to_owned();
                // An overload or a transient server fault mid-stream is the
                // same answer the status line would have given; keeping it an
                // HTTP error lets the caller retry when nothing was shown yet.
                let status = match error.and_then(|e| e.get("type")).and_then(Value::as_str) {
                    Some("overloaded_error") => Some(529),
                    Some("api_error") => Some(500),
                    Some("rate_limit_error") => Some(429),
                    Some("request_too_large") => Some(413),
                    _ => None,
                };
                Err(match status {
                    Some(status) => ProviderError::Http {
                        provider: provider.to_owned(),
                        status,
                        body: message,
                    },
                    None => ProviderError::Decode {
                        provider: provider.to_owned(),
                        detail: message,
                    },
                })
            }
            _ => Ok(Vec::new()),
        }
    }
}
