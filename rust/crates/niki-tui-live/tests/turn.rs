//! A whole turn through the worker thread, against a scripted provider.
//!
//! No model endpoint is contacted (RULES.md 8): the provider replays recorded
//! stream events, and the test drives the same channel the screen reads.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use niki_agent::{Agent, AgentConfig, AgentEvent, AllowList};
use niki_policy::{Mode, WriteAccess};
use niki_provider::{ChatRequest, Provider, ProviderError, Role, StopReason, StreamEvent, Usage};
use niki_tools::{AskAnswer, AskError, ToolContext};
use niki_tui_live::{
    App, Command, Modal, QuestionReply, RowKind, SessionFactory, SessionInfo, SessionSeed,
    SessionSupervisor, TurnState, WorkerEvent, WorkerHandle,
};

/// A provider that replays one scripted turn per request.
struct Scripted {
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
}

impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let events = self
            .turns
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default();
        futures_util::stream::iter(events.into_iter().map(Ok)).boxed()
    }
}

/// A provider whose second event waits until the test lets it through, so a
/// cancel can land while a turn is in flight.
struct Gated {
    prefix: Option<StreamEvent>,
    suffix: Option<StreamEvent>,
    gate: Arc<Mutex<Receiver<()>>>,
    state: u8,
}

impl Stream for Gated {
    type Item = Result<StreamEvent, ProviderError>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.state {
            0 => {
                this.state = 1;
                Poll::Ready(this.prefix.take().map(Ok))
            }
            1 => {
                // A test double may block here: the worker runtime has nothing
                // else to run while this turn is the only task.
                let released = this.gate.lock().expect("gate").recv().is_ok();
                this.state = 2;
                if released {
                    Poll::Ready(this.suffix.take().map(Ok))
                } else {
                    Poll::Ready(None)
                }
            }
            _ => Poll::Ready(None),
        }
    }
}

struct GatedProvider {
    gate: Arc<Mutex<Receiver<()>>>,
}

impl Provider for GatedProvider {
    fn name(&self) -> &str {
        "gated"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let stream = Gated {
            prefix: Some(StreamEvent::TextDelta("half an answer".to_owned())),
            suffix: Some(StreamEvent::TextDelta(", then more".to_owned())),
            gate: Arc::clone(&self.gate),
            state: 0,
        };
        Box::pin(stream)
    }
}

/// A provider that records every request: the first waits for the test, later
/// ones answer at once. A steer is proved by the second request carrying it.
struct RecordingGate {
    gate: Arc<Mutex<Receiver<()>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
    calls: Arc<Mutex<usize>>,
}

impl Provider for RecordingGate {
    fn name(&self) -> &str {
        "recording"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        self.seen.lock().expect("lock").push(request);
        let call = {
            let mut calls = self.calls.lock().expect("lock");
            *calls += 1;
            *calls
        };
        if call == 1 {
            Box::pin(Gated {
                prefix: Some(StreamEvent::TextDelta("half an answer".to_owned())),
                suffix: Some(StreamEvent::Done(StopReason::EndTurn)),
                gate: Arc::clone(&self.gate),
                state: 0,
            })
        } else {
            futures_util::stream::iter(text_turn("answer to the steer").into_iter().map(Ok)).boxed()
        }
    }
}

fn text_turn(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta(text.to_owned()),
        StreamEvent::Usage(Usage {
            input_tokens: 12,
            output_tokens: 5,
        }),
        StreamEvent::Done(StopReason::EndTurn),
    ]
}

fn tool_turn(id: &str, name: &str, arguments: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::ToolCallDelta {
            index: 0,
            id: Some(id.to_owned()),
            name: Some(name.to_owned()),
            arguments: arguments.to_owned(),
        },
        StreamEvent::Done(StopReason::ToolUse),
    ]
}

fn app(root: &std::path::Path) -> App {
    app_in(root, Mode::Manual)
}

/// The app with a chosen approval mode, for tests that let the worker act.
fn app_in(root: &std::path::Path, mode: Mode) -> App {
    App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode,
        cwd: root.to_path_buf(),
    })
}

/// Type text into the composer without sending it.
fn type_into(app: &mut App, text: &str) {
    for character in text.chars() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
}

/// Type a prompt into the composer and send it, as the screen does.
fn send(app: &mut App, worker: &mut WorkerHandle, prompt: &str) {
    type_into(app, prompt);
    match app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)) {
        Some(Command::Submit(text)) => assert!(worker.submit(text)),
        other => panic!("expected a prompt, got {other:?}"),
    }
}

/// Read worker messages until the turn finishes, folding them into `app`, and
/// hand the worker the prompt `finish` says was queued.
fn pump(app: &mut App, worker: &mut WorkerHandle) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    loop {
        match worker.recv_timeout(Duration::from_secs(10)) {
            Some(WorkerEvent::Agent(event)) => {
                seen.push(event.clone());
                app.apply(event);
            }
            Some(WorkerEvent::Finished(result)) => {
                let next = app.finish(result.map_err(|message| message.to_string()));
                // The conversation follows the finish, so the screen can keep
                // it beside the rows that were just written.
                match worker.recv_timeout(Duration::from_secs(10)) {
                    Some(WorkerEvent::History(messages)) => app.keep_history(&messages),
                    other => panic!("expected the turn's history, got {other:?}"),
                }
                if let Some(Command::Submit(prompt)) = next {
                    assert!(worker.submit(prompt), "the worker is running");
                }
                return seen;
            }
            Some(WorkerEvent::Context {
                report,
                usage,
                announce,
            }) => {
                if announce {
                    app.show_context(report, usage);
                } else {
                    app.set_context(report, usage);
                }
            }
            Some(WorkerEvent::Audit(audit)) => app.show_audit(audit),
            Some(WorkerEvent::Compacted { result, fallback }) => app.compacted(result, fallback),
            Some(WorkerEvent::History(_)) => {}
            Some(WorkerEvent::Recap(result)) => panic!("this turn asks no recap: {result:?}"),
            Some(WorkerEvent::Update(result)) => panic!("this turn asks no update: {result:?}"),
            Some(WorkerEvent::Preview(result)) => panic!("this turn asks no preview: {result:?}"),
            Some(WorkerEvent::Screenshot(result)) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            Some(WorkerEvent::Approval { .. }) => panic!("this worker installs no approver"),
            Some(WorkerEvent::Question { .. }) => panic!("this worker installs no asker"),
            None => panic!("the worker went quiet before the turn finished"),
        }
    }
}

#[test]
fn a_prompt_runs_on_the_worker_and_reaches_the_screen() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn(
        "hello from the worker",
    )])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "say hello");
    let events = pump(&mut app, &mut worker);

    assert!(events.contains(&AgentEvent::Text("hello from the worker".to_owned())));
    let rows = app.transcript.rows();
    assert_eq!(rows.len(), 3, "the prompt, the answer and the closing line");
    assert_eq!(rows[0].text, "say hello");
    assert_eq!(rows[1].text, "hello from the worker");
    assert_eq!(rows[2].kind, RowKind::Summary);
    assert!(rows[2].text.starts_with("done"), "{}", rows[2].text);
    assert_eq!(app.status.tokens.input_tokens, 12);
    assert_eq!(app.status.total_label().as_deref(), Some("17 tok"));
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(
        turns.lock().expect("lock").is_empty(),
        "one turn per prompt"
    );
}

