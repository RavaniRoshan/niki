//! The goal record and the continuation decision.
//!
//! A goal is one user outcome with named criteria. [`GoalSpec`] is the plain
//! data a session stores and replays; [`decide`] is the pure function that
//! maps a finished turn plus the criteria's proof state onto what the host
//! should do next. Keeping the decision out of the turn loop keeps it
//! testable without a provider and keeps the loop free of goal-shaped state.
//!
//! Sleep is a plan §4 rule carried here: a lane that has no useful work makes
//! no model calls. [`decide`] never asks for a request; it says `Continue`
//! only when a criterion still lacks fresh proof, and `Stop` carries the
//! reason the run ended.

use std::fmt;

use niki_provider::StopKind;
use serde::{Deserialize, Serialize};

pub mod decision;
pub mod decision_model;

pub use decision::{Decision, DecisionClass, DecisionLog, DecisionNotice, DecisionSource};

/// One verifiable condition the goal must satisfy before it closes.
///
/// The id is stable text (`C1`, `C2`, …) so decisions and work records can
/// reference it across goal revisions. The check is the sentence a report
/// reads back: what proves this criterion is met.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Criterion {
    /// Stable reference other records cite.
    pub id: String,
    /// What must be true, in the user's words.
    pub text: String,
}

impl Criterion {
    /// A criterion from an id and its sentence.
    #[must_use]
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
        }
    }
}

/// The goal's content: the outcome, its boundaries and its criteria.
///
/// This is the user-facing half of the record. Version, state and proof live
/// on the stored [`GoalRecord`]; this struct is what both peers read and what
/// a fork freezes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GoalSpec {
    /// The outcome in the user's words.
    pub outcome: String,
    /// What the work may not do, one sentence each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<String>,
    /// What is outside the goal, one sentence each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclusions: Vec<String>,
    /// Every condition that must hold before the goal closes.
    #[serde(default)]
    pub criteria: Vec<Criterion>,
}

impl GoalSpec {
    /// Parse the criteria block of a `/goal` argument.
    ///
    /// The grammar is one criterion per line, each starting `C<N>:`, so the
    /// text is readable as plain sentences and still yields stable ids:
    ///
    /// ```text
    /// C1: the parser accepts a valid row
    /// C2: a bad row leaves zero new contacts
    /// ```
    ///
    /// A line that starts with anything else joins the outcome. With no
    /// criteria line at all the goal has none and never closes on its own —
    /// the person stops it, and [`decide`] says why.
    #[must_use]
    pub fn parse(outcome: &str) -> Self {
        let mut spec = Self {
            outcome: String::new(),
            constraints: Vec::new(),
            exclusions: Vec::new(),
            criteria: Vec::new(),
        };
        for line in outcome.lines() {
            let trimmed = line.trim();
            // A criterion line is `C<N>: sentence`; the id keeps its prefix so
            // decisions and events can cite it verbatim.
            let criterion = trimmed.split_once(':').and_then(|(head, rest)| {
                let id = head.trim();
                let numbered = id.len() > 1
                    && id.starts_with('C')
                    && id[1..].chars().all(|c| c.is_ascii_digit());
                let text = rest.trim();
                (numbered && !text.is_empty()).then(|| Criterion {
                    id: id.to_owned(),
                    text: text.to_owned(),
                })
            });
            match criterion {
                Some(criterion) => spec.criteria.push(criterion),
                None if !trimmed.is_empty() => {
                    if !spec.outcome.is_empty() {
                        spec.outcome.push(' ');
                    }
                    spec.outcome.push_str(trimmed);
                }
                None => {}
            }
        }
        spec
    }
}

/// Why a goal stopped, or what keeps it running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// Every criterion has fresh proof.
    Complete,
    /// The person stopped the run; the goal stays as it stands.
    Cancelled,
    /// A turn failed and the retry budget is spent.
    Failed,
    /// The goal's criteria can name no proof; the person closes it.
    NoCriteria,
    /// The turn ended mid-work and its single retry did not finish it.
    TurnIncomplete,
    /// Consecutive turns failed to reduce the open criteria or add proof.
    Stalled,
    /// A configured turn ceiling was reached before the criteria closed.
    LimitReached,
}

