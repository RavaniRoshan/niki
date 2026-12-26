use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use futures_util::StreamExt;
use niki_hooks::{
    AgentOrigin, HookRunner, Notify, Outcome, PostToolUse, PreToolUse, ToolCall as HookToolCall,
    TurnEnd, UserPrompt,
};
use niki_policy::{
    AllowList, Decision, LocalCheckGate, Mode, ProgramAllow, WriteAccess, classify_local_check,
    decide,
};
use niki_provider::openai::ToolCallAssembler;
use niki_provider::{
    ChatRequest, Image, Message, Provider, ProviderError, ReasoningEffort, Role, StopReason,
    StreamEvent, ToolCall, ToolSpec, Usage,
};
use niki_tools::{Asker, CallOrigin, CommandOutcome, Registry, ToolContext, ToolOutput};
use serde_json::{Map, Value};

use crate::archive::{RECALL_TOOL, RecallTool};
use crate::context::{
    Compaction, ContextAudit, ContextReport, SessionUsage, audit_context, elide_tool_results,
    estimate_text_tokens, estimate_tokens, keep_from, repair_tool_pairs,
};
use crate::planner::{PLANNER_ROLE, planner_tool_forbidden};
use crate::{
    AgentError, AgentEvent, Approval, ApprovalRequest, Approver, Archive, CancelHandle,
    RequestAdmission, RunOutcome, Steering,
};

/// System prompt handed to the model when the caller sets none.
///
/// The environment section ([`crate::environment::describe`]) and the
/// project's instruction files are added after it.
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
You are Niki, a coding agent working in the user's workspace from their \
terminal. You read, search, edit and run code with the tools you are given, and \
a person can watch, review and redirect what you do while you work.

How to work:
- Understand before you change. Find the relevant code with grep and glob, read \
the files you will touch, and follow the conventions you find there: naming, \
error handling, test style, formatting.
- Make the smallest change that fully solves the request. Do not refactor, \
rename or reformat code you were not asked to touch, and do not add features \
nobody asked for.
- Edit with edit_file, copying old_string from the file. read_file shows line \
numbers before a tab; they are not part of the file. Use write_file only to \
create a file or to replace one entirely.
- After a change, run the project's own checks when they exist (tests, type \
checker, linter, build) and fix what you broke. If a check cannot run, say so \
rather than claiming it passed.
- Independent reads and searches can be requested together in one response; \
read_file, list_dir, grep and glob calls side by side run at the same time.
- Prefer non-interactive commands and flags that keep a program from waiting \
for input or paging. Start servers and watchers with background: true.
- Never run a destructive command (deleting data, rewriting git history, force \
pushing, dropping a database) unless the person asked for exactly that.
- Do not invent APIs, paths, versions or command output. Look in the workspace, \
or say what you could not confirm.
- If the request is ambiguous in a way that changes the result, ask one short \
question. Otherwise state the assumption you made and continue.

When you finish, answer briefly and plainly: what you changed, with file paths; \
what you verified and how; what you did not verify or left open. No preamble.";

/// Instruction sent with the older history to produce handoff notes.
///
/// The notes replace the turns they describe, and a later compaction folds
/// them again, so they are asked for in a fixed shape that can be carried
/// forward instead of summarised a second time.
pub(crate) const COMPACT_INSTRUCTION: &str = "\
Write handoff notes so another assistant can continue this work without the \
earlier messages. Use these headings, each with short bullet points, and leave \
out a heading that has nothing under it: Goal, Done, Decisions, Files, Open, \
Next. Keep exact file paths, commands, identifiers and error messages. If the \
conversation begins with earlier notes, carry them forward and update them \
instead of summarising them again. Do not add commentary.";

/// Instruction sent with the whole conversation to produce a recap for the
/// person, whether they are returning to it or still in it.
const RECAP_INSTRUCTION: &str = "\
Recap this conversation for the person in at most five sentences: what they \
asked for, what was done, and what is still open. Write plainly, name file \
paths where they matter, and add no commentary of your own.";

/// Bounds and identity for one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentConfig {
    /// Model identifier as the provider names it.
    pub model: String,
    /// System prompt sent with every request.
    pub system: String,
    /// Model turns allowed in one run.
    pub max_steps: u32,
    /// Upper bound on each answer.
    pub max_tokens: u32,
    /// The model's context window in tokens. `None` reads the published
    /// figure for the model's name ([`niki_provider::models::context_window`]);
    /// when that is unknown too, the conversation is shrunk only after the
    /// provider refuses it as too long.
    pub context_window: Option<u32>,
    /// Whether the system prompt ends with the environment section: the
    /// workspace root, the platform and shell, the date and the git branch.
    pub environment: bool,
    /// Reasoning effort to request, or the provider's own default when unset.
    pub reasoning_effort: Option<ReasoningEffort>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            system: DEFAULT_SYSTEM_PROMPT.to_owned(),
            max_steps: 40,
            max_tokens: 8_192,
            context_window: None,
            environment: true,
            reasoning_effort: None,
        }
    }
}

/// The turn loop over one provider, workspace and policy.
pub struct Agent {
    provider: Box<dyn Provider>,
    registry: Registry,
    ctx: ToolContext,
    config: AgentConfig,
    mode: Mode,
    allow: AllowList,
    /// Whether Auto may run guarded local checks unattended. Evaluated per
    /// command, so a trust grant recorded mid-session takes effect without
    /// rebuilding the agent. Defaults to asking.
    local_check_gate: Arc<dyn Fn() -> LocalCheckGate + Send + Sync>,
    /// Whether the file tools may write, independent of the mode.
    writes: WriteAccess,
    /// Actions the person allowed for the rest of this session. Cleared by
    /// [`Agent::clear_session_approvals`], never written to configuration.
    session_allow: SessionAllow,
    approver: Option<Approver>,
    hooks: Option<Arc<dyn HookRunner>>,
    notify: Option<NotifyTarget>,
    session_id: Option<String>,
    /// `(agent_id, parent_tool_use_id)` for a delegated child; `None` for the
    /// session's own agent.
    parent: Option<(String, String)>,
    cancel: CancelHandle,
    steering: Steering,
    /// Typed peer messages waiting for the next request boundary.
    peer_steering: Option<Steering>,
    /// The role requests are attributed to and the planner ceiling applies to.
    role: String,
    /// Token admission gate shared with the host, when one is installed.
    admission: Option<Arc<dyn RequestAdmission>>,
    messages: Vec<Message>,
    session: SessionUsage,
    last_usage: Usage,
    /// Messages the last request carried, so the provider's reported input
    /// count can be extended by what was added since. `None` after the
    /// history was shrunk, when that count no longer describes it.
    last_request_len: Option<usize>,
    /// The environment section, read once on first use.
    environment: OnceLock<String>,
    /// Whether this agent already said the server read less than it was sent.
    truncation_warned: bool,
    /// The window a provider's refusal showed, when it is below the known one.
    learned_window: Option<u32>,
    /// What compaction and shrinking took out of the conversation.
    archive: Archive,
    /// Actions refused because nobody could be asked for consent.
    blocked_actions: Vec<crate::BlockedAction>,
}

impl Agent {
    /// Build an agent. The default policy is [`Mode::Manual`] with an empty
    /// allow-list, so a shell command is refused until the caller opts in with
    /// [`Agent::with_policy`].
    #[must_use]
    pub fn new(provider: Box<dyn Provider>, ctx: ToolContext, config: AgentConfig) -> Self {
        Self {
            provider,
            registry: Registry::new(),
            ctx,
            config,
            mode: Mode::default(),
            allow: AllowList::parse(""),
            local_check_gate: Arc::new(|| LocalCheckGate::Ask),
            writes: WriteAccess::default(),
            session_allow: SessionAllow::default(),
            approver: None,
            hooks: None,
            notify: None,
            session_id: None,
            parent: None,
            cancel: CancelHandle::new(),
            steering: Steering::new(),
            peer_steering: None,
            role: crate::planner::CODER_ROLE.to_owned(),
            admission: None,
            messages: Vec::new(),
            session: SessionUsage::default(),
            last_usage: Usage::default(),
            last_request_len: None,
            environment: OnceLock::new(),
            truncation_warned: false,
            learned_window: None,
            archive: Archive::new(),
            blocked_actions: Vec::new(),
        }
    }

