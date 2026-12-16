use niki_policy::Mode;
use niki_provider::{StopReason, Usage};

/// Something that happened during a turn, reported as it happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A piece of answer text, to append to the transcript.
    Text(String),
    /// A tool call the model asked for, before it runs.
    ToolStart {
        /// Tool name as the model wrote it.
        name: String,
        /// Arguments as the model sent them, still a JSON string.
        arguments: String,
    },
    /// The result of a tool call, after it ran or failed.
    ToolEnd {
        /// Tool name.
        name: String,
        /// Text handed back to the model.
        output: String,
        /// Whether dispatching the tool failed, not whether a process it ran
        /// exited zero. A command that ran and exited 1 dispatched fine, so
        /// this stays `false` and [`execution`](Self::ToolEnd::execution)
        /// carries the exit.
        is_error: bool,
        /// The process outcome, for a tool that ran a command.
        execution: Option<niki_tools::CommandOutcome>,
    },
    /// Token accounting for one model turn.
    Usage(Usage),
    /// A file a mutating tool changed, reported at the write boundary and
    /// before the tool's [`ToolEnd`](Self::ToolEnd).
    Mutation(niki_tools::FileMutation),
    /// A message the person should see but that does not end the turn: a hook
    /// warning, or a hook's `systemMessage`.
    Notice(String),
    /// The step budget ran out before the model stopped asking for tools.
    StepLimit {
        /// Steps already used.
        steps: u32,
    },
    /// The cancel handle was raised; the transcript is kept.
    Cancelled,
    /// A provider failure or truncated response interrupted the turn after at
    /// least one tool call had already run locally. The result may never have
    /// reached the model, so delivery is unknown; nothing is replayed.
    UnknownDelivery {
        /// Model turns taken before the failure.
        steps: u32,
        /// Tool calls that already ran and may have changed local state.
        tool_calls: usize,
        /// Why the provider response is unaccounted for.
        reason: String,
    },
}

/// One wording for an unknown delivery, shared by every interface.
#[must_use]
pub fn unknown_delivery_message(tool_calls: usize, reason: &str) -> String {
    let calls = if tool_calls == 1 {
        "1 tool call".to_owned()
    } else {
        format!("{tool_calls} tool calls")
    };
    format!(
        "unknown delivery: {calls} already ran locally, but the provider response \
         was not received ({}); their effects are kept and nothing was replayed",
        niki_exec::redact_secrets(reason)
    )
}

/// A gated action refused because no approver could collect consent.
///
/// Headless runs have nobody to ask; instead of silently refusing the action
/// the agent records it so the host can emit a structured blocked-action result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedAction {
    /// Tool name that asked for approval.
    pub tool: String,
    /// One-line label of the command, path or tool call.
    pub action: String,
    /// Approval mode that asked.
    pub mode: Mode,
    /// Why consent could not be collected.
    pub reason: &'static str,
}

/// What one [`Agent::run`](crate::Agent::run) call produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    /// The last answer text the model produced.
    pub text: String,
    /// Model turns taken.
    pub steps: u32,
    /// Tool calls executed.
    pub tool_calls: usize,
    /// Why the last model turn ended.
    pub stop: StopReason,
    /// Token usage for this run.
    pub usage: Usage,
}
