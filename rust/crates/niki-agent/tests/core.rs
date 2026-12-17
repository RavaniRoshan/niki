//! The turn loop's resilience: parallel reads, cancelled calls, context
//! budgets and retries.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use niki_agent::{
    ActionClass, Agent, AgentConfig, AgentEvent, AllowList, CancelHandle, Capability, Mode, Role,
    Steering, WriteAccess,
};
use niki_provider::{
    ChatRequest, Message, Provider, ProviderError, StopReason, StreamEvent, ToolCall, Usage,
};
use niki_tools::{Registry, Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};

type Turn = Vec<Result<StreamEvent, ProviderError>>;

/// Replays one scripted turn per request and records every request.
#[derive(Clone, Default)]
struct Script {
    turns: Arc<Mutex<VecDeque<Turn>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Script {
    fn new(turns: Vec<Turn>) -> Self {
        Self {
            turns: Arc::new(Mutex::new(turns.into())),
            seen: Arc::default(),
        }
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Provider for Script {
    fn name(&self) -> &str {
        "script"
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
        futures_util::stream::iter(events).boxed()
    }

    fn may_truncate_silently(&self) -> bool {
        true
    }
}

fn text(answer: &str) -> Turn {
    vec![
        Ok(StreamEvent::TextDelta(answer.to_owned())),
        Ok(StreamEvent::Done(StopReason::EndTurn)),
    ]
}

/// One model turn asking for each `(id, tool)` in order.
fn calls(calls: &[(&str, &str)]) -> Turn {
    let mut turn: Turn = calls
        .iter()
        .enumerate()
        .map(|(index, (id, name))| {
            Ok(StreamEvent::ToolCallDelta {
                index,
                id: Some((*id).to_owned()),
                name: Some((*name).to_owned()),
                arguments: "{}".to_owned(),
            })
        })
        .collect();
    turn.push(Ok(StreamEvent::Done(StopReason::ToolUse)));
    turn
}

/// A tool that waits, counting how many of its calls overlap.
struct Slow {
    name: &'static str,
    parallel: bool,
    wait: Duration,
    running: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
}

impl Tool for Slow {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Waits, then answers."
    }

    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    fn parallel_safe(&self) -> bool {
        self.parallel
    }

    async fn run(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(self.wait).await;
        self.running.fetch_sub(1, Ordering::SeqCst);
        Ok(ToolOutput::new(format!("{} done", self.name)))
    }
}

struct Counters {
    peak: Arc<AtomicUsize>,
}

fn registry(wait: Duration) -> (Registry, Counters) {
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut registry = Registry::new();
    for (name, parallel) in [("look", true), ("peek", true), ("poke", false)] {
        registry.register(Slow {
            name,
            parallel,
            wait,
            running: Arc::clone(&running),
            peak: Arc::clone(&peak),
        });
    }
    (registry, Counters { peak })
}

fn agent(provider: &Script, dir: &tempfile::TempDir, config: AgentConfig) -> Agent {
    Agent::new(
        Box::new(provider.clone()),
        ToolContext::new(dir.path()).expect("workspace"),
        config,
    )
}

fn config() -> AgentConfig {
    AgentConfig {
        model: "test-model".to_owned(),
        environment: false,
        ..AgentConfig::default()
    }
}

/// The names of the tool events, in the order they were reported.
fn tool_events(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolStart { name, .. } => Some(format!("start {name}")),
            AgentEvent::ToolEnd { name, .. } => Some(format!("end {name}")),
            _ => None,
        })
        .collect()
}

fn notices(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Notice(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn reasoning_effort_reaches_the_request_and_can_change_mid_session() {
    use niki_provider::ReasoningEffort;
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("one"), text("two")]);
    let config = AgentConfig {
        reasoning_effort: Some(ReasoningEffort::Low),
        ..config()
    };
    let mut agent = agent(&script, &dir, config);
    agent.run("first", &mut |_| {}).await.expect("run");
    agent.set_effort(Some(ReasoningEffort::High));
    assert_eq!(agent.reasoning_effort(), Some(ReasoningEffort::High));
    agent.run("second", &mut |_| {}).await.expect("run");
    let requests = script.requests();
    assert_eq!(requests[0].reasoning_effort, Some(ReasoningEffort::Low));
    assert_eq!(requests[1].reasoning_effort, Some(ReasoningEffort::High));
}

