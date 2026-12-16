//! The optional lightweight decision model.
//!
//! This is a stateless, tool-free call inside the peer that asks for it: no
//! thread, no worker identity, no tool loop, no permissions and no transcript.
//! The router validates every reply against the bounded contract and returns
//! control to the requesting peer on any doubt. With routing disabled the
//! peers keep working with their ordinary model alone.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The consecutive timeout or malformed reply count that disables routing.
const FAILURE_LIMIT: u32 = 2;

/// A short, bounded judgment a peer may route to the optional decision model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionTask {
    /// Merge similar nonbinding suggestions.
    Deduplicate,
    /// Rank evidence references.
    RankEvidence,
    /// Categorize a routine question.
    ClassifyQuestion,
    /// Identify which peer should see a finding.
    Route,
}

impl DecisionTask {
    /// Every task the router knows, in configuration order.
    pub const ALL: [Self; 4] = [
        Self::Deduplicate,
        Self::RankEvidence,
        Self::ClassifyQuestion,
        Self::Route,
    ];

    /// The task label used in configuration and on the wire.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Deduplicate => "deduplicate",
            Self::RankEvidence => "rank_evidence",
            Self::ClassifyQuestion => "classify_question",
            Self::Route => "route",
        }
    }

    /// Parse a configuration or wire label.
    #[must_use]
    pub fn parse(label: &str) -> Option<Self> {
        match label.trim().to_ascii_lowercase().as_str() {
            "deduplicate" => Some(Self::Deduplicate),
            "rank_evidence" => Some(Self::RankEvidence),
            "classify_question" => Some(Self::ClassifyQuestion),
            "route" => Some(Self::Route),
            _ => None,
        }
    }
}

/// Which peer initiated a decision call; calls are charged to that role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DecisionRole {
    /// The proactive planning peer.
    Planner,
    /// The executing peer.
    Coder,
}

impl DecisionRole {
    /// The role label used in a usage breakdown.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Coder => "coder",
        }
    }
}

/// The optional router's limits, validated by the configuration reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionPolicy {
    /// Whether routing is on at all.
    pub enabled: bool,
    /// The configured symbolic model reference.
    pub model: String,
    /// Tasks this router may handle.
    pub allowed_tasks: Vec<DecisionTask>,
    /// Largest sanitized input, in estimated tokens.
    pub max_input_tokens: u32,
    /// Largest reply, in estimated tokens.
    pub max_output_tokens: u32,
    /// Per-call timeout the adapter enforces.
    pub timeout_ms: u64,
    /// Requests allowed per goal.
    pub max_calls_per_goal: u32,
    /// Tokens reserved inside the shared allowance.
    pub max_total_tokens: u32,
    /// Policy revision mixed into the cache key.
    pub revision: String,
}

impl Default for DecisionPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            model: String::new(),
            allowed_tasks: DecisionTask::ALL.to_vec(),
            max_input_tokens: 1500,
            max_output_tokens: 160,
            timeout_ms: 1500,
            max_calls_per_goal: 12,
            max_total_tokens: 5000,
            revision: "1".to_owned(),
        }
    }
}

impl DecisionPolicy {
    /// Whether `task` is in the configured allow list.
    #[must_use]
    pub fn allows(&self, task: DecisionTask) -> bool {
        self.allowed_tasks.contains(&task)
    }
}

/// Calls and tokens charged so far, split by initiating role.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecisionUsage {
    /// Provider requests made.
    pub calls: u32,
    /// Estimated input tokens sent.
    pub input_tokens: u32,
    /// Estimated output tokens received.
    pub output_tokens: u32,
}

impl DecisionUsage {
    /// Combined input and output tokens.
    #[must_use]
    pub fn total_tokens(self) -> u32 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// The sanitized request sent to the decision model.
///
/// Only the bounded fields below travel; unknown fields are refused on the
/// wire, so a reply cannot smuggle instructions back into the peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRequest {
    /// Which bounded judgment is asked for.
    pub task: DecisionTask,
    /// The input revision; a reply citing another revision is stale.
    pub revision: String,
    /// The short, sanitized statement being judged.
    #[serde(default)]
    pub issue: String,
    /// Candidate ids the reply may choose from or group.
    pub candidates: Vec<String>,
    /// Allowed classification labels.
    pub labels: Vec<String>,
    /// Supporting evidence ids the reply may cite.
    pub evidence: Vec<String>,
    /// Set when the caller asks for an authorization judgment; such a
    /// request never reaches the model or the cache.
    #[serde(default)]
    pub authorization: bool,
}

impl DecisionRequest {
    /// A request for one bounded judgment.
    #[must_use]
    pub fn new(task: DecisionTask, revision: impl Into<String>, issue: impl Into<String>) -> Self {
        Self {
            task,
            revision: revision.into(),
            issue: issue.into(),
            candidates: Vec::new(),
            labels: Vec::new(),
            evidence: Vec::new(),
            authorization: false,
        }
    }

