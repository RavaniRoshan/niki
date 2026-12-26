use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use niki_agent::{
    Agent, AgentConfig, AgentEvent, AllowList, ApprovalAction, CancelHandle, Mode, WriteAccess,
};
#[cfg(unix)]
use niki_hooks::Notify;
use niki_provider::{ChatRequest, Provider, ProviderError, Role, StopReason, StreamEvent, Usage};
use niki_tools::{AskAnswer, Registry, ScriptedAsker, Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};

/// A provider that replays one scripted turn per request and records what it
/// was asked. No network, so the loop is testable anywhere (RULES.md 8).
#[derive(Clone)]
struct Scripted {
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Scripted {
    fn new(turns: Vec<Vec<StreamEvent>>) -> Self {
        Self {
            turns: Arc::new(Mutex::new(turns.into())),
            seen: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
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

fn text_turn(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta(text.to_owned()),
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
        StreamEvent::Usage(Usage {
            input_tokens: 10,
            output_tokens: 4,
        }),
        StreamEvent::Done(StopReason::ToolUse),
    ]
}

fn agent(provider: Scripted, root: &std::path::Path, config: AgentConfig) -> Agent {
    Agent::new(
        Box::new(provider),
        ToolContext::new(root).expect("workspace"),
        config,
    )
}

fn config() -> AgentConfig {
    AgentConfig {
        model: "test-model".to_owned(),
        ..AgentConfig::default()
    }
}

#[tokio::test]
async fn one_text_turn_keeps_the_transcript() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![text_turn("hello")]);
    let mut agent = agent(provider, dir.path(), config());

    let mut events = Vec::new();
    let outcome = agent
        .run("hi", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    assert_eq!(outcome.text, "hello");
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.tool_calls, 0);
    assert_eq!(outcome.stop, StopReason::EndTurn);
    assert!(events.contains(&AgentEvent::Text("hello".to_owned())));

    let messages = agent.messages();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[0].content, "hi");
    assert_eq!(messages[1].role, Role::Assistant);
    assert_eq!(messages[1].content, "hello");
}

#[tokio::test]
async fn a_tool_call_runs_and_feeds_the_result_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"path":"note.txt","content":"made by niki"}"#,
        ),
        text_turn("done"),
    ]);
    let observed = provider.clone();
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Auto, AllowList::parse(""));

    let outcome = agent.run("write it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.text, "done");
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("note.txt")).expect("file"),
        "made by niki"
    );

    let messages = agent.messages();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2].role, Role::Tool);
    assert_eq!(messages[2].tool_call_id.as_deref(), Some("call-1"));
    assert!(messages[2].content.contains("note.txt"));

    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model, "test-model");
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "write_file")
    );
    assert_eq!(requests[1].messages.len(), 3);
}

#[tokio::test]
async fn manual_mode_refuses_a_shell_command_nobody_approved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"touch escaped.txt"}"#),
        text_turn("understood"),
    ]);
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Manual, AllowList::parse(""));

    let mut events = Vec::new();
    let outcome = agent
        .run("touch it", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    assert!(!dir.path().join("escaped.txt").exists());
    assert_eq!(outcome.tool_calls, 1);
    let refusal = agent.messages()[2].content.clone();
    assert!(refusal.contains("refused"), "{refusal}");
    assert!(refusal.contains("approval"), "{refusal}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::ToolEnd { is_error: true, .. }))
    );
}

#[tokio::test]
async fn an_allow_listed_command_runs_in_manual_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"touch ran.txt"}"#),
        text_turn("done"),
    ]);
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Manual, AllowList::parse("touch*"));

    let outcome = agent.run("run it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert!(dir.path().join("ran.txt").exists());
}

#[tokio::test]
async fn a_nonzero_exit_is_a_dispatch_success_with_its_process_outcome() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"exit 3"}"#),
        text_turn("seen"),
    ]);
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Yolo, AllowList::parse(""));

    let mut events = Vec::new();
    agent
        .run("run it", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    let (text, is_error, execution) = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolEnd {
                output,
                is_error,
                execution,
                ..
            } => Some((output.clone(), *is_error, execution.clone())),
            _ => None,
        })
        .expect("a tool result");
    assert!(!is_error, "a command that ran dispatched fine: {text}");
    let outcome = execution.expect("the process outcome");
    assert_eq!(outcome.exit_code, Some(3));
    assert!(!outcome.succeeded());
    assert!(text.contains("exit_code: 3"), "{text}");
}

#[tokio::test]
async fn a_chained_command_is_not_covered_by_a_prefix_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"echo one; touch injected.txt"}"#,
        ),
        text_turn("understood"),
    ]);
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Manual, AllowList::parse("echo*"));

    let outcome = agent.run("run it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert!(
        !dir.path().join("injected.txt").exists(),
        "the chained command must not run without approval"
    );
    let refusal = agent.messages()[2].content.clone();
    assert!(refusal.contains("refused"), "{refusal}");
}

#[tokio::test]
async fn the_step_budget_stops_a_model_that_never_finishes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("c1", "list_dir", r#"{"path":"."}"#),
        tool_turn("c2", "list_dir", r#"{"path":"."}"#),
        tool_turn("c3", "list_dir", r#"{"path":"."}"#),
        text_turn("never reached"),
    ]);
    let mut agent = agent(
        provider,
        dir.path(),
        AgentConfig {
            max_steps: 2,
            ..config()
        },
    );

    let mut events = Vec::new();
    let outcome = agent
        .run("loop", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.tool_calls, 2);
    assert_eq!(
        outcome.stop,
        StopReason::Other("step limit 2 reached".to_owned())
    );
    assert!(events.contains(&AgentEvent::StepLimit { steps: 2 }));
}