impl fmt::Display for StopReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Complete => write!(formatter, "every criterion is verified"),
            Self::Cancelled => write!(formatter, "stopped by the person"),
            Self::Failed => write!(formatter, "the turn failed"),
            Self::NoCriteria => write!(formatter, "no criterion names a finish line"),
            Self::TurnIncomplete => write!(formatter, "the turn ended early"),
            Self::Stalled => write!(formatter, "no criterion closed or gained new evidence"),
            Self::LimitReached => write!(formatter, "the goal reached its turn ceiling"),
        }
    }
}

/// What the host should do when a turn ends inside a goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Start the next continuation turn.
    Continue {
        /// The prompt the continuation runs.
        prompt: String,
    },
    /// The goal is over; publish the reason.
    Stop(StopReason),
}

/// How many failed turns in a row a goal may spend before it stops.
///
/// The plan's loop brakes: two consecutive turns with no new evidence stop
/// the line. A failed turn is the strongest form of no progress, so two is
/// the budget; a successful turn resets the count.
pub const FAILURE_LIMIT: u32 = 2;

/// How many consecutive incomplete turns get a retry before the line stops.
///
/// One retry after a step or output limit; a second incomplete turn in a row
/// stops with the partial work preserved.
pub const INCOMPLETE_LIMIT: u32 = 1;

/// How many consecutive turns may fail to reduce the unmet list or add fresh
/// evidence before the goal stops.
pub const NO_PROGRESS_LIMIT: u32 = 2;

/// How many turns a goal may spend in total before it stops unclosed.
pub const TURN_LIMIT: u32 = 12;

/// What independent proof a finished turn carries for its report.
///
/// A model report alone is a claim. A failed checker or stale evidence
/// overrides a claim of success; only fresh verification can close a
/// machine-checked criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EvidenceState {
    /// The turn supplied only the model's final report.
    #[default]
    Reported,
    /// A fresh checker ran against the current inputs and passed.
    Verified,
    /// A checker failed, or its evidence is stale for the current inputs.
    Failed,
}

impl EvidenceState {
    /// The word the event log and the goal summary carry.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Reported => "reported",
            Self::Verified => "verified",
            Self::Failed => "failed",
        }
    }
}

/// The loop state carried between turns of one goal beyond the spec.
///
/// `decide` stays pure; the host keeps one of these per goal and passes it
/// into [`decide_with_progress`]. The counters implement the plan's finite
/// brakes: two consecutive failures, one incomplete retry, two consecutive
/// no-progress turns and twelve turns overall.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalProgress {
    /// Consecutive failed turns.
    pub failures: u32,
    /// Consecutive incomplete turns.
    pub incomplete: u32,
    /// Consecutive finished turns without reduced work or fresh evidence.
    pub no_progress: u32,
    /// Turns decided so far for this goal.
    pub turns: u32,
    /// The effective unmet list from the previous turn, when there was one.
    pub last_unmet: Option<Vec<String>>,
}

impl GoalProgress {
    /// Fresh progress counters for a newly started goal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a new budget record after an explicit user extension.
    pub fn extend(&mut self) {
        self.failures = 0;
        self.incomplete = 0;
        self.no_progress = 0;
        self.turns = 0;
        self.last_unmet = None;
    }
}

/// Map one finished turn onto the goal's next move.
///
/// The inputs are the goal, how many turns in a row have failed, and the
/// finished turn: its stop classification (M01's), whether any of its output
/// claimed a criterion is met (the `C<N>` mention the prompt contract asks
/// for), and the criteria still without proof. The function is pure: the
/// caller owns persistence, dispatch and everything the screen shows.
///
/// The continuation prompt asks for the next authorized step and the
/// criterion mentions. It does not restate the whole goal: the agent's
/// history already carries the work so far, and a goal that outlives its
/// context is compacted by the ordinary path.
#[must_use]
pub fn decide(spec: &GoalSpec, failures: u32, turn: TurnResult<'_>) -> Next {
    let mut progress = GoalProgress {
        failures,
        ..GoalProgress::default()
    };
    decide_with_progress(spec, &mut progress, turn)
}