#[test]
fn compact_summarises_older_turns_through_the_agent() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("first answer"),
        text_turn("second answer"),
    ])));
    let build_turns = Arc::clone(&turns);
    let summary = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("a summary")])));
    let compact_turns = Arc::clone(&summary);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn_with_provider(
        "mock:mock-model",
        Mode::Manual,
        move |parts| {
            Ok(Agent::new(
                Box::new(Scripted {
                    turns: Arc::clone(&build_turns),
                }),
                ctx.clone(),
                AgentConfig {
                    model: "mock-model".to_owned(),
                    ..AgentConfig::default()
                },
            )
            .with_policy(parts.mode, AllowList::parse(""))
            .with_cancel(parts.cancel))
        },
        move |_spec| {
            Ok(Box::new(Scripted {
                turns: Arc::clone(&compact_turns),
            }) as Box<dyn Provider>)
        },
    );
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "first");
    pump(&mut app, &mut worker);
    send(&mut app, &mut worker, "second");
    pump(&mut app, &mut worker);

    assert!(worker.compact(1));
    loop {
        match worker
            .recv_timeout(Duration::from_secs(10))
            .expect("a compaction result")
        {
            WorkerEvent::History(_) => {}
            WorkerEvent::Recap(result) => panic!("this turn asks no recap: {result:?}"),
            WorkerEvent::Update(result) => panic!("this turn asks no update: {result:?}"),
            WorkerEvent::Preview(result) => panic!("this turn asks no preview: {result:?}"),
            WorkerEvent::Screenshot(result) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            WorkerEvent::Compacted { result, fallback } => {
                assert!(!fallback, "the provider answered the summary");
                let compaction = result.expect("the compaction");
                assert_eq!(compaction.replaced, 2, "the two older messages");
                assert!(compaction.summary_tokens > 0, "{compaction:?}");
                break;
            }
            WorkerEvent::Context { report, .. } => {
                assert_eq!(report.messages, 3, "summary plus the kept turn");
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn recap_asks_the_provider_and_shows_one_notice() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("first answer")])));
    let build_turns = Arc::clone(&turns);
    let recap_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn(
        "You asked for one answer; it arrived.",
    )])));
    let summaries = Arc::clone(&recap_turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn_with_provider(
        "mock:mock-model",
        Mode::Manual,
        move |parts| {
            Ok(Agent::new(
                Box::new(Scripted {
                    turns: Arc::clone(&build_turns),
                }),
                ctx.clone(),
                AgentConfig {
                    model: "mock-model".to_owned(),
                    ..AgentConfig::default()
                },
            )
            .with_policy(parts.mode, AllowList::parse(""))
            .with_cancel(parts.cancel))
        },
        move |_spec| {
            Ok(Box::new(Scripted {
                turns: Arc::clone(&summaries),
            }) as Box<dyn Provider>)
        },
    );
    let mut app = app(workspace.path());
    send(&mut app, &mut worker, "say hello");
    pump(&mut app, &mut worker);

    assert!(worker.recap());
    loop {
        match worker
            .recv_timeout(Duration::from_secs(10))
            .expect("a recap result")
        {
            WorkerEvent::History(_) => {}
            WorkerEvent::Recap(result) => {
                let text = result.expect("the provider answered");
                assert!(text.contains("one answer"), "{text}");
                app.recapped(Ok(text));
                break;
            }
            WorkerEvent::Context { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.starts_with("recap: You asked"), "{}", last.text);
    assert_eq!(
        app.status.turn,
        TurnState::Idle,
        "the turn ends with the recap"
    );
}

#[test]
fn recap_before_any_turn_says_there_is_nothing_to_recap() {
    let workspace = tempfile::tempdir().expect("workspace");
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::new()));
    let build_turns = Arc::clone(&turns);

    let worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });

    assert!(worker.recap());
    let mut recap = None;
    while recap.is_none() {
        match worker
            .recv_timeout(Duration::from_secs(10))
            .expect("a recap result")
        {
            WorkerEvent::History(_) => {}
            WorkerEvent::Recap(outcome) => recap = Some(outcome),
            WorkerEvent::Context { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    match recap.expect("a recap arrived") {
        Err(reason) => assert!(reason.contains("nothing to recap yet"), "{reason}"),
        Ok(text) => panic!("a session with no turn has nothing to recap: {text}"),
    }
}

#[test]
fn compact_without_a_provider_falls_back_and_says_so() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("first answer"),
        text_turn("second answer"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "first");
    pump(&mut app, &mut worker);
    send(&mut app, &mut worker, "second");
    pump(&mut app, &mut worker);

    assert!(worker.compact(1));
    loop {
        match worker
            .recv_timeout(Duration::from_secs(10))
            .expect("a compaction result")
        {
            WorkerEvent::History(_) => {}
            WorkerEvent::Recap(result) => panic!("this turn asks no recap: {result:?}"),
            WorkerEvent::Update(result) => panic!("this turn asks no update: {result:?}"),
            WorkerEvent::Preview(result) => panic!("this turn asks no preview: {result:?}"),
            WorkerEvent::Screenshot(result) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            WorkerEvent::Compacted { result, fallback } => {
                assert!(fallback, "there was no provider to summarise with");
                assert_eq!(result.expect("the fallback compaction").replaced, 2);
                break;
            }
            WorkerEvent::Context { .. } => {}
            WorkerEvent::Audit(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn a_tool_call_runs_in_the_workspace_and_the_result_reaches_the_screen() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"path":"note.txt","content":"written by the worker"}"#,
        ),
        text_turn("done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Auto, move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app_in(workspace.path(), Mode::Auto);

    send(&mut app, &mut worker, "write note.txt");
    pump(&mut app, &mut worker);

    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).expect("file"),
        "written by the worker"
    );
    let kinds: Vec<_> = app
        .transcript
        .rows()
        .iter()
        .map(|row| (row.kind, row.title.clone()))
        .collect();
    assert_eq!(kinds[0].0, niki_tui_live::RowKind::User);
    assert_eq!(kinds[1].0, niki_tui_live::RowKind::ToolCall);
    assert_eq!(kinds[1].1.as_deref(), Some("write_file"));
    assert_eq!(kinds[2].0, niki_tui_live::RowKind::ToolResult);
    assert_eq!(kinds[3].0, niki_tui_live::RowKind::Assistant);
    assert_eq!(kinds[3].1, None);
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn cancelling_keeps_the_text_the_turn_already_wrote() {
    let workspace = tempfile::tempdir().expect("workspace");
    let (release, gate) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate));
    let build_gate = Arc::clone(&gate);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(GatedProvider {
                gate: Arc::clone(&build_gate),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "write something long");

    // Wait for the first delta, stop the turn, and only then let the provider
    // produce its second event: the loop notices the cancel at its next check.
    let first = worker
        .recv_timeout(Duration::from_secs(10))
        .expect("the first delta");
    match first {
        WorkerEvent::Agent(AgentEvent::Text(text)) => {
            assert_eq!(text, "half an answer");
            app.apply(AgentEvent::Text(text));
        }
        other => panic!("expected answer text, got {other:?}"),
    }
    worker.cancel();
    release.send(()).expect("release the provider");

    let mut saw_cancel = false;
    loop {
        match worker
            .recv_timeout(Duration::from_secs(10))
            .expect("the turn to finish")
        {
            WorkerEvent::Agent(event) => {
                saw_cancel |= event == AgentEvent::Cancelled;
                app.apply(event);
            }
            WorkerEvent::Finished(result) => {
                let outcome = result.expect("a cancelled turn is not a failure").clone();
                assert_eq!(outcome.stop, StopReason::Other("cancelled".to_owned()));
                assert_eq!(app.finish(Ok(outcome)), None);
                break;
            }
            WorkerEvent::Context {
                report,
                usage,
                announce,
            } => {
                if announce {
                    app.show_context(report, usage);
                } else {
                    app.set_context(report, usage);
                }
            }
            WorkerEvent::Audit(audit) => app.show_audit(audit),
            WorkerEvent::Compacted { result, fallback } => app.compacted(result, fallback),
            WorkerEvent::History(_) => {}
            WorkerEvent::Recap(result) => panic!("this turn asks no recap: {result:?}"),
            WorkerEvent::Update(result) => panic!("this turn asks no update: {result:?}"),
            WorkerEvent::Preview(result) => panic!("this turn asks no preview: {result:?}"),
            WorkerEvent::Screenshot(result) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            WorkerEvent::Approval { .. } => panic!("this worker installs no approver"),
            WorkerEvent::Question { .. } => panic!("this worker installs no asker"),
        }
    }

    assert!(saw_cancel);
    assert_eq!(app.status.turn, TurnState::Cancelled);
    let first_row = &app.transcript.rows()[1];
    assert!(
        first_row.text.starts_with("half an answer"),
        "{}",
        first_row.text
    );
}

#[test]
fn a_model_the_provider_cannot_build_is_reported_without_killing_the_screen() {
    let workspace = tempfile::tempdir().expect("workspace");
    let mut worker = WorkerHandle::spawn("mock:missing", |_parts| {
        Err("no provider block named missing".to_owned())
    });
    let mut app = app(workspace.path());

    assert!(worker.submit("anything"));
    let event = worker
        .recv_timeout(Duration::from_secs(10))
        .expect("a failure");
    match event {
        WorkerEvent::Finished(Err(message)) => {
            assert_eq!(app.finish(Err(message.clone())), None);
            assert!(message.contains("missing"), "{message}");
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert_eq!(app.status.turn, TurnState::Failed);
    assert!(app.transcript.rows().last().is_some());
    assert_eq!(worker.model(), "mock:missing");
}

/// Drive keys on the screen and pass the answer back over the reply channel,
/// which is what the event loop does.
fn pump_answering(app: &mut App, worker: &mut WorkerHandle, keys: &[KeyCode]) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    let mut pending_keys: Vec<KeyCode> = keys.iter().rev().copied().collect();
    loop {
        match worker.recv_timeout(Duration::from_secs(10)) {
            Some(WorkerEvent::Agent(event)) => {
                seen.push(event.clone());
                app.apply(event);
            }
            Some(WorkerEvent::Approval { request, reply }) => {
                app.request_approval(request);
                let key = pending_keys.pop().expect("a key for every question");
                match app.handle_key(KeyEvent::new(key, KeyModifiers::NONE)) {
                    Some(Command::Answer(answer)) => reply.send(answer).expect("answer"),
                    other => panic!("expected an answer, got {other:?}"),
                }
            }
            Some(WorkerEvent::Finished(result)) => {
                let next = app.finish(result.map_err(|message| message.to_string()));
                if let Some(Command::Submit(prompt)) = next {
                    assert!(worker.submit(prompt), "the worker is running");
                }
                return seen;
            }
            Some(WorkerEvent::Context {
                report,
                usage,
                announce,
            }) => {
                if announce {
                    app.show_context(report, usage);
                } else {
                    app.set_context(report, usage);
                }
            }
            Some(WorkerEvent::Audit(audit)) => app.show_audit(audit),
            Some(WorkerEvent::Compacted { result, fallback }) => app.compacted(result, fallback),
            Some(WorkerEvent::History(_)) => {}
            Some(WorkerEvent::Recap(result)) => panic!("this turn asks no recap: {result:?}"),
            Some(WorkerEvent::Update(result)) => panic!("this turn asks no update: {result:?}"),
            Some(WorkerEvent::Preview(result)) => panic!("this turn asks no preview: {result:?}"),
            Some(WorkerEvent::Screenshot(result)) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            Some(WorkerEvent::Question { .. }) => panic!("no question in this test"),
            None => panic!("the worker went quiet before the turn finished"),
        }
    }
}

/// Drive keys on the screen and pass a structured question's answer back over
/// the reply channel, which is what the event loop does.
fn pump_question(app: &mut App, worker: &mut WorkerHandle, keys: &[KeyCode]) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    let mut pending_keys: VecDeque<KeyCode> = keys.iter().copied().collect();
    let mut asked = false;
    loop {
        match worker.recv_timeout(Duration::from_secs(10)) {
            Some(WorkerEvent::Agent(event)) => {
                seen.push(event.clone());
                app.apply(event);
            }
            Some(WorkerEvent::Question { request, reply }) => {
                asked = true;
                app.request_question(request);
                assert!(
                    matches!(app.modal, Some(Modal::Question(_))),
                    "the question prompt is open"
                );
                assert_eq!(app.status.turn, TurnState::Waiting);
                let mut answered = false;
                while !answered {
                    let key = pending_keys.pop_front().expect("a key for the question");
                    match app.handle_key(KeyEvent::new(key, KeyModifiers::NONE)) {
                        Some(Command::AnswerQuestion(answer)) => {
                            let result = match answer {
                                QuestionReply::Choice(label) => Ok(AskAnswer::Choice(label)),
                                QuestionReply::Choices(labels) => Ok(AskAnswer::Choices(labels)),
                                QuestionReply::Freeform(text) => Ok(AskAnswer::Freeform(text)),
                                QuestionReply::Cancelled => Err(AskError::Failed(
                                    "the question was cancelled; ask again or continue without it"
                                        .to_owned(),
                                )),
                            };
                            reply.send(result).expect("answer");
                            answered = true;
                        }
                        Some(other) => panic!("unexpected command from the question: {other:?}"),
                        None => {}
                    }
                }
            }
            Some(WorkerEvent::Finished(result)) => {
                assert!(asked, "the model asked and the screen answered");
                let next = app.finish(result.map_err(|message| message.to_string()));
                if let Some(Command::Submit(prompt)) = next {
                    assert!(worker.submit(prompt), "the worker is running");
                }
                return seen;
            }
            Some(WorkerEvent::Context {
                report,
                usage,
                announce,
            }) => {
                if announce {
                    app.show_context(report, usage);
                } else {
                    app.set_context(report, usage);
                }
            }
            Some(WorkerEvent::Audit(audit)) => app.show_audit(audit),
            Some(WorkerEvent::Compacted { result, fallback }) => app.compacted(result, fallback),
            Some(WorkerEvent::History(_)) => {}
            Some(WorkerEvent::Recap(result)) => panic!("this turn asks no recap: {result:?}"),
            Some(WorkerEvent::Update(result)) => panic!("this turn asks no update: {result:?}"),
            Some(WorkerEvent::Preview(result)) => panic!("this turn asks no preview: {result:?}"),
            Some(WorkerEvent::Screenshot(result)) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            Some(WorkerEvent::Approval { .. }) => panic!("no approval in this test"),
            None => panic!("the worker went quiet before the turn finished"),
        }
    }
}

#[test]
fn a_question_answer_continues_the_turn_with_the_chosen_option() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "request_user_input",
            r#"{"question":"Which store?","options":[{"label":"SQLite","description":"one file, no server"},{"label":"JSON"}]}"#,
        ),
        text_turn("storing in JSON"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "ask me");
    let seen = pump_question(&mut app, &mut worker, &[KeyCode::Down, KeyCode::Enter]);

    let tool_end = seen
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolEnd {
                name,
                output,
                is_error,
                ..
            } => Some((name.as_str(), output.as_str(), *is_error)),
            _ => None,
        })
        .expect("a tool result");
    assert_eq!(tool_end.0, "request_user_input");
    assert_eq!(tool_end.1, "JSON", "the second option is the answer");
    assert!(!tool_end.2);
    assert!(app.modal.is_none(), "the prompt closed");
    assert!(app.question.is_none());
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.kind == RowKind::Assistant && row.text.contains("storing in JSON")),
        "the turn continued: {:?}",
        app.transcript.rows()
    );
}