#[tokio::test]
async fn side_by_side_reads_run_together_and_report_in_order() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        calls(&[("1", "look"), ("2", "peek"), ("3", "look")]),
        text("read"),
    ]);
    let (registry, counters) = registry(Duration::from_millis(300));
    let mut agent = agent(&script, &dir, config()).with_registry(registry);

    let mut events = Vec::new();
    let started = Instant::now();
    agent
        .run("read three", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    assert_eq!(
        counters.peak.load(Ordering::SeqCst),
        3,
        "all three overlapped"
    );
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "three 300 ms reads took {:?}",
        started.elapsed()
    );
    assert_eq!(
        tool_events(&events),
        [
            "start look",
            "end look",
            "start peek",
            "end peek",
            "start look",
            "end look"
        ]
    );
    let results: Vec<Option<&str>> = agent
        .messages()
        .iter()
        .filter(|message| message.role == Role::Tool)
        .map(|message| message.tool_call_id.as_deref())
        .collect();
    assert_eq!(results, [Some("1"), Some("2"), Some("3")]);
}

#[tokio::test]
async fn a_tool_that_is_not_parallel_safe_runs_alone() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        calls(&[("1", "look"), ("2", "poke"), ("3", "peek")]),
        text("done"),
    ]);
    let (registry, counters) = registry(Duration::from_millis(50));
    let mut agent = agent(&script, &dir, config()).with_registry(registry);

    agent.run("mixed", &mut |_| {}).await.expect("run");

    assert_eq!(
        counters.peak.load(Ordering::SeqCst),
        1,
        "nothing overlapped"
    );
}

#[tokio::test]
async fn a_cancel_mid_call_answers_every_call_so_the_next_turn_is_valid() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![calls(&[("1", "poke"), ("2", "poke")]), text("after")]);
    let (registry, _) = registry(Duration::from_secs(5));
    let cancel = CancelHandle::new();
    let mut agent = agent(&script, &dir, config())
        .with_registry(registry)
        .with_cancel(cancel.clone());

    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let outcome = agent.run("slow", &mut |_| {}).await.expect("run");
    assert_eq!(outcome.stop, StopReason::Other("cancelled".to_owned()));

    let answered: Vec<(Option<&str>, bool)> = agent
        .messages()
        .iter()
        .filter(|message| message.role == Role::Tool)
        .map(|message| {
            (
                message.tool_call_id.as_deref(),
                message.content.contains("cancelled"),
            )
        })
        .collect();
    assert_eq!(answered, [(Some("1"), true), (Some("2"), true)]);

    cancel.reset();
    agent.run("again", &mut |_| {}).await.expect("second run");
    let request = script.requests().pop().expect("second request");
    let tool_results = request
        .messages
        .iter()
        .filter(|message| message.role == Role::Tool)
        .count();
    assert_eq!(tool_results, 2, "every call in the request has its result");
}

#[tokio::test]
async fn a_history_with_an_unanswered_call_is_repaired_before_it_is_sent() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("fine")]);
    let call = ToolCall {
        id: "old".to_owned(),
        name: "look".to_owned(),
        arguments: "{}".to_owned(),
    };
    let mut asked = Message::assistant("");
    asked.tool_calls.push(call);
    let mut agent = agent(&script, &dir, config()).with_history(vec![Message::user("hi"), asked]);

    agent.run("continue", &mut |_| {}).await.expect("run");

    let request = script.requests().remove(0);
    assert_eq!(request.messages[2].role, Role::Tool);
    assert_eq!(request.messages[2].tool_call_id.as_deref(), Some("old"));
    assert_eq!(request.messages[3], Message::user("continue"));
}

