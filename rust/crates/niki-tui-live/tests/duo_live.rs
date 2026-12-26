//! Deterministic integration coverage for the live Duo lanes (D01–D10).
//!
//! Every provider and decision model here is scripted: requests are real
//! `Agent` turns through `SessionSupervisor`, worker threads, the shared
//! `DuoBudget` ledger and the `DecisionRouter`, with no network calls.

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::StreamExt;
use futures_util::stream::{BoxStream, Stream};
use niki_agent::{Agent, AgentConfig, AllowList};
use niki_config::Config;
use niki_policy::Mode;
use niki_provider::{ChatRequest, Provider, ProviderError, StopReason, StreamEvent, Usage};
use niki_session::SessionStore;
use niki_tools::ToolContext;
use niki_tui_live::decision_model::{
    DecisionError, DecisionModel, DecisionReply, DecisionRequest, DecisionRole, DecisionTask,
    RouteReason, RouteResult,
};
use niki_tui_live::duo::PeerInbox;
use niki_tui_live::{
    App, Command, SessionFactory, SessionInfo, SessionSeed, SessionSupervisor, WorkerHandle,
};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Scripted provider and request log
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum ScriptItem {
    Events(Vec<StreamEvent>),
    Error(String),
}

fn text_turn(text: &str) -> ScriptItem {
    ScriptItem::Events(vec![
        StreamEvent::TextDelta(text.to_owned()),
        StreamEvent::Usage(Usage {
            input_tokens: 12,
            output_tokens: 6,
        }),
        StreamEvent::Done(StopReason::EndTurn),
    ])
}

fn text_turn_without_usage(text: &str) -> ScriptItem {
    ScriptItem::Events(vec![
        StreamEvent::TextDelta(text.to_owned()),
        StreamEvent::Done(StopReason::EndTurn),
    ])
}

fn tool_call_turn(calls: &[(&str, &str)]) -> ScriptItem {
    let mut events = Vec::new();
    for (index, (name, arguments)) in calls.iter().enumerate() {
        events.push(StreamEvent::ToolCallDelta {
            index,
            id: Some(format!("call-{index}")),
            name: Some((*name).to_owned()),
            arguments: (*arguments).to_owned(),
        });
    }
    events.push(StreamEvent::Done(StopReason::ToolUse));
    ScriptItem::Events(events)
}

struct LoggedRequest {
    id: usize,
    role: String,
    request: ChatRequest,
    begin: Instant,
    end: Option<Instant>,
}

struct RequestLog {
    origin: Instant,
    entries: Mutex<Vec<LoggedRequest>>,
    trace: Mutex<Vec<String>>,
    entry_gates: Mutex<HashMap<&'static str, std::sync::mpsc::Receiver<()>>>,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl Default for RequestLog {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            entries: Mutex::new(Vec::new()),
            trace: Mutex::new(Vec::new()),
            entry_gates: Mutex::new(HashMap::new()),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }
    }
}

impl RequestLog {
    fn event(&self, kind: &str, detail: impl AsRef<str>) {
        let at_ms = self.origin.elapsed().as_millis();
        self.trace
            .lock()
            .expect("trace")
            .push(format!("+{at_ms}ms {kind}: {}", detail.as_ref()));
    }

    fn trace_text(&self) -> String {
        self.trace.lock().expect("trace").join("\n")
    }

    /// Block the next provider entry for `role` until the returned sender fires.
    fn hold_next_entry(&self, role: &'static str) -> std::sync::mpsc::Sender<()> {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.entry_gates
            .lock()
            .expect("entry gates")
            .insert(role, receiver);
        sender
    }

    fn take_entry_gate(&self, role: &str) -> Option<std::sync::mpsc::Receiver<()>> {
        self.entry_gates.lock().expect("entry gates").remove(role)
    }

    fn start(&self, role: &str, request: ChatRequest) -> usize {
        let mut entries = self.entries.lock().expect("request log");
        let id = entries.len();
        entries.push(LoggedRequest {
            id,
            role: role.to_owned(),
            request,
            begin: Instant::now(),
            end: None,
        });
        let index = entries.len() - 1;
        drop(entries);
        self.event("provider_entry", format!("request_id={id} role={role}"));
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(active, Ordering::SeqCst);
        index
    }

    fn end(&self, index: usize, terminal: &'static str) {
        let mut entries = self.entries.lock().expect("request log");
        if let Some(entry) = entries.get_mut(index)
            && entry.end.is_none()
        {
            entry.end = Some(Instant::now());
            let id = entry.id;
            let role = entry.role.clone();
            drop(entries);
            self.active.fetch_sub(1, Ordering::SeqCst);
            self.event(
                "provider_terminal",
                format!("request_id={id} role={role} state={terminal}"),
            );
        }
    }

    fn role_requests(&self, role: &str) -> Vec<(ChatRequest, Instant, Option<Instant>)> {
        self.entries
            .lock()
            .expect("request log")
            .iter()
            .filter(|entry| entry.role == role)
            .map(|entry| (entry.request.clone(), entry.begin, entry.end))
            .collect()
    }

    fn count(&self, role: &str) -> usize {
        self.entries
            .lock()
            .expect("request log")
            .iter()
            .filter(|entry| entry.role == role)
            .count()
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

struct EndingStream {
    log: Arc<RequestLog>,
    index: usize,
    inner: BoxStream<'static, Result<StreamEvent, ProviderError>>,
    ended: bool,
}

impl Stream for EndingStream {
    type Item = Result<StreamEvent, ProviderError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = self.inner.poll_next_unpin(cx);
        if matches!(next, Poll::Ready(None)) && !self.ended {
            self.ended = true;
            self.log.end(self.index, "completed");
        }
        next
    }
}

impl Drop for EndingStream {
    fn drop(&mut self) {
        if !self.ended {
            self.log.end(self.index, "dropped");
        }
    }
}

#[derive(Clone)]
struct ScriptProvider {
    role: &'static str,
    log: Arc<RequestLog>,
    script: Arc<Mutex<VecDeque<ScriptItem>>>,
    gate: Arc<Mutex<VecDeque<std::sync::mpsc::Receiver<()>>>>,
}

impl Provider for ScriptProvider {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        if let Some(receiver) = self.log.take_entry_gate(self.role) {
            self.log
                .event("provider_entry_held", format!("role={}", self.role));
            let _ = receiver.recv();
            self.log
                .event("provider_entry_released", format!("role={}", self.role));
        }
        self.log
            .event("provider_stream_called", format!("role={}", self.role));
        let index = self.log.start(self.role, request);
        let gate = self.gate.lock().expect("gate").pop_front();
        if let Some(receiver) = gate {
            self.log.event(
                "provider_gate_wait",
                format!("request_id={index} role={}", self.role),
            );
            let _ = receiver.recv();
            self.log.event(
                "provider_gate_released",
                format!("request_id={index} role={}", self.role),
            );
        }
        let item = self
            .script
            .lock()
            .expect("script")
            .pop_front()
            .unwrap_or_else(|| text_turn(""));
        let inner: BoxStream<'static, Result<StreamEvent, ProviderError>> = match item {
            ScriptItem::Events(events) => {
                futures_util::stream::iter(events.into_iter().map(Ok)).boxed()
            }
            ScriptItem::Error(detail) => {
                futures_util::stream::iter(vec![Err(ProviderError::Decode {
                    provider: "scripted".to_owned(),
                    detail,
                })])
                .boxed()
            }
        };
        Box::pin(EndingStream {
            log: Arc::clone(&self.log),
            index,
            inner,
            ended: false,
        })
    }
}

// ---------------------------------------------------------------------------
// Scripted decision model
// ---------------------------------------------------------------------------

type DecisionHandler = Box<dyn Fn(&DecisionRequest) -> Result<String, DecisionError> + Send + Sync>;

#[derive(Clone, Default)]
struct DecisionScript {
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<DecisionRequest>>>,
    replies: Arc<Mutex<VecDeque<Result<String, DecisionError>>>>,
    handlers: Arc<Mutex<VecDeque<DecisionHandler>>>,
    builds: Arc<AtomicUsize>,
}

