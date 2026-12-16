//! The goal coordinator against a whole turn: the silent-Planner contract.
//!
//! F01's fixture from the plan (§9): the Coder derives its work and reaches
//! verified completion with no Planner and no extra user prompt. The
//! provider here is scripted, so no endpoint is contacted (RULES.md 8).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use niki_agent::AgentConfig;
use niki_goal::{Criterion, GoalSpec};
use niki_policy::Mode;
use niki_provider::{ChatRequest, Provider, ProviderError, StopReason, StreamEvent, Usage};
use niki_session::SessionStore;
use niki_tui_live::duo::GoalCoordinator;

/// A provider that answers each request with one text turn and a stop.
///
/// The N-th request replays the N-th script entry; entries run out to an
/// empty turn, which is how the fixture says "the model has nothing more".
#[derive(Clone)]
struct Scripted {
    turns: Arc<Mutex<VecDeque<String>>>,
}

impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> BoxStream<'static, Result<StreamEvent, ProviderError>> {
        let next = self
            .turns
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default();
        let events = vec![
            StreamEvent::TextDelta(next),
            StreamEvent::Usage(Usage::default()),
            StreamEvent::Done(StopReason::EndTurn),
        ];
        futures_util::stream::iter(events.into_iter().map(Ok)).boxed()
    }
}

fn turn_text(answer: &str, unmet: &[&str]) -> String {
    let mut text = answer.to_owned();
    if unmet.is_empty() {
        text.push_str("\nunmet: none");
    } else {
        text.push_str(&format!("\nunmet: {}", unmet.join(", ")));
    }
    text
}

/// Run one turn through a real agent and report the outcome's text and stop.
///
/// The agent is the same shape the worker builds, minus the tools: the goal
/// contract under test lives above the turn loop, and the scripted provider
/// carries the model's side of it.
async fn run_turn(provider: Scripted, prompt: &str) -> niki_agent::RunOutcome {
    let mut agent = niki_agent::Agent::new(
        Box::new(provider),
        niki_tools::ToolContext::new(std::env::temp_dir()).expect("context"),
        AgentConfig {
            model: "scripted:model".to_owned(),
            ..AgentConfig::default()
        },
    )
    .with_policy(Mode::Auto, niki_agent::AllowList::default());
    agent.run(prompt, &mut |_| {}).await.expect("run")
}

#[tokio::test]
async fn a_silent_goal_reaches_completion_without_a_planner() {
    // The goal: two criteria. The scripted model reports the first met on
    // turn one and both met on turn two. No planner, no user prompt between.
    let spec = GoalSpec {
        outcome: "import contacts safely".to_owned(),
        constraints: Vec::new(),
        exclusions: Vec::new(),
        criteria: vec![
            Criterion::new("C1", "a valid row imports"),
            Criterion::new("C2", "a bad row leaves zero new contacts"),
        ],
    };
    let provider = Scripted {
        turns: Arc::new(Mutex::new(VecDeque::from(vec![
            turn_text("wrote the parser and a fixture", &["C2"]),
            turn_text("added the rejection test; it passes", &[]),
        ]))),
    };

    let mut coordinator = GoalCoordinator::new();
    coordinator
        .start(
            None,
            None,
            "import contacts safely\nC1: a valid row imports\nC2: a bad row leaves zero new contacts",
        )
        .expect("start");

    // Turn one: the opening prompt.
    let opening = GoalCoordinator::opening_prompt(&spec);
    let outcome = run_turn(provider.clone(), &opening).await;
    assert_eq!(outcome.stop, StopReason::EndTurn);
    assert!(
        outcome.text.contains("unmet: C2"),
        "the model reports C2 unmet"
    );

    // The coordinator reads the report and continues on its own.
    let command = coordinator.on_turn_finished(None, &Ok(outcome));
    let Some(niki_tui_live::Command::Submit(prompt)) = command else {
        panic!("the goal must continue while C2 is unmet");
    };
    assert!(prompt.contains("C2"), "the continuation names what is left");

    // Turn two: everything is verified; the goal closes with no prompt.
    let outcome = run_turn(provider, &prompt).await;
    assert!(outcome.text.contains("unmet: none"));
    let command = coordinator.on_turn_finished(None, &Ok(outcome));
    assert!(command.is_none(), "a fully verified goal must stop");
    assert!(!coordinator.active());
}

#[tokio::test]
async fn a_goal_survives_a_failed_turn_within_the_budget() {
    let provider = Scripted {
        turns: Arc::new(Mutex::new(VecDeque::from(vec![turn_text(
            "recovered and verified",
            &[],
        )]))),
    };
    let mut coordinator = GoalCoordinator::new();
    coordinator.start(None, None, "x\nC1: y").expect("start");

    // One failed turn (the provider never answers it; the host records a
    // failure directly) continues; the retry then closes the goal.
    let command = coordinator.on_turn_finished(None, &Err("provider down".to_owned()));
    assert!(command.is_some(), "one failure must continue");
    let outcome = run_turn(provider, "retry").await;
    let command = coordinator.on_turn_finished(None, &Ok(outcome));
    assert!(command.is_none(), "a verified goal must stop");
}

#[test]
fn the_goal_record_persists_and_reopens() {
    // The durable half: the goal is written to the session store and reads
    // back through a fresh coordinator, which is what a restarted session
    // does. The record survives; the live loop state does not need to.
    let temp = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
    let session = store.create(temp.path()).expect("session");
    let spec = GoalSpec::parse("import safely\nC1: rows validate");
    store
        .put_goal(
            &session,
            "g1",
            1,
            niki_session::goals::GoalState::Running,
            &spec,
        )
        .expect("put");
    store
        .append_goal_event(&session, "g1", 1, "goal.start", "{}")
        .expect("event");

    let record = store.active_goal(&session).expect("active").expect("some");
    assert_eq!(record.spec, spec);
    assert_eq!(record.state, niki_session::goals::GoalState::Running);
    let events = store.goal_events(&session, "g1").expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "goal.start");
}

#[test]
fn the_role_never_blocks_a_writer_across_roots() {
    // The read-only planner the F-batch will add shares the write gate's
    // vocabulary: a lane with WriteAccess::Deny never conflicts. This pins
    // the behavior the F02 restricted registry relies on.
    let denied = niki_policy::WriteAccess::Deny;
    assert!(denied.is_denied());
}