fn big_history() -> Vec<Message> {
    let mut history = Vec::new();
    for turn in 0..3 {
        history.push(Message::user(format!("question {turn}")));
        let call = ToolCall {
            id: format!("call-{turn}"),
            name: "look".to_owned(),
            arguments: "{}".to_owned(),
        };
        let mut asked = Message::assistant("");
        asked.tool_calls.push(call.clone());
        history.push(asked);
        history.push(Message::tool_result(&call, "x".repeat(8_000)));
        history.push(Message::assistant(format!("answer {turn}")));
    }
    history
}

#[tokio::test]
async fn a_conversation_over_the_budget_is_shrunk_before_the_request() {
    let dir = tempfile::tempdir().expect("dir");
    // The summary request, then the turn itself.
    let script = Script::new(vec![text("earlier: three questions"), text("ok")]);
    let config = AgentConfig {
        context_window: Some(4_000),
        max_tokens: 500,
        ..config()
    };
    let mut agent = agent(&script, &dir, config).with_history(big_history());

    let mut events = Vec::new();
    agent
        .run("next", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    let requests = script.requests();
    let turn = requests.last().expect("the turn's request");
    let size: usize = turn.messages.iter().map(Message::token_cost).sum();
    assert!(size < 2_800, "the request still holds {size} tokens");
    assert!(
        turn.messages[0]
            .content
            .starts_with("Summary of the earlier conversation"),
        "{:?}",
        turn.messages[0].content
    );
    let said = notices(&events).join("\n");
    assert!(said.starts_with("context: "), "{said}");
}

#[tokio::test]
async fn a_request_refused_as_too_long_is_shrunk_and_sent_once_more() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        vec![Err(ProviderError::Http {
            provider: "script".to_owned(),
            status: 400,
            body: "prompt is too long: 250000 tokens > 200000 maximum".to_owned(),
        })],
        text("summary of before"),
        text("answered"),
    ]);
    let mut agent = agent(&script, &dir, config()).with_history(big_history());

    let mut events = Vec::new();
    let outcome = agent
        .run("next", &mut |event| events.push(event.clone()))
        .await
        .expect("the second attempt answers");

    assert_eq!(outcome.text, "answered");
    assert_eq!(script.requests().len(), 3);
    let said = notices(&events);
    assert!(said[0].contains("too long"), "{said:?}");
    let last = script.requests().pop().expect("retry");
    assert!(
        last.messages
            .iter()
            .all(|message| message.content.len() < 8_000),
        "the bulky tool output is gone"
    );
}

struct Tap {
    count: Arc<AtomicUsize>,
}

impl Tool for Tap {
    fn name(&self) -> &str {
        "tap"
    }

    fn description(&self) -> &str {
        "Counts one local tap."
    }

    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    async fn run(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::new("tapped once"))
    }
}

/// Replays turns and pushes a steer while the second request fails as too long.
#[derive(Clone)]
struct OverflowSteerer {
    turns: Arc<Mutex<VecDeque<Turn>>>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
    steering: Steering,
}