#[test]
fn escaping_a_question_reports_a_dismissal_and_the_turn_continues() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "request_user_input",
            r#"{"question":"Which store?","options":[{"label":"SQLite"},{"label":"JSON"}]}"#,
        ),
        text_turn("I will pick one and say why"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "ask me");
    let seen = pump_question(&mut app, &mut worker, &[KeyCode::Esc]);

    let tool_end = seen
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolEnd {
                output, is_error, ..
            } => Some((output.as_str(), *is_error)),
            _ => None,
        })
        .expect("a tool result");
    assert!(tool_end.1, "the cancellation is a tool error");
    assert!(
        tool_end.0.contains("the question was cancelled"),
        "{}",
        tool_end.0
    );
    assert!(
        seen.iter().any(
            |event| matches!(event, AgentEvent::Text(text) if text == "I will pick one and say why")
        ),
        "the turn continued after the cancellation: {seen:?}"
    );
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(app.modal.is_none());
}

#[test]
fn a_free_text_question_returns_the_typed_answer_with_its_leading_q() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "request_user_input",
            r#"{"question":"Which store?","options":[{"label":"SQLite"},{"label":"JSON"}],"allow_freeform":true}"#,
        ),
        text_turn("understood"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "ask me");
    let seen = pump_question(
        &mut app,
        &mut worker,
        &[
            KeyCode::Char('q'),
            KeyCode::Char(' '),
            KeyCode::Char('W'),
            KeyCode::Char('A'),
            KeyCode::Char('L'),
            KeyCode::Enter,
        ],
    );

    let tool_end = seen
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolEnd {
                output, is_error, ..
            } => Some((output.as_str(), *is_error)),
            _ => None,
        })
        .expect("a tool result");
    assert_eq!(tool_end.0, "q WAL", "q is text, not a close key");
    assert!(!tool_end.1);
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn an_approval_answer_lets_the_gated_command_run() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"echo approved > approved.txt"}"#,
        ),
        text_turn("done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "echo it");

    let seen = pump_answering(&mut app, &mut worker, &[KeyCode::Char('y')]);

    assert_eq!(
        std::fs::read_to_string(workspace.path().join("approved.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "approved"
    );
    let tool_end = seen
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolEnd {
                name,
                output,
                is_error,
                ..
            } => Some((name.as_str(), output.as_str(), *is_error)),
            _ => None,
        })
        .expect("a tool result");
    assert_eq!(tool_end.0, "shell");
    assert!(!tool_end.2, "the command succeeded: {}", tool_end.1);
    assert!(tool_end.1.contains("exit_code: 0"), "{}", tool_end.1);
    assert!(app.modal.is_none());
    assert!(app.pending.is_none());
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_session_answer_covers_the_next_command_of_the_same_program() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo once"}"#),
        tool_turn("call-2", "shell", r#"{"command":"echo twice"}"#),
        text_turn("done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "twice");

    // One key only: the second command of the same program must not ask again.
    pump_answering(&mut app, &mut worker, &[KeyCode::Char('s')]);

    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_session_answer_does_not_cover_a_new_redirect() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo once > twice.txt"}"#),
        tool_turn("call-2", "shell", r#"{"command":"echo twice > twice.txt"}"#),
        text_turn("done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "twice");

    // Two keys: a second redirect of the same program is a new question.
    pump_answering(
        &mut app,
        &mut worker,
        &[KeyCode::Char('s'), KeyCode::Char('s')],
    );

    assert_eq!(
        std::fs::read_to_string(workspace.path().join("twice.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "twice"
    );
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn refusing_a_gated_command_reports_it_to_the_model() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn("call-1", "shell", r#"{"command":"touch refused.txt"}"#),
        text_turn("understood"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "touch it");
    pump_answering(&mut app, &mut worker, &[KeyCode::Char('n')]);

    assert!(!workspace.path().join("refused.txt").exists());
    let failed = app
        .transcript
        .rows()
        .iter()
        .find(|row| row.kind == niki_tui_live::RowKind::Error)
        .expect("a refused result");
    assert!(failed.text.contains("not approved"), "{}", failed.text);
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_worker_turn_is_written_to_the_session_store() {
    let workspace = tempfile::tempdir().expect("workspace");
    let store_home = tempfile::tempdir().expect("store");
    let path = store_home.path().join("sessions.db");
    let mut app = app(workspace.path());
    app.attach_sessions(niki_session::SessionStore::open(&path).expect("session store"));
    let session = app.session_id().expect("a session row").to_owned();

    let turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("saved answer")])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });

    send(&mut app, &mut worker, "remember this");
    pump(&mut app, &mut worker);

    let store = niki_session::SessionStore::open(&path).expect("reopen the store");
    let summaries = store.list().expect("list");
    assert_eq!(summaries.len(), 1, "one session for one launch");
    let summary = summaries
        .iter()
        .find(|summary| summary.id.as_str() == session)
        .expect("the screen's session");
    assert_eq!(summary.messages, 2, "the prompt and the answer");
    let records: Vec<(String, String)> = store
        .load(&summary.id)
        .expect("load")
        .into_iter()
        .map(|message| (message.role, message.content))
        .collect();
    assert_eq!(
        records,
        [
            ("user".to_owned(), "remember this".to_owned()),
            ("assistant".to_owned(), "saved answer".to_owned()),
        ]
    );
}

/// Type a line on the screen, press Enter, and hand a mode command to the
/// worker the way the event loop does.
fn send_mode(app: &mut App, worker: &mut WorkerHandle, line: &str) -> Mode {
    for character in line.chars() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    match app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)) {
        Some(Command::Mode(mode)) => {
            assert!(worker.set_mode(mode), "the worker is running");
            mode
        }
        other => panic!("expected a mode, got {other:?}"),
    }
}

#[test]
fn every_mode_command_sets_the_mode_the_next_turn_is_built_with() {
    for (command, expected) in [
        ("/manual", Mode::Manual),
        ("/auto", Mode::Auto),
        ("/yolo", Mode::Yolo),
    ] {
        let workspace = tempfile::tempdir().expect("workspace");
        let turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("ok")])));
        let build_turns = Arc::clone(&turns);
        let ctx = ToolContext::new(workspace.path()).expect("workspace");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);

        let mut worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Manual, move |parts| {
            record.lock().expect("record").push(parts.mode);
            Ok(Agent::new(
                Box::new(Scripted {
                    turns: Arc::clone(&build_turns),
                }),
                ctx.clone(),
                AgentConfig {
                    model: "mock-model".to_owned(),
                    ..AgentConfig::default()
                },
            )
            .with_policy(parts.mode, AllowList::parse(""))
            .with_cancel(parts.cancel))
        });
        let mut app = app(workspace.path());

        assert_eq!(
            send_mode(&mut app, &mut worker, command),
            expected,
            "{command}"
        );
        assert_eq!(app.status.mode, expected, "{command}");
        assert!(
            app.status_line().contains(expected.label()),
            "{command}: {}",
            app.status_line()
        );

        send(&mut app, &mut worker, "next turn");
        pump(&mut app, &mut worker);
        assert_eq!(
            *seen.lock().expect("record"),
            [expected],
            "{command} must reach SessionParts::mode"
        );
    }
}