impl DecisionScript {
    fn push_reply(&self, reply: Result<String, DecisionError>) {
        self.replies.lock().expect("replies").push_back(reply);
    }

    fn push_handler(
        &self,
        handler: impl Fn(&DecisionRequest) -> Result<String, DecisionError> + Send + Sync + 'static,
    ) {
        self.handlers
            .lock()
            .expect("handlers")
            .push_back(Box::new(handler));
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn builds(&self) -> usize {
        self.builds.load(Ordering::SeqCst)
    }
}

struct ScriptedDecisionModel {
    script: DecisionScript,
}

impl DecisionModel for ScriptedDecisionModel {
    fn respond(&mut self, request: &DecisionRequest) -> Result<String, DecisionError> {
        self.script.calls.fetch_add(1, Ordering::SeqCst);
        self.script
            .requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let handler = self.script.handlers.lock().expect("handlers").pop_front();
        if let Some(handler) = handler {
            return handler(request);
        }
        self.script
            .replies
            .lock()
            .expect("replies")
            .pop_front()
            .unwrap_or_else(|| Err(DecisionError::Unavailable("no scripted reply".to_owned())))
    }
}

fn decision_reply(
    request: &DecisionRequest,
    choice: Option<&str>,
    labels: &[(&str, &str)],
    evidence: &[&str],
) -> String {
    let reply = DecisionReply {
        revision: request.revision.clone(),
        task: request.task,
        choice: choice.map(str::to_owned),
        labels: labels
            .iter()
            .map(|(candidate, label)| ((*candidate).to_owned(), (*label).to_owned()))
            .collect(),
        evidence: evidence.iter().map(|id| (*id).to_owned()).collect(),
        abstain: false,
    };
    serde_json::to_string(&reply).expect("serialize reply")
}

fn dedupe_request() -> DecisionRequest {
    let mut request =
        DecisionRequest::new(DecisionTask::Deduplicate, "r1", "merge duplicate findings");
    request.candidates = vec!["c1".to_owned(), "c2".to_owned()];
    request.labels = vec!["duplicate".to_owned(), "distinct".to_owned()];
    request.evidence = vec!["e1".to_owned(), "e2".to_owned()];
    request
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn duo_config() -> Config {
    Config::from_str(
        "[duo]\nenabled = true\nmax_total_tokens = 100000\nmax_planner_tokens = 25000\nverification_reserve = 10000\n",
    )
    .expect("valid duo config")
}

struct DuoFactory {
    ctx: ToolContext,
    log: Arc<RequestLog>,
    coder_script: Arc<Mutex<VecDeque<ScriptItem>>>,
    coder_gate: Arc<Mutex<VecDeque<std::sync::mpsc::Receiver<()>>>>,
    planner_script: Option<Arc<Mutex<VecDeque<ScriptItem>>>>,
    planner_gate: Arc<Mutex<VecDeque<std::sync::mpsc::Receiver<()>>>>,
    decision: DecisionScript,
    store_path: std::path::PathBuf,
    config: Config,
    config_path: std::path::PathBuf,
}

fn build_coder_agent(
    provider: ScriptProvider,
    ctx: ToolContext,
    parts: niki_tui_live::SessionParts,
) -> Agent {
    Agent::new(
        Box::new(provider),
        ctx,
        AgentConfig {
            model: "mock-coder".to_owned(),
            max_tokens: 200,
            ..AgentConfig::default()
        },
    )
    .with_policy(parts.mode, AllowList::parse(""))
    .with_cancel(parts.cancel)
    .with_approver(parts.approver)
}

fn build_planner_agent(
    provider: ScriptProvider,
    ctx: ToolContext,
    parts: niki_tui_live::SessionParts,
) -> Agent {
    Agent::new(
        Box::new(provider),
        ctx,
        AgentConfig {
            model: "mock-planner".to_owned(),
            system: niki_agent::planner_system(),
            max_tokens: 200,
            ..AgentConfig::default()
        },
    )
    .with_policy(niki_agent::planner_mode(), AllowList::parse(""))
    .with_writes(niki_policy::WriteAccess::Deny)
    .with_cancel(parts.cancel)
    .with_approver(parts.approver)
    .with_planner_role()
}

fn build_app(
    cwd: &std::path::Path,
    store_path: &std::path::Path,
    config: &Config,
    config_path: &std::path::Path,
    session_id: Option<&str>,
) -> App {
    let mut app = App::new(SessionInfo {
        model: "mock:mock-coder".to_owned(),
        mode: Mode::Auto,
        cwd: cwd.to_path_buf(),
    });
    let store = SessionStore::open(store_path).expect("session store");
    app.attach_sessions_for(store, session_id);
    app.set_config(config.clone(), config_path.to_path_buf());
    app.set_approver(true);
    app
}

impl SessionFactory for DuoFactory {
    fn create(&self, seed: SessionSeed) -> (App, WorkerHandle) {
        let provider = ScriptProvider {
            role: "coder",
            log: Arc::clone(&self.log),
            script: Arc::clone(&self.coder_script),
            gate: Arc::clone(&self.coder_gate),
        };
        let ctx = self.ctx.clone();
        let log = Arc::clone(&self.log);
        log.event("worker_spawn", "role=coder factory");
        let worker = WorkerHandle::spawn_with("mock:mock-coder", Mode::Auto, move |parts| {
            let provider = provider.clone();
            let ctx = ctx.clone();
            log.event("worker_start", "role=coder factory");
            Ok(build_coder_agent(provider, ctx, parts))
        });
        let mut app = build_app(
            &seed.cwd,
            &self.store_path,
            &self.config,
            &self.config_path,
            seed.session_id.as_deref(),
        );
        app.set_processes(worker.processes());
        (app, worker)
    }

    fn create_planner(&self, seed: SessionSeed, _model: String) -> Option<WorkerHandle> {
        let script = self.planner_script.as_ref()?.clone();
        let provider = ScriptProvider {
            role: "planner",
            log: Arc::clone(&self.log),
            script,
            gate: Arc::clone(&self.planner_gate),
        };
        let ctx = self.ctx.clone();
        let log = Arc::clone(&self.log);
        log.event("worker_spawn", "role=planner");
        Some(WorkerHandle::spawn_with(
            &seed.model,
            niki_agent::planner_mode(),
            move |parts| {
                let provider = provider.clone();
                let ctx = ctx.clone();
                log.event("worker_start", "role=planner");
                Ok(build_planner_agent(provider, ctx, parts))
            },
        ))
    }

    fn decision_model(
        &self,
        _config: &niki_config::DecisionConfig,
    ) -> Option<Box<dyn DecisionModel + Send>> {
        self.decision.builds.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(ScriptedDecisionModel {
            script: self.decision.clone(),
        }))
    }
}

struct Harness {
    supervisor: SessionSupervisor,
    log: Arc<RequestLog>,
    decision: DecisionScript,
    coder_gate: Arc<Mutex<VecDeque<std::sync::mpsc::Receiver<()>>>>,
    coder_gate_send: Option<std::sync::mpsc::Sender<()>>,
    planner_gate_send: Option<std::sync::mpsc::Sender<()>>,
    config_path: std::path::PathBuf,
    _workspace: TempDir,
}

impl Harness {
    fn new(
        coder_items: Vec<ScriptItem>,
        planner_items: Option<Vec<ScriptItem>>,
        decision_enabled: bool,
        gate_coder: bool,
        gate_planner: bool,
        config: Config,
    ) -> Self {
        let workspace = tempfile::tempdir().expect("workspace");
        let store_path = workspace.path().join("sessions.db");
        let config_path = workspace.path().join("config.toml");
        let log = Arc::new(RequestLog::default());
        let decision = DecisionScript::default();
        let coder_script = Arc::new(Mutex::new(VecDeque::from(coder_items)));
        let planner_script = Arc::new(Mutex::new(VecDeque::from(
            planner_items.clone().unwrap_or_default(),
        )));
        let coder_gate = Arc::new(Mutex::new(VecDeque::new()));
        let coder_gate_send = if gate_coder {
            let (tx, rx) = std::sync::mpsc::channel();
            coder_gate.lock().expect("gate").push_back(rx);
            Some(tx)
        } else {
            None
        };
        let planner_gate = Arc::new(Mutex::new(VecDeque::new()));
        let planner_gate_send = if gate_planner {
            let (tx, rx) = std::sync::mpsc::channel();
            planner_gate.lock().expect("gate").push_back(rx);
            Some(tx)
        } else {
            None
        };
        let ctx = ToolContext::new(workspace.path()).expect("ctx");
        let coder_provider = ScriptProvider {
            role: "coder",
            log: Arc::clone(&log),
            script: Arc::clone(&coder_script),
            gate: Arc::clone(&coder_gate),
        };
        let coder_ctx = ToolContext::new(workspace.path()).expect("ctx");
        let coder_log = Arc::clone(&log);
        log.event("worker_spawn", "role=coder main");
        let worker = WorkerHandle::spawn_with("mock:mock-coder", Mode::Auto, move |parts| {
            let provider = coder_provider.clone();
            let ctx = coder_ctx.clone();
            coder_log.event("worker_start", "role=coder main");
            Ok(build_coder_agent(provider, ctx, parts))
        });
        let mut app = build_app(workspace.path(), &store_path, &config, &config_path, None);
        app.set_processes(worker.processes());
        let mut config_for_decision = config.clone();
        if decision_enabled {
            config_for_decision.duo.decision.enabled = true;
            config_for_decision.duo.decision.model = Some("mock:small".to_owned());
        }
        // The app must see the decision switch for router construction.
        app.set_config(config_for_decision.clone(), config_path.clone());
        let factory = DuoFactory {
            ctx,
            log: Arc::clone(&log),
            coder_script: Arc::clone(&coder_script),
            coder_gate: Arc::clone(&coder_gate),
            planner_script: planner_items.map(|_| Arc::clone(&planner_script)),
            planner_gate,
            decision: decision.clone(),
            store_path,
            config: config_for_decision,
            config_path: config_path.clone(),
        };
        let supervisor = SessionSupervisor::new(app, worker, Some(Arc::new(factory)), 2);
        Self {
            supervisor,
            log,
            decision,
            coder_gate,
            coder_gate_send,
            planner_gate_send,
            config_path,
            _workspace: workspace,
        }
    }