    /// Seed the conversation the next run continues.
    ///
    /// A resumed session supplies the user and assistant turns it already
    /// stored; the prompt passed to [`Agent::run`] is appended to them.
    #[must_use]
    pub fn with_history(mut self, messages: Vec<Message>) -> Self {
        self.messages = messages;
        self.offer_recall();
        self
    }

    /// The conversation the next run continues.
    #[must_use]
    pub fn history(&self) -> &[Message] {
        &self.messages
    }

    /// Gated actions refused because no approver could collect consent.
    #[must_use]
    pub fn blocked_actions(&self) -> &[crate::BlockedAction] {
        &self.blocked_actions
    }

    /// Replace the approval mode and shell allow-list.
    #[must_use]
    pub fn with_policy(mut self, mode: Mode, allow: AllowList) -> Self {
        self.mode = mode;
        self.allow = allow;
        self
    }

    /// Install the gate that lets Auto run guarded local checks unattended.
    ///
    /// A classified `cargo test`/`build`/`check`/`clippy`/`fmt` line builds or
    /// tests workspace code. The host opens the gate only for a trusted
    /// workspace or a verified restricted sandbox that confines the whole
    /// process tree; the default asks, so an agent built without a host
    /// policy never runs repository code on its own.
    #[must_use]
    pub fn with_local_check_gate(
        mut self,
        gate: impl Fn() -> LocalCheckGate + Send + Sync + 'static,
    ) -> Self {
        self.local_check_gate = Arc::new(gate);
        self
    }

    /// Decide separately whether the file tools may write.
    ///
    /// [`WriteAccess::Deny`] refuses `write_file` and `edit_file` in every
    /// mode, so a read-only session stays read-only even under YOLO. Shell
    /// commands follow the mode and the allow-list: a command is approved as a
    /// line, and the person deciding it can see what it does.
    #[must_use]
    pub fn with_writes(mut self, writes: WriteAccess) -> Self {
        self.writes = writes;
        self
    }

    /// Install the channel `request_user_input` uses to reach the person.
    ///
    /// Without one the tool reports to the model that no interactive user is
    /// attached and lists the options, so a headless run never waits.
    #[must_use]
    pub fn with_asker(mut self, asker: Arc<dyn Asker + Send + Sync>) -> Self {
        self.ctx = self.ctx.with_asker(asker);
        self
    }

    /// Install the registry `shell` gives a background command to.
    ///
    /// Without one the shell tool refuses `background`, so a headless run never
    /// starts work nobody can list or stop.
    #[must_use]
    pub fn with_processes(mut self, processes: Arc<niki_tools::Processes>) -> Self {
        self.ctx = self.ctx.with_processes(processes);
        self
    }

    /// Install the callback that answers [`Decision::Ask`].
    ///
    /// Without one the agent has nobody to ask and reports the request to the
    /// model as a refusal.
    #[must_use]
    pub fn with_approver(mut self, approver: Approver) -> Self {
        self.approver = Some(approver);
        self
    }

    /// Take steered lines from a screen while a turn is running.
    ///
    /// Whatever arrived is appended to the conversation before the next request
    /// the loop builds, so a person can add a thought without waiting for the
    /// turn to end or starting a second one.
    #[must_use]
    pub fn with_steering(mut self, steering: Steering) -> Self {
        self.steering = steering;
        self
    }

    /// Mark this agent as the read-only Planner peer.
    ///
    /// The registry is narrowed to the allowed evidence tools, the request
    /// advertises only those, and dispatch refuses any other name even if it
    /// reaches the registry another way.
    #[must_use]
    pub fn with_planner_role(mut self) -> Self {
        self.role = PLANNER_ROLE.to_owned();
        self.registry.retain_only(crate::planner::PLANNER_TOOLS);
        self
    }

    /// The role this agent's requests are attributed to.
    #[must_use]
    pub fn role(&self) -> &str {
        &self.role
    }

    /// Whether this agent is the read-only Planner.
    fn is_planner(&self) -> bool {
        self.role == PLANNER_ROLE
    }

    /// Install attributable peer messages delivered at request boundaries.
    #[must_use]
    pub fn with_peer_steering(mut self, peer: Steering) -> Self {
        self.peer_steering = Some(peer);
        self
    }

    /// Install the shared token admission gate for provider requests.
    #[must_use]
    pub fn with_admission(mut self, admission: Arc<dyn RequestAdmission>) -> Self {
        self.admission = Some(admission);
        self
    }

    /// Replace the admission gate on an agent already built.
    pub fn set_admission(&mut self, admission: Arc<dyn RequestAdmission>) {
        self.admission = Some(admission);
    }

    /// Install lifecycle hooks: `UserPromptSubmit` before a prompt and
    /// `PreToolUse` / `PostToolUse` around every tool call.
    ///
    /// Without a runner the loop behaves exactly as before, which is what the
    /// existing turn tests rely on.
    #[must_use]
    pub fn with_hooks(mut self, hooks: Arc<dyn HookRunner>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    /// Set the session id sent to hooks. Without one the payload omits it.
    #[must_use]
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Mark this agent as a delegated child: hooks then name it as
    /// `agent_id` and name the call that started it as `parent_tool_use_id`.
    #[must_use]
    pub fn with_parent(
        mut self,
        agent_id: impl Into<String>,
        parent_tool_use_id: impl Into<String>,
    ) -> Self {
        self.parent = Some((agent_id.into(), parent_tool_use_id.into()));
        self
    }

    /// The child identity hooks receive, when this agent is a child.
    fn agent_origin(&self) -> Option<AgentOrigin<'_>> {
        self.parent
            .as_ref()
            .map(|(agent_id, parent_tool_use_id)| AgentOrigin {
                agent_id,
                parent_tool_use_id,
            })
    }

    /// Run `notify` once when this agent's turn ends.
    ///
    /// `model` is the `provider:model` spec the host runs, which the payload
    /// carries as `model`. A child agent built without this method never
    /// notifies, so a subagent's turn is not announced.
    #[must_use]
    pub fn with_notify(mut self, notify: Arc<Notify>, model: impl Into<String>) -> Self {
        self.notify = Some(NotifyTarget {
            notify,
            model: model.into(),
        });
        self
    }

    /// Switch the approval mode mid-session, which is what the status bar's
    /// Shift+Tab does.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// Narrow or widen the file-write axis mid-session, which policy
    /// reconciliation does when a workspace restriction changes on resume.
    pub fn set_writes(&mut self, writes: WriteAccess) {
        self.writes = writes;
    }

    /// Drop every "allow for this session" rule.
    ///
    /// `/clear` and a new session call this. The shell allow-list parsed from
    /// configuration is left alone; only the rules the person added from the
    /// approval dialog go away.
    pub fn clear_session_approvals(&mut self) {
        self.session_allow = SessionAllow::default();
    }

    /// Replace the system prompt without touching the conversation.
    ///
    /// The next request carries it; history, usage and the session approvals
    /// stay as they were. `/init` uses this after writing `AGENTS.md`, so the
    /// model reads the new file without the session restarting.
    pub fn set_system(&mut self, system: impl Into<String>) {
        self.config.system = system.into();
    }

    /// Change the reasoning effort for the next request.
    pub fn set_effort(&mut self, effort: Option<ReasoningEffort>) {
        self.config.reasoning_effort = effort;
    }

    /// The reasoning effort currently requested, if any.
    #[must_use]
    pub fn reasoning_effort(&self) -> Option<ReasoningEffort> {
        self.config.reasoning_effort
    }