#[test]
fn the_worker_keeps_one_mode_across_rebuilds() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("one"),
        text_turn("two"),
        text_turn("three"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);

    let mut worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Manual, move |parts| {
        record.lock().expect("record").push(parts.mode);
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "first");
    pump(&mut app, &mut worker);

    for (command, expected) in [("/yolo", Mode::Yolo), ("/auto", Mode::Auto)] {
        assert_eq!(send_mode(&mut app, &mut worker, command), expected);
        assert!(worker.select_model("mock:mock-model"), "force a rebuild");
        send(&mut app, &mut worker, "again");
        pump(&mut app, &mut worker);
    }

    assert_eq!(
        *seen.lock().expect("record"),
        [Mode::Manual, Mode::Yolo, Mode::Auto],
        "every rebuild takes the mode the worker holds, not the one it started with"
    );
}

#[test]
fn a_queued_prompt_is_submitted_when_the_turn_ends_and_only_then() {
    let workspace = tempfile::tempdir().expect("workspace");
    let (release, gate) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate));
    let build_gate = Arc::clone(&gate);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(GatedProvider {
                gate: Arc::clone(&build_gate),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "first");
    match worker
        .recv_timeout(Duration::from_secs(10))
        .expect("the first delta")
    {
        WorkerEvent::Agent(event @ AgentEvent::Text(_)) => app.apply(event),
        other => panic!("expected answer text, got {other:?}"),
    }

    type_into(&mut app, "second");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        None,
        "the turn is still running, so the prompt is queued"
    );
    assert_eq!(app.queued().len(), 1);
    assert!(
        worker.try_recv().is_none(),
        "nothing was sent to the worker"
    );

    release.send(()).expect("release the first turn");
    pump(&mut app, &mut worker);
    assert_eq!(
        app.status.turn,
        TurnState::Working,
        "the queued prompt started when the turn ended"
    );
    assert!(app.queued().is_empty());

    release.send(()).expect("release the second turn");
    pump(&mut app, &mut worker);

    let users: Vec<&str> = app
        .transcript
        .rows()
        .iter()
        .filter(|row| row.kind == RowKind::User)
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(users, ["first", "second"]);
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn steering_joins_the_turn_that_is_running_without_starting_another() {
    let workspace = tempfile::tempdir().expect("workspace");
    let (release, gate) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(Mutex::new(0usize));
    let (build_gate, build_seen, build_calls) =
        (Arc::clone(&gate), Arc::clone(&seen), Arc::clone(&calls));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(RecordingGate {
                gate: Arc::clone(&build_gate),
                seen: Arc::clone(&build_seen),
                calls: Arc::clone(&build_calls),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "first");
    match worker
        .recv_timeout(Duration::from_secs(10))
        .expect("the first delta")
    {
        WorkerEvent::Agent(event @ AgentEvent::Text(_)) => app.apply(event),
        other => panic!("expected answer text, got {other:?}"),
    }
    assert_eq!(app.status.turn, TurnState::Working);

    type_into(&mut app, "look at the tests");
    match app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)) {
        Some(Command::Steer(text)) => worker.steer(text),
        other => panic!("expected a steer, got {other:?}"),
    }
    assert!(app.queued().is_empty(), "a steer is not a queued prompt");

    release.send(()).expect("release the stream");
    pump(&mut app, &mut worker);

    let requests = seen.lock().expect("lock").clone();
    assert_eq!(requests.len(), 2, "one turn asked twice, not two turns");
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| message.role == Role::User && message.content == "look at the tests"),
        "{:?}",
        requests[1].messages
    );
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(
        worker.try_recv().is_none(),
        "no second turn was started behind it"
    );
    let users: Vec<&str> = app
        .transcript
        .rows()
        .iter()
        .filter(|row| row.kind == RowKind::User)
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(users, ["first", "look at the tests"]);
}

#[test]
fn a_bang_line_runs_locally_and_the_model_is_never_asked() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn(
        "the model was asked",
    )])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());
    app.status.mode = Mode::Yolo;

    #[cfg(unix)]
    let (line, marker) = ("!printf hi > out.txt; printf oops >&2; exit 3", "printf hi");
    #[cfg(windows)]
    let (line, marker) = ("!echo hi>out.txt&echo oops 1>&2&exit /b 3", "echo hi");
    type_into(&mut app, line);
    match app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)) {
        Some(Command::Shell(command)) => assert!(worker.shell(command, workspace.path())),
        other => panic!("expected the shell line, got {other:?}"),
    }

    let event = match worker
        .recv_timeout(Duration::from_secs(10))
        .expect("the shell result")
    {
        WorkerEvent::Agent(event @ AgentEvent::ToolEnd { .. }) => {
            app.apply(event.clone());
            event
        }
        other => panic!("the model must not be involved, but got {other:?}"),
    };
    let AgentEvent::ToolEnd {
        name,
        output,
        is_error,
        execution,
    } = event
    else {
        unreachable!("the loop only breaks on a tool end")
    };
    assert_eq!(name, "shell");
    assert!(!is_error, "the command ran: {output}");
    let execution = execution.expect("a `!` line reports its process outcome");
    assert_eq!(execution.exit_code, Some(3), "{output}");
    assert!(!execution.succeeded());
    assert!(output.contains("exit_code: 3"), "{output}");
    assert!(output.contains("oops"), "stderr is in the row: {output}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("out.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "hi"
    );

    let rows = app.transcript.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].kind, RowKind::ToolCall);
    assert_eq!(rows[0].title.as_deref(), Some("shell"));
    assert!(rows[0].text.contains(marker), "{}", rows[0].text);
    assert_eq!(rows[1].kind, RowKind::ToolResult);
    assert!(rows[1].text.contains("exit_code: 3"), "{}", rows[1].text);

    assert_eq!(
        turns.lock().expect("lock").len(),
        1,
        "the model was never asked"
    );
    assert_eq!(app.status.tokens, Usage::default(), "no tokens were spent");
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(worker.try_recv().is_none(), "the worker added nothing else");
}

#[test]
fn a_burst_of_text_crosses_the_bounded_event_channel_intact() {
    // Far more deltas than the screen's buffer holds: the worker has to block
    // until the test drains, and nothing may be dropped or reordered.
    let workspace = tempfile::tempdir().expect("workspace");
    const DELTAS: usize = 5_000;
    let expected: String = (0..DELTAS).map(|n| format!("{n},")).collect();
    let mut turn: Vec<StreamEvent> = (0..DELTAS)
        .map(|n| StreamEvent::TextDelta(format!("{n},")))
        .collect();
    turn.push(StreamEvent::Done(StopReason::EndTurn));
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![turn])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "count");
    pump(&mut app, &mut worker);

    let rows = app.transcript.rows();
    assert_eq!(rows[1].text, expected, "every delta arrives, in order");
}

/// A provider that records the conversation each request carried and answers
/// from the model the worker was rebuilt for.
struct Recording {
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Provider for Recording {
    fn name(&self) -> &str {
        "recording"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let answer = if request.model == "two" {
            "second model answer"
        } else {
            "first model answer"
        };
        self.seen.lock().expect("lock").push(request);
        futures_util::stream::iter(text_turn(answer).into_iter().map(Ok)).boxed()
    }
}

#[test]
fn a_model_switch_keeps_the_conversation_for_the_next_request() {
    let workspace = tempfile::tempdir().expect("workspace");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let build_seen = Arc::clone(&seen);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:one", move |parts| {
        Ok(Agent::new(
            Box::new(Recording {
                seen: Arc::clone(&build_seen),
            }),
            ctx.clone(),
            AgentConfig {
                model: parts.model.rsplit(':').next().unwrap_or("one").to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "remember: constraint A");
    pump(&mut app, &mut worker);
    assert!(worker.select_model("mock:two"));
    send(&mut app, &mut worker, "does constraint A still hold?");
    pump(&mut app, &mut worker);

    let seen = seen.lock().expect("lock");
    assert_eq!(seen.len(), 2, "one request per turn");
    let contents: Vec<&str> = seen[1]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(
        contents,
        vec![
            "remember: constraint A",
            "first model answer",
            "does constraint A still hold?",
        ],
        "a rebuilt agent continues the conversation it replaced"
    );
    assert_eq!(seen[1].model, "two");
}

/// A scripted provider that also records the tool names each request offered.
struct ToolRecording {
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    tools: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Provider for ToolRecording {
    fn name(&self) -> &str {
        "recording"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        self.tools
            .lock()
            .expect("lock")
            .push(request.tools.iter().map(|tool| tool.name.clone()).collect());
        let events = self
            .turns
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default();
        futures_util::stream::iter(events.into_iter().map(Ok)).boxed()
    }
}

#[test]
fn what_compaction_archived_is_still_recallable_after_a_model_switch() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("first answer"),
        text_turn("second answer"),
        text_turn("third answer"),
    ])));
    let tools = Arc::new(Mutex::new(Vec::new()));
    let (build_turns, build_tools) = (Arc::clone(&turns), Arc::clone(&tools));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");

    let mut worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(ToolRecording {
                turns: Arc::clone(&build_turns),
                tools: Arc::clone(&build_tools),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "first");
    pump(&mut app, &mut worker);
    send(&mut app, &mut worker, "second");
    pump(&mut app, &mut worker);

    assert!(worker.compact(1));
    loop {
        let event = worker
            .recv_timeout(Duration::from_secs(10))
            .expect("a compaction result");
        if let WorkerEvent::Compacted { result, .. } = event {
            assert_eq!(result.expect("compaction").replaced, 2);
            break;
        }
    }

    assert!(worker.select_model("mock:other-model"));
    send(&mut app, &mut worker, "third");
    pump(&mut app, &mut worker);

    let offered = tools.lock().expect("lock").clone();
    assert!(
        !offered[0].iter().any(|name| name == "recall"),
        "nothing was archived before the compaction: {:?}",
        offered[0]
    );
    let last = offered.last().expect("the third request");
    assert!(
        last.iter().any(|name| name == "recall"),
        "the rebuilt agent kept the archive: {last:?}"
    );
}