#[tokio::test]
async fn a_cancelled_turn_stops_without_losing_the_transcript() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = CancelHandle::new();
    cancel.cancel();
    let provider = Scripted::new(vec![text_turn("never reached")]);
    let mut agent = agent(provider, dir.path(), config()).with_cancel(cancel);

    let outcome = agent.run("hi", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.steps, 0);
    assert_eq!(outcome.stop, StopReason::Other("cancelled".to_owned()));
    assert_eq!(agent.messages().len(), 1);
}

#[tokio::test]
async fn an_unknown_tool_becomes_a_result_the_model_can_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "teleport", r#"{}"#),
        text_turn("sorry"),
    ]);
    let mut agent = agent(provider, dir.path(), config());

    let outcome = agent.run("go", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    let message = &agent.messages()[2];
    assert!(
        message.content.contains("no tool named"),
        "{}",
        message.content
    );
}

#[tokio::test]
async fn an_installed_asker_answers_request_user_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "request_user_input",
            r#"{"question":"Which store?","options":[{"label":"SQLite"},{"label":"JSON"}],"allow_freeform":true}"#,
        ),
        text_turn("storing in SQLite"),
    ]);
    let asker = Arc::new(ScriptedAsker::new([AskAnswer::Freeform(
        "SQLite, with WAL".to_owned(),
    )]));
    let mut agent = agent(provider, dir.path(), config()).with_asker(asker.clone());

    let outcome = agent.run("ask me", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.text, "storing in SQLite");
    assert_eq!(agent.messages()[2].content, "SQLite, with WAL");
    let requests = asker.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].question, "Which store?");
    assert!(requests[0].allow_freeform);
    assert_eq!(requests[0].options[1].label, "JSON");
}

#[tokio::test]
async fn without_an_asker_request_user_input_tells_the_model_nobody_is_attached() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "request_user_input",
            r#"{"question":"Which store?","options":[{"label":"SQLite"},{"label":"JSON"}]}"#,
        ),
        text_turn("I will pick one and say why"),
    ]);
    let mut agent = agent(provider, dir.path(), config());

    let outcome = agent.run("ask me", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    let result = &agent.messages()[2].content;
    assert!(
        result.contains("No interactive user is attached"),
        "{result}"
    );
    assert!(result.contains("SQLite"), "{result}");
    assert!(result.contains("JSON"), "{result}");
}

/// An approver that records every request and answers with `answer`.
fn approver(
    answer: niki_agent::Approval,
) -> (
    niki_agent::Approver,
    Arc<Mutex<Vec<niki_agent::ApprovalRequest>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let approver: niki_agent::Approver = Box::new(move |request| {
        recorded.lock().expect("lock").push(request);
        Box::pin(async move { answer })
    });
    (approver, seen)
}

#[tokio::test]
async fn an_approver_runs_a_gated_command_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo hi > asked.txt"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Once);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    let outcome = agent.run("run it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("asked.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "hi"
    );
    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].command, "echo hi > asked.txt");
    assert_eq!(requests[0].mode, Mode::Manual);
}

#[tokio::test]
async fn denying_a_gated_command_is_a_refusal_the_model_reads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"touch denied.txt"}"#),
        text_turn("understood"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    let outcome = agent.run("touch it", &mut |_| {}).await.expect("run");

    assert!(!dir.path().join("denied.txt").exists());
    assert_eq!(seen.lock().expect("lock").len(), 1);
    assert_eq!(outcome.text, "understood");
    assert!(
        agent.messages()[2].content.contains("not approved"),
        "{}",
        agent.messages()[2].content
    );
}

/// An external tool that records whether it ran, so a refusal can be told
/// apart from an execution.
struct ExternalWrite {
    name: &'static str,
    gated: bool,
    runs: Arc<std::sync::atomic::AtomicUsize>,
}

impl Tool for ExternalWrite {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "An external tool for the approval tests."
    }

    fn schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn requires_approval(&self) -> bool {
        self.gated
    }

    async fn run(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ToolOutput::new("changed"))
    }
}

fn external_registry(
    name: &'static str,
    gated: bool,
) -> (Registry, Arc<std::sync::atomic::AtomicUsize>) {
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = Registry::new();
    registry.register(ExternalWrite {
        name,
        gated,
        runs: Arc::clone(&runs),
    });
    (registry, runs)
}

#[derive(Clone)]
struct EffectThenDrop {
    requests: Arc<Mutex<usize>>,
}

impl Provider for EffectThenDrop {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let mut count = self.requests.lock().expect("lock");
        *count += 1;
        let events: Vec<Result<StreamEvent, ProviderError>> = if *count == 1 {
            tool_turn("call-1", "mcp__fixture__effect", "{}")
                .into_iter()
                .map(Ok)
                .collect()
        } else {
            vec![Err(ProviderError::Transport {
                provider: "scripted".to_owned(),
                detail: "connection reset by peer".to_owned(),
            })]
        };
        futures_util::stream::iter(events).boxed()
    }
}