impl OverflowSteerer {
    fn new(turns: Vec<Turn>, steering: Steering) -> Self {
        Self {
            turns: Arc::new(Mutex::new(turns.into())),
            seen: Arc::default(),
            steering,
        }
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Provider for OverflowSteerer {
    fn name(&self) -> &str {
        "overflow-steerer"
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let call = {
            let mut seen = self.seen.lock().expect("lock");
            seen.push(request);
            seen.len()
        };
        if call == 2 {
            self.steering
                .push("latest user intent: keep the read-only restriction and the one tap result");
        }
        let events = self
            .turns
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default();
        futures_util::stream::iter(events).boxed()
    }
}

#[tokio::test]
async fn compaction_mid_turn_keeps_pending_steering_restriction_and_single_effect() {
    let dir = tempfile::tempdir().expect("dir");
    let steering = Steering::new();
    let script = OverflowSteerer::new(
        vec![
            calls(&[("1", "tap")]),
            vec![Err(ProviderError::Http {
                provider: "script".to_owned(),
                status: 400,
                body: "prompt is too long: 210000 tokens > 200000 maximum".to_owned(),
            })],
            text("tapped once; read-only restriction kept"),
            text("answered after compact"),
        ],
        steering.clone(),
    );
    let taps = Arc::new(AtomicUsize::new(0));
    let mut registry = Registry::new();
    registry.register(Tap {
        count: Arc::clone(&taps),
    });
    let config = AgentConfig {
        system: "RESTRICTION: read-only workspace".to_owned(),
        max_tokens: 500,
        ..config()
    };
    let mut agent = Agent::new(
        Box::new(script.clone()),
        ToolContext::new(dir.path()).expect("workspace"),
        config,
    )
    .with_registry(registry)
    .with_steering(steering)
    .with_policy(Mode::Manual, AllowList::parse(""))
    .with_writes(WriteAccess::Deny);

    let mut events = Vec::new();
    let outcome = agent
        .run("tap once", &mut |event| events.push(event.clone()))
        .await
        .expect("the retry answers");

    assert_eq!(outcome.text, "answered after compact");
    assert_eq!(
        taps.load(Ordering::SeqCst),
        1,
        "the local effect ran exactly once across the rebuild"
    );
    assert_eq!(tool_events(&events), vec!["start tap", "end tap"]);
    let texts: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Text(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec!["answered after compact"],
        "the summary is not an answer and the rebuilt request answers once"
    );

    let requests = script.requests();
    assert_eq!(
        requests.len(),
        4,
        "turn, overflow, summary, rebuilt retry: {:#?}",
        requests
            .iter()
            .map(|request| request.messages.len())
            .collect::<Vec<_>>()
    );
    for request in &requests {
        assert_eq!(
            request.system, "RESTRICTION: read-only workspace",
            "the fixed restriction survives every rebuild request"
        );
        assert!(
            request
                .tools
                .iter()
                .all(|tool| tool.name != "write_file" && tool.name != "edit_file"),
            "read-only tools only in every request: {:?}",
            request
                .tools
                .iter()
                .map(|tool| &tool.name)
                .collect::<Vec<_>>()
        );
    }
    assert!(
        requests[2].tools.is_empty(),
        "the summary request carries no tools"
    );
    assert!(
        requests[2]
            .messages
            .last()
            .is_some_and(|message| message.content.contains("Write handoff notes")),
        "the third request asks for handoff notes: {:?}",
        requests[2].messages.last()
    );
    let retried = &requests[3];
    assert!(
        retried.tools.iter().any(|tool| tool.name == "tap"),
        "the rebuilt turn keeps its allowed tool"
    );
    assert!(
        retried.messages[0]
            .content
            .starts_with("Summary of the earlier conversation"),
        "the rebuilt conversation begins with the handoff notes: {:?}",
        retried.messages
    );
    assert!(
        retried.messages.iter().any(|message| {
            message.role == Role::User
                && message
                    .content
                    .contains("latest user intent: keep the read-only restriction")
        }),
        "the pending steer is the latest intent in the rebuilt request: {:?}",
        retried.messages
    );
    assert_eq!(agent.mode(), Mode::Manual);
    assert_eq!(
        agent.capability_matrix().get(&ActionClass::Write),
        Some(&Capability::Denied),
        "the effective write restriction is unchanged after compaction"
    );
}

#[tokio::test]
async fn a_second_refusal_as_too_long_ends_the_turn() {
    let dir = tempfile::tempdir().expect("dir");
    let refusal = || {
        vec![Err(ProviderError::Http {
            provider: "script".to_owned(),
            status: 400,
            body: "maximum context length exceeded".to_owned(),
        })]
    };
    let script = Script::new(vec![refusal(), refusal()]);
    let mut agent = agent(&script, &dir, config());

    let error = agent.run("hi", &mut |_| {}).await.expect_err("fails");
    assert!(
        error.to_string().contains("maximum context length"),
        "{error}"
    );
    assert_eq!(script.requests().len(), 2);
}

#[tokio::test]
async fn a_stream_that_breaks_before_any_text_is_sent_again() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        vec![
            Ok(StreamEvent::Usage(Usage {
                input_tokens: 5,
                output_tokens: 0,
            })),
            Err(ProviderError::Transport {
                provider: "script".to_owned(),
                detail: "connection reset".to_owned(),
            }),
        ],
        text("second try"),
    ]);
    let mut agent = agent(&script, &dir, config());

    let mut events = Vec::new();
    let outcome = agent
        .run("hi", &mut |event| events.push(event.clone()))
        .await
        .expect("the resend answers");

    assert_eq!(outcome.text, "second try");
    assert_eq!(script.requests().len(), 2);
    assert!(notices(&events)[0].contains("retrying in 2s"));
}

