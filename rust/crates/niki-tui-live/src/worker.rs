//! The worker thread that runs turns while the screen keeps drawing.
//!
//! A turn is async and long; the screen must stay responsive, keep its scroll
//! position and answer approvals. So the agent lives on its own thread with its
//! own runtime, the screen sends it prompts, and both sides exchange messages
//! over `std::sync::mpsc` channels. Nothing here needs a terminal, so the whole
//! path is testable with a scripted provider (RULES.md 8).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;
use std::time::Duration;

use futures_util::future::BoxFuture;
use niki_agent::{
    Agent, AgentEvent, Approval, ApprovalRequest, Approver, Archive, CancelHandle, Compaction,
    ContextAudit, ContextReport, Message, Provider, RequestAdmission, RunOutcome, SessionUsage,
    Steering,
};
use niki_policy::{Mode, WriteAccess};
use niki_provider::Image;
use niki_tools::{
    AskAnswer, AskError, AskRequest, Asker, CommandOutcome, Processes, Shell, Tool, ToolContext,
    ToolOutput,
};
use serde_json::json;
use tokio::sync::oneshot;

/// Builds a provider for one model spec, used to summarise history.
type ProviderBuilder = Box<dyn FnMut(&str) -> Result<Box<dyn Provider>, String> + Send>;

/// Everything a factory needs to build an [`Agent`] for one model.
pub struct SessionParts {
    /// Model spec, `provider:model`.
    pub model: String,
    /// Approval mode in force when the agent was built.
    pub mode: Mode,
    /// Reasoning effort requested for the agent, or the provider default.
    pub effort: Option<niki_config::ReasoningEffort>,
    /// The callback that answers a gated command.
    pub approver: Approver,
    /// The handle the screen raises to stop the running turn.
    pub cancel: CancelHandle,
}

/// What the worker tells the screen.
pub enum WorkerEvent {
    /// Something happened during the turn.
    Agent(AgentEvent),
    /// A command needs the person's answer before it can run.
    Approval {
        /// The command and the mode that asked.
        request: ApprovalRequest,
        /// Where the answer goes.
        reply: oneshot::Sender<Approval>,
    },
    /// `request_user_input` asked the person a structured question.
    Question {
        /// The question and its choices.
        request: AskRequest,
        /// Where the answer goes. Dropping it cancels the question.
        reply: mpsc::Sender<Result<AskAnswer, AskError>>,
    },
    /// The turn is over. The message is the failure, if it failed.
    Finished(Result<RunOutcome, String>),
    /// The agent's context report and session usage.
    Context {
        /// Estimated conversation size and the last reported usage.
        report: ContextReport,
        /// Tokens and steps accumulated over the session.
        usage: SessionUsage,
        /// Whether `/context` asked for this and it should be printed.
        announce: bool,
    },
    /// The split of what the next request would inject, for
    /// `/context-doctor`.
    Audit(niki_agent::ContextAudit),
    /// A `/compact` finished, through the provider or without one.
    Compacted {
        /// What the agent replaced, or the provider failure.
        result: Result<Compaction, String>,
        /// Whether the fallback dropped history without a model.
        fallback: bool,
    },
    /// A `/recap` finished: the summary text, or why there is none.
    Recap(Result<String, String>),
    /// The model's conversation after a turn or a compaction, for the screen
    /// to keep beside the session's rows. It follows the event that wrote
    /// those rows, so the snapshot covers them.
    History(Vec<niki_agent::Message>),
    /// A `/update` finished: what to tell the person, or why it failed.
    Update(Result<String, String>),
    /// A `/preview` finished: the page's structure, or why it could not be read.
    Preview(Result<niki_preview::Capture, String>),
    /// A `/preview shot` finished: the PNG and its metadata, or why it failed.
    Screenshot(Result<niki_preview::Screenshot, String>),
}

