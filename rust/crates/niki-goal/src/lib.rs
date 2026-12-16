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
    /// The turn ended mid-work; the loop may pick the work back up.
    TurnIncomplete,
}

impl fmt::Display for StopReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Complete => write!(formatter, "every criterion is verified"),
            Self::Cancelled => write!(formatter, "stopped by the person"),
            Self::Failed => write!(formatter, "the turn failed"),
            Self::NoCriteria => write!(formatter, "no criterion names a finish line"),
            Self::TurnIncomplete => write!(formatter, "the turn ended early"),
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
    match turn.kind {
        TurnKind::Cancelled => return Next::Stop(StopReason::Cancelled),
        TurnKind::Failed if failures >= FAILURE_LIMIT => {
            return Next::Stop(StopReason::Failed);
        }
        TurnKind::Failed => {
            return Next::Continue {
                prompt: continuation_prompt(spec, turn.unmet),
            };
        }
        // A step or output limit ended the turn mid-work. One retry is the
        // whole budget here: the goal's own failure counter already governs
        // hard failures, and an incomplete turn is its own brake — the next
        // turn resumes from the same history.
        TurnKind::Incomplete => {
            return Next::Continue {
                prompt: continuation_prompt(spec, turn.unmet),
            };
        }
        TurnKind::Finished => {}
    }
    if spec.criteria.is_empty() {
        return Next::Stop(StopReason::NoCriteria);
    }
    if turn.unmet.is_empty() {
        return Next::Stop(StopReason::Complete);
    }
    Next::Continue {
        prompt: continuation_prompt(spec, turn.unmet),
    }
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
}

impl<'a> TurnResult<'a> {
    /// A result from the stop classification and the unmet list.
    #[must_use]
    pub fn new(kind: TurnKind, unmet: &'a [String]) -> Self {
        Self { kind, unmet }
    }
}

/// The continuation prompt: the remaining criteria and the reporting
/// contract. Same shape as the first turn's, so a resumed agent behaves like
/// a fresh one.
fn continuation_prompt(spec: &GoalSpec, unmet: &[String]) -> String {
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
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("unmet:") {
            let rest = rest.trim();
            if rest.eq_ignore_ascii_case("none") || rest.is_empty() {
                return Vec::new();
            }
            return rest
                .split(',')
                .map(str::trim)
                .filter(|id| {
                    // A name the goal never issued is noise, not a criterion;
                    // counting it unmet would loop on nothing.
                    known.iter().any(|criterion| criterion.id == *id)
                })
                .map(str::to_owned)
                .collect();
        }
    }
    known.iter().map(|criterion| criterion.id.clone()).collect()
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
    fn unknown_ids_are_dropped() {
        let known = spec().criteria;
        let unmet = parse_unmet("unmet: C9, C1", &known);
        assert_eq!(unmet, vec!["C1".to_owned()]);
    }

    #[test]
    fn goal_spec_round_trips_through_json() {
        let spec = spec();
        let text = serde_json::to_string(&spec).expect("serialize");
        let back: GoalSpec = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, spec);
    }
}
