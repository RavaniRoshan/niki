//! The command palette, context actions, and the settings overlay.

use super::*;

impl App {
    /// Open the command palette over the commands and workspace actions.
    ///
    /// The chords come from the live keymap, so a `[keys]` override is what the
    /// palette shows and what the footer hints. A row whose action cannot run
    /// yet stays listed with its reason; Enter on it does nothing rather than
    /// silently failing.
    pub fn open_palette(&mut self) {
        let mut entries: Vec<PaletteEntry> = Vec::new();
        for info in niki_commands::COMMANDS {
            entries.push(PaletteEntry {
                kind: PaletteKind::Command,
                key: info.name.to_owned(),
                label: info.name.to_owned(),
                detail: info.summary.to_owned(),
                chord: None,
                disabled: None,
            });
        }
        let actions = [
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
            Action::Checks,
            Action::Processes,
            Action::StopProcess,
            Action::Back,
            Action::Help,
            Action::SessionBrowser,
            Action::Transcript,
            Action::ToggleToolOutput,
            Action::CopyAnswer,
            Action::OpenEditor,
            Action::ToggleAutoApprove,
            Action::SwitchTarget,
        ];
        for action in actions {
            entries.push(PaletteEntry {
                kind: PaletteKind::Action,
                key: action.as_str().to_owned(),
                label: action.as_str().to_owned(),
                detail: describe(action).to_owned(),
                chord: self.keymap.binding_for(action).map(chord_label),
                disabled: self.palette_disabled(action),
            });
        }
        self.modal = Some(Modal::Palette(PaletteModal::new(entries)));
    }

    /// Open the actions that apply to the evidence under the inspector.
    ///
    /// This is the palette again, over a context-sized list: the same ranking,
    /// the same live chords and the same disabled reasons. It exists so Enter
    /// on a row, a hunk or a check does something useful, and so that action
    /// stays one keystroke away when the chord is forgotten. Opening or closing
    /// the sheet never touches the draft or the selection; only choosing the
    /// attach action writes to the composer.
    pub fn open_context_actions(&mut self) {
        let actions: &[Action] = match self.workspace.inspector {
            Inspector::Row => &[
                Action::AttachEvidence,
                Action::Pin,
                Action::Maximize,
                Action::Changes,
                Action::Checks,
                Action::Processes,
                Action::Back,
            ],
            Inspector::Changes => &[
                Action::AttachEvidence,
                Action::Pin,
                Action::Scope,
                Action::Maximize,
                Action::Checks,
            ],
            Inspector::Checks => &[Action::AttachEvidence, Action::Processes, Action::Back],
            Inspector::Processes => &[Action::StopProcess, Action::Checks, Action::Back],
            Inspector::File => &[
                Action::AttachEvidence,
                Action::RefreshFile,
                Action::FileSearch,
                Action::CloseInspectorTab,
                Action::Maximize,
                Action::Back,
            ],
            Inspector::Preview => &[Action::AttachEvidence, Action::Maximize, Action::Back],
            Inspector::Review => &[Action::Maximize, Action::Back],
        };
        let entries = actions
            .iter()
            .copied()
            .map(|action| PaletteEntry {
                kind: PaletteKind::Action,
                key: action.as_str().to_owned(),
                label: context_label(self.workspace.inspector, action).to_owned(),
                detail: describe(action).to_owned(),
                chord: self.keymap.binding_for(action).map(chord_label),
                disabled: self.palette_disabled(action),
            })
            .collect();
        self.modal = Some(Modal::Palette(PaletteModal::new(entries)));
    }