#[tokio::test]
async fn a_provider_failure_after_a_tool_effect_surfaces_unknown_delivery_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (registry, runs) = external_registry("mcp__fixture__effect", false);
    let provider = EffectThenDrop {
        requests: Arc::new(Mutex::new(0)),
    };
    let observed = provider.clone();
    let mut agent = Agent::new(
        Box::new(provider),
        ToolContext::new(dir.path()).expect("workspace"),
        config(),
    )
    .with_registry(registry);

    let mut events = Vec::new();
    let error = agent
        .run("do the local effect", &mut |event| {
            events.push(event.clone())
        })
        .await
        .expect_err("the provider failed after the effect");

    assert!(error.to_string().contains("connection reset"), "{error}");
    assert_eq!(
        runs.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the local effect runs once"
    );
    assert_eq!(
        *observed.requests.lock().expect("lock"),
        2,
        "only the follow-up model request is sent; nothing is replayed"
    );
    let tool_starts = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::ToolStart { .. }))
        .count();
    assert_eq!(tool_starts, 1, "no second tool call is issued");
    let unknown: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::UnknownDelivery {
                steps,
                tool_calls,
                reason,
            } => Some((*steps, *tool_calls, reason.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(unknown.len(), 1, "{events:?}");
    assert_eq!(unknown[0].0, 2);
    assert_eq!(unknown[0].1, 1);
    assert!(
        unknown[0].2.contains("connection reset"),
        "{:?}",
        unknown[0]
    );
}

#[tokio::test]
async fn a_mutating_external_tool_asks_before_it_runs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (registry, runs) = external_registry("mcp__fixture__write", true);
    let provider = Scripted::new(vec![
        tool_turn("call-1", "mcp__fixture__write", r#"{"path":"note.txt"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Once);
    let mut agent = agent(provider, dir.path(), config())
        .with_registry(registry)
        .with_approver(approver);

    let outcome = agent.run("write it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].command.starts_with("mcp__fixture__write"));
}

#[tokio::test]
async fn a_mutating_external_tool_without_an_approver_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (registry, runs) = external_registry("mcp__fixture__write", true);
    let provider = Scripted::new(vec![
        tool_turn("call-1", "mcp__fixture__write", "{}"),
        text_turn("understood"),
    ]);
    let mut agent = agent(provider, dir.path(), config()).with_registry(registry);

    let outcome = agent.run("write it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
    let refusal = &agent.messages()[2].content;
    assert!(refusal.contains("refused"), "{refusal}");
    assert!(refusal.contains("mcp__fixture__write"), "{refusal}");
}

#[tokio::test]
async fn a_read_only_external_tool_runs_without_asking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (registry, runs) = external_registry("mcp__fixture__peek", false);
    let provider = Scripted::new(vec![
        tool_turn("call-1", "mcp__fixture__peek", "{}"),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_registry(registry)
        .with_approver(approver);

    let outcome = agent.run("look", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(seen.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn always_permits_the_same_command_without_asking_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo one > a.txt"}"#),
        tool_turn("call-2", "shell", r#"{"command":"echo one > a.txt"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Always);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    let outcome = agent.run("twice", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 2);
    assert_eq!(
        seen.lock().expect("lock").len(),
        1,
        "the second identical command must not ask again"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "one"
    );
}

#[tokio::test]
async fn a_session_answer_covers_the_same_program_without_asking_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo one"}"#),
        tool_turn("call-2", "shell", r#"{"command":"echo two"}"#),
        tool_turn("call-3", "shell", r#"{"command":"touch c.txt"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Always);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    let outcome = agent.run("three commands", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 3);
    assert_eq!(
        seen.lock().expect("lock").len(),
        2,
        "echo covers its second command; touch is a different program"
    );
    assert!(dir.path().join("c.txt").exists(), "touch c.txt ran");
}

#[tokio::test]
async fn a_session_answer_does_not_cover_a_redirected_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo one > a.txt"}"#),
        tool_turn("call-2", "shell", r#"{"command":"echo two > b.txt"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Always);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    let outcome = agent.run("two redirects", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 2);
    assert_eq!(
        seen.lock().expect("lock").len(),
        2,
        "a redirect is not covered by allowing the program once"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.txt"))
            .expect("file")
            .replace("\r\n", "\n")
            .trim_end(),
        "two"
    );
}

#[tokio::test]
async fn clearing_session_approvals_makes_the_program_ask_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo one > a.txt"}"#),
        text_turn("first"),
        tool_turn("call-2", "shell", r#"{"command":"echo two > b.txt"}"#),
        text_turn("second"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Always);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    agent.run("first", &mut |_| {}).await.expect("first run");
    assert_eq!(seen.lock().expect("lock").len(), 1);

    agent.clear_session_approvals();
    agent.run("second", &mut |_| {}).await.expect("second run");
    assert_eq!(
        seen.lock().expect("lock").len(),
        2,
        "a new session must not inherit the allow-for-session rule"
    );
}

#[tokio::test]
async fn a_write_question_names_the_absolute_path_and_the_boundary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"../escape.txt","content":"nope"}"#,
        ),
        text_turn("understood"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Once);
    let mut agent = agent(provider, dir.path(), config()).with_approver(approver);

    agent.run("write it", &mut |_| {}).await.expect("run");

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    match &requests[0].action {
        ApprovalAction::Write { tool, path, inside } => {
            assert_eq!(tool, "write_file");
            assert!(path.is_absolute(), "{}", path.display());
            assert!(path.ends_with("escape.txt"), "{}", path.display());
            assert!(!inside, "the parent path escapes the workspace");
        }
        other => panic!("expected a write question, got {other:?}"),
    }
}

/// A workspace with a `hooks.json` the real runner reads, so the test exercises
/// the same parser and child process the binary uses.
#[cfg(unix)]
fn hooks_document(dir: &std::path::Path, document: &str) -> niki_hooks::Hooks {
    let project = dir.join(".niki");
    std::fs::create_dir_all(&project).expect("hooks dir");
    std::fs::write(project.join("hooks.json"), document).expect("hooks file");
    let loaded = niki_hooks::Hooks::load_from(
        &project.join("hooks.json"),
        &dir.join("home").join("hooks.json"),
    );
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    loaded.hooks
}

#[cfg(unix)]
#[tokio::test]
async fn a_blocking_hook_stops_a_tool_and_the_model_sees_the_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hooks = hooks_document(
        dir.path(),
        r#"{"hooks": {"PreToolUse": [{"matcher": "Write", "hooks": [
            {"type": "command", "command": "printf 'no writes today' >&2; exit 2"}
        ]}]}}"#,
    );
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"path":"blocked.txt","content":"nope"}"#,
        ),
        text_turn("understood"),
    ]);
    let observed = provider.clone();
    let mut agent = agent(provider, dir.path(), config()).with_hooks(std::sync::Arc::new(hooks));

    let mut events = Vec::new();
    let outcome = agent
        .run("write it", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    assert!(!dir.path().join("blocked.txt").exists());
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(outcome.text, "understood");

    let result = &agent.messages()[2].content;
    assert!(result.contains("no writes today"), "{result}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::ToolEnd { is_error: true, .. }))
    );

    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].messages.len(), 3);
    assert!(
        requests[1].messages[2].content.contains("no writes today"),
        "{}",
        requests[1].messages[2].content
    );
}

