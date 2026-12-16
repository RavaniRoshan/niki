//! The decision policy: the four classes of choice and what silence means.
//!
//! The plan's §1 table, as data. A [`Decision`] is one question the work
//! raised, with the authorized default that applies when nobody answers;
//! [`apply_default`] picks the action the host may take on silence, and the
//! source it must be recorded under. Two rules are enforced by shape:
//! authority-requiring choices have no default that may execute, and a
//! default never carries user intent — the source names where the choice
//! came from.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The plan's decision classes, from routine to authority-requiring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionClass {
    /// File layout, naming, imports, formatters, ordinary test selection.
    /// Resolves from conventions; the person sees an optional activity row.
    Routine,
    /// Reversible choices with a product flavor: default pagination, cache
    /// policy, retry behavior. A tested default applies and the assumption
    /// is labeled.
    Meaningful,
    /// Framework selection, client behavior, data retention, tenancy,
    /// breaking contracts. One prominent recommendation before the first
    /// affected commitment, then a reversible in-scope option on silence.
    Architecture,
    /// New paid services, publishing, irreversible data changes, private
    /// code to unapproved services. No default executes; the restricted
    /// action holds and other work continues.
    Authority,
}

impl DecisionClass {
    /// The word the event log and the activity row use.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Routine => "routine",
            Self::Meaningful => "meaningful",
            Self::Architecture => "architecture",
            Self::Authority => "authority",
        }
    }

    /// Whether silence may execute this class's default.
    #[must_use]
    pub fn silence_executes(self) -> bool {
        !matches!(self, Self::Authority)
    }
}

/// Where a taken choice came from. The plan's timing rule: never claim the
/// person saw or agreed without evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionSource {
    /// The user said so, in the composer or the goal text.
    User,
    /// A repository convention settled it; the evidence is in the repo.
    RepositoryContract,
    /// No answer arrived; the authorized default applied.
    AutoDefault,
}

impl DecisionSource {
    /// The word the record carries.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::RepositoryContract => "repository_contract",
            Self::AutoDefault => "auto_default",
        }
    }
}

/// One decision the work raised, with its authorized default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// Stable id within the goal (`d1`, `d2`, …).
    pub id: String,
    /// The question, in the user's words.
    pub question: String,
    /// Which class it belongs to.
    pub class: DecisionClass,
    /// The reversible path that applies when nobody answers. `None` only
    /// when the choice requires authority and nothing in-scope exists.
    pub default: Option<String>,
    /// The recommendation to publish before the first affected commitment.
    pub recommendation: String,
    /// Whether a decision has been answered by the person.
    pub answered: bool,
}

impl Decision {
    /// A new, unanswered decision with its default.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        question: impl Into<String>,
        class: DecisionClass,
        default: Option<impl Into<String>>,
        recommendation: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            question: question.into(),
            class,
            default: default.map(Into::into),
            recommendation: recommendation.into(),
            answered: false,
        }
    }

    /// What may run on silence: the default with its source, or `None`.
    ///
    /// An answered decision has no default to apply — the person's answer
    /// governs. An authority decision never executes on silence, whatever
    /// its default text says.
    #[must_use]
    pub fn on_silence(&self) -> Option<(&str, DecisionSource)> {
        if self.answered {
            return None;
        }
        if !self.class.silence_executes() {
            return None;
        }
        self.default
            .as_deref()
            .map(|default| (default, DecisionSource::AutoDefault))
    }
}

/// The notice the host publishes before the first affected commitment.
///
/// The plan's architecture-notice shape: what is chosen, why, the
/// alternatives, and the words for acting on silence. Delivery to the
/// interface is the host's job; this records the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionNotice {
    /// The decision this notice publishes.
    pub decision_id: String,
    /// The headline: the choice in one line.
    pub title: String,
    /// The tradeoff and the evidence behind the recommendation.
    pub rationale: String,
    /// The authorized default, in one line.
    pub default_line: String,
    /// The change window: what a later answer may still alter.
    pub change_window: String,
}

impl DecisionNotice {
    /// Build the notice from a decision.
    #[must_use]
    pub fn of(decision: &Decision) -> Self {
        Self {
            decision_id: decision.id.clone(),
            title: decision.recommendation.clone(),
            rationale: decision.question.clone(),
            default_line: decision
                .default
                .clone()
                .unwrap_or_else(|| "hold the restricted action; continue other work".to_owned()),
            change_window: "you can change direction before the affected work is committed"
                .to_owned(),
        }
    }
}

impl fmt::Display for DecisionNotice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "**{}**\n{}\nApplied automatically on silence: {}\n{}",
            self.title, self.rationale, self.default_line, self.change_window
        )
    }
}