impl std::fmt::Debug for WorkerEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Agent(event) => f.debug_tuple("Agent").field(event).finish(),
            Self::Approval { request, .. } => f.debug_tuple("Approval").field(request).finish(),
            Self::Question { request, .. } => f.debug_tuple("Question").field(request).finish(),
            Self::Finished(result) => f
                .debug_tuple("Finished")
                .field(&result.as_ref().map(|_| "ok").map_err(String::as_str))
                .finish(),
            Self::Context {
                report,
                usage,
                announce,
            } => f
                .debug_struct("Context")
                .field("report", report)
                .field("usage", usage)
                .field("announce", announce)
                .finish(),
            Self::Audit(audit) => f.debug_tuple("Audit").field(audit).finish(),
            Self::History(messages) => f.debug_tuple("History").field(&messages.len()).finish(),
            Self::Recap(result) => f
                .debug_tuple("Recap")
                .field(&result.as_ref().map(|_| "ok").map_err(String::as_str))
                .finish(),
            Self::Update(result) => f
                .debug_tuple("Update")
                .field(&result.as_ref().map(|_| "ok").map_err(String::as_str))
                .finish(),
            Self::Preview(result) => f
                .debug_tuple("Preview")
                .field(&result.as_ref().map(|capture| &capture.capture_id))
                .finish(),
            Self::Screenshot(result) => f
                .debug_tuple("Screenshot")
                .field(&result.as_ref().map(|shot| &shot.capture_id))
                .finish(),
            Self::Compacted { result, fallback } => f
                .debug_struct("Compacted")
                .field(
                    "result",
                    &result.as_ref().map(|_| "ok").map_err(String::as_str),
                )
                .field("fallback", fallback)
                .finish(),
        }
    }
}

/// How many events may wait for the screen before the worker blocks.
///
/// A turn streams faster than a terminal paints. The bound keeps a burst from
/// growing memory without limit; the worker waits on `send`, which costs it a
/// frame because the screen wakes at least every
/// [`motion::LOADING_INTERVAL`](crate::motion::LOADING_INTERVAL) during a turn.
pub(crate) const EVENT_BUFFER: usize = 1_024;

/// Merges adjacent model text so a fast stream paints once per frame.
///
/// Text is held until a non-text event or the end of a drain. Pushing returns
/// the held run before the event that ended it, so the order the agent
/// produced survives the merge.
#[derive(Default)]
pub(crate) struct TextBatcher {
    text: String,
}

impl TextBatcher {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Take one event: the text run to apply first, then the event itself.
    pub(crate) fn push(&mut self, event: WorkerEvent) -> (Option<AgentEvent>, Option<WorkerEvent>) {
        match event {
            WorkerEvent::Agent(AgentEvent::Text(delta)) => {
                self.text.push_str(&delta);
                (None, None)
            }
            other => (self.take(), Some(other)),
        }
    }

    /// The text still held after the last event of a drain.
    pub(crate) fn flush(&mut self) -> Option<AgentEvent> {
        self.take()
    }

    fn take(&mut self) -> Option<AgentEvent> {
        if self.text.is_empty() {
            None
        } else {
            Some(AgentEvent::Text(std::mem::take(&mut self.text)))
        }
    }
}

/// The screen's handle on the worker thread.
pub struct WorkerHandle {
    requests: Sender<Request>,
    events: Receiver<WorkerEvent>,
    cancel: CancelHandle,
    /// Lines the screen steers into the turn that is running. The worker is
    /// inside `run` while a turn is in flight, so this is shared rather than
    /// sent down the request channel.
    steering: Steering,
    /// Typed peer messages waiting for the worker's next request boundary.
    peer_steering: Steering,
    /// Background shell work the worker's turns started, shared with the
    /// screen so `/ps` and `/stop` work while a turn is in flight.
    processes: Arc<Processes>,
    model: String,
    /// Flipped when the worker thread stops serving requests, so admission can
    /// tell a dead worker from a busy one before sending work nowhere.
    alive: Arc<AtomicBool>,
    /// Flipped while a submitted prompt's turn is executing.
    busy: Arc<AtomicBool>,
}

impl std::fmt::Debug for WorkerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerHandle")
            .field("model", &self.model)
            .field("cancelled", &self.cancel.is_cancelled())
            .finish()
    }
}

/// Where a worker thread's turns run: its own runtime, or the host's shared
/// one (the supervisor's sessions all block on the same handle).
enum RuntimeSource {
    Owned(Option<tokio::runtime::Runtime>),
    Shared(tokio::runtime::Handle),
}

/// The resolved runtime a worker thread drives its turns on.
enum WorkerRuntime {
    Owned(tokio::runtime::Runtime),
    Shared(tokio::runtime::Handle),
}

impl WorkerRuntime {
    fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        match self {
            Self::Owned(runtime) => runtime.block_on(future),
            Self::Shared(handle) => handle.block_on(future),
        }
    }
}

