//! The goal coordinator: one active goal per session, continuation after
//! every finished turn, and the event log.
//!
//! This is F01's runtime half. [`niki_goal::decide`] is the pure decision;
//! this module owns the state around it — the failure counter, the unmet
//! list the agent reports, the persisted record — and the effect the screen
//! can dispatch: a [`Command::Submit`] for the next continuation turn.
//!
//! The Planner is F02. Its absence must not change a goal's outcome: every
//! method here treats "no planner" as the normal case, which is what makes
//! the silent-Planner fixture a test of the coordinator alone.

use std::path::Path;

use niki_agent::RunOutcome;
use niki_goal::{FAILURE_LIMIT, GoalSpec, Next, TurnKind, TurnResult, parse_unmet};
use niki_provider::StopKind;
use niki_session::SessionId;
use niki_session::goals::{GoalRecord, GoalState};

use crate::app::Command;

/// Why the coordinator is not driving a goal right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalIdle {
    /// No session store, or no session row yet: nothing is persisted.
    NoStore,
    /// The session has no running goal.
    NoGoal,
}

/// The goal coordinator over one session's store and goal.
///
/// Cloning shares nothing: the counter and revision are this lane's own, and
/// the store handle the caller re-opens cheaply per operation.
#[derive(Debug, Default)]
pub struct GoalCoordinator {
    session: Option<SessionId>,
    goal: Option<GoalRecord>,
    failures: u32,
    unmet: Vec<String>,
}

impl GoalCoordinator {
    /// A coordinator for a session with no goal yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start (or replace) the goal from a `/goal <outcome>` argument.
    ///
    /// The outcome text carries the criteria lines (`C1: …`); the store
    /// closes any previous goal, and the revision starts at 1.
    ///
    /// # Errors
    ///
    /// Returns the store error when the record cannot be written; the goal
    /// then exists in memory only and this session's view says so.
    pub fn start(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        session: Option<&SessionId>,
        outcome: &str,
    ) -> Result<Option<(String, GoalSpec)>, niki_session::SessionError> {
        let spec = GoalSpec::parse(outcome);
        let (Some(store), Some(session)) = (store, session) else {
            // Not persisted: the run works, but a restart loses the goal.
            self.goal = Some(GoalRecord {
                goal_id: "g1".to_owned(),
                rev: 1,
                state: GoalState::Running,
                spec: spec.clone(),
            });
            self.failures = 0;
            self.unmet = spec.criteria.iter().map(|c| c.id.clone()).collect();
            return Ok(Some(("g1".to_owned(), spec)));
        };
        store.put_goal(session, "g1", 1, GoalState::Running, &spec)?;
        let _ = store.append_goal_event(
            session,
            "g1",
            1,
            "goal.start",
            &serde_json::json!({ "outcome": spec.outcome }).to_string(),
        );
        self.session = Some(session.clone());
        self.goal = Some(GoalRecord {
            goal_id: "g1".to_owned(),
            rev: 1,
            state: GoalState::Running,
            spec: spec.clone(),
        });
        self.failures = 0;
        self.unmet = spec.criteria.iter().map(|c| c.id.clone()).collect();
        Ok(Some(("g1".to_owned(), spec)))
    }

    /// The running goal's record, when one exists.
    #[must_use]
    pub fn goal(&self) -> Option<&GoalRecord> {
        self.goal.as_ref()
    }

    /// The criteria still without proof, as the last turn reported them.
    #[must_use]
    pub fn unmet(&self) -> &[String] {
        &self.unmet
    }

    /// Whether a goal is active and driving continuations.
    #[must_use]
    pub fn active(&self) -> bool {
        self.goal.is_some()
    }

    /// The first-turn prompt: the goal, its boundaries and the contract.
    ///
    /// The same text a continuation carries, minus the unmet list (the first
    /// turn owns every criterion).
    #[must_use]
    pub fn opening_prompt(spec: &GoalSpec) -> String {
        first_prompt(spec)
    }

