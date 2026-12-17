//! The terminal event loop: raw mode, key events, redraws.
//!
//! This is the only module that needs a terminal. Everything it drives is
//! [`App`] and [`WorkerHandle`], so the interesting behaviour is tested without
//! one.

use std::collections::VecDeque;
use std::io::{self, Stdout, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use niki_agent::{Approval, Message, RequestAdmission};
use niki_goal::decision_model::{
    DecisionModel, DecisionRequest, DecisionRole, DecisionRouter, DecisionTask, RouteReason,
    RouteResult,
};
use niki_policy::Mode;
use niki_provider::Usage;
use niki_tools::{AskAnswer, AskError};
use niki_tui_modals::QuestionReply;
use tokio::sync::oneshot;

use crate::app::{App, Command, McpServerInfo};
use crate::clipboard;
use crate::editor::{self, TempPrompt};
use crate::history::History;
use crate::motion;
use crate::ui;
use crate::usage::CommandUsage;
use crate::worker::{TextBatcher, WorkerEvent, WorkerHandle};

/// How long an idle loop waits for input before looking at the worker again.
/// A timeout redraws nothing: an idle session paints only when something
/// changed.
const IDLE_WAIT: Duration = Duration::from_secs(60);
/// How often an idle loop checks for a `[status_line]` program's answer.
const STATUS_SCRIPT_WAIT: Duration = Duration::from_millis(50);
/// How often an idle loop checks for a finished `/diff` collection.
const DIFF_WAIT: Duration = Duration::from_millis(20);
/// How often an idle loop checks for a finished document load. The plan's
/// bound: a load's answer is on screen within two seconds without a keypress.
const FILE_WAIT: Duration = Duration::from_millis(100);
/// Most lines the conversation leaves in the terminal when the app closes.
const EXIT_RECORD_LINES: usize = 400;
/// Turns `/compact` keeps verbatim when the agent summarises the rest.
const COMPACT_KEEP_TURNS: usize = 6;
/// How often a signal-aware event loop wakes to check for a hangup.
const SIGNAL_WAIT: Duration = Duration::from_millis(100);
/// How long a signal shutdown waits for cancelled turns to drop their tools.
const SIGNAL_GRACE: Duration = Duration::from_secs(2);

/// Watch for hangup, termination and interrupt signals on Unix.
///
/// The value is zero while running and the signal number once one arrives.
/// The listener is installed before this returns, so a signal sent right
/// after startup is handled instead of killing the process mid-frame.
fn spawn_signal_watcher() -> Arc<AtomicI32> {
    let flag = Arc::new(AtomicI32::new(0));
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let slot = Arc::clone(&flag);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("niki-signals".to_owned())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = ready_tx.send(());
                    return;
                };
                runtime.block_on(async move {
                    let (mut hangup, mut terminate, mut interrupt) = match (
                        signal(SignalKind::hangup()),
                        signal(SignalKind::terminate()),
                        signal(SignalKind::interrupt()),
                    ) {
                        (Ok(hangup), Ok(terminate), Ok(interrupt)) => {
                            (hangup, terminate, interrupt)
                        }
                        _ => {
                            let _ = ready_tx.send(());
                            return;
                        }
                    };
                    let _ = ready_tx.send(());
                    let number = tokio::select! {
                        _ = hangup.recv() => 1,
                        _ = terminate.recv() => 15,
                        _ = interrupt.recv() => 2,
                    };
                    slot.store(number, Ordering::SeqCst);
                });
            });
        let _ = ready_rx.recv_timeout(Duration::from_secs(2));
    }
    flag
}

/// Run the application until the person leaves it.
///
/// Returns the process exit code: `0` after a normal quit, `130` when the last
/// turn was cancelled, as the headless mode does.
///
/// # Errors
///
/// Returns the terminal failure that stopped the screen. The terminal is
/// restored before the error reaches the caller.
pub fn run(app: App, worker: WorkerHandle) -> io::Result<i32> {
    run_supervised(SessionSupervisor::new(app, worker, None, 1))
}

/// Run the application under a session supervisor until the person leaves.
///
/// The supervisor owns every live session's view and worker; the active one
/// is drawn and takes the keys, the rest keep running and apply their events
/// to their own views. Returns the process exit code as [`run`] does.
///
/// # Errors
///
/// Returns the terminal failure that stopped the screen, as [`run`] does.
pub fn run_supervised(mut supervisor: SessionSupervisor) -> io::Result<i32> {
    supervisor
        .active_app_mut()
        .attach_history(History::from_env());
    supervisor
        .active_app_mut()
        .attach_usage(CommandUsage::from_env());
    let mut screen = Screen::enter()?;
    let outcome = event_loop(&mut screen, &mut supervisor);
    screen.leave();
    let code = outcome?;
    // The alternate screen took the conversation with it; put a plain copy in
    // the terminal's own scrollback, where it can be scrolled and copied.
    if std::env::var("NIKI_EXIT_TRANSCRIPT").map_or(true, |value| value.trim() != "0") {
        let width = crossterm::terminal::size().map_or(100, |(columns, _)| usize::from(columns));
        if let Some(record) = supervisor
            .active_app()
            .exit_record(width, EXIT_RECORD_LINES)
        {
            let mut out = io::stdout();
            let _ = out.write_all(record.as_bytes());
            let _ = out.flush();
        }
    }
    Ok(code)
}

struct Screen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    active: bool,
}

impl Screen {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        enable_modes(&mut stdout)?;
        let terminal = Terminal::new(CrosstermBackend::new(stdout))?;
        Ok(Self {
            terminal,
            active: true,
        })
    }

    fn leave(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let _ = disable_raw_mode();
        let _ = disable_modes(self.terminal.backend_mut());
        let _ = self.terminal.show_cursor();
        // Leave the shell with no title rather than a stale turn state.
        let _ = execute!(io::stdout(), SetTitle(""));
        let _ = io::stdout().flush();
    }

    /// Give the terminal to another program until the returned guard is
    /// dropped.
    ///
    /// The exit steps are best effort: a failure to leave one mode does not
    /// stop the others, and the guard still tries to restore everything on the
    /// way back.
    fn suspend(&mut self) -> Suspended<'_> {
        let _ = disable_raw_mode();
        let _ = disable_modes(self.terminal.backend_mut());
        let _ = self.terminal.show_cursor();
        let _ = io::stdout().flush();
        Suspended { screen: self }
    }

    /// Take the terminal back after [`Self::suspend`], repainting from scratch.
    fn resume(&mut self) -> io::Result<()> {
        enable_raw_mode()?;
        enable_modes(self.terminal.backend_mut())?;
        // The other program painted the primary screen while the alternate one
        // was gone, so the frame ratatui has cached no longer matches the
        // terminal.
        self.terminal.clear()
    }
}

/// A suspended screen. Dropping it restores the terminal, whatever happened
/// while it was suspended — the editor failing is not a reason to leave the
/// person in a cooked tty with no prompt.
struct Suspended<'a> {
    screen: &'a mut Screen,
}

impl Drop for Suspended<'_> {
    fn drop(&mut self) {
        let _ = self.screen.resume();
    }
}

/// The terminal modes the screen needs, in the order they are entered.
///
/// Bracketed paste makes a terminal deliver a paste as one [`Event::Paste`]
/// instead of a burst of key presses, so a pasted newline cannot send the
/// prompt.
fn enable_modes(out: &mut impl Write) -> io::Result<()> {
    execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )
}