enum Request {
    Prompt {
        text: String,
        images: Vec<Image>,
    },
    Rewind,
    Shell {
        command: String,
        cwd: PathBuf,
    },
    Model(String),
    Mode(Mode),
    Effort(Option<niki_config::ReasoningEffort>),
    Writes(WriteAccess),
    /// Rebuild the agent with the tools registered now, keeping history.
    RefreshTools,
    Compact(usize),
    Recap,
    Context,
    Audit,
    Update,
    Preview(String),
    /// Take a PNG of a page, optionally of one CSS selector's box.
    Screenshot {
        /// The page to open.
        url: String,
        /// The element to capture instead of the viewport.
        selector: Option<String>,
    },
    System(String),
    LoadHistory(Vec<Message>),
    ResetHistory,
    ClearApprovals,
    Admission(Arc<dyn RequestAdmission>),
    Stop,
}

impl WorkerHandle {
    /// Start the worker.
    ///
    /// `build` is called once per model; it runs on the worker thread, so a
    /// provider that needs configuration or a key is built where it is used.
    pub fn spawn<F>(model: &str, build: F) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
    {
        Self::spawn_with(model, Mode::Manual, build)
    }

    /// Start the worker with an initial approval mode.
    pub fn spawn_with<F>(model: &str, mode: Mode, build: F) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
    {
        Self::spawn_inner(model, mode, RuntimeSource::Owned(None), build, None)
    }

    /// Start the worker with a provider builder for real compaction.
    ///
    /// Without one, `/compact` falls back to [`Agent::compact_without_model`]
    /// and says so, because the provider moved into the agent and cannot be
    /// borrowed from it.
    pub fn spawn_with_provider<F, P>(model: &str, mode: Mode, build: F, provider: P) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
        P: FnMut(&str) -> Result<Box<dyn Provider>, String> + Send + 'static,
    {
        Self::spawn_inner(
            model,
            mode,
            RuntimeSource::Owned(None),
            build,
            Some(Box::new(provider)),
        )
    }

    /// Start the worker on a runtime the host already built and used.
    ///
    /// A host that opens I/O before the first turn — connecting MCP servers, say
    /// — passes the same runtime here, because a tokio resource belongs to the
    /// runtime that opened it. Every turn then runs where the connection lives.
    pub fn spawn_with_runtime<F>(
        model: &str,
        mode: Mode,
        runtime: tokio::runtime::Runtime,
        build: F,
    ) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
    {
        Self::spawn_inner(
            model,
            mode,
            RuntimeSource::Owned(Some(runtime)),
            build,
            None,
        )
    }

    /// Start the worker on the host's runtime, with a provider builder for real
    /// compaction.
    pub fn spawn_with_runtime_and_provider<F, P>(
        model: &str,
        mode: Mode,
        runtime: tokio::runtime::Runtime,
        build: F,
        provider: P,
    ) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
        P: FnMut(&str) -> Result<Box<dyn Provider>, String> + Send + 'static,
    {
        Self::spawn_inner(
            model,
            mode,
            RuntimeSource::Owned(Some(runtime)),
            build,
            Some(Box::new(provider)),
        )
    }

    /// Start the worker on a shared runtime handle, with a provider builder.
    ///
    /// The session supervisor spawns every live session onto the one runtime
    /// the host built (and its MCP connections live on), so a second session
    /// never needs a second runtime or a second handshake.
    pub fn spawn_with_handle_and_provider<F, P>(
        model: &str,
        mode: Mode,
        handle: tokio::runtime::Handle,
        build: F,
        provider: P,
    ) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
        P: FnMut(&str) -> Result<Box<dyn Provider>, String> + Send + 'static,
    {
        Self::spawn_inner(
            model,
            mode,
            RuntimeSource::Shared(handle),
            build,
            Some(Box::new(provider)),
        )
    }

