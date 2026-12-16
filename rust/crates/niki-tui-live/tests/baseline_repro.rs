//! Baseline reproducers for goal settlement, goal identity, persistence faults
//! and steering targets.
//!
//! These drive the real `App` surface and session store. They fail on baseline
//! 0ebf46e by design and become regression coverage once fixed.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use niki_agent::{AgentEvent, RunOutcome};
use niki_policy::Mode;
use niki_provider::{StopReason, Usage};
use niki_tools::{CommandOutcome, FileMutation};
use niki_tui_live::{App, Command, SessionInfo};
use tempfile::TempDir;

fn outcome(text: &str, stop: StopReason) -> RunOutcome {
    RunOutcome {
        text: text.to_owned(),
        steps: 1,
        tool_calls: 0,
        stop,
        usage: Usage::default(),
    }
}

fn app_with_store(root: &Path) -> (App, PathBuf) {
    let db = root.join("sessions.db");
    let store = niki_session::SessionStore::open(&db).expect("store");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.to_path_buf(),
    });
    app.attach_sessions(store);
    (app, db)
}

fn set_draft(app: &mut App, text: &str) {
    app.composer.clear();
    app.composer.insert_str(text);
}

fn submit(app: &mut App, text: &str) -> Option<Command> {
    set_draft(app, text);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

fn start_goal(app: &mut App, outcome_text: &str, criteria: &[(&str, &str)]) -> Option<Command> {
    let mut text = format!("/goal {outcome_text}");
    for (id, line) in criteria {
        text.push('\n');
        text.push_str(id);
        text.push_str(": ");
        text.push_str(line);
    }
    // The composer is set directly so the newline survives; Enter parses the
    // slash command exactly as a person's send does.
    submit(app, &text)
}

fn active_goal_state(db: &Path, session: &str) -> Option<(String, u32, String)> {
    let store = niki_session::SessionStore::open(db).expect("reopen store");
    let session = niki_session::SessionId::from_text(session);
    store
        .active_goal(&session)
        .expect("active goal query")
        .map(|record| {
            (
                record.goal_id,
                record.rev,
                serde_json::to_string(&record.spec).unwrap(),
            )
        })
}

#[test]
fn g07_failed_turns_reach_the_coordinator_and_retry_then_stop() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();

    let Some(Command::Submit(opening)) =
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")])
    else {
        panic!("starting a goal submits its first turn");
    };
    assert!(opening.contains("C1"));
    assert!(
        active_goal_state(&db, &session).is_some(),
        "goal is running"
    );

    // First provider failure: one retry is allowed, and the failure must reach
    // the goal coordinator through the real finish path.
    let after_failure = app.finish(Err("provider down".to_owned()));
    assert!(
        matches!(after_failure, Some(Command::Submit(_))),
        "the first failed turn must schedule the allowed retry, got {after_failure:?}"
    );

    // Second consecutive failure: the documented failure budget is spent.
    let after_second = app.finish(Err("provider down".to_owned()));
    assert!(
        after_second.is_none(),
        "the second failure must stop the goal: {after_second:?}"
    );
    assert!(
        active_goal_state(&db, &session).is_none(),
        "a stopped goal leaves no running row"
    );
}

#[test]
fn g08_incomplete_turns_retry_once_and_then_stop() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();

    let Some(Command::Submit(_)) =
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")])
    else {
        panic!("starting a goal submits its first turn");
    };
    let incomplete = || {
        outcome(
            "partial work\nunmet: C1",
            StopReason::Other("step limit 1 reached".to_owned()),
        )
    };

    let first = app.finish(Ok(incomplete()));
    assert!(
        matches!(first, Some(Command::Submit(_))),
        "an incomplete turn gets its one retry, got {first:?}"
    );
    let second = app.finish(Ok(incomplete()));
    assert!(
        second.is_none(),
        "the incomplete retry cap stops the goal: {second:?}"
    );
    assert!(
        active_goal_state(&db, &session).is_none(),
        "incomplete retries must not leave the goal running forever"
    );
}

