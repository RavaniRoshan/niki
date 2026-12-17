//! Matching the argument of a slash command while it is typed.
//!
//! `/model gr` lists the configured models whose spec matches `gr`, `/theme `
//! lists the palettes, `/takes ` the verbs and `/stop ` the background
//! processes. The list only offers; Enter still sends what was typed unless the
//! person moved the highlight, so a complete argument is never swapped for a
//! neighbour.

use crate::completion::MAX_COMPLETIONS;

/// One value the list offers, with the note drawn under the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// What goes after the command.
    pub value: String,
    /// One line describing the value.
    pub note: String,
}

/// The values the app can offer for each command, gathered when the draft
/// changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArgumentSources {
    /// `/model`: configured `provider:model` specs.
    pub models: Vec<Choice>,
    /// `/theme`: palette names.
    pub themes: Vec<Choice>,
    /// `/stop`: running background process ids.
    pub processes: Vec<Choice>,
}

/// The commands whose argument completes.
pub const COMPLETING: &[&str] = &["/model", "/theme", "/takes", "/stop", "/effort"];

/// The verbs `/takes` accepts after it.
const TAKES_VERBS: &[(&str, &str)] = &[
    ("diff", "Show one take's changes: /takes diff <n>"),
    (
        "keep",
        "Apply one take to the working tree: /takes keep <n>",
    ),
    ("drop", "Remove every take and its worktree"),
    ("2", "Run the prompt that follows as two takes"),
    ("3", "Run the prompt that follows as three takes"),
];

/// The levels `/effort` accepts, plus the word that clears it.
const EFFORT_VALUES: &[(&str, &str)] = &[
    ("low", "A short reasoning pass"),
    ("medium", "A balanced reasoning pass"),
    ("high", "A longer reasoning pass"),
    ("default", "Use the provider's own default"),
];

/// The argument list for one draft, with the row under the highlight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentCompletion {
    command: &'static str,
    choices: Vec<Choice>,
    positions: Vec<Vec<usize>>,
    selected: usize,
    moved: bool,
}

impl ArgumentCompletion {
    /// The list for `draft`, when it is one of [`COMPLETING`] followed by a
    /// space and at most one partial word.
    ///
    /// An empty word lists the first values in source order; a partial word is
    /// ranked by [`niki_fuzzy`]. A word that already equals a value still
    /// lists it, so the person sees it is valid.
    #[must_use]
    pub fn of(draft: &str, sources: &ArgumentSources) -> Option<Self> {
        let (name, rest) = draft.split_once(' ')?;
        let command = COMPLETING.iter().find(|command| **command == name)?;
        let word = rest.trim_start();
        if word.chars().any(char::is_whitespace) {
            return None;
        }
        let pool: Vec<Choice> = match *command {
            "/model" => sources.models.clone(),
            "/theme" => sources.themes.clone(),
            "/stop" => sources.processes.clone(),
            "/takes" => TAKES_VERBS
                .iter()
                .map(|(value, note)| Choice {
                    value: (*value).to_owned(),
                    note: (*note).to_owned(),
                })
                .collect(),
            "/effort" => EFFORT_VALUES
                .iter()
                .map(|(value, note)| Choice {
                    value: (*value).to_owned(),
                    note: (*note).to_owned(),
                })
                .collect(),
            _ => Vec::new(),
        };
        let (choices, positions) = rank(word, pool);
        if choices.is_empty() {
            return None;
        }
        Some(Self {
            command,
            choices,
            positions,
            selected: 0,
            moved: false,
        })
    }