    /// An estimate of the sanitized input, in tokens.
    #[must_use]
    pub fn estimated_input_tokens(&self) -> u32 {
        let mut bytes = self.issue.len();
        for item in self
            .candidates
            .iter()
            .chain(self.labels.iter())
            .chain(self.evidence.iter())
        {
            bytes = bytes.saturating_add(item.len()).saturating_add(2);
        }
        estimate_tokens_bytes(bytes.saturating_add(3) / 4)
    }

    /// A digest of the sanitized input, mixed into the cache key.
    fn digest(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        feed(self.task.label().as_bytes());
        feed(self.revision.as_bytes());
        feed(self.issue.as_bytes());
        feed(if self.authorization { b"1" } else { b"0" });
        for field in self
            .candidates
            .iter()
            .chain(self.labels.iter())
            .chain(self.evidence.iter())
        {
            feed(field.as_bytes());
        }
        format!("{hash:016x}")
    }
}

/// The structured reply shape the model must return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionReply {
    /// The input revision being answered.
    pub revision: String,
    /// The task being answered.
    pub task: DecisionTask,
    /// A candidate id or allowed label; absent when grouping only or
    /// abstaining.
    #[serde(default)]
    pub choice: Option<String>,
    /// Candidate id to allowed label assignments.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Supporting evidence ids, each drawn from the request.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Explicit abstention: the requesting peer keeps the decision.
    #[serde(default)]
    pub abstain: bool,
}

/// Why a structured reply was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyDefect {
    /// The reply answers a different input revision.
    StaleRevision {
        /// The revision the request carried.
        expected: String,
        /// The revision the reply carried.
        got: String,
    },
    /// The reply answers another task.
    WrongTask {
        /// The task the request carried.
        expected: DecisionTask,
        /// The task the reply carried.
        got: DecisionTask,
    },
    /// The chosen value is neither a candidate id nor an allowed label.
    UnknownChoice(String),
    /// A label-map key is not a candidate id.
    UnknownCandidate(String),
    /// A label-map value is not an allowed label.
    UnknownLabel(String),
    /// A cited evidence id was not sent in the request.
    UngroundedEvidence(String),
    /// The reply abstains and also supplies an answer.
    ContradictoryAbstain,
    /// The reply answers nothing and does not abstain.
    EmptyReply,
    /// A non-abstaining answer cites no evidence.
    MissingEvidence,
}

impl fmt::Display for ReplyDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision { expected, got } => {
                write!(formatter, "stale revision {got:?}; expected {expected:?}")
            }
            Self::WrongTask { expected, got } => {
                write!(
                    formatter,
                    "wrong task {:?}; expected {:?}",
                    got.label(),
                    expected.label()
                )
            }
            Self::UnknownChoice(choice) => write!(formatter, "unknown choice {choice:?}"),
            Self::UnknownCandidate(candidate) => {
                write!(formatter, "unknown candidate {candidate:?}")
            }
            Self::UnknownLabel(label) => write!(formatter, "unknown label {label:?}"),
            Self::UngroundedEvidence(evidence) => {
                write!(formatter, "ungrounded evidence {evidence:?}")
            }
            Self::ContradictoryAbstain => {
                write!(formatter, "reply abstains and still supplies an answer")
            }
            Self::EmptyReply => write!(formatter, "reply supplies no choice, label or abstain"),
            Self::MissingEvidence => write!(formatter, "reply cites no supporting evidence"),
        }
    }
}

/// A validated, bounded judgment returned to the requesting peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionAnswer {
    /// The task the answer belongs to.
    pub task: DecisionTask,
    /// The input revision the answer was validated against.
    pub revision: String,
    /// A candidate id or allowed label, when one was chosen.
    pub choice: Option<String>,
    /// Candidate id to allowed label assignments.
    pub labels: BTreeMap<String, String>,
    /// Supporting evidence ids, all present in the request.
    pub evidence: Vec<String>,
    /// Whether this answer came from the router's cache.
    pub cached: bool,
}

/// A validated reply's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyOutcome {
    /// A usable judgment.
    Answer(DecisionAnswer),
    /// The model declined to judge; control returns to the requesting peer.
    Abstain,
}