#[test]
fn g06_cancelled_goal_stays_cancelled_with_a_queued_prompt() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();

    let Some(Command::Submit(_)) =
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")])
    else {
        panic!("starting a goal submits its first turn");
    };
    // Queue an unrelated prompt during the running goal turn.
    let queued = submit(&mut app, "unrelated later prompt");
    assert!(queued.is_none(), "a busy turn queues the prompt");
    assert_eq!(app.queued().len(), 1);

    // The turn is cancelled (as the worker reports it).
    let next = app.finish(Ok(outcome(
        "partial",
        StopReason::Other("cancelled".to_owned()),
    )));
    assert!(
        next.is_none(),
        "a cancelled goal must not reissue work or start the queue: {next:?}"
    );
    assert!(
        app.queued().is_empty(),
        "a cancelled goal turn does not leave an automatic continuation queued"
    );
    assert!(
        active_goal_state(&db, &session).is_none(),
        "the goal row must close as cancelled rather than stay running"
    );

    // Restarting confirms the stored state: nothing is reissued.
    assert!(active_goal_state(&db, &session).is_none());
}

#[test]
fn g09_unrelated_queued_turn_cannot_satisfy_the_goal() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();

    let Some(Command::Submit(_)) =
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")])
    else {
        panic!("starting a goal submits its first turn");
    };
    let queued = submit(&mut app, "unrelated later prompt");
    assert!(queued.is_none(), "a busy turn queues the prompt");

    // The goal turn finishes with C1 still open. The queued user prompt may
    // start next, but the goal must not be settled by that unrelated turn.
    let next = app.finish(Ok(outcome("wrote part\nunmet: C1", StopReason::EndTurn)));
    assert!(
        matches!(next, Some(Command::Submit(ref text)) if text.contains("unrelated")),
        "the queued user prompt starts first, got {next:?}"
    );
    assert!(
        active_goal_state(&db, &session).is_some(),
        "the goal is still running while C1 is open"
    );

    // The unrelated turn reports success; it must not close the goal.
    let next = app.finish(Ok(outcome(
        "done with unrelated request\nunmet: none",
        StopReason::EndTurn,
    )));
    assert!(
        next.is_some(),
        "an unrelated reply must not silently complete the goal; expected the goal turn to continue, got None"
    );
    assert!(
        active_goal_state(&db, &session).is_some(),
        "unrelated queued turn cannot satisfy C1"
    );
}

fn shell_check(app: &mut App, cwd: &Path, exit_code: i32) {
    let outcome = CommandOutcome {
        command: "python3 check_handoff.py".to_owned(),
        cwd: cwd.to_path_buf(),
        exit_code: Some(exit_code),
        duration_ms: 4,
        stdout_bytes: 0,
        stderr_bytes: 12,
        stdout_truncated: false,
        stderr_truncated: false,
    };
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: "{\"command\":\"python3 check_handoff.py\"}".to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "check failed".to_owned(),
        is_error: false,
        execution: Some(outcome),
    });
}

fn local_edit(app: &mut App, root: &Path) {
    app.apply(AgentEvent::Mutation(FileMutation::new(
        &root.join("handoff.txt"),
        None,
        Some(b"READY\n"),
    )));
}

#[test]
fn g04_failed_or_stale_check_overrides_unmet_none() {
    // Trial A: edit, failed checker, then a self-reported success.
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();
    assert!(matches!(
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")]),
        Some(Command::Submit(_))
    ));
    local_edit(&mut app, temp.path());
    shell_check(&mut app, temp.path(), 1);
    let next = app.finish(Ok(outcome("done\nunmet: none", StopReason::EndTurn)));
    assert!(
        matches!(next, Some(Command::Submit(_))),
        "a failed check keeps the goal open and requests a fresh turn: {next:?}"
    );
    assert!(
        active_goal_state(&db, &session).is_some(),
        "the goal must not close on unmet: none after a failed checker"
    );
    let visible: String = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.contains("goal check failed (failed 1)"),
        "the failed check is visible in the recap: {visible}"
    );
    assert!(
        visible.contains("goal evidence: model report only")
            || visible.contains("goal check failed"),
        "the recap distinguishes claim from check: {visible}"
    );
    let _ = submit(&mut app, "/goal");
    let goal_recap = app
        .transcript
        .rows()
        .last()
        .map(|row| row.text.clone())
        .unwrap_or_default();
    assert!(
        goal_recap.contains("evidence: failed or stale check"),
        "the goal recap must not label a claim as verified: {goal_recap}"
    );
    let events = niki_session::SessionStore::open(&db)
        .expect("reopen")
        .goal_events(&niki_session::SessionId::from_text(&session), "g1")
        .expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.payload.contains("\"evidence\":\"failed\"")),
        "the settled goal event records the failed evidence: {events:?}"
    );

    // Trial B: a passing check followed by a later edit is stale.
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();
    assert!(matches!(
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")]),
        Some(Command::Submit(_))
    ));
    shell_check(&mut app, temp.path(), 0);
    local_edit(&mut app, temp.path());
    let next = app.finish(Ok(outcome("done\nunmet: none", StopReason::EndTurn)));
    assert!(
        matches!(next, Some(Command::Submit(_))),
        "a stale passing check cannot close the goal: {next:?}"
    );
    assert!(active_goal_state(&db, &session).is_some());
    let visible: String = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.contains("goal evidence is stale"),
        "stale evidence is visible: {visible}"
    );

    // Trial C: a fresh passing check after the last edit is verified.
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();
    assert!(matches!(
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")]),
        Some(Command::Submit(_))
    ));
    local_edit(&mut app, temp.path());
    shell_check(&mut app, temp.path(), 0);
    let next = app.finish(Ok(outcome("done\nunmet: none", StopReason::EndTurn)));
    assert!(
        next.is_none(),
        "a fresh passing check lets the goal close: {next:?}"
    );
    assert!(
        active_goal_state(&db, &session).is_none(),
        "the verified goal closes"
    );
    let visible = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.contains("goal evidence checked: `python3 check_handoff.py` exited 0"),
        "the passing check is visible: {visible}"
    );
}