    fn start_duo(&mut self, outcome: &str, criteria: &[(&str, &str)]) -> Vec<String> {
        let mut text = format!("/duo {outcome}");
        for (id, line) in criteria {
            text.push('\n');
            text.push_str(id);
            text.push_str(": ");
            text.push_str(line);
        }
        self.log.event("duo_start", format!("outcome={outcome}"));
        let command = submit_text(self.supervisor.active_app_mut(), &text)
            .expect("/duo must return a command");
        assert!(
            matches!(command, Command::DuoStart { .. }),
            "expected DuoStart, got {command:?}"
        );
        let _ = self.supervisor.route_active(command);
        Vec::new()
    }

    fn slash(&mut self, text: &str) -> Option<Command> {
        submit_text(self.supervisor.active_app_mut(), text)
    }

    fn transcript(&self) -> String {
        self.supervisor
            .active_app()
            .transcript
            .rows()
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn drain_until(&mut self, what: &str, mut done: impl FnMut(&Harness) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.supervisor.drain();
            if done(self) {
                self.supervisor.drain();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}\n--- trace ---\n{}\n--- transcript ---\n{}",
                self.log.trace_text(),
                self.transcript()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn release_coder(&self) {
        if let Some(sender) = &self.coder_gate_send {
            let _ = sender.send(());
        }
    }

    /// Hold the next coder provider request until the returned sender fires.
    fn arm_coder_gate(&self) -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.coder_gate.lock().expect("gate").push_back(rx);
        tx
    }

    fn release_planner(&self) {
        if let Some(sender) = &self.planner_gate_send {
            let _ = sender.send(());
        }
    }
}

fn submit_text(app: &mut App, text: &str) -> Option<Command> {
    app.composer.clear();
    app.composer.insert_str(text);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

// ---------------------------------------------------------------------------
// D01 — overlapping work
// ---------------------------------------------------------------------------

#[test]
fn d01_coder_and_planner_requests_overlap_and_peer_evidence_is_consumed_once() {
    let mut harness = Harness::new(
        vec![
            text_turn("first coder step\nunmet: C1"),
            text_turn("used the planner finding\nunmet: none"),
        ],
        Some(vec![text_turn(
            "EVIDENCE src/lib.rs rejects invalid rows before commit",
        )]),
        false,
        true,
        true,
        duo_config(),
    );
    harness.start_duo("apply validation", &[("C1", "invalid rows are rejected")]);
    harness.drain_until("both requests are in flight", |h| {
        h.log.count("coder") == 1
            && h.log.count("planner") == 1
            && h.log.role_requests("planner")[0].2.is_none()
            && h.log.role_requests("coder")[0].2.is_none()
    });
    harness.release_planner();
    harness.drain_until("planner completes while coder stays in flight", |h| {
        h.log.count("coder") == 1
            && h.log.role_requests("planner")[0].2.is_some()
            && h.log.role_requests("coder")[0].2.is_none()
    });
    // The planner finished while the coder's first request is still held.
    let planner_message_pending = harness
        .log
        .role_requests("planner")
        .first()
        .map(|(request, _, _)| {
            request
                .messages
                .iter()
                .any(|message| message.content.contains("Goal g1"))
        })
        .unwrap_or(false);
    assert!(planner_message_pending, "planner saw the goal prompt");

    harness.release_coder();
    harness.drain_until("coder completes with the peer block", |h| {
        h.log.count("coder") >= 2
            && !h.supervisor.active_app().goal_active()
            && h.log
                .role_requests("coder")
                .iter()
                .all(|(_, _, end)| end.is_some())
    });
    let coder_requests = harness.log.role_requests("coder");
    let planner_requests = harness.log.role_requests("planner");
    assert_eq!(
        planner_requests.len(),
        1,
        "one planner turn produced a finding"
    );
    assert!(coder_requests.len() >= 2, "coder took a follow-up request");
    let (_, coder_begin, coder_end) = coder_requests[0];
    let (_, planner_begin, planner_end) = planner_requests[0];
    let coder_end = coder_end.expect("coder end");
    let planner_end = planner_end.expect("planner end");
    assert!(
        planner_begin <= coder_end && coder_begin <= planner_end,
        "the two requests overlapped: planner_begin<=coder_end={} coder_begin<=planner_end={}",
        planner_begin <= coder_end,
        coder_begin <= planner_end
    );
    assert!(
        planner_end <= coder_end,
        "planner finished while the coder request was still in flight"
    );
    assert!(
        harness.log.peak() >= 2,
        "both provider requests were active together (peak {})",
        harness.log.peak()
    );

    // Independent request histories: the planner request carries the
    // read-only planner tools and prompt; the coder carries the goal coder
    // prompt and no planner contract.
    let planner_tools: Vec<&str> = planner_requests[0]
        .0
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(planner_tools, vec!["glob", "grep", "list_dir", "read_file"]);
    assert!(
        planner_requests[0]
            .0
            .system
            .contains("no write, shell or web tools")
    );
    let coder_tools: Vec<String> = coder_requests[0]
        .0
        .tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect();
    assert!(
        coder_tools.iter().any(|name| name == "write_file"),
        "coder keeps the full writer registry: {coder_tools:?}"
    );

    let second_coder_text: String = coder_requests[1]
        .0
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        second_coder_text.contains("rejects invalid rows before commit"),
        "the coder's next request carried the planner evidence"
    );
    assert_eq!(
        second_coder_text
            .matches("rejects invalid rows before commit")
            .count(),
        1,
        "the evidence was consumed once"
    );
    assert!(
        second_coder_text.contains("--- peer messages (typed; not from the person) ---"),
        "peer data is attributed at the request boundary"
    );
    assert!(
        !coder_requests[0].0.messages.iter().any(|message| message
            .content
            .contains("rejects invalid rows before commit")),
        "the first request could not have seen the later finding"
    );
}

// ---------------------------------------------------------------------------
// D02 — independence
// ---------------------------------------------------------------------------

#[test]
fn d02_absent_and_failed_planner_leave_the_coder_working_alone() {
    let mut absent = Harness::new(
        vec![text_turn("coder finished alone\nunmet: none")],
        None,
        false,
        false,
        false,
        duo_config(),
    );
    absent.start_duo("solo coder", &[("C1", "done")]);
    absent.drain_until("coder closes the goal without a planner", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log.count("coder") == 1
            && h.log.role_requests("coder")[0].2.is_some()
    });
    let text = absent.transcript();
    assert!(text.contains("coder finished alone"), "{text}");
    assert!(
        text.contains("planner worker unavailable; the coder continues alone"),
        "{text}"
    );
    assert_eq!(absent.log.count("planner"), 0);

