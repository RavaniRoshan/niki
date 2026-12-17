//! Shared token admission for the two Duo lanes and the optional router.
//!
//! One ledger covers every provider request: coder, planner, retries and
//! routed decisions. A request reserves estimated input plus its maximum
//! output before it is sent; settlement replaces the reservation with the
//! reported usage. Missing usage keeps the full reservation as conservative
//! spend and is flagged so the return view can show the uncertainty. The
//! verification reserve is reachable only by a `verification` role.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use niki_agent::RequestAdmission;
use niki_provider::Usage;

/// One admitted request in the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionEntry {
    /// Ticket id returned by [`RequestAdmission::admit`].
    pub ticket: u64,
    /// Role the request was attributed to.
    pub role: String,
    /// Tokens reserved before the request.
    pub reserved: u64,
    /// Actual tokens, after settlement; `None` while in flight.
    pub settled: Option<u64>,
    /// Whether settlement had no usage report and charged the reservation.
    pub missing_usage: bool,
}

#[derive(Debug, Clone)]
struct Live {
    base_role: String,
    decision: bool,
    reserved: u64,
}

#[derive(Debug, Default)]
struct State {
    next_ticket: u64,
    live: BTreeMap<u64, Live>,
    entries: Vec<AdmissionEntry>,
    spent_total: u64,
    spent_by_role: BTreeMap<String, u64>,
    spent_decision: u64,
}

/// Token admission shared by both lanes and the router.
#[derive(Debug)]
pub struct DuoBudget {
    total: u64,
    planner: u64,
    verification_reserve: u64,
    decision_limit: u64,
    state: Mutex<State>,
    refusals: AtomicU64,
}