    /// The mode currently in force.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Replace the tool registry, for tests and for a host that adds tools.
    #[must_use]
    pub fn with_registry(mut self, registry: Registry) -> Self {
        self.registry = registry;
        self.offer_recall();
        self
    }

    /// Share `archive`, so what an earlier agent of the same session archived
    /// stays reachable after a host rebuilds the agent (a model switch).
    #[must_use]
    pub fn with_archive(mut self, archive: Archive) -> Self {
        self.archive = archive;
        self.offer_recall();
        self
    }

    /// The archive this agent writes to; cloning it shares it.
    #[must_use]
    pub fn archive(&self) -> Archive {
        self.archive.clone()
    }

    /// Register `recall` once there is something to recall. Until then the
    /// tool would only cost its schema on every request.
    ///
    /// A history whose notes point at `recall` (one restored after a restart,
    /// when the archive is gone) still gets the tool, so the call the notes
    /// suggest is answered with why there is nothing to read.
    fn offer_recall(&mut self) {
        let pointed = || {
            self.messages
                .iter()
                .any(|message| message.content.contains(ARCHIVED_MARK))
        };
        if (!self.archive.is_empty() || pointed()) && self.registry.get(RECALL_TOOL).is_none() {
            self.registry
                .register(RecallTool::new(self.archive.clone()));
        }
    }