    let mut failed = Harness::new(
        vec![text_turn(
            "coder recovered from planner failure\nunmet: none",
        )],
        Some(vec![ScriptItem::Error("planner transport down".to_owned())]),
        false,
        true,
        false,
        duo_config(),
    );
    failed.start_duo("failed planner", &[("C1", "done")]);
    failed.drain_until("planner fails while the coder stays held", |h| {
        h.transcript().contains("planner failed:")
            && h.log.count("planner") == 1
            && h.log.role_requests("planner")[0].2.is_some()
    });
    assert!(failed.supervisor.active_app().goal_active());
    failed.release_coder();
    failed.drain_until("coder finishes after planner failure", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log.count("coder") == 1
            && h.log.role_requests("coder")[0].2.is_some()
    });
    let text = failed.transcript();
    assert!(
        text.contains("coder recovered from planner failure"),
        "{text}"
    );
    assert!(text.contains("planner failed:"), "{text}");
    assert!(text.contains("the coder continues"), "{text}");
    assert_eq!(failed.log.count("planner"), 1);
    assert!(text.contains("planner failed"), "{text}");
}

fn planner_asleep_and_coder_request_held(harness: &Harness) -> bool {
    harness.log.count("coder") == 1
        && harness.log.count("planner") == 2
        && harness
            .log
            .role_requests("planner")
            .iter()
            .all(|(_, _, end)| end.is_some())
        && !harness.supervisor.active_app().planner_eligible()
}

#[test]
fn d02_planner_investigates_and_sleeps_while_coder_is_down() {
    let mut harness = Harness::new(
        vec![text_turn("coder woke later\nunmet: none")],
        Some(vec![text_turn("NONE"), text_turn("NONE")]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("independent lanes", &[("C1", "done")]);
    harness.drain_until(
        "planner sleeps and coder request starts",
        planner_asleep_and_coder_request_held,
    );
    let status = harness.slash("/duo");
    assert!(status.is_none());
    let text = harness.transcript();
    assert!(text.contains("asleep (no useful work)"), "{text}");
    assert_eq!(harness.log.count("planner"), 2);
    assert_eq!(harness.log.count("coder"), 1);
    assert!(
        harness.log.role_requests("coder")[0].2.is_none(),
        "the coder request is still down while the planner slept"
    );

    harness.release_coder();
    harness.drain_until("coder finishes after the planner slept", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log.count("coder") == 1
            && h.log.role_requests("coder")[0].2.is_some()
    });
    assert!(harness.transcript().contains("coder woke later"));
    let trace = harness.log.trace_text();
    for expected in [
        "duo_start:",
        "worker_spawn: role=planner",
        "worker_start: role=planner",
        "provider_entry: request_id=",
        "provider_terminal:",
        "state=completed",
    ] {
        assert!(
            trace.contains(expected),
            "missing {expected:?} in trace:\n{trace}"
        );
    }
    if std::env::var_os("NIKI_TEST_TRACE").is_some() {
        eprintln!("--- d02 trace ---\n{trace}");
    }
}

/// The coder and the planner are separate workers. The planner can finish
/// both of its turns and fall asleep while the coder has not yet entered its
/// provider. The wait condition must require the coder request before any
/// assertion about the held coder request runs.
#[test]
fn d02b_wait_requires_coder_request_even_when_planner_slept_first() {
    let mut harness = Harness::new(
        vec![text_turn("coder woke later\nunmet: none")],
        Some(vec![text_turn("NONE"), text_turn("NONE")]),
        false,
        true,
        false,
        duo_config(),
    );
    let release_entry = harness.log.hold_next_entry("coder");
    harness.start_duo("independent lanes", &[("C1", "done")]);
    harness.drain_until("planner sleeps before the coder enters its provider", |h| {
        h.log.count("planner") == 2
            && h.log
                .role_requests("planner")
                .iter()
                .all(|(_, _, end)| end.is_some())
            && !h.supervisor.active_app().planner_eligible()
    });
    assert_eq!(
        harness.log.count("coder"),
        0,
        "the coder is held before provider entry:\n{}",
        harness.log.trace_text()
    );
    assert!(
        !planner_asleep_and_coder_request_held(&harness),
        "the wait condition must stay false until the coder request exists:\n{}",
        harness.log.trace_text()
    );

    release_entry
        .send(())
        .expect("release coder provider entry");
    harness.drain_until(
        "planner asleep and coder request held",
        planner_asleep_and_coder_request_held,
    );
    assert_eq!(harness.log.count("planner"), 2);
    assert_eq!(harness.log.count("coder"), 1);
    assert!(
        harness.log.role_requests("coder")[0].2.is_none(),
        "the coder request is still held after the planner slept"
    );

    harness.release_coder();
    harness.drain_until("coder finishes after the held request", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log.count("coder") == 1
            && h.log.role_requests("coder")[0].2.is_some()
    });
    assert!(harness.transcript().contains("coder woke later"));
    if std::env::var_os("NIKI_TEST_TRACE").is_some() {
        eprintln!("--- d02b trace ---\n{}", harness.log.trace_text());
    }
}

// ---------------------------------------------------------------------------
// D03 — planner authority
// ---------------------------------------------------------------------------

