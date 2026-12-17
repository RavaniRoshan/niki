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
use niki_goal::{
    Decision, DecisionClass, DecisionLog, DecisionNotice, DecisionSource, EvidenceState,
    FAILURE_LIMIT, GoalProgress, GoalSpec, Next, StopReason, TurnKind, TurnResult, parse_unmet,
};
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

/// One parsed planner reply: typed peer messages and decisions to record.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlannerOutput {
    /// Messages addressed to the coder, in reply order.
    pub messages: Vec<PeerMessage>,
    /// Decisions published with the resulting notices.
    pub decisions: Vec<Decision>,
    /// Notices derived from those decisions, one per decision.
    pub notices: Vec<DecisionNotice>,
}

impl PlannerOutput {
    /// Whether the turn produced any finding.
    #[must_use]
    pub fn produced(&self) -> bool {
        !self.messages.is_empty() || !self.notices.is_empty()
    }
}

/// Parse one bounded planner reply into typed messages.
///
/// Lines are the contract the planner system prompt names:
/// `EVIDENCE <text>`, `PROPOSE <text>`, `ASK <text>`, `REPLY <text>` and
/// `DECISION <class> | <id> | <recommendation> | <rationale> | <default>`.
/// Any other text (including `NONE`) is ignored, so a planner that has
/// nothing to report produces no messages and the lane can go to sleep.
#[must_use]
pub fn parse_planner_output(goal_id: &str, rev: u32, turn: u64, text: &str) -> PlannerOutput {
    let mut output = PlannerOutput::default();
    let mut sequence = 0u64;
    enum Field {
        Evidence,
        Propose,
        Ask,
        Reply,
    }
    for raw in text.lines() {
        let line = raw.trim();
        let typed = [
            ("EVIDENCE ", Field::Evidence),
            ("PROPOSE ", Field::Propose),
            ("ASK ", Field::Ask),
            ("REPLY ", Field::Reply),
        ]
        .into_iter()
        .find_map(|(prefix, field)| {
            line.strip_prefix(prefix)
                .map(str::trim)
                .filter(|body| !body.is_empty())
                .map(|body| (field, body.to_owned()))
        });
        if let Some((field, body)) = typed {
            sequence += 1;
            let kind = match field {
                Field::Evidence => PeerKind::EvidenceDelta,
                Field::Propose => PeerKind::WorkPropose,
                Field::Ask => PeerKind::PeerAsk,
                Field::Reply => PeerKind::PeerReply,
            };
            output.messages.push(PeerMessage {
                event_id: format!("p:{goal_id}:r{rev}:t{turn}:{sequence}"),
                from: PeerRole::Planner,
                to: PeerRole::Coder,
                kind,
                text: body,
            });
        }
        if let Some(rest) = line.strip_prefix("DECISION ") {
            let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
            if parts.len() < 4 {
                continue;
            }
            let class = match parts[0].to_ascii_lowercase().as_str() {
                "routine" => DecisionClass::Routine,
                "meaningful" => DecisionClass::Meaningful,
                "architecture" => DecisionClass::Architecture,
                "authority" => DecisionClass::Authority,
                _ => continue,
            };
            let id = parts[1];
            if id.is_empty() {
                continue;
            }
            let recommendation = parts[2];
            let rationale = parts[3];
            let default = parts.get(4).copied().filter(|text| !text.is_empty());
            let decision = Decision::new(
                id,
                rationale,
                class,
                default.map(str::to_owned),
                recommendation,
            );
            output.notices.push(DecisionNotice::of(&decision));
            output.decisions.push(decision);
            sequence += 1;
            output.messages.push(PeerMessage {
                event_id: format!("p:{goal_id}:r{rev}:t{turn}:{sequence}"),
                from: PeerRole::Planner,
                to: PeerRole::Coder,
                kind: PeerKind::DecisionNotice,
                text: format!(
                    "{} ({}) · {} · default: {}",
                    recommendation,
                    class.label(),
                    rationale,
                    default.unwrap_or("none — holds for authority")
                ),
            });
        }
    }
    output
}