/// Undo [`enable_modes`], whatever happened to the screen.
fn disable_modes(out: &mut impl Write) -> io::Result<()> {
    execute!(
        out,
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.leave();
    }
}

/// What a supervised session starts from: an identity to adopt, the model
/// and root to build for, and the conversation its worker continues.
pub struct SessionSeed {
    /// The saved session to reopen, or `None` for a fresh side session.
    pub session_id: Option<String>,
    /// Model spec the new view and worker run.
    pub model: String,
    /// Approval mode the new session starts in.
    pub mode: Mode,
    /// Reasoning effort the new session starts with, or the provider default.
    pub effort: Option<niki_config::ReasoningEffort>,
    /// Directory the new session's tools are rooted at.
    pub cwd: PathBuf,
    /// The conversation the worker continues (empty for a fresh session).
    pub history: Vec<Message>,
    /// Stored rows to replay into the view, for a snapshot or a resume.
    pub stored: Vec<niki_session::Message>,
    /// Evidence text to show first, when the side session shares a selection.
    pub evidence: Option<String>,
    /// What the side session's notice line calls its context.
    pub label: String,
}

/// Builds one live session: a configured view and its worker.
pub trait SessionFactory: Send + Sync {
    /// Create the view and worker for `seed`, already wired to each other
    /// (the view's process registry is the worker's).
    fn create(&self, seed: SessionSeed) -> (App, WorkerHandle);

    /// Create the read-only Planner worker for a live Duo goal.
    ///
    /// Returning `None` leaves the coder working alone and visibly reports
    /// that the second worker is unavailable.
    fn create_planner(&self, _seed: SessionSeed, _model: String) -> Option<WorkerHandle> {
        None
    }

    /// Build the optional decision model for `[duo.decision]`.
    ///
    /// The host only calls this when routing is enabled; a disabled router
    /// must make zero helper calls.
    fn decision_model(
        &self,
        _config: &niki_config::DecisionConfig,
    ) -> Option<Box<dyn DecisionModel + Send>> {
        None
    }
}

/// One live session under the supervisor: its view, its worker, and the
/// channels a running turn is waiting on, kept per session so an answer can
/// never be redirected to the wrong turn.
struct Supervised {
    app: App,
    worker: WorkerHandle,
    reply: Option<oneshot::Sender<Approval>>,
    question_reply: Option<std::sync::mpsc::Sender<Result<AskAnswer, AskError>>>,
    batch: TextBatcher,
    /// Write-capable work waiting for the root's writer permit, in the order it
    /// was submitted. The first entry holds the permit.
    held: VecDeque<Command>,
    /// Whether this slot's worker is running a submitted turn. Tracked here
    /// as well as in the view, so the write gate holds even when a submit
    /// reaches the supervisor without the composer's usual bookkeeping.
    busy: bool,
    /// The live read-only Planner worker for the active Duo goal, when one is
    /// attached.
    planner: Option<PlannerSlot>,
    /// The optional bounded decision router for the active goal.
    router: Option<DecisionRouter>,
}

/// One live Planner worker and the turn it is currently running.
struct PlannerSlot {
    worker: WorkerHandle,
    busy: bool,
    goal_id: String,
    rev: u32,
    turn: u64,
    /// Wake prompts waiting for the cancelled turn to settle.
    pending: VecDeque<String>,
    /// Whether the running turn was cancelled for sleep and its result must
    /// be discarded when it settles.
    discard_current: bool,
}

/// The session supervisor: several live views and workers, one drawn.
///
/// Inactive sessions keep running; their events apply to their own views in
/// fair bounded drains, approvals wait in the owning view until it is active
/// (and are answered there exactly once), and a write-capable turn does not
/// start while another same-root session's turn is running.
pub struct SessionSupervisor {
    sessions: Vec<Supervised>,
    active: usize,
    factory: Option<Arc<dyn SessionFactory>>,
    max_live: usize,
    host: Option<std::sync::mpsc::Receiver<HostEvent>>,
}

/// An update from the host that arrives while the screen is already running.
pub enum HostEvent {
    /// One configured MCP server finished connecting or failed.
    McpServer {
        /// Its state for `/mcp`.
        info: McpServerInfo,
        /// Every tool name registered now: built-ins plus ready servers.
        tools: Vec<String>,
        /// A warning line for the transcript, when the server failed.
        notice: Option<String>,
    },
}

/// What the run loop itself must do with a routed command.
pub enum Routed {
    /// Nothing further: the supervisor already handled it.
    None,
    /// Write this text to the terminal clipboard.
    Copy(String),
    /// Suspend the screen and hand the active draft to the editor.
    EditPrompt,
    /// Leave the application.
    Quit,
}

impl SessionSupervisor {
    /// Supervisor over one starting session, optionally able to spawn more.
    #[must_use]
    pub fn new(
        mut app: App,
        worker: WorkerHandle,
        factory: Option<Arc<dyn SessionFactory>>,
        max_live: usize,
    ) -> Self {
        app.set_supervised(factory.is_some());
        Self {
            sessions: vec![Supervised {
                app,
                worker,
                reply: None,
                question_reply: None,
                batch: TextBatcher::new(),
                held: VecDeque::new(),
                busy: false,
                planner: None,
                router: None,
            }],
            active: 0,
            factory,
            max_live: max_live.clamp(1, 4),
            host: None,
        }
    }

    /// Watch host events delivered while the screen runs, such as MCP
    /// servers finishing their handshake in the background.
    pub fn watch_host(&mut self, receiver: std::sync::mpsc::Receiver<HostEvent>) {
        self.host = Some(receiver);
    }

    /// Whether a host event channel is still open and worth polling.
    #[must_use]
    pub fn watching_host(&self) -> bool {
        self.host.is_some()
    }