#[test]
fn d03_planner_gets_only_evidence_tools_and_all_other_calls_are_denied() {
    let workspace = tempfile::tempdir().expect("workspace");
    // Use the harness workspace through a direct app and factory because the
    // root must hold a readable note and must stay unchanged.
    let log = Arc::new(RequestLog::default());
    let planner_script = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_call_turn(&[
            ("read_file", "{\"path\":\"note.txt\"}"),
            (
                "write_file",
                "{\"path\":\"evil.txt\",\"content\":\"pwned\"}",
            ),
            ("shell", "{\"command\":\"touch pwned-shell\"}"),
            ("web_fetch", "{\"url\":\"https://example.invalid/\"}"),
        ]),
        text_turn("EVIDENCE note.txt stays readable and unchanged"),
    ])));
    let config = duo_config();
    let config_path = workspace.path().join("config.toml");
    let store_path = workspace.path().join("sessions.db");
    std::fs::write(workspace.path().join("note.txt"), "hello\n").expect("note");
    let coder_script = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("coder waits\nunmet: C1"),
        text_turn("coder finished\nunmet: none"),
    ])));
    // Hold the coder first request so the goal stays active for the planner.
    let (coder_tx, coder_rx) = std::sync::mpsc::channel();
    let coder_gate = Arc::new(Mutex::new(VecDeque::from([coder_rx])));
    let ctx = ToolContext::new(workspace.path()).expect("ctx");
    let coder_provider = ScriptProvider {
        role: "coder",
        log: Arc::clone(&log),
        script: Arc::clone(&coder_script),
        gate: Arc::clone(&coder_gate),
    };
    let coder_ctx = ToolContext::new(workspace.path()).expect("ctx");
    let worker = WorkerHandle::spawn_with("mock:mock-coder", Mode::Auto, move |parts| {
        let provider = coder_provider.clone();
        let ctx = coder_ctx.clone();
        Ok(build_coder_agent(provider, ctx, parts))
    });
    let mut app = build_app(workspace.path(), &store_path, &config, &config_path, None);
    app.set_processes(worker.processes());
    let decision = DecisionScript::default();
    let factory = DuoFactory {
        ctx,
        log: Arc::clone(&log),
        coder_script: Arc::clone(&coder_script),
        coder_gate,
        planner_script: Some(Arc::clone(&planner_script)),
        planner_gate: Arc::new(Mutex::new(VecDeque::new())),
        decision,
        store_path,
        config,
        config_path,
    };
    let mut supervisor = SessionSupervisor::new(app, worker, Some(Arc::new(factory)), 2);
    let command = submit_text(
        supervisor.active_app_mut(),
        "/duo inspect evidence\nC1: findings recorded",
    )
    .expect("duo command");
    let _ = supervisor.route_active(command);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        supervisor.drain();
        if log.count("planner") >= 2
            && log
                .role_requests("planner")
                .iter()
                .all(|(_, _, end)| end.is_some())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "planner did not finish its tool loop"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let planner_requests = log.role_requests("planner");
    let tools: Vec<&str> = planner_requests[0]
        .0
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(tools, vec!["glob", "grep", "list_dir", "read_file"]);
    let mut all_tool_results = String::new();
    for (request, _, _) in &planner_requests {
        for message in &request.messages {
            if message.role == niki_provider::Role::Tool {
                all_tool_results.push_str(&message.content);
                all_tool_results.push('\n');
            }
        }
    }
    assert!(
        all_tool_results.contains("hello"),
        "allowed read ran: {all_tool_results}"
    );
    for forbidden in ["write_file", "shell", "web_fetch"] {
        assert!(
            all_tool_results.contains(forbidden),
            "the forbidden call {forbidden} was refused with a result: {all_tool_results}"
        );
    }
    assert!(
        all_tool_results.contains("read-only") || all_tool_results.contains("not allowed"),
        "refusal names the read-only role: {all_tool_results}"
    );
    assert!(
        !workspace.path().join("evil.txt").exists(),
        "root unchanged: evil.txt"
    );
    assert!(
        !workspace.path().join("pwned-shell").exists(),
        "root unchanged: shell"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).expect("note"),
        "hello\n"
    );
    let _ = coder_tx.send(());
    let _ = supervisor;
}

// ---------------------------------------------------------------------------
// D08 — auto sleep and wake once
// ---------------------------------------------------------------------------

#[test]
fn d08_two_empty_turns_sleep_until_fresh_evidence_wakes_once() {
    let mut harness = Harness::new(
        vec![
            text_turn("working step one\nunmet: C1"),
            tool_call_turn(&[(
                "write_file",
                "{\"path\":\"progress.txt\",\"content\":\"written by the coder\"}",
            )]),
            text_turn("finished after the planner woke\nunmet: none"),
        ],
        Some(vec![
            text_turn("NONE"),
            text_turn("NONE"),
            text_turn("EVIDENCE progress.txt now exists"),
        ]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("watch workspace", &[("C1", "progress exists")]);
    harness.drain_until("planner sleeps after two empty turns", |h| {
        h.log.count("planner") == 2
            && h.log
                .role_requests("planner")
                .iter()
                .all(|(_, _, end)| end.is_some())
            && !h.supervisor.active_app().planner_eligible()
    });
    assert_eq!(harness.log.count("planner"), 2);
    assert!(
        harness
            .transcript()
            .contains("planner asleep: no useful work left")
    );
    let gate2 = harness.arm_coder_gate();
    let gate3 = harness.arm_coder_gate();
    harness.release_coder();
    harness.drain_until("coder's unrelated text and continuation", |h| {
        h.log.count("coder") >= 2 && h.log.role_requests("coder")[1].2.is_none()
    });
    assert_eq!(
        harness.log.count("planner"),
        2,
        "unrelated coder text and continuation made zero planner calls"
    );
    assert!(!harness.transcript().contains("planner woken once"));

    gate2.send(()).expect("release coder request two");
    harness.drain_until(
        "a workspace mutation wakes the sleeping planner once",
        |h| {
            h.log.count("coder") >= 3
                && h.log.role_requests("coder")[2].2.is_none()
                && h.log.count("planner") == 3
                && h.log.role_requests("planner")[2].2.is_some()
                && h.transcript().contains("progress.txt now exists")
        },
    );
    assert_eq!(harness.log.count("planner"), 3, "the wake made one call");
    assert_eq!(
        harness.transcript().matches("planner woken once").count(),
        1,
        "one wake notice for the mutation and its tool completion"
    );
    gate3.send(()).expect("release coder request three");
    harness.drain_until("goal closes after the wake", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log
                .role_requests("coder")
                .iter()
                .all(|(_, _, end)| end.is_some())
    });
    assert_eq!(harness.log.count("planner"), 3);
    assert_eq!(
        harness.transcript().matches("planner woken once").count(),
        1
    );
}

// ---------------------------------------------------------------------------
// D09 — router disabled, then enabled with invalid id, timeout, duplicates
// ---------------------------------------------------------------------------

#[test]
fn d09_disabled_router_makes_zero_helper_calls() {
    let mut harness = Harness::new(
        vec![text_turn("done\nunmet: none")],
        Some(vec![text_turn(
            "EVIDENCE first finding\nEVIDENCE second finding",
        )]),
        false,
        false,
        false,
        duo_config(),
    );
    harness.start_duo("router off", &[("C1", "done")]);
    harness.drain_until("goal finishes with router disabled", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log
                .role_requests("coder")
                .iter()
                .all(|(_, _, end)| end.is_some())
    });
    assert_eq!(
        harness.decision.builds(),
        0,
        "disabled router built no model"
    );
    assert_eq!(harness.decision.calls(), 0, "disabled router made no call");
    let result = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &dedupe_request());
    assert_eq!(result, RouteResult::Fallback(RouteReason::Disabled));
    assert_eq!(harness.decision.builds(), 0);
    assert_eq!(harness.decision.calls(), 0);
}

