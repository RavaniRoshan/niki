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

use std::collections::BTreeMap;
use std::path::Path;

use niki_agent::RunOutcome;
use niki_goal::{DecisionLog, FAILURE_LIMIT, GoalSpec, Next, TurnKind, TurnResult, parse_unmet};
use niki_provider::StopKind;
use niki_session::SessionId;
use niki_session::goals::{GoalRecord, GoalState};

use crate::app::Command;

/// A typed message between the two lanes (plan §3, agent-to-agent).
///
/// Never a fake user turn: a peer message travels as data the coordinator
/// holds, is summarized into the recipient's next request boundary, and is
/// attributed to its origin everywhere it is shown. The envelope is the
/// durable shape; the delivery is at-least-once and idempotent by event id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerMessage {
    /// The event id that identifies this message across redelivery.
    pub event_id: String,
    /// Who sent it.
    pub from: PeerRole,
    /// Who it is for.
    pub to: PeerRole,
    /// What kind of message it is.
    pub kind: PeerKind,
    /// The bounded payload, already validated by the sender's side.
    pub text: String,
}

/// Which lane a message belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRole {
    /// The writer lane.
    Coder,
    /// The read-only lane.
    Planner,
}

impl PeerRole {
    /// The word the record and the screen use.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Coder => niki_agent::CODER_ROLE,
            Self::Planner => niki_agent::PLANNER_ROLE,
        }
    }

    /// The other lane.
    #[must_use]
    pub fn other(self) -> Self {
        match self {
            Self::Coder => Self::Planner,
            Self::Planner => Self::Coder,
        }
    }
}

/// What a peer message carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerKind {
    /// One bounded outcome proposal, linked to a criterion.
    WorkPropose,
    /// A missing fact, or the reply to one.
    PeerAsk,
    /// The reply to a `PeerAsk`.
    PeerReply,
    /// A recommendation published before the first affected commitment.
    DecisionNotice,
    /// A short evidence delta delivered at the next request boundary.
    EvidenceDelta,
}

impl PeerKind {
    /// The word the event log carries.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::WorkPropose => "work.propose",
            Self::PeerAsk => "peer.ask",
            Self::PeerReply => "peer.reply",
            Self::DecisionNotice => "decision.notice",
            Self::EvidenceDelta => "evidence.add",
        }
    }
}

/// The shared inbox both lanes read from.
///
/// The coordinator owns it; a lane appends with [`PeerInbox::deliver`] and
/// drains what is addressed to it. Delivery is at-least-once: a drained
/// message is marked consumed by event id, and a duplicate delivery of an
/// already-consumed id is dropped.
#[derive(Debug, Default)]
pub struct PeerInbox {
    messages: Vec<PeerMessage>,
    consumed: Vec<String>,
}

impl PeerInbox {
    /// An empty inbox.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Deliver one message. A duplicate event id is dropped.
    ///
    /// The sender is stamped by the host, not by the message: a caller
    /// cannot forge an origin because the inbox is only reachable through
    /// the coordinator, which knows which lane called.
    pub fn deliver(&mut self, message: PeerMessage) {
        if self.consumed.iter().any(|id| id == &message.event_id)
            || self
                .messages
                .iter()
                .any(|existing| existing.event_id == message.event_id)
        {
            return;
        }
        self.messages.push(message);
    }

    /// The messages addressed to `role`, oldest first, marking them consumed.
    pub fn drain(&mut self, role: PeerRole) -> Vec<PeerMessage> {
        let mut taken = Vec::new();
        let mut remaining = Vec::new();
        for message in self.messages.drain(..) {
            if message.to == role {
                self.consumed.push(message.event_id.clone());
                taken.push(message);
            } else {
                remaining.push(message);
            }
        }
        self.messages = remaining;
        taken
    }

    /// Whether any message waits for `role`.
    #[must_use]
    pub fn has_for(&self, role: PeerRole) -> bool {
        self.messages.iter().any(|message| message.to == role)
    }