    fn spawn_inner<F>(
        model: &str,
        mode: Mode,
        runtime: RuntimeSource,
        mut build: F,
        providers: Option<ProviderBuilder>,
    ) -> Self
    where
        F: FnMut(SessionParts) -> Result<Agent, String> + Send + 'static,
    {
        let (request_tx, request_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::sync_channel(EVENT_BUFFER);
        let cancel = CancelHandle::new();
        let thread_cancel = cancel.clone();
        let model_label = model.to_owned();
        let mut model = model.to_owned();
        let steering = Steering::new();
        let thread_steering = steering.clone();
        let peer_steering = Steering::new();
        let thread_peer_steering = peer_steering.clone();
        let processes = Arc::new(Processes::new());
        let thread_processes = Arc::clone(&processes);
        // Flipped when the thread exits, however it exits; admission reads it
        // so a submit to a dead worker reports instead of vanishing.
        let alive = Arc::new(AtomicBool::new(true));
        let thread_alive = Arc::clone(&alive);
        let busy = Arc::new(AtomicBool::new(false));
        let thread_busy = Arc::clone(&busy);

        thread::spawn(move || {
            struct AliveGuard(Arc<AtomicBool>);

            impl Drop for AliveGuard {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }

            struct BusyGuard(Arc<AtomicBool>);

            impl BusyGuard {
                fn new(flag: Arc<AtomicBool>) -> Self {
                    flag.store(true, Ordering::Release);
                    Self(flag)
                }
            }

            impl Drop for BusyGuard {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }

            let _alive = AliveGuard(thread_alive);
            let asker: Arc<dyn Asker + Send + Sync> = Arc::new(ScreenAsker {
                events: event_tx.clone(),
            });
            let runtime = match runtime {
                RuntimeSource::Shared(handle) => WorkerRuntime::Shared(handle),
                RuntimeSource::Owned(owned) => {
                    let Some(built) = owned.or_else(|| {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .ok()
                    }) else {
                        let _ = event_tx.send(WorkerEvent::Finished(Err(
                            "cannot start the async runtime".to_owned(),
                        )));
                        return;
                    };
                    WorkerRuntime::Owned(built)
                }
            };
            let mut agent: Option<Agent> = None;
            // The conversation the next build continues. It survives a model
            // switch, is replaced by `/resume` and `/fork`, and is cleared by
            // `/clear`; the agent itself may be rebuilt at any of those points.
            let mut history: Vec<Message> = Vec::new();
            // What compaction took out of `history`. It follows the history:
            // kept across a model switch, replaced with it otherwise.
            let mut archive = Archive::new();
            let mut providers = providers;
            let mut mode = mode;
            let mut effort: Option<niki_config::ReasoningEffort> = None;
            let mut writes: Option<WriteAccess> = None;
            let mut admission: Option<Arc<dyn RequestAdmission>> = None;
            while let Ok(request) = request_rx.recv() {
                match request {
                    Request::Stop => break,
                    Request::Admission(next) => {
                        admission = Some(Arc::clone(&next));
                        if let Some(agent) = agent.as_mut() {
                            agent.set_admission(next);
                        }
                    }
                    Request::Mode(next) => {
                        mode = next;
                        if let Some(agent) = agent.as_mut() {
                            agent.set_mode(next);
                        }
                    }
                    Request::Writes(next) => {
                        writes = Some(next);
                        if let Some(agent) = agent.as_mut() {
                            agent.set_writes(next);
                        }
                    }
                    Request::Rewind => {
                        if let Some(agent) = agent.as_mut() {
                            agent.rewind_last_prompt();
                            history = agent.history().to_vec();
                        }
                    }
                    Request::LoadHistory(messages) => {
                        history = messages;
                        archive = Archive::new();
                        // Rebuilt on the next prompt, with the restored turns.
                        agent = None;
                    }
                    Request::ResetHistory => {
                        history.clear();
                        archive = Archive::new();
                        agent = None;
                    }
                    Request::Shell { command, cwd } => {
                        let (output, is_error, execution) = run_shell(&runtime, &cwd, &command);
                        let _ = event_tx.send(WorkerEvent::Agent(AgentEvent::ToolEnd {
                            name: "shell".to_owned(),
                            output,
                            is_error,
                            execution,
                        }));
                    }
                    Request::Model(spec) => {
                        model = spec;
                        // Rebuilt on the next prompt, so a model the provider
                        // does not know fails then, with a prompt to blame.
                        agent = None;
                    }
                    Request::Effort(next) => {
                        effort = next;
                        if let Some(agent) = agent.as_mut() {
                            agent.set_effort(next);
                        }
                    }
                    Request::RefreshTools => {
                        // A tool registered after this agent was built (an MCP
                        // server that finished connecting) appears on the next
                        // prompt. History is kept in the worker, so the agent
                        // rebuilds with the conversation intact.
                        agent = None;
                    }
                    Request::System(system) => {
                        if let Some(agent) = agent.as_mut() {
                            agent.set_system(system);
                        }
                    }
                    Request::ClearApprovals => {
                        if let Some(agent) = agent.as_mut() {
                            agent.clear_session_approvals();
                        }
                    }
                    Request::Prompt {
                        text: prompt,
                        images,
                    } => {
                        if agent.is_none() {
                            match build(SessionParts {
                                model: model.clone(),
                                mode,
                                effort,
                                approver: approver_for(&event_tx),
                                cancel: thread_cancel.clone(),
                            }) {
                                Ok(mut built) => {
                                    if let Some(writes) = writes {
                                        built.set_writes(writes);
                                    }
                                    let mut ready = built
                                        .with_history(history.clone())
                                        .with_archive(archive.clone())
                                        .with_asker(Arc::clone(&asker))
                                        .with_processes(Arc::clone(&thread_processes))
                                        .with_steering(thread_steering.clone())
                                        .with_peer_steering(thread_peer_steering.clone());
                                    if let Some(gate) = &admission {
                                        ready = ready.with_admission(Arc::clone(gate));
                                    }
                                    agent = Some(ready);
                                }
                                Err(message) => {
                                    let _ = event_tx.send(WorkerEvent::Finished(Err(message)));
                                    continue;
                                }
                            }
                        }
                        thread_cancel.reset();
                        let Some(running) = agent.as_mut() else {
                            continue;
                        };
                        let mut forward = |event: &AgentEvent| {
                            let _ = event_tx.send(WorkerEvent::Agent(event.clone()));
                        };
                        let turn = BusyGuard::new(Arc::clone(&thread_busy));
                        let result =
                            runtime.block_on(running.run_with_images(prompt, images, &mut forward));
                        drop(turn);
                        history = running.history().to_vec();
                        send_context(&event_tx, agent.as_ref());
                        let _ = event_tx.send(WorkerEvent::Finished(
                            result.map_err(|error| error.to_string()),
                        ));
                        let _ = event_tx.send(WorkerEvent::History(history.clone()));
                    }
                    Request::Compact(keep_last) => {
                        let (result, fallback) = match agent.as_mut() {
                            None => (Ok(Compaction::default()), false),
                            Some(running) => match providers.as_mut() {
                                Some(build_provider) => match build_provider(&model) {
                                    Ok(provider) => (
                                        runtime
                                            .block_on(running.compact(provider.as_ref(), keep_last))
                                            .map_err(|error| error.to_string()),
                                        false,
                                    ),
                                    Err(message) => (Err(message), false),
                                },
                                None => (Ok(running.compact_without_model(keep_last)), true),
                            },
                        };
                        if let Some(running) = agent.as_ref() {
                            history = running.history().to_vec();
                        }
                        send_context(&event_tx, agent.as_ref());
                        let _ = event_tx.send(WorkerEvent::Compacted { result, fallback });
                        let _ = event_tx.send(WorkerEvent::History(history.clone()));
                    }
                    Request::Audit => {
                        let audit = agent
                            .as_ref()
                            .map_or_else(ContextAudit::default, |running| running.context_audit());
                        let _ = event_tx.send(WorkerEvent::Audit(audit));
                    }
                    Request::Update => {
                        let result = update_self().map_err(|error| format!("{error:#}"));
                        let _ = event_tx.send(WorkerEvent::Update(result));
                    }
                    Request::Preview(url) => {
                        let result = niki_preview::capture(&niki_preview::Options::new(url))
                            .map_err(|error| error.to_string());
                        let _ = event_tx.send(WorkerEvent::Preview(result));
                    }
                    Request::Screenshot { url, selector } => {
                        let area = match selector {
                            Some(selector) => niki_preview::Area::Selector { selector },
                            None => niki_preview::Area::Viewport,
                        };
                        let result =
                            niki_preview::screenshot(&niki_preview::Options::new(url), &area)
                                .map_err(|error| error.to_string());
                        let _ = event_tx.send(WorkerEvent::Screenshot(result));
                    }
                    Request::Recap => {
                        let result = match agent.as_mut() {
                            None => Err("nothing to recap yet; send a prompt first".to_owned()),
                            Some(running) => match providers.as_mut() {
                                Some(build_provider) => match build_provider(&model) {
                                    Ok(provider) => runtime
                                        .block_on(running.recap(provider.as_ref()))
                                        .map_err(|error| error.to_string()),
                                    Err(message) => Err(message),
                                },
                                None => Err("no provider is available for a recap".to_owned()),
                            },
                        };
                        send_context(&event_tx, agent.as_ref());
                        let _ = event_tx.send(WorkerEvent::Recap(result));
                    }
                    Request::Context => {
                        let (report, usage) = agent.as_ref().map_or_else(
                            || (ContextReport::default(), SessionUsage::default()),
                            |running| (running.context_report(), running.session_usage()),
                        );
                        let _ = event_tx.send(WorkerEvent::Context {
                            report,
                            usage,
                            announce: true,
                        });
                    }
                }
            }
        });

        Self {
            requests: request_tx,
            events: event_rx,
            cancel,
            steering,
            peer_steering,
            processes,
            model: model_label,
            alive,
            busy,
        }
    }

    /// The model the worker runs.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Whether the worker thread still serves requests.
    ///
    /// False once the thread has exited — through `Stop`, a failed runtime
    /// build, or a panic — so callers can tell "busy" from "gone" before they
    /// send work that would otherwise be dropped without a trace.
    #[must_use]
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Whether the worker is inside a submitted prompt's turn right now.
    ///
    /// A signal shutdown cancels the turn and waits for this to clear, which
    /// drops the turn's tool future and its process-group guard.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    /// The background shell work this session started.
    ///
    /// Shared with the worker, so `/ps` and `/stop` reach a process a running
    /// turn started without going through the request channel, which the turn
    /// is occupying.
    #[must_use]
    pub fn processes(&self) -> Arc<Processes> {
        Arc::clone(&self.processes)
    }

    /// Ask for a turn. Returns false when the worker is gone.
    pub fn submit(&mut self, prompt: impl Into<String>) -> bool {
        self.submit_with_images(prompt, Vec::new())
    }

    /// Ask for a turn with images the model can see.
    pub fn submit_with_images(&mut self, prompt: impl Into<String>, images: Vec<Image>) -> bool {
        self.requests
            .send(Request::Prompt {
                text: prompt.into(),
                images,
            })
            .is_ok()
    }

    /// Hand a line to the turn that is running.
    ///
    /// The turn loop appends it to the conversation before its next request, so
    /// the model reads it without a second turn starting. A line handed in while
    /// no turn runs waits for the next one.
    pub fn steer(&self, text: impl Into<String>) {
        self.steering.push(text);
    }

    /// Deliver a typed peer message to the worker's next request boundary.
    ///
    /// The block is attributed and delimited as peer data; it is appended to
    /// the conversation at the next step, once, and never treated as a user
    /// line.
    pub fn deliver_peer(&self, block: impl Into<String>) {
        self.peer_steering.push(block);
    }

    /// Install the shared token admission gate on this worker's agent.
    pub fn set_admission(&self, admission: Arc<dyn RequestAdmission>) -> bool {
        self.requests.send(Request::Admission(admission)).is_ok()
    }

    /// Drop the newest prompt and its answer from the agent's history.
    ///
    /// The view removes the same rows, so leaving the history alone would send
    /// the model an answer with no question.
    pub fn rewind(&self) -> bool {
        self.requests.send(Request::Rewind).is_ok()
    }

    /// Run one `!` line through the shell tool, without involving the model.
    ///
    /// The answer arrives as [`WorkerEvent::Agent`] with a
    /// [`AgentEvent::ToolEnd`], which is the row an ordinary shell call leaves.
    pub fn shell(&self, command: impl Into<String>, cwd: impl Into<PathBuf>) -> bool {
        self.requests
            .send(Request::Shell {
                command: command.into(),
                cwd: cwd.into(),
            })
            .is_ok()
    }

    /// Switch model; the next turn is built for it.
    pub fn select_model(&mut self, spec: impl Into<String>) -> bool {
        self.model = spec.into();
        self.requests
            .send(Request::Model(self.model.clone()))
            .is_ok()
    }

    /// Tell the running agent the approval mode changed.
    pub fn set_mode(&self, mode: Mode) -> bool {
        self.requests.send(Request::Mode(mode)).is_ok()
    }

    /// Change the reasoning effort; the running agent takes it on its next
    /// request, and a rebuilt one starts with it.
    pub fn set_effort(&self, effort: Option<niki_config::ReasoningEffort>) -> bool {
        self.requests.send(Request::Effort(effort)).is_ok()
    }

    /// Tell the running agent the policy's write access changed.
    pub fn set_writes(&self, writes: WriteAccess) -> bool {
        self.requests.send(Request::Writes(writes)).is_ok()
    }

    /// Rebuild on the next prompt with the tools registered now.
    ///
    /// Used when an MCP server finishes connecting after the agent was built;
    /// the conversation is kept.
    pub fn refresh_tools(&self) -> bool {
        self.requests.send(Request::RefreshTools).is_ok()
    }

    /// Ask the agent to summarise the turns older than `keep_last`.
    ///
    /// The worker answers with [`WorkerEvent::Compacted`]; a worker with no
    /// provider builder falls back to a model-free fold and reports it.
    pub fn compact(&self, keep_last: usize) -> bool {
        self.requests.send(Request::Compact(keep_last)).is_ok()
    }

    /// Ask the agent for a short recap of the conversation so far.
    ///
    /// The worker answers with [`WorkerEvent::Recap`]; a session with no turn
    /// yet answers with the reason instead of calling a provider.
    pub fn recap(&self) -> bool {
        self.requests.send(Request::Recap).is_ok()
    }

    /// Ask for the agent's [`ContextReport`] and [`SessionUsage`].
    pub fn context(&self) -> bool {
        self.requests.send(Request::Context).is_ok()
    }

    /// Ask for the split of the next request's tokens.
    pub fn audit(&self) -> bool {
        self.requests.send(Request::Audit).is_ok()
    }

    /// Check for a newer release and install it over this binary.
    ///
    /// The answer arrives as [`WorkerEvent::Update`], after the download; the
    /// screen stays live while it runs because this is only a queue send.
    pub fn update(&self) -> bool {
        self.requests.send(Request::Update).is_ok()
    }

    /// Read a page's structure in a headless browser.
    ///
    /// The capture runs on the worker thread, so the screen keeps drawing and
    /// an absent or crashing browser costs one notice, not the session.
    pub fn preview(&self, url: String) -> bool {
        self.requests.send(Request::Preview(url)).is_ok()
    }

    /// Take a PNG of a page, or of one selector's box, on the worker thread.
    ///
    /// Like `/preview`, this only queues the request; the screen keeps drawing
    /// and a failed helper costs one notice.
    pub fn screenshot(&self, url: String, selector: Option<String>) -> bool {
        self.requests
            .send(Request::Screenshot { url, selector })
            .is_ok()
    }

    /// Replace the system prompt the running agent sends.
    ///
    /// `/init` calls this after writing a file. A worker with no agent yet
    /// keeps the value in the host's build closure, which recomposes the
    /// prompt when the first turn builds one.
    pub fn set_system(&self, system: impl Into<String>) -> bool {
        self.requests.send(Request::System(system.into())).is_ok()
    }

    /// Drop the "allow for this session" rules the agent remembers.
    ///
    /// `/clear` calls this: the rules are in memory only, and a fresh session
    /// must not inherit them. A worker with no agent yet has none to drop.
    pub fn clear_approvals(&self) -> bool {
        self.requests.send(Request::ClearApprovals).is_ok()
    }

    /// Replace the conversation the next prompt continues.
    pub fn load_history(&self, messages: Vec<Message>) -> bool {
        self.requests.send(Request::LoadHistory(messages)).is_ok()
    }

    /// Forget the conversation; the next prompt starts from nothing.
    pub fn reset_history(&self) -> bool {
        self.requests.send(Request::ResetHistory).is_ok()
    }

    /// Stop the running turn; the transcript it already produced is kept.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Ask the worker thread to stop serving requests.
    ///
    /// The thread exits its loop at the next request boundary; its events
    /// already queued stay readable until the handle is dropped.
    pub fn shutdown(&self) {
        let _ = self.requests.send(Request::Stop);
    }

    /// Take the next message, if one has arrived.
    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.events.try_recv().ok()
    }