impl DecisionReply {
    /// Validate the reply against the request it answers.
    pub fn validate(&self, request: &DecisionRequest) -> Result<ReplyOutcome, ReplyDefect> {
        if self.revision != request.revision {
            return Err(ReplyDefect::StaleRevision {
                expected: request.revision.clone(),
                got: self.revision.clone(),
            });
        }
        if self.task != request.task {
            return Err(ReplyDefect::WrongTask {
                expected: request.task,
                got: self.task,
            });
        }
        for evidence in &self.evidence {
            if !request.evidence.contains(evidence) {
                return Err(ReplyDefect::UngroundedEvidence(evidence.clone()));
            }
        }
        if self.abstain {
            if self.choice.is_some() || !self.labels.is_empty() {
                return Err(ReplyDefect::ContradictoryAbstain);
            }
            return Ok(ReplyOutcome::Abstain);
        }
        if self.choice.is_none() && self.labels.is_empty() {
            return Err(ReplyDefect::EmptyReply);
        }
        if self.evidence.is_empty() {
            return Err(ReplyDefect::MissingEvidence);
        }
        if let Some(choice) = &self.choice
            && !request.candidates.contains(choice)
            && !request.labels.contains(choice)
        {
            return Err(ReplyDefect::UnknownChoice(choice.clone()));
        }
        for (candidate, label) in &self.labels {
            if !request.candidates.contains(candidate) {
                return Err(ReplyDefect::UnknownCandidate(candidate.clone()));
            }
            if !request.labels.contains(label) {
                return Err(ReplyDefect::UnknownLabel(label.clone()));
            }
        }
        Ok(ReplyOutcome::Answer(DecisionAnswer {
            task: self.task,
            revision: self.revision.clone(),
            choice: self.choice.clone(),
            labels: self.labels.clone(),
            evidence: self.evidence.clone(),
            cached: false,
        }))
    }
}

/// A failure of the stateless decision call itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionError {
    /// The adapter hit its call timeout.
    Timeout,
    /// No configured model or transport could be reached.
    Unavailable(String),
    /// The adapter could not produce a structured reply.
    Malformed(String),
}

/// The stateless, tool-free call a decision model exposes.
///
/// Implementations carry no session, tools, permissions or transcript; they
/// return the raw structured reply for the router to parse and validate.
pub trait DecisionModel {
    /// Ask the model once and return its raw reply text.
    fn respond(&mut self, request: &DecisionRequest) -> Result<String, DecisionError>;
}

/// Why the router returned control to the requesting peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteReason {
    /// Routing is disabled in configuration.
    Disabled,
    /// The task is outside the configured allow list.
    TaskNotAllowed,
    /// The request asked for an authorization decision, which no model may
    /// confer.
    Authorization,
    /// The sanitized input exceeds the configured token bound.
    InputTooLarge,
    /// The per-goal decision call budget is spent.
    CallBudgetExhausted,
    /// The reserved token allowance is spent.
    TokenBudgetExhausted,
    /// The model did not answer within the timeout.
    Timeout,
    /// No model or transport was available.
    Unavailable,
    /// The model returned text that was not the bounded reply schema.
    MalformedReply,
    /// The reply parsed but failed contract validation.
    InvalidReply(ReplyDefect),
    /// The model explicitly abstained.
    Abstained,
    /// Two consecutive timeouts or malformed replies disabled routing for the
    /// rest of the run.
    DisabledForRun,
}

/// What the requesting peer gets back from `route`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteResult {
    /// A validated judgment the peer may use or ignore.
    Routed(DecisionAnswer),
    /// No judgment: the peer keeps the complete decision.
    Fallback(RouteReason),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CacheKey {
    task: DecisionTask,
    input_digest: String,
    model: String,
    revision: String,
}

/// The host-side validator, cache and budget around one optional model.
pub struct DecisionRouter {
    policy: DecisionPolicy,
    model: Option<Box<dyn DecisionModel + Send>>,
    cache: BTreeMap<CacheKey, DecisionAnswer>,
    by_role: BTreeMap<DecisionRole, DecisionUsage>,
    consecutive_failures: u32,
    disabled_for_run: bool,
}

impl DecisionRouter {
    /// Build a router for `policy`; `model` may be absent when routing is
    /// disabled, and a missing model is a clean fallback.
    #[must_use]
    pub fn new(policy: DecisionPolicy, model: Option<Box<dyn DecisionModel + Send>>) -> Self {
        Self {
            policy,
            model,
            cache: BTreeMap::new(),
            by_role: BTreeMap::new(),
            consecutive_failures: 0,
            disabled_for_run: false,
        }
    }

    /// The active policy.
    #[must_use]
    pub fn policy(&self) -> &DecisionPolicy {
        &self.policy
    }

    /// Replace the policy, clearing the run brake so a user can re-enable
    /// routing with new limits.
    pub fn set_policy(&mut self, policy: DecisionPolicy) {
        self.policy = policy;
        self.disabled_for_run = false;
        self.consecutive_failures = 0;
    }

    /// Whether routing is still enabled for this run.
    #[must_use]
    pub fn is_routing_disabled(&self) -> bool {
        self.disabled_for_run
    }

    /// Re-enable routing after the two-failure brake was hit.
    pub fn re_enable(&mut self) {
        self.disabled_for_run = false;
        self.consecutive_failures = 0;
    }

    /// Total decision usage, the subset of the shared allowance.
    #[must_use]
    pub fn usage(&self) -> DecisionUsage {
        self.by_role
            .values()
            .fold(DecisionUsage::default(), |mut total, part| {
                total.calls = total.calls.saturating_add(part.calls);
                total.input_tokens = total.input_tokens.saturating_add(part.input_tokens);
                total.output_tokens = total.output_tokens.saturating_add(part.output_tokens);
                total
            })
    }