    /// Attach the handle a UI thread cancels.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Self {
        self.cancel = cancel;
        self
    }

    /// The conversation so far: user, assistant and tool messages in order.
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Remove the newest user prompt and everything the turn produced after it.
    ///
    /// This is the history half of restoring a prompt to the composer: the view
    /// drops the row, this drops the messages, and leaving it at that would
    /// leave an answer with no question. Returns whether a prompt was removed.
    pub fn rewind_last_prompt(&mut self) -> bool {
        let Some(index) = self
            .messages
            .iter()
            .rposition(|message| message.role == Role::User)
        else {
            return false;
        };
        self.messages.truncate(index);
        self.last_request_len = None;
        true
    }

    /// Token usage accumulated over every run of this agent.
    #[must_use]
    pub fn usage(&self) -> Usage {
        Usage {
            input_tokens: self.session.input_tokens,
            output_tokens: self.session.output_tokens,
        }
    }

    /// Tokens and steps accumulated over every run of this agent.
    #[must_use]
    pub fn session_usage(&self) -> SessionUsage {
        self.session
    }

    /// The conversation's size, the last reported usage, and the session's
    /// step count.
    #[must_use]
    pub fn context_report(&self) -> ContextReport {
        ContextReport {
            messages: self.messages.len(),
            estimated_tokens: estimate_tokens(&self.messages),
            last_input_tokens: self.last_usage.input_tokens,
            last_output_tokens: self.last_usage.output_tokens,
            steps: self.session.steps,
        }
    }

    /// Audit what the next request would inject: the system prompt, the
    /// registry's tool schemas and the conversation, each estimated in tokens.
    ///
    /// The registry audited is the one this agent dispatches through, so the
    /// figures describe the request the turn loop would actually build.
    #[must_use]
    pub fn context_audit(&self) -> ContextAudit {
        audit_context(&self.system_text(), &self.messages, &self.registry)
    }

    /// The effective capability per action class, from the same policy parts
    /// the gate enforces.
    ///
    /// Discovery and invocation read one matrix: a tool offered in a request
    /// is one the gate would admit or the person could approve, and a tool the
    /// policy refuses (`--read-only`'s file mutators) is not offered at all.
    #[must_use]
    pub fn capability_matrix(
        &self,
    ) -> std::collections::BTreeMap<niki_policy::ActionClass, niki_policy::Capability> {
        niki_policy::capability_matrix(self.mode, self.writes, &self.allow)
    }

    /// Run one prompt to completion.
    ///
    /// Every event is passed to `on_event` as it happens. A provider failure
    /// ends the run with an error; a tool failure becomes a tool result the
    /// model sees. A cancelled or over-budget run returns a normal outcome with
    /// the transcript kept.
    ///
    /// With a hook runner installed, `UserPromptSubmit` runs before the model
    /// sees the prompt; a blocking verdict returns [`AgentError::HookBlocked`]
    /// and the prompt is not sent. `PreToolUse` and `PostToolUse` run around
    /// every tool call; a blocked call returns the handler's reason as the tool
    /// result, and hook context is appended to the result (or to the prompt).
    /// A hook that cannot run is a [`AgentEvent::Notice`], never an error.
    ///
    /// Lines handed in through [`Agent::with_steering`] while the run is in
    /// flight join the conversation before the next request, and a line that
    /// arrives just as the model stops keeps the turn going for one more step.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::Provider`] when the model request or its stream
    /// fails, and [`AgentError::HookBlocked`] when a `UserPromptSubmit` hook
    /// stops the prompt.
    pub async fn run<F>(
        &mut self,
        prompt: impl Into<String>,
        on_event: &mut F,
    ) -> Result<RunOutcome, AgentError>
    where
        F: FnMut(&AgentEvent),
    {
        self.run_with_images(prompt, Vec::new(), on_event).await
    }

    /// Run one turn with images the prompt refers to.
    ///
    /// The images ride on the same user message as the text, so the model reads
    /// them together. Hooks see the text only, which is what a `UserPromptSubmit`
    /// hook is written against.
    ///
    /// # Errors
    ///
    /// The same failures as [`Agent::run`].
    pub async fn run_with_images<F>(
        &mut self,
        prompt: impl Into<String>,
        images: Vec<Image>,
        on_event: &mut F,
    ) -> Result<RunOutcome, AgentError>
    where
        F: FnMut(&AgentEvent),
    {
        let prompt = prompt.into();
        self.blocked_actions.clear();
        let _ = self.drain_steering();
        let _ = self.drain_peer_steering();
        let prompt_outcome = self.run_prompt_hooks(&prompt, on_event);
        self.messages.push(Message::user_with_images(
            prompt_with_context(prompt, &prompt_outcome.context),
            images,
        ));
        if let Some(reason) = prompt_outcome.blocked {
            return Err(AgentError::HookBlocked { reason }.redacted());
        }

        let cancel = self.cancel.clone();
        let mut steps = 0u32;
        let mut tool_calls = 0usize;
        let mut last_text = String::new();
        let mut run_usage = Usage::default();
        let stop;

        'outer: loop {
            if self.cancel.is_cancelled() {
                on_event(&AgentEvent::Cancelled);
                stop = StopReason::Other("cancelled".to_owned());
                break 'outer;
            }
            if steps >= self.config.max_steps {
                on_event(&AgentEvent::StepLimit { steps });
                stop = StopReason::Other(format!("step limit {steps} reached"));
                break 'outer;
            }
            steps += 1;
            let _ = self.drain_steering();
            let _ = self.drain_peer_steering();

            // A history rebuilt from a store, or cut by a cancel, may hold a
            // call with no result; no provider accepts that shape.
            let _ = repair_tool_pairs(&mut self.messages);
            self.fit_context(on_event).await;

            let mut retries = 0u32;
            let mut shrunk = false;
            let (turn_text, calls, stop_reason) = loop {
                let request = self.request(
                    self.messages.clone(),
                    tool_specs(&self.registry, &|name| {
                        (self.writes.is_denied() && self.is_write_tool(name))
                            || (self.is_planner() && planner_tool_forbidden(name))
                    }),
                );
                let expected =
                    audit_context(&request.system, &self.messages, &self.registry).total_tokens();
                let admission = self.admission.clone();
                let ticket = match &admission {
                    Some(gate) => match gate.admit(
                        &self.role,
                        u64::try_from(expected).unwrap_or(u64::MAX),
                        u64::from(self.config.max_tokens),
                    ) {
                        Ok(ticket) => Some(ticket),
                        Err(reason) => {
                            on_event(&AgentEvent::Notice(format!(
                                "request refused by token admission: {reason}"
                            )));
                            stop = StopReason::Other("admission refused".to_owned());
                            break 'outer;
                        }
                    },
                    None => None,
                };
                let mut reported: Option<Usage> = None;
                self.last_request_len = Some(self.messages.len());
                let mut turn_text = String::new();
                let mut assembler = ToolCallAssembler::default();
                let mut stop_reason = StopReason::EndTurn;
                // Whether anything reached the person; after that a retry
                // would show the same text twice.
                let mut shown = false;
                // Whether the response began. A failure before that already
                // went through the client's own connection retries.
                let mut started = false;
                let mut stream = self.provider.stream(request);
                let failure = loop {
                    let next = tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            if let (Some(gate), Some(ticket)) = (admission.as_ref(), ticket) {
                                gate.settle(ticket, reported);
                            }
                            on_event(&AgentEvent::Cancelled);
                            stop = StopReason::Other("cancelled".to_owned());
                            break 'outer;
                        }
                        next = stream.next() => next,
                    };
                    let Some(event) = next else { break None };
                    started |= event.is_ok();
                    match event {
                        Err(source) => break Some(source),
                        Ok(StreamEvent::TextDelta(delta)) => {
                            shown = true;
                            turn_text.push_str(&delta);
                            on_event(&AgentEvent::Text(delta));
                        }
                        Ok(StreamEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments,
                        }) => {
                            shown = true;
                            assembler.push(index, id, name, &arguments);
                        }
                        Ok(StreamEvent::Usage(usage)) => {
                            reported = Some(usage);
                            run_usage.input_tokens += usage.input_tokens;
                            run_usage.output_tokens += usage.output_tokens;
                            self.session.input_tokens += usage.input_tokens;
                            self.session.output_tokens += usage.output_tokens;
                            self.last_usage = usage;
                            on_event(&AgentEvent::Usage(usage));
                        }
                        Ok(StreamEvent::Done(reason)) => {
                            // The usage chunk follows the finish reason, so the
                            // stream is read to its end before the turn closes.
                            stop_reason = reason;
                        }
                    }
                };
                drop(stream);
                if let (Some(gate), Some(ticket)) = (admission.as_ref(), ticket) {
                    gate.settle(ticket, reported);
                }
                let Some(source) = failure else {
                    if let Some(usage) = reported {
                        self.check_truncation(expected, usage, on_event);
                    }
                    break (turn_text, assembler.finish(), stop_reason);
                };
                if !shown && !shrunk && source.is_context_overflow() {
                    shrunk = true;
                    on_event(&AgentEvent::Notice(
                        "the conversation is too long for the model; shrinking it and retrying"
                            .to_owned(),
                    ));
                    self.learn_window(source.stated_context_limit(), expected, on_event);
                    let limit = self.context_limit().unwrap_or(0);
                    self.shrink(on_event, limit, true).await;
                    continue;
                }
                let overloaded = matches!(source, ProviderError::Http { status: 529, .. });
                // An error frame means the server accepted the request and
                // then refused what the model wrote, so the request itself
                // was never retried by the client.
                let began = started || matches!(source, ProviderError::Stream { .. });
                if !shown
                    && (began || overloaded)
                    && retries < STREAM_RETRIES
                    && niki_provider::retry::is_retryable(&source)
                {
                    retries += 1;
                    let wait = retry_wait(retries);
                    let reason = niki_exec::redact_secrets(&source.to_string());
                    on_event(&AgentEvent::Notice(format!(
                        "{reason}; retrying in {}s",
                        wait.as_secs()
                    )));
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            on_event(&AgentEvent::Cancelled);
                            stop = StopReason::Other("cancelled".to_owned());
                            break 'outer;
                        }
                        () = tokio::time::sleep(wait) => {}
                    }
                    continue;
                }
                // A failed turn is announced like a finished one, with
                // `error` as the reason. When tools already ran, the model
                // never acknowledged their results: say so before failing.
                if tool_calls > 0 {
                    on_event(&AgentEvent::UnknownDelivery {
                        steps,
                        tool_calls,
                        reason: niki_exec::redact_secrets(&source.to_string()),
                    });
                }
                self.fire_turn_end("error", steps, tool_calls, &last_text);
                return Err(AgentError::Provider {
                    provider: self.provider.name().to_owned(),
                    source,
                }
                .redacted());
            };

            self.messages.push(Message {
                role: Role::Assistant,
                content: turn_text.clone(),
                images: Vec::new(),
                tool_calls: calls.clone(),
                tool_call_id: None,
            });
            last_text = turn_text;

            if calls.is_empty() {
                let steered = self.drain_steering();
                let peer = self.drain_peer_steering();
                if steered || peer {
                    continue 'outer;
                }
                stop = stop_reason;
                break 'outer;
            }

            let mut index = 0;
            while index < calls.len() {
                if cancel.is_cancelled() {
                    self.answer_unfinished(&calls[index..]);
                    on_event(&AgentEvent::Cancelled);
                    stop = StopReason::Other("cancelled".to_owned());
                    break 'outer;
                }
                let end = self.parallel_end(&calls, index);
                if end - index > 1 {
                    // Reads that change nothing run side by side; their events
                    // are reported in order once all of them are back, so a
                    // view pairs every start with its own end.
                    let batch = &calls[index..end];
                    let runs = tokio::select! {
                        biased;
                        () = cancel.cancelled() => None,
                        runs = futures_util::future::join_all(
                            batch.iter().map(|call| self.execute_ungated(call)),
                        ) => Some(runs),
                    };
                    let Some(runs) = runs else {
                        self.answer_unfinished(&calls[index..]);
                        on_event(&AgentEvent::Cancelled);
                        stop = StopReason::Other("cancelled".to_owned());
                        break 'outer;
                    };
                    for (call, run) in batch.iter().zip(runs) {
                        on_event(&AgentEvent::ToolStart {
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        });
                        self.finish_call(call, run, on_event);
                        tool_calls += 1;
                    }
                    index = end;
                    continue;
                }
                let call = &calls[index];
                on_event(&AgentEvent::ToolStart {
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });
                let run = tokio::select! {
                    biased;
                    () = cancel.cancelled() => None,
                    run = self.execute(call) => Some(run),
                };
                let Some(run) = run else {
                    self.answer_unfinished(&calls[index..]);
                    on_event(&AgentEvent::Cancelled);
                    stop = StopReason::Other("cancelled".to_owned());
                    break 'outer;
                };
                self.finish_call(call, run, on_event);
                tool_calls += 1;
                index += 1;
            }
        }

        // A line steered in as the model stopped has no request to join; keep
        // it in the history so the next turn reads it in the order it was typed.
        let _ = self.drain_steering();
        let _ = self.drain_peer_steering();
        self.session.steps += steps;
        // A run that was stopped before its first model turn (a prompt blocked
        // by a hook, or a cancel that arrived immediately) is not a finished
        // turn, so it is not announced.
        if steps > 0 {
            self.fire_turn_end(reason_label(&stop), steps, tool_calls, &last_text);
        }
        Ok(RunOutcome {
            text: last_text,
            steps,
            tool_calls,
            stop,
            usage: run_usage,
        })
    }

    /// Fold the turns older than the last `keep_last` into one summary.
    ///
    /// The older messages and a fixed instruction are sent to `provider`, and
    /// their answer replaces them as a single assistant message. The last
    /// `keep_last` turns stay verbatim; a turn starts at a user message, and a
    /// summary a previous compaction left counts as one. When there is nothing
    /// older to fold, or the answer is empty, the history is unchanged and
    /// [`Compaction::default`] is returned. A provider error leaves the history
    /// unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::Provider`] when the summarising request or its
    /// stream fails.
    pub async fn compact(
        &mut self,
        provider: &dyn Provider,
        keep_last: usize,
    ) -> Result<Compaction, AgentError> {
        let split = keep_from(&self.messages, keep_last);
        if split == 0 {
            return Ok(Compaction::default());
        }

        let mut request_messages = self.messages[..split].to_vec();
        request_messages.push(Message::user(COMPACT_INSTRUCTION));
        let request = self.request(request_messages, Vec::new());
        let (summary, usage) =
            summarise(provider, request)
                .await
                .map_err(|source| AgentError::Provider {
                    provider: provider.name().to_owned(),
                    source,
                })?;
        self.count_side_request(usage);
        Ok(self.apply_summary(split, &summary))
    }

    /// Replace `messages[..split]` with `summary`, unless it is empty.
    fn apply_summary(&mut self, split: usize, summary: &str) -> Compaction {
        let summary = summary.trim();
        if summary.is_empty() {
            return Compaction::default();
        }
        let content = format!(
            "Summary of the earlier conversation:\n\n{summary}\n\n{}",
            archived_note(split)
        );
        let summary_tokens = estimate_text_tokens(&content);
        self.replace_older(split, content);
        Compaction {
            replaced: split,
            summary_tokens,
        }
    }

    /// Add a request that is not a model turn (a summary, a recap) to the
    /// session's spending. Its input count says nothing about the history, so
    /// the next budget check estimates instead of extending it.
    fn count_side_request(&mut self, usage: Usage) {
        self.session.input_tokens += usage.input_tokens;
        self.session.output_tokens += usage.output_tokens;
        self.last_usage = usage;
        self.last_request_len = None;
    }

    /// Ask the provider to recap where the conversation stands, without
    /// changing it.
    ///
    /// The whole history goes, with a closing instruction; the answer is text
    /// for the person, so nothing is added to the messages and nothing is
    /// folded. An empty history answers an empty string without a request.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::Provider`] when the stream fails.
    pub async fn recap(&mut self, provider: &dyn Provider) -> Result<String, AgentError> {
        if self.messages.is_empty() {
            return Ok(String::new());
        }
        let mut request_messages = self.messages.clone();
        request_messages.push(Message::user(RECAP_INSTRUCTION));
        let request = self.request(request_messages, Vec::new());
        let (summary, usage) =
            summarise(provider, request)
                .await
                .map_err(|source| AgentError::Provider {
                    provider: provider.name().to_owned(),
                    source,
                })?;
        self.count_side_request(usage);
        Ok(summary.trim().to_owned())
    }

    /// Fold the turns older than the last `keep_last` without a model.
    ///
    /// The older messages become one assistant message that records how many
    /// were dropped, so the model still sees that the conversation was
    /// compacted. This is the fallback for a session with no provider to ask.
    /// When there is nothing older to fold the history is unchanged.
    pub fn compact_without_model(&mut self, keep_last: usize) -> Compaction {
        let split = keep_from(&self.messages, keep_last);
        if split == 0 {
            return Compaction::default();
        }
        let content = match split {
            1 => "1 earlier message was dropped to keep the context small; \
                  the conversation continues from here."
                .to_owned(),
            count => format!(
                "{count} earlier messages were dropped to keep the context small; \
                 the conversation continues from here."
            ),
        };
        let content = format!("{content} {}", archived_note(split));
        let summary_tokens = estimate_text_tokens(&content);
        self.replace_older(split, content);
        Compaction {
            replaced: split,
            summary_tokens,
        }
    }

    fn replace_older(&mut self, split: usize, content: String) {
        for (index, message) in self.messages[..split].iter().enumerate() {
            self.archive.push_message(message, &self.messages[..index]);
        }
        self.offer_recall();
        let mut messages = Vec::with_capacity(self.messages.len() - split + 1);
        messages.push(Message::assistant(content));
        messages.extend_from_slice(&self.messages[split..]);
        self.messages = messages;
        self.last_request_len = None;
    }

    /// The system text a request carries: the configured prompt, then the
    /// environment section when it is enabled.
    fn system_text(&self) -> String {
        if !self.config.environment {
            return self.config.system.clone();
        }
        let environment = self
            .environment
            .get_or_init(|| crate::environment::describe(&self.ctx.root));
        if self.config.system.is_empty() {
            return environment.clone();
        }
        format!("{}\n\n{environment}", self.config.system)
    }

    /// A request to this agent's model with `messages` and `tools`.
    fn request(&self, messages: Vec<Message>, tools: Vec<ToolSpec>) -> ChatRequest {
        ChatRequest {
            model: self.config.model.clone(),
            system: self.system_text(),
            messages,
            tools,
            max_tokens: self.config.max_tokens,
            reasoning_effort: self.config.reasoning_effort,
        }
    }

    /// The window a provider refusal taught this agent, when it is smaller
    /// than the configured or published one.
    ///
    /// It lasts as long as the agent: a host that switches models builds a new
    /// agent, which starts from the published figure again.
    #[must_use]
    pub fn learned_window(&self) -> Option<u32> {
        self.learned_window
    }

    /// The model's context window: the configured or published figure, or the
    /// smaller window a refusal showed.
    fn context_window(&self) -> Option<u32> {
        let known = self
            .config
            .context_window
            .or_else(|| niki_provider::models::context_window(&self.config.model));
        match (known, self.learned_window) {
            (Some(known), Some(learned)) => Some(known.min(learned)),
            (known, learned) => known.or(learned),
        }
    }

    /// Lower the window after a refusal of a request of about `refused`
    /// tokens. A stated window is taken as it is; without one the refused size
    /// is an upper bound. A window is never raised, and one that would leave
    /// no room for the answer is ignored.
    fn learn_window<F>(&mut self, stated: Option<u32>, refused: usize, on_event: &mut F)
    where
        F: FnMut(&AgentEvent),
    {
        let candidate = stated.unwrap_or_else(|| u32::try_from(refused).unwrap_or(u32::MAX));
        if candidate <= self.config.max_tokens {
            return;
        }
        if self
            .context_window()
            .is_some_and(|window| window <= candidate)
        {
            return;
        }
        self.learned_window = Some(candidate);
        on_event(&AgentEvent::Notice(format!(
            "context: {} refused a request of about {refused} tokens; using {candidate} as \
             this model's window from now on",
            self.provider.name()
        )));
    }

    /// The prompt size above which the conversation is shrunk before a
    /// request: four fifths of what the window leaves after the answer.
    fn context_limit(&self) -> Option<usize> {
        let window = self.context_window()?;
        let room = usize::try_from(window)
            .unwrap_or(usize::MAX)
            .saturating_sub(self.config.max_tokens as usize);
        Some(room / 5 * 4)
    }

    /// The best available estimate of the next request's prompt tokens.
    ///
    /// The provider's count for the last request, plus an estimate of what was
    /// added since, is closer than a character count of everything; when there
    /// is no such count the estimate covers the system prompt, the tool
    /// schemas and the conversation. The larger of the two is used.
    fn estimated_prompt(&self) -> usize {
        let estimate =
            audit_context(&self.system_text(), &self.messages, &self.registry).total_tokens();
        let reported = match self.last_request_len {
            Some(len) if len <= self.messages.len() && self.last_usage.input_tokens > 0 => {
                usize::try_from(self.last_usage.input_tokens).unwrap_or(usize::MAX)
                    + estimate_tokens(&self.messages[len..])
            }
            _ => 0,
        };
        estimate.max(reported)
    }

    /// Shrink the conversation before a request that would not fit.
    async fn fit_context<F>(&mut self, on_event: &mut F)
    where
        F: FnMut(&AgentEvent),
    {
        let Some(limit) = self.context_limit() else {
            return;
        };
        if self.estimated_prompt() > limit {
            self.shrink(on_event, limit, false).await;
        }
    }

    /// Make the conversation smaller, cheapest step first, and say what was
    /// done.
    ///
    /// Older tool output goes first: the model has read it, and the call and
    /// its result stay in place. Then the turns before the current one are
    /// summarised through this agent's provider. Last, all but the newest tool
    /// result are cleared. `forced` runs every step, for a request the
    /// provider already refused; otherwise each step runs only while the
    /// estimate is above `limit`.
    async fn shrink<F>(&mut self, on_event: &mut F, limit: usize, forced: bool)
    where
        F: FnMut(&AgentEvent),
    {
        // A steer handed in while the failing request was on the wire is the
        // latest intent; put it in the history before folding so the rebuild
        // keeps it verbatim and the retried request answers it.
        let _ = self.drain_steering();
        let before = self.estimated_prompt();
        let over = |agent: &Self| forced || agent.estimated_prompt() > limit;
        let mut done = Vec::new();

        let elided =
            elide_tool_results(&mut self.messages, KEEP_RECENT_RESULTS, Some(&self.archive));
        self.offer_recall();
        if elided > 0 {
            self.last_request_len = None;
            done.push(format!("cleared {}", plural(elided, "older tool result")));
        }
        if over(self) {
            match self.fold_older(1).await {
                Ok(compaction) if compaction.replaced > 0 => done.push(format!(
                    "summarised {}",
                    plural(compaction.replaced, "earlier message")
                )),
                Ok(_) => {}
                Err(error) => done.push(format!("could not summarise earlier turns ({error})")),
            }
        }
        if over(self) {
            let more = elide_tool_results(&mut self.messages, 1, Some(&self.archive));
            self.offer_recall();
            if more > 0 {
                self.last_request_len = None;
                done.push(format!("cleared {}", plural(more, "more tool result")));
            }
        }
        if done.is_empty() {
            return;
        }
        on_event(&AgentEvent::Notice(format!(
            "context: {} (about {before} to {} tokens)",
            done.join("; "),
            self.estimated_prompt()
        )));
    }

    /// Summarise the turns older than the last `keep_last` through this
    /// agent's own provider.
    async fn fold_older(&mut self, keep_last: usize) -> Result<Compaction, ProviderError> {
        let split = keep_from(&self.messages, keep_last);
        if split == 0 {
            return Ok(Compaction::default());
        }
        let mut request_messages = self.messages[..split].to_vec();
        request_messages.push(Message::user(COMPACT_INSTRUCTION));
        let request = self.request(request_messages, Vec::new());
        let (summary, usage) = summarise(self.provider.as_ref(), request).await?;
        self.count_side_request(usage);
        Ok(self.apply_summary(split, &summary))
    }

    /// Say once when the provider reports reading far less than it was sent.
    ///
    /// A local server can run a model with a smaller context than the request
    /// needs and drop the overflow without an error (Ollama's default is 4,096
    /// tokens); the model then answers without its instructions or the
    /// earlier turns. The provider's own input count shows it: less than half
    /// of the estimate is not a tokeniser difference.
    fn check_truncation<F>(&mut self, expected: usize, usage: Usage, on_event: &mut F)
    where
        F: FnMut(&AgentEvent),
    {
        let read = usize::try_from(usage.input_tokens).unwrap_or(usize::MAX);
        if self.truncation_warned
            || !self.provider.may_truncate_silently()
            || read == 0
            || expected < TRUNCATION_FLOOR
            || read * 2 >= expected
        {
            return;
        }
        self.truncation_warned = true;
        on_event(&AgentEvent::Notice(format!(
            "warning: {} read about {read} tokens of a request estimated at {expected}; the \
             server is likely running the model with a smaller context and dropping the rest. \
             For Ollama, start it with OLLAMA_CONTEXT_LENGTH=32768 (or more) and run the \
             model again",
            self.provider.name()
        )));
    }

    /// Give every call in `calls` a result saying it was cancelled, so the
    /// history stays a shape every provider accepts.
    fn answer_unfinished(&mut self, calls: &[ToolCall]) {
        for call in calls {
            self.messages.push(Message::tool_result(call, CANCELLED));
        }
    }

    /// The end of the run of calls starting at `start` that may execute
    /// together; `start + 1` when the call at `start` must run alone.
    fn parallel_end(&self, calls: &[ToolCall], start: usize) -> usize {
        let safe = |call: &ToolCall| {
            self.registry
                .get(&call.name)
                .is_some_and(|tool| tool.parallel_safe())
        };
        let mut end = start + 1;
        if !safe(&calls[start]) {
            return end;
        }
        while end < calls.len() && end - start < MAX_PARALLEL && safe(&calls[end]) {
            end += 1;
        }
        end
    }

    /// Report one finished call and add its result to the history.
    fn finish_call<F>(&mut self, call: &ToolCall, run: ToolRun, on_event: &mut F)
    where
        F: FnMut(&AgentEvent),
    {
        for notice in &run.notices {
            on_event(&AgentEvent::Notice(notice.clone()));
        }
        for mutation in &run.mutations {
            on_event(&AgentEvent::Mutation(mutation.clone()));
        }
        on_event(&AgentEvent::ToolEnd {
            name: call.name.clone(),
            output: run.output.clone(),
            is_error: run.is_error,
            execution: run.execution.clone(),
        });
        self.messages.push(Message::tool_result_with_images(
            call, run.output, run.images,
        ));
    }

    /// Append the lines steered since the last step and say whether any came.
    fn drain_steering(&mut self) -> bool {
        let pending = self.steering.take();
        let came = !pending.is_empty();
        for text in pending {
            self.messages.push(Message::user(text));
        }
        came
    }

    /// Append peer messages that arrived since the last step, attributed and
    /// delimited as typed data, so the next request reads each one once.
    fn drain_peer_steering(&mut self) -> bool {
        let Some(peer) = &self.peer_steering else {
            return false;
        };
        let pending = peer.take();
        let came = !pending.is_empty();
        for text in pending {
            self.messages.push(Message::user(text));
        }
        came
    }

    /// Announce a finished turn to the configured notify program, if any.
    fn fire_turn_end(&self, reason: &str, steps: u32, tool_calls: usize, answer: &str) {
        let Some(target) = &self.notify else {
            return;
        };
        target.notify.fire(&TurnEnd {
            session: self.session_id.as_deref(),
            model: &target.model,
            cwd: &self.ctx.root,
            reason,
            steps,
            tool_calls,
            answer,
        });
    }

    /// Run `UserPromptSubmit` and report what it asked for.
    fn run_prompt_hooks<F>(&self, prompt: &str, on_event: &mut F) -> Outcome
    where
        F: FnMut(&AgentEvent),
    {
        let Some(hooks) = &self.hooks else {
            return Outcome::default();
        };
        let outcome = hooks.user_prompt_submit(&UserPrompt {
            prompt,
            cwd: &self.ctx.root,
            session_id: self.session_id.as_deref(),
            agent: self.agent_origin(),
        });
        announce(&outcome, on_event);
        outcome
    }

    /// Run one call through the approval gate.
    async fn execute(&mut self, call: &ToolCall) -> ToolRun {
        let prepared = match self.prepare(call) {
            Ok(prepared) => prepared,
            Err(run) => return *run,
        };
        let gate = self.gate(&call.name, &prepared.args).await;
        self.invoke(call, prepared, gate).await
    }

    /// Run one call of a [`parallel_safe`](niki_tools::Tool::parallel_safe)
    /// tool. Such a tool never asks for approval and never writes, so the gate
    /// has nothing to decide and the call can share the agent with others.
    async fn execute_ungated(&self, call: &ToolCall) -> ToolRun {
        let prepared = match self.prepare(call) {
            Ok(prepared) => prepared,
            Err(run) => return *run,
        };
        self.invoke(call, prepared, Ok(())).await
    }

    /// Check the call names a tool, parse its arguments and run `PreToolUse`.
    /// A call that cannot go further is the error value: the run to report.
    fn prepare(&self, call: &ToolCall) -> Result<Prepared, Box<ToolRun>> {
        let mut notices = Vec::new();
        if self.is_planner() && planner_tool_forbidden(&call.name) {
            return Err(Box::new(ToolRun::failed(
                format!(
                    "error: the planner is read-only and may not call {:?}",
                    call.name
                ),
                notices,
            )));
        }
        if self.registry.get(&call.name).is_none() {
            return Err(Box::new(ToolRun::failed(
                format!("error: there is no tool named {:?}", call.name),
                notices,
            )));
        }
        let args = match parse_arguments(&call.arguments) {
            Ok(args) => args,
            Err(message) => return Err(Box::new(ToolRun::failed(message, notices))),
        };

        let mut context = Vec::new();
        if let Some(hooks) = &self.hooks {
            let outcome = hooks.pre_tool_use(&PreToolUse {
                tool: HookToolCall {
                    name: &call.name,
                    input: &args,
                    id: &call.id,
                },
                cwd: &self.ctx.root,
                session_id: self.session_id.as_deref(),
                agent: self.agent_origin(),
            });
            notices.extend(notice_lines(&outcome));
            if let Some(message) = outcome.blocked {
                // A blocked call never reaches the tool, so there is no
                // `PostToolUse` for it; the reason is the tool result.
                let mut output = message;
                append_context(&mut output, &outcome.context);
                return Err(Box::new(ToolRun::failed(output, notices)));
            }
            context.extend(outcome.context);
        }
        Ok(Prepared {
            args,
            notices,
            context,
        })
    }

    /// Run a prepared call that `gate` admitted, then `PostToolUse`.
    async fn invoke(
        &self,
        call: &ToolCall,
        prepared: Prepared,
        gate: Result<(), String>,
    ) -> ToolRun {
        let Prepared {
            args,
            mut notices,
            mut context,
        } = prepared;
        let started = Instant::now();
        let mut images = Vec::new();
        let mut execution: Option<CommandOutcome> = None;
        let mut mutations = Vec::new();
        let (mut output, is_error) = match gate {
            Err(refusal) => (refusal, true),
            Ok(()) => {
                // INFALLIBLE: `prepare` checked the registry and nothing
                // between the two lookups can remove a tool.
                let Some(handle) = self.registry.get(&call.name) else {
                    return ToolRun::failed(
                        format!("error: there is no tool named {:?}", call.name),
                        notices,
                    );
                };
                let ctx = self.ctx.for_call(CallOrigin {
                    id: call.id.clone(),
                    session_id: self.session_id.clone(),
                });
                match handle.run(args.clone(), &ctx).await {
                    Ok(output) => {
                        let ToolOutput {
                            text,
                            images: read,
                            execution: ran,
                            mutations: changed,
                            ..
                        } = output;
                        images = read;
                        execution = ran;
                        mutations = changed;
                        (text, false)
                    }
                    Err(error) => (format!("error: {error}"), true),
                }
            }
        };
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if let Some(hooks) = &self.hooks {
            let response = Value::String(output.clone());
            let outcome = hooks.post_tool_use(&PostToolUse {
                tool: HookToolCall {
                    name: &call.name,
                    input: &args,
                    id: &call.id,
                },
                cwd: &self.ctx.root,
                session_id: self.session_id.as_deref(),
                agent: self.agent_origin(),
                response: &response,
                duration_ms,
            });
            notices.extend(notice_lines(&outcome));
            context.extend(outcome.context);
        }

        append_context(&mut output, &context);
        ToolRun {
            output,
            is_error,
            notices,
            images,
            execution,
            mutations,
        }
    }

    /// Gate one call against the live mode.
    ///
    /// `shell` keeps its command-level allow-list. Any other tool that declares
    /// [`Tool::requires_approval`](niki_tools::Tool::requires_approval) — the
    /// built-in file mutators and every mutating MCP tool — takes the same
    /// callback. `Always` records a rule for the rest of the session: a shell
    /// command records its program, a file mutator records its name but still
    /// asks for any target outside the workspace, and another tool records its
    /// name. `Auto` asks as `Manual` does, with one exception: a built-in file
    /// mutator whose target resolves inside the workspace runs unattended,
    /// which is what the mode promises. A [`Decision::Ask`] goes to the
    /// installed [`Approver`] and waits for the person's answer. A run with no
    /// approver — a headless one — reports the request to the model as a
    /// refusal rather than silently allowing it.
    async fn gate(&mut self, name: &str, args: &Value) -> Result<(), String> {
        if name == "shell" {
            let Some(command) = args.get("command").and_then(Value::as_str) else {
                return Err("error: shell needs a command string".to_owned());
            };
            return self.gate_command(command).await;
        }

        if self.writes.is_denied() && self.is_write_tool(name) {
            return Err(format!(
                "refused: `{name}` would write, and this session is read-only; \
                 say what you would change instead of changing it"
            ));
        }

        let gated = self
            .registry
            .get(name)
            .is_some_and(|tool| tool.requires_approval());
        if !gated || self.mode == Mode::Yolo {
            return Ok(());
        }
        if self.session_allow.tools.contains(name) && self.session_tool_covers(name, args) {
            return Ok(());
        }
        if self.mode == Mode::Auto && self.auto_write_inside(name, args) {
            return Ok(());
        }

        let request = self.approval_request(name, args);
        let blocked = crate::BlockedAction {
            tool: name.to_owned(),
            action: request.command.clone(),
            mode: self.mode,
            reason: "consent_unavailable",
        };
        match self.ask(request).await {
            None => {
                self.blocked_actions.push(blocked);
                Err(format!(
                    "refused: `{name}` needs approval and this run has nobody to ask (mode: {}). \
                     Approve it in the full-screen app or set the mode to yolo.",
                    self.mode.label()
                ))
            }
            Some(Approval::Once) => Ok(()),
            Some(Approval::Always) => {
                self.session_allow.tools.insert(name.to_owned());
                Ok(())
            }
            Some(Approval::Deny) => Err(format!("refused: `{name}` was not approved")),
        }
    }

    /// The question to put for one gated tool call.
    ///
    /// A file mutator names the absolute target and whether it resolves inside
    /// the workspace; any other tool names itself and summarises its arguments.
    fn approval_request(&self, name: &str, args: &Value) -> ApprovalRequest {
        if self.is_write_tool(name)
            && let Some(raw) = ["file_path", "path"]
                .iter()
                .find_map(|key| args.get(key).and_then(Value::as_str))
        {
            let candidate = Path::new(raw);
            let path = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                self.ctx.root.join(candidate)
            };
            return ApprovalRequest::write(name, path, self.ctx.resolve(raw).is_ok(), self.mode);
        }
        ApprovalRequest::tool(name, describe_arguments(args), self.mode)
    }

    /// Whether a tool is one of the built-in file mutators.
    fn is_write_tool(&self, name: &str) -> bool {
        self.registry
            .get(name)
            .is_some_and(|tool| tool.auto_allows_workspace_write())
    }

    /// Whether a session allowance covers this call: a write allowance only
    /// covers a target inside the workspace, every other allowance covers the
    /// tool itself.
    fn session_tool_covers(&self, name: &str, args: &Value) -> bool {
        !self.is_write_tool(name) || self.write_inside(args)
    }

    /// Whether `Auto` may run this call unattended: the tool is a built-in file
    /// mutator and the path it names resolves inside the workspace. A path that
    /// escapes fails the resolution, so the call falls through to the approver.
    fn auto_write_inside(&self, name: &str, args: &Value) -> bool {
        self.is_write_tool(name) && self.write_inside(args)
    }

    /// Whether the target a write tool names resolves inside the workspace.
    fn write_inside(&self, args: &Value) -> bool {
        ["file_path", "path"]
            .iter()
            .find_map(|key| args.get(key).and_then(Value::as_str))
            .is_some_and(|path| self.ctx.resolve(path).is_ok())
    }

    async fn gate_command(&mut self, command: &str) -> Result<(), String> {
        let local_checks = (self.local_check_gate)();
        match decide(self.mode, &self.allow, command, local_checks) {
            Decision::Allow => Ok(()),
            Decision::Ask if self.session_allow.commands.permits(command) => Ok(()),
            Decision::Ask => {
                let request = ApprovalRequest::command(command, self.mode);
                let blocked = crate::BlockedAction {
                    tool: "shell".to_owned(),
                    action: request.command.clone(),
                    mode: self.mode,
                    reason: "consent_unavailable",
                };
                match self.ask(request).await {
                    None => {
                        self.blocked_actions.push(blocked);
                        if self.mode == Mode::Auto
                            && local_checks == LocalCheckGate::Ask
                            && classify_local_check(command).is_some()
                        {
                            return Err(format!(
                                "refused: `{command}` builds or tests this workspace's own code, \
                                 which is not trusted for unattended checks, and this run has \
                                 nobody to ask (mode: auto). Trust the workspace with \
                                 `niki trust`, use the restricted sandbox (`--sandbox restricted`, \
                                 Linux with bubblewrap), add the command to the allow-list, or \
                                 set the mode to yolo."
                            ));
                        }
                        Err(format!(
                            "refused: `{command}` needs approval and this run has nobody to ask \
                             (mode: {}). Set the mode to yolo, add the command to the allow-list, \
                             or run it yourself.",
                            self.mode.label()
                        ))
                    }
                    Some(Approval::Once) => Ok(()),
                    Some(Approval::Always) => {
                        self.session_allow.commands.add(command);
                        Ok(())
                    }
                    Some(Approval::Deny) => Err(format!("refused: `{command}` was not approved")),
                }
            }
            Decision::Deny => Err(format!("refused by policy: `{command}`")),
        }
    }

    /// Put one request to the installed approver, or `None` when there is
    /// nobody to ask.
    async fn ask(&self, request: ApprovalRequest) -> Option<Approval> {
        match self.approver.as_ref() {
            Some(approver) => Some(approver(request).await),
            None => None,
        }
    }
}

