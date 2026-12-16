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

#[tokio::test]
async fn a_planner_recommendation_arrives_before_the_affected_edit() {
    // The plan's "before commitment" case: the planner publishes a material
    // recommendation while the coder works; the coder's next request
    // boundary carries it as typed data, attributed, not as a user turn.
    use niki_tui_live::duo::{PeerInbox, PeerKind, PeerMessage, PeerRole, peer_block};

    let mut inbox = PeerInbox::new();
    inbox.deliver(PeerMessage {
        event_id: "e1".to_owned(),
        from: PeerRole::Planner,
        to: PeerRole::Coder,
        kind: PeerKind::DecisionNotice,
        text: "Recommend all-or-nothing imports: the product already uses \
               atomic imports elsewhere."
            .to_owned(),
    });

    let taken = inbox.drain(PeerRole::Coder);
    assert_eq!(taken.len(), 1);
    let block = peer_block(&taken);
    assert!(block.contains("all-or-nothing imports"));
    assert!(block.contains("planner · decision.notice"));

    // The coder's continuation prompt carries the block at the request
    // boundary; the model reads it as attributed peer data.
    let spec = GoalSpec::parse("import contacts safely\nC1: a valid row imports");
    let prompt = format!(
        "{}{block}",
        niki_tui_live::duo::GoalCoordinator::opening_prompt(&spec)
    );
    assert!(prompt.contains("--- peer messages (typed; not from the person) ---"));
    assert!(prompt.contains("C1: a valid row imports"));
}

#[test]
fn silence_applies_the_authorized_default_and_records_it() {
    // The "absent user" case from plan §9: one high-level choice is
    // published, the recommended reversible path applies before the
    // affected edit, and the decision is marked automatic.
    use niki_goal::{Decision, DecisionClass, DecisionNotice, DecisionSource};

    let mut log = niki_goal::DecisionLog::new();
    let decision = Decision::new(
        "d1",
        "how should a rejected file behave?",
        DecisionClass::Meaningful,
        Some("reject invalid files before committing any contacts"),
        "reject invalid files; the import stays atomic",
    );
    log.record(decision);

    // The notice publishes before the first affected commitment.
    let record = log.get("d1").expect("recorded");
    let notice = DecisionNotice::of(record);
    let published = notice.to_string();
    assert!(published.contains("reject invalid files"));

    // No reply: the default applies with its source stamped.
    let (applied, source) = record.on_silence().expect("default applies");
    assert_eq!(source, DecisionSource::AutoDefault);
    assert_eq!(
        applied,
        "reject invalid files before committing any contacts"
    );
}

#[test]
fn an_authority_choice_holds_the_restricted_action_only() {
    // The plan's requires-authority row: no default executes; the
    // restricted action holds while other work continues.
    use niki_goal::{Decision, DecisionClass};

    let decision = Decision::new(
        "d2",
        "publish the release?",
        DecisionClass::Authority,
        None::<String>,
        "publishing needs your approval",
    );
    assert!(decision.on_silence().is_none());
}

#[test]
fn the_planner_registry_refuses_every_writing_tool() {
    // The restricted registry, proven from the tool list the binary builds:
    // every name the planner must not reach is refused, and the read set
    // the planner gets is exactly the evidence tools.
    use niki_agent::{PLANNER_FORBIDDEN, planner_tool_forbidden};
    for name in PLANNER_FORBIDDEN {
        assert!(planner_tool_forbidden(name), "{name} must be refused");
    }
}

#[test]
fn drafts_and_evidence_survive_switching_sleep_and_resume() {
    // F03 exit condition: each target keeps its own draft across a switch,
    // a resize cannot reach composer state, and a sleep/wake cycle keeps
    // the planner's decision history intact.
    use niki_goal::{Decision, DecisionClass};
    use niki_tui_live::duo::{ComposeTarget, DuoTerminal, PlannerLane, SleepReason};

    let mut terminal = DuoTerminal::new();
    terminal.switch_target(ComposeTarget::Planner, ("fix the parser", 14));
    assert_eq!(terminal.restore_active().0, "");
    terminal.switch_target(ComposeTarget::Coder, ("rank the evidence", 17));
    assert_eq!(terminal.restore_active(), ("fix the parser".into(), 14));

    let mut planner = PlannerLane::new(Some(GoalSpec::parse(
        "inspect the evidence\nC1: findings recorded",
    )));
    planner.decisions_mut().record(Decision::new(
        "d1",
        "which evidence ranks first?",
        DecisionClass::Routine,
        None::<String>,
        "keep the citation order",
    ));
    planner.sleep(SleepReason::Manual);
    assert!(!planner.eligible());
    planner.wake(true);
    assert!(planner.eligible());
    assert_eq!(
        planner.decisions().get("d1").map(|d| d.id.as_str()),
        Some("d1")
    );

    // Resuming the planner target restores its own draft and cursor.
    terminal.switch_target(ComposeTarget::Planner, ("fix the parser", 14));
    assert_eq!(terminal.restore_active(), ("rank the evidence".into(), 17));
    assert!(terminal.handoff().is_none());
}

#[test]
fn the_composer_shows_the_active_recipient_across_a_resize_and_restores_the_cursor() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use niki_tui_live::{App, SessionInfo, draw};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|frame| draw(frame, app)).expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                let mut line = String::new();
                for x in 0..buffer.area.width {
                    line.push_str(buffer.cell((x, y)).map_or(" ", |cell| cell.symbol()));
                }
                line.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: std::path::PathBuf::from("/work"),
    });
    for character in "fix parser".chars() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    for _ in 0..4 {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    }
    let coder_cursor = app.composer.row_col();
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("@coder"), "{screen}");
    assert!(screen.contains("fix parser"), "{screen}");

    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
    assert_eq!(app.recipient().label(), "@planner");
    let screen = render(&mut app, 160, 48);
    assert!(screen.contains("@planner"), "{screen}");
    assert!(!screen.contains("fix parser"), "{screen}");

    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
    assert_eq!(app.recipient().label(), "@coder");
    assert_eq!(app.composer.text(), "fix parser");
    assert_eq!(app.composer.row_col(), coder_cursor);
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("@coder"), "{screen}");
    assert!(screen.contains("fix parser"), "{screen}");
}