#[test]
fn d09_enabled_router_falls_back_bounded_and_caches_duplicates_once() {
    let mut config = duo_config();
    config.duo.decision.enabled = true;
    config.duo.decision.model = Some("mock:small".to_owned());
    let mut harness = Harness::new(
        vec![text_turn("done\nunmet: none")],
        Some(vec![text_turn("NONE"), text_turn("NONE")]),
        true,
        true,
        false,
        config,
    );
    harness.start_duo("router on", &[("C1", "done")]);
    harness.drain_until("planner sleeps with the goal still active", |h| {
        h.log.count("planner") == 2
            && h.log
                .role_requests("planner")
                .iter()
                .all(|(_, _, end)| end.is_some())
            && !h.supervisor.active_app().planner_eligible()
    });
    let budget = harness
        .supervisor
        .active_app()
        .duo_budget_arc()
        .expect("duo budget");
    let planner_before = budget.spent_by_role("planner");
    let decision_before = budget.spent_decision();

    let request = dedupe_request();
    let valid = decision_reply(&request, Some("distinct"), &[], &["e1"]);
    harness.decision.push_reply(Ok(valid));
    let first = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &request);
    let RouteResult::Routed(answer) = first else {
        panic!("expected a routed answer, got {first:?}");
    };
    assert_eq!(answer.choice.as_deref(), Some("distinct"));
    assert!(!answer.cached);
    assert_eq!(harness.decision.calls(), 1);
    let spent_after_first = budget.spent_decision() - decision_before;
    assert!(spent_after_first > 0, "a real call was charged");
    assert_eq!(
        budget.spent_by_role("planner") - planner_before,
        spent_after_first,
        "the decision call is charged once under the planner base role"
    );

    // The same request returns the cached answer without another model call
    // or a duplicate charge.
    let repeat = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &request);
    let RouteResult::Routed(cached) = repeat else {
        panic!("expected the cached answer, got {repeat:?}");
    };
    assert!(cached.cached);
    assert_eq!(cached.choice, answer.choice);
    assert_eq!(harness.decision.calls(), 1, "cache hit made no helper call");
    assert_eq!(
        budget.spent_decision() - decision_before,
        spent_after_first,
        "cache hit made no duplicate charge"
    );

    // Invalid candidate id: bounded fallback and a visible trace.
    let invalid = r#"{"revision":"r1","task":"deduplicate","choice":"bogus","labels":{},"evidence":["e1"],"abstain":false}"#;
    harness.decision.push_reply(Ok(invalid.to_owned()));
    let invalid_request = DecisionRequest {
        issue: "second check".to_owned(),
        ..dedupe_request()
    };
    let invalid_result = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &invalid_request);
    assert!(
        matches!(
            invalid_result,
            RouteResult::Fallback(RouteReason::InvalidReply(_))
        ),
        "invalid id falls back: {invalid_result:?}"
    );
    assert_eq!(harness.decision.calls(), 2);

    // Timeout: bounded fallback, then routing disables itself for the run.
    harness.decision.push_reply(Err(DecisionError::Timeout));
    let timeout_request = DecisionRequest {
        issue: "third check".to_owned(),
        ..dedupe_request()
    };
    let timeout_result = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &timeout_request);
    assert_eq!(timeout_result, RouteResult::Fallback(RouteReason::Timeout));
    assert_eq!(harness.decision.calls(), 3);
    harness.decision.push_reply(Err(DecisionError::Timeout));
    let disabled_request = DecisionRequest {
        issue: "after two failures".to_owned(),
        ..dedupe_request()
    };
    let disabled_result = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &disabled_request);
    assert_eq!(
        disabled_result,
        RouteResult::Fallback(RouteReason::DisabledForRun)
    );
    assert_eq!(
        harness.decision.calls(),
        3,
        "the run brake stopped further helper calls"
    );

    // Authority questions never reach the model or change permissions.
    let mut authority = DecisionRequest {
        authorization: true,
        ..dedupe_request()
    };
    authority.issue = "publish release".to_owned();
    let before_mode = harness.supervisor.active_app().status.mode;
    let authority_result = harness
        .supervisor
        .route_decision(DecisionRole::Planner, &authority);
    assert_eq!(
        authority_result,
        RouteResult::Fallback(RouteReason::Authorization)
    );
    assert_eq!(harness.decision.calls(), 3);
    assert_eq!(harness.supervisor.active_app().status.mode, before_mode);

    let text = harness.transcript();
    assert!(text.contains("decision router:"), "{text}");
    assert!(text.contains("bounded"), "{text}");
    // Every decision call is in the shared ledger with its own ticket.
    let entries: Vec<_> = budget
        .entries()
        .into_iter()
        .filter(|entry| entry.role.starts_with("decision:"))
        .collect();
    assert_eq!(entries.len(), 5, "one ledger entry per routed request");
    assert!(entries[1].settled == Some(0), "cache hit charged zero");
    assert_eq!(
        budget.spent_decision(),
        entries
            .iter()
            .filter_map(|entry| entry.settled)
            .sum::<u64>()
    );
}

#[test]
fn d09_planner_findings_use_the_router_once_enabled() {
    let mut config = duo_config();
    config.duo.decision.enabled = true;
    config.duo.decision.model = Some("mock:small".to_owned());
    let mut harness = Harness::new(
        vec![
            text_turn("working\nunmet: C1"),
            text_turn("done\nunmet: none"),
        ],
        Some(vec![text_turn(
            "EVIDENCE first finding\nEVIDENCE second finding",
        )]),
        true,
        true,
        false,
        config,
    );
    harness.decision.push_handler(|request| {
        let evidence = request.evidence.first().cloned().unwrap_or_default();
        let reply = DecisionReply {
            revision: request.revision.clone(),
            task: request.task,
            choice: Some("distinct".to_owned()),
            labels: Default::default(),
            evidence: vec![evidence],
            abstain: false,
        };
        Ok(serde_json::to_string(&reply).expect("serialize reply"))
    });
    harness.start_duo("router on findings", &[("C1", "done")]);
    harness.drain_until("planner findings routed", |h| {
        h.decision.calls() == 1
            && h.log.count("planner") == 1
            && h.log.role_requests("planner")[0].2.is_some()
            && h.transcript()
                .contains("decision router: planner deduplicate")
    });
    assert_eq!(harness.decision.calls(), 1);
    let requests = harness.decision.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].task, DecisionTask::Deduplicate);
    assert_eq!(requests[0].candidates.len(), 2);
    assert_eq!(requests[0].revision, "r1");
    let text = harness.transcript();
    assert!(text.contains("first finding"), "{text}");
    assert!(text.contains("second finding"), "{text}");
    let budget = harness
        .supervisor
        .active_app()
        .duo_budget_arc()
        .expect("budget");
    assert_eq!(
        budget
            .entries()
            .into_iter()
            .filter(|entry| entry.role == "decision:planner")
            .count(),
        1,
        "one decision ledger entry for the automatic route"
    );
    harness.release_coder();
    harness.drain_until("goal closes", |h| !h.supervisor.active_app().goal_active());
}

// ---------------------------------------------------------------------------
// D10 — return recap
// ---------------------------------------------------------------------------