/// What one tool call produced.
struct ToolRun {
    output: String,
    is_error: bool,
    notices: Vec<String>,
    images: Vec<niki_provider::Image>,
    execution: Option<CommandOutcome>,
    mutations: Vec<niki_tools::FileMutation>,
}

impl ToolRun {
    /// A call that ended before its tool ran.
    fn failed(output: String, notices: Vec<String>) -> Self {
        Self {
            output,
            is_error: true,
            notices,
            images: Vec::new(),
            execution: None,
            mutations: Vec::new(),
        }
    }
}

/// A call whose arguments parsed and whose `PreToolUse` let it through.
struct Prepared {
    args: Value,
    notices: Vec<String>,
    context: Vec<String>,
}

/// Prompts estimated below this size are never reported as cut: a small
/// request leaves too little room to tell a dropped prompt from tokeniser
/// differences.
const TRUNCATION_FLOOR: usize = 2_000;

/// Tool results the first shrinking step keeps whole.
const KEEP_RECENT_RESULTS: usize = 4;

/// Calls that may run side by side at most.
const MAX_PARALLEL: usize = 8;

/// Times a model request is sent again after its stream began and then broke
/// before showing anything, or reported an overload. A failure to connect is
/// not resent here: the provider client has already retried it.
const STREAM_RETRIES: u32 = 2;