    /// Why a workspace action cannot run yet, when it cannot.
    pub(super) fn palette_disabled(&self, action: Action) -> Option<String> {
        let needs_workspace = matches!(
            action,
            Action::FocusNext
                | Action::Inspect
                | Action::Pin
                | Action::AttachEvidence
                | Action::Scope
                | Action::Maximize
                | Action::InspectorNext
                | Action::InspectorPrevious
                | Action::CloseInspectorTab
                | Action::ReopenInspectorTab
                | Action::RailFilter
                | Action::RefreshFile
                | Action::FileSearch
                | Action::Back
        );
        if needs_workspace && !self.workspace.open {
            return Some("workspace is closed".to_owned());
        }
        if action == Action::Scope && self.workspace.inspector != Inspector::Changes {
            return Some("open the change view with f4 first".to_owned());
        }
        if action == Action::Resize && !self.workspace.open {
            return Some("open the workspace with f5 first".to_owned());
        }
        if matches!(action, Action::RefreshFile | Action::FileSearch)
            && self.workspace.inspector != Inspector::File
        {
            return Some("open a file first".to_owned());
        }
        if action == Action::CloseInspectorTab
            && !self
                .workspace
                .tabs
                .get(self.workspace.active_tab_index())
                .is_some_and(|tab| tab.is_file())
        {
            return Some("only a document tab closes".to_owned());
        }
        if action == Action::ReopenInspectorTab && self.workspace.closed_file_tabs.is_empty() {
            return Some("no closed document to reopen".to_owned());
        }
        if action == Action::AttachEvidence
            && self.workspace.inspector == Inspector::Preview
            && self.preview_capture.is_none()
        {
            return Some("run /preview first".to_owned());
        }
        if action == Action::AttachEvidence && self.workspace.inspector == Inspector::Review {
            return Some("the review tab is read-only; /review <path> writes it".to_owned());
        }
        if action == Action::StopProcess
            && (!self.workspace.open
                || !(self.workspace.inspector == Inspector::Processes
                    || (self.workspace.focus == Pane::Dock
                        && self.workspace.dock_tab == DockTab::Processes)))
        {
            return Some(
                "open the processes pane with f12 first, or select Processes in the dock"
                    .to_owned(),
            );
        }
        if self.workspace.inspector == Inspector::Changes {
            if matches!(action, Action::Pin | Action::AttachEvidence) && self.changes.is_none() {
                return Some("no change view collected".to_owned());
            }
            return None;
        }
        if self.workspace.inspector == Inspector::Checks
            && action == Action::AttachEvidence
            && self.checks.is_empty()
        {
            return Some("no checks recorded yet".to_owned());
        }
        let needs_row = matches!(action, Action::Inspect | Action::Pin)
            && self.workspace.inspector == Inspector::Row;
        if needs_row && self.workspace.selected.is_none() {
            return Some("no row selected".to_owned());
        }
        if action == Action::AttachEvidence
            && self.workspace.inspector == Inspector::Row
            && self.workspace.inspected().is_none()
        {
            return Some("no row selected".to_owned());
        }
        None
    }

    /// Open the `[ui]` settings on their current values.
    pub fn open_settings(&mut self) {
        self.config_baseline = match &self.config_path {
            None => ConfigBaseline::Unknown,
            Some(path) => match std::fs::read(path) {
                Ok(bytes) => ConfigBaseline::Read(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    ConfigBaseline::Missing
                }
                Err(error) => {
                    self.transcript.push_error(format!(
                        "could not read {}: {error}; settings will not be saved",
                        path.display()
                    ));
                    ConfigBaseline::Unknown
                }
            },
        };
        let state = SettingsState {
            theme: self.palette.name.to_owned(),
            motion: match self.motion {
                Motion::Full => "full",
                Motion::Reduced => "reduced",
            }
            .to_owned(),
            glyphs: if self.glyphs.is_ascii() {
                "ascii"
            } else {
                "unicode"
            }
            .to_owned(),
            welcome: self.effects.welcome,
            progress: self.effects.progress,
            shimmer: self.effects.shimmer,
            title: self.effects.title,
        };
        let themes = PALETTES
            .iter()
            .map(|palette| palette.name.to_owned())
            .collect();
        let sources = self.settings_sources();
        let keys = self
            .keymap
            .bindings()
            .iter()
            .filter_map(|binding| {
                let action = binding.action.as_str();
                (!action.is_empty()).then(|| (action.to_owned(), chord_label(binding)))
            })
            .collect();
        self.modal = Some(Modal::Settings(
            SettingsModal::new(state, themes)
                .with_sources(sources)
                .with_keys(keys, self.key_conflict()),
        ));
    }