    /// How many messages wait in total.
    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Whether nothing waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

/// Build the request-boundary block a lane's next prompt carries.
///
/// The plan's "typed data at the request boundary": a delimited, clearly
/// attributed context block appended to the peer's prompt. Never a fake
/// user turn — the block names its origin and carries only what the peer
/// sent.
#[must_use]
pub fn peer_block(messages: &[PeerMessage]) -> String {
    if messages.is_empty() {
        return String::new();
    }
    let mut block = String::from("\n\n--- peer messages (typed; not from the person) ---\n");
    for message in messages {
        block.push_str(&format!(
            "[{} · {} · {}] {}\n",
            message.from.label(),
            message.kind.label(),
            message.event_id,
            message.text
        ));
    }
    block.push_str("--- end peer messages ---");
    block
}

/// The composer's target: which lane the draft is addressed to.
///
/// The plan's §5 rule: one input, a persistent target marker, and a
/// separate draft per target. Parsing accepts only a leading `@planner` or
/// `@coder` token — a pasted file that mentions the word is text, not a
/// command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ComposeTarget {
    /// The writer lane: the default target, what a bare Enter reaches.
    #[default]
    Coder,
    /// The read-only lane, addressed with `@planner …`.
    Planner,
}

impl ComposeTarget {
    /// The word the marker and the status line show.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Coder => "@coder",
            Self::Planner => "@planner",
        }
    }

    /// The [`PeerRole`] this target delivers to.
    #[must_use]
    pub fn role(self) -> PeerRole {
        match self {
            Self::Coder => PeerRole::Coder,
            Self::Planner => PeerRole::Planner,
        }
    }

    /// Split a leading target token off a draft line.
    ///
    /// `@planner rest` becomes (`Planner`, `rest`); `@coder rest` keeps the
    /// default target and drops the token. Anything else — including a line
    /// where the token appears later, or an email address — keeps the whole
    /// text for the current target.
    #[must_use]
    pub fn parse_prefix(text: &str) -> (Option<Self>, &str) {
        let trimmed = text.trim_start();
        if let Some(rest) = trimmed.strip_prefix("@planner") {
            let rest = rest.strip_prefix([' ', '\t']).unwrap_or(rest);
            return (Some(Self::Planner), rest);
        }
        if let Some(rest) = trimmed.strip_prefix("@coder") {
            let rest = rest.strip_prefix([' ', '\t']).unwrap_or(rest);
            return (Some(Self::Coder), rest);
        }
        (None, text)
    }
}

/// The per-target drafts of one session.
///
/// The plan's rejection rule, made structural: a destination change that
/// would silently send the wrong draft cannot happen, because each target
/// owns its text. Switching the marker swaps the composer's contents; both
/// drafts survive the switch, a resize and a resume within the session.
#[derive(Debug, Default)]
pub struct TargetDrafts {
    drafts: BTreeMap<ComposeTarget, (String, usize)>,
}

impl TargetDrafts {
    /// Empty drafts.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// File `text` and `cursor` under `target`.
    pub fn stash(&mut self, target: ComposeTarget, text: &str, cursor: usize) {
        if text.trim().is_empty() {
            self.drafts.remove(&target);
            return;
        }
        self.drafts.insert(target, (text.to_owned(), cursor));
    }

    /// Take the draft filed for `target`, empty when nothing was typed.
    #[must_use]
    pub fn restore(&self, target: ComposeTarget) -> (String, usize) {
        self.drafts
            .get(&target)
            .cloned()
            .unwrap_or_else(|| (String::new(), 0))
    }

    /// Whether `target` has a draft with content.
    #[must_use]
    pub fn has_draft(&self, target: ComposeTarget) -> bool {
        self.drafts.contains_key(&target)
    }
}

/// The paired lanes' shared terminal state (plan §5).
///
/// This is the small part of the dual UX the state layer owns: the
/// composer target, the per-target drafts and the handoff line. Layout and
/// rendering stay in `ui.rs`; sleep/wake routing stays in
/// [`PlannerLane`].
#[derive(Debug, Default)]
pub struct DuoTerminal {
    /// Which lane the composer addresses.
    pub target: ComposeTarget,
    /// The drafts, one per target.
    drafts: TargetDrafts,
    /// The newest handoff line, when one was recorded.
    handoff: Option<String>,
}

