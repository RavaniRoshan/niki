use crossterm::event::{KeyCode, KeyEvent};
use niki_tui::{Action, BINDINGS, Binding, chord_label};

use crate::Outcome;

/// What each app action does, in words for the person at the terminal.
#[must_use]
pub fn describe(action: Action) -> &'static str {
    match action {
        Action::QuitOrInterrupt => "Stop the running turn; leaves when nothing is running",
        Action::Quit => "Leave the app",
        Action::Interrupt => {
            "Close the command list, then clear the draft, then stop the running turn"
        }
        Action::CommandPalette => "Open the command palette",
        Action::Help => "This list",
        Action::ToggleAutoApprove => "Cycle manual, auto and yolo",
        Action::ToggleToolOutput => "Show or hide tool output",
        // The shipped app binds `Ctrl+T` to the transcript overlay; this action
        // is the only registry entry for that chord.
        Action::ToggleSubagents => "Open the whole conversation in a scrollable overlay",
        Action::OpenNotifications => "Show notifications (not in this build)",
        Action::OpenEditor => "Edit the prompt in your editor ($VISUAL, then $EDITOR)",
        Action::ScrollUp => "Move the cursor up a line in the composer",
        Action::ScrollDown => "Move the cursor down a line in the composer",
        Action::PageUp => "Move the transcript back one page",
        Action::PageDown => "Move the transcript forward one page",
        Action::ScrollHome => "Move the cursor to the start of its line",
        Action::ScrollEnd => "Move the cursor to the end of its line",
        Action::ApprovalYes => "Allow the command that is waiting",
        Action::ApprovalNo => "Refuse the command that is waiting",
        Action::Cancel => "Stop the running turn",
        Action::NewSession => "Start a new session",
        Action::SessionBrowser => "Open the session browser",
        Action::Transcript => "Open the whole conversation",
        Action::CopyAnswer => "Copy the newest answer",
        Action::AttachImage => "Attach the image on the clipboard",
        Action::Workspace => "Open or close the workspace layout",
        Action::ToggleRail => "Show or fold the sessions rail",
        Action::ToggleRailFiles => "Switch the rail between sessions and files",
        Action::RailFilter => "Filter the rail by typing",
        Action::ToggleDock => "Show or fold the activity dock",
        Action::DockNext => "Select the next activity-dock tab",
        Action::DockPrevious => "Select the previous activity-dock tab",
        Action::Resize => "Resize a pane boundary with the keyboard",
        Action::InspectorNext => "Show the next inspector tab",
        Action::InspectorPrevious => "Show the previous inspector tab",
        Action::CloseInspectorTab => "Close the showing inspector document",
        Action::ReopenInspectorTab => "Reopen the last closed inspector document",
        Action::RefreshFile => "Reload the showing document from disk",
        Action::FileSearch => "Search inside the showing document",
        Action::Review => "Show the review summary: changes, checks and the pinned hunk",
        Action::FocusNext => "Move focus to the next workspace pane",
        Action::Inspect => "Open the inspector on the selected row",
        Action::Pin => "Pin the inspected row while output arrives",
        Action::AttachEvidence => "Put the inspected hunk or row in the draft",
        Action::Changes => "Show the change view: files, hunks and who wrote them",
        Action::Scope => "Switch the change view between this turn and the working tree",
        Action::Maximize => "Let the inspector fill the body, or give it back",
        Action::Checks => "Show what each shell call did, and whether it is stale",
        Action::Processes => "Show the background processes a turn started",
        Action::StopProcess => "Stop the process selected in the processes pane",
        Action::Back => "Close the inspector, then return to the conversation",
        Action::SwitchTarget => "Switch the composer between @coder and @planner",
    }
}

/// The keymap, and the lines it is drawn as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpOverlay {
    offset: usize,
    rows: Vec<(String, &'static str)>,
}

impl Default for HelpOverlay {
    fn default() -> Self {
        Self {
            offset: 0,
            rows: Self::entries(),
        }
    }
}