/// The decision log: the decisions a goal has raised, deduplicated.
///
/// Deduplication is by stable id: two peers raising the same question merge
/// into one decision (plan §4). A settled decision reopens only when the
/// person asks or new evidence changes its tradeoff.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionLog {
    decisions: Vec<Decision>,
}

impl DecisionLog {
    /// An empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a decision, or update the existing one with the same id.
    ///
    /// An answered decision never loses its answer: a later proposal with
    /// the same id from a peer cannot erase the person's choice.
    pub fn record(&mut self, decision: Decision) {
        if let Some(existing) = self
            .decisions
            .iter_mut()
            .find(|existing| existing.id == decision.id)
        {
            if !existing.answered {
                *existing = decision;
            }
            return;
        }
        self.decisions.push(decision);
    }

    /// The decision with this id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Decision> {
        self.decisions.iter().find(|decision| decision.id == id)
    }

    /// Mark the decision with this id as answered by the person.
    pub fn answer(&mut self, id: &str) {
        if let Some(decision) = self.decisions.iter_mut().find(|d| d.id == id) {
            decision.answered = true;
        }
    }

    /// Every decision, in the order it was raised.
    #[must_use]
    pub fn all(&self) -> &[Decision] {
        &self.decisions
    }

    /// The unanswered decisions whose class may still execute on silence.
    #[must_use]
    pub fn pending(&self) -> Vec<&Decision> {
        self.decisions
            .iter()
            .filter(|decision| {
                decision.on_silence().is_some() || decision.class == DecisionClass::Authority
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_and_meaningful_execute_on_silence() {
        let meaningful = Decision::new(
            "d1",
            "default pagination size?",
            DecisionClass::Meaningful,
            Some("25 per page"),
            "25 per page, like the other lists",
        );
        let (default, source) = meaningful.on_silence().expect("default applies");
        assert_eq!(default, "25 per page");
        assert_eq!(source, DecisionSource::AutoDefault);
    }

    #[test]
    fn authority_never_executes_on_silence() {
        let authority = Decision::new(
            "d2",
            "publish the package?",
            DecisionClass::Authority,
            Some("publish to crates.io"),
            "hold until you answer",
        );
        assert!(authority.on_silence().is_none());
        assert!(!authority.class.silence_executes());
    }

    #[test]
    fn an_answered_decision_has_no_default() {
        let mut decision = Decision::new(
            "d3",
            "cache policy?",
            DecisionClass::Meaningful,
            Some("lru"),
            "lru",
        );
        decision.answered = true;
        assert!(decision.on_silence().is_none());
    }

    #[test]
    fn log_deduplicates_by_id_and_keeps_answers() {
        let mut log = DecisionLog::new();
        log.record(Decision::new(
            "d1",
            "framework?",
            DecisionClass::Architecture,
            Some("keep rust"),
            "keep the rust terminal stack",
        ));
        log.record(Decision::new(
            "d1",
            "framework?",
            DecisionClass::Architecture,
            Some("keep rust"),
            "keep the rust terminal stack",
        ));
        assert_eq!(log.all().len(), 1);
        log.answer("d1");
        // A later, unanswered record cannot erase the answer.
        log.record(Decision::new(
            "d1",
            "framework?",
            DecisionClass::Architecture,
            Some("rewrite in zig"),
            "rewrite",
        ));
        let decision = log.get("d1").expect("kept");
        assert!(decision.answered);
    }

    #[test]
    fn notice_renders_the_four_lines() {
        let decision = Decision::new(
            "d1",
            "the layout solver already supports resizing; a renderer replacement
             would risk keyboard behavior and windows support",
            DecisionClass::Architecture,
            Some("keep the current renderer"),
            "keep the existing rust terminal stack",
        );
        let notice = DecisionNotice::of(&decision);
        let text = notice.to_string();
        assert!(text.contains("keep the existing rust terminal stack"));
        assert!(text.contains("Applied automatically on silence"));
    }

    #[test]
    fn pending_lists_unanswered_decisions() {
        let mut log = DecisionLog::new();
        log.record(Decision::new(
            "d1",
            "cache?",
            DecisionClass::Meaningful,
            Some("lru"),
            "lru",
        ));
        log.record(Decision::new(
            "d2",
            "publish?",
            DecisionClass::Authority,
            None::<String>,
            "hold",
        ));
        log.answer("d1");
        let pending = log.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "d2");
    }

    #[test]
    fn sources_label_correctly() {
        assert_eq!(DecisionSource::User.label(), "user");
        assert_eq!(
            DecisionSource::RepositoryContract.label(),
            "repository_contract"
        );
        assert_eq!(DecisionSource::AutoDefault.label(), "auto_default");
    }
}