#[test]
fn d10_recap_is_local_and_reports_sources_checks_spend_and_unfinished_work() {
    let mut harness = Harness::new(
        vec![text_turn("all criteria met\nunmet: none")],
        Some(vec![text_turn(
            "EVIDENCE tests pass\nDECISION meaningful | d1 | group timestamps by UTC | input has no local zone | use UTC",
        )]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("build timeline", &[("C1", "timeline ordered")]);
    harness.drain_until("planner publishes its decision", |h| {
        !h.log.role_requests("planner").is_empty()
            && h.log.role_requests("planner")[0].2.is_some()
            && h.transcript().contains("decision d1")
    });
    harness.release_coder();
    harness.drain_until("goal closes with no typing", |h| {
        !h.supervisor.active_app().goal_active()
            && !h.log.role_requests("coder").is_empty()
            && h.log
                .role_requests("coder")
                .iter()
                .all(|(_, _, end)| end.is_some())
    });
    let coder_count = harness.log.count("coder");
    let planner_count = harness.log.count("planner");
    let decision_count = harness.decision.calls();

    let recap = harness.supervisor.active_app().duo_recap();
    assert!(recap.contains("decision d1"), "{recap}");
    assert!(recap.contains("source: auto_default"), "{recap}");
    assert!(recap.contains("test state:"), "{recap}");
    assert!(recap.contains("spend:"), "{recap}");
    assert!(recap.contains("unfinished"), "{recap}");
    assert!(
        recap.contains("recap source: local state only; no model calls"),
        "{recap}"
    );

    // Asking repeatedly and through the command interface polls nothing.
    let _ = harness.supervisor.active_app().duo_recap();
    let command = harness.slash("/duo recap");
    assert!(command.is_none());
    assert!(
        harness
            .transcript()
            .contains("recap source: local state only; no model calls")
    );
    assert_eq!(harness.log.count("coder"), coder_count);
    assert_eq!(harness.log.count("planner"), planner_count);
    assert_eq!(harness.decision.calls(), decision_count);
    let _ = harness.config_path.clone();
}

#[test]
fn d07_duplicate_peer_event_is_delivered_once() {
    use niki_tui_live::duo::{PeerKind, PeerMessage, PeerRole};
    let mut inbox = PeerInbox::new();
    let message = PeerMessage {
        event_id: "p:g1:r1:t1:1".to_owned(),
        from: PeerRole::Planner,
        to: PeerRole::Coder,
        kind: PeerKind::EvidenceDelta,
        text: "one fact".to_owned(),
    };
    inbox.deliver(message.clone());
    inbox.deliver(message.clone());
    inbox.deliver(message);
    assert_eq!(inbox.len(), 1);
    let taken = inbox.drain(PeerRole::Coder);
    assert_eq!(taken.len(), 1);
    assert!(inbox.drain(PeerRole::Coder).is_empty(), "consumed once");
}

#[test]
fn d07_stale_planner_reply_has_no_effect() {
    let mut harness = Harness::new(
        vec![text_turn("working\nunmet: C1")],
        Some(vec![text_turn("NONE")]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("current goal", &[("C1", "done")]);
    harness.drain_until("goal is active", |h| {
        h.supervisor.active_app().goal_active()
    });
    let outcome = niki_agent::RunOutcome {
        text: "EVIDENCE stale fact\nDECISION meaningful | d9 | stale choice | old rationale | stale default".to_owned(),
        steps: 1,
        tool_calls: 0,
        stop: StopReason::EndTurn,
        usage: Usage::default(),
    };
    let block =
        harness
            .supervisor
            .active_app_mut()
            .finish_planner(Ok(outcome), "stale-goal", 99, 1);
    assert!(block.is_none(), "stale reply delivers nothing");
    let recap = harness.supervisor.active_app().duo_recap();
    assert!(!recap.contains("decision d9"), "{recap}");
    let text = harness.transcript();
    assert!(text.contains("stale planner reply ignored"), "{text}");
    harness.release_coder();
}

#[test]
fn d06_decisions_publish_before_the_step_and_hold_authority_actions() {
    let mut harness = Harness::new(
        vec![text_turn("implemented\nunmet: none")],
        Some(vec![text_turn(
            "EVIDENCE input has no local zone\nDECISION meaningful | d1 | group timestamps by UTC | input has no local zone | group by UTC\nDECISION authority | d2 | publish release | publishing needs approval",
        )]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("build timeline", &[("C1", "timeline ordered")]);
    harness.drain_until("planner decisions published before the coder step", |h| {
        !h.log.role_requests("planner").is_empty()
            && h.log.role_requests("planner")[0].2.is_some()
            && h.transcript().contains("decision d1")
            && h.transcript().contains("decision d2")
    });
    let rows = harness
        .supervisor
        .active_app()
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect::<Vec<_>>();
    let notice_index = rows
        .iter()
        .position(|row| row.contains("planner decision d1"))
        .expect("meaningful notice");
    let authority_index = rows
        .iter()
        .position(|row| row.contains("restricted action held"))
        .expect("authority held notice");
    let recap = harness.supervisor.active_app().duo_recap();
    assert!(recap.contains("source: auto_default"), "{recap}");
    assert!(
        recap.contains("held — authority; waits for your answer"),
        "{recap}"
    );
    let before_mode = harness.supervisor.active_app().status.mode;
    let _ = authority_index;
    harness.release_coder();
    harness.drain_until("coder continues unrelated work to closure", |h| {
        !h.supervisor.active_app().goal_active()
    });
    let final_index = harness
        .transcript()
        .lines()
        .collect::<Vec<_>>()
        .len()
        .saturating_sub(1);
    let _ = notice_index;
    assert!(final_index > 0);
    assert_eq!(harness.supervisor.active_app().status.mode, before_mode);
    let coder_requests = harness.log.role_requests("coder");
    let second_text: String = coder_requests[1]
        .0
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        second_text.contains("group timestamps by UTC"),
        "the coder's step carried the decision notice: {second_text}"
    );
    assert!(harness.transcript().contains("implemented"));
}

#[test]
fn d07_late_user_answer_wins_over_a_later_peer_proposal() {
    let mut harness = Harness::new(
        vec![text_turn("coder working\nunmet: C1")],
        Some(vec![
            text_turn("EVIDENCE first\nDECISION authority | d2 | hold release | needs approval"),
            text_turn(
                "EVIDENCE again\nDECISION authority | d2 | release automatically | peer changed its mind",
            ),
        ]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("release flow", &[("C1", "approved")]);
    harness.drain_until("first authority decision arrives", |h| {
        h.transcript().contains("decision d2")
    });
    assert!(harness.transcript().contains("needs approval"));
    let answer = harness.slash("/duo answer d2");
    assert!(answer.is_none());
    let recap = harness.supervisor.active_app().duo_recap();
    assert!(recap.contains("source: user"), "{recap}");
    // Ask the planner for another turn; its later proposal cannot replace
    // the person's answered decision.
    harness.drain_until("planner is idle", |h| !h.supervisor.planner_busy());
    let prompt = harness
        .supervisor
        .active_app()
        .duo_planner_prompt()
        .expect("planner prompt");
    let command = harness
        .supervisor
        .active_app_mut()
        .handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    let _ = command;
    let _ = prompt;
    let submitted = StatementSubmit::run(&mut harness);
    assert!(submitted);
    harness.drain_until("second planner turn finishes", |h| {
        h.log.count("planner") >= 2
            && h.log
                .role_requests("planner")
                .iter()
                .all(|(_, _, end)| end.is_some())
    });
    let recap = harness.supervisor.active_app().duo_recap();
    assert!(recap.contains("decision d2"), "{recap}");
    assert!(
        recap.contains("source: user"),
        "human answer survived: {recap}"
    );
    assert!(recap.contains("hold release"), "{recap}");
    assert!(!recap.contains("release automatically"), "{recap}");
    harness.release_coder();
}

struct StatementSubmit;

impl StatementSubmit {
    fn run(harness: &mut Harness) -> bool {
        // Send a planner-addressed line through the real composer.
        let Some(command) =
            submit_text(harness.supervisor.active_app_mut(), "@planner check again")
        else {
            return false;
        };
        let Command::PlannerSubmit(_) = &command else {
            return false;
        };
        let _ = harness.supervisor.route_active(command);
        true
    }
}

#[test]
fn d05_shared_budget_concurrency_missing_usage_and_router_once() {
    use niki_agent::RequestAdmission;
    use niki_tui_live::budget::DuoBudget;
    let budget = Arc::new(DuoBudget::new(1_000, 600, 200));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = [("coder", 400u64, 50u64), ("planner", 400, 50)]
        .into_iter()
        .map(|(role, input, max_output)| {
            let budget = Arc::clone(&budget);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                budget.admit(role, input, max_output)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("admission thread"))
        .collect();
    let admitted: Vec<u64> = results
        .iter()
        .filter_map(|result| result.as_ref().ok().copied())
        .collect();
    let refused = results.iter().filter(|result| result.is_err()).count();
    assert_eq!(
        admitted.len(),
        1,
        "only one final request fits under the ceiling"
    );
    assert_eq!(refused, 1, "the competing request was refused");
    assert_eq!(budget.refusals(), 1);
    assert!(
        budget.spent_total() <= 800,
        "verification reserve was protected"
    );
    let ticket = admitted[0];
    let reserved = budget
        .entries()
        .into_iter()
        .find(|entry| entry.ticket == ticket)
        .expect("entry")
        .reserved;
    assert_eq!(reserved, 450);

    // Missing usage keeps the full reservation and marks the uncertainty.
    budget.settle(ticket, None);
    assert_eq!(budget.spent_total(), 450);
    assert_eq!(budget.missing_usage(), vec![ticket]);
    assert_eq!(
        budget.spent_by_role(if results[0].is_ok() {
            "coder"
        } else {
            "planner"
        }),
        450
    );

    // A retry is a new ticket; its actual usage settles without double charge.
    let retry = budget
        .admit("coder", 250, 50)
        .expect("retry fits after the missing charge");
    assert_ne!(retry, ticket, "retry has its own ledger identity");
    budget.settle(
        retry,
        Some(Usage {
            input_tokens: 150,
            output_tokens: 50,
        }),
    );
    assert_eq!(budget.spent_total(), 650);
    assert_eq!(budget.missing_usage(), vec![ticket]);
    assert!(
        budget.admit("coder", 150, 50).is_err(),
        "ceiling still holds"
    );

    // Verification may reach the protected reserve.
    let check = budget
        .admit("verification", 200, 50)
        .expect("reserve reachable");
    assert!(check > retry);
    budget.settle(check, None);
    assert_eq!(budget.spent_total(), 900);
    assert!(budget.spent_total() <= 1_000, "no overspend");

    // Router counted once in the shared ledger even when the same request
    // repeats from cache.
    let router_budget = Arc::new(DuoBudget::new(10_000, 2_000, 0));
    let decision = router_budget
        .admit("decision:planner", 100, 100)
        .expect("decision fits");
    router_budget.settle(
        decision,
        Some(Usage {
            input_tokens: 100,
            output_tokens: 40,
        }),
    );
    let cached = router_budget
        .admit("decision:planner", 100, 100)
        .expect("cached request reserves nothing extra");
    router_budget.settle(cached, Some(Usage::default()));
    assert_eq!(router_budget.spent_decision(), 140);
    assert_eq!(router_budget.spent_by_role("planner"), 140);
    assert_eq!(
        router_budget.spent_total(),
        140,
        "router subset not added twice"
    );
    let decision_entries: Vec<_> = router_budget
        .entries()
        .into_iter()
        .filter(|entry| entry.role.starts_with("decision:"))
        .collect();
    assert_eq!(decision_entries.len(), 2);
    assert_eq!(decision_entries[0].settled, Some(140));
    assert_eq!(decision_entries[1].settled, Some(0));

    // Missing-usage uncertainty is visible in the return recap.
    let mut app = App::new(SessionInfo {
        model: "mock:mock-coder".to_owned(),
        mode: Mode::Auto,
        cwd: std::env::temp_dir(),
    });
    app.set_duo_budget(budget);
    let recap = app.duo_recap();
    assert!(recap.contains("missing-usage charge"), "{recap}");
    assert!(recap.contains("spend:"), "{recap}");
}

#[test]
fn d05_real_agent_missing_usage_shows_uncertainty_in_recap() {
    let mut harness = Harness::new(
        vec![text_turn_without_usage(
            "finished without usage\nunmet: none",
        )],
        None,
        false,
        false,
        false,
        duo_config(),
    );
    harness.start_duo("missing usage", &[("C1", "done")]);
    harness.drain_until("goal closes without usage", |h| {
        !h.supervisor.active_app().goal_active()
    });
    let budget = harness
        .supervisor
        .active_app()
        .duo_budget_arc()
        .expect("budget");
    assert_eq!(budget.missing_usage().len(), 1, "missing usage recorded");
    let recap = harness.supervisor.active_app().duo_recap();
    assert!(
        recap.contains("1 missing-usage charge(s) held conservatively"),
        "{recap}"
    );
}

#[test]
fn d04_manual_sleep_blocks_planner_clicks_until_explicit_wake() {
    let mut harness = Harness::new(
        vec![
            tool_call_turn(&[(
                "write_file",
                "{\"path\":\"progress.txt\",\"content\":\"coder progress\"}",
            )]),
            text_turn("coder progressed while planner slept\nunmet: C1"),
            text_turn("coder finished after wake\nunmet: none"),
        ],
        Some(vec![
            text_turn("EVIDENCE first planner turn"),
            text_turn("EVIDENCE after wake"),
        ]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("sleep test", &[("C1", "progress")]);
    harness.drain_until("initial planner turn", |h| {
        h.log.count("planner") == 1
            && h.log.role_requests("planner")[0].2.is_some()
            && h.transcript().contains("first planner turn")
    });
    let command = harness.slash("/duo sleep");
    assert!(matches!(command, Some(Command::PlannerSleep)));
    if let Some(command) = command {
        let _ = harness.supervisor.route_active(command);
    }
    assert!(harness.supervisor.active_app().planner_manual_sleep());
    assert!(
        harness
            .transcript()
            .contains("planner sleeping; /duo wake to bring it back")
    );
    let gate2 = harness.arm_coder_gate();
    let gate3 = harness.arm_coder_gate();
    harness.release_coder();
    harness.drain_until("coder writes a file and its next request waits", |h| {
        h.log.count("coder") >= 2
            && h.log.role_requests("coder")[1].2.is_none()
            && h.transcript().contains("Updated file progress.txt")
    });
    assert_eq!(
        harness.log.count("planner"),
        1,
        "a relevant workspace event did not wake manual sleep"
    );
    assert!(!harness.transcript().contains("planner woken once"));
    assert!(harness.transcript().contains("first planner turn"));

    // Explicit wake runs one planner turn while the coder's second request
    // is still waiting and the goal is active.
    let command = harness.slash("/duo wake");
    assert!(
        matches!(command, Some(Command::PlannerWake { .. })),
        "wake returns a dispatch: {command:?}"
    );
    if let Some(command) = command {
        let _ = harness.supervisor.route_active(command);
    }
    assert!(!harness.supervisor.active_app().planner_manual_sleep());
    harness.drain_until("explicit wake runs one planner turn", |h| {
        h.log.count("planner") == 2
            && h.log.role_requests("planner")[1].2.is_some()
            && h.transcript().contains("after wake")
    });

    // An irrelevant coder text step after wake makes no new planner call.
    gate2.send(()).expect("release coder request two");
    harness.drain_until("coder continues with an unmet line", |h| {
        h.transcript()
            .contains("coder progressed while planner slept")
            && h.log.count("coder") >= 3
    });
    assert_eq!(harness.log.count("planner"), 2);
    gate3.send(()).expect("release coder request three");
    harness.drain_until("coder finishes", |h| {
        !h.supervisor.active_app().goal_active()
            && h.log
                .role_requests("coder")
                .iter()
                .all(|(_, _, end)| end.is_some())
    });
    assert_eq!(
        harness.log.count("planner"),
        2,
        "only the explicit wake made a planner call"
    );
    assert_eq!(
        std::fs::read_to_string(harness._workspace.path().join("progress.txt")).expect("progress"),
        "coder progress"
    );
}

#[test]
fn d04_manual_sleep_wake_resumes_live_planner() {
    let mut harness = Harness::new(
        vec![
            text_turn("working\nunmet: C1"),
            text_turn("done after wake\nunmet: none"),
        ],
        Some(vec![
            text_turn("EVIDENCE first planner turn"),
            text_turn("EVIDENCE after wake"),
        ]),
        false,
        true,
        false,
        duo_config(),
    );
    harness.start_duo("sleep live", &[("C1", "done")]);
    harness.drain_until("initial planner turn", |h| {
        h.log.count("planner") == 1
            && h.log.role_requests("planner")[0].2.is_some()
            && h.transcript().contains("first planner turn")
    });
    let command = harness.slash("/duo sleep");
    assert!(matches!(command, Some(Command::PlannerSleep)));
    if let Some(command) = command {
        let _ = harness.supervisor.route_active(command);
    }
    assert!(harness.supervisor.active_app().planner_manual_sleep());
    // Release the coder first request: its text and goal continuation are
    // unrelated to a manual sleep and must make no planner call. Keep the
    // coder alive with a second script item after this turn? The goal
    // continues only if unmet; add another criterion? The goal closes on
    // `unmet: none` below only when released; keep it gated for the call
    // count check.
    assert_eq!(harness.log.count("planner"), 1);
    let command = harness.slash("/duo wake");
    assert!(
        matches!(command, Some(Command::PlannerWake { .. })),
        "wake returns a dispatch: {command:?}"
    );
    if let Some(command) = command {
        let _ = harness.supervisor.route_active(command);
    }
    harness.drain_until("wake dispatches the next planner turn", |h| {
        h.log.count("planner") == 2
            && h.log.role_requests("planner")[1].2.is_some()
            && h.transcript().contains("after wake")
    });
    assert!(!harness.supervisor.active_app().planner_manual_sleep());
    harness.release_coder();
    harness.drain_until("coder finishes after wake", |h| {
        !h.supervisor.active_app().goal_active()
    });
}
