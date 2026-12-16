//! Keymap, reader mode, and view state for the Niki terminal UI.
//!
//! The binding table in `docs/niki/KEYMAP.md` is the reference. This crate holds
//! the app-level bindings so a user's muscle memory stays valid across
//! releases, and it holds the state the renderer needs without depending on a
//! terminal.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use niki_render::{Glyphs, TranscriptModel};

/// App-level actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    QuitOrInterrupt,
    Quit,
    Interrupt,
    CommandPalette,
    Help,
    ToggleAutoApprove,
    ToggleToolOutput,
    ToggleSubagents,
    OpenNotifications,
    OpenEditor,
    ScrollUp,
    ScrollDown,
    PageUp,
    PageDown,
    ScrollHome,
    ScrollEnd,
    ApprovalYes,
    ApprovalNo,
    /// Stop the running turn (`ctrl+c`).
    Cancel,
    /// Start a new session (`ctrl+n`).
    NewSession,
    /// Open the session browser (`ctrl+r`).
    SessionBrowser,
    /// Open the whole conversation (`ctrl+t`).
    Transcript,
    /// Copy the newest answer (`ctrl+y`).
    CopyAnswer,
    /// Attach an image from the clipboard (`ctrl+v`).
    AttachImage,
    /// Open or close the workspace layout (`f5`).
    Workspace,
    /// Show or fold the sessions rail.
    ToggleRail,
    /// Switch the rail between sessions and indexed files.
    ToggleRailFiles,
    /// Filter the rail by typing.
    RailFilter,
    /// Show or fold the bottom activity dock.
    ToggleDock,
    /// Select the next activity-dock tab.
    DockNext,
    /// Select the previous activity-dock tab.
    DockPrevious,
    /// Resize a pane boundary with the keyboard (`f2` / `alt+r`).
    Resize,
    /// Show the next inspector tab.
    InspectorNext,
    /// Show the previous inspector tab.
    InspectorPrevious,
    /// Close the showing inspector document tab.
    CloseInspectorTab,
    /// Reopen the most recently closed inspector document.
    ReopenInspectorTab,
    /// Reload the showing document from disk.
    RefreshFile,
    /// Search inside the showing document.
    FileSearch,
    /// Show the review summary tab.
    Review,
    /// Move focus to the next workspace pane (`f6`).
    FocusNext,
    /// Open the inspector on the selected transcript row (`f7`).
    Inspect,
    /// Pin the inspected row so new output cannot move it (`f8`).
    Pin,
    /// Attach the inspected row to the draft (`f9`).
    AttachEvidence,
    /// Show the change view in the inspector (`f4`).
    Changes,
    /// Switch the change view between this turn and the working tree (`f3`).
    Scope,
    /// Let the inspector take the whole body, or give it back (`f10`).
    Maximize,
    /// Show what each shell call did (`f11`).
    Checks,
    /// Show the background processes a turn started (`f12`).
    Processes,
    /// Stop the process selected in the processes pane (`ctrl+x`).
    StopProcess,
    /// Close the inspector, then the workspace layer, before the composer's
    /// own Escape behaviour (`escape`).
    Back,
    /// Switch the composer between the coder and planner recipients
    /// (`alt+x`), keeping each target's draft and cursor.
    SwitchTarget,
}