/// The result a call gets when the person cancelled the turn before it ended.
const CANCELLED: &str = "error: the person cancelled the turn before this call finished";

/// How long to wait before the `retry`th resend: 2 s, then 6 s.
fn retry_wait(retry: u32) -> std::time::Duration {
    std::time::Duration::from_secs(2 * 3u64.pow(retry.saturating_sub(1).min(3)))
}

/// `count` and a noun, in the plural when it is not one.
fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Stream a request that wants text only and collect the answer.
async fn summarise(
    provider: &dyn Provider,
    request: ChatRequest,
) -> Result<(String, Usage), ProviderError> {
    let mut text = String::new();
    let mut usage = Usage::default();
    let mut stream = provider.stream(request);
    while let Some(event) = stream.next().await {
        match event? {
            StreamEvent::TextDelta(delta) => text.push_str(&delta),
            StreamEvent::Usage(reported) => {
                usage.input_tokens += reported.input_tokens;
                usage.output_tokens += reported.output_tokens;
            }
            StreamEvent::ToolCallDelta { .. } | StreamEvent::Done(_) => {}
        }
    }
    Ok((text, usage))
}

/// Rules chosen with "allow for this session".
///
/// Kept only in memory and scoped to this agent's workspace: command rules name
/// a program, and tool rules name a mutating tool, so a later action of the same
/// class does not ask again. [`Agent::clear_session_approvals`] drops them.
#[derive(Debug, Default)]
struct SessionAllow {
    /// Programs permitted for every later command of the same program.
    commands: ProgramAllow,
    /// Gated tool names permitted again in this session.
    tools: BTreeSet<String>,
}