#[tokio::test]
async fn a_tool_call_the_server_refused_is_asked_for_again() {
    // The stream yielded nothing before the error frame, so no event marked
    // it as started; the frame alone shows the server answered.
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        vec![Err(ProviderError::Stream {
            provider: "script".to_owned(),
            message: "Tool call validation failed".to_owned(),
            retryable: true,
        })],
        text("second try"),
    ]);
    let mut agent = agent(&script, &dir, config());

    let mut events = Vec::new();
    let outcome = agent
        .run("hi", &mut |event| events.push(event.clone()))
        .await
        .expect("the resend answers");

    assert_eq!(outcome.text, "second try");
    assert_eq!(script.requests().len(), 2);
    let notice = &notices(&events)[0];
    assert!(notice.contains("Tool call validation failed"), "{notice}");
    assert!(notice.contains("retrying in 2s"), "{notice}");
}

#[tokio::test]
async fn a_stream_error_the_server_will_repeat_ends_the_turn() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        vec![Err(ProviderError::Stream {
            provider: "script".to_owned(),
            message: "the model is not available".to_owned(),
            retryable: false,
        })],
        text("never"),
    ]);
    let mut agent = agent(&script, &dir, config());

    let error = agent.run("hi", &mut |_| {}).await.expect_err("no resend");
    assert!(
        error.to_string().contains("the model is not available"),
        "{error}"
    );
    assert_eq!(script.requests().len(), 1);
}

#[tokio::test]
async fn a_failure_to_connect_is_not_sent_again_by_the_loop() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![vec![Err(ProviderError::Transport {
        provider: "script".to_owned(),
        detail: "refused".to_owned(),
    })]]);
    let mut agent = agent(&script, &dir, config());

    assert!(agent.run("hi", &mut |_| {}).await.is_err());
    assert_eq!(
        script.requests().len(),
        1,
        "the client already retried the connection"
    );
}

#[tokio::test]
async fn a_failure_after_text_was_shown_is_not_sent_again() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        vec![
            Ok(StreamEvent::TextDelta("half".to_owned())),
            Err(ProviderError::Transport {
                provider: "script".to_owned(),
                detail: "reset".to_owned(),
            }),
        ],
        text("never"),
    ]);
    let mut agent = agent(&script, &dir, config());

    assert!(agent.run("hi", &mut |_| {}).await.is_err());
    assert_eq!(script.requests().len(), 1);
}

#[tokio::test]
async fn the_request_ends_with_the_environment_section() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("hi")]);
    let config = AgentConfig {
        system: "base prompt".to_owned(),
        environment: true,
        ..config()
    };
    let mut agent = agent(&script, &dir, config);

    agent.run("hi", &mut |_| {}).await.expect("run");

    let system = script.requests().remove(0).system;
    assert!(
        system.starts_with("base prompt\n\n# Environment\n"),
        "{system}"
    );
    assert!(system.contains("- Workspace root: "));
    assert!(system.contains("- Git: "));
}