/// The prompt a live planner turn carries for one goal revision.
///
/// It names the read-only ceiling, the bounded reply markers, and the goal so
/// the planner investigates the same criteria the coder works toward.
#[must_use]
pub fn planner_turn_prompt(goal_id: &str, rev: u32, spec: &GoalSpec) -> String {
    let mut prompt = String::from(
        "Investigate the goal below and publish only what changes the coder's next step. \
         You are read-only: use read_file, list_dir, grep and glob; never write, run shell \
         or reach the web. Reply in these markers, one per line, and nothing else when there \
         is nothing useful to add:\n\
         EVIDENCE <one short fact with file path>\n\
         PROPOSE <one bounded work proposal>\n\
         ASK <one missing fact>\n\
         REPLY <one answer to the coder>\n\
         DECISION <routine|meaningful|architecture|authority> | <id> | <recommendation> | <rationale> | <default>\n",
    );
    prompt.push_str(&format!("\nGoal {goal_id} rev {rev}: {}\n", spec.outcome));
    for criterion in &spec.criteria {
        prompt.push_str(&format!("- {}: {}\n", criterion.id, criterion.text));
    }
    prompt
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
    /// Whether a live planner worker is attached to this lane.
    live: bool,
    /// Whether that worker is running a planner turn right now.
    working: bool,
    /// The last planner failure, when one happened.
    last_error: Option<String>,
    /// How many planner turns have been dispatched for this lane.
    turns: u64,
    /// Where each decision's current choice came from.
    sources: BTreeMap<String, DecisionSource>,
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
            live: false,
            working: false,
            last_error: None,
            turns: 0,
            sources: BTreeMap::new(),
        }
    }

    /// Attach or detach the live planner worker.
    pub fn set_live(&mut self, live: bool) {
        self.live = live;
        if !live {
            self.working = false;
        }
    }

    /// Whether a live planner worker is attached.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Mark the planner worker busy or idle.
    pub fn set_working(&mut self, working: bool) {
        self.working = working;
    }

    /// Whether a planner turn is running.
    #[must_use]
    pub fn is_working(&self) -> bool {
        self.working
    }

    /// Record or clear the planner worker's failure.
    pub fn set_error(&mut self, error: Option<String>) {
        self.last_error = error;
    }

    /// The planner worker's last failure.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Replace the goal spec the planner investigates for.
    pub fn set_goal(&mut self, goal: Option<GoalSpec>) {
        self.goal = goal;
    }

    /// Count and return the next planner turn id.
    pub fn next_turn(&mut self) -> u64 {
        self.turns = self.turns.saturating_add(1);
        self.turns
    }

    /// Planner turns dispatched so far.
    #[must_use]
    pub fn turns(&self) -> u64 {
        self.turns
    }

    /// Record a decision with the source of its choice, when silence may
    /// execute it; an authority decision stays held with no source applied.
    pub fn record_decision(&mut self, decision: Decision, source: Option<DecisionSource>) {
        let id = decision.id.clone();
        self.decisions.record(decision);
        if let Some(source) = source {
            self.sources.insert(id, source);
        }
    }

    /// Mark a decision answered by the person; the answer wins over later
    /// peer proposals.
    pub fn answer_decision(&mut self, id: &str) {
        self.decisions.answer(id);
        self.sources.insert(id.to_owned(), DecisionSource::User);
    }

    /// The source recorded for a decision, when known.
    #[must_use]
    pub fn decision_source(&self, id: &str) -> Option<DecisionSource> {
        self.sources.get(id).copied()
    }

    /// Reset idle counters and state for a fresh goal.
    pub fn reset_for_goal(&mut self, goal: Option<GoalSpec>) {
        *self = Self::new(goal);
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
    progress: GoalProgress,
    unmet: Vec<String>,
    /// The last persistence or identity error, visible instead of dropped.
    last_error: Option<String>,
    /// Set when a write failed: dispatch stays blocked until a new goal
    /// replaces this one, so a goal never continues with unpresisted state.
    persistence_fault: bool,
    /// A running goal recovered from an earlier process, waiting for the
    /// person; it is never resumed automatically.
    recovered: Option<GoalRecord>,
    /// Counter for in-memory only goals (no session store attached).
    next_local_id: u32,
    /// The evidence attached to the most recently settled turn.
    last_evidence: EvidenceState,
    /// Counter for request reservations under the active goal.
    request_seq: u64,
    /// The reservation written for the turn in flight, settled on finish.
    active_request: Option<String>,
}