impl Action {
    /// The name a `[keys]` entry uses, or the empty string for an action the
    /// live app does not route through the keymap.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Quit => "quit",
            Self::NewSession => "new",
            Self::SessionBrowser => "sessions",
            Self::Transcript => "transcript",
            Self::CopyAnswer => "copy",
            Self::ToggleToolOutput => "tools",
            Self::OpenEditor => "editor",
            Self::Help => "help",
            Self::ToggleAutoApprove => "mode",
            Self::AttachImage => "image",
            Self::Workspace => "workspace",
            Self::ToggleRail => "rail",
            Self::ToggleRailFiles => "rail-files",
            Self::RailFilter => "rail-filter",
            Self::ToggleDock => "dock",
            Self::DockNext => "dock-next",
            Self::DockPrevious => "dock-previous",
            Self::Resize => "resize",
            Self::InspectorNext => "tab-next",
            Self::InspectorPrevious => "tab-previous",
            Self::CloseInspectorTab => "tab-close",
            Self::ReopenInspectorTab => "tab-reopen",
            Self::RefreshFile => "refresh-file",
            Self::FileSearch => "file-search",
            Self::Review => "review",
            Self::FocusNext => "focus",
            Self::Inspect => "inspect",
            Self::Pin => "pin",
            Self::AttachEvidence => "attach",
            Self::Changes => "changes",
            Self::Scope => "scope",
            Self::Maximize => "maximize",
            Self::Checks => "checks",
            Self::Processes => "processes",
            Self::StopProcess => "stop-process",
            Self::Back => "back",
            Self::SwitchTarget => "target",
            _ => "",
        }
    }

    /// The action a `[keys]` name refers to, when the live app handles it.
    #[expect(
        clippy::should_implement_trait,
        reason = "the keymap API names it from_str, and callers should not have to import a trait"
    )]
    #[must_use]
    pub fn from_str(name: &str) -> Option<Self> {
        Some(match name {
            "cancel" => Self::Cancel,
            "quit" => Self::Quit,
            "new" => Self::NewSession,
            "sessions" => Self::SessionBrowser,
            "transcript" => Self::Transcript,
            "copy" => Self::CopyAnswer,
            "tools" => Self::ToggleToolOutput,
            "editor" => Self::OpenEditor,
            "help" => Self::Help,
            "mode" => Self::ToggleAutoApprove,
            "image" => Self::AttachImage,
            "workspace" => Self::Workspace,
            "rail" => Self::ToggleRail,
            "rail-files" => Self::ToggleRailFiles,
            "rail-filter" => Self::RailFilter,
            "dock" => Self::ToggleDock,
            "dock-next" => Self::DockNext,
            "dock-previous" => Self::DockPrevious,
            "resize" => Self::Resize,
            "tab-next" => Self::InspectorNext,
            "tab-previous" => Self::InspectorPrevious,
            "tab-close" => Self::CloseInspectorTab,
            "tab-reopen" => Self::ReopenInspectorTab,
            "refresh-file" => Self::RefreshFile,
            "file-search" => Self::FileSearch,
            "review" => Self::Review,
            "focus" => Self::FocusNext,
            "inspect" => Self::Inspect,
            "pin" => Self::Pin,
            "attach" => Self::AttachEvidence,
            "changes" => Self::Changes,
            "scope" => Self::Scope,
            "maximize" => Self::Maximize,
            "checks" => Self::Checks,
            "processes" => Self::Processes,
            "stop-process" => Self::StopProcess,
            "back" => Self::Back,
            "target" => Self::SwitchTarget,
            _ => return None,
        })
    }
}

/// One key chord and the action it dispatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub key: KeyCode,
    pub modifiers: KeyModifiers,
    pub action: Action,
}

const fn chord(key: KeyCode, modifiers: KeyModifiers, action: Action) -> Binding {
    Binding {
        key,
        modifiers,
        action,
    }
}