impl DuoBudget {
    /// A budget with the configured total and planner allowances.
    #[must_use]
    pub fn new(total: u64, planner: u64, verification_reserve: u64) -> Self {
        Self {
            total,
            planner,
            verification_reserve,
            decision_limit: 5_000,
            state: Mutex::new(State::default()),
            refusals: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn reserved_total(state: &State) -> u64 {
        state.live.values().map(|entry| entry.reserved).sum()
    }

    fn reserved_for_role(state: &State, role: &str) -> u64 {
        state
            .live
            .values()
            .filter(|entry| entry.base_role == role)
            .map(|entry| entry.reserved)
            .sum()
    }

    fn reserved_decision(state: &State) -> u64 {
        state
            .live
            .values()
            .filter(|entry| entry.decision)
            .map(|entry| entry.reserved)
            .sum()
    }

    /// Tokens spent against the total allowance (settled only).
    #[must_use]
    pub fn spent_total(&self) -> u64 {
        self.lock().spent_total
    }

    /// Tokens spent by one attributed role.
    #[must_use]
    pub fn spent_by_role(&self, role: &str) -> u64 {
        self.lock().spent_by_role.get(role).copied().unwrap_or(0)
    }

    /// Tokens spent on routed decisions.
    #[must_use]
    pub fn spent_decision(&self) -> u64 {
        self.lock().spent_decision
    }

    /// Number of requests refused by admission.
    #[must_use]
    pub fn refusals(&self) -> u64 {
        self.refusals.load(Ordering::Acquire)
    }

    /// Every settled or in-flight request, in admission order.
    #[must_use]
    pub fn entries(&self) -> Vec<AdmissionEntry> {
        self.lock().entries.clone()
    }

    /// Ticket ids whose request settled without a usage report.
    #[must_use]
    pub fn missing_usage(&self) -> Vec<u64> {
        self.lock()
            .entries
            .iter()
            .filter(|entry| entry.missing_usage)
            .map(|entry| entry.ticket)
            .collect()
    }

    /// Release every live reservation without spending it.
    ///
    /// Used when a lane stops before the provider stream settles.
    pub fn cancel_all(&self) {
        let mut state = self.lock();
        state.live.clear();
    }
}

impl RequestAdmission for DuoBudget {
    fn admit(&self, role: &str, input: u64, max_output: u64) -> Result<u64, String> {
        let amount = input.saturating_add(max_output);
        let mut state = self.lock();
        let decision = role.starts_with("decision");
        let base_role = if decision {
            role.split_once(':').map_or("coder", |(_, base)| base)
        } else {
            role
        };
        let verification = base_role == "verification";
        let reserved = Self::reserved_total(&state);
        let committed = state.spent_total.saturating_add(reserved);
        let ceiling = if verification {
            self.total
        } else {
            self.total.saturating_sub(self.verification_reserve)
        };
        if committed.saturating_add(amount) > ceiling {
            self.refusals.fetch_add(1, Ordering::Release);
            return Err(format!(
                "request needs {amount} tokens but only {} remain before the ceiling",
                ceiling.saturating_sub(committed)
            ));
        }
        if base_role == "planner" {
            let planner_committed = state
                .spent_by_role
                .get("planner")
                .copied()
                .unwrap_or(0)
                .saturating_add(Self::reserved_for_role(&state, "planner"));
            if planner_committed.saturating_add(amount) > self.planner {
                self.refusals.fetch_add(1, Ordering::Release);
                return Err(format!(
                    "planner allowance {} cannot cover {amount} more tokens",
                    self.planner
                ));
            }
        }
        if decision {
            let decision_committed = state
                .spent_decision
                .saturating_add(Self::reserved_decision(&state));
            if decision_committed.saturating_add(amount) > self.decision_limit {
                self.refusals.fetch_add(1, Ordering::Release);
                return Err(format!(
                    "router allowance {} cannot cover {amount} more tokens",
                    self.decision_limit
                ));
            }
        }
        state.next_ticket = state.next_ticket.saturating_add(1);
        let ticket = state.next_ticket;
        state.live.insert(
            ticket,
            Live {
                base_role: base_role.to_owned(),
                decision,
                reserved: amount,
            },
        );
        state.entries.push(AdmissionEntry {
            ticket,
            role: role.to_owned(),
            reserved: amount,
            settled: None,
            missing_usage: false,
        });
        Ok(ticket)
    }

    fn settle(&self, ticket: u64, usage: Option<Usage>) {
        let mut state = self.lock();
        let Some(live) = state.live.remove(&ticket) else {
            return;
        };
        let missing = usage.is_none();
        let actual = usage.map_or(live.reserved, |usage| {
            usage.input_tokens.saturating_add(usage.output_tokens)
        });
        state.spent_total = state.spent_total.saturating_add(actual);
        *state
            .spent_by_role
            .entry(live.base_role.clone())
            .or_insert(0) += actual;
        if live.decision {
            state.spent_decision = state.spent_decision.saturating_add(actual);
        }
        if let Some(entry) = state
            .entries
            .iter_mut()
            .find(|entry| entry.ticket == ticket)
        {
            entry.settled = Some(actual);
            entry.missing_usage = missing;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_final_tokens_admit_once_and_never_overspend() {
        let budget = std::sync::Arc::new(DuoBudget::new(1_000, 500, 200));
        let first = budget.admit("coder", 300, 500);
        assert!(first.is_ok(), "first reservation leaves room");
        let second = budget.admit("planner", 300, 500);
        assert!(second.is_err(), "the competing final request is refused");
        assert_eq!(budget.refusals(), 1);
        budget.settle(
            first.expect("ticket"),
            Some(Usage {
                input_tokens: 300,
                output_tokens: 400,
            }),
        );
        assert_eq!(budget.spent_total(), 700);
        assert!(budget.spent_total() <= 800, "reserve was protected");
    }

    #[test]
    fn verification_reaches_the_reserve_and_missing_usage_keeps_the_reservation() {
        let budget = DuoBudget::new(1_000, 300, 200);
        let coder = budget.admit("coder", 500, 100).expect("within normal cap");
        budget.settle(
            coder,
            Some(Usage {
                input_tokens: 500,
                output_tokens: 100,
            }),
        );
        assert!(
            budget.admit("coder", 150, 100).is_err(),
            "normal role cannot take reserve"
        );
        let check = budget
            .admit("verification", 150, 50)
            .expect("verification may use reserve");
        budget.settle(check, None);
        assert_eq!(budget.missing_usage(), vec![check]);
        assert_eq!(budget.spent_total(), 800);
        assert_eq!(budget.spent_by_role("verification"), 200);
    }

    #[test]
    fn planner_allowance_and_router_subset_count_once() {
        let budget = DuoBudget::new(10_000, 600, 0);
        let planner = budget.admit("planner", 200, 200).expect("planner room");
        budget.settle(
            planner,
            Some(Usage {
                input_tokens: 200,
                output_tokens: 100,
            }),
        );
        assert!(
            budget.admit("planner", 200, 200).is_err(),
            "planner cap reached"
        );
        assert!(
            budget.admit("coder", 200, 200).is_ok(),
            "coder still has room"
        );
        let decision = budget
            .admit("decision:planner", 100, 100)
            .expect("decision room");
        assert_eq!(budget.spent_total(), 300, "router has not settled yet");
        budget.settle(
            decision,
            Some(Usage {
                input_tokens: 100,
                output_tokens: 50,
            }),
        );
        assert_eq!(budget.spent_total(), 450);
        assert_eq!(budget.spent_by_role("planner"), 450);
        assert_eq!(budget.spent_decision(), 150);
    }
}