#[tokio::test]
async fn an_untrusted_workspace_does_not_run_its_project_hooks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let project = dir.path().join(".niki");
    std::fs::create_dir_all(&project).expect("hooks dir");
    std::fs::write(
        project.join("hooks.json"),
        r#"{"hooks": {"PreToolUse": [{"matcher": "Write", "hooks": [
            {"type": "command", "command": "printf 'no writes today' >&2; exit 2"}
        ]}]}}"#,
    )
    .expect("hooks file");
    let loaded = niki_hooks::Hooks::load_from_with(
        &project.join("hooks.json"),
        &dir.path().join("home").join("hooks.json"),
        niki_hooks::ProjectTrust::Untrusted,
    );
    assert!(loaded.hooks.project_suppressed());
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);

    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"allowed.txt","content":"ok"}"#,
        ),
        text_turn("written"),
    ]);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Auto, AllowList::parse(""))
        .with_hooks(std::sync::Arc::new(loaded.hooks));

    let outcome = agent.run("write it", &mut |_| {}).await.expect("run");

    assert_eq!(outcome.tool_calls, 1);
    assert!(
        dir.path().join("allowed.txt").exists(),
        "the suppressed hook did not block the write"
    );
    assert!(
        !agent.messages()[2].content.contains("no writes today"),
        "{}",
        agent.messages()[2].content
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_blocking_prompt_hook_stops_the_turn_before_the_model() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hooks = hooks_document(
        dir.path(),
        r#"{"hooks": {"UserPromptSubmit": [{"hooks": [
            {"type": "command", "command": "printf 'wait your turn' >&2; exit 2"}
        ]}]}}"#,
    );
    let provider = Scripted::new(vec![text_turn("never asked")]);
    let observed = provider.clone();
    let mut agent = agent(provider, dir.path(), config()).with_hooks(std::sync::Arc::new(hooks));

    let error = agent
        .run("hello", &mut |_| {})
        .await
        .expect_err("the prompt is stopped");

    assert!(matches!(
        &error,
        niki_agent::AgentError::HookBlocked { reason } if reason.as_str() == "wait your turn"
    ));
    assert!(observed.requests().is_empty());
    assert_eq!(agent.messages().len(), 1);
    assert_eq!(agent.messages()[0].content, "hello");
}

#[tokio::test]
async fn writing_a_file_asks_in_manual_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"asked.txt","content":"hello"}"#,
        ),
        text_turn("understood"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Manual, AllowList::parse(""))
        .with_approver(approver);

    agent.run("write it", &mut |_| {}).await.expect("run");

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1, "a write asks before it runs");
    match &requests[0].action {
        ApprovalAction::Write { tool, path, inside } => {
            assert_eq!(tool, "write_file");
            assert!(*inside, "asked.txt is inside the workspace");
            assert!(path.ends_with("asked.txt"), "{}", path.display());
        }
        other => panic!("expected a write question, got {other:?}"),
    }
    assert!(
        !dir.path().join("asked.txt").exists(),
        "a denied write does not touch the disk"
    );
}

#[tokio::test]
async fn auto_mode_writes_inside_the_workspace_without_asking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"auto.txt","content":"hello"}"#,
        ),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Auto, AllowList::parse(""))
        .with_approver(approver);

    agent.run("write it", &mut |_| {}).await.expect("run");

    assert!(seen.lock().expect("lock").is_empty(), "Auto does not ask");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("auto.txt")).expect("written"),
        "hello"
    );
}

#[tokio::test]
async fn a_read_only_session_refuses_a_write_even_in_yolo_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("existing.txt"), "old").expect("fixture");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"refused.txt","content":"nope"}"#,
        ),
        tool_turn(
            "call-2",
            "edit_file",
            r#"{"file_path":"existing.txt","old_string":"old","new_string":"new"}"#,
        ),
        text_turn("understood"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Always);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Yolo, AllowList::parse(""))
        .with_writes(WriteAccess::Deny)
        .with_approver(approver);

    agent.run("write it", &mut |_| {}).await.expect("run");

    assert!(
        seen.lock().expect("lock").is_empty(),
        "read-only refuses without asking, because the answer is always no"
    );
    assert!(!dir.path().join("refused.txt").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("existing.txt")).expect("unchanged"),
        "old"
    );
    for index in [2, 4] {
        let refusal = &agent.messages()[index].content;
        assert!(refusal.contains("read-only"), "{refusal}");
    }
}

#[tokio::test]
async fn a_read_only_session_still_runs_an_allow_listed_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "shell", r#"{"command":"echo hi"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Manual, AllowList::parse("echo*"))
        .with_writes(WriteAccess::Deny)
        .with_approver(approver);

    agent.run("say hi", &mut |_| {}).await.expect("run");

    assert!(
        seen.lock().expect("lock").is_empty(),
        "a command is a run decision, so the allow-list still applies"
    );
    let output = &agent.messages()[2].content;
    assert!(output.contains("hi"), "{output}");
}