    /// Why the file's `[keys]` no longer validates, if it changed under us.
    ///
    /// Startup refuses a bad table, so this can only report an edit made while
    /// the app is running. A file that does not parse is named as such rather
    /// than treated as "no overrides".
    pub(super) fn key_conflict(&self) -> Option<String> {
        let path = self.config_path.as_ref()?;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return None,
        };
        let config = match Config::from_str(&text) {
            Ok(config) => config,
            Err(_) => return Some("config.toml does not parse; keys were not checked".to_owned()),
        };
        niki_tui::Keymap::with_overrides(&config.keys)
            .err()
            .map(|error| error.to_string())
    }

    /// Where each `[ui]` value's effective value came from, in row order.
    ///
    /// `NIKI_ASCII` and `NIKI_REDUCED_MOTION` outrank the file at startup, so
    /// the screen says "environment" for those two. Every other row is
    /// "config" when the baseline holds the key and the default otherwise.
    pub(super) fn settings_sources(&self) -> [Option<&'static str>; 7] {
        let ascii = match std::env::var("NIKI_ASCII") {
            Ok(value) => matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on" | "ascii"
            ),
            Err(_) => false,
        };
        let reduced_motion = match std::env::var("NIKI_REDUCED_MOTION") {
            Ok(value) => matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on" | "reduce" | "reduced"
            ),
            Err(_) => false,
        };
        let in_file = |key: &str| match &self.config_baseline {
            ConfigBaseline::Read(bytes) => config_has_ui_key(bytes, key),
            _ => false,
        };
        let source = |key: &str, environment: bool| -> Option<&'static str> {
            if environment {
                Some("environment")
            } else if in_file(key) {
                Some("config")
            } else {
                None
            }
        };
        [
            source("theme", false),
            source("motion", reduced_motion),
            source("glyphs", ascii),
            source("welcome", false),
            source("progress", false),
            source("shimmer", false),
            source("title", false),
        ]
    }

    /// Apply a settings preview to the running screen without writing it.
    pub(super) fn sync_settings(&mut self, state: SettingsState) {
        self.palette = palette(&state.theme).unwrap_or(&NIKI);
        self.motion = Motion::from_value(Some(&state.motion));
        self.glyphs = GlyphMode::from_value(Some(&state.glyphs));
        self.effects.welcome = state.welcome;
        self.effects.progress = state.progress;
        self.effects.shimmer = state.shimmer;
        self.effects.title = state.title;
    }

    /// Commit the staged settings: apply them live, then write each key.
    ///
    /// A key that was saved stops being staged; a conflict or a write error
    /// stops the walk and leaves the remaining rows staged, so `Ctrl+S` can be
    /// retried after the file is reloaded.
    pub(super) fn commit_settings(&mut self, settings: &[Setting]) {
        let state = match self.modal.as_ref() {
            Some(Modal::Settings(modal)) => modal.state().clone(),
            _ => return,
        };
        self.sync_settings(state);
        let path = self
            .config_path
            .as_ref()
            .map(|path| path.display().to_string());
        let mut session_only = false;
        for setting in settings {
            match self.write_ui(setting) {
                UiWrite::Written => {
                    if let Some(Modal::Settings(modal)) = self.modal.as_mut() {
                        modal.mark_saved(setting);
                    }
                }
                UiWrite::SessionOnly => {
                    session_only = true;
                    if let Some(Modal::Settings(modal)) = self.modal.as_mut() {
                        modal.mark_saved(setting);
                    }
                }
                UiWrite::Conflict => {
                    let text = match &path {
                        Some(path) => format!(
                            "not saved: {path} changed on disk; r reloads, o overwrites, esc keeps the file"
                        ),
                        None => "not saved: no configuration file".to_owned(),
                    };
                    self.set_settings_status(text, true);
                    if let Some(Modal::Settings(modal)) = self.modal.as_mut() {
                        modal.set_conflict();
                    }
                    if let Some(path) = &self.config_path {
                        self.transcript.push_notice(format!(
                            "{} changed on disk; the remaining settings were not saved",
                            path.display()
                        ));
                    }
                    return;
                }
                UiWrite::Error(error) => {
                    self.set_settings_status(format!("not saved: {error}"), true);
                    self.transcript.push_error(error);
                    return;
                }
            }
        }
        let text = match (path, session_only) {
            (None, _) => "no configuration file; this session only".to_owned(),
            (Some(_), true) => "kept for this session; the file was not saved".to_owned(),
            (Some(path), false) => format!("saved to {path}"),
        };
        self.set_settings_status(text, false);
    }

    /// Put a save result beside the settings rows; a closed modal ignores it.
    pub(super) fn set_settings_status(&mut self, text: String, error: bool) {
        if let Some(Modal::Settings(modal)) = self.modal.as_mut() {
            modal.set_status(text, error);
        }
    }

    /// `r` after a refused save: take the file that is on disk now as the
    /// baseline, keep the staged values, and let `Ctrl+S` retry against it.
    pub(super) fn reload_config_after_conflict(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        match std::fs::read(&path) {
            Ok(bytes) => {
                self.config_baseline = ConfigBaseline::Read(bytes);
                self.set_settings_status(
                    format!("reloaded {}; ctrl+s retries", path.display()),
                    false,
                );
            }
            Err(error) => self.set_settings_status(
                format!("could not reload {}: {error}", path.display()),
                true,
            ),
        }
    }

    /// `o` after a refused save: the person chose this write over the edit on
    /// disk, so re-read the file as the baseline and write only the staged keys.
    /// Unrelated tables and comments still survive `update_ui`.
    pub(super) fn overwrite_settings_after_conflict(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let staged = match self.modal.as_ref() {
            Some(Modal::Settings(modal)) => modal.changed(),
            _ => return,
        };
        if staged.is_empty() {
            self.set_settings_status("nothing is staged".to_owned(), false);
            return;
        }
        match std::fs::read(&path) {
            Ok(bytes) => self.config_baseline = ConfigBaseline::Read(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.config_baseline = ConfigBaseline::Missing;
            }
            Err(error) => {
                self.set_settings_status(
                    format!("could not read {}: {error}", path.display()),
                    true,
                );
                return;
            }
        }
        self.commit_settings(&staged);
    }

    /// Persist one `[ui]` key, when the host named a configuration file.
    ///
    /// A screen without a file keeps the change for the session and says
    /// nothing: there is nowhere to write. A file that changed since the
    /// settings screen opened is not overwritten: the change stays on screen
    /// for this session and a notice asks the person to reopen the screen,
    /// which reloads the file.
    pub(super) fn write_ui(&mut self, setting: &Setting) -> UiWrite {
        let Some(path) = &self.config_path else {
            return UiWrite::SessionOnly;
        };
        let expected = match &self.config_baseline {
            ConfigBaseline::Read(bytes) => Some(bytes.as_slice()),
            ConfigBaseline::Missing => None,
            ConfigBaseline::Unknown => return UiWrite::SessionOnly,
        };
        match niki_config::write::update_ui(path, expected, setting.key(), &setting.toml()) {
            Ok(niki_config::write::Update::Written) => {
                self.config_baseline = match std::fs::read(path) {
                    Ok(bytes) => ConfigBaseline::Read(bytes),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        ConfigBaseline::Missing
                    }
                    Err(_) => ConfigBaseline::Unknown,
                };
                UiWrite::Written
            }
            Ok(niki_config::write::Update::Conflict) => UiWrite::Conflict,
            Err(error) => UiWrite::Error(error.to_string()),
        }
    }
}