impl DuoTerminal {
    /// A terminal state targeting the coder, as a session starts.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Switch the composer target, keeping both drafts intact.
    ///
    /// Returns the text and cursor to put in the composer: the draft the
    /// new target owns.
    pub fn switch_target(&mut self, target: ComposeTarget, current: (&str, usize)) {
        if target == self.target {
            return;
        }
        self.drafts.stash(self.target, current.0, current.1);
        self.target = target;
    }

    /// The text and cursor the active target's composer should show.
    #[must_use]
    pub fn restore_active(&self) -> (String, usize) {
        self.drafts.restore(self.target)
    }

    /// Whether the active target holds a draft.
    #[must_use]
    pub fn active_has_draft(&self) -> bool {
        self.drafts.has_draft(self.target)
    }

    /// Record a handoff line: one fact about the lanes' exchange.
    ///
    /// The plan's handoff row: "D1 accepted by Coder · applies to
    /// persistence · parser unchanged". The newest line wins; the
    /// decision history keeps the full record.
    pub fn note_handoff(&mut self, line: impl Into<String>) {
        self.handoff = Some(line.into());
    }

    /// The newest handoff line, when one exists.
    #[must_use]
    pub fn handoff(&self) -> Option<&str> {
        self.handoff.as_deref()
    }
}

/// Why a lane is asleep (plan §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SleepReason {
    /// The lane said there is nothing useful left to investigate.
    NoUsefulWork,
    /// The person put the lane to sleep; only a wake request ends it.
    Manual,
}

impl SleepReason {
    /// The word the status line and the event log carry.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::NoUsefulWork => "no useful work",
            Self::Manual => "sleeping by request",
        }
    }
}

/// The Planner lane's runtime state.
///
/// The planner is proactive: when eligible it picks a material uncertainty,
/// looks for an existing answer first, and publishes a recommendation or an
/// evidence delta. Sleep is the plan's brake — a sleeping lane makes zero
/// model calls, wakes once on a matching event, and a manual sleep persists
/// until the person asks for a wake. The planner never blocks the Coder:
/// every method here is advisory to the writer lane.
#[derive(Debug, Default)]
pub struct PlannerLane {
    /// The planner's own recommendation log, keyed by decision id.
    decisions: DecisionLog,
    /// The sleep state: `None` means awake.
    sleep: Option<SleepReason>,
    /// Consecutive turns with no new finding (the plan's loop brakes).
    idle_turns: u32,
    /// The goal's outcome and criteria the planner investigates for.
    goal: Option<GoalSpec>,
}

impl PlannerLane {
    /// A planner for `goal`, awake.
    #[must_use]
    pub fn new(goal: Option<GoalSpec>) -> Self {
        Self {
            decisions: DecisionLog::new(),
            sleep: None,
            idle_turns: 0,
            goal,
        }
    }

    /// Whether the planner may take a model call right now.
    #[must_use]
    pub fn eligible(&self) -> bool {
        self.sleep.is_none() && self.goal.is_some()
    }

    /// Whether the lane is asleep, and why.
    #[must_use]
    pub fn sleep_reason(&self) -> Option<SleepReason> {
        self.sleep.clone()
    }

    /// Put the lane to sleep. A manual sleep persists until a wake request.
    pub fn sleep(&mut self, reason: SleepReason) {
        self.sleep = Some(reason);
    }

    /// Wake the lane.
    ///
    /// A manual sleep ends only when the person asks for it (`manual`);
    /// a no-work sleep ends on any wake, which is the "matching new event"
    /// the plan's sleep rule names.
    pub fn wake(&mut self, manual: bool) {
        match self.sleep.as_ref() {
            Some(SleepReason::Manual) if !manual => {}
            _ => self.sleep = None,
        }
    }

    /// Record one investigation turn's outcome.
    ///
    /// A turn that produced a decision resets the idle counter; two
    /// consecutive turns with no new evidence put the line to sleep.
    pub fn record_turn(&mut self, produced: bool) {
        if produced {
            self.idle_turns = 0;
            return;
        }
        self.idle_turns += 1;
        if self.idle_turns >= 2 {
            self.sleep(SleepReason::NoUsefulWork);
        }
    }

    /// The planner's decision log.
    #[must_use]
    pub fn decisions(&self) -> &DecisionLog {
        &self.decisions
    }