/// A factory whose sessions run one scripted queue, for supervisor tests.
struct ScriptedFactory {
    ctx: ToolContext,
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    store_path: std::path::PathBuf,
}

impl SessionFactory for ScriptedFactory {
    fn create(&self, seed: SessionSeed) -> (App, WorkerHandle) {
        let turns = Arc::clone(&self.turns);
        let ctx = self.ctx.clone();
        let worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
            Ok(Agent::new(
                Box::new(Scripted {
                    turns: Arc::clone(&turns),
                }),
                ctx.clone(),
                AgentConfig {
                    model: "mock-model".to_owned(),
                    ..AgentConfig::default()
                },
            )
            .with_policy(parts.mode, AllowList::parse(""))
            .with_cancel(parts.cancel)
            .with_approver(parts.approver))
        });
        let mut app = App::new(SessionInfo {
            model: "mock:mock-model".to_owned(),
            mode: seed.mode,
            cwd: seed.cwd.clone(),
        });
        app.attach_sessions_for(
            niki_session::SessionStore::open(&self.store_path).expect("store"),
            seed.session_id.as_deref(),
        );
        app.set_processes(worker.processes());
        (app, worker)
    }
}

fn drain_until(
    supervisor: &mut SessionSupervisor,
    what: &str,
    done: impl Fn(&SessionSupervisor) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done(supervisor) {
        supervisor.drain();
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    supervisor.drain();
}

fn rows_text(app: &App) -> String {
    app.transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn two_live_sessions_apply_their_output_to_their_own_views() {
    let workspace = tempfile::tempdir().expect("workspace");
    let main_turns = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("main answer"),
        text_turn("main second"),
    ])));
    let side_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("side answer")])));
    let main_build = Arc::clone(&main_turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let main_ctx = ctx.clone();
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&main_build),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let factory = ScriptedFactory {
        ctx,
        turns: Arc::clone(&side_turns),
        store_path: workspace.path().join("factory-sessions.db"),
    };
    let mut supervisor = SessionSupervisor::new(
        app(workspace.path()),
        main_worker,
        Some(Arc::new(factory)),
        2,
    );

    // Start the main session, then switch away before draining: its answer
    // must still land in its own view, never in the side view.
    assert!(supervisor.submit_active("main question".to_owned()));
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "empty context"
    ));
    assert_eq!(supervisor.session_count(), 2);
    assert_eq!(supervisor.active_index(), 1);
    drain_until(&mut supervisor, "main answer", |sup| {
        sup.app_at(0)
            .is_some_and(|app| rows_text(app).contains("main answer"))
            && sup
                .app_at(0)
                .is_some_and(|app| app.status.turn == TurnState::Idle)
    });
    assert!(
        !rows_text(supervisor.active_app()).contains("main answer"),
        "inactive output never interleaves into the active view"
    );

    assert!(supervisor.submit_active("side question".to_owned()));
    drain_until(&mut supervisor, "side answer", |sup| {
        rows_text(sup.active_app()).contains("side answer")
            && sup.active_app().status.turn == TurnState::Idle
    });
    assert!(
        !rows_text(supervisor.app_at(0).expect("main")).contains("side answer"),
        "side output stays in the side view"
    );

    // Switching back resumes the main view with its own draft and history.
    assert!(supervisor.activate_index(0));
    assert!(supervisor.submit_active("main again".to_owned()));
    drain_until(&mut supervisor, "main second", |sup| {
        rows_text(sup.active_app()).contains("main second")
            && sup.active_app().status.turn == TurnState::Idle
    });
    let side_rows = rows_text(supervisor.app_at(1).expect("side"));
    assert_eq!(
        side_rows.matches("side answer").count(),
        1,
        "the side view is untouched by the main turn: {side_rows}"
    );
}

#[test]
fn an_approval_waits_in_its_own_session_and_answers_exactly_once() {
    let workspace = tempfile::tempdir().expect("workspace");
    let main_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("main answer")])));
    let side_turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"echo approved > side.txt"}"#,
        ),
        text_turn("side done"),
    ])));
    let main_build = Arc::clone(&main_turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let main_ctx = ctx.clone();
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&main_build),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let mut supervisor = SessionSupervisor::new(
        app(workspace.path()),
        main_worker,
        Some(Arc::new(ScriptedFactory {
            ctx,
            turns: Arc::clone(&side_turns),
            store_path: workspace.path().join("factory-sessions.db"),
        })),
        2,
    );

    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "empty context"
    ));
    type_into(supervisor.active_app_mut(), "run it");
    let command = supervisor
        .active_app_mut()
        .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        .expect("a submit");
    let _ = supervisor.route_active(command);

    drain_until(&mut supervisor, "side approval", |sup| {
        sup.app_at(1).is_some_and(|app| app.pending.is_some())
    });

    // Drawn elsewhere, the approval still belongs to the side session: the
    // main view has no modal and no pending request to answer by mistake.
    assert!(supervisor.activate_index(0));
    assert!(
        supervisor
            .app_at(0)
            .is_some_and(|app| app.pending.is_none() && app.modal.is_none())
    );
    assert!(
        supervisor
            .app_at(1)
            .is_some_and(|app| app.pending.is_some())
    );

    assert!(supervisor.activate_index(1));
    let answer = supervisor
        .active_app_mut()
        .handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
        .expect("an approval answer");
    let _ = supervisor.route_active(answer);

    drain_until(&mut supervisor, "side completion", |sup| {
        sup.app_at(1)
            .is_some_and(|app| app.status.turn == TurnState::Idle)
    });
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("side.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "approved"
    );
    assert!(rows_text(supervisor.app_at(1).expect("side")).contains("side done"));
    assert!(
        !rows_text(supervisor.app_at(0).expect("main")).contains("side done"),
        "the approval and its result never crossed sessions"
    );
}

#[test]
fn a_write_cap_turn_waits_for_the_other_same_root_writer() {
    let workspace = tempfile::tempdir().expect("workspace");
    let side_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("side answer")])));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let main_ctx = ctx.clone();
    let (gate_tx, gate_rx) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate_rx));
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(GatedProvider {
                gate: Arc::clone(&gate),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let mut supervisor = SessionSupervisor::new(
        app(workspace.path()),
        main_worker,
        Some(Arc::new(ScriptedFactory {
            ctx,
            turns: Arc::clone(&side_turns),
            store_path: workspace.path().join("factory-sessions.db"),
        })),
        2,
    );

    // Main (gated) runs; a side submit through the gate must be held, not
    // started, while the same-root writer is busy.
    assert!(supervisor.submit_active("main question".to_owned()));
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "empty context"
    ));
    assert!(supervisor.submit_active("side question".to_owned()));
    // Give the side worker a moment: held means its provider is untouched.
    std::thread::sleep(Duration::from_millis(150));
    supervisor.drain();
    assert_eq!(
        side_turns.lock().expect("lock").len(),
        1,
        "the side turn has not consumed its script yet"
    );

    // Release the gate: main finishes, the held side submit then runs.
    let _ = gate_tx.send(());
    drain_until(&mut supervisor, "side answer after gate", |sup| {
        sup.app_at(1)
            .is_some_and(|app| rows_text(app).contains("side answer"))
    });
    assert!(rows_text(supervisor.app_at(0).expect("main")).contains("half an answer"));
}

/// A provider that records every request and replays `turns`; a test counts
/// `seen` to prove exactly which submissions reached a model.
struct CountingScript {
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Provider for CountingScript {
    fn name(&self) -> &str {
        "counting"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        self.seen.lock().expect("lock").push(request);
        let events = self
            .turns
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default();
        futures_util::stream::iter(events.into_iter().map(Ok)).boxed()
    }
}

/// A factory whose workers replay `turns` and record every request in `seen`.
fn counting_factory(
    ctx: ToolContext,
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
) -> Arc<dyn SessionFactory> {
    Arc::new(ScriptedCountingFactory { ctx, turns, seen })
}

struct ScriptedCountingFactory {
    ctx: ToolContext,
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

impl SessionFactory for ScriptedCountingFactory {
    fn create(&self, seed: SessionSeed) -> (App, WorkerHandle) {
        let turns = Arc::clone(&self.turns);
        let seen = Arc::clone(&self.seen);
        let ctx = self.ctx.clone();
        let worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
            Ok(Agent::new(
                Box::new(CountingScript {
                    turns: Arc::clone(&turns),
                    seen: Arc::clone(&seen),
                }),
                ctx.clone(),
                AgentConfig {
                    model: "mock-model".to_owned(),
                    ..AgentConfig::default()
                },
            )
            .with_policy(parts.mode, AllowList::parse(""))
            .with_cancel(parts.cancel)
            .with_approver(parts.approver))
        });
        let mut app = App::new(SessionInfo {
            model: "mock:mock-model".to_owned(),
            mode: seed.mode,
            cwd: seed.cwd.clone(),
        });
        app.set_processes(worker.processes());
        (app, worker)
    }
}