/// Map one finished turn onto the goal's next move, carrying loop state.
///
/// This is the stateful form of [`decide`]: the host keeps [`GoalProgress`]
/// for the life of the goal so repeated unfinished answers, incomplete
/// turns and the overall turn ceiling can stop the line even when the
/// provider is healthy.
#[must_use]
pub fn decide_with_progress(
    spec: &GoalSpec,
    progress: &mut GoalProgress,
    turn: TurnResult<'_>,
) -> Next {
    progress.turns += 1;
    if turn.evidence == EvidenceState::Failed {
        // A failed or stale checker overrides a self-reported finish; the
        // reported open list stays, or every criterion remains open when the
        // report claimed success.
    }
    match turn.kind {
        TurnKind::Cancelled => return Next::Stop(StopReason::Cancelled),
        TurnKind::Failed => {
            progress.incomplete = 0;
            progress.failures += 1;
            if progress.failures >= FAILURE_LIMIT {
                return Next::Stop(StopReason::Failed);
            }
            if progress.turns >= TURN_LIMIT {
                return Next::Stop(StopReason::LimitReached);
            }
            return Next::Continue {
                prompt: continuation_prompt(spec, turn.unmet),
            };
        }
        TurnKind::Incomplete => {
            progress.failures = 0;
            progress.incomplete += 1;
            if progress.incomplete > INCOMPLETE_LIMIT {
                return Next::Stop(StopReason::TurnIncomplete);
            }
            if progress.turns >= TURN_LIMIT {
                return Next::Stop(StopReason::LimitReached);
            }
            return Next::Continue {
                prompt: continuation_prompt(spec, turn.unmet),
            };
        }
        TurnKind::Finished => {
            progress.failures = 0;
            progress.incomplete = 0;
        }
    }
    if spec.criteria.is_empty() {
        return Next::Stop(StopReason::NoCriteria);
    }
    let mut effective = normalize_unmet(spec, turn.unmet);
    if turn.evidence == EvidenceState::Failed && effective.is_empty() {
        effective = all_ids(spec);
    }
    if effective.is_empty() {
        progress.no_progress = 0;
        progress.last_unmet = Some(effective);
        return Next::Stop(StopReason::Complete);
    }
    let previous = progress.last_unmet.replace(effective.clone());
    let reduced = previous
        .as_ref()
        .is_some_and(|prev| effective.len() < prev.len());
    let fresh = turn.evidence == EvidenceState::Verified;
    if reduced || fresh {
        progress.no_progress = 0;
    } else {
        progress.no_progress += 1;
    }
    if progress.no_progress >= NO_PROGRESS_LIMIT {
        return Next::Stop(StopReason::Stalled);
    }
    if progress.turns >= TURN_LIMIT {
        return Next::Stop(StopReason::LimitReached);
    }
    Next::Continue {
        prompt: continuation_prompt(spec, &effective),
    }
}

/// Keep only a complete, unique, known ID list; anything else leaves every
/// criterion open.
fn normalize_unmet(spec: &GoalSpec, unmet: &[String]) -> Vec<String> {
    let mut seen = Vec::with_capacity(unmet.len());
    for id in unmet {
        if seen.iter().any(|existing| existing == id)
            || !spec.criteria.iter().any(|criterion| criterion.id == *id)
        {
            return all_ids(spec);
        }
        seen.push(id.clone());
    }
    seen
}

fn all_ids(spec: &GoalSpec) -> Vec<String> {
    spec.criteria.iter().map(|c| c.id.clone()).collect()
}

/// How the finished turn ended, in the classifier's vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnKind {
    /// [`StopKind::Normal`] or a tool continuation. The default reading of a
    /// turn with no reported stop.
    #[default]
    Finished,
    /// [`StopKind::StepLimit`] or [`StopKind::OutputLimit`].
    Incomplete,
    /// The person or a host stopped the turn.
    Cancelled,
    /// The turn errored.
    Failed,
}