    /// The command whose argument this list completes.
    #[must_use]
    pub fn command(&self) -> &'static str {
        self.command
    }

    /// The values the list draws.
    #[must_use]
    pub fn choices(&self) -> &[Choice] {
        &self.choices
    }

    /// Character offsets the word matched in the value at `index`.
    #[must_use]
    pub fn positions(&self, index: usize) -> &[usize] {
        self.positions.get(index).map_or(&[], Vec::as_slice)
    }

    /// The index of the highlighted value.
    #[must_use]
    pub fn selected_index(&self) -> usize {
        self.selected
    }

    /// The highlighted value.
    #[must_use]
    pub fn selected(&self) -> &Choice {
        let last = self.choices.len().saturating_sub(1);
        &self.choices[self.selected.min(last)]
    }

    /// Whether the person moved the highlight with Up or Down.
    #[must_use]
    pub fn moved(&self) -> bool {
        self.moved
    }

    /// Move the highlight up one row, stopping at the first.
    pub fn up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
        self.moved = true;
    }

    /// Move the highlight down one row, stopping at the last.
    pub fn down(&mut self) {
        let last = self.choices.len().saturating_sub(1);
        self.selected = (self.selected + 1).min(last);
        self.moved = true;
    }

    /// Put the highlight back on `value` when it is still listed.
    pub fn reselect(&mut self, value: &str) {
        if let Some(index) = self.choices.iter().position(|choice| choice.value == value) {
            self.selected = index;
        }
    }

    /// The draft the highlighted value makes: the command, a space, the value.
    #[must_use]
    pub fn completed(&self) -> String {
        format!("{} {}", self.command, self.selected().value)
    }
}

fn rank(word: &str, pool: Vec<Choice>) -> (Vec<Choice>, Vec<Vec<usize>>) {
    if word.is_empty() {
        let choices: Vec<Choice> = pool.into_iter().take(MAX_COMPLETIONS).collect();
        let positions = vec![Vec::new(); choices.len()];
        return (choices, positions);
    }
    let mut ranked: Vec<(u32, usize, Choice, Vec<usize>)> = pool
        .into_iter()
        .enumerate()
        .filter_map(|(index, choice)| {
            niki_fuzzy::best(word, &choice.value)
                .map(|found| (found.score, index, choice, found.positions))
        })
        .collect();
    ranked.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    ranked
        .into_iter()
        .take(MAX_COMPLETIONS)
        .map(|(_, _, choice, positions)| (choice, positions))
        .unzip()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(value: &str) -> Choice {
        Choice {
            value: value.to_owned(),
            note: String::new(),
        }
    }

    fn sources() -> ArgumentSources {
        ArgumentSources {
            models: vec![
                choice("groq:openai/gpt-oss-120b"),
                choice("ollama:qwen3:8b"),
                choice("anthropic:claude-sonnet-4-5"),
            ],
            themes: vec![choice("niki"), choice("high-contrast"), choice("mono")],
            processes: vec![choice("1"), choice("2")],
        }
    }

    fn values(draft: &str) -> Vec<String> {
        ArgumentCompletion::of(draft, &sources())
            .map(|list| list.choices().iter().map(|c| c.value.clone()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn a_space_after_a_completing_command_lists_its_values() {
        assert_eq!(values("/theme ").len(), 3);
        assert_eq!(values("/stop "), vec!["1", "2"]);
        assert!(values("/takes ").contains(&"keep".to_owned()));
        assert_eq!(values("/effort "), vec!["low", "medium", "high", "default"]);
    }

    #[test]
    fn an_effort_word_narrows_to_the_matching_level() {
        assert_eq!(values("/effort hi"), vec!["high"]);
        assert_eq!(values("/effort d"), vec!["default"]);
    }

    #[test]
    fn a_partial_word_narrows_the_list() {
        assert_eq!(values("/model oll"), vec!["ollama:qwen3:8b"]);
        assert_eq!(values("/theme mon"), vec!["mono"]);
    }

    #[test]
    fn other_commands_and_second_words_list_nothing() {
        assert!(values("/clear ").is_empty());
        assert!(values("/model").is_empty(), "no space, no argument yet");
        assert!(values("/takes keep 2").is_empty());
        assert!(values("/model zzzz").is_empty());
    }

    #[test]
    fn the_highlight_records_that_it_moved() {
        let mut list = ArgumentCompletion::of("/theme ", &sources()).expect("a list");
        assert!(!list.moved());
        list.down();
        assert!(list.moved());
        assert_eq!(list.completed(), "/theme high-contrast");
    }
}