    /// Apply every host event that has arrived without waiting.
    fn drain_host(&mut self) -> bool {
        let Some(receiver) = self.host.take() else {
            return false;
        };
        let mut changed = false;
        let mut closed = false;
        loop {
            match receiver.try_recv() {
                Ok(event) => {
                    self.apply_host_event(event);
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }
        if !closed {
            self.host = Some(receiver);
        }
        changed
    }

    fn apply_host_event(&mut self, event: HostEvent) {
        let HostEvent::McpServer {
            info,
            tools,
            notice,
        } = event;
        for slot in &mut self.sessions {
            slot.app.update_mcp_server(info.clone());
            slot.app.set_tools(tools.clone());
            if let Some(notice) = &notice {
                slot.app
                    .transcript
                    .push_notice(format!("warning: {notice}"));
            }
            slot.worker.refresh_tools();
        }
    }

    /// How many sessions are live.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// The active session's worker handle, for hosts and tests that must stop
    /// or inspect a worker directly.
    #[must_use]
    pub fn active_worker(&self) -> &WorkerHandle {
        &self.sessions[self.active].worker
    }

    /// Replace one session's worker, the way a recovery restarts it. The old
    /// handle is dropped, which asks its thread to stop.
    pub fn replace_worker(&mut self, index: usize, worker: WorkerHandle) {
        let slot = &mut self.sessions[index];
        slot.worker = worker;
        slot.busy = false;
        slot.reply = None;
        slot.question_reply = None;
    }

    /// The active session's live planner worker, when one is attached.
    #[must_use]
    pub fn active_planner_worker(&self) -> Option<&WorkerHandle> {
        self.sessions[self.active]
            .planner
            .as_ref()
            .map(|slot| &slot.worker)
    }

    /// Whether the active session's planner is running a turn.
    #[must_use]
    pub fn planner_busy(&self) -> bool {
        self.sessions[self.active]
            .planner
            .as_ref()
            .is_some_and(|slot| slot.busy)
    }

    /// Route one bounded judgment through the active session's optional
    /// router, charging the shared Duo budget for any real helper call.
    ///
    /// A disabled router returns [`RouteResult::Fallback`] with
    /// `RouteReason::Disabled` and makes zero helper calls. The result never
    /// changes a permission or mode.
    pub fn route_decision(&mut self, role: DecisionRole, request: &DecisionRequest) -> RouteResult {
        let index = self.active;
        self.route_decision_at(index, role, request)
    }

    /// Ensure the active session has a router built for its configuration.
    fn ensure_router(&mut self, index: usize) {
        if self.sessions[index].router.is_some() {
            return;
        }
        let config = self.sessions[index].app.duo_config().decision;
        let policy = crate::duo::decision_policy(&config);
        // A disabled router must never build or call the helper model.
        let model = if config.enabled {
            self.factory
                .as_ref()
                .and_then(|factory| factory.decision_model(&config))
        } else {
            None
        };
        self.sessions[index].router = Some(DecisionRouter::new(policy, model));
    }

    /// Route one request, enforcing admission before a helper call and
    /// settling the actual router charge once.
    fn route_decision_at(
        &mut self,
        index: usize,
        role: DecisionRole,
        request: &DecisionRequest,
    ) -> RouteResult {
        if index >= self.sessions.len() {
            return RouteResult::Fallback(RouteReason::Unavailable);
        }
        self.ensure_router(index);
        let Some(mut router) = self.sessions[index].router.take() else {
            return RouteResult::Fallback(RouteReason::Unavailable);
        };
        let policy = router.policy().clone();
        if !policy.enabled {
            let result = router.route(role, request);
            self.sessions[index].router = Some(router);
            return result;
        }
        let input_tokens = request.estimated_input_tokens();
        let cheap_fallback = !policy.allows(request.task)
            || request.authorization
            || input_tokens > policy.max_input_tokens;
        if cheap_fallback {
            let result = router.route(role, request);
            self.sessions[index].router = Some(router);
            let trace = describe_route(role, request, &result);
            self.sessions[index].app.apply_router_trace(trace);
            return result;
        }
        let budget = match self.sessions[index].app.duo_budget_arc() {
            Some(budget) => budget,
            None => self.sessions[index].app.start_duo_budget(),
        };
        let role_label = format!("decision:{}", role.label());
        let ticket = budget
            .admit(
                &role_label,
                u64::from(input_tokens),
                u64::from(policy.max_output_tokens),
            )
            .ok();
        let result = match ticket {
            Some(ticket) => {
                let before = router.usage_for(role);
                let outcome = router.route(role, request);
                let after = router.usage_for(role);
                let calls = after.calls.saturating_sub(before.calls);
                let usage = if calls == 0 {
                    Usage::default()
                } else {
                    Usage {
                        input_tokens: u64::from(
                            after.input_tokens.saturating_sub(before.input_tokens),
                        ),
                        output_tokens: u64::from(
                            after.output_tokens.saturating_sub(before.output_tokens),
                        ),
                    }
                };
                budget.settle(ticket, Some(usage));
                outcome
            }
            None => RouteResult::Fallback(RouteReason::TokenBudgetExhausted),
        };
        self.sessions[index].router = Some(router);
        let trace = describe_route(role, request, &result);
        self.sessions[index].app.apply_router_trace(trace);
        result
    }

    /// Use the optional router for one low-risk task: deduplicating two or
    /// more planner findings. The result is advisory; the peer keeps the
    /// decision and no message is dropped by the helper.
    fn route_planner_messages(&mut self, index: usize, messages: Vec<crate::duo::PeerMessage>) {
        if messages.len() < 2 {
            return;
        }
        let Some((_goal_id, rev, _)) = self.sessions[index].app.active_goal_record() else {
            return;
        };
        let candidates: Vec<String> = messages
            .iter()
            .map(|message| message.event_id.clone())
            .collect();
        let mut request = DecisionRequest::new(
            DecisionTask::Deduplicate,
            format!("r{rev}"),
            "merge duplicate planner findings",
        );
        request.labels = vec!["duplicate".to_owned(), "distinct".to_owned()];
        request.evidence = candidates.clone();
        request.candidates = candidates;
        let _ = self.route_decision_at(index, DecisionRole::Planner, &request);
    }

    /// Build a read-only planner worker through the session factory.
    fn build_planner_worker(&self, index: usize, model: &str) -> Option<WorkerHandle> {
        let factory = self.factory.as_ref()?.clone();
        let app = &self.sessions[index].app;
        if !app.duo_live_enabled() {
            return None;
        }
        let seed = SessionSeed {
            session_id: None,
            model: model.to_owned(),
            mode: niki_agent::planner_mode(),
            effort: app.status.effort,
            cwd: PathBuf::from(&app.status.cwd),
            history: Vec::new(),
            stored: Vec::new(),
            evidence: None,
            label: format!("planner ({model})"),
        };
        factory.create_planner(seed, model.to_owned())
    }

    /// Attach a live planner worker to an active Duo goal, when the factory
    /// offers one. Returns whether a planner is now attached.
    fn attach_planner(&mut self, index: usize) -> bool {
        if self.sessions[index].planner.is_some() {
            return true;
        }
        let duo = self.sessions[index].app.duo_config();
        let coder_model = self.sessions[index].app.status.model.clone();
        let Some((goal_id, rev, _spec)) = self.sessions[index].app.active_goal_record() else {
            return false;
        };
        let model = if duo.planner_model.trim().is_empty() || duo.planner_model == "inherit" {
            coder_model
        } else {
            duo.planner_model
        };
        let Some(worker) = self.build_planner_worker(index, &model) else {
            return false;
        };
        let budget = match self.sessions[index].app.duo_budget_arc() {
            Some(budget) => budget,
            None => self.sessions[index].app.start_duo_budget(),
        };
        worker.set_admission(budget);
        let app = &mut self.sessions[index].app;
        app.planner_restore_goal();
        app.planner_started(&goal_id, rev);
        app.planner_set_working(false);
        self.sessions[index].planner = Some(PlannerSlot {
            worker,
            busy: false,
            goal_id,
            rev,
            turn: 0,
            pending: VecDeque::new(),
            discard_current: false,
        });
        true
    }

    /// Submit one planner turn, queueing when the planner is busy.
    fn dispatch_planner_prompt(&mut self, index: usize, prompt: String) -> bool {
        let busy = match self.sessions[index].planner.as_ref() {
            Some(slot) => slot.busy,
            None => return false,
        };
        if busy {
            if let Some(slot) = self.sessions[index].planner.as_mut() {
                slot.pending.push_back(prompt);
            }
            return true;
        }
        if self.sessions[index].app.planner_manual_sleep() {
            return false;
        }
        let Some((goal_id, rev, _)) = self.sessions[index].app.active_goal_record() else {
            return false;
        };
        let turn = self.sessions[index].app.planner_begin_turn();
        let sent = {
            let Some(slot) = self.sessions[index].planner.as_mut() else {
                return false;
            };
            if slot.worker.alive() {
                slot.goal_id = goal_id;
                slot.rev = rev;
                slot.turn = turn;
                slot.busy = true;
                slot.worker.submit(prompt)
            } else {
                false
            }
        };
        if sent {
            self.sessions[index].app.planner_set_working(true);
        } else if let Some(slot) = self.sessions[index].planner.as_mut() {
            slot.busy = false;
        }
        sent
    }

    /// Submit a queued wake prompt once the previous turn settled.
    fn dispatch_pending_planner(&mut self, index: usize) -> bool {
        if self.sessions[index].app.planner_manual_sleep() {
            return false;
        }
        let next = {
            let Some(slot) = self.sessions[index].planner.as_mut() else {
                return false;
            };
            if slot.busy || !slot.worker.alive() {
                return false;
            }
            slot.pending.pop_front()
        };
        match next {
            Some(prompt) => self.dispatch_planner_prompt(index, prompt),
            None => false,
        }
    }

    /// Give the planner one turn when it is eligible and idle.
    fn schedule_planner(&mut self, index: usize) -> bool {
        if !self.sessions[index].app.duo_live_enabled()
            || self.sessions[index].app.planner_manual_sleep()
            || !self.sessions[index].app.planner_eligible()
            || !self.sessions[index].app.goal_active()
            || self.sessions[index].planner.is_none()
        {
            return false;
        }
        let busy = self.sessions[index]
            .planner
            .as_ref()
            .is_some_and(|slot| slot.busy || !slot.pending.is_empty());
        if busy {
            return false;
        }
        let Some(prompt) = self.sessions[index].app.duo_planner_prompt() else {
            return false;
        };
        self.dispatch_planner_prompt(index, prompt)
    }

    /// Stop the live planner worker and clear its binding, keeping the
    /// transcript and decision log.
    fn stop_planner(&mut self, index: usize) {
        if let Some(slot) = self.sessions[index].planner.take() {
            slot.worker.cancel();
        }
        self.sessions[index].app.planner_detached();
    }

    /// Fold events from one session's planner worker.
    fn drain_planner(&mut self, index: usize) -> bool {
        let mut changed = false;
        let mut folded = 0usize;
        loop {
            if folded >= 128 {
                break;
            }
            let message = match self.sessions[index].planner.as_mut() {
                Some(slot) => slot.worker.try_recv(),
                None => break,
            };
            let Some(message) = message else {
                break;
            };
            folded += 1;
            changed = true;
            match message {
                WorkerEvent::Agent(event) => {
                    self.sessions[index].app.apply_planner_event(event);
                }
                WorkerEvent::Finished(result) => {
                    let manual_sleep = self.sessions[index].app.planner_manual_sleep();
                    let settled = match self.sessions[index].planner.as_mut() {
                        Some(slot) => {
                            let discard = slot.discard_current;
                            slot.discard_current = false;
                            slot.busy = false;
                            Some((discard, slot.goal_id.clone(), slot.rev, slot.turn))
                        }
                        None => None,
                    };
                    let Some((discard, goal_id, rev, turn)) = settled else {
                        break;
                    };
                    if manual_sleep || discard {
                        self.sessions[index].app.planner_set_working(false);
                        let _ = self.dispatch_pending_planner(index);
                        continue;
                    }
                    let block = self.sessions[index]
                        .app
                        .finish_planner(result, &goal_id, rev, turn);
                    let messages = self.sessions[index].app.planner_last_messages().to_vec();
                    if !messages.is_empty() {
                        self.route_planner_messages(index, messages.clone());
                    }
                    if let Some(block) = block {
                        self.sessions[index].worker.deliver_peer(block);
                    }
                    let failed = self.sessions[index].app.planner_last_error().is_some();
                    let pending = self.dispatch_pending_planner(index);
                    if !pending
                        && !failed
                        && messages.is_empty()
                        && self.sessions[index].app.planner_eligible()
                        && self.sessions[index].app.goal_active()
                    {
                        let _ = self.schedule_planner(index);
                    }
                }
                WorkerEvent::Approval { reply, .. } => {
                    let _ = reply.send(Approval::Deny);
                    self.sessions[index]
                        .app
                        .transcript
                        .push_notice("planner requested approval; refused by the read-only role");
                }
                WorkerEvent::Question { .. }
                | WorkerEvent::History(_)
                | WorkerEvent::Context { .. }
                | WorkerEvent::Audit(_)
                | WorkerEvent::Compacted { .. }
                | WorkerEvent::Recap(_)
                | WorkerEvent::Update(_)
                | WorkerEvent::Preview(_)
                | WorkerEvent::Screenshot(_) => {}
            }
        }
        let dead = self.sessions[index]
            .planner
            .as_ref()
            .is_some_and(|slot| slot.busy && !slot.worker.alive());
        if dead {
            let settled = self.sessions[index].planner.as_mut().map(|slot| {
                slot.busy = false;
                (slot.goal_id.clone(), slot.rev, slot.turn)
            });
            if let Some((goal_id, rev, turn)) = settled {
                let _ = self.sessions[index].app.finish_planner(
                    Err("the planner worker stopped".to_owned()),
                    &goal_id,
                    rev,
                    turn,
                );
            }
            changed = true;
        }
        changed
    }

    /// The drawn session's index.
    #[must_use]
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The drawn session's view.
    #[must_use]
    pub fn active_app(&self) -> &App {
        &self.sessions[self.active].app
    }

    /// The drawn session's view, mutably (keys, clicks, the wheel).
    pub fn active_app_mut(&mut self) -> &mut App {
        &mut self.sessions[self.active].app
    }

    /// A live session's view by index, for tests and diagnostics.
    #[must_use]
    pub fn app_at(&self, index: usize) -> Option<&App> {
        self.sessions.get(index).map(|slot| &slot.app)
    }

    /// Make another live session the drawn one. Nothing stops running.
    pub fn activate_index(&mut self, index: usize) -> bool {
        if index < self.sessions.len() {
            self.active = index;
            true
        } else {
            false
        }
    }

    /// The drawn session's saved id, when it has one.
    #[must_use]
    pub fn active_session_id(&self) -> Option<String> {
        self.sessions[self.active]
            .app
            .session_id()
            .map(str::to_owned)
    }

    /// Open a side session beside the active one and switch to it.
    ///
    /// The parent keeps its worker and turn; the side session starts with
    /// its own view, draft and history. At the live cap it refuses and says
    /// so on the active view rather than stopping anything.
    pub fn open_side(
        &mut self,
        history: Vec<Message>,
        stored: Vec<niki_session::Message>,
        report: niki_agent::ReplayReport,
        evidence: Option<String>,
        label: &str,
    ) -> bool {
        let Some(factory) = self.factory.clone() else {
            self.active_app_mut()
                .transcript
                .push_notice("/side needs the session supervisor; this screen runs one session");
            return false;
        };
        if self.sessions.len() >= self.max_live {
            let max_live = self.max_live;
            self.active_app_mut().transcript.push_notice(format!(
                "live session limit ({max_live}) reached; switch with /resume instead"
            ));
            return false;
        }
        let (model, mode, effort, cwd) = {
            let app = self.active_app();
            (
                app.status.model.clone(),
                app.status.mode,
                app.status.effort,
                PathBuf::from(&app.status.cwd),
            )
        };
        let seed = SessionSeed {
            session_id: None,
            model,
            mode,
            effort,
            cwd,
            history: history.clone(),
            stored: stored.clone(),
            evidence: evidence.clone(),
            label: label.to_owned(),
        };
        let (mut app, worker) = factory.create(seed);
        app.set_supervised(true);
        app.set_processes(worker.processes());
        match &evidence {
            Some(text) => app.seed_evidence(text, label),
            None => {
                if !stored.is_empty() {
                    // One restore operation, the one `/resume` runs: the side
                    // view warns about unfinished calls and missing media
                    // instead of replaying a stopped call as if it finished.
                    let id = label
                        .strip_prefix("snapshot of ")
                        .unwrap_or_default()
                        .to_owned();
                    app.restore_stored(&id, &stored, &report);
                }
                app.transcript.push_notice(format!("side session: {label}"));
            }
        }
        if !history.is_empty() {
            worker.load_history(history);
        }
        apply_pending_policy(&mut app, &worker);
        self.sessions.push(Supervised {
            app,
            worker,
            reply: None,
            question_reply: None,
            batch: TextBatcher::new(),
            held: VecDeque::new(),
            busy: false,
            planner: None,
            router: None,
        });
        self.active = self.sessions.len() - 1;
        true
    }

    /// Switch the active view to a saved session.
    ///
    /// A live session is already in memory and becomes active as-is; a saved
    /// one under the live cap is seeded into a new supervised session; at
    /// the cap (or across roots) the active view reloads it the classic way,
    /// which is also what stops nothing silently: the reload refuses while
    /// its own turn runs, and says so.
    pub fn switch_to(&mut self, id: &str) -> bool {
        if let Some(position) = self
            .sessions
            .iter()
            .position(|slot| slot.app.session_id() == Some(id))
        {
            self.active = position;
            return true;
        }
        if self.factory.is_some() && self.sessions.len() < self.max_live {
            let seeded = {
                let app = self.active_app();
                app.session_seed(id)
            };
            if let Some((stored, history, seed_cwd, report)) = seeded {
                let (model, mode, effort, cwd) = {
                    let app = self.active_app();
                    (
                        app.status.model.clone(),
                        app.status.mode,
                        app.status.effort,
                        PathBuf::from(&app.status.cwd),
                    )
                };
                if same_root(&seed_cwd, &cwd.to_string_lossy()) {
                    let factory = self.factory.clone().expect("checked above");
                    let seed = SessionSeed {
                        session_id: Some(id.to_owned()),
                        model,
                        mode,
                        effort,
                        cwd,
                        history: history.clone(),
                        stored: stored.clone(),
                        evidence: None,
                        label: format!("resumed {id}"),
                    };
                    let (mut app, worker) = factory.create(seed);
                    app.set_supervised(true);
                    app.set_processes(worker.processes());
                    // One restore operation, the one `/resume` runs: the
                    // seeded view warns about unfinished calls and missing
                    // media and reuses the saved view state, exactly as a
                    // reloaded view does.
                    app.restore_stored(id, &stored, &report);
                    app.transcript
                        .push_notice(format!("resumed {id} as a live session"));
                    if !history.is_empty() {
                        worker.load_history(history);
                    }
                    apply_pending_policy(&mut app, &worker);
                    self.sessions.push(Supervised {
                        app,
                        worker,
                        reply: None,
                        question_reply: None,
                        batch: TextBatcher::new(),
                        held: VecDeque::new(),
                        busy: false,
                        planner: None,
                        router: None,
                    });
                    self.active = self.sessions.len() - 1;
                    return true;
                }
            }
        }
        // Fallback: reload into the active view and worker, as one session did.
        let Some(command) = self.sessions[self.active].app.resume_reload(Some(id)) else {
            return false;
        };
        if let Command::LoadHistory(messages) = command {
            let slot = &mut self.sessions[self.active];
            slot.worker.load_history(messages);
            apply_pending_policy(&mut slot.app, &slot.worker);
        }
        true
    }

    /// Whether a write-capable turn in `index` must wait for another
    /// same-root session's running turn.
    ///
    /// Only a writer that actually holds the permit blocks others: a busy
    /// session (its turn is running), or one with a running background
    /// process, which owns the workspace for its lifetime. Queued work waits
    /// without holding anything, so waiters never block each other.
    fn write_conflict(&self, index: usize) -> bool {
        let me = &self.sessions[index];
        if me.app.status.writes == niki_policy::WriteAccess::Deny {
            return false;
        }
        self.sessions.iter().enumerate().any(|(other, slot)| {
            other != index
                && slot.app.status.writes != niki_policy::WriteAccess::Deny
                && same_root(&slot.app.status.cwd, me.app.status.cwd.as_str())
                && (slot.busy || slot.app.has_running_processes())
        })
    }

    /// Send a submit/shell command to one session's worker, queueing it
    /// while another same-root writer holds the permit. Returns whether the
    /// command reached a live worker.
    fn dispatch_to(&mut self, index: usize, command: Command) -> bool {
        let held = self.write_conflict(index);
        let dead = match &command {
            Command::Submit(_) | Command::SubmitImages { .. } => {
                !self.sessions[index].worker.alive()
            }
            _ => false,
        };
        if dead {
            // The worker thread is gone; report the lost prompt instead of
            // queueing it for a worker that will never drain the queue.
            if let Command::Submit(text) | Command::SubmitImages { text, .. } = &command {
                self.sessions[index].app.transcript.push_error(format!(
                    "the worker stopped; this prompt was not sent: {text}"
                ));
            }
            return false;
        }
        if held {
            self.sessions[index].held.push_back(command);
            return true;
        }
        match command {
            Command::Submit(prompt) => {
                self.sessions[index].busy = true;
                self.sessions[index].worker.submit(prompt)
            }
            Command::SubmitImages { text, images } => {
                self.sessions[index].busy = true;
                self.sessions[index].worker.submit_with_images(text, images)
            }
            Command::Shell(command) => {
                let cwd = PathBuf::from(self.sessions[index].app.status.cwd.clone());
                self.sessions[index].worker.shell(command, cwd)
            }
            _ => true,
        }
    }

    /// Release queued work whose same-root writer finished.
    ///
    /// Queue order is submission order: the head of each root's queue runs
    /// before anything behind it. A released submit takes the permit before
    /// its worker is asked, so a later waiter still sees a running writer.
    fn release_held(&mut self) -> bool {
        let mut released = false;
        for index in 0..self.sessions.len() {
            while let Some(command) = self.sessions[index].held.front().cloned() {
                if self.write_conflict(index) {
                    break;
                }
                self.sessions[index].held.pop_front();
                if !self.dispatch_to(index, command) {
                    // The worker died while its work was queued; the rest of
                    // this queue would land the same way.
                    break;
                }
                released = true;
            }
        }
        released
    }

    /// Apply one worker event to its own session's view.
    ///
    /// Returns the session label when an approval or question arrived for a
    /// session that is not drawn, so the drain can point at it once.
    fn apply_worker_event(&mut self, index: usize, message: WorkerEvent) -> Option<String> {
        let active = self.active;
        let mut label = None;
        match message {
            WorkerEvent::Agent(event) => {
                let relevant = match &event {
                    niki_agent::AgentEvent::Mutation(_) => true,
                    niki_agent::AgentEvent::ToolEnd { name, is_error, .. } => {
                        !*is_error && matches!(name.as_str(), "shell" | "write_file" | "edit_file")
                    }
                    _ => false,
                };
                self.sessions[index].app.apply(event);
                if relevant && self.sessions[index].app.planner_wake_on_evidence() {
                    let _ = self.schedule_planner(index);
                }
            }
            WorkerEvent::Approval { request, reply } => {
                self.sessions[index].reply = Some(reply);
                self.sessions[index].app.request_approval(request);
                if index != active {
                    label = Some(session_label(&self.sessions[index].app));
                }
            }
            WorkerEvent::Question { request, reply } => {
                self.sessions[index].question_reply = Some(reply);
                self.sessions[index].app.request_question(request);
                if index != active {
                    label = Some(session_label(&self.sessions[index].app));
                }
            }
            WorkerEvent::Finished(result) => {
                self.sessions[index].busy = false;
                self.sessions[index].reply = None;
                self.sessions[index].question_reply = None;
                let next = self.sessions[index].app.finish(result);
                if let Some(command) = next {
                    self.dispatch_to(index, command);
                }
                if self.sessions[index].planner.is_some() && !self.sessions[index].app.goal_active()
                {
                    self.stop_planner(index);
                } else {
                    let _ = self.schedule_planner(index);
                }
            }
            WorkerEvent::Audit(audit) => self.sessions[index].app.show_audit(audit),
            WorkerEvent::Context {
                report,
                usage,
                announce,
            } => {
                if announce {
                    self.sessions[index].app.show_context(report, usage);
                } else {
                    self.sessions[index].app.set_context(report, usage);
                }
            }
            WorkerEvent::Compacted { result, fallback } => {
                self.sessions[index].app.compacted(result, fallback);
            }
            WorkerEvent::Recap(result) => self.sessions[index].app.recapped(result),
            WorkerEvent::History(messages) => {
                self.sessions[index].app.keep_history(&messages);
            }
            WorkerEvent::Update(result) => self.sessions[index].app.updated(result),
            WorkerEvent::Preview(result) => self.sessions[index].app.previewed(result),
            WorkerEvent::Screenshot(result) => {
                self.sessions[index].app.previewed_screenshot(result);
            }
        }
        label
    }

    /// One fair drain over every worker: a bounded pass per session, text
    /// batched per session, then held submits released.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        for index in 0..self.sessions.len() {
            let mut folded = 0usize;
            while folded < 128 {
                let Some(message) = self.sessions[index].worker.try_recv() else {
                    break;
                };
                folded += 1;
                changed = true;
                let (text, message) = self.sessions[index].batch.push(message);
                if let Some(event) = text {
                    self.sessions[index].app.apply(event);
                }
                let Some(message) = message else {
                    continue;
                };
                if let Some(label) = self.apply_worker_event(index, message) {
                    self.sessions[self.active]
                        .app
                        .transcript
                        .push_notice(format!(
                            "session {label} needs input; /resume {label} to answer it there"
                        ));
                }
            }
            if let Some(event) = self.sessions[index].batch.flush() {
                self.sessions[index].app.apply(event);
                changed = true;
            }
            if self.sessions[index].busy && !self.sessions[index].worker.alive() {
                // The worker thread is gone; no Finished event can arrive, so
                // free the session here instead of leaving it busy forever.
                self.sessions[index].busy = false;
                self.sessions[index].reply = None;
                self.sessions[index].question_reply = None;
                let _ = self.sessions[index]
                    .app
                    .finish(Err("the worker stopped; its turn is unfinished".to_owned()));
                changed = true;
            }
            if self.drain_planner(index) {
                changed = true;
            }
        }
        if self.release_held() {
            changed = true;
        }
        changed
    }