/// The notify program plus the model spec its payload names.
struct NotifyTarget {
    notify: Arc<Notify>,
    model: String,
}

/// Why a turn ended, in the vocabulary the JSON output uses.
fn reason_label(stop: &StopReason) -> &'static str {
    stop.kind().label()
}

/// Emit a hook outcome's user-visible messages. A warning is prefixed so it
/// reads as one in the transcript; a hook's own `systemMessage` is kept as
/// written.
fn announce<F>(outcome: &Outcome, on_event: &mut F)
where
    F: FnMut(&AgentEvent),
{
    for warning in &outcome.warnings {
        on_event(&AgentEvent::Notice(format!("warning: {warning}")));
    }
    for notice in &outcome.notices {
        on_event(&AgentEvent::Notice(notice.clone()));
    }
}

fn notice_lines(outcome: &Outcome) -> Vec<String> {
    let mut lines: Vec<String> = outcome
        .warnings
        .iter()
        .map(|warning| format!("warning: {warning}"))
        .collect();
    lines.extend(outcome.notices.iter().cloned());
    lines
}

/// Attach `UserPromptSubmit` context to the prompt. This transcript has no
/// separate system turn, so the text travels with the prompt instead.
fn prompt_with_context(prompt: String, context: &[String]) -> String {
    if context.is_empty() {
        return prompt;
    }
    format!("{prompt}\n\n{}", context.join("\n\n"))
}