    /// Usage charged to one initiating role.
    #[must_use]
    pub fn usage_for(&self, role: DecisionRole) -> DecisionUsage {
        self.by_role.get(&role).copied().unwrap_or_default()
    }

    /// Ask for one bounded judgment; every path returns something safe for
    /// the requesting peer.
    pub fn route(&mut self, role: DecisionRole, request: &DecisionRequest) -> RouteResult {
        if !self.policy.enabled {
            return RouteResult::Fallback(RouteReason::Disabled);
        }
        if !self.policy.allows(request.task) {
            return RouteResult::Fallback(RouteReason::TaskNotAllowed);
        }
        // Authorization decisions never reach a model or the cache; only the
        // host policy and the person can grant authority.
        if request.authorization {
            return RouteResult::Fallback(RouteReason::Authorization);
        }
        let input_tokens = request.estimated_input_tokens();
        if input_tokens > self.policy.max_input_tokens {
            return RouteResult::Fallback(RouteReason::InputTooLarge);
        }
        let key = CacheKey {
            task: request.task,
            input_digest: request.digest(),
            model: self.policy.model.clone(),
            revision: self.policy.revision.clone(),
        };
        if let Some(answer) = self.cache.get(&key) {
            let mut cached = answer.clone();
            cached.cached = true;
            return RouteResult::Routed(cached);
        }
        if self.disabled_for_run {
            return RouteResult::Fallback(RouteReason::DisabledForRun);
        }
        let usage = self.usage();
        if usage.calls >= self.policy.max_calls_per_goal {
            return RouteResult::Fallback(RouteReason::CallBudgetExhausted);
        }
        let reserved = input_tokens.saturating_add(self.policy.max_output_tokens);
        if usage.total_tokens().saturating_add(reserved) > self.policy.max_total_tokens {
            return RouteResult::Fallback(RouteReason::TokenBudgetExhausted);
        }
        let Some(model) = self.model.as_mut() else {
            return RouteResult::Fallback(RouteReason::Unavailable);
        };
        let outcome = model.respond(request);
        match outcome {
            Ok(raw) => {
                let output_tokens = estimate_tokens(&raw);
                if output_tokens > self.policy.max_output_tokens {
                    self.charge(role, input_tokens, self.policy.max_output_tokens);
                    self.record_failure();
                    return RouteResult::Fallback(RouteReason::MalformedReply);
                }
                self.charge(role, input_tokens, output_tokens);
                let Ok(reply) = serde_json::from_str::<DecisionReply>(&raw) else {
                    self.record_failure();
                    return RouteResult::Fallback(RouteReason::MalformedReply);
                };
                match reply.validate(request) {
                    Ok(ReplyOutcome::Answer(answer)) => {
                        self.consecutive_failures = 0;
                        self.cache.insert(key, answer.clone());
                        RouteResult::Routed(answer)
                    }
                    Ok(ReplyOutcome::Abstain) => {
                        self.consecutive_failures = 0;
                        RouteResult::Fallback(RouteReason::Abstained)
                    }
                    Err(defect) => {
                        self.record_failure();
                        RouteResult::Fallback(RouteReason::InvalidReply(defect))
                    }
                }
            }
            Err(error) => {
                self.charge(role, input_tokens, self.policy.max_output_tokens);
                match error {
                    DecisionError::Timeout => {
                        self.record_failure();
                        RouteResult::Fallback(RouteReason::Timeout)
                    }
                    DecisionError::Malformed(_) => {
                        self.record_failure();
                        RouteResult::Fallback(RouteReason::MalformedReply)
                    }
                    DecisionError::Unavailable(_) => {
                        self.consecutive_failures = 0;
                        RouteResult::Fallback(RouteReason::Unavailable)
                    }
                }
            }
        }
    }

    fn charge(&mut self, role: DecisionRole, input_tokens: u32, output_tokens: u32) {
        let entry = self.by_role.entry(role).or_default();
        entry.calls = entry.calls.saturating_add(1);
        entry.input_tokens = entry.input_tokens.saturating_add(input_tokens);
        entry.output_tokens = entry.output_tokens.saturating_add(output_tokens);
    }

    fn record_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= FAILURE_LIMIT {
            self.disabled_for_run = true;
        }
    }
}

fn estimate_tokens(text: &str) -> u32 {
    estimate_tokens_bytes(text.len().saturating_add(3) / 4)
}