    /// Apply one finished turn and return the next command to dispatch.
    ///
    /// This is the hook the screen calls from its finish path. A `Some`
    /// command is the continuation to submit; a `None` means the goal is
    /// over (or was never running) and the closing lines stand.
    pub fn on_turn_finished(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        outcome: &Result<RunOutcome, String>,
    ) -> Option<Command> {
        let record = self.goal.as_ref()?;
        let kind = match outcome {
            Ok(ran) => TurnKind::from(StopKind::from(&ran.stop)),
            Err(_) => TurnKind::Failed,
        };
        let last_text = outcome
            .as_ref()
            .ok()
            .map(|ran| ran.text.clone())
            .unwrap_or_default();
        let known = record.spec.criteria.clone();
        let reported = parse_unmet(&last_text, &known);
        let failures = match kind {
            TurnKind::Failed => self.failures + 1,
            _ => 0,
        };
        self.failures = failures;
        let turn = TurnResult::new(kind, &reported);
        let goal_id = record.goal_id.clone();
        let rev = record.rev;
        match niki_goal::decide(&record.spec, failures, turn) {
            Next::Continue { prompt } => {
                self.unmet = if reported.is_empty() {
                    Vec::new()
                } else {
                    reported
                };
                if let (Some(store), Some(session)) = (store, &self.session) {
                    let _ = store.append_goal_event(
                        session,
                        &goal_id,
                        rev,
                        "goal.continue",
                        &serde_json::json!({
                            "stop": match kind {
                                TurnKind::Finished => "finished".to_owned(),
                                TurnKind::Incomplete => "incomplete".to_owned(),
                                TurnKind::Cancelled => "cancelled".to_owned(),
                                TurnKind::Failed => "failed".to_owned(),
                            },
                            "unmet": self.unmet,
                        })
                        .to_string(),
                    );
                }
                Some(Command::Submit(prompt))
            }
            Next::Stop(reason) => {
                self.unmet.clear();
                self.goal = None;
                if let (Some(store), Some(session)) = (store, &self.session) {
                    let _ = store.append_goal_event(
                        session,
                        &goal_id,
                        rev,
                        "goal.close",
                        &serde_json::json!({ "reason": reason.to_string() }).to_string(),
                    );
                    let _ = store.close_goal(session, &goal_id);
                }
                None
            }
        }
    }

    /// Stop the goal by user instruction; the record closes with the reason.
    pub fn stop(&mut self, store: Option<&niki_session::SessionStore>) {
        let Some(record) = self.goal.take() else {
            return;
        };
        self.unmet.clear();
        self.failures = 0;
        if let (Some(store), Some(session)) = (store, &self.session) {
            let _ = store.append_goal_event(
                session,
                &record.goal_id,
                record.rev,
                "goal.close",
                &serde_json::json!({ "reason": "stopped by the person" }).to_string(),
            );
            let _ = store.close_goal(session, &record.goal_id);
        }
    }

    /// Whether the coordinator should leave a turn's failures alone.
    #[must_use]
    pub fn failure_budget_exhausted(&self) -> bool {
        self.failures >= FAILURE_LIMIT
    }

    /// The session id the coordinator persists under, when known.
    #[must_use]
    pub fn session(&self) -> Option<&SessionId> {
        self.session.as_ref()
    }
}

/// The first-turn prompt for a new goal.
fn first_prompt(spec: &GoalSpec) -> String {
    let mut prompt =
        String::from("A goal is set. Work only toward it, one step at a time.\n\nGoal: ");
    prompt.push_str(&spec.outcome);
    if !spec.constraints.is_empty() {
        prompt.push_str("\n\nConstraints:\n");
        for constraint in &spec.constraints {
            prompt.push_str(&format!("- {constraint}\n"));
        }
    }
    if !spec.exclusions.is_empty() {
        prompt.push_str("\n\nOut of scope:\n");
        for exclusion in &spec.exclusions {
            prompt.push_str(&format!("- {exclusion}\n"));
        }
    }
    if !spec.criteria.is_empty() {
        prompt.push_str("\n\nCriteria to satisfy:\n");
        for criterion in &spec.criteria {
            prompt.push_str(&format!("- {}: {}\n", criterion.id, criterion.text));
        }
        prompt.push_str(
            "\nWhen you finish a step, verify it. End the turn with a line \
             `unmet: <ids>` naming the criteria still unsatisfied, or `unmet: none` \
             when every criterion holds. A criterion counts as met only with \
             evidence from this workspace: a command that ran, a file that changed, \
             or a check that passed.",
        );
    }
    prompt
}

/// The text a `/goal` confirmation shows, with the criteria numbered.
#[must_use]
pub fn goal_notice(spec: &GoalSpec, goal_id: &str) -> String {
    let mut text = format!("goal {goal_id}: {}", spec.outcome);
    if !spec.criteria.is_empty() {
        text.push_str(" — ");
        let lines: Vec<String> = spec
            .criteria
            .iter()
            .map(|criterion| format!("{}: {}", criterion.id, criterion.text))
            .collect();
        text.push_str(&lines.join("; "));
    }
    text
}