#[test]
fn two_waiting_sessions_do_not_stall_each_other_after_the_writer_finishes() {
    let workspace = tempfile::tempdir().expect("workspace");
    // Main's first turn gates; B and C's turns answer at once.
    let others = Arc::new(Mutex::new(VecDeque::from(vec![
        text_turn("b answer"),
        text_turn("c answer"),
    ])));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let (gate_tx, gate_rx) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate_rx));
    let main_ctx = ctx.clone();
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(GatedProvider {
                gate: Arc::clone(&gate),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut supervisor = SessionSupervisor::new(
        app(workspace.path()),
        main_worker,
        Some(counting_factory(
            ctx,
            Arc::clone(&others),
            Arc::clone(&seen),
        )),
        4,
    );

    // A runs (gated); B and C are submitted while it runs: both must be held.
    assert!(supervisor.submit_active("a prompt".to_owned()));
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "b"
    ));
    assert!(supervisor.submit_active("b prompt".to_owned()));
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "c"
    ));
    assert!(supervisor.submit_active("c prompt".to_owned()));
    std::thread::sleep(Duration::from_millis(150));
    supervisor.drain();
    assert_eq!(
        seen.lock().expect("lock").len(),
        0,
        "no waiting turn reached the model while the writer runs"
    );

    // A finishes: B and C must both run, in order, with no stall.
    let _ = gate_tx.send(());
    drain_until(&mut supervisor, "both waiting turns answered", |sup| {
        (0..sup.session_count())
            .filter_map(|index| sup.app_at(index))
            .filter(|app| rows_text(app).contains("b answer"))
            .count()
            + (0..sup.session_count())
                .filter_map(|index| sup.app_at(index))
                .filter(|app| rows_text(app).contains("c answer"))
                .count()
            == 2
    });
}

#[test]
fn cancelling_a_waiting_submission_never_dispatches_it() {
    let workspace = tempfile::tempdir().expect("workspace");
    let side_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("side answer")])));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let (gate_tx, gate_rx) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate_rx));
    let main_ctx = ctx.clone();
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(GatedProvider {
                gate: Arc::clone(&gate),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut supervisor = SessionSupervisor::new(
        app(workspace.path()),
        main_worker,
        Some(counting_factory(
            ctx,
            Arc::clone(&side_turns),
            Arc::clone(&seen),
        )),
        4,
    );

    // A runs; the side submission waits behind it.
    assert!(supervisor.submit_active("a prompt".to_owned()));
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "side"
    ));
    assert!(supervisor.submit_active("side prompt".to_owned()));
    std::thread::sleep(Duration::from_millis(150));
    supervisor.drain();
    assert_eq!(seen.lock().expect("lock").len(), 0, "held, not started");

    // Cancel the waiting submission while it is held. It must never dispatch.
    supervisor.route_active(Command::Cancel);
    std::thread::sleep(Duration::from_millis(150));
    supervisor.drain();
    assert_eq!(
        seen.lock().expect("lock").len(),
        0,
        "a canceled hold must not reach the model"
    );

    // A finishes; the canceled work stays canceled and nothing else runs.
    let _ = gate_tx.send(());
    for _ in 0..20 {
        supervisor.drain();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        seen.lock().expect("lock").len(),
        0,
        "the canceled submission must not dispatch after the writer ends"
    );
}

/// One line of the timed ownership log a writer-fairness test reads.
#[derive(Debug, Clone)]
struct OwnershipEvent {
    seq: u64,
    at_ms: u128,
    id: &'static str,
    root: &'static str,
    start: bool,
    active_on_root: usize,
}

/// A stub ownership log: who started, who ended, when, and how many writers
/// were live on that root at the moment.
struct OwnershipLog {
    origin: std::time::Instant,
    seq: std::sync::atomic::AtomicU64,
    events: Mutex<Vec<OwnershipEvent>>,
    active: Mutex<std::collections::HashMap<&'static str, usize>>,
}

impl OwnershipLog {
    fn new() -> Self {
        Self {
            origin: std::time::Instant::now(),
            seq: std::sync::atomic::AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
            active: Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn start(&self, id: &'static str, root: &'static str) {
        let mut active = self.active.lock().expect("active");
        let count = active.entry(root).or_insert(0);
        *count += 1;
        let on_root = *count;
        drop(active);
        self.events.lock().expect("events").push(OwnershipEvent {
            seq: self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            at_ms: self.origin.elapsed().as_millis(),
            id,
            root,
            start: true,
            active_on_root: on_root,
        });
    }

    fn end(&self, id: &'static str, root: &'static str) {
        let mut active = self.active.lock().expect("active");
        let count = active.entry(root).or_insert(0);
        *count = count.saturating_sub(1);
        let on_root = *count;
        drop(active);
        self.events.lock().expect("events").push(OwnershipEvent {
            seq: self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            at_ms: self.origin.elapsed().as_millis(),
            id,
            root,
            start: false,
            active_on_root: on_root,
        });
    }

    fn snapshot(&self) -> Vec<OwnershipEvent> {
        self.events.lock().expect("events").clone()
    }
}

/// A provider that logs its ownership from the request until the stream drops.
#[derive(Clone)]
struct OwnedProvider {
    id: &'static str,
    root: &'static str,
    log: Arc<OwnershipLog>,
    gate: Option<Arc<Mutex<Receiver<()>>>>,
}

struct OwnedStream {
    id: &'static str,
    root: &'static str,
    log: Arc<OwnershipLog>,
    inner: BoxStream<'static, Result<StreamEvent, ProviderError>>,
}

impl Stream for OwnedStream {
    type Item = Result<StreamEvent, ProviderError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.poll_next_unpin(cx)
    }
}

impl Drop for OwnedStream {
    fn drop(&mut self) {
        self.log.end(self.id, self.root);
    }
}

impl Provider for OwnedProvider {
    fn name(&self) -> &str {
        "owned"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        self.log.start(self.id, self.root);
        if let Some(gate) = &self.gate {
            let _ = gate.lock().expect("gate").recv();
        }
        let events = text_turn(&format!("{}-answer", self.id));
        Box::pin(OwnedStream {
            id: self.id,
            root: self.root,
            log: Arc::clone(&self.log),
            inner: futures_util::stream::iter(events.into_iter().map(Ok)).boxed(),
        })
    }
}

type OwnedSlot = (&'static str, PathBuf, &'static str);

struct OwnedFactory {
    log: Arc<OwnershipLog>,
    slots: Arc<Mutex<VecDeque<OwnedSlot>>>,
}

impl SessionFactory for OwnedFactory {
    fn create(&self, seed: SessionSeed) -> (App, WorkerHandle) {
        let (id, root, root_name) = self
            .slots
            .lock()
            .expect("slots")
            .pop_front()
            .expect("a scheduled side session");
        let provider = OwnedProvider {
            id,
            root: root_name,
            log: Arc::clone(&self.log),
            gate: None,
        };
        let ctx = ToolContext::new(&root).expect("side root");
        let worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
            Ok(Agent::new(
                Box::new(provider.clone()),
                ctx.clone(),
                AgentConfig {
                    model: "mock-model".to_owned(),
                    ..AgentConfig::default()
                },
            )
            .with_policy(parts.mode, AllowList::parse(""))
            .with_cancel(parts.cancel)
            .with_approver(parts.approver))
        });
        let mut app = App::new(SessionInfo {
            model: "mock:mock-model".to_owned(),
            mode: seed.mode,
            cwd: root,
        });
        app.set_processes(worker.processes());
        (app, worker)
    }
}

fn submit_typed(supervisor: &mut SessionSupervisor, text: &str) {
    type_into(supervisor.active_app_mut(), text);
    let command = supervisor
        .active_app_mut()
        .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        .expect("a submit command");
    assert!(matches!(command, Command::Submit(_)));
    let _ = supervisor.route_active(command);
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn same_root_writers_serialize_fairly_while_other_root_advances_and_cancel_stays_dead() {
    let workspace = tempfile::tempdir().expect("workspace");
    let other = tempfile::tempdir().expect("other root");
    let log = Arc::new(OwnershipLog::new());
    let (gate_tx, gate_rx) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate_rx));
    let main_provider = OwnedProvider {
        id: "A",
        root: "workspace",
        log: Arc::clone(&log),
        gate: Some(gate),
    };
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(main_provider.clone()),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel)
        .with_approver(parts.approver))
    });
    let slots = Arc::new(Mutex::new(VecDeque::from([
        ("B", workspace.path().to_path_buf(), "workspace"),
        ("C", workspace.path().to_path_buf(), "workspace"),
        ("D", other.path().to_path_buf(), "other"),
    ])));
    let factory = OwnedFactory {
        log: Arc::clone(&log),
        slots,
    };
    let mut supervisor = SessionSupervisor::new(
        app(workspace.path()),
        main_worker,
        Some(Arc::new(factory)),
        4,
    );

    // A owns the workspace permit and holds it until the test releases it.
    submit_typed(&mut supervisor, "job a");
    wait_until("A to start", || {
        log.snapshot()
            .iter()
            .any(|event| event.id == "A" && event.start)
    });

    // B and C are same-root writers queued behind A. D is another root.
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "b"
    ));
    submit_typed(&mut supervisor, "job b");
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "c"
    ));
    submit_typed(&mut supervisor, "job c");
    assert!(supervisor.open_side(
        Vec::new(),
        Vec::new(),
        niki_agent::ReplayReport::default(),
        None,
        "d"
    ));
    submit_typed(&mut supervisor, "job d");

    // The other root advances while A still holds the workspace permit.
    wait_until("D to finish while A is held", || {
        log.snapshot()
            .iter()
            .any(|event| event.id == "D" && !event.start)
    });
    let before_cancel = log.snapshot();
    assert!(
        !before_cancel
            .iter()
            .any(|event| event.id == "B" || event.id == "C"),
        "same-root queued jobs wait while A runs: {before_cancel:?}"
    );

    // Cancel the middle job B while it is still queued.
    assert!(supervisor.activate_index(1));
    let cancel = supervisor
        .active_app_mut()
        .handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
        .expect("the cancel chord");
    assert!(matches!(cancel, Command::Cancel));
    let _ = supervisor.route_active(cancel);
    supervisor.drain();
    assert_eq!(
        supervisor.app_at(1).expect("B").status.turn,
        TurnState::Cancelled,
        "cancelled queued work is settled instead of staying stuck working"
    );

    // Release A: C must run, B must never run.
    let _ = gate_tx.send(());
    drain_until(&mut supervisor, "C to finish after A", |sup| {
        sup.app_at(2)
            .is_some_and(|app| rows_text(app).contains("C-answer"))
            && sup
                .app_at(0)
                .is_some_and(|app| rows_text(app).contains("A-answer"))
    });

    let events = log.snapshot();
    assert!(
        !events.iter().any(|event| event.id == "B"),
        "the cancelled middle job never reached a provider: {events:?}"
    );
    assert!(
        !rows_text(supervisor.app_at(1).expect("B")).contains("B-answer"),
        "the cancelled job produced no work"
    );
    let mut sequence: Vec<(&'static str, bool)> = Vec::new();
    for event in &events {
        if event.root == "workspace" {
            sequence.push((event.id, event.start));
        }
    }
    assert_eq!(
        sequence,
        vec![("A", true), ("A", false), ("C", true), ("C", false)],
        "same-root writers never overlap: {events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| !event.start || event.active_on_root == 1),
        "no root ever had two live writers: {events:?}"
    );
    let a_end = events
        .iter()
        .find(|event| event.id == "A" && !event.start)
        .expect("A end");
    let d_start = events
        .iter()
        .find(|event| event.id == "D" && event.start)
        .expect("D start");
    let d_end = events
        .iter()
        .find(|event| event.id == "D" && !event.start)
        .expect("D end");
    assert!(
        d_start.seq < d_end.seq && d_end.seq < a_end.seq,
        "the other root finished at {} ms while the workspace writer was held: {events:?}",
        d_end.at_ms
    );
}