    /// Route one command from the active view to its worker (or the loop).
    pub fn route_active(&mut self, command: Command) -> Routed {
        let index = self.active;
        match command {
            Command::Submit(_) | Command::SubmitImages { .. } | Command::Shell(_) => {
                self.dispatch_to(index, command);
                Routed::None
            }
            Command::Steer(text) => {
                self.sessions[index].worker.steer(text);
                Routed::None
            }
            Command::Rewind => {
                self.sessions[index].worker.rewind();
                Routed::None
            }
            Command::Cancel => {
                let slot = &mut self.sessions[index];
                slot.reply = None;
                slot.question_reply = None;
                // A cancel stops the running turn and retracts anything still
                // queued: a held submission must never start because the
                // writer it waited for finished after the person gave up.
                slot.held.clear();
                slot.worker.cancel();
                if !slot.busy && slot.app.status.turn.is_busy() {
                    // The view was marked Working when the submission was
                    // written down, but the worker never received it. Settle
                    // the turn here so the canceled slot stops holding the
                    // root's writer gate for work that never ran.
                    slot.app.apply(niki_agent::AgentEvent::Cancelled);
                    let outcome = niki_agent::RunOutcome {
                        text: String::new(),
                        steps: 0,
                        tool_calls: 0,
                        stop: niki_agent::StopReason::Other("cancelled".to_owned()),
                        usage: niki_agent::Usage::default(),
                    };
                    let _ = slot.app.finish(Ok(outcome));
                }
                Routed::None
            }
            Command::Mode(mode) => {
                self.sessions[index].worker.set_mode(mode);
                Routed::None
            }
            Command::Answer(answer) => {
                if let Some(reply) = self.sessions[index].reply.take() {
                    let _ = reply.send(answer);
                }
                Routed::None
            }
            Command::AnswerQuestion(answer) => {
                if let Some(reply) = self.sessions[index].question_reply.take() {
                    let result = match answer {
                        QuestionReply::Choice(label) => Ok(AskAnswer::Choice(label)),
                        QuestionReply::Choices(labels) => Ok(AskAnswer::Choices(labels)),
                        QuestionReply::Freeform(text) => Ok(AskAnswer::Freeform(text)),
                        QuestionReply::Cancelled => Err(AskError::Failed(
                            "the question was cancelled; ask again or continue without it"
                                .to_owned(),
                        )),
                    };
                    let _ = reply.send(result);
                }
                Routed::None
            }
            Command::SelectModel(spec) => {
                self.sessions[index].app.status.set_model(&spec);
                self.sessions[index].worker.select_model(spec);
                Routed::None
            }
            Command::SelectEffort(effort) => {
                self.sessions[index].worker.set_effort(effort);
                Routed::None
            }
            Command::Compact => {
                self.sessions[index].worker.compact(COMPACT_KEEP_TURNS);
                Routed::None
            }
            Command::Recap => {
                self.sessions[index].worker.recap();
                Routed::None
            }
            Command::Context => {
                self.sessions[index].worker.context();
                Routed::None
            }
            Command::Audit => {
                self.sessions[index].worker.audit();
                Routed::None
            }
            Command::Update => {
                self.sessions[index].worker.update();
                Routed::None
            }
            Command::Preview(url) => {
                self.sessions[index].worker.preview(url);
                Routed::None
            }
            Command::Screenshot { url, selector } => {
                self.sessions[index].worker.screenshot(url, selector);
                Routed::None
            }
            Command::RefreshSystem(system) => {
                self.sessions[index].worker.set_system(system);
                Routed::None
            }
            Command::ClearApprovals => {
                self.sessions[index].worker.reset_history();
                self.sessions[index].worker.clear_approvals();
                Routed::None
            }
            Command::LoadHistory(messages) => {
                let slot = &mut self.sessions[index];
                slot.worker.load_history(messages);
                apply_pending_policy(&mut slot.app, &slot.worker);
                Routed::None
            }
            Command::SwitchSession(id) => {
                self.switch_to(&id);
                Routed::None
            }
            Command::OpenSide {
                history,
                stored,
                report,
                evidence,
                label,
            } => {
                self.open_side(history, stored, report, evidence, &label);
                Routed::None
            }
            Command::DuoStart {
                coder_prompt,
                planner_prompt,
                planner_model,
                goal_id,
                rev,
            } => {
                self.sessions[index].router = None;
                self.ensure_router(index);
                let budget = match self.sessions[index].app.duo_budget_arc() {
                    Some(budget) => budget,
                    None => self.sessions[index].app.start_duo_budget(),
                };
                if let Some(old) = self.sessions[index].planner.take() {
                    old.worker.cancel();
                }
                match self.build_planner_worker(index, &planner_model) {
                    Some(worker) => {
                        worker.set_admission(budget.clone());
                        self.sessions[index].app.planner_restore_goal();
                        self.sessions[index].app.planner_started(&goal_id, rev);
                        self.sessions[index].app.planner_set_working(false);
                        self.sessions[index].planner = Some(PlannerSlot {
                            worker,
                            busy: false,
                            goal_id,
                            rev,
                            turn: 0,
                            pending: VecDeque::new(),
                            discard_current: false,
                        });
                        let _ = self.dispatch_planner_prompt(index, planner_prompt);
                    }
                    None => {
                        self.sessions[index]
                            .app
                            .transcript
                            .push_notice("planner worker unavailable; the coder continues alone");
                    }
                }
                self.sessions[index].worker.set_admission(budget);
                self.dispatch_to(index, Command::Submit(coder_prompt));
                Routed::None
            }
            Command::PlannerSubmit(text) => {
                if !self.dispatch_planner_prompt(index, text)
                    && !self.sessions[index].app.planner_manual_sleep()
                {
                    self.sessions[index]
                        .app
                        .transcript
                        .push_notice("planner worker unavailable; the message was not sent");
                }
                Routed::None
            }
            Command::PlannerSteer(text) => {
                if let Some(slot) = self.sessions[index].planner.as_ref() {
                    slot.worker.steer(text);
                }
                Routed::None
            }
            Command::PlannerSleep => {
                if let Some(slot) = self.sessions[index].planner.as_mut() {
                    if slot.busy {
                        slot.discard_current = true;
                        slot.worker.cancel();
                    }
                    slot.pending.clear();
                }
                Routed::None
            }
            Command::PlannerWake { prompt } => {
                if self.sessions[index].planner.is_none() && !self.attach_planner(index) {
                    self.sessions[index]
                        .app
                        .transcript
                        .push_notice("planner worker unavailable; the planner stayed asleep");
                    return Routed::None;
                }
                let alive = self.sessions[index]
                    .planner
                    .as_ref()
                    .is_some_and(|slot| slot.worker.alive());
                if !alive {
                    self.stop_planner(index);
                    if !self.attach_planner(index) {
                        self.sessions[index]
                            .app
                            .transcript
                            .push_notice("planner worker unavailable; the planner stayed asleep");
                        return Routed::None;
                    }
                }
                let _ = self.dispatch_planner_prompt(index, prompt);
                Routed::None
            }
            Command::PlannerStop => {
                self.stop_planner(index);
                self.sessions[index].router = None;
                Routed::None
            }
            Command::Copy(text) => Routed::Copy(text),
            Command::EditPrompt => Routed::EditPrompt,
            Command::Quit => Routed::Quit,
        }
    }