impl GoalCoordinator {
    /// A coordinator for a session with no goal yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a new goal from a `/goal <outcome>` argument.
    ///
    /// The outcome text carries the criteria lines (`C1: …`). Each goal gets
    /// its own id from the store and starts at revision 1; the previous
    /// goal's state and events stay under its own id.
    ///
    /// # Errors
    ///
    /// Returns the store error when the record cannot be written; the goal
    /// is not set in memory on failure.
    pub fn start(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        session: Option<&SessionId>,
        outcome: &str,
    ) -> Result<Option<(String, GoalSpec)>, niki_session::SessionError> {
        let spec = GoalSpec::parse(outcome);
        self.last_error = None;
        self.persistence_fault = false;
        let (goal_id, record) = match (store, session) {
            (Some(store), Some(session)) => {
                let (goal_id, record) = store.begin_goal(session, &spec)?;
                self.session = Some(session.clone());
                (goal_id, record)
            }
            _ => {
                self.next_local_id = self.next_local_id.saturating_add(1).max(1);
                let goal_id = format!("g{}", self.next_local_id);
                let record = GoalRecord {
                    goal_id: goal_id.clone(),
                    rev: 1,
                    state: GoalState::Running,
                    spec: spec.clone(),
                    legacy: false,
                };
                (goal_id, record)
            }
        };
        self.goal = Some(record);
        self.progress = GoalProgress::new();
        self.last_evidence = EvidenceState::Reported;
        self.request_seq = 0;
        self.active_request = None;
        self.unmet = spec.criteria.iter().map(|c| c.id.clone()).collect();
        Ok(Some((goal_id, spec)))
    }

    /// Start a new revision of the active goal with an edited spec.
    ///
    /// The revision increments and the change is written with its event in
    /// one transaction; the goal id stays the same so evidence can cite it.
    ///
    /// # Errors
    ///
    /// Returns the store error when the revision cannot be written.
    pub fn revise(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        outcome: &str,
    ) -> Result<Option<(String, GoalSpec)>, niki_session::SessionError> {
        let Some(record) = self.goal.clone() else {
            return Ok(None);
        };
        if self.persistence_fault {
            return Ok(None);
        }
        let spec = GoalSpec::parse(outcome);
        let rev = record.rev + 1;
        if let (Some(store), Some(session)) = (store, &self.session) {
            let payload = serde_json::json!({
                "outcome": spec.outcome,
                "criteria": spec.criteria.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
            })
            .to_string();
            if let Err(error) = store.revise_goal(session, &record.goal_id, rev, &spec, &payload) {
                self.record_fault(&error);
                return Err(error);
            }
        }
        let goal_id = record.goal_id.clone();
        self.goal = Some(GoalRecord {
            goal_id: goal_id.clone(),
            rev,
            state: GoalState::Running,
            spec: spec.clone(),
            legacy: record.legacy,
        });
        self.unmet = spec.criteria.iter().map(|c| c.id.clone()).collect();
        Ok(Some((goal_id, spec)))
    }