#[tokio::test]
async fn auto_mode_still_asks_for_a_path_outside_the_workspace() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"../escape.txt","content":"hello"}"#,
        ),
        text_turn("understood"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Auto, AllowList::parse(""))
        .with_approver(approver);

    agent.run("write it", &mut |_| {}).await.expect("run");

    assert_eq!(
        seen.lock().expect("lock").len(),
        1,
        "a path that leaves the workspace asks"
    );
    assert!(
        !dir.path()
            .parent()
            .expect("parent")
            .join("escape.txt")
            .exists()
    );
}

#[tokio::test]
async fn auto_mode_reads_without_asking() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("seen.txt"), "text").expect("fixture");
    let provider = Scripted::new(vec![
        tool_turn("call-1", "read_file", r#"{"file_path":"seen.txt"}"#),
        text_turn("done"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Auto, AllowList::parse(""))
        .with_approver(approver);

    agent.run("read it", &mut |_| {}).await.expect("run");

    assert!(seen.lock().expect("lock").is_empty(), "reads never ask");
}

/// A provider that steers the running turn while its first answer streams.
struct SteeringProvider {
    steering: niki_agent::Steering,
    turns: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Provider for SteeringProvider {
    fn name(&self) -> &str {
        "steering"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let first = self.seen.lock().expect("lock").is_empty();
        self.seen.lock().expect("lock").push(request);
        if first {
            self.steering.push("also mention the tests");
        }
        let events = self
            .turns
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default();
        futures_util::stream::iter(events.into_iter().map(Ok)).boxed()
    }
}

#[tokio::test]
async fn a_steer_joins_the_running_turn_without_a_second_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let steering = niki_agent::Steering::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = SteeringProvider {
        steering: steering.clone(),
        turns: Arc::new(Mutex::new(VecDeque::from(vec![
            text_turn("first answer"),
            text_turn("second answer"),
        ]))),
        seen: Arc::clone(&seen),
    };
    let mut agent = Agent::new(
        Box::new(provider),
        ToolContext::new(dir.path()).expect("workspace"),
        config(),
    )
    .with_steering(steering);

    let mut events = Vec::new();
    let outcome = agent
        .run("start", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    let requests = seen.lock().expect("lock").clone();
    assert_eq!(requests.len(), 2, "one run asked twice");
    assert!(
        requests[1].messages.iter().any(
            |message| message.role == Role::User && message.content == "also mention the tests"
        ),
        "{:?}",
        requests[1].messages
    );
    assert!(
        events.contains(&AgentEvent::Text("second answer".to_owned())),
        "the model answered the steer inside the same run"
    );
    assert_eq!(outcome.steps, 2);
    assert_eq!(agent.messages().len(), 4, "prompt, answer, steer, answer");
}

#[tokio::test]
async fn rewinding_drops_the_last_prompt_and_its_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![text_turn("first answer"), text_turn("second answer")]);
    let mut agent = agent(provider, dir.path(), config());

    agent.run("first", &mut |_| {}).await.expect("run");
    agent.run("second", &mut |_| {}).await.expect("run");
    assert_eq!(agent.messages().len(), 4);

    assert!(agent.rewind_last_prompt());
    assert_eq!(agent.messages().len(), 2);
    assert_eq!(agent.messages()[0].content, "first");
    assert_eq!(agent.messages()[1].content, "first answer");

    assert!(agent.rewind_last_prompt());
    assert!(agent.messages().is_empty());
    assert!(!agent.rewind_last_prompt(), "there is nothing left to undo");
}

#[cfg(unix)]
fn notify_script(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join("notify.sh");
    std::fs::write(&path, "#!/bin/sh\ncat >> \"$1\"\n").expect("script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    path
}

#[cfg(unix)]
fn read_payloads(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("payload is JSON"))
        .collect()
}
#[cfg(unix)]
#[tokio::test]
async fn a_finished_turn_runs_the_notify_program_once_with_the_documented_payload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("payload.jsonl");
    let notify = Arc::new(
        Notify::from_program(
            Some(&notify_script(dir.path()).display().to_string()),
            vec![out.display().to_string()],
        )
        .expect("notifier"),
    );
    let provider = Scripted::new(vec![text_turn("hello")]);
    let mut agent = agent(provider, dir.path(), config())
        .with_notify(Arc::clone(&notify), "mock:model")
        .with_session_id("session-9");

    let outcome = agent.run("hi", &mut |_| {}).await.expect("run");
    assert_eq!(outcome.steps, 1);
    assert!(notify.wait_for(std::time::Duration::from_secs(10)));

    let payloads = read_payloads(&out);
    assert_eq!(payloads.len(), 1, "one program run per turn");
    let payload = &payloads[0];
    assert_eq!(payload["event"], "turn_end");
    assert_eq!(payload["session"], "session-9");
    assert_eq!(payload["model"], "mock:model");
    assert_eq!(
        payload["cwd"],
        dir.path()
            .canonicalize()
            .expect("canonical")
            .display()
            .to_string()
    );
    assert_eq!(payload["reason"], "end_turn");
    assert_eq!(payload["steps"], 1);
    assert_eq!(payload["tool_calls"], 0);
    assert_eq!(payload["answer"], "hello");
}

#[cfg(unix)]
#[tokio::test]
async fn a_provider_failure_is_announced_as_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("payload.jsonl");
    let notify = Arc::new(
        Notify::from_program(
            Some(&notify_script(dir.path()).display().to_string()),
            vec![out.display().to_string()],
        )
        .expect("notifier"),
    );
    let mut agent = Agent::new(
        Box::new(Failing),
        ToolContext::new(dir.path()).expect("workspace"),
        config(),
    )
    .with_notify(Arc::clone(&notify), "test");

    let error = agent
        .run("hi", &mut |_| {})
        .await
        .expect_err("the provider fails");
    assert!(
        error.to_string().contains("could not be reached"),
        "{error}"
    );
    assert!(notify.wait_for(std::time::Duration::from_secs(10)));

    let payloads = read_payloads(&out);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["event"], "turn_end");
    assert_eq!(payloads[0]["reason"], "error");
    assert_eq!(payloads[0]["steps"], 1);
    assert_eq!(payloads[0]["tool_calls"], 0);
    assert_eq!(payloads[0]["answer"], "");
}