#[test]
fn b01_busy_steering_never_sends_planner_marker_to_coder() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, _db) = app_with_store(temp.path());
    let Some(Command::Submit(_)) =
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")])
    else {
        panic!("starting a goal submits its first turn");
    };
    assert!(app.status.turn.is_busy(), "the goal turn is running");

    let marker = "@planner investigate the parser while coder streams";
    let variants = [
        ("enter", KeyModifiers::NONE, false),
        ("alt+enter", KeyModifiers::ALT, false),
        ("ctrl+enter", KeyModifiers::CONTROL, false),
        ("paste then enter", KeyModifiers::NONE, true),
    ];
    for (label, modifiers, pasted) in variants {
        set_draft(&mut app, "");
        if pasted {
            app.handle_paste(marker);
        } else {
            set_draft(&mut app, marker);
        }
        let command = app.handle_key(KeyEvent::new(KeyCode::Enter, modifiers));
        assert!(
            !matches!(&command, Some(Command::Steer(text)) if text.contains("@planner")),
            "{label}: a @planner marker was steered into the coder turn: {command:?}"
        );
        assert!(
            !matches!(&command, Some(Command::Submit(text)) if text.contains("@planner")),
            "{label}: a @planner marker was submitted to the coder turn: {command:?}"
        );
        assert!(
            command.is_none(),
            "{label}: an unavailable planner lane keeps the draft and returns no coder steer, got {command:?}"
        );
        assert!(
            app.queued().is_empty(),
            "{label}: the unavailable planner draft is not queued for the coder"
        );
        assert!(
            app.composer.text().contains("@planner"),
            "{label}: the unsent text stays recoverable in the composer"
        );
        let last = app
            .transcript
            .rows()
            .last()
            .map(|row| row.text.clone())
            .unwrap_or_default();
        assert!(
            last.contains("planner lane is not running"),
            "{label}: the notice names the unavailable lane: {last}"
        );
    }
}

#[test]
fn b02_duo_status_never_claims_activity_without_a_worker() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, _db) = app_with_store(temp.path());
    let command = submit(&mut app, "/duo");
    assert!(command.is_none());
    let rows = app.transcript.rows();
    let text = rows
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !text.contains("awake and investigating"),
        "with no goal and no planner worker, /duo must not claim activity: {text}"
    );
}