    /// Submit a prompt to the active session's worker, through the same
    /// write gate the keys use. For hosts and tests driving the supervisor
    /// directly.
    pub fn submit_active(&mut self, prompt: String) -> bool {
        let index = self.active;
        self.dispatch_to(index, Command::Submit(prompt))
    }

    /// Stop every live turn and background job after a terminating signal.
    ///
    /// The worker turns are cancelled and their events discarded, so a tool
    /// that was running keeps its journaled start without a fabricated end:
    /// the next resume reports its outcome as unknown. Waiting for each turn
    /// to unwind drops its tool future, which kills the tool's process group.
    pub fn shutdown_for_signal(&mut self, grace: Duration) {
        for slot in &mut self.sessions {
            slot.worker.cancel();
            slot.worker.processes().stop_all();
            if let Some(planner) = &slot.planner {
                planner.worker.cancel();
                planner.worker.processes().stop_all();
            }
        }
        let deadline = Instant::now() + grace;
        loop {
            let mut running = false;
            for slot in &mut self.sessions {
                while slot.worker.try_recv().is_some() {}
                running |= slot.worker.is_running();
                if let Some(planner) = &slot.planner {
                    while planner.worker.try_recv().is_some() {}
                    running |= planner.worker.is_running();
                }
            }
            if !running || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for slot in &mut self.sessions {
            slot.worker.processes().stop_all();
            slot.app.remember_for_exit();
        }
    }

    /// Save every live view and stop every worker, for a quit.
    pub fn remember_all_for_exit(&mut self) {
        for slot in &mut self.sessions {
            slot.app.remember_for_exit();
            slot.worker.cancel();
        }
    }
}

fn session_label(app: &App) -> String {
    app.session_id()
        .map_or_else(|| "side session".to_owned(), str::to_owned)
}

fn describe_route(role: DecisionRole, request: &DecisionRequest, result: &RouteResult) -> String {
    match result {
        RouteResult::Routed(answer) => {
            let choice = answer.choice.clone().unwrap_or_else(|| {
                if answer.labels.is_empty() {
                    "grouped".to_owned()
                } else {
                    answer
                        .labels
                        .iter()
                        .map(|(candidate, label)| format!("{candidate}={label}"))
                        .collect::<Vec<_>>()
                        .join(",")
                }
            });
            let cached = if answer.cached {
                " (cached; no new charge)"
            } else {
                ""
            };
            format!(
                "{} {} routed: {choice}{cached}",
                role.label(),
                request.task.label()
            )
        }
        RouteResult::Fallback(reason) => format!(
            "{} {} bounded fallback ({reason:?})",
            role.label(),
            request.task.label()
        ),
    }
}

/// How long one pass of the event loop waits for input.
///
/// A turn animates on its own clock; a `/diff` collection, a document load
/// and a `[status_line]` program each answer through a poll, so each gets a
/// wait short enough that its answer reaches the screen without a keypress.
/// An idle screen sleeps the full idle period and redraws nothing.
fn idle_wait(busy: bool, pending: bool, loading: bool, script: bool) -> Duration {
    if busy {
        motion::LOADING_INTERVAL
    } else if pending {
        DIFF_WAIT
    } else if loading {
        // A document load must land without a keypress: poll it on its
        // own clock instead of sleeping the idle period away.
        FILE_WAIT
    } else if script {
        STATUS_SCRIPT_WAIT
    } else {
        IDLE_WAIT
    }
}

/// Hand a restored mode or write restriction to a session's worker.
fn apply_pending_policy(app: &mut App, worker: &WorkerHandle) {
    if let Some(mode) = app.take_pending_mode() {
        worker.set_mode(mode);
    }
    if let Some(writes) = app.take_pending_writes() {
        worker.set_writes(writes);
    }
}

fn same_root(left: &str, right: &str) -> bool {
    let canon = |path: &str| {
        PathBuf::from(path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(path))
    };
    canon(left) == canon(right)
}

fn event_loop(screen: &mut Screen, supervisor: &mut SessionSupervisor) -> io::Result<i32> {
    // A hangup or termination request restores the terminal and stops work
    // instead of letting the default disposition kill the process mid-turn.
    let signal = spawn_signal_watcher();
    // The title last written, so an idle frame costs no terminal write.
    let mut title = String::new();
    let draw = std::time::Instant::now();
    screen
        .terminal
        .draw(|frame| ui::draw(frame, supervisor.active_app_mut()))?;
    supervisor.active_app_mut().record_frame(draw.elapsed(), 0);
    show_title(supervisor.active_app(), &mut title);
    loop {
        let received = signal.load(Ordering::SeqCst);
        if received != 0 {
            supervisor.shutdown_for_signal(SIGNAL_GRACE);
            return Ok(128 + received);
        }
        let mut changed = supervisor.drain();
        changed |= supervisor.drain_host();
        let host_watching = supervisor.watching_host();
        let mut any_busy = false;
        let mut any_pending = false;
        let mut any_loading = false;
        for slot in &mut supervisor.sessions {
            if slot.app.status.turn.is_busy() {
                slot.app.tick();
                any_busy = true;
                changed = true;
            }
            any_pending |= slot.app.diff_pending() || slot.app.takes_running();
            any_loading |= slot.app.files_loading();
            if slot.app.poll_diff()
                || slot.app.poll_takes()
                || slot.app.poll_file()
                || slot.app.poll_active_file_stale()
                || slot.app.poll_checks_tree()
            {
                changed = true;
            }
        }
        if let Ok(size) = screen.terminal.size() {
            for slot in &mut supervisor.sessions {
                slot.app.set_viewport(size.width, size.height);
            }
        }
        {
            let app = supervisor.active_app_mut();
            app.sync_status_script();
            if app.poll_status_script() {
                changed = true;
            }
        }
        if changed {
            let draw = std::time::Instant::now();
            screen
                .terminal
                .draw(|frame| ui::draw(frame, supervisor.active_app_mut()))?;
            supervisor.active_app_mut().record_frame(draw.elapsed(), 0);
            show_title(supervisor.active_app(), &mut title);
        }

        let wait = idle_wait(
            any_busy,
            any_pending,
            any_loading || host_watching,
            supervisor.active_app().status_script_pending(),
        );
        // Wake at least on the signal clock so a hangup on an idle screen is
        // still handled promptly; the check costs one atomic load and no
        // redraw.
        let wait = wait.min(SIGNAL_WAIT);
        if !event::poll(wait)? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if let Some(command) = supervisor.active_app_mut().handle_key(key) {
                    match supervisor.route_active(command) {
                        Routed::Copy(text) => {
                            let mut out = io::stdout();
                            let _ = clipboard::copy(&mut out, &text);
                        }
                        Routed::EditPrompt => {
                            edit_prompt(screen, supervisor.active_app_mut());
                            title.clear();
                        }
                        Routed::Quit => {
                            let code = exit_code(supervisor.active_app());
                            supervisor.remember_all_for_exit();
                            return Ok(code);
                        }
                        Routed::None => {}
                    }
                }
            }
            Event::Mouse(mouse) => {
                let app = supervisor.active_app_mut();
                match mouse.kind {
                    MouseEventKind::ScrollUp => app.wheel_at(true, Some((mouse.column, mouse.row))),
                    MouseEventKind::ScrollDown => {
                        app.wheel_at(false, Some((mouse.column, mouse.row)));
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        app.click(mouse.column, mouse.row);
                    }
                    MouseEventKind::Drag(MouseButton::Left) => {
                        app.drag_splitter_to(mouse.column, mouse.row);
                    }
                    MouseEventKind::Up(MouseButton::Left) => {
                        app.release_splitter();
                    }
                    _ => {}
                }
            }
            Event::Paste(text) => supervisor.active_app_mut().handle_paste(&text),
            _ => {}
        }
        let draw = std::time::Instant::now();
        screen
            .terminal
            .draw(|frame| ui::draw(frame, supervisor.active_app_mut()))?;
        supervisor.active_app_mut().record_frame(draw.elapsed(), 0);
        show_title(supervisor.active_app(), &mut title);
    }
}