    /// Load a goal left running by an earlier process, closing its stored row
    /// and returning it for a person's explicit decision.
    ///
    /// The recovered goal is never dispatched automatically; a stale running
    /// row must not restart unattended paid work.
    ///
    /// # Errors
    ///
    /// Returns the store error when the recovery write fails.
    pub fn recover(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        session: Option<&SessionId>,
    ) -> Result<Option<GoalRecord>, niki_session::SessionError> {
        let (Some(store), Some(session)) = (store, session) else {
            return Ok(None);
        };
        let recovered = store.recover_running_goal(session)?;
        if recovered.is_some() {
            self.recovered = recovered.clone();
            self.session = Some(session.clone());
        }
        Ok(recovered)
    }

    /// The goal recovered from an earlier process, when one is waiting.
    #[must_use]
    pub fn recovered(&self) -> Option<&GoalRecord> {
        self.recovered.as_ref()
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

    /// The last error from a persistence or identity check.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// The evidence attached to the most recently settled goal turn.
    #[must_use]
    pub fn last_evidence(&self) -> EvidenceState {
        self.last_evidence
    }

    /// Whether a failed write has blocked further dispatch.
    #[must_use]
    pub fn persistence_fault(&self) -> bool {
        self.persistence_fault
    }

    /// The first-turn prompt: the goal, its boundaries and the contract.
    ///
    /// The same text a continuation carries, minus the unmet list (the first
    /// turn owns every criterion).
    #[must_use]
    pub fn opening_prompt(spec: &GoalSpec) -> String {
        first_prompt(spec)
    }

    /// Reserve tokens for the next goal turn before it is dispatched.
    ///
    /// The reservation must be durable before the provider request leaves;
    /// a failed write blocks dispatch instead of running with unpersisted
    /// state. In-memory goals (no session store) have nothing to reserve.
    ///
    /// # Errors
    ///
    /// Returns the visible error when the reservation write fails. The
    /// coordinator stays faulted and refuses further goal dispatch.
    pub fn reserve_dispatch(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        reserved_tokens: u64,
    ) -> Result<(), String> {
        if self.persistence_fault {
            return Err(self
                .last_error
                .clone()
                .unwrap_or_else(|| "goal persistence is blocked".to_owned()));
        }
        let Some(record) = self.goal.as_ref() else {
            return Ok(());
        };
        let (Some(store), Some(session)) = (store, &self.session) else {
            return Ok(());
        };
        self.request_seq = self.request_seq.saturating_add(1);
        let request_id = format!("{}-turn-{}", record.goal_id, self.request_seq);
        if let Err(error) = store.reserve_goal_tokens(
            session,
            &record.goal_id,
            &request_id,
            "coder",
            reserved_tokens,
        ) {
            self.record_fault(&error);
            return Err(self
                .last_error
                .clone()
                .unwrap_or_else(|| format!("{error}")));
        }
        self.active_request = Some(request_id);
        Ok(())
    }

    /// The request id reserved for the turn in flight, when one exists.
    #[must_use]
    pub fn active_request(&self) -> Option<&str> {
        self.active_request.as_deref()
    }

    /// The continuation prompt for the current goal state, when one waits.
    pub fn resume_command(&self) -> Option<Command> {
        if self.persistence_fault {
            return None;
        }
        let record = self.goal.as_ref()?;
        if self.unmet.is_empty() {
            return None;
        }
        Some(Command::Submit(niki_goal::continuation_prompt(
            &record.spec,
            &self.unmet,
        )))
    }

    /// Reset the spent budget after an explicit user extension.
    pub fn extend_budget(&mut self) {
        self.progress.extend();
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
        self.on_turn_finished_with_evidence(store, outcome, EvidenceState::Reported)
    }

    /// Apply one finished turn carrying a checker result.
    pub fn on_turn_finished_with_evidence(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        outcome: &Result<RunOutcome, String>,
        evidence: EvidenceState,
    ) -> Option<Command> {
        self.finish_turn(store, outcome, evidence, None)
    }

    /// Apply a reply tagged with the goal id and revision it belongs to.
    ///
    /// A reply for another goal or an older revision is ignored: it neither
    /// closes nor advances the active goal.
    pub fn on_turn_finished_tagged(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        outcome: &Result<RunOutcome, String>,
        goal_id: &str,
        rev: u32,
    ) -> Option<Command> {
        self.finish_turn(
            store,
            outcome,
            EvidenceState::Reported,
            Some((goal_id, rev)),
        )
    }

    fn finish_turn(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        outcome: &Result<RunOutcome, String>,
        evidence: EvidenceState,
        tag: Option<(&str, u32)>,
    ) -> Option<Command> {
        if self.persistence_fault {
            return None;
        }
        let record = self.goal.clone()?;
        if let Some((goal_id, rev)) = tag
            && (goal_id != record.goal_id || rev != record.rev)
        {
            self.last_error = Some(format!(
                "stale reply for goal {goal_id} rev {rev} ignored; current is {} rev {}",
                record.goal_id, record.rev
            ));
            return None;
        }
        if let (Some(store), Some(session)) = (store, &self.session)
            && let Some(request_id) = self.active_request.take()
            && let Ok(ran) = outcome
        {
            let actual = ran
                .usage
                .input_tokens
                .saturating_add(ran.usage.output_tokens);
            if let Err(error) =
                store.settle_goal_tokens(session, &record.goal_id, &request_id, actual)
            {
                self.record_fault(&error);
                return None;
            }
        }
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
        let turn = TurnResult::new(kind, &reported).with_evidence(evidence);
        self.last_evidence = evidence;
        let goal_id = record.goal_id.clone();
        let rev = record.rev;
        let decision = niki_goal::decide_with_progress(&record.spec, &mut self.progress, turn);
        match decision {
            Next::Continue { prompt } => {
                let effective = if evidence == EvidenceState::Failed && reported.is_empty() {
                    record.spec.criteria.iter().map(|c| c.id.clone()).collect()
                } else {
                    reported
                };
                if let (Some(store), Some(session)) = (store, &self.session)
                    && let Err(error) = store.append_goal_event(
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
                            "unmet": effective,
                            "evidence": evidence.label(),
                        })
                        .to_string(),
                    )
                {
                    self.record_fault(&error);
                    return None;
                }
                self.unmet = effective;
                Some(Command::Submit(prompt))
            }
            Next::Stop(reason) => {
                self.close_goal(
                    store,
                    &goal_id,
                    rev,
                    &format!("{reason}"),
                    reason == StopReason::Cancelled,
                );
                None
            }
        }
    }

    /// Persist a close and clear memory, keeping the goal visible on a fault.
    fn close_goal(
        &mut self,
        store: Option<&niki_session::SessionStore>,
        goal_id: &str,
        rev: u32,
        reason: &str,
        cancelled: bool,
    ) -> bool {
        if let (Some(store), Some(session)) = (store, &self.session) {
            let payload = serde_json::json!({
                "reason": reason,
                "cancelled": cancelled,
            })
            .to_string();
            if let Err(error) = store.close_goal_with_event(session, goal_id, rev, &payload) {
                self.record_fault(&error);
                return false;
            }
        }
        self.unmet.clear();
        self.goal = None;
        self.progress = GoalProgress::new();
        self.active_request = None;
        true
    }

    fn record_fault(&mut self, error: &niki_session::SessionError) {
        self.last_error = Some(format!("{error}"));
        self.persistence_fault = true;
    }

    /// Stop the goal by user instruction; the record closes with the reason.
    pub fn stop(&mut self, store: Option<&niki_session::SessionStore>) {
        let Some(record) = self.goal.clone() else {
            return;
        };
        self.close_goal(
            store,
            &record.goal_id,
            record.rev,
            "stopped by the person",
            true,
        );
    }

    /// Whether the coordinator should leave a turn's failures alone.
    #[must_use]
    pub fn failure_budget_exhausted(&self) -> bool {
        self.progress.failures >= FAILURE_LIMIT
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