impl HelpOverlay {
    /// A fresh overlay, scrolled to the top.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An overlay listing the chords in force.
    ///
    /// An action reached by more than one chord is one row, its chords joined
    /// with `, ` in keymap order (`f5, alt+w`), so an alternative never pushes
    /// the rest of the list off the screen.
    #[must_use]
    pub fn with_bindings(bindings: &[Binding]) -> Self {
        let mut rows: Vec<(String, &'static str)> = Vec::new();
        let mut actions: Vec<Action> = Vec::new();
        for binding in bindings {
            let label = chord_label(binding);
            match actions.iter().position(|action| *action == binding.action) {
                Some(index) => {
                    rows[index].0.push_str(", ");
                    rows[index].0.push_str(&label);
                }
                None => {
                    actions.push(binding.action);
                    rows.push((label, describe(binding.action)));
                }
            }
        }
        Self { offset: 0, rows }
    }

    /// The chords and descriptions in force, in keymap order.
    #[must_use]
    pub fn rows(&self) -> &[(String, &'static str)] {
        &self.rows
    }

    /// Every binding as `chord` and description, in keymap order.
    #[must_use]
    pub fn entries() -> Vec<(String, &'static str)> {
        BINDINGS
            .iter()
            .map(|binding| (chord_label(binding), describe(binding.action)))
            .collect()
    }

    /// Every slash command as `name` and a one-line summary.
    #[must_use]
    pub fn command_entries() -> Vec<(&'static str, &'static str)> {
        niki_commands::COMMANDS
            .iter()
            .map(|command| (command.name, command.summary))
            .collect()
    }

    /// Keys the composer acts on outside the shared binding registry.
    ///
    /// [`Self::entries`] is drawn from [`BINDINGS`] alone, so the completion,
    /// history and copy keys would otherwise be invisible here. The chords are
    /// spelled the way [`chord_label`] spells the registry's.
    #[must_use]
    pub fn composer_entries() -> &'static [(&'static str, &'static str)] {
        const ENTRIES: &[(&str, &str)] = &[
            ("/", "Start a slash command"),
            ("tab", "Complete the highlighted slash command"),
            (
                "up, down",
                "Move the command list, or recall an earlier prompt in an empty composer",
            ),
            (
                "enter",
                "Send the prompt; while a turn runs, queue it for when the turn ends",
            ),
            (
                "alt+enter, ctrl+enter",
                "Add a line; while a turn runs, steer the turn with the text",
            ),
            (
                "escape escape",
                "Clear the draft; on an empty composer, restore the last prompt",
            ),
            ("pgup, pgdn", "Scroll the transcript a page"),
            ("ctrl+y", "Copy the newest answer to the terminal clipboard"),
            (
                "ctrl+z, ctrl+shift+z",
                "Undo a run of edits, or bring it back; alt+z redoes where the terminal drops the shift bit",
            ),
        ];
        ENTRIES
    }

    /// How many lines the overlay is scrolled down.
    #[must_use]
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Scroll, or close.
    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') => Outcome::Close,
            KeyCode::Up => {
                self.offset = self.offset.saturating_sub(1);
                Outcome::Stay
            }
            KeyCode::Down => {
                self.offset = self.offset.saturating_add(1);
                Outcome::Stay
            }
            KeyCode::PageUp => {
                self.offset = self.offset.saturating_sub(10);
                Outcome::Stay
            }
            KeyCode::PageDown => {
                self.offset = self.offset.saturating_add(10);
                Outcome::Stay
            }
            _ => Outcome::Stay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use niki_tui::Keymap;
    use std::collections::BTreeMap;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn every_help_row_resolves_to_the_action_it_describes() {
        let map = Keymap::with_overrides(&BTreeMap::from([(
            "ctrl+q".to_owned(),
            "sessions".to_owned(),
        )]))
        .expect("override");
        let overlay = HelpOverlay::with_bindings(map.bindings());
        assert!(
            overlay
                .rows()
                .iter()
                .any(|(chord, text)| chord == "ctrl+r, ctrl+q" && text.contains("session")),
            "{:?}",
            overlay.rows()
        );
        for (chords, text) in overlay.rows() {
            let mut actions = Vec::new();
            for chord in chords.split(", ") {
                let (code, modifiers) = niki_tui::parse_chord(chord).expect(chord);
                let action = map.action_for(KeyEvent::new(code, modifiers));
                assert!(action.is_some(), "{chord} resolves for {text}");
                actions.push(action);
            }
            actions.dedup();
            assert_eq!(actions.len(), 1, "one row is one action: {chords}");
        }
        let workspace = overlay
            .rows()
            .iter()
            .find(|(_, text)| *text == describe(Action::Workspace))
            .expect("workspace row");
        assert_eq!(workspace.0, "f5, alt+w", "an alternative shares its row");
    }

    #[test]
    fn every_binding_is_listed_once_in_keymap_order() {
        let entries = HelpOverlay::entries();
        assert_eq!(entries.len(), BINDINGS.len());
        assert_eq!(entries[0].0, "ctrl+c");
        assert_eq!(entries[0].1, describe(Action::QuitOrInterrupt));
        for (chord, description) in &entries {
            assert!(!chord.is_empty(), "a binding with no chord");
            assert!(!description.is_empty(), "{chord} has no description");
            assert!(!description.contains("  "), "{chord}: {description}");
        }
    }

    #[test]
    fn composer_keys_are_listed_and_do_not_duplicate_the_registry() {
        let entries = HelpOverlay::composer_entries();
        assert!(!entries.is_empty());
        let registry: Vec<String> = HelpOverlay::entries()
            .into_iter()
            .map(|(chord, _)| chord)
            .collect();
        for (chord, description) in entries {
            assert!(!chord.is_empty());
            assert!(!description.is_empty(), "{chord} has no description");
            assert!(!description.contains("  "), "{chord}: {description}");
            assert!(
                !registry.contains(&(*chord).to_owned()),
                "{chord} is already drawn from the registry"
            );
        }
        assert!(entries.iter().any(|(chord, _)| *chord == "ctrl+y"));
        assert!(entries.iter().any(|(chord, _)| *chord == "tab"));
        for chord in ["enter", "alt+enter, ctrl+enter", "escape escape"] {
            assert!(
                entries.iter().any(|(entry, _)| *entry == chord),
                "{chord} is not listed"
            );
        }
    }

    #[test]
    fn only_the_keys_that_are_missing_say_so() {
        assert!(!describe(Action::OpenEditor).contains("not in this build"));
        assert_eq!(
            describe(Action::ToggleSubagents),
            "Open the whole conversation in a scrollable overlay"
        );
        assert!(
            describe(Action::OpenNotifications).contains("not in this build"),
            "notifications still have no implementation and must say so"
        );
        assert!(!describe(Action::ToggleToolOutput).contains("not in this build"));
    }

    #[test]
    fn every_action_has_a_description_that_is_not_the_next_one() {
        let actions = [
            Action::QuitOrInterrupt,
            Action::Quit,
            Action::Interrupt,
            Action::CommandPalette,
            Action::Help,
            Action::ToggleAutoApprove,
            Action::ToggleToolOutput,
            Action::ToggleSubagents,
            Action::OpenNotifications,
            Action::OpenEditor,
            Action::ScrollUp,
            Action::ScrollDown,
            Action::PageUp,
            Action::PageDown,
            Action::ScrollHome,
            Action::ScrollEnd,
            Action::ApprovalYes,
            Action::ApprovalNo,
        ];
        for (index, action) in actions.iter().enumerate() {
            let text = describe(*action);
            assert!(!text.is_empty());
            for other in actions.iter().skip(index + 1) {
                assert_ne!(
                    text,
                    describe(*other),
                    "{action:?} and {other:?} share text"
                );
            }
        }
    }

    #[test]
    fn the_help_lists_every_command_and_what_compaction_does() {
        let entries = HelpOverlay::command_entries();
        assert_eq!(entries.len(), niki_commands::COMMANDS.len());
        let compact = entries
            .iter()
            .find(|(name, _)| *name == "/compact")
            .map(|(_, summary)| *summary)
            .expect("/compact is listed");
        assert!(compact.contains("conversation"), "{compact}");
        assert!(compact.contains("context window"), "{compact}");
        assert!(
            entries
                .iter()
                .any(|(name, summary)| *name == "/context" && summary.contains("token")),
            "{entries:?}"
        );
    }

    #[test]
    fn escape_closes_and_arrows_scroll() {
        let mut help = HelpOverlay::new();
        assert_eq!(help.handle_key(key(KeyCode::Down)), Outcome::Stay);
        assert_eq!(help.offset(), 1);
        assert_eq!(help.handle_key(key(KeyCode::PageDown)), Outcome::Stay);
        assert_eq!(help.offset(), 11);
        assert_eq!(help.handle_key(key(KeyCode::PageUp)), Outcome::Stay);
        assert_eq!(help.offset(), 1);
        assert_eq!(help.handle_key(key(KeyCode::Up)), Outcome::Stay);
        assert_eq!(help.offset(), 0);
        assert_eq!(help.handle_key(key(KeyCode::Up)), Outcome::Stay);
        assert_eq!(help.offset(), 0, "scrolling stops at the top");
        assert_eq!(help.handle_key(key(KeyCode::Esc)), Outcome::Close);
    }
}