    /// Wait up to `timeout` for the next message.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<WorkerEvent> {
        self.events.recv_timeout(timeout).ok()
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        let _ = self.requests.send(Request::Stop);
    }
}

/// Run one `!` line the way the `shell` tool runs a model's call: same
/// command runner, same 120 s budget, same workspace root.
fn run_shell(
    runtime: &WorkerRuntime,
    cwd: &Path,
    command: &str,
) -> (String, bool, Option<CommandOutcome>) {
    let context = match ToolContext::new(cwd) {
        Ok(context) => context,
        Err(error) => return (format!("error: {error}"), true, None),
    };
    match runtime.block_on(Shell::new().run(json!({ "command": command }), &context)) {
        Ok(output) => {
            let ToolOutput {
                text, execution, ..
            } = output;
            (text, false, execution)
        }
        Err(error) => (format!("error: {error}"), true, None),
    }
}

/// Read the newest release and install it over the running binary.
///
/// `/update` runs this on the worker thread: the download blocks, and the
/// screen must keep drawing while it does. On unix the running file is
/// replaced in place, so the next start runs the new build.
fn update_self() -> anyhow::Result<String> {
    use anyhow::Context as _;

    let current = niki_update::current_version();
    let target = niki_update::Target::current()?;
    let fetch = niki_update::HttpFetch::new()?;
    let api = niki_update::api_base();
    match niki_update::check(&current, &fetch, &api, &target)? {
        niki_update::Outcome::UpToDate { .. } => {
            Ok(format!("niki {current} is the newest release"))
        }
        niki_update::Outcome::Newer(plan) => {
            let executable = std::env::current_exe().context("find the running executable")?;
            let installation = niki_update::install(&plan, &fetch, &executable)?;
            Ok(installation.describe())
        }
    }
}