/// The app-level keymap.
///
/// Built once at first use: `KeyModifiers` combines with a non-const `BitOr`,
/// so the table cannot be a `const` item.
pub static BINDINGS: LazyLock<Vec<Binding>> = LazyLock::new(|| {
    vec![
        chord(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            Action::QuitOrInterrupt,
        ),
        chord(KeyCode::Char('d'), KeyModifiers::CONTROL, Action::Quit),
        chord(KeyCode::Esc, KeyModifiers::NONE, Action::Interrupt),
        chord(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            Action::CommandPalette,
        ),
        chord(KeyCode::Char('?'), KeyModifiers::NONE, Action::Help),
        chord(
            KeyCode::BackTab,
            KeyModifiers::NONE,
            Action::ToggleAutoApprove,
        ),
        chord(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
            Action::ToggleToolOutput,
        ),
        chord(
            KeyCode::Char('t'),
            KeyModifiers::CONTROL,
            Action::ToggleSubagents,
        ),
        chord(
            KeyCode::Char('n'),
            KeyModifiers::CONTROL,
            Action::OpenNotifications,
        ),
        chord(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
            Action::OpenEditor,
        ),
        chord(KeyCode::Up, KeyModifiers::NONE, Action::ScrollUp),
        chord(KeyCode::Down, KeyModifiers::NONE, Action::ScrollDown),
        chord(KeyCode::PageUp, KeyModifiers::NONE, Action::PageUp),
        chord(KeyCode::PageDown, KeyModifiers::NONE, Action::PageDown),
        chord(KeyCode::Home, KeyModifiers::NONE, Action::ScrollHome),
        chord(KeyCode::End, KeyModifiers::NONE, Action::ScrollEnd),
        chord(KeyCode::Char('y'), KeyModifiers::NONE, Action::ApprovalYes),
        chord(KeyCode::Char('n'), KeyModifiers::NONE, Action::ApprovalNo),
    ]
});

/// Resolve a key event to its app action.
#[must_use]
pub fn action_for(event: KeyEvent) -> Option<Action> {
    BINDINGS
        .iter()
        .find(|binding| {
            binding.key == event.code
                && event.modifiers.contains(binding.modifiers)
                && binding.modifiers.contains(event.modifiers)
        })
        .map(|binding| binding.action)
}

/// The chords the live app dispatches, in the order help lists them.
const LIVE_KEYS: &[(&str, Action)] = &[
    ("ctrl+c", Action::Cancel),
    ("ctrl+d", Action::Quit),
    ("ctrl+n", Action::NewSession),
    ("ctrl+r", Action::SessionBrowser),
    ("ctrl+t", Action::Transcript),
    ("ctrl+y", Action::CopyAnswer),
    ("ctrl+e", Action::ToggleToolOutput),
    ("ctrl+g", Action::OpenEditor),
    ("ctrl+v", Action::AttachImage),
    ("ctrl+p", Action::CommandPalette),
    ("f1", Action::Help),
    ("f2", Action::Resize),
    ("shift+tab", Action::ToggleAutoApprove),
    ("escape", Action::Back),
    ("f3", Action::Scope),
    ("f4", Action::Changes),
    ("f5", Action::Workspace),
    ("f6", Action::FocusNext),
    ("f7", Action::Inspect),
    ("f8", Action::Pin),
    ("f9", Action::AttachEvidence),
    ("f10", Action::Maximize),
    ("f11", Action::Checks),
    ("f12", Action::Processes),
    ("ctrl+x", Action::StopProcess),
    // Many laptop keyboards send F3–F12 only with Fn held, and some terminals
    // keep them for themselves, so every review step also has an Alt chord.
    // Alt+B, Alt+F and Alt+D stay free for readline word motion.
    ("alt+s", Action::Scope),
    ("alt+c", Action::Changes),
    ("alt+w", Action::Workspace),
    ("alt+n", Action::FocusNext),
    ("alt+i", Action::Inspect),
    ("alt+p", Action::Pin),
    ("alt+a", Action::AttachEvidence),
    ("alt+m", Action::Maximize),
    ("alt+t", Action::Checks),
    ("alt+j", Action::Processes),
    ("alt+r", Action::Resize),
    ("alt+x", Action::SwitchTarget),
];

/// The live app's key table, replaceable per chord from `[keys]`.
///
/// The free [`BINDINGS`] table stays the replay front end's; this is the table
/// the shipped app runs and the help overlay draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<Binding>,
}

/// A `[keys]` entry that cannot be used, worded for the file's author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapError(String);