impl From<StopKind> for TurnKind {
    fn from(kind: StopKind) -> Self {
        match kind {
            StopKind::Normal | StopKind::ToolContinuation => Self::Finished,
            StopKind::StepLimit | StopKind::OutputLimit => Self::Incomplete,
            StopKind::Cancelled => Self::Cancelled,
            StopKind::Unknown => Self::Finished,
        }
    }
}

/// What the finished turn reported, reduced to what `decide` reads.
#[derive(Debug, Clone, Default)]
pub struct TurnResult<'a> {
    /// How the turn ended.
    pub kind: TurnKind,
    /// The criteria the agent named as still unmet. The prompt contract
    /// asks the agent to end with `unmet: C1, C3` (or `unmet: none`); the
    /// host parses that line, so a criterion counts as met only when the
    /// agent stopped naming it.
    pub unmet: &'a [String],
    /// Independent proof attached to the turn: a report alone, fresh
    /// passing verification, or a failed/stale check.
    pub evidence: EvidenceState,
}

impl<'a> TurnResult<'a> {
    /// A result from the stop classification and the unmet list.
    #[must_use]
    pub fn new(kind: TurnKind, unmet: &'a [String]) -> Self {
        Self {
            kind,
            unmet,
            evidence: EvidenceState::Reported,
        }
    }

    /// Attach the checker result that qualifies the turn's report.
    #[must_use]
    pub fn with_evidence(mut self, evidence: EvidenceState) -> Self {
        self.evidence = evidence;
        self
    }
}

/// The continuation prompt: the remaining criteria and the reporting
/// contract. Same shape as the first turn's, so a resumed agent behaves like
/// a fresh one.
pub fn continuation_prompt(spec: &GoalSpec, unmet: &[String]) -> String {
    let mut prompt = String::from(
        "Continue the goal. Work only toward it; do not repeat finished work.\n\n\
         Goal: ",
    );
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
    prompt.push_str("\n\nCriteria still to satisfy:\n");
    for id in unmet {
        if let Some(criterion) = spec.criteria.iter().find(|criterion| &criterion.id == id) {
            prompt.push_str(&format!("- {}: {}\n", criterion.id, criterion.text));
        }
    }
    prompt.push_str(
        "\nWhen you finish a step, verify it. End the turn with a line \
         `unmet: <ids>` naming the criteria still unsatisfied, or `unmet: none` \
         when every criterion holds. A criterion counts as met only with \
         evidence from this workspace: a command that ran, a file that changed, \
         or a check that passed.",
    );
    prompt
}

/// Parse the `unmet:` line out of a turn's last text.
///
/// The contract is one line, near the end, of the form `unmet: C1, C3` or
/// `unmet: none`. Anything else — no line, a typo, a model that names
/// criteria in prose — counts as every criterion unmet, which is the safe
/// reading: the loop keeps working instead of stopping early.
#[must_use]
pub fn parse_unmet(text: &str, known: &[Criterion]) -> Vec<String> {
    let all_open = || {
        known
            .iter()
            .map(|criterion| criterion.id.clone())
            .collect::<Vec<_>>()
    };
    let lines: Vec<&str> = text.lines().collect();
    // The final non-empty line is the report. Anything after the marker, or
    // a missing marker, is not a report and leaves every criterion open.
    let Some(last) = lines.iter().rposition(|line| !line.trim().is_empty()) else {
        return all_open();
    };
    if in_fenced_block(&lines, last) {
        return all_open();
    }
    // Ambiguous repeated markers outside code fences are rejected rather
    // than guessed between.
    let markers: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| {
            !in_fenced_block(&lines, *index) && line.trim().starts_with("unmet:")
        })
        .map(|(index, _)| index)
        .collect();
    if markers.len() != 1 || markers[0] != last {
        return all_open();
    }
    let trimmed = lines[last].trim();
    let Some(rest) = trimmed.strip_prefix("unmet:") else {
        return all_open();
    };
    let rest = rest.trim();
    if rest.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    if rest.is_empty() {
        return all_open();
    }
    let mut reported = Vec::new();
    for raw in rest.split(',') {
        let id = raw.trim();
        if id.is_empty()
            || reported.iter().any(|existing| existing == id)
            || !known.iter().any(|criterion| criterion.id == id)
        {
            return all_open();
        }
        reported.push(id.to_owned());
    }
    reported
}