/// Build a worker whose provider plays `turns` and then nothing, and an app
/// with a store, so the closing journal is written where a test can read it.
fn step_limit_worker(
    workspace: &std::path::Path,
    turns: Vec<Vec<StreamEvent>>,
) -> (WorkerHandle, String) {
    let script = Arc::new(Mutex::new(VecDeque::from(turns)));
    let ctx = ToolContext::new(workspace).expect("workspace");
    let build_script = Arc::clone(&script);
    let worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Auto, move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_script),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                max_steps: 1,
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let store =
        niki_session::SessionStore::open(workspace.join("sessions.db")).expect("session store");
    let app_session = {
        let mut app = app(workspace);
        app.attach_sessions(store);
        app.session_id().expect("a session was created").to_owned()
    };
    (worker, app_session)
}

#[test]
fn a_step_limited_turn_closes_incomplete_and_keeps_the_draft() {
    let workspace = tempfile::tempdir().expect("workspace");
    // One tool turn the model never follows with an answer, so the run stops
    // on the step limit.
    let (mut worker, _session) = step_limit_worker(
        workspace.path(),
        vec![tool_turn("c1", "list_dir", r#"{"path":"."}"#)],
    );
    let mut app = app(workspace.path());

    send(&mut app, &mut worker, "keep going");
    type_into(&mut app, "the draft that must survive");
    let mut saw_limit = false;
    loop {
        match worker.recv_timeout(Duration::from_secs(10)) {
            Some(WorkerEvent::Agent(event)) => {
                saw_limit |= matches!(event, AgentEvent::StepLimit { .. });
                app.apply(event);
            }
            Some(WorkerEvent::Finished(result)) => {
                let outcome = result.expect("a limited turn is not a failure").clone();
                assert_eq!(
                    outcome.stop,
                    StopReason::Other("step limit 1 reached".to_owned())
                );
                let next = app.finish(Ok(outcome));
                match worker.recv_timeout(Duration::from_secs(10)) {
                    Some(WorkerEvent::History(messages)) => app.keep_history(&messages),
                    other => panic!("expected the turn's history, got {other:?}"),
                }
                assert_eq!(
                    next, None,
                    "a queued draft must not start itself after a limit"
                );
                break;
            }
            Some(WorkerEvent::Context {
                report,
                usage,
                announce,
            }) => {
                if announce {
                    app.show_context(report, usage);
                } else {
                    app.set_context(report, usage);
                }
            }
            Some(WorkerEvent::Audit(audit)) => app.show_audit(audit),
            Some(WorkerEvent::Compacted { result, fallback }) => app.compacted(result, fallback),
            Some(WorkerEvent::History(_)) => {}
            Some(WorkerEvent::Recap(result)) => panic!("this turn asks no recap: {result:?}"),
            Some(WorkerEvent::Update(result)) => panic!("this turn asks no update: {result:?}"),
            Some(WorkerEvent::Preview(result)) => panic!("this turn asks no preview: {result:?}"),
            Some(WorkerEvent::Screenshot(result)) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            Some(WorkerEvent::Approval { .. }) => panic!("this worker installs no approver"),
            Some(WorkerEvent::Question { .. }) => panic!("this worker installs no asker"),
            None => panic!("the worker went quiet before the turn finished"),
        }
    }
    assert!(saw_limit, "the run announced its step limit");

    assert_eq!(
        app.status.turn,
        TurnState::Incomplete,
        "the screen must not call a limited turn done"
    );
    let rows = app.transcript.rows();
    let summary = &rows[rows.len() - 1];
    assert_eq!(summary.kind, RowKind::Summary);
    assert!(
        summary.text.starts_with("incomplete"),
        "the closing line names the limit: {}",
        summary.text
    );
    assert_eq!(
        app.composer.text(),
        "the draft that must survive",
        "the draft stays for the person to send"
    );
}

#[test]
fn a_step_limited_turn_journals_its_limit_not_end_turn() {
    let workspace = tempfile::tempdir().expect("workspace");
    let (mut worker, session) = step_limit_worker(
        workspace.path(),
        vec![tool_turn("c1", "list_dir", r#"{"path":"."}"#)],
    );
    let mut app = app(workspace.path());
    {
        let store = niki_session::SessionStore::open(workspace.path().join("sessions.db"))
            .expect("session store");
        app.attach_sessions_for(store, Some(&session));
    }

    send(&mut app, &mut worker, "keep going");
    loop {
        match worker.recv_timeout(Duration::from_secs(10)) {
            Some(WorkerEvent::Agent(event)) => app.apply(event),
            Some(WorkerEvent::Finished(result)) => {
                let outcome = result.expect("a limited turn is not a failure").clone();
                let _ = app.finish(Ok(outcome));
                match worker.recv_timeout(Duration::from_secs(10)) {
                    Some(WorkerEvent::History(messages)) => app.keep_history(&messages),
                    other => panic!("expected the turn's history, got {other:?}"),
                }
                break;
            }
            Some(WorkerEvent::Context {
                report,
                usage,
                announce,
            }) => {
                if announce {
                    app.show_context(report, usage);
                } else {
                    app.set_context(report, usage);
                }
            }
            Some(WorkerEvent::Audit(audit)) => app.show_audit(audit),
            Some(WorkerEvent::Compacted { result, fallback }) => app.compacted(result, fallback),
            Some(WorkerEvent::History(_)) => {}
            Some(WorkerEvent::Recap(result)) => panic!("this turn asks no recap: {result:?}"),
            Some(WorkerEvent::Update(result)) => panic!("this turn asks no update: {result:?}"),
            Some(WorkerEvent::Preview(result)) => panic!("this turn asks no preview: {result:?}"),
            Some(WorkerEvent::Screenshot(result)) => {
                panic!("this turn asks no screenshot: {result:?}")
            }
            Some(WorkerEvent::Approval { .. }) => panic!("this worker installs no approver"),
            Some(WorkerEvent::Question { .. }) => panic!("this worker installs no asker"),
            None => panic!("the worker went quiet before the turn finished"),
        }
    }

    let store = niki_session::SessionStore::open(workspace.path().join("sessions.db"))
        .expect("session store");
    let events = store
        .events(&niki_session::SessionId::from_text(&session))
        .expect("journal events");
    let end = events
        .iter()
        .find(|event| event.kind == "turn_end")
        .expect("a turn_end row");
    let payload: serde_json::Value = serde_json::from_str(&end.payload).expect("journal payload");
    assert_eq!(
        payload["reason"], "step_limit",
        "the journal records the limit, not end_turn: {payload}"
    );
}

#[test]
fn a_submit_to_a_stopped_worker_is_reported_not_silently_dropped() {
    let workspace = tempfile::tempdir().expect("workspace");
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::new(Mutex::new(VecDeque::from(vec![text_turn("never seen")]))),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut supervisor = SessionSupervisor::new(app(workspace.path()), worker, None, 4);

    // Stop the worker thread the way a crash would; the supervisor has not
    // been told through any event.
    supervisor.active_worker().shutdown();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while supervisor.active_worker().alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "the worker must report itself stopped"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // A prompt sent to the dead worker must be refused, and the refusal must
    // reach the transcript, not vanish into a queue nobody drains.
    assert!(
        !supervisor.submit_active("hello after death".to_owned()),
        "a submit to a stopped worker must not claim success"
    );
    supervisor.drain();
    let rows = rows_text(supervisor.app_at(0).expect("main"));
    assert!(
        rows.contains("the worker stopped; this prompt was not sent: hello after death"),
        "the lost prompt must be reported, saw: {rows}"
    );
}

#[test]
fn a_worker_that_dies_mid_turn_frees_the_session() {
    let workspace = tempfile::tempdir().expect("workspace");
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let worker = WorkerHandle::spawn("mock:dead", move |_parts| {
        panic!("the worker dies");
    });
    let mut supervisor = SessionSupervisor::new(app(workspace.path()), worker, None, 4);

    assert!(
        supervisor.submit_active("start a turn".to_owned()),
        "the worker is alive until the build panics"
    );

    // Wait for the worker thread to die inside its build, then let one drain
    // notice the death: it must free the session and close the turn as
    // failed, so the session can accept work again.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while supervisor.active_worker().alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "the worker must report itself stopped"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    supervisor.drain();
    let rows = rows_text(supervisor.app_at(0).expect("main"));
    assert!(
        rows.contains("the worker stopped; its turn is unfinished"),
        "the mid-turn death must reach the transcript, saw: {rows}"
    );
    assert_eq!(
        supervisor.app_at(0).expect("main").status.turn,
        TurnState::Failed,
        "an interrupted turn is a failure, not an idle end"
    );

    // The freed session admits a new turn from a live worker.
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("recovered")])));
    let revive_ctx = ctx.clone();
    let revived = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&turns),
            }),
            revive_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    supervisor.replace_worker(0, revived);
    assert!(supervisor.submit_active("try again".to_owned()));
    drain_until(&mut supervisor, "the revived worker's answer", |sup| {
        sup.app_at(0)
            .is_some_and(|app| rows_text(app).contains("recovered"))
    });
}