/// Report the agent's context and usage without printing it.
fn send_context(events: &SyncSender<WorkerEvent>, agent: Option<&Agent>) {
    let (report, usage) = agent.map_or_else(
        || (ContextReport::default(), SessionUsage::default()),
        |agent| (agent.context_report(), agent.session_usage()),
    );
    let _ = events.send(WorkerEvent::Context {
        report,
        usage,
        announce: false,
    });
}

/// The approver the agent calls: it hands the request to the screen and waits
/// for the answer. A screen that has gone away denies, which is the safe answer.
fn approver_for(events: &SyncSender<WorkerEvent>) -> Approver {
    let events = events.clone();
    Box::new(move |request| {
        let (reply, answer) = oneshot::channel();
        if events
            .send(WorkerEvent::Approval { request, reply })
            .is_err()
        {
            return denied();
        }
        Box::pin(async move { answer.await.unwrap_or(Approval::Deny) })
    })
}

fn denied() -> BoxFuture<'static, Approval> {
    Box::pin(async { Approval::Deny })
}

/// The asker `request_user_input` calls: it hands the question to the screen
/// and blocks until the screen answers or drops the reply channel.
///
/// The tool calls this synchronously inside the turn, so the block is on the
/// worker thread only; the screen's event loop keeps drawing.
struct ScreenAsker {
    events: SyncSender<WorkerEvent>,
}