#[tokio::test]
async fn a_server_that_reads_far_less_than_it_was_sent_is_named_once() {
    let dir = tempfile::tempdir().expect("dir");
    let short = |answer: &str| -> Turn {
        vec![
            Ok(StreamEvent::TextDelta(answer.to_owned())),
            Ok(StreamEvent::Usage(Usage {
                input_tokens: 400,
                output_tokens: 3,
            })),
            Ok(StreamEvent::Done(StopReason::EndTurn)),
        ]
    };
    let script = Script::new(vec![short("one"), short("two")]);
    let mut agent = agent(&script, &dir, config()).with_history(big_history());

    let mut events = Vec::new();
    agent
        .run("next", &mut |event| events.push(event.clone()))
        .await
        .expect("run");
    agent
        .run("again", &mut |event| events.push(event.clone()))
        .await
        .expect("run");

    let warned: Vec<String> = notices(&events)
        .into_iter()
        .filter(|notice| notice.contains("smaller context"))
        .collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].contains("OLLAMA_CONTEXT_LENGTH"), "{}", warned[0]);

    // A provider that reads what it was sent says nothing.
    let honest = Script::new(vec![text("fine")]);
    let mut quiet = agent_with(&honest, &dir);
    let mut events = Vec::new();
    quiet
        .run("hi", &mut |event| events.push(event.clone()))
        .await
        .expect("run");
    assert!(notices(&events).is_empty());
}

fn agent_with(provider: &Script, dir: &tempfile::TempDir) -> Agent {
    agent(provider, dir, config())
}

fn refusal(body: &str) -> Turn {
    vec![Err(ProviderError::Http {
        provider: "script".to_owned(),
        status: 400,
        body: body.to_owned(),
    })]
}

#[tokio::test]
async fn a_window_a_refusal_states_is_kept_for_later_requests() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        refusal("This model's maximum context length is 6000 tokens."),
        text("summary of before"),
        text("answered"),
    ]);
    let config = AgentConfig {
        max_tokens: 500,
        ..config()
    };
    let mut agent = agent(&script, &dir, config).with_history(big_history());
    assert_eq!(agent.learned_window(), None);

    let mut events = Vec::new();
    agent
        .run("next", &mut |event| events.push(event.clone()))
        .await
        .expect("the retry answers");

    assert_eq!(agent.learned_window(), Some(6_000));
    let said = notices(&events).join("\n");
    assert!(said.contains("using 6000 as this model's window"), "{said}");
}

#[tokio::test]
async fn a_learned_window_shrinks_the_next_turn_before_it_is_sent() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        refusal("maximum context length is 3000 tokens"),
        text("summary"),
        text("first answer"),
        // The second run: the summary its own shrink asks for, then the turn.
        text("summary again"),
        text("second answer"),
    ]);
    let config = AgentConfig {
        max_tokens: 500,
        ..config()
    };
    let mut agent = agent(&script, &dir, config).with_history(big_history());
    agent.run("next", &mut |_| {}).await.expect("first run");

    let mut history = agent.history().to_vec();
    history.extend(big_history());
    let mut agent = agent.with_history(history);
    let before = script.requests().len();
    agent.run("again", &mut |_| {}).await.expect("second run");

    let requests = script.requests();
    let turn = requests.last().expect("the turn");
    let size: usize = turn.messages.iter().map(Message::token_cost).sum();
    assert!(size < 2_000, "the request was shrunk first: {size} tokens");
    assert_eq!(
        requests.len() - before,
        2,
        "no second refusal: a summary, then the turn"
    );
}

#[tokio::test]
async fn a_refusal_without_a_number_bounds_the_window_by_the_refused_size() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        refusal("prompt is too long"),
        text("summary of before"),
        text("answered"),
    ]);
    let config = AgentConfig {
        max_tokens: 500,
        ..config()
    };
    let mut agent = agent(&script, &dir, config).with_history(big_history());
    agent.run("next", &mut |_| {}).await.expect("run");

    let learned = agent.learned_window().expect("a bound");
    assert!(
        (5_000..20_000).contains(&learned),
        "about the refused prompt's size: {learned}"
    );
}