#[test]
fn a_seeded_switch_restores_the_session_the_way_a_reload_does() {
    let workspace = tempfile::tempdir().expect("workspace");
    let store_path = workspace.path().join("sessions.db");
    // Save one session with a finished turn and one tool call whose tool_end
    // never lands: the reopen must warn about it.
    let id = {
        let mut earlier = app(workspace.path());
        earlier.attach_sessions(niki_session::SessionStore::open(&store_path).expect("store"));
        let session = earlier.session_id().expect("a session row").to_owned();
        type_into(&mut earlier, "remember this");
        let _ = earlier.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        earlier.apply(AgentEvent::Text("an answer worth keeping".to_owned()));
        let outcome = niki_agent::RunOutcome {
            text: "an answer worth keeping".to_owned(),
            steps: 1,
            tool_calls: 0,
            stop: StopReason::EndTurn,
            usage: Usage {
                input_tokens: 12,
                output_tokens: 5,
            },
        };
        let _ = earlier.finish(Ok(outcome));
        // A tool call whose tool_end never lands, on the newest journaled
        // turn — what a crash mid-call leaves behind.
        {
            let store =
                niki_session::SessionStore::open(&store_path).expect("store for the journal");
            store
                .append_event(
                    &niki_session::SessionId::from_text(&session),
                    2,
                    "tool_start",
                    Some("2.1"),
                    Some("shell"),
                    "{}",
                )
                .expect("a tool call that never ends");
        }
        session
    };

    // The supervisor's main view has no store of its own beyond the factory's;
    // the seeded switch must read the same saved rows and view.
    let side_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("side answer")])));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let main_ctx = ctx.clone();
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::new(Mutex::new(VecDeque::new())),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let factory = ScriptedFactory {
        ctx,
        turns: Arc::clone(&side_turns),
        store_path: store_path.clone(),
    };
    let mut main_app = app(workspace.path());
    main_app.attach_sessions(niki_session::SessionStore::open(&store_path).expect("store"));
    let mut supervisor = SessionSupervisor::new(main_app, main_worker, Some(Arc::new(factory)), 2);

    assert!(
        supervisor.switch_to(&id),
        "a saved session under the live cap seeds into a new live session"
    );
    assert_eq!(supervisor.active_index(), 1, "the switch moved the view");
    let seeded = supervisor.active_app();
    assert_eq!(
        seeded.session_id(),
        Some(id.as_str()),
        "the seeded view adopts the session"
    );
    let rows = rows_text(seeded);
    assert!(
        rows.contains("an answer worth keeping"),
        "the stored rows replay into the seeded view: {rows}"
    );
    assert!(
        rows.contains("the previous turn stopped during shell"),
        "the seeded view warns about the unfinished call exactly as a reload does: {rows}"
    );
    assert_eq!(
        seeded.status.turn,
        TurnState::Idle,
        "a seeded view is not mid-turn"
    );
}

#[test]
fn a_snapshot_side_view_warns_about_what_the_rebuild_lost() {
    let workspace = tempfile::tempdir().expect("workspace");
    let store_path = workspace.path().join("sessions.db");
    let id = {
        let mut earlier = app(workspace.path());
        earlier.attach_sessions(niki_session::SessionStore::open(&store_path).expect("store"));
        let session = earlier.session_id().expect("a session row").to_owned();
        type_into(&mut earlier, "parent prompt");
        let _ = earlier.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        earlier.apply(AgentEvent::Text("parent answer".to_owned()));
        let outcome = niki_agent::RunOutcome {
            text: "parent answer".to_owned(),
            steps: 1,
            tool_calls: 0,
            stop: StopReason::EndTurn,
            usage: Usage {
                input_tokens: 7,
                output_tokens: 3,
            },
        };
        let _ = earlier.finish(Ok(outcome));
        // A tool call whose tool_end never lands, on the newest journaled
        // turn — what a crash mid-call leaves behind.
        {
            let store =
                niki_session::SessionStore::open(&store_path).expect("store for the journal");
            store
                .append_event(
                    &niki_session::SessionId::from_text(&session),
                    2,
                    "tool_start",
                    Some("2.1"),
                    Some("shell"),
                    "{}",
                )
                .expect("a tool call that never ends");
        }
        session
    };

    let parent_turns = Arc::new(Mutex::new(VecDeque::from(vec![text_turn("parent run")])));
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let main_ctx = ctx.clone();
    let main_worker = WorkerHandle::spawn("mock:mock-model", move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&parent_turns),
            }),
            main_ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let factory = ScriptedFactory {
        ctx,
        turns: Arc::new(Mutex::new(VecDeque::from(vec![text_turn(
            "snapshot answer",
        )]))),
        store_path: store_path.clone(),
    };
    let mut main_app = app(workspace.path());
    main_app.attach_sessions(niki_session::SessionStore::open(&store_path).expect("store"));
    let mut supervisor = SessionSupervisor::new(main_app, main_worker, Some(Arc::new(factory)), 2);

    // A snapshot needs a saved parent: the seeded side view carries the
    // parent's rows and the same unfinished-call warning a reload shows.
    let seed = supervisor.active_app().session_seed(&id).expect("seed");
    assert!(
        supervisor.open_side(
            seed.1.clone(),
            seed.0.clone(),
            seed.3,
            None,
            &format!("snapshot of {id}"),
        ),
        "the supervisor seeds a snapshot side view"
    );
    assert_eq!(supervisor.active_index(), 1);
    let rows = rows_text(supervisor.active_app());
    assert!(
        rows.contains("parent answer"),
        "the snapshot replays the parent's rows: {rows}"
    );
    assert!(
        rows.contains("the previous turn stopped during shell"),
        "the snapshot warns about the unfinished call as a reload does: {rows}"
    );
    assert!(
        !rows.contains("an answer worth keeping"),
        "an unrelated session's rows stay out"
    );
    let _ = id;
}

#[test]
fn narrowing_write_access_reaches_a_live_worker_agent_before_the_next_turn() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"path":"one.txt","content":"first"}"#,
        ),
        text_turn("first done"),
        tool_turn(
            "call-2",
            "write_file",
            r#"{"path":"two.txt","content":"second"}"#,
        ),
        text_turn("second done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let mut worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Auto, move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app_in(workspace.path(), Mode::Auto);

    send(&mut app, &mut worker, "write one");
    pump(&mut app, &mut worker);
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("one.txt")).expect("first write"),
        "first"
    );

    assert!(worker.set_writes(WriteAccess::Deny));
    send(&mut app, &mut worker, "write two");
    pump(&mut app, &mut worker);
    assert!(
        !workspace.path().join("two.txt").exists(),
        "the narrowed write access must reach the already-built agent"
    );
    assert!(
        rows_text(&app).contains("read-only"),
        "the refusal is visible: {}",
        rows_text(&app)
    );
}

#[test]
fn write_access_set_before_the_first_build_applies_to_the_built_agent() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"path":"blocked.txt","content":"nope"}"#,
        ),
        text_turn("done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let mut worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Auto, move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    assert!(worker.set_writes(WriteAccess::Deny));
    let mut app = app_in(workspace.path(), Mode::Auto);
    send(&mut app, &mut worker, "write");
    pump(&mut app, &mut worker);
    assert!(!workspace.path().join("blocked.txt").exists());
}

#[cfg(unix)]
#[test]
fn a_signal_shutdown_cancels_a_running_tool_and_ends_its_process_group() {
    let workspace = tempfile::tempdir().expect("workspace");
    let turns = Arc::new(Mutex::new(VecDeque::from(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"sleep 30 & echo $! > child.pid; wait"}"#,
        ),
        text_turn("done"),
    ])));
    let build_turns = Arc::clone(&turns);
    let ctx = ToolContext::new(workspace.path()).expect("workspace");
    let mut worker = WorkerHandle::spawn_with("mock:mock-model", Mode::Yolo, move |parts| {
        Ok(Agent::new(
            Box::new(Scripted {
                turns: Arc::clone(&build_turns),
            }),
            ctx.clone(),
            AgentConfig {
                model: "mock-model".to_owned(),
                ..AgentConfig::default()
            },
        )
        .with_policy(parts.mode, AllowList::parse(""))
        .with_cancel(parts.cancel))
    });
    let mut app = app_in(workspace.path(), Mode::Yolo);
    send(&mut app, &mut worker, "run the long tool");
    let mut supervisor = SessionSupervisor::new(app, worker, None, 1);

    let pid_file = workspace.path().join("child.pid");
    let pid = {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the tool never started its child"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let alive = |pid: u32| {
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .is_ok_and(|status| status.success())
    };
    assert!(alive(pid), "the tool's child is running");

    supervisor.shutdown_for_signal(Duration::from_secs(2));

    assert!(!supervisor.active_worker().is_running());
    let gone = {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if !alive(pid) {
                break true;
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert!(gone, "the signal shutdown left the tool's child running");
}
