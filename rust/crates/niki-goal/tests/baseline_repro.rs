//! Baseline reproducers for goal report parsing and continuation decisions.
//!
//! These assert the required contract from the Niki Field Plan. They fail on
//! baseline 0ebf46e by design and become regression coverage once fixed.

use niki_goal::{
    Criterion, EvidenceState, GoalProgress, GoalSpec, Next, StopReason, TurnKind, TurnResult,
    decide, decide_with_progress, parse_unmet,
};

fn spec() -> GoalSpec {
    GoalSpec {
        outcome: "prepare a handoff".to_owned(),
        constraints: Vec::new(),
        exclusions: Vec::new(),
        criteria: vec![
            Criterion::new("C1", "handoff.txt exists"),
            Criterion::new("C2", "the check confirms the contents"),
        ],
    }
}

fn all_open() -> Vec<String> {
    spec().criteria.iter().map(|c| c.id.clone()).collect()
}

#[test]
fn g01_bare_unmet_marker_never_completes_or_drops_work() {
    let known = spec().criteria;
    let reported = parse_unmet("nothing was written\nunmet:", &known);
    assert!(
        !reported.is_empty(),
        "a bare unmet: marker is invalid and must keep criteria visible"
    );
    let next = decide(&spec(), 0, TurnResult::new(TurnKind::Finished, &reported));
    assert!(
        !matches!(next, Next::Stop(StopReason::Complete)),
        "a bare marker must never close the goal: {next:?}"
    );
}

#[test]
fn g02_unknown_and_malformed_reports_cannot_remove_open_criteria() {
    let known = spec().criteria;

    let unknown_only = parse_unmet("unmet: C9", &known);
    assert_eq!(
        unknown_only,
        all_open(),
        "an unknown-only report leaves every criterion open"
    );

    let mixed = parse_unmet("unmet: C9, C1", &known);
    assert_eq!(
        mixed,
        all_open(),
        "a mixed report with an unknown ID is malformed and leaves every criterion open"
    );

    let duplicate = parse_unmet("unmet: C1, C1", &known);
    assert_eq!(
        duplicate,
        all_open(),
        "a duplicate ID report is malformed and leaves every criterion open"
    );
}

#[test]
fn g03_quoted_or_stale_success_cannot_close_the_goal() {
    let known = spec().criteria;
    let text = "Earlier draft output:\n```\nunmet: none\n```\n\
                error: could not write handoff.txt\n";
    let reported = parse_unmet(text, &known);
    assert_eq!(
        reported,
        all_open(),
        "a success marker inside a fenced block is quoted output, not the final report"
    );
    let next = decide(&spec(), 0, TurnResult::new(TurnKind::Finished, &reported));
    assert!(
        !matches!(next, Next::Stop(StopReason::Complete)),
        "quoted success must not complete the goal"
    );
}

#[test]
fn g04_contradictory_evidence_cannot_complete() {
    let known = spec().criteria;
    let reported = parse_unmet("unmet: none", &known);
    assert!(reported.is_empty());
    let turn = TurnResult::new(TurnKind::Finished, &reported).with_evidence(EvidenceState::Failed);
    let next = decide(&spec(), 0, turn);
    assert!(
        !matches!(next, Next::Stop(StopReason::Complete)),
        "a failed checker must override self-reported success: {next:?}"
    );
}

#[test]
fn g05_repeated_nonprogress_stops_finitely() {
    let known = spec().criteria;
    let reported = parse_unmet("unmet: C1", &known);
    let mut progress = GoalProgress::new();
    let mut continued = 0;
    let mut stopped = false;
    for _ in 0..6 {
        match decide_with_progress(
            &spec(),
            &mut progress,
            TurnResult::new(TurnKind::Finished, &reported),
        ) {
            Next::Continue { .. } => continued += 1,
            Next::Stop(_) => {
                stopped = true;
                break;
            }
        }
    }
    assert!(
        stopped,
        "identical unmet C1 with no new evidence must hit a configured stop cap (continued {continued} times)"
    );
}

#[test]
fn g08_repeated_incomplete_turns_stop_at_the_documented_cap() {
    let known = spec().criteria;
    let reported = parse_unmet("unmet: C1", &known);
    let mut progress = GoalProgress::new();
    let mut continued = 0;
    let mut stopped = false;
    for _ in 0..4 {
        match decide_with_progress(
            &spec(),
            &mut progress,
            TurnResult::new(TurnKind::Incomplete, &reported),
        ) {
            Next::Continue { .. } => continued += 1,
            Next::Stop(_) => {
                stopped = true;
                break;
            }
        }
    }
    assert!(
        stopped,
        "incomplete retries need a cap instead of continuing forever (continued {continued} times)"
    );
}