impl Asker for ScreenAsker {
    fn ask(&self, request: AskRequest) -> Result<AskAnswer, AskError> {
        let (reply, answer) = mpsc::channel();
        self.events
            .send(WorkerEvent::Question { request, reply })
            .map_err(|_| {
                AskError::Failed("the screen has gone away; ask in prose instead".to_owned())
            })?;
        answer.recv().unwrap_or_else(|_| {
            Err(AskError::Failed(
                "the question was dismissed; ask in prose instead".to_owned(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> WorkerEvent {
        WorkerEvent::Agent(AgentEvent::Text(value.to_owned()))
    }

    #[test]
    fn adjacent_text_merges_and_keeps_its_place() {
        let mut batch = TextBatcher::new();
        assert!(batch.push(text("he")).0.is_none());
        assert!(batch.push(text("llo")).0.is_none());
        let (before, after) = batch.push(WorkerEvent::Recap(Ok("done".to_owned())));
        match before {
            Some(AgentEvent::Text(run)) => assert_eq!(run, "hello"),
            other => panic!("expected the merged run first, got {other:?}"),
        }
        assert!(
            matches!(after, Some(WorkerEvent::Recap(_))),
            "the event that ended the run must follow it"
        );
        assert!(batch.flush().is_none(), "nothing may be left behind");
    }

    #[test]
    fn trailing_text_waits_for_the_flush() {
        let mut batch = TextBatcher::new();
        assert!(batch.push(text("a")).0.is_none());
        assert!(batch.push(text("b")).0.is_none());
        match batch.flush() {
            Some(AgentEvent::Text(run)) => assert_eq!(run, "ab"),
            other => panic!("expected the merged run, got {other:?}"),
        }
        assert!(batch.flush().is_none(), "a second flush must find nothing");
    }

    #[test]
    fn a_non_text_event_alone_flushes_nothing() {
        let mut batch = TextBatcher::new();
        let (before, after) = batch.push(WorkerEvent::Recap(Err("no".to_owned())));
        assert!(before.is_none());
        assert!(after.is_some());
        assert!(batch.flush().is_none());
    }
}