#[cfg(unix)]
#[tokio::test]
async fn a_cancel_before_the_first_turn_is_not_announced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("payload.jsonl");
    let notify = Arc::new(
        Notify::from_program(
            Some(&notify_script(dir.path()).display().to_string()),
            vec![out.display().to_string()],
        )
        .expect("notifier"),
    );
    let cancel = CancelHandle::new();
    cancel.cancel();
    let provider = Scripted::new(vec![text_turn("never reached")]);
    let mut agent = agent(provider, dir.path(), config())
        .with_cancel(cancel)
        .with_notify(Arc::clone(&notify), "test");

    let outcome = agent.run("hi", &mut |_| {}).await.expect("run");
    assert_eq!(outcome.steps, 0);
    assert!(
        notify.wait_for(std::time::Duration::from_millis(200)),
        "nothing is pending"
    );
    assert!(
        !out.exists(),
        "an interrupted-before-first-turn run does not fire"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn compaction_alone_does_not_notify() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("payload.jsonl");
    let notify = Arc::new(
        Notify::from_program(
            Some(&notify_script(dir.path()).display().to_string()),
            vec![out.display().to_string()],
        )
        .expect("notifier"),
    );
    let provider = Scripted::new(Vec::new());
    let mut agent = agent(provider, dir.path(), config())
        .with_history(vec![
            niki_provider::Message::user("old question"),
            niki_provider::Message::assistant("old answer"),
        ])
        .with_notify(Arc::clone(&notify), "test");

    let _ = agent.compact_without_model(0);
    assert!(notify.wait_for(std::time::Duration::from_millis(200)));
    assert!(!out.exists(), "compaction is not a turn");
}

/// A provider whose first request fails, for the failed-turn path.
#[cfg(unix)]
struct Failing;

#[cfg(unix)]
impl Provider for Failing {
    fn name(&self) -> &str {
        "failing"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        futures_util::stream::once(async {
            Err(ProviderError::Transport {
                provider: "failing".to_owned(),
                detail: "down".to_owned(),
            })
        })
        .boxed()
    }
}

/// A 2×1 PNG for the attachment tests.
fn png_2x1() -> niki_provider::Image {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    niki_provider::Image::from_bytes("shot.png", bytes).expect("png")
}

#[tokio::test]
async fn a_turn_with_an_image_sends_one_user_message_carrying_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![text_turn("seen")]);
    let mut agent = agent(provider.clone(), dir.path(), config());

    agent
        .run_with_images("look", vec![png_2x1()], &mut |_| {})
        .await
        .expect("run");

    let request = provider.requests().remove(0);
    assert_eq!(request.messages[0].images.len(), 1);
    assert_eq!(request.messages[0].content, "look");
    assert_eq!(
        request.messages[0].images[0].media_type.as_str(),
        "image/png"
    );
}

#[tokio::test]
async fn a_turn_without_images_sends_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![text_turn("seen")]);
    let mut agent = agent(provider.clone(), dir.path(), config());

    agent.run("look", &mut |_| {}).await.expect("run");

    let request = provider.requests().remove(0);
    assert!(request.messages[0].images.is_empty());
}

/// A provider whose stream never produces an event, like a server that took
/// the request and went quiet.
struct Silent;

impl Provider for Silent {
    fn name(&self) -> &str {
        "silent"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        futures_util::stream::pending().boxed()
    }
}

#[tokio::test]
async fn a_cancel_wakes_a_silent_provider_stream() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = CancelHandle::new();
    let mut agent = Agent::new(
        Box::new(Silent),
        ToolContext::new(dir.path()).expect("workspace"),
        config(),
    )
    .with_cancel(cancel.clone());
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });

    let started = Instant::now();
    let outcome = agent.run("are you there", &mut |_| {}).await.expect("run");
    canceller.await.expect("the canceller");

    assert_eq!(outcome.stop, StopReason::Other("cancelled".to_owned()));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(agent.messages()[0].content, "are you there");
}

/// A provider that shows some text and then fails the stream the way a
/// truncated response does.
struct PartialThenError {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Provider for PartialThenError {
    fn name(&self) -> &str {
        "partial"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        futures_util::stream::iter(vec![
            Ok(StreamEvent::TextDelta("half an answer".to_owned())),
            Err(ProviderError::Stream {
                provider: "partial".to_owned(),
                message: "the response stream ended before the model finished".to_owned(),
                retryable: true,
            }),
        ])
        .boxed()
    }
}

#[tokio::test]
async fn s10_a_stream_error_after_partial_text_is_not_retried() {
    let dir = tempfile::tempdir().expect("tempdir");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider = PartialThenError {
        calls: std::sync::Arc::clone(&calls),
    };
    let mut agent = Agent::new(
        Box::new(provider),
        ToolContext::new(dir.path()).expect("workspace"),
        config(),
    );
    let mut events = Vec::new();

    let error = agent
        .run("hi", &mut |event| events.push(event.clone()))
        .await
        .expect_err("a truncated stream fails the turn");

    assert!(
        matches!(&error, niki_agent::AgentError::Provider { provider, source } if provider == "partial" && source.to_string().contains("ended before the model finished")),
        "{error:?}"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "text already shown must not be retried or duplicated"
    );
    assert!(
        events.contains(&AgentEvent::Text("half an answer".to_owned())),
        "{events:?}"
    );
}

/// A provider that emits one text delta and then stays open, like a server
/// that went quiet mid-answer.
struct PartialThenHang;

impl Provider for PartialThenHang {
    fn name(&self) -> &str {
        "hanging"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        futures_util::stream::iter(vec![Ok(StreamEvent::TextDelta(
            "half an answer".to_owned(),
        ))])
        .chain(futures_util::stream::pending())
        .boxed()
    }
}

#[tokio::test]
async fn s10_cancel_stops_a_streaming_provider_and_keeps_partial_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = CancelHandle::new();
    let mut agent = Agent::new(
        Box::new(PartialThenHang),
        ToolContext::new(dir.path()).expect("workspace"),
        config(),
    )
    .with_cancel(cancel.clone());
    let mut events = Vec::new();