/// Write the window title, when the effect is on and it has changed.
///
/// An idle session rewrites nothing: the title is compared against the last
/// one written, so a quiet frame costs no terminal write.
fn show_title(app: &App, last: &mut String) {
    if !app.effects.title {
        return;
    }
    let next = app.title();
    if next == *last {
        return;
    }
    if execute!(io::stdout(), SetTitle(next.clone())).is_ok() {
        *last = next;
    }
}

/// Hand the draft to the person's editor and take back what it left.
///
/// The file is written before the screen is suspended, so a failure to write it
/// leaves the UI untouched. The [`Suspended`] guard keeps the terminal out of
/// the app's hands for exactly the editor's lifetime, including the path where
/// the editor cannot start.
fn edit_prompt(screen: &mut Screen, app: &mut App) {
    let draft = app.composer.text().to_owned();
    let file = match TempPrompt::create(&draft) {
        Ok(file) => file,
        Err(error) => {
            app.finish_edit(Err(format!("could not write the editor file: {error}")));
            return;
        }
    };
    let command = editor::resolve_editor_from_env();
    let result = {
        let _suspended = screen.suspend();
        editor::edit_file(&command, file.path())
    };
    app.finish_edit(result.map_err(|error| error.warning()));
}

fn exit_code(app: &App) -> i32 {
    if app.status.turn == crate::TurnState::Cancelled {
        130
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_load_wakes_the_idle_loop_within_two_seconds() {
        assert_eq!(
            idle_wait(false, false, true, false),
            FILE_WAIT,
            "a load in flight must be polled on its own clock"
        );
        assert!(
            FILE_WAIT <= Duration::from_secs(2),
            "the plan's bound: a load is on screen within two seconds, without a keypress"
        );
        // The other states keep their own clocks.
        assert_eq!(
            idle_wait(true, false, false, false),
            motion::LOADING_INTERVAL
        );
        assert_eq!(idle_wait(false, true, false, false), DIFF_WAIT);
        assert_eq!(idle_wait(false, false, false, true), STATUS_SCRIPT_WAIT);
        assert_eq!(idle_wait(false, false, false, false), IDLE_WAIT);
        // Precedence: a running turn beats everything else.
        assert_eq!(idle_wait(true, true, true, true), motion::LOADING_INTERVAL);
    }

    #[test]
    fn the_screen_enables_bracketed_paste_and_disables_it_on_the_way_out() {
        let mut entered = Vec::new();
        enable_modes(&mut entered).expect("enable the terminal modes");
        let entered = String::from_utf8(entered).expect("ANSI text");
        assert!(entered.contains("\x1b[?2004h"), "{entered:?}");
        assert!(
            entered.contains("\x1b[?1049h"),
            "the alternate screen: {entered:?}"
        );

        let mut left = Vec::new();
        disable_modes(&mut left).expect("disable the terminal modes");
        let left = String::from_utf8(left).expect("ANSI text");
        assert!(left.contains("\x1b[?2004l"), "{left:?}");
        assert!(
            left.contains("\x1b[?1049l"),
            "the alternate screen is left: {left:?}"
        );
    }
}