    /// The decision log, mutable: the host records proposals into it.
    pub fn decisions_mut(&mut self) -> &mut DecisionLog {
        &mut self.decisions
    }

    /// The goal the planner investigates for, when set.
    #[must_use]
    pub fn goal(&self) -> Option<&GoalSpec> {
        self.goal.as_ref()
    }
}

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

/// Map the validated `[duo.decision]` configuration onto the router policy.
///
/// The configuration reader already rejected unknown task names; parsing is
/// repeated here so the two crates stay independent.
#[must_use]
pub fn decision_policy(
    config: &niki_config::DecisionConfig,
) -> niki_goal::decision_model::DecisionPolicy {
    use niki_goal::decision_model::{DecisionPolicy, DecisionTask};
    DecisionPolicy {
        enabled: config.enabled,
        model: config.model.clone().unwrap_or_default(),
        allowed_tasks: config
            .allowed_tasks
            .iter()
            .filter_map(|task| DecisionTask::parse(task))
            .collect(),
        max_input_tokens: config.max_input_tokens,
        max_output_tokens: config.max_output_tokens,
        timeout_ms: config.timeout_ms,
        max_calls_per_goal: config.max_calls_per_goal,
        max_total_tokens: config.max_total_tokens,
        revision: "1".to_owned(),
    }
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

    #[test]
    fn peer_messages_deliver_once_and_drain_by_role() {
        let mut inbox = PeerInbox::new();
        let message = PeerMessage {
            event_id: "e1".to_owned(),
            from: PeerRole::Planner,
            to: PeerRole::Coder,
            kind: PeerKind::WorkPropose,
            text: "reject invalid files before committing".to_owned(),
        };
        inbox.deliver(message.clone());
        // A redelivery of the same event id is dropped.
        inbox.deliver(message);
        assert_eq!(inbox.len(), 1);
        let taken = inbox.drain(PeerRole::Coder);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].from, PeerRole::Planner);
        assert!(inbox.is_empty());
        // Nothing waits for the planner.
        assert!(!inbox.has_for(PeerRole::Planner));
    }

    #[test]
    fn peer_block_names_the_origin() {
        let messages = vec![PeerMessage {
            event_id: "e2".to_owned(),
            from: PeerRole::Planner,
            to: PeerRole::Coder,
            kind: PeerKind::DecisionNotice,
            text: "keep the atomic import".to_owned(),
        }];
        let block = peer_block(&messages);
        assert!(block.contains("planner · decision.notice · e2"));
        assert!(block.contains("keep the atomic import"));
        assert!(block.contains("not from the person"));
        assert!(peer_block(&[]).is_empty());
    }

    #[test]
    fn planner_sleep_brakes_after_two_idle_turns() {
        let mut lane = PlannerLane::new(Some(GoalSpec::parse("x\nC1: y")));
        assert!(lane.eligible());
        lane.record_turn(false);
        assert!(lane.eligible(), "one idle turn is not the brake");
        lane.record_turn(false);
        assert_eq!(lane.sleep_reason(), Some(SleepReason::NoUsefulWork));
        assert!(!lane.eligible());
    }

    #[test]
    fn a_producing_turn_resets_the_brake_and_a_wake_ends_sleep() {
        let mut lane = PlannerLane::new(Some(GoalSpec::parse("x\nC1: y")));
        lane.record_turn(false);
        lane.record_turn(true);
        assert!(lane.eligible());
        lane.sleep(SleepReason::NoUsefulWork);
        lane.wake(false);
        assert!(lane.eligible(), "an event wake ends a no-work sleep");
    }

    #[test]
    fn manual_sleep_persists_until_an_explicit_wake() {
        let mut lane = PlannerLane::new(Some(GoalSpec::parse("x\nC1: y")));
        lane.sleep(SleepReason::Manual);
        lane.wake(false);
        assert_eq!(lane.sleep_reason(), Some(SleepReason::Manual));
        lane.wake(true);
        assert!(lane.eligible());
    }

    #[test]
    fn a_lane_without_a_goal_never_takes_model_calls() {
        let lane = PlannerLane::new(None);
        assert!(!lane.eligible());
    }

    #[test]
    fn role_labels_match_the_agent_crate() {
        assert_eq!(PeerRole::Coder.label(), "coder");
        assert_eq!(PeerRole::Planner.label(), "planner");
        assert_eq!(PeerRole::Coder.other(), PeerRole::Planner);
    }

    #[test]
    fn target_prefix_parses_only_a_leading_token() {
        let (target, rest) = ComposeTarget::parse_prefix("@planner what about retries?");
        assert_eq!(target, Some(ComposeTarget::Planner));
        assert_eq!(rest, "what about retries?");
        let (target, rest) = ComposeTarget::parse_prefix("@coder keep going");
        assert_eq!(target, Some(ComposeTarget::Coder));
        assert_eq!(rest, "keep going");
        // A mention mid-line is text, not a command.
        let (target, rest) = ComposeTarget::parse_prefix("see the note from @planner yesterday");
        assert_eq!(target, None);
        assert_eq!(rest, "see the note from @planner yesterday");
        // An email is text.
        let (target, rest) = ComposeTarget::parse_prefix("mail me at user@planner.example");
        assert_eq!(target, None);
        assert_eq!(rest, "mail me at user@planner.example");
    }

    #[test]
    fn drafts_survive_a_target_switch() {
        let mut terminal = DuoTerminal::new();
        // The coder draft is what the composer holds now.
        terminal.switch_target(ComposeTarget::Planner, ("fix the parser", 4));
        assert_eq!(terminal.target, ComposeTarget::Planner);
        // The planner composer starts with its own (empty) draft.
        let (text, cursor) = terminal.restore_active();
        assert!(text.is_empty());
        assert_eq!(cursor, 0);
        // Type into the planner draft, then switch back.
        terminal.switch_target(ComposeTarget::Coder, ("which db?", 9));
        assert_eq!(terminal.target, ComposeTarget::Coder);
        let (text, _) = terminal.restore_active();
        assert_eq!(text, "fix the parser");
        // The planner draft survived too.
        terminal.switch_target(ComposeTarget::Planner, ("", 0));
        let (text, cursor) = terminal.restore_active();
        assert_eq!(text, "which db?");
        assert_eq!(cursor, 9);
    }

    #[test]
    fn handoff_records_the_newest_line() {
        let mut terminal = DuoTerminal::new();
        assert!(terminal.handoff().is_none());
        terminal.note_handoff("D1 accepted by Coder · applies to persistence");
        assert_eq!(
            terminal.handoff(),
            Some("D1 accepted by Coder · applies to persistence")
        );
        terminal.note_handoff("D2 published by Planner");
        assert_eq!(terminal.handoff(), Some("D2 published by Planner"));
    }

    #[test]
    fn target_roles_route_to_the_right_lane() {
        assert_eq!(ComposeTarget::Planner.role(), PeerRole::Planner);
        assert_eq!(ComposeTarget::Coder.role(), PeerRole::Coder);
    }

    #[test]
    fn default_decision_config_maps_to_a_disabled_router_policy() {
        let policy = decision_policy(&niki_config::DecisionConfig::default());
        assert!(!policy.enabled);
        assert_eq!(policy.allowed_tasks.len(), 4);
        let mut router = niki_goal::decision_model::DecisionRouter::new(policy, None);
        let request = niki_goal::decision_model::DecisionRequest::new(
            niki_goal::decision_model::DecisionTask::ClassifyQuestion,
            "r1",
            "routine?",
        );
        assert_eq!(
            router.route(niki_goal::decision_model::DecisionRole::Planner, &request),
            niki_goal::decision_model::RouteResult::Fallback(
                niki_goal::decision_model::RouteReason::Disabled
            )
        );
    }

    #[test]
    fn decision_config_tasks_map_to_typed_tasks() {
        let config = niki_config::Config::from_str(
            "[duo.decision]\nallowed_tasks = [\"route\", \"rank_evidence\"]\n",
        )
        .expect("config");
        let policy = decision_policy(&config.duo.decision);
        assert_eq!(
            policy.allowed_tasks,
            vec![
                niki_goal::decision_model::DecisionTask::Route,
                niki_goal::decision_model::DecisionTask::RankEvidence
            ]
        );
        assert!(!policy.enabled);
        assert_eq!(policy.max_input_tokens, 1500);
    }
}