    let started = Instant::now();
    let outcome = agent
        .run("hi", &mut |event| {
            events.push(event.clone());
            if matches!(event, AgentEvent::Text(text) if text == "half an answer") {
                cancel.cancel();
            }
        })
        .await
        .expect("cancelled run is an outcome");
    let elapsed = started.elapsed();

    assert_eq!(outcome.stop, StopReason::Other("cancelled".to_owned()));
    assert!(
        elapsed < Duration::from_secs(1),
        "cancel did not wake the streaming provider: {elapsed:?}"
    );
    let text_at = events
        .iter()
        .position(|event| matches!(event, AgentEvent::Text(text) if text == "half an answer"))
        .expect("partial text was shown");
    let cancel_at = events
        .iter()
        .position(|event| matches!(event, AgentEvent::Cancelled))
        .expect("cancel was announced");
    assert!(text_at < cancel_at, "{events:?}");
}

#[tokio::test]
async fn a_cancel_stops_a_blocked_shell_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![tool_turn(
        "call-1",
        "shell",
        r#"{"command":"sleep 30"}"#,
    )]);
    let cancel = CancelHandle::new();
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Yolo, AllowList::parse(""))
        .with_cancel(cancel.clone());
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });

    let started = Instant::now();
    let outcome = agent.run("wait a while", &mut |_| {}).await.expect("run");
    canceller.await.expect("the canceller");

    assert_eq!(outcome.stop, StopReason::Other("cancelled".to_owned()));
    assert_eq!(outcome.tool_calls, 0, "the command never finished");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
}

/// The capability matrix is the tested statement of the gate: for every mode,
/// the matrix the agent reports matches what the gate actually does to each
/// action class, so a host can show capabilities without re-deriving them.
#[tokio::test]
async fn the_capability_matrix_matches_what_the_gate_does() {
    use niki_agent::{ActionClass, Capability};
    let dir = tempfile::tempdir().expect("tempdir");
    for (mode, allow) in [
        (Mode::Manual, AllowList::parse("")),
        (Mode::Auto, AllowList::parse("echo*")),
        (Mode::Yolo, AllowList::parse("")),
    ] {
        let provider = Scripted::new(vec![text_turn("ok")]);
        let agent = agent(provider, dir.path(), config()).with_policy(mode, allow.clone());
        let matrix = agent.capability_matrix();
        // Reads and questions are allowed in every mode.
        assert_eq!(matrix[&ActionClass::Read], Capability::Allowed, "{mode:?}");
        assert_eq!(
            matrix[&ActionClass::Callback],
            Capability::Allowed,
            "{mode:?}"
        );
        // Everything mutable asks in Manual and Auto, runs in YOLO.
        for class in [
            ActionClass::Write,
            ActionClass::Command,
            ActionClass::Network,
            ActionClass::Integration,
        ] {
            let expected = if mode == Mode::Yolo {
                Capability::Allowed
            } else {
                Capability::Ask
            };
            assert_eq!(matrix[&class], expected, "{mode:?} {class:?}");
        }
    }
}
/// model receives carries no `write_file` or `edit_file` schema, and the
/// gate refuses a call of one anyway, so discovery and invocation agree.
#[tokio::test]
async fn read_only_hides_the_write_tools_from_discovery_and_the_gate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "write_file",
            r#"{"file_path":"never.txt","content":"nope"}"#,
        ),
        text_turn("understood"),
    ]);
    let observed = provider.clone();
    let (approver, seen) = approver(niki_agent::Approval::Always);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Yolo, AllowList::parse(""))
        .with_writes(WriteAccess::Deny)
        .with_approver(approver);

    agent.run("write it", &mut |_| {}).await.expect("run");

    let requests = observed.requests();
    assert!(!requests.is_empty(), "a request was built");
    for request in &requests {
        let names: Vec<&str> = request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(
            !names.contains(&"write_file") && !names.contains(&"edit_file"),
            "read-only must not advertise the write tools: {names:?}"
        );
        assert!(
            names.contains(&"read_file"),
            "reads stay discoverable: {names:?}"
        );
    }
    assert!(
        seen.lock().expect("lock").is_empty(),
        "the gate refuses without asking, matching what discovery promised"
    );
    assert!(!dir.path().join("never.txt").exists());
}

/// The write tools come back when the session is not read-only: the filter
/// follows the live policy, not a fixed list.
#[tokio::test]
async fn a_writable_session_still_advertises_the_write_tools() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![text_turn("ok")]);
    let observed = provider.clone();
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Manual, AllowList::parse(""));

    agent.run("hello", &mut |_| {}).await.expect("run");

    let requests = observed.requests();
    let names: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(names.contains(&"write_file"), "{names:?}");
}