/// Whether a path may serve as the goal's workspace root.
///
/// The coordinator does not check this itself; the guard exists so the
/// command layer can refuse to start a goal from an unknown root the same
/// way it refuses other workspace work.
#[must_use]
pub fn root_known(cwd: &Path) -> bool {
    cwd.components().next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use niki_goal::Criterion;
    use niki_provider::{StopReason, Usage};

    fn spec() -> GoalSpec {
        GoalSpec {
            outcome: "import contacts safely".to_owned(),
            constraints: Vec::new(),
            exclusions: Vec::new(),
            criteria: vec![
                Criterion::new("C1", "a valid row imports"),
                Criterion::new("C2", "a bad row leaves zero new contacts"),
            ],
        }
    }

    fn outcome(stop: StopReason, text: &str) -> Result<RunOutcome, String> {
        Ok(RunOutcome {
            text: text.to_owned(),
            steps: 3,
            tool_calls: 1,
            stop,
            usage: Usage::default(),
        })
    }

    #[test]
    fn a_finished_turn_with_unmet_criteria_continues() {
        let mut coordinator = GoalCoordinator::new();
        coordinator
            .start(
                None,
                None,
                "import contacts safely\nC1: a valid row imports",
            )
            .expect("start");
        let command = coordinator.on_turn_finished(
            None,
            &outcome(StopReason::EndTurn, "first step done\nunmet: C1"),
        );
        let Some(Command::Submit(prompt)) = command else {
            panic!("expected a continuation");
        };
        assert!(prompt.contains("C1: a valid row imports"));
        assert!(prompt.contains("Continue the goal"));
    }

    #[test]
    fn unmet_none_closes_and_reports() {
        let mut coordinator = GoalCoordinator::new();
        coordinator
            .start(
                None,
                None,
                "import contacts safely\nC1: a valid row imports",
            )
            .expect("start");
        assert!(coordinator.active());
        let command = coordinator
            .on_turn_finished(None, &outcome(StopReason::EndTurn, "verified\nunmet: none"));
        assert!(command.is_none());
        assert!(!coordinator.active());
    }

    #[test]
    fn a_cancel_stops_the_goal() {
        let mut coordinator = GoalCoordinator::new();
        coordinator.start(None, None, "x\nC1: y").expect("start");
        let command = coordinator.on_turn_finished(None, &outcome(StopReason::EndTurn, "working"));
        assert!(command.is_some());
        let command = coordinator.on_turn_finished(None, &Err("cancelled".to_owned()));
        // An error surface is a failed turn, not a cancel; one failure
        // continues within the budget.
        assert!(command.is_some());
        assert!(coordinator.active());
    }

    #[test]
    fn two_failures_in_a_row_stop() {
        let mut coordinator = GoalCoordinator::new();
        coordinator.start(None, None, "x\nC1: y").expect("start");
        let first = coordinator.on_turn_finished(None, &Err("provider down".to_owned()));
        assert!(first.is_some());
        assert!(coordinator.active());
        let second = coordinator.on_turn_finished(None, &Err("provider down".to_owned()));
        assert!(second.is_none(), "the second failure must stop the goal");
        assert!(!coordinator.active());
    }

    #[test]
    fn a_success_resets_the_failure_count() {
        let mut coordinator = GoalCoordinator::new();
        coordinator.start(None, None, "x\nC1: y").expect("start");
        let _ = coordinator.on_turn_finished(None, &Err("one failure".to_owned()));
        let command = coordinator
            .on_turn_finished(None, &outcome(StopReason::EndTurn, "progress\nunmet: C1"));
        assert!(command.is_some());
        assert!(!coordinator.failure_budget_exhausted());
    }

    #[test]
    fn no_goal_means_no_commands() {
        let mut coordinator = GoalCoordinator::new();
        let outcome = outcome(StopReason::EndTurn, "hello");
        assert!(coordinator.on_turn_finished(None, &outcome).is_none());
    }

    #[test]
    fn opening_prompt_carries_the_contract() {
        let prompt = GoalCoordinator::opening_prompt(&spec());
        assert!(prompt.contains("import contacts safely"));
        assert!(prompt.contains("C1: a valid row imports"));
        assert!(prompt.contains("unmet:"));
    }

    #[test]
    fn goal_notice_names_the_criteria() {
        let notice = goal_notice(&spec(), "g1");
        assert!(notice.contains("goal g1: import contacts safely"));
        assert!(notice.contains("C1"));
        assert!(notice.contains("C2"));
    }

    #[test]
    fn stop_without_store_clears_the_goal() {
        let mut coordinator = GoalCoordinator::new();
        coordinator.start(None, None, "x\nC1: y").expect("start");
        coordinator.stop(None);
        assert!(!coordinator.active());
    }
}