#[test]
fn g10_two_goals_get_distinct_ids_and_separate_history() {
    let temp = TempDir::new().expect("tempdir");
    let store = niki_session::SessionStore::open(temp.path().join("sessions.db")).expect("store");
    let session = store.create(temp.path()).expect("session");

    let mut coordinator = niki_tui_live::duo::GoalCoordinator::new();
    let (id_a, _) = coordinator
        .start(Some(&store), Some(&session), "goal A\nC1: a")
        .expect("start A")
        .expect("some");
    let done_a = outcome("done\nunmet: none", StopReason::EndTurn);
    let _ = coordinator.on_turn_finished(Some(&store), &Ok(done_a));

    let (id_b, _) = coordinator
        .start(Some(&store), Some(&session), "goal B\nC1: b")
        .expect("start B")
        .expect("some");

    assert_ne!(id_a, id_b, "each goal needs its own id within a session");
    let events_a = store.goal_events(&session, &id_a).expect("events A");
    let events_b = store.goal_events(&session, &id_b).expect("events B");
    assert!(
        events_a
            .iter()
            .all(|event| !event.payload.contains("goal B")),
        "goal A's event log must not contain goal B's start: {events_a:?}"
    );
    assert!(
        events_b
            .iter()
            .all(|event| !event.payload.contains("goal A")),
        "goal B's event log must not contain goal A's history: {events_b:?}"
    );
}

#[test]
fn g10_second_goal_starts_at_revision_one_and_rejects_stale_a_replies() {
    let temp = TempDir::new().expect("tempdir");
    let store = niki_session::SessionStore::open(temp.path().join("sessions.db")).expect("store");
    let session = store.create(temp.path()).expect("session");
    let mut coordinator = niki_tui_live::duo::GoalCoordinator::new();
    let (id_a, _) = coordinator
        .start(Some(&store), Some(&session), "goal A\nC1: a")
        .expect("start A")
        .expect("some");
    let (id_b, _) = coordinator
        .start(Some(&store), Some(&session), "goal B\nC1: b")
        .expect("start B")
        .expect("some");
    // A stale reply referring to goal A must not close goal B.
    let stale = outcome("goal A finished\nunmet: none", StopReason::EndTurn);
    let next = coordinator.on_turn_finished_tagged(Some(&store), &Ok(stale), &id_a, 1);
    assert!(
        next.is_none(),
        "a stale reply must not dispatch a continuation"
    );
    assert!(
        coordinator
            .last_error()
            .is_some_and(|error| error.contains("stale")),
        "the stale rejection is visible"
    );
    let active = store.active_goal(&session).expect("query");
    assert!(
        active.is_some(),
        "a stale reply must not close the current goal (ids {id_a} / {id_b})"
    );
    assert_eq!(
        active.expect("active").goal_id,
        id_b,
        "active goal after stale A reply remains B"
    );
}

#[test]
fn g11_append_fault_is_visible_and_blocks_dispatch() {
    let temp = TempDir::new().expect("tempdir");
    let db = temp.path().join("sessions.db");
    let store = niki_session::SessionStore::open(&db).expect("store");
    let session = store.create(temp.path()).expect("session");
    let mut coordinator = niki_tui_live::duo::GoalCoordinator::new();
    coordinator
        .start(Some(&store), Some(&session), "goal\nC1: c")
        .expect("start");

    // Fault the event append while the coordinator still holds the store.
    let other = rusqlite::Connection::open(&db).expect("second connection");
    other
        .execute("DROP TABLE goal_events", [])
        .expect("fault append");

    let outcome = outcome("still working\nunmet: C1", StopReason::EndTurn);
    let next = coordinator.on_turn_finished(Some(&store), &Ok(outcome));
    assert!(
        next.is_none(),
        "a failed event append must be visible and block further dispatch, got {next:?}"
    );
}

#[test]
fn g11_close_fault_leaves_no_silent_running_row() {
    let temp = TempDir::new().expect("tempdir");
    let db = temp.path().join("sessions.db");
    let store = niki_session::SessionStore::open(&db).expect("store");
    let session = store.create(temp.path()).expect("session");
    let mut coordinator = niki_tui_live::duo::GoalCoordinator::new();
    coordinator
        .start(Some(&store), Some(&session), "goal\nC1: c")
        .expect("start");

    // Fault the close write: the UPDATE on goals aborts.
    let other = rusqlite::Connection::open(&db).expect("second connection");
    other
        .execute_batch(
            "CREATE TRIGGER fail_close BEFORE UPDATE ON goals \
             BEGIN SELECT RAISE(ABORT, 'close write failed'); END;",
        )
        .expect("fault close");

    let outcome = outcome("done\nunmet: none", StopReason::EndTurn);
    let next = coordinator.on_turn_finished(Some(&store), &Ok(outcome));
    let stored_active = store.active_goal(&session).expect("active query").is_some();
    assert!(next.is_none(), "a finished goal closes: {next:?}");
    assert_eq!(
        coordinator.active(),
        stored_active,
        "a failed close must stay visible in memory while the running row remains (memory active: {}, stored active: {stored_active})",
        coordinator.active()
    );
}