impl KeymapError {
    fn new(chord: &str, message: impl AsRef<str>) -> Self {
        Self(format!("keys: {chord}: {}", message.as_ref()))
    }
}

impl std::fmt::Display for KeymapError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for KeymapError {}

impl Keymap {
    /// The shipped default: the chords the live app runs.
    #[must_use]
    pub fn standard() -> Self {
        Self {
            bindings: LIVE_KEYS
                .iter()
                .map(|(label, action)| {
                    let (key, modifiers) = parse_chord(label).expect("a built-in chord parses");
                    Binding {
                        key,
                        modifiers,
                        action: *action,
                    }
                })
                .collect(),
        }
    }

    /// The default table with each `[keys]` pair added.
    ///
    /// An override adds a chord; the action keeps its default chord. A pair
    /// that cannot be used is an error naming the line, never a silent
    /// fallback:
    ///
    /// - an unparsable chord, or `f0`..`f13+`, is `not a chord`;
    /// - `ctrl+c` and `ctrl+d` work inside modals and cannot move, so they are
    ///   `fixed`;
    /// - an action name the app does not route is `` unknown action `name` ``;
    /// - a chord already bound to another action is `already bound to name`.
    ///
    /// # Errors
    ///
    /// Returns [`KeymapError`] for any of the cases above.
    pub fn with_overrides(overrides: &BTreeMap<String, String>) -> Result<Self, KeymapError> {
        let mut map = Self::standard();
        for (chord, name) in overrides {
            let Some((key, modifiers)) = parse_chord(chord) else {
                return Err(KeymapError::new(chord, "not a chord"));
            };
            let fixed = (key == KeyCode::Char('c') || key == KeyCode::Char('d'))
                && modifiers == KeyModifiers::CONTROL;
            if fixed {
                return Err(KeymapError::new(chord, "fixed"));
            }
            let Some(action) = Action::from_str(name) else {
                return Err(KeymapError::new(chord, format!("unknown action `{name}`")));
            };
            let existing = map
                .bindings
                .iter()
                .find(|binding| binding.key == key && binding.modifiers == modifiers)
                .map(|binding| binding.action);
            match existing {
                Some(bound) if bound != action => {
                    return Err(KeymapError::new(
                        chord,
                        format!("already bound to {}", bound.as_str()),
                    ));
                }
                Some(_) => {}
                None => map.bindings.push(Binding {
                    key,
                    modifiers,
                    action,
                }),
            }
        }
        Ok(map)
    }

    /// The table as it stands, in the order help lists it.
    #[must_use]
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// Resolve a key event against this table.
    #[must_use]
    pub fn action_for(&self, event: KeyEvent) -> Option<Action> {
        self.bindings
            .iter()
            .find(|binding| {
                binding.key == event.code
                    && event.modifiers.contains(binding.modifiers)
                    && binding.modifiers.contains(event.modifiers)
            })
            .map(|binding| binding.action)
    }

    /// The chord this table binds to `action`, in the order it was added.
    ///
    /// The footer and the palette read hints from here rather than from a
    /// second list, so a `[keys]` override reaches every surface at once.
    #[must_use]
    pub fn binding_for(&self, action: Action) -> Option<&Binding> {
        self.bindings
            .iter()
            .find(|binding| binding.action == action)
    }
}