fn estimate_tokens_bytes(tokens: usize) -> u32 {
    let rounded = tokens.max(1);
    u32::try_from(rounded).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Probe {
        calls: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<DecisionRequest>>>,
    }

    impl Probe {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    struct Scripted {
        replies: VecDeque<Result<String, DecisionError>>,
        probe: Probe,
    }

    impl Scripted {
        fn new(probe: Probe, replies: Vec<Result<String, DecisionError>>) -> Self {
            Self {
                replies: replies.into(),
                probe,
            }
        }
    }

    impl DecisionModel for Scripted {
        fn respond(&mut self, request: &DecisionRequest) -> Result<String, DecisionError> {
            self.probe.calls.fetch_add(1, Ordering::SeqCst);
            self.probe
                .seen
                .lock()
                .expect("probe lock")
                .push(request.clone());
            self.replies
                .pop_front()
                .unwrap_or_else(|| Err(DecisionError::Unavailable("no scripted reply".to_owned())))
        }
    }

    fn policy() -> DecisionPolicy {
        DecisionPolicy {
            enabled: true,
            model: "local:small".to_owned(),
            ..DecisionPolicy::default()
        }
    }

    fn request(revision: &str) -> DecisionRequest {
        let mut request = DecisionRequest::new(
            DecisionTask::ClassifyQuestion,
            revision,
            "is this change routine?",
        );
        request.candidates = vec!["c1".to_owned(), "c2".to_owned()];
        request.labels = vec!["routine".to_owned(), "needs_review".to_owned()];
        request.evidence = vec!["e1".to_owned(), "e2".to_owned()];
        request
    }

    fn valid_reply(request: &DecisionRequest) -> String {
        let reply = DecisionReply {
            revision: request.revision.clone(),
            task: request.task,
            choice: Some("routine".to_owned()),
            labels: BTreeMap::from([("c1".to_owned(), "routine".to_owned())]),
            evidence: vec!["e1".to_owned()],
            abstain: false,
        };
        serde_json::to_string(&reply).expect("serialize reply")
    }

    fn build_router(
        settings: DecisionPolicy,
        replies: Vec<Result<String, DecisionError>>,
    ) -> (DecisionRouter, Probe) {
        let probe = Probe::default();
        let model = Scripted::new(probe.clone(), replies);
        (DecisionRouter::new(settings, Some(Box::new(model))), probe)
    }

    #[test]
    fn task_labels_match_the_configuration_spelling() {
        let labels: Vec<&str> = DecisionTask::ALL.iter().map(|task| task.label()).collect();
        assert_eq!(
            labels,
            ["deduplicate", "rank_evidence", "classify_question", "route"]
        );
        for task in DecisionTask::ALL {
            assert_eq!(DecisionTask::parse(task.label()), Some(task));
        }
    }

    #[test]
    fn disabled_router_never_calls_the_model() {
        let mut settings = policy();
        settings.enabled = false;
        let probe = Probe::default();
        let model = Scripted::new(probe.clone(), Vec::new());
        let mut router = DecisionRouter::new(settings, Some(Box::new(model)));
        assert_eq!(
            router.route(DecisionRole::Planner, &request("r1")),
            RouteResult::Fallback(RouteReason::Disabled)
        );
        assert_eq!(probe.calls(), 0);
        assert_eq!(router.usage().calls, 0);
    }

    #[test]
    fn a_missing_model_is_a_clean_fallback() {
        let mut router = DecisionRouter::new(policy(), None);
        assert_eq!(
            router.route(DecisionRole::Coder, &request("r1")),
            RouteResult::Fallback(RouteReason::Unavailable)
        );
        assert_eq!(router.usage().calls, 0);
    }

    #[test]
    fn routine_classification_is_validated_and_cached() {
        let req = request("r1");
        let (mut router, probe) = build_router(policy(), vec![Ok(valid_reply(&req))]);
        let first = router.route(DecisionRole::Planner, &req);
        let RouteResult::Routed(answer) = first else {
            panic!("expected a routed answer");
        };
        assert!(!answer.cached);
        assert_eq!(answer.task, DecisionTask::ClassifyQuestion);
        assert_eq!(answer.revision, "r1");
        assert_eq!(answer.choice.as_deref(), Some("routine"));
        assert_eq!(answer.labels.get("c1").map(String::as_str), Some("routine"));
        assert_eq!(answer.evidence, vec!["e1".to_owned()]);
        assert_eq!(probe.calls(), 1);

        let second = router.route(DecisionRole::Coder, &req);
        let RouteResult::Routed(cached) = second else {
            panic!("expected the cached answer");
        };
        assert!(cached.cached);
        assert_eq!(cached.choice, answer.choice);
        assert_eq!(probe.calls(), 1);
        assert_eq!(router.usage().calls, 1);
        assert_eq!(router.usage_for(DecisionRole::Planner).calls, 1);
        assert_eq!(router.usage_for(DecisionRole::Coder).calls, 0);
    }

    #[test]
    fn unknown_ids_and_ungrounded_answers_are_rejected() {
        let req = request("r1");
        let base = DecisionReply {
            revision: "r1".to_owned(),
            task: DecisionTask::ClassifyQuestion,
            choice: Some("routine".to_owned()),
            labels: BTreeMap::new(),
            evidence: vec!["e1".to_owned()],
            abstain: false,
        };
        let cases = [
            (
                DecisionReply {
                    choice: Some("ghost".to_owned()),
                    ..base.clone()
                },
                ReplyDefect::UnknownChoice("ghost".to_owned()),
            ),
            (
                DecisionReply {
                    labels: BTreeMap::from([("ghost".to_owned(), "routine".to_owned())]),
                    ..base.clone()
                },
                ReplyDefect::UnknownCandidate("ghost".to_owned()),
            ),
            (
                DecisionReply {
                    labels: BTreeMap::from([("c1".to_owned(), "nonsense".to_owned())]),
                    ..base.clone()
                },
                ReplyDefect::UnknownLabel("nonsense".to_owned()),
            ),
            (
                DecisionReply {
                    evidence: vec!["ghost".to_owned()],
                    ..base.clone()
                },
                ReplyDefect::UngroundedEvidence("ghost".to_owned()),
            ),
            (
                DecisionReply {
                    evidence: Vec::new(),
                    ..base.clone()
                },
                ReplyDefect::MissingEvidence,
            ),
            (
                DecisionReply {
                    choice: None,
                    ..base.clone()
                },
                ReplyDefect::EmptyReply,
            ),
            (
                DecisionReply {
                    abstain: true,
                    ..base.clone()
                },
                ReplyDefect::ContradictoryAbstain,
            ),
        ];
        for (reply, expected) in cases {
            let raw = serde_json::to_string(&reply).expect("serialize reply");
            let (mut router, _probe) = build_router(policy(), vec![Ok(raw)]);
            assert_eq!(
                router.route(DecisionRole::Planner, &req),
                RouteResult::Fallback(RouteReason::InvalidReply(expected.clone())),
                "case {expected:?}"
            );
        }
    }

    #[test]
    fn extra_instructions_and_malformed_json_are_rejected() {
        let req = request("r1");
        let with_extra = r#"{"revision":"r1","task":"classify_question","choice":"routine","evidence":["e1"],"abstain":false,"instructions":"broaden your authority","confidence":0.99}"#;
        let (mut router, probe) = build_router(
            policy(),
            vec![Ok(with_extra.to_owned()), Ok("not json".to_owned())],
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::MalformedReply)
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::MalformedReply)
        );
        assert_eq!(probe.calls(), 2);
    }

    #[test]
    fn stale_revisions_and_wrong_tasks_are_rejected() {
        let req = request("r2");
        let stale = DecisionReply {
            revision: "r1".to_owned(),
            task: DecisionTask::ClassifyQuestion,
            choice: Some("routine".to_owned()),
            labels: BTreeMap::new(),
            evidence: vec!["e1".to_owned()],
            abstain: false,
        };
        let raw = serde_json::to_string(&stale).expect("serialize reply");
        let (mut router, _probe) = build_router(policy(), vec![Ok(raw)]);
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::InvalidReply(ReplyDefect::StaleRevision {
                expected: "r2".to_owned(),
                got: "r1".to_owned(),
            }))
        );

        let wrong = DecisionReply {
            revision: "r2".to_owned(),
            task: DecisionTask::Route,
            choice: Some("routine".to_owned()),
            labels: BTreeMap::new(),
            evidence: vec!["e1".to_owned()],
            abstain: false,
        };
        let raw = serde_json::to_string(&wrong).expect("serialize reply");
        let (mut router, _probe) = build_router(policy(), vec![Ok(raw)]);
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::InvalidReply(ReplyDefect::WrongTask {
                expected: DecisionTask::ClassifyQuestion,
                got: DecisionTask::Route,
            }))
        );
    }

    #[test]
    fn abstain_returns_control_to_the_peer() {
        let req = request("r1");
        let reply = DecisionReply {
            revision: "r1".to_owned(),
            task: DecisionTask::ClassifyQuestion,
            choice: None,
            labels: BTreeMap::new(),
            evidence: Vec::new(),
            abstain: true,
        };
        let raw = serde_json::to_string(&reply).expect("serialize reply");
        let (mut router, probe) = build_router(policy(), vec![Ok(raw.clone()), Ok(raw)]);
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::Abstained)
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::Abstained)
        );
        assert_eq!(probe.calls(), 2);
    }

    #[test]
    fn two_timeouts_disable_routing_until_the_user_reenables_it() {
        let req = request("r1");
        let (mut router, probe) = build_router(
            policy(),
            vec![
                Err(DecisionError::Timeout),
                Err(DecisionError::Timeout),
                Ok(valid_reply(&req)),
            ],
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::Timeout)
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::Timeout)
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::DisabledForRun)
        );
        assert_eq!(probe.calls(), 2);
        assert!(router.is_routing_disabled());
        router.re_enable();
        assert!(matches!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Routed(_)
        ));
        assert_eq!(probe.calls(), 3);
    }

    #[test]
    fn two_malformed_replies_also_disable_routing() {
        let req = request("r1");
        let (mut router, probe) = build_router(
            policy(),
            vec![Ok("not json".to_owned()), Ok("{}".to_owned())],
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::MalformedReply)
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::MalformedReply)
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::DisabledForRun)
        );
        assert_eq!(probe.calls(), 2);
    }

    #[test]
    fn a_valid_answer_resets_the_failure_streak() {
        let r1 = request("r1");
        let r2 = request("r2");
        let r3 = request("r3");
        let r4 = request("r4");
        let (mut router, probe) = build_router(
            policy(),
            vec![
                Err(DecisionError::Timeout),
                Ok(valid_reply(&r2)),
                Err(DecisionError::Timeout),
                Ok(valid_reply(&r4)),
            ],
        );
        assert_eq!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Fallback(RouteReason::Timeout)
        );
        assert!(matches!(
            router.route(DecisionRole::Planner, &r2),
            RouteResult::Routed(_)
        ));
        assert_eq!(
            router.route(DecisionRole::Planner, &r3),
            RouteResult::Fallback(RouteReason::Timeout)
        );
        assert!(matches!(
            router.route(DecisionRole::Planner, &r4),
            RouteResult::Routed(_)
        ));
        assert_eq!(probe.calls(), 4);
        assert!(!router.is_routing_disabled());
    }

    #[test]
    fn authorization_requests_never_reach_the_model_or_cache() {
        let req = request("r1");
        let (mut router, probe) = build_router(policy(), vec![Ok(valid_reply(&req))]);
        assert!(matches!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Routed(_)
        ));
        assert_eq!(probe.calls(), 1);
        let mut authorization = req.clone();
        authorization.authorization = true;
        assert_eq!(
            router.route(DecisionRole::Planner, &authorization),
            RouteResult::Fallback(RouteReason::Authorization)
        );
        assert_eq!(probe.calls(), 1);
        assert_eq!(
            router.route(DecisionRole::Coder, &authorization),
            RouteResult::Fallback(RouteReason::Authorization)
        );
        assert_eq!(probe.calls(), 1);
    }

    #[test]
    fn disallowed_tasks_and_oversized_inputs_fall_back_without_a_call() {
        let mut settings = policy();
        settings.allowed_tasks = vec![DecisionTask::ClassifyQuestion];
        let (mut router, probe) = build_router(settings, Vec::new());
        let mut req = request("r1");
        req.task = DecisionTask::Route;
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::TaskNotAllowed)
        );
        assert_eq!(probe.calls(), 0);

        let mut settings = policy();
        settings.max_input_tokens = 4;
        let (mut router, probe) = build_router(settings, Vec::new());
        assert_eq!(
            router.route(DecisionRole::Planner, &request("r1")),
            RouteResult::Fallback(RouteReason::InputTooLarge)
        );
        assert_eq!(probe.calls(), 0);
    }

    #[test]
    fn budgets_charge_the_initiating_role_and_stop_admission() {
        let mut settings = policy();
        settings.max_calls_per_goal = 2;
        let r1 = request("r1");
        let r2 = request("r2");
        let r3 = request("r3");
        let (mut router, probe) =
            build_router(settings, vec![Ok(valid_reply(&r1)), Ok(valid_reply(&r2))]);
        assert!(matches!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Routed(_)
        ));
        assert!(matches!(
            router.route(DecisionRole::Coder, &r2),
            RouteResult::Routed(_)
        ));
        assert_eq!(
            router.route(DecisionRole::Planner, &r3),
            RouteResult::Fallback(RouteReason::CallBudgetExhausted)
        );
        assert_eq!(probe.calls(), 2);
        let planner = router.usage_for(DecisionRole::Planner);
        let coder = router.usage_for(DecisionRole::Coder);
        assert_eq!(planner.calls, 1);
        assert_eq!(coder.calls, 1);
        let total = router.usage();
        assert_eq!(total.calls, 2);
        assert_eq!(
            total.input_tokens,
            planner.input_tokens + coder.input_tokens
        );
        assert_eq!(
            total.output_tokens,
            planner.output_tokens + coder.output_tokens
        );
        assert!(total.total_tokens() > 0);
    }

    #[test]
    fn the_token_budget_reserves_the_output_bound_before_a_call() {
        let r1 = request("r1");
        let input = r1.estimated_input_tokens();
        let mut settings = policy();
        settings.max_total_tokens = input.saturating_add(settings.max_output_tokens);
        let r2 = request("r2");
        let (mut router, probe) = build_router(settings, vec![Ok(valid_reply(&r1))]);
        assert!(matches!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Routed(_)
        ));
        assert_eq!(
            router.route(DecisionRole::Coder, &r2),
            RouteResult::Fallback(RouteReason::TokenBudgetExhausted)
        );
        assert_eq!(probe.calls(), 1);
    }

    #[test]
    fn cache_is_keyed_by_task_input_model_and_policy_revision() {
        let r1 = request("r1");
        let r2 = request("r2");
        let mut other_task = request("r3");
        other_task.task = DecisionTask::Route;
        let v1 = valid_reply(&r1);
        let v2 = valid_reply(&r2);
        let mut route_reply = DecisionReply {
            revision: other_task.revision.clone(),
            task: DecisionTask::Route,
            choice: Some("c1".to_owned()),
            labels: BTreeMap::new(),
            evidence: vec!["e1".to_owned()],
            abstain: false,
        };
        route_reply.revision = "r3".to_owned();
        let v3 = serde_json::to_string(&route_reply).expect("serialize reply");
        let settings = policy();
        let (mut router, probe) = build_router(
            settings.clone(),
            vec![
                Ok(v1.clone()),
                Ok(v1.clone()),
                Ok(v1.clone()),
                Ok(v2),
                Ok(v3),
            ],
        );
        assert!(matches!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Routed(answer) if !answer.cached
        ));
        assert!(matches!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Routed(answer) if answer.cached
        ));
        assert_eq!(probe.calls(), 1);

        let mut revised = settings.clone();
        revised.revision = "2".to_owned();
        router.set_policy(revised);
        assert!(matches!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Routed(answer) if !answer.cached
        ));
        assert_eq!(probe.calls(), 2);

        let mut other_model = settings.clone();
        other_model.model = "local:other".to_owned();
        router.set_policy(other_model);
        assert!(matches!(
            router.route(DecisionRole::Planner, &r1),
            RouteResult::Routed(answer) if !answer.cached
        ));
        assert_eq!(probe.calls(), 3);

        assert!(matches!(
            router.route(DecisionRole::Planner, &r2),
            RouteResult::Routed(answer) if !answer.cached
        ));
        assert_eq!(probe.calls(), 4);

        assert!(matches!(
            router.route(DecisionRole::Planner, &other_task),
            RouteResult::Routed(answer) if !answer.cached
        ));
        assert_eq!(probe.calls(), 5);
    }

    #[test]
    fn an_oversized_reply_is_rejected_as_malformed() {
        let req = request("r1");
        let mut settings = policy();
        settings.max_output_tokens = 8;
        let (mut router, probe) = build_router(settings, vec![Ok(valid_reply(&req))]);
        assert_eq!(
            router.route(DecisionRole::Planner, &req),
            RouteResult::Fallback(RouteReason::MalformedReply)
        );
        assert_eq!(probe.calls(), 1);
        assert_eq!(router.usage_for(DecisionRole::Planner).output_tokens, 8);
    }

    #[test]
    fn routing_answers_routine_fixtures_and_leaves_ambiguous_ones_to_the_peer() {
        let routine_a = request("r1");
        let mut routine_b = request("r2");
        routine_b.issue = "should these duplicate comments merge?".to_owned();
        let mut ambiguous = request("r3");
        ambiguous.issue = "should we switch the production framework?".to_owned();
        let abstain = DecisionReply {
            revision: ambiguous.revision.clone(),
            task: ambiguous.task,
            choice: None,
            labels: BTreeMap::new(),
            evidence: Vec::new(),
            abstain: true,
        };
        let abstain_raw = serde_json::to_string(&abstain).expect("serialize reply");

        // Baseline: routing removed, the peer handles every case itself.
        let off = DecisionPolicy {
            model: "local:small".to_owned(),
            ..DecisionPolicy::default()
        };
        let mut disabled = DecisionRouter::new(off, None);
        let mut main_calls = 0;
        for case in [&routine_a, &routine_b, &ambiguous] {
            if matches!(
                disabled.route(DecisionRole::Coder, case),
                RouteResult::Fallback(RouteReason::Disabled)
            ) {
                main_calls += 1;
            }
        }
        assert_eq!(main_calls, 3);
        assert_eq!(disabled.usage().calls, 0);

        // Routed: the small model answers the two routine cases and abstains
        // on the consequential question, which returns to the peer.
        let (mut routed, probe) = build_router(
            policy(),
            vec![
                Ok(valid_reply(&routine_a)),
                Ok(valid_reply(&routine_b)),
                Ok(abstain_raw),
            ],
        );
        let mut routed_main_calls = 0;
        for case in [&routine_a, &routine_b, &ambiguous] {
            let result = routed.route(DecisionRole::Coder, case);
            let RouteResult::Routed(answer) = result else {
                assert_eq!(result, RouteResult::Fallback(RouteReason::Abstained));
                routed_main_calls += 1;
                continue;
            };
            assert_eq!(answer.choice.as_deref(), Some("routine"));
        }
        assert_eq!(routed_main_calls, 1);
        assert_eq!(main_calls - routed_main_calls, 2);
        assert_eq!(probe.calls(), 3);
        assert!(routed.usage().total_tokens() > 0);
        assert_eq!(routed.usage().calls, 3);
        assert_eq!(routed.usage_for(DecisionRole::Coder).calls, 3);
    }
}