#[test]
fn g11_reservation_fault_blocks_dispatch_settles_spend_and_reopens_cleanly() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let session = app.session_id().expect("session").to_owned();

    // A normal goal turn writes its reservation before the submit escapes.
    assert!(matches!(
        start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")]),
        Some(Command::Submit(_))
    ));
    let sid = niki_session::SessionId::from_text(&session);
    let store = niki_session::SessionStore::open(&db).expect("reopen store");
    let goal_id = store
        .active_goal(&sid)
        .expect("active query")
        .expect("active goal")
        .goal_id;
    let reserved = store
        .outstanding_goal_reservations(&sid, &goal_id)
        .expect("reservations");
    assert_eq!(
        reserved.len(),
        1,
        "the first request reserves before dispatch: {reserved:?}"
    );
    let first_request = reserved[0].0.clone();

    // Fault the next reservation write; the continuation must not dispatch.
    let other = rusqlite::Connection::open(&db).expect("second connection");
    other
        .execute_batch(
            "CREATE TRIGGER fail_reservation BEFORE INSERT ON goal_requests \
             BEGIN SELECT RAISE(ABORT, 'reservation write failed'); END;",
        )
        .expect("fault reservation");
    let next = app.finish(Ok(outcome("wrote part\nunmet: C1", StopReason::EndTurn)));
    assert!(
        next.is_none(),
        "a failed reservation must block the paid continuation: {next:?}"
    );
    let visible: String = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.contains("token reservation was not saved")
            && visible.contains("no paid request was sent"),
        "the fault and the blocked dispatch are visible: {visible}"
    );

    // The completed first request settled, and the failed reservation left no row.
    let reopened = niki_session::SessionStore::open(&db).expect("reopen store");
    let outstanding = reopened
        .outstanding_goal_reservations(&sid, &goal_id)
        .expect("reservations after fault");
    assert!(
        outstanding.is_empty(),
        "no reservation stays open after settlement and the failed write: {outstanding:?}"
    );
    let state: String = other
        .query_row(
            "SELECT state FROM goal_requests WHERE session_id = ?1 AND goal_id = ?2 AND request_id = ?3",
            rusqlite::params![sid.as_str(), &goal_id, &first_request],
            |row| row.get(0),
        )
        .expect("first request row");
    assert_eq!(state, "spent", "the completed request is settled");

    // Reopen: the stale running row is recovered for a person, never restarted.
    let mut recovered = niki_tui_live::duo::GoalCoordinator::new();
    let record = recovered
        .recover(Some(&reopened), Some(&sid))
        .expect("recover");
    assert!(
        record.is_some(),
        "the running goal from the faulted process is recovered"
    );
    assert!(
        recovered.resume_command().is_none(),
        "a recovered goal must not dispatch paid work automatically"
    );
    assert!(
        reopened.active_goal(&sid).expect("active query").is_none(),
        "recovery closes the stale running row"
    );
}

#[test]
fn g11_reservation_fault_before_first_dispatch_leaves_no_request() {
    let temp = TempDir::new().expect("tempdir");
    let (mut app, db) = app_with_store(temp.path());
    let other = rusqlite::Connection::open(&db).expect("second connection");
    other
        .execute_batch(
            "CREATE TRIGGER fail_reservation BEFORE INSERT ON goal_requests \
             BEGIN SELECT RAISE(ABORT, 'reservation write failed'); END;",
        )
        .expect("fault reservation");

    let next = start_goal(&mut app, "write handoff", &[("C1", "handoff.txt exists")]);
    assert!(
        next.is_none(),
        "a first-turn reservation fault must not emit a paid request: {next:?}"
    );
    assert!(
        !app.status.turn.is_busy(),
        "no turn starts when its reservation cannot be saved"
    );
    let visible: String = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.contains("goal turn not dispatched")
            && visible.contains("no paid request was sent"),
        "the blocked first dispatch is visible: {visible}"
    );
    let count: i64 = other
        .query_row("SELECT COUNT(*) FROM goal_requests", [], |row| row.get(0))
        .expect("request count");
    assert_eq!(
        count, 0,
        "no reservation row exists for the blocked dispatch"
    );
}
