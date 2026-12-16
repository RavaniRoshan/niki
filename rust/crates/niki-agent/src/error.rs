use niki_provider::ProviderError;

/// Why a turn could not finish.
///
/// A tool failure is not an error here: it becomes a tool result the model can
/// react to. Only failures that end the run surface as an `AgentError`.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// The model request failed, or its stream broke mid-turn.
    #[error("provider {provider} failed: {source}")]
    Provider {
        /// Provider name, so the message says which endpoint failed (RULES.md 5).
        provider: String,
        /// The transport or decode failure.
        #[source]
        source: ProviderError,
    },
    /// A `UserPromptSubmit` hook stopped the prompt before the model saw it.
    ///
    /// The session is not aborted: the caller shows the reason and waits for
    /// the next prompt.
    #[error("hook stopped the prompt: {reason}")]
    HookBlocked {
        /// The handler's reason, already worded for the person.
        reason: String,
    },
}

impl AgentError {
    /// This error with every registered credential value redacted.
    ///
    /// A provider can echo an API key back in a failed response body; the
    /// message a person reads, a screen shows, or an export stores must not
    /// carry it.
    #[must_use]
    pub fn redacted(self) -> Self {
        let clean = niki_exec::redact_secrets;
        match self {
            Self::Provider { provider, source } => Self::Provider {
                provider: clean(&provider),
                source: match source {
                    ProviderError::Http {
                        provider,
                        status,
                        body,
                    } => ProviderError::Http {
                        provider: clean(&provider),
                        status,
                        body: clean(&body),
                    },
                    ProviderError::Transport { provider, detail } => ProviderError::Transport {
                        provider: clean(&provider),
                        detail: clean(&detail),
                    },
                    ProviderError::Decode { provider, detail } => ProviderError::Decode {
                        provider: clean(&provider),
                        detail: clean(&detail),
                    },
                    ProviderError::MissingKey { provider, var } => ProviderError::MissingKey {
                        provider: clean(&provider),
                        var: clean(&var),
                    },
                    ProviderError::ImagesRejected { provider, model } => {
                        ProviderError::ImagesRejected {
                            provider: clean(&provider),
                            model: clean(&model),
                        }
                    }
                    ProviderError::Stream {
                        provider,
                        message,
                        retryable,
                    } => ProviderError::Stream {
                        provider: clean(&provider),
                        message: clean(&message),
                        retryable,
                    },
                },
            },
            Self::HookBlocked { reason } => Self::HookBlocked {
                reason: clean(&reason),
            },
        }
    }
}