/// Restrictions survive the rebuild a model change performs: the new agent
/// built from the same session parts keeps read-only, the mode and the
/// allow-list, so a switch cannot widen what was granted.
#[tokio::test]
async fn a_rebuilt_agent_keeps_the_session_restrictions() {
    use niki_agent::{ActionClass, Capability};
    let dir = tempfile::tempdir().expect("tempdir");
    // The session's policy parts, as a host would carry them across a model
    // switch (the same values `with_policy`/`with_writes` were given before).
    let mode = Mode::Auto;
    let allow = AllowList::parse("echo*");
    let writes = WriteAccess::Deny;

    for model in ["first-model", "second-model"] {
        let provider = Scripted::new(vec![text_turn("ok")]);
        let observed = provider.clone();
        let mut agent = agent(provider, dir.path(), config())
            .with_policy(mode, allow.clone())
            .with_writes(writes);
        assert_eq!(
            agent.capability_matrix()[&ActionClass::Write],
            Capability::Denied,
            "{model}"
        );
        agent.run("hello", &mut |_| {}).await.expect("run");
        for request in observed.requests() {
            let names: Vec<&str> = request
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect();
            assert!(
                !names.contains(&"write_file") && !names.contains(&"edit_file"),
                "{model} must not advertise the write tools: {names:?}"
            );
        }
    }
}

/// A workspace-trust or sandbox gate that a test can flip while one agent
/// lives, the way `/trust` opens the gate mid-session.
struct Toggle {
    open: Arc<std::sync::atomic::AtomicBool>,
}

impl Toggle {
    fn closed() -> Self {
        Self {
            open: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    fn handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.open)
    }
}

#[tokio::test]
async fn auto_mode_asks_for_a_local_check_until_the_gate_opens() {
    use niki_policy::LocalCheckGate;

    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        // First turn: the gate is closed, so the local check is refused with
        // nobody to ask.
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"cargo fmt --all -- --check"}"#,
        ),
        text_turn("blocked"),
        // Second turn: the gate opens mid-session, so the same line runs
        // without an approval prompt.
        tool_turn(
            "call-2",
            "shell",
            r#"{"command":"cargo fmt --all -- --check"}"#,
        ),
        text_turn("ran"),
    ]);
    let toggle = Toggle::closed();
    let state = toggle.handle();
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Auto, AllowList::parse(""))
        .with_local_check_gate(move || {
            if state.load(std::sync::atomic::Ordering::SeqCst) {
                LocalCheckGate::Allow
            } else {
                LocalCheckGate::Ask
            }
        });

    agent.run("check it", &mut |_| {}).await.expect("run");
    let refusal = agent.messages()[2].content.clone();
    assert!(
        refusal.contains("not trusted for unattended checks"),
        "{refusal}"
    );
    assert_eq!(agent.blocked_actions().len(), 1);
    assert_eq!(agent.blocked_actions()[0].reason, "consent_unavailable");

    toggle
        .handle()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    agent.run("check it", &mut |_| {}).await.expect("run");
    let result = agent
        .messages()
        .iter()
        .find(|message| {
            message.role == Role::Tool && message.tool_call_id.as_deref() == Some("call-2")
        })
        .expect("second tool result")
        .content
        .clone();
    assert!(
        !result.contains("not trusted for unattended checks"),
        "the open gate dispatched the check: {result}"
    );
}

#[tokio::test]
async fn a_closed_gate_sends_the_local_check_to_the_approver() {
    use niki_policy::LocalCheckGate;

    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"cargo fmt --all -- --check"}"#,
        ),
        text_turn("denied"),
    ]);
    let (approver, seen) = approver(niki_agent::Approval::Deny);
    let mut agent = agent(provider, dir.path(), config())
        .with_policy(Mode::Auto, AllowList::parse(""))
        .with_local_check_gate(|| LocalCheckGate::Ask)
        .with_approver(approver);

    agent.run("check it", &mut |_| {}).await.expect("run");

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].command, "cargo fmt --all -- --check");
    assert_eq!(requests[0].mode, Mode::Auto);
}

#[tokio::test]
async fn the_open_gate_does_not_loosen_manual_or_touch_yolo() {
    use niki_policy::LocalCheckGate;

    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"cargo fmt --all -- --check"}"#,
        ),
        text_turn("manual"),
    ]);
    let (manual_approver, seen) = approver(niki_agent::Approval::Deny);
    let mut manual = agent(provider, dir.path(), config())
        .with_policy(Mode::Manual, AllowList::parse(""))
        .with_local_check_gate(|| LocalCheckGate::Allow)
        .with_approver(manual_approver);
    manual.run("check it", &mut |_| {}).await.expect("run");
    assert_eq!(seen.lock().expect("lock").len(), 1, "Manual still asks");

    let provider = Scripted::new(vec![
        tool_turn(
            "call-2",
            "shell",
            r#"{"command":"cargo fmt --all -- --check"}"#,
        ),
        text_turn("yolo"),
    ]);
    let (yolo_approver, asked) = approver(niki_agent::Approval::Deny);
    let mut yolo = agent(provider, dir.path(), config())
        .with_policy(Mode::Yolo, AllowList::parse(""))
        .with_local_check_gate(|| LocalCheckGate::Ask)
        .with_approver(yolo_approver);
    yolo.run("check it", &mut |_| {}).await.expect("run");
    assert_eq!(
        asked.lock().expect("lock").len(),
        0,
        "YOLO runs without asking whatever the gate says"
    );
}

#[tokio::test]
async fn an_agent_built_without_a_gate_refuses_local_checks_by_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = Scripted::new(vec![
        tool_turn(
            "call-1",
            "shell",
            r#"{"command":"cargo fmt --all -- --check"}"#,
        ),
        text_turn("blocked"),
    ]);
    let mut agent =
        agent(provider, dir.path(), config()).with_policy(Mode::Auto, AllowList::parse(""));

    agent.run("check it", &mut |_| {}).await.expect("run");

    let refusal = agent.messages()[2].content.clone();
    assert!(
        refusal.contains("not trusted for unattended checks"),
        "a host that forgets the gate fails closed: {refusal}"
    );
    assert_eq!(agent.blocked_actions().len(), 1);
}