/// Whether a line sits inside a fenced code block opened earlier.
fn in_fenced_block(lines: &[&str], index: usize) -> bool {
    let mut fence: Option<&str> = None;
    for line in &lines[..=index] {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
        } else if trimmed.starts_with("```") {
            fence = Some("```");
        } else if trimmed.starts_with("~~~") {
            fence = Some("~~~");
        }
    }
    fence.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> GoalSpec {
        GoalSpec {
            outcome: "import contacts safely".to_owned(),
            constraints: vec!["never duplicate a contact".to_owned()],
            exclusions: vec!["no admin dashboard".to_owned()],
            criteria: vec![
                Criterion::new("C1", "a valid row imports"),
                Criterion::new("C2", "a bad row leaves zero new contacts"),
            ],
        }
    }

    #[test]
    fn parse_splits_criteria_from_outcome() {
        let spec = GoalSpec::parse(
            "import contacts safely\nC1: a valid row imports\nC2: a bad row leaves zero contacts",
        );
        assert_eq!(spec.outcome, "import contacts safely");
        assert_eq!(spec.criteria.len(), 2);
        assert_eq!(spec.criteria[0].id, "C1");
        assert_eq!(spec.criteria[1].text, "a bad row leaves zero contacts");
    }

    #[test]
    fn parse_without_criteria_keeps_the_whole_line() {
        let spec = GoalSpec::parse("tidy the imports");
        assert_eq!(spec.outcome, "tidy the imports");
        assert!(spec.criteria.is_empty());
    }

    #[test]
    fn complete_when_no_criterion_is_unmet() {
        let unmet: Vec<String> = Vec::new();
        let next = decide(&spec(), 0, TurnResult::new(TurnKind::Finished, &unmet));
        assert_eq!(next, Next::Stop(StopReason::Complete));
    }

    #[test]
    fn continues_while_criteria_remain() {
        let unmet = vec!["C2".to_owned()];
        let next = decide(&spec(), 0, TurnResult::new(TurnKind::Finished, &unmet));
        let Next::Continue { prompt } = next else {
            panic!("expected a continuation");
        };
        assert!(prompt.contains("C2: a bad row leaves zero new contacts"));
        assert!(!prompt.contains("C1"));
    }

    #[test]
    fn no_criteria_never_closes_on_its_own() {
        let empty = GoalSpec::parse("tidy the imports");
        let unmet: Vec<String> = Vec::new();
        let next = decide(&empty, 0, TurnResult::new(TurnKind::Finished, &unmet));
        assert_eq!(next, Next::Stop(StopReason::NoCriteria));
    }

    #[test]
    fn cancel_stops_regardless_of_criteria() {
        let unmet = vec!["C1".to_owned(), "C2".to_owned()];
        let next = decide(&spec(), 0, TurnResult::new(TurnKind::Cancelled, &unmet));
        assert_eq!(next, Next::Stop(StopReason::Cancelled));
    }

    #[test]
    fn failure_within_the_budget_continues() {
        let unmet = vec!["C1".to_owned()];
        let next = decide(&spec(), 0, TurnResult::new(TurnKind::Failed, &unmet));
        assert!(matches!(next, Next::Continue { .. }));
    }

    #[test]
    fn second_failure_stops() {
        let unmet = vec!["C1".to_owned()];
        let next = decide(
            &spec(),
            FAILURE_LIMIT,
            TurnResult::new(TurnKind::Failed, &unmet),
        );
        assert_eq!(next, Next::Stop(StopReason::Failed));
    }

    #[test]
    fn incomplete_turn_continues() {
        let unmet = vec!["C1".to_owned()];
        let next = decide(&spec(), 0, TurnResult::new(TurnKind::Incomplete, &unmet));
        assert!(matches!(next, Next::Continue { .. }));
    }

    #[test]
    fn unmet_line_parses_ids() {
        let known = spec().criteria;
        let unmet = parse_unmet("done for now\nunmet: C2", &known);
        assert_eq!(unmet, vec!["C2".to_owned()]);
    }

    #[test]
    fn unmet_none_means_nothing_left() {
        let known = spec().criteria;
        assert!(parse_unmet("all verified\nunmet: none", &known).is_empty());
    }

    #[test]
    fn missing_line_means_everything_unmet() {
        let known = spec().criteria;
        let unmet = parse_unmet("the parser works", &known);
        assert_eq!(unmet, vec!["C1".to_owned(), "C2".to_owned()]);
    }

    #[test]
    fn unknown_or_malformed_ids_leave_everything_open() {
        let known = spec().criteria;
        assert_eq!(
            parse_unmet("unmet: C9, C1", &known),
            vec!["C1".to_owned(), "C2".to_owned()]
        );
        assert_eq!(
            parse_unmet("unmet: C1, C1", &known),
            vec!["C1".to_owned(), "C2".to_owned()]
        );
        assert_eq!(
            parse_unmet("unmet:", &known),
            vec!["C1".to_owned(), "C2".to_owned()]
        );
    }

    #[test]
    fn fenced_or_repeated_markers_are_not_reports() {
        let known = spec().criteria;
        let fenced = "example:\n```\nunmet: none\n```\nerror: write failed";
        assert_eq!(
            parse_unmet(fenced, &known),
            vec!["C1".to_owned(), "C2".to_owned()]
        );
        let repeated = "unmet: none\nactually still open\nunmet: none";
        assert_eq!(
            parse_unmet(repeated, &known),
            vec!["C1".to_owned(), "C2".to_owned()]
        );
    }

    #[test]
    fn failed_checker_overrides_self_reported_success() {
        let unmet: Vec<String> = Vec::new();
        let turn = TurnResult::new(TurnKind::Finished, &unmet).with_evidence(EvidenceState::Failed);
        let next = decide(&spec(), 0, turn);
        assert!(
            matches!(next, Next::Continue { .. }),
            "a failed checker must not close the goal: {next:?}"
        );
    }

    #[test]
    fn repeated_non_progress_stops_at_the_cap() {
        let unmet = vec!["C1".to_owned()];
        let mut progress = GoalProgress::new();
        let mut stopped = false;
        for _ in 0..6 {
            let turn = TurnResult::new(TurnKind::Finished, &unmet);
            if matches!(
                decide_with_progress(&spec(), &mut progress, turn),
                Next::Stop(_)
            ) {
                stopped = true;
                break;
            }
        }
        assert!(
            stopped,
            "no-progress cap must stop repeated identical reports"
        );
    }

    #[test]
    fn incomplete_retry_is_single() {
        let unmet = vec!["C1".to_owned()];
        let turn = || TurnResult::new(TurnKind::Incomplete, &unmet);
        let mut progress = GoalProgress::new();
        assert!(matches!(
            decide_with_progress(&spec(), &mut progress, turn()),
            Next::Continue { .. }
        ));
        assert_eq!(
            decide_with_progress(&spec(), &mut progress, turn()),
            Next::Stop(StopReason::TurnIncomplete)
        );
    }

    #[test]
    fn turn_ceiling_stops_unclosed_goals() {
        let unmet = vec!["C1".to_owned()];
        let mut progress = GoalProgress::new();
        let mut stopped = false;
        for _ in 0..20 {
            let turn =
                TurnResult::new(TurnKind::Finished, &unmet).with_evidence(EvidenceState::Verified);
            if matches!(
                decide_with_progress(&spec(), &mut progress, turn),
                Next::Stop(_)
            ) {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "turn ceiling must stop an unclosed goal");
    }

    #[test]
    fn goal_spec_round_trips_through_json() {
        let spec = spec();
        let text = serde_json::to_string(&spec).expect("serialize");
        let back: GoalSpec = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, spec);
    }
}