fn append_context(output: &mut String, context: &[String]) {
    if context.is_empty() {
        return;
    }
    if !output.is_empty() {
        output.push_str("\n\n");
    }
    output.push_str(&context.join("\n\n"));
}

/// A one-line summary of a tool call's arguments for the approval prompt.
fn describe_arguments(args: &Value) -> String {
    serde_json::to_string(args).unwrap_or_else(|_| "{}".to_owned())
}

/// The tool array for a request, read back from the registry's JSON form.
///
/// `denied` names the tools the session's policy never runs — today only the
/// file mutators under `--read-only`. A refused tool is not offered for
/// discovery either: the model is never told about an action it cannot take,
/// so what the schema advertises and what the gate admits are the same list.
/// Everything else stays in the array; an ask-gated tool is still offered
/// because the person can approve it, and the same gate answers at invocation.
fn tool_specs(registry: &Registry, denied: &dyn Fn(&str) -> bool) -> Vec<ToolSpec> {
    let Value::Array(items) = registry.specs() else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|item| {
            item.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !denied(name))
        })
        .filter_map(|item| {
            Some(ToolSpec {
                name: item.get("name")?.as_str()?.to_owned(),
                description: item.get("description")?.as_str()?.to_owned(),
                schema: item.get("parameters")?.clone(),
            })
        })
        .collect()
}

/// Parse a tool-call argument string into an object, treating an empty string
/// as no arguments.
fn parse_arguments(raw: &str) -> Result<Value, String> {
    if raw.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| format!("error: arguments are not valid JSON ({error})"))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err("error: arguments must be a JSON object".to_owned())
    }
}

/// The sentence a folded history ends with, pointing at `recall`.
fn archived_note(count: usize) -> String {
    let what = if count == 1 {
        "The message this replaces is".to_owned()
    } else {
        format!("The {count} messages this replaces are")
    };
    format!("{what} {ARCHIVED_MARK} with words from them to read them again.")
}

/// The words every archived note carries, which [`Agent::offer_recall`] looks
/// for in a restored history.
const ARCHIVED_MARK: &str = "archived; call `recall`";