/// Parse a binding label such as `ctrl+shift+p` or `escape`.
#[must_use]
pub fn parse_chord(label: &str) -> Option<(KeyCode, KeyModifiers)> {
    let mut modifiers = KeyModifiers::NONE;
    let mut key = None;
    for part in label.split('+') {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" => modifiers |= KeyModifiers::CONTROL,
            "shift" => modifiers |= KeyModifiers::SHIFT,
            "alt" => modifiers |= KeyModifiers::ALT,
            "super" => modifiers |= KeyModifiers::SUPER,
            "escape" | "esc" => key = Some(KeyCode::Esc),
            "enter" => key = Some(KeyCode::Enter),
            "tab" => key = Some(KeyCode::Tab),
            "backtab" => key = Some(KeyCode::BackTab),
            "up" => key = Some(KeyCode::Up),
            "down" => key = Some(KeyCode::Down),
            "left" => key = Some(KeyCode::Left),
            "right" => key = Some(KeyCode::Right),
            "pageup" => key = Some(KeyCode::PageUp),
            "pagedown" => key = Some(KeyCode::PageDown),
            "home" => key = Some(KeyCode::Home),
            "end" => key = Some(KeyCode::End),
            "space" => key = Some(KeyCode::Char(' ')),
            other if other.len() > 1 && other.starts_with('f') => {
                let number: u8 = other[1..].parse().ok()?;
                if !(1..=12).contains(&number) {
                    return None;
                }
                key = Some(KeyCode::F(number));
            }
            other if other.chars().count() == 1 => {
                key = other.chars().next().map(KeyCode::Char);
            }
            _ => return None,
        }
    }
    let key = key?;
    // A terminal reports Shift+Tab as BackTab, so the written form has to mean
    // the same key.
    if key == KeyCode::Tab && modifiers.contains(KeyModifiers::SHIFT) {
        return Some((KeyCode::BackTab, KeyModifiers::NONE));
    }
    Some((key, modifiers))
}

/// The chord a person presses for `binding`, written the way the help overlay
/// and `niki keys` show it.
#[must_use]
pub fn chord_label(binding: &Binding) -> String {
    let mut parts = Vec::new();
    if binding.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("ctrl".to_owned());
    }
    if binding.modifiers.contains(KeyModifiers::SHIFT) {
        parts.push("shift".to_owned());
    }
    if binding.modifiers.contains(KeyModifiers::ALT) {
        parts.push("alt".to_owned());
    }
    parts.push(match binding.key {
        KeyCode::Char(' ') => "space".to_owned(),
        KeyCode::Char(character) => character.to_string(),
        KeyCode::Esc => "escape".to_owned(),
        KeyCode::BackTab => "shift+tab".to_owned(),
        KeyCode::F(number) => format!("f{number}"),
        other => format!("{other:?}").to_ascii_lowercase(),
    });
    parts.join("+")
}

/// Screen-reader mode is opt-in through an env var, plus an explicit flag for
/// tests.
#[must_use]
pub fn screen_reader_enabled(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// Every piece of view state a frame needs.
#[derive(Debug, Clone)]
pub struct AppState {
    pub model: TranscriptModel,
    pub composer: String,
    pub scroll: usize,
    pub auto_approve: bool,
    pub show_tool_output: bool,
    pub subagents_open: bool,
    pub reader: bool,
    pub ascii: bool,
    /// Header corner label: `replay` offline, `live` for an engine session.
    pub label: &'static str,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            model: TranscriptModel::default(),
            composer: String::new(),
            scroll: 0,
            auto_approve: false,
            show_tool_output: false,
            subagents_open: false,
            reader: false,
            ascii: false,
            label: "replay",
        }
    }
}