#[tokio::test]
async fn a_larger_window_never_replaces_a_learned_one() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![
        refusal("maximum context length is 6000 tokens"),
        text("summary"),
        text("answered"),
        refusal("maximum context length is 90000 tokens"),
        text("summary"),
        text("answered"),
    ]);
    let config = AgentConfig {
        max_tokens: 500,
        ..config()
    };
    let mut agent = agent(&script, &dir, config).with_history(big_history());
    agent.run("next", &mut |_| {}).await.expect("run");
    let _ = agent.run("again", &mut |_| {}).await;

    assert_eq!(agent.learned_window(), Some(6_000));
}

#[tokio::test]
async fn shrinking_archives_what_it_clears_and_recall_brings_it_back() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("notes"), text("ok")]);
    let config = AgentConfig {
        context_window: Some(4_000),
        max_tokens: 500,
        ..config()
    };
    let mut history = big_history();
    history[2] = Message::tool_result(
        &history[1].tool_calls[0],
        format!("needle-in-output {}", "x".repeat(8_000)),
    );
    let mut agent = agent(&script, &dir, config).with_history(history);
    agent.run("next", &mut |_| {}).await.expect("run");

    let archive = agent.archive();
    assert!(!archive.is_empty());
    let hits = archive.search("needle-in-output", 5);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].label, "tool look");

    let request = script.requests().pop().expect("the turn");
    assert!(
        request.tools.iter().any(|tool| tool.name == "recall"),
        "the turn after a shrink offers recall"
    );

    let ctx = ToolContext::new(dir.path()).expect("ctx");
    let tool = niki_agent::RecallTool::new(archive);
    let opened = tool
        .run(json!({"id": hits[0].id}), &ctx)
        .await
        .expect("open");
    assert!(opened.text.contains("needle-in-output"));
    assert!(opened.text.len() > 8_000, "the whole output came back");
}

#[tokio::test]
async fn an_agent_without_an_archive_offers_no_recall() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("hello")]);
    let mut agent = agent(&script, &dir, config());
    agent.run("hi", &mut |_| {}).await.expect("run");
    let request = script.requests().pop().expect("request");
    assert!(request.tools.iter().all(|tool| tool.name != "recall"));
}

#[tokio::test]
async fn a_shared_archive_survives_a_rebuilt_agent() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("hello")]);
    let archive = niki_agent::Archive::new();
    archive.push("user", "an earlier question");
    let mut agent = agent(&script, &dir, config()).with_archive(archive.clone());
    agent.run("hi", &mut |_| {}).await.expect("run");
    let request = script.requests().pop().expect("request");
    assert!(request.tools.iter().any(|tool| tool.name == "recall"));
    assert_eq!(agent.archive().len(), archive.len());
}

#[tokio::test]
async fn notes_restored_after_a_restart_still_get_an_answer_from_recall() {
    let dir = tempfile::tempdir().expect("dir");
    let script = Script::new(vec![text("ok")]);
    let notes = Message::assistant(
        "Summary of the earlier conversation:\n\nGoal: x\n\nThe 4 messages this replaces are \
         archived; call `recall` with words from them to read them again.",
    );
    let mut agent = agent(&script, &dir, config()).with_history(vec![notes]);
    agent.run("go on", &mut |_| {}).await.expect("run");
    let request = script.requests().pop().expect("request");
    assert!(request.tools.iter().any(|tool| tool.name == "recall"));

    let ctx = ToolContext::new(dir.path()).expect("ctx");
    let tool = niki_agent::RecallTool::new(agent.archive());
    let answer = tool
        .run(json!({"query": "anything"}), &ctx)
        .await
        .expect("answer");
    assert!(
        answer.text.contains("gone after a restart"),
        "{}",
        answer.text
    );
}