impl AppState {
    /// Apply an action, returning whether the app should exit.
    pub fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::Quit | Action::QuitOrInterrupt => return true,
            Action::Interrupt | Action::Cancel => {
                self.model.status = Some("cancelled".to_owned());
            }
            Action::NewSession => self.composer = "/new".to_owned(),
            Action::SessionBrowser | Action::Transcript | Action::CopyAnswer => {}
            Action::CommandPalette => self.composer = "/".to_owned(),
            Action::Help => self.composer = "/help".to_owned(),
            Action::ToggleAutoApprove => self.auto_approve = !self.auto_approve,
            Action::ToggleToolOutput => self.show_tool_output = !self.show_tool_output,
            Action::ToggleSubagents => self.subagents_open = !self.subagents_open,
            Action::OpenNotifications | Action::OpenEditor => {}
            Action::ScrollUp | Action::PageUp => {
                self.scroll = self.scroll.saturating_add(1);
            }
            Action::ScrollDown | Action::PageDown => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            Action::ScrollHome => self.scroll = 0,
            Action::ScrollEnd => {}
            Action::ApprovalYes | Action::ApprovalNo | Action::AttachImage => {}
            Action::Workspace
            | Action::ToggleRail
            | Action::ToggleRailFiles
            | Action::RailFilter
            | Action::ToggleDock
            | Action::DockNext
            | Action::DockPrevious
            | Action::Resize
            | Action::InspectorNext
            | Action::InspectorPrevious
            | Action::CloseInspectorTab
            | Action::ReopenInspectorTab
            | Action::RefreshFile
            | Action::FileSearch
            | Action::Review
            | Action::FocusNext
            | Action::Inspect
            | Action::Pin
            | Action::AttachEvidence
            | Action::Changes
            | Action::Scope
            | Action::Maximize
            | Action::Checks
            | Action::Processes
            | Action::StopProcess
            | Action::Back
            | Action::SwitchTarget => {}
        }
        false
    }

    #[must_use]
    pub fn glyphs(&self) -> Glyphs {
        Glyphs::for_ascii(self.ascii)
    }

    /// Render the current frame.
    #[must_use]
    pub fn render(&self, width: usize, height: usize) -> niki_render::Screen {
        self.model
            .render_labelled(width, height, self.glyphs(), self.label)
    }

    /// Reader mode: a linear transcript with no terminal control sequences and
    /// no composer chrome, suitable for a screen reader or a pipe.
    #[must_use]
    pub fn render_reader(&self, width: usize) -> String {
        let mut out = String::new();
        out.push_str("Niki Agent\n\n");
        for message in &self.model.messages {
            let label = match message.role {
                niki_render::Role::User => "You",
                niki_render::Role::Assistant => "Niki",
                niki_render::Role::Tool => "Tool",
                niki_render::Role::System => "System",
            };
            out.push_str(label);
            out.push_str(": ");
            out.push_str(&message.text);
            out.push_str("\n\n");
        }
        if let Some(status) = &self.model.status {
            out.push_str(status);
            out.push_str("\n\n");
        }
        let _ = width;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn event(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn every_advertised_binding_parses_back_to_itself() {
        let labels = [
            ("ctrl+c", Action::QuitOrInterrupt),
            ("ctrl+d", Action::Quit),
            ("escape", Action::Interrupt),
            ("ctrl+shift+p", Action::CommandPalette),
            ("?", Action::Help),
            ("backtab", Action::ToggleAutoApprove),
            ("ctrl+o", Action::ToggleToolOutput),
            ("ctrl+t", Action::ToggleSubagents),
            ("ctrl+n", Action::OpenNotifications),
            ("ctrl+g", Action::OpenEditor),
            ("up", Action::ScrollUp),
            ("down", Action::ScrollDown),
            ("pageup", Action::PageUp),
            ("pagedown", Action::PageDown),
            ("home", Action::ScrollHome),
            ("end", Action::ScrollEnd),
            ("y", Action::ApprovalYes),
            ("n", Action::ApprovalNo),
        ];
        for (label, action) in labels {
            let (code, modifiers) = parse_chord(label).unwrap_or_else(|| panic!("{label}"));
            assert_eq!(action_for(event(code, modifiers)), Some(action), "{label}");
        }
    }

    #[test]
    fn plain_n_is_approval_not_ctrl_n() {
        assert_eq!(
            action_for(event(KeyCode::Char('n'), KeyModifiers::NONE)),
            Some(Action::ApprovalNo)
        );
        assert_eq!(
            action_for(event(KeyCode::Char('n'), KeyModifiers::CONTROL)),
            Some(Action::OpenNotifications)
        );
    }

    #[test]
    fn control_c_exits_and_escape_interrupts() {
        let mut state = AppState::default();
        assert!(!state.apply(Action::Interrupt));
        assert_eq!(state.model.status.as_deref(), Some("cancelled"));
        assert!(state.apply(Action::QuitOrInterrupt));
    }

    #[test]
    fn toggle_actions_flip_one_flag_each() {
        let mut state = AppState::default();
        for action in [
            Action::ToggleAutoApprove,
            Action::ToggleToolOutput,
            Action::ToggleSubagents,
        ] {
            state.apply(action);
        }
        assert!(state.auto_approve);
        assert!(state.show_tool_output);
        assert!(state.subagents_open);
    }

    #[test]
    fn reader_mode_reads_the_same_transcript() {
        use niki_proto::Transcript;
        let transcript =
            Transcript::from_json(include_str!("../../niki-proto/fixtures/hello.json")).unwrap();
        let state = AppState {
            model: TranscriptModel::from_transcript(&transcript),
            reader: true,
            ..AppState::default()
        };
        let text = state.render_reader(80);
        assert!(text.contains("You: Say hello"));
        assert!(text.contains("Niki: Hello from the Niki protocol fixture."));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn chord_labels_read_back_as_the_pressed_keys() {
        let labels: Vec<String> = BINDINGS.iter().map(chord_label).collect();
        for (label, binding) in labels.iter().zip(BINDINGS.iter()) {
            let (code, modifiers) =
                parse_chord(label).unwrap_or_else(|| panic!("{label} does not parse"));
            assert_eq!(
                (code, modifiers),
                (binding.key, binding.modifiers),
                "{label}"
            );
        }
        assert_eq!(chord_label(&BINDINGS[0]), "ctrl+c");
        assert_eq!(
            parse_chord("shift+tab"),
            Some((KeyCode::BackTab, KeyModifiers::NONE))
        );
    }

    #[test]
    fn screen_reader_truthy_values_are_recognised() {
        for value in ["1", "true", "yes", "on", "TRUE"] {
            assert!(screen_reader_enabled(Some(value)), "{value}");
        }
        for value in ["0", "false", "no", "off", ""] {
            assert!(!screen_reader_enabled(Some(value)), "{value}");
        }
        assert!(!screen_reader_enabled(None));
    }

    fn keys(map: &Keymap, label: &str) -> Option<Action> {
        let (code, modifiers) = parse_chord(label).expect(label);
        map.action_for(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn the_default_map_is_the_live_apps_chords() {
        let map = Keymap::standard();
        for (label, action) in [
            ("ctrl+c", Action::Cancel),
            ("ctrl+d", Action::Quit),
            ("ctrl+n", Action::NewSession),
            ("ctrl+r", Action::SessionBrowser),
            ("ctrl+t", Action::Transcript),
            ("ctrl+y", Action::CopyAnswer),
            ("ctrl+v", Action::AttachImage),
            ("ctrl+e", Action::ToggleToolOutput),
            ("ctrl+g", Action::OpenEditor),
            ("f1", Action::Help),
            ("f2", Action::Resize),
            ("shift+tab", Action::ToggleAutoApprove),
            ("escape", Action::Back),
            ("f3", Action::Scope),
            ("f4", Action::Changes),
            ("f5", Action::Workspace),
            ("f6", Action::FocusNext),
            ("f7", Action::Inspect),
            ("f8", Action::Pin),
            ("f9", Action::AttachEvidence),
            ("f10", Action::Maximize),
            ("f11", Action::Checks),
            ("f12", Action::Processes),
            ("ctrl+x", Action::StopProcess),
        ] {
            assert_eq!(keys(&map, label), Some(action), "{label}");
        }
        for (label, action) in [
            ("alt+s", Action::Scope),
            ("alt+c", Action::Changes),
            ("alt+w", Action::Workspace),
            ("alt+n", Action::FocusNext),
            ("alt+i", Action::Inspect),
            ("alt+p", Action::Pin),
            ("alt+a", Action::AttachEvidence),
            ("alt+m", Action::Maximize),
            ("alt+t", Action::Checks),
            ("alt+j", Action::Processes),
            ("alt+r", Action::Resize),
            ("alt+x", Action::SwitchTarget),
        ] {
            assert_eq!(keys(&map, label), Some(action), "{label}");
        }
        assert_eq!(map.bindings().len(), 37);
        assert_eq!(
            map.binding_for(Action::Workspace)
                .map(|binding| binding.key),
            Some(KeyCode::F(5))
        );
    }

    #[test]
    fn an_override_adds_a_chord_to_the_action() {
        let overrides = BTreeMap::from([("ctrl+q".to_owned(), "sessions".to_owned())]);
        let map = Keymap::with_overrides(&overrides).expect("valid override");
        assert_eq!(keys(&map, "ctrl+q"), Some(Action::SessionBrowser));
        assert_eq!(
            keys(&map, "ctrl+r"),
            Some(Action::SessionBrowser),
            "the default chord still works"
        );
    }

    #[test]
    fn a_bad_override_names_the_line() {
        let unknown = BTreeMap::from([("f2".to_owned(), "teleport".to_owned())]);
        assert_eq!(
            Keymap::with_overrides(&unknown).unwrap_err().to_string(),
            "keys: f2: unknown action `teleport`"
        );

        let chord = BTreeMap::from([("ctrl+".to_owned(), "quit".to_owned())]);
        assert!(
            Keymap::with_overrides(&chord)
                .unwrap_err()
                .to_string()
                .starts_with("keys: ctrl+:")
        );

        let fixed = BTreeMap::from([("ctrl+c".to_owned(), "transcript".to_owned())]);
        assert_eq!(
            Keymap::with_overrides(&fixed).unwrap_err().to_string(),
            "keys: ctrl+c: fixed"
        );
    }

    #[test]
    fn two_actions_on_one_chord_are_refused() {
        let overrides = BTreeMap::from([("ctrl+r".to_owned(), "transcript".to_owned())]);
        assert_eq!(
            Keymap::with_overrides(&overrides).unwrap_err().to_string(),
            "keys: ctrl+r: already bound to sessions"
        );
    }

    #[test]
    fn action_names_round_trip() {
        for action in [
            Action::Cancel,
            Action::Quit,
            Action::NewSession,
            Action::SessionBrowser,
            Action::Transcript,
            Action::CopyAnswer,
            Action::ToggleToolOutput,
            Action::OpenEditor,
            Action::Help,
            Action::ToggleAutoApprove,
            Action::AttachImage,
            Action::Workspace,
            Action::ToggleRail,
            Action::ToggleRailFiles,
            Action::RailFilter,
            Action::ToggleDock,
            Action::DockNext,
            Action::DockPrevious,
            Action::Resize,
            Action::InspectorNext,
            Action::InspectorPrevious,
            Action::CloseInspectorTab,
            Action::ReopenInspectorTab,
            Action::RefreshFile,
            Action::FileSearch,
            Action::Review,
            Action::FocusNext,
            Action::Inspect,
            Action::Pin,
            Action::AttachEvidence,
            Action::Changes,
            Action::Scope,
            Action::Maximize,
            Action::Back,
            Action::SwitchTarget,
        ] {
            assert_eq!(Action::from_str(action.as_str()), Some(action));
        }
        assert_eq!(Action::from_str("nope"), None);
    }

    #[test]
    fn function_keys_parse_and_print() {
        assert_eq!(parse_chord("f1"), Some((KeyCode::F(1), KeyModifiers::NONE)));
        assert_eq!(
            parse_chord("f12"),
            Some((KeyCode::F(12), KeyModifiers::NONE))
        );
        assert_eq!(parse_chord("f13"), None);
        let binding = Binding {
            key: KeyCode::F(2),
            modifiers: KeyModifiers::NONE,
            action: Action::SessionBrowser,
        };
        assert_eq!(chord_label(&binding), "f2");
    }
}
