//! The workspace rail, the change inspector, and the checks and process panes.

use super::*;

impl App {
    /// Open or close the workspace layout.
    ///
    /// Opening caches the live sessions the rail lists and puts the conversation
    /// cursor on the newest row. Nothing here changes the draft, the scroll
    /// anchor or the transcript; closing restores the classic screen exactly as
    /// it was.
    pub fn toggle_workspace(&mut self) {
        if self.workspace.open {
            self.workspace.close();
            return;
        }
        let rows = self.transcript.rows().len();
        self.workspace.open(rows);
        self.workspace.rail = self.rail_entries();
    }

    /// Whether the workspace layout is showing.
    #[must_use]
    pub fn workspace_open(&self) -> bool {
        self.workspace.open
    }

    /// Apply the `[ui.workspace]` sizes to the layout preferences.
    ///
    /// Absent keys leave the current preference alone, and present keys go
    /// through the same clamps a drag uses, so the file and the pointer
    /// cannot disagree about a usable range.
    pub fn apply_ui_workspace(&mut self, workspace: &niki_config::UiWorkspace) {
        if let Some(width) = workspace
            .left_width
            .and_then(|value| u16::try_from(value).ok())
        {
            self.workspace.resize_rail(width);
        }
        if let Some(percent) = workspace
            .right_width_percent
            .and_then(|value| u16::try_from(value).ok())
        {
            self.workspace.resize_inspector_percent(percent);
        }
        if let Some(height) = workspace
            .bottom_height
            .and_then(|value| u16::try_from(value).ok())
        {
            self.workspace.resize_dock(height);
        }
        if let Some(width) = workspace
            .max_conversation_width
            .and_then(|value| u16::try_from(value).ok())
            .filter(|width| *width > 0)
        {
            self.workspace.max_conversation_width = Some(width);
        }
    }

    /// Open the workspace at launch when `[ui.workspace].mode` asks for it.
    ///
    /// `classic` and `auto` leave the screen classic; `F5` still opens the
    /// workspace, so the setting chooses the starting screen, not a lock.
    pub fn open_workspace_from_config(&mut self) {
        let opens = self
            .config
            .as_ref()
            .is_some_and(|config| config.workspace.mode.as_deref() == Some("workspace"));
        if opens {
            self.ensure_workspace_open();
        }
    }

    /// The workspace layout's state, read-only.
    #[must_use]
    pub fn workspace(&self) -> &WorkspaceState {
        &self.workspace
    }

    /// The band the last draw measured.
    #[must_use]
    pub fn workspace_band(&self) -> Band {
        self.workspace.band
    }

    /// The sessions the rail lists, newest first.
    pub(super) fn rail_entries(&self) -> Vec<RailEntry> {
        let Some(store) = &self.sessions else {
            return Vec::new();
        };
        let Ok(summaries) = store.list_active() else {
            return Vec::new();
        };
        let current = self.session_id();
        // Stable-sorted by root so the rail groups each project's sessions
        // under one header without disturbing their recency order within it.
        let mut entries: Vec<RailEntry> = summaries
            .iter()
            .take(RESUME_LIMIT)
            .map(|summary| {
                let id = summary.id.as_str().to_owned();
                let live = current == Some(id.as_str());
                let mut state = if live {
                    match self.status.turn {
                        TurnState::Working => RailState::Working,
                        TurnState::Waiting => {
                            self.pending.as_ref().map_or(RailState::Working, |pending| {
                                RailState::Waiting(pending.command.clone())
                            })
                        }
                        TurnState::Failed => RailState::Failed,
                        TurnState::Incomplete => RailState::Failed,
                        TurnState::Cancelled => RailState::Cancelled,
                        TurnState::Idle => RailState::Saved,
                    }
                } else {
                    // Another session's live turn is not observable from this
                    // process; the journal is the only evidence.
                    match store.unfinished_calls(&summary.id) {
                        Ok(calls) => match calls.first().and_then(|call| call.call_id.clone()) {
                            Some(call) => RailState::Unfinished(call),
                            None => RailState::Saved,
                        },
                        Err(_) => RailState::Saved,
                    }
                };
                if let Some(key) = state.attention_key()
                    && self.dismissed_attention.contains(&format!("{id}:{key}"))
                {
                    state = RailState::Hidden;
                }
                RailEntry {
                    id,
                    title: summary
                        .title
                        .clone()
                        .or_else(|| summary.first_prompt.clone())
                        .unwrap_or_else(|| "(empty session)".to_owned()),
                    cwd: summary.cwd.clone(),
                    state,
                }
            })
            .collect();
        entries.sort_by(|left, right| left.cwd.cmp(&right.cwd));
        entries
    }

    /// Move focus to the next workspace pane the band can show.
    pub fn focus_next_pane(&mut self) {
        if self.workspace.open {
            self.workspace.cycle_focus();
        }
    }

    /// Open the workspace when it is folded, caching the rail as opening does.
    fn ensure_workspace_open(&mut self) {
        if self.workspace.open {
            return;
        }
        let rows = self.transcript.rows().len();
        self.workspace.open(rows);
        self.workspace.rail = self.rail_entries();
    }

    /// Show or fold the sessions rail, opening the workspace when needed.
    pub fn toggle_rail(&mut self) {
        self.ensure_workspace_open();
        self.workspace.toggle_rail();
        if !self.workspace.rail_collapsed {
            self.workspace.focus = Pane::Rail;
        }
    }

    /// Build the rail's file list from the workspace index, capped for the pane.
    ///
    /// The index follows the same ignore rules as the file tools and never
    /// follows a symlink out of the root. It is built on first use and kept
    /// for the session; opening a path still rechecks it against the root.
    fn load_rail_files(&mut self) {
        if !self.workspace.rail_files.is_empty() {
            return;
        }
        let Some(root) = niki_workspace::Root::detect(&self.status.cwd) else {
            return;
        };
        let Ok(files) = root.files() else {
            return;
        };
        self.workspace.rail_files = files
            .into_iter()
            .take(500)
            .map(|path| path.display().to_string().replace('\\', "/"))
            .collect();
    }

    /// Switch the rail between sessions and indexed files.
    pub fn toggle_rail_files(&mut self) {
        self.ensure_workspace_open();
        self.rail_filtering = false;
        match self.workspace.rail_mode {
            RailMode::Files => {
                self.workspace.rail_mode = RailMode::Sessions;
            }
            RailMode::Sessions => {
                self.load_rail_files();
                self.workspace.rail_mode = RailMode::Files;
                self.workspace.select_visible_rail();
            }
        }
        self.workspace.rail_collapsed = false;
        self.workspace.focus = Pane::Rail;
    }

    /// Start typing into the rail filter.
    pub fn begin_rail_filter(&mut self) {
        if !self.workspace.open {
            return;
        }
        self.workspace.rail_collapsed = false;
        self.workspace.focus = Pane::Rail;
        self.rail_filtering = true;
    }

    /// Whether the rail filter is being typed.
    #[must_use]
    pub fn rail_filtering(&self) -> bool {
        self.rail_filtering
    }

    /// The keys the rail filter owns while it is being typed.
    pub(super) fn rail_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => self.rail_filtering = false,
            KeyCode::Backspace => {
                self.workspace.rail_filter.pop();
                self.workspace.select_visible_rail();
            }
            KeyCode::Up => self.workspace_move(-1),
            KeyCode::Down => self.workspace_move(1),
            KeyCode::Char(character)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.workspace.rail_filter.push(character);
                self.workspace.select_visible_rail();
            }
            _ => {}
        }
    }

    /// Show or fold the activity dock, opening the workspace when needed.
    pub fn toggle_activity_dock(&mut self) {
        self.ensure_workspace_open();
        self.workspace.toggle_dock();
        if self.workspace.dock_open {
            self.workspace.focus = Pane::Dock;
        }
    }

    /// Select the next or previous activity tab, opening the dock.
    pub fn cycle_activity_dock(&mut self, forward: bool) {
        self.ensure_workspace_open();
        if forward {
            self.workspace.cycle_dock();
        } else {
            self.workspace.cycle_dock_back();
        }
        self.workspace.focus = Pane::Dock;
    }

    /// Show the next or previous inspector tab, wrapping at both ends.
    pub fn cycle_inspector_tab(&mut self, forward: bool) {
        if !self.workspace.open {
            return;
        }
        self.file_search = false;
        self.workspace.cycle_tab(forward);
        self.check_active_file_stale();
    }

    /// Recheck the showing document's bytes against disk, once per activation.
    ///
    /// The showing lines never swap under the reader; a changed file only
    /// earns its stale line until `refresh-file` reloads it.
    fn check_active_file_stale(&mut self) {
        if self.workspace.inspector != Inspector::File {
            return;
        }
        let Some(mut view) = self.workspace.file_view.clone() else {
            return;
        };
        view.check_stale(Path::new(&self.status.cwd));
        self.workspace.store_file_view(view);
    }

    /// Close the showing document tab, keeping it available to reopen.
    pub fn close_active_inspector_tab(&mut self) -> bool {
        if !self.workspace.open {
            return false;
        }
        self.file_search = false;
        let closed_path = self
            .workspace
            .tabs
            .get(self.workspace.active_tab_index())
            .and_then(|tab| match tab {
                crate::workspace::InspectorTab::File { path } => Some(path.clone()),
                _ => None,
            });
        if self.workspace.close_active_tab() {
            if let Some(path) = closed_path {
                self.file_jobs.remove(&path);
            }
            true
        } else {
            self.transcript
                .push_notice("only a document tab closes; the fixed views stay");
            false
        }
    }

    /// Close the document tab at a strip index (its `×` cell).
    pub fn close_inspector_tab(&mut self, index: usize) -> bool {
        if !self.workspace.open {
            return false;
        }
        self.file_search = false;
        let closed_path = self.workspace.tabs.get(index).and_then(|tab| match tab {
            crate::workspace::InspectorTab::File { path } => Some(path.clone()),
            _ => None,
        });
        let closed = self.workspace.close_tab(index);
        if closed && let Some(path) = closed_path {
            self.file_jobs.remove(&path);
        }
        closed
    }

    /// Reopen the most recently closed document with its scroll and search.
    ///
    /// The stored lines return as they were when the tab closed; refreshing
    /// is a separate, explicit step, so a reopen never swaps text silently.
    pub fn reopen_inspector_tab(&mut self) -> bool {
        if !self.workspace.open {
            return false;
        }
        if self.workspace.reopen_closed_tab() {
            self.check_active_file_stale();
            true
        } else {
            self.transcript.push_notice("no closed document to reopen");
            false
        }
    }

    /// Open a side session beside this one: empty, from the selected
    /// evidence, or as a snapshot of this conversation.
    ///
    /// `/goal`: set the session's goal, or show the active one.
    ///
    /// The argument is the outcome; lines shaped `C<N>: sentence` are its
    /// criteria. With an argument the goal is recorded (when the session is
    /// saved), announced, and the first turn starts immediately. Without
    /// one, the active goal's coverage is shown: every criterion and what
    /// the last turn reported about it. `/goal stop` closes the goal.
    pub(super) fn set_goal(&mut self, argument: Option<&str>) -> Option<Command> {
        let Some(argument) = argument.map(str::trim).filter(|text| !text.is_empty()) else {
            return self.show_goal();
        };
        if argument.eq_ignore_ascii_case("stop") {
            if self.goal.active() {
                self.goal.stop(self.sessions.as_ref());
                self.transcript
                    .push_notice("goal stopped; the criteria stay on record");
            } else {
                self.transcript.push_notice("no goal is running");
            }
            return None;
        }
        let spec = niki_goal::GoalSpec::parse(argument);
        if spec.criteria.is_empty() {
            self.transcript.push_notice(
                "a goal needs a finish line: add lines shaped `C1: what must be true` \
                 under the outcome, or /goal stop to end the current one",
            );
            return None;
        }
        match self
            .goal
            .start(self.sessions.as_ref(), self.session.as_ref(), argument)
        {
            Ok(Some((goal_id, spec))) => {
                self.transcript
                    .push_notice(crate::duo::goal_notice(&spec, &goal_id));
                let prompt = crate::duo::GoalCoordinator::opening_prompt(&spec);
                self.begin_goal_turn(prompt)
            }
            Ok(None) => None,
            Err(error) => {
                self.transcript
                    .push_notice(format!("warning: the goal is not saved: {error:#}"));
                None
            }
        }
    }

    /// `/duo`: the pair's control surface.
    ///
    /// `/duo <outcome>` shows the experimental warning and starts the goal
    /// with the planner lane enabled. When `[duo].enabled = true` the
    /// supervisor starts a read-only planner worker beside the coder; without
    /// it the goal runs one worker and the notice says so. `/duo` alone reports
    /// both lanes; `sleep`, `wake`, `pause`, `resume`, `stop`, `solo`, `recap`
    /// and `answer` route to the planner's state machine.
    pub(super) fn duo_command(&mut self, argument: Option<&str>) -> Option<Command> {
        let Some(argument) = argument.map(str::trim).filter(|text| !text.is_empty()) else {
            return self.duo_status();
        };
        if let Some(rest) = argument.strip_prefix("answer ") {
            let id = rest.split_whitespace().next().unwrap_or_default();
            self.answer_decision(id);
            return None;
        }
        match argument {
            "sleep" => {
                self.planner.sleep(crate::duo::SleepReason::Manual);
                self.planner.set_working(false);
                self.transcript
                    .push_notice("planner sleeping; /duo wake to bring it back");
                if self.planner.is_live() {
                    return Some(Command::PlannerSleep);
                }
            }
            "wake" => {
                self.planner.wake(true);
                self.transcript.push_notice("planner awake");
                if self.planner.is_live()
                    && let Some(prompt) = self.duo_planner_prompt()
                {
                    return Some(Command::PlannerWake { prompt });
                }
            }
            "stop" | "solo" => {
                self.planner.sleep(crate::duo::SleepReason::Manual);
                self.planner.set_working(false);
                self.goal.stop(self.sessions.as_ref());
                self.transcript
                    .push_notice("duo stopped; the goal is closed and the planner sleeps");
                if self.planner.is_live() {
                    self.peer_inbox = crate::duo::PeerInbox::new();
                    self.planner_detached();
                    return Some(Command::PlannerStop);
                }
            }
            "pause" | "resume" => {
                if self.planner.is_live() {
                    if argument == "pause" {
                        self.planner_sleep_manual();
                        self.transcript
                            .push_notice("planner paused; /duo resume to bring it back");
                        return Some(Command::PlannerSleep);
                    }
                    self.planner.wake(true);
                    self.transcript.push_notice("planner resumed");
                    if let Some(prompt) = self.duo_planner_prompt() {
                        return Some(Command::PlannerWake { prompt });
                    }
                    return None;
                }
                self.transcript.push_notice(
                    "duo pause/resume need the live planner worker ([duo].enabled = true)",
                );
            }
            "recap" => {
                let recap = self.duo_recap();
                self.transcript.push_notice(recap);
            }
            _ => {
                // An outcome: warn, then start the goal with the planner.
                let spec = niki_goal::GoalSpec::parse(argument);
                if spec.criteria.is_empty() {
                    self.transcript.push_notice(
                        "/duo needs criteria lines shaped `C1: what must be true` \
                         under the outcome, like /goal",
                    );
                    return None;
                }
                let (total, planner, _reserve, planner_model) = self.config.as_ref().map_or(
                    (100_000, 25_000, 10_000, "inherit".to_owned()),
                    |config| {
                        (
                            config.duo.max_total_tokens,
                            config.duo.max_planner_tokens,
                            config.duo.verification_reserve,
                            config.duo.planner_model.clone(),
                        )
                    },
                );
                let live = self.duo_live_enabled();
                if live {
                    self.transcript.push_notice(format!(
                        "Duo is experimental. Two lanes can use substantially more \
                         tokens: the planner reads project context in parallel with \
                         the coder, under the same providers. This run has a \
                         {total}-token allowance, including up to {planner} for \
                         planning. Online research is off. Billing can differ from \
                         these estimates."
                    ));
                } else {
                    self.transcript.push_notice(format!(
                        "Duo is experimental. Two lanes can use substantially more \
                         tokens: the planner is designed to read project context and \
                         work ahead while the coder runs, under the same providers. \
                         This run has a {total}-token allowance, including up to \
                         {planner} for planning. Online research is off. Billing can \
                         differ from these estimates. The live planner worker is \
                         off in this session ([duo].enabled is false)."
                    ));
                }
                match self
                    .goal
                    .start(self.sessions.as_ref(), self.session.as_ref(), argument)
                {
                    Ok(Some((goal_id, spec))) => {
                        self.planner = crate::duo::PlannerLane::new(Some(spec.clone()));
                        self.peer_inbox = crate::duo::PeerInbox::new();
                        self.transcript
                            .push_notice(crate::duo::goal_notice(&spec, &goal_id));
                        if !live {
                            let prompt = crate::duo::GoalCoordinator::opening_prompt(&spec);
                            return self.begin_goal_turn(prompt);
                        }
                        self.start_duo_budget();
                        let reservation = u64::from(total);
                        if let Err(error) = self
                            .goal
                            .reserve_dispatch(self.sessions.as_ref(), reservation)
                        {
                            self.transcript.push_notice(format!(
                                "goal turn not dispatched: the token reservation was not saved ({error}); no paid request was sent"
                            ));
                            return None;
                        }
                        let coder_prompt = crate::duo::GoalCoordinator::opening_prompt(&spec);
                        let planner_prompt = crate::duo::planner_turn_prompt(&goal_id, 1, &spec);
                        let command = self.begin_turn(coder_prompt, Vec::new());
                        self.goal_turn = true;
                        let coder_prompt = match command {
                            Command::Submit(prompt) => prompt,
                            Command::SubmitImages { text, .. } => text,
                            _ => String::new(),
                        };
                        let planner_model =
                            if planner_model.trim().is_empty() || planner_model == "inherit" {
                                self.status.model.clone()
                            } else {
                                planner_model
                            };
                        return Some(Command::DuoStart {
                            coder_prompt,
                            planner_prompt,
                            planner_model,
                            goal_id,
                            rev: 1,
                        });
                    }
                    Ok(None) => return None,
                    Err(error) => {
                        self.transcript
                            .push_notice(format!("warning: the goal is not saved: {error:#}"));
                        return None;
                    }
                }
            }
        }
        None
    }

    /// `/duo` with no argument: both lanes' state.
    fn duo_status(&mut self) -> Option<Command> {
        let planner = if self.planner.goal().is_none() {
            "planner: unavailable (no active goal)".to_owned()
        } else {
            match self.planner.sleep_reason() {
                Some(reason) => format!("planner: asleep ({})", reason.label()),
                None if self.planner.is_live() => {
                    if let Some(error) = self.planner.last_error() {
                        format!("planner: failed ({error})")
                    } else if self.planner.is_working() {
                        "planner: working (live worker)".to_owned()
                    } else {
                        "planner: idle (live worker)".to_owned()
                    }
                }
                None => "planner: idle (live worker off; set [duo].enabled = true)".to_owned(),
            }
        };
        let goal = match self.goal.goal() {
            Some(record) => format!(
                "goal {}: {} ({} unmet)",
                record.goal_id,
                record.spec.outcome,
                self.goal.unmet().len()
            ),
            None => match self.goal.recovered() {
                Some(record) => format!(
                    "goal {}: {} (interrupted; waiting for you to restart it)",
                    record.goal_id, record.spec.outcome
                ),
                None => "no goal is running".to_owned(),
            },
        };
        self.transcript.push_notice(format!("{planner}\n{goal}"));
        None
    }

    /// `/goal` with no argument: what the goal asks and what is still unmet.
    fn show_goal(&mut self) -> Option<Command> {
        match self.goal.goal() {
            Some(record) => {
                let mut text = format!("goal {}: {}", record.goal_id, record.spec.outcome);
                for criterion in &record.spec.criteria {
                    let state = if self.goal.unmet().iter().any(|id| id == &criterion.id) {
                        "unmet"
                    } else {
                        "reported met"
                    };
                    text.push_str(&format!(
                        "\n  {}: {} ({state})",
                        criterion.id, criterion.text
                    ));
                }
                let evidence = match self.goal.last_evidence() {
                    niki_goal::EvidenceState::Failed => {
                        "failed or stale check; a reported met is not verified"
                    }
                    niki_goal::EvidenceState::Verified => "fresh check passed",
                    niki_goal::EvidenceState::Reported => {
                        "model report only (not independently checked)"
                    }
                };
                text.push_str(&format!("\nevidence: {evidence}"));
                self.transcript.push_notice(text);
            }
            None => match self.goal.recovered() {
                Some(record) => {
                    let criteria = record
                        .spec
                        .criteria
                        .iter()
                        .map(|criterion| criterion.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.transcript.push_notice(format!(
                        "recovered goal {} (rev {}): {} — closed as interrupted and not running. \
                         Criteria kept: {criteria}. Set it again with /goal to continue.",
                        record.goal_id, record.rev, record.spec.outcome
                    ));
                }
                None => self
                    .transcript
                    .push_notice("no goal is running; /goal <outcome> sets one"),
            },
        }
        None
    }

    /// The side session is a separate view and worker the supervisor owns;
    /// this turn keeps running there and here either way. Without a
    /// supervisor there is nowhere for it to live, so it says so.
    pub(super) fn open_side(&mut self, how: Option<&str>) -> Option<Command> {
        if !self.supervised {
            self.transcript
                .push_notice("/side needs the session supervisor; this screen runs one session");
            return None;
        }
        match how.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            None | Some("" | "empty") => Some(Command::OpenSide {
                history: Vec::new(),
                stored: Vec::new(),
                report: niki_agent::ReplayReport::default(),
                evidence: None,
                label: "empty context".to_owned(),
            }),
            Some("evidence") => {
                let Some(text) = self.side_evidence_text() else {
                    self.transcript.push_notice(
                        "select a row, hunk, check or file line first; /side evidence shares it",
                    );
                    return None;
                };
                Some(Command::OpenSide {
                    history: vec![Message::user(format!(
                        "Context shared from the parent session:\n{text}"
                    ))],
                    stored: Vec::new(),
                    report: niki_agent::ReplayReport::default(),
                    evidence: Some(text),
                    label: "selected evidence".to_owned(),
                })
            }
            Some("snapshot") => {
                let Some(id) = self.session_id().map(str::to_owned) else {
                    self.transcript.push_notice(
                        "this session is not saved yet; /side snapshot needs a saved parent",
                    );
                    return None;
                };
                let Some((stored, history, _cwd, report)) = self.session_seed(&id) else {
                    self.transcript
                        .push_notice("could not read this session for a snapshot");
                    return None;
                };
                Some(Command::OpenSide {
                    history,
                    stored,
                    report,
                    evidence: None,
                    label: format!("snapshot of {id}"),
                })
            }
            Some(other) => {
                self.transcript
                    .push_notice(format!("/side {other}: use empty, evidence or snapshot"));
                None
            }
        }
    }

    /// The selected evidence as shareable text, without touching the draft.
    fn side_evidence_text(&self) -> Option<String> {
        if self.workspace.focus == Pane::Dock {
            match self.workspace.dock_tab {
                DockTab::Checks => {
                    return self
                        .checks
                        .get(self.workspace.check_selected)
                        .map(|check| check.attachment_text(self.edit_serial));
                }
                DockTab::Processes | DockTab::Timeline => {}
            }
        }
        match self.workspace.inspector {
            Inspector::Changes => {
                let changes = self.changes.as_ref()?;
                match self.workspace.anchor_state(changes) {
                    AnchorState::Fresh(anchor) => changes
                        .hunk_at(&anchor)
                        .map(|(entry, change)| crate::change::attachment_text(entry, change)),
                    AnchorState::Moved(current) => changes
                        .hunk_at(&current)
                        .map(|(entry, change)| crate::change::attachment_text(entry, change)),
                    AnchorState::None => self
                        .workspace
                        .selected_change(changes)
                        .map(|(entry, change)| crate::change::attachment_text(entry, change)),
                    AnchorState::Stale | AnchorState::Gone => None,
                }
            }
            Inspector::Checks => self
                .checks
                .get(self.workspace.check_selected)
                .map(|check| check.attachment_text(self.edit_serial)),
            Inspector::Processes => None,
            Inspector::File => self
                .workspace
                .file_view
                .as_ref()
                .map(|view| match view.line {
                    Some(line) => format!("{}:{line}", view.path),
                    None => view.path.clone(),
                }),
            Inspector::Preview => self.preview_capture.as_ref().map(preview_outline),
            Inspector::Review => None,
            Inspector::Row => {
                let index = self.workspace.inspected()?;
                let row = self.transcript.rows().get(index)?;
                Some(attachment_reference(index, row))
            }
        }
    }

    /// Stat-check the showing document for an external change, throttled.
    ///
    /// The run loop calls this each pass; at most one `stat` a second per
    /// view, and only a newly-stale result asks for a redraw.
    pub(crate) fn poll_active_file_stale(&mut self) -> bool {
        if self.workspace.inspector != Inspector::File {
            return false;
        }
        let now = Instant::now();
        if self
            .file_check_at
            .is_some_and(|checked| now.duration_since(checked) < Duration::from_secs(1))
        {
            return false;
        }
        self.file_check_at = Some(now);
        let Some(mut view) = self.workspace.file_view.clone() else {
            return false;
        };
        let was_stale = view.stale;
        if !view.poll_stale(Path::new(&self.status.cwd)) {
            return false;
        }
        self.workspace.store_file_view(view);
        !was_stale
    }

    /// Reload the showing document from disk, keeping scroll and search.
    pub fn refresh_active_file(&mut self) -> bool {
        if !self.workspace.open || self.workspace.inspector != Inspector::File {
            self.transcript
                .push_notice("open a file first; refresh reloads the showing document");
            return false;
        }
        let Some(mut view) = self.workspace.file_view.clone() else {
            return false;
        };
        if view.loading {
            return true;
        }
        let path = view.path.clone();
        let preserve = Some((view.scroll, view.search.clone(), view.case_sensitive));
        let prior_revision = view.revision.clone();
        let prior_problem = view.problem.clone();
        let line = view.line;
        view.loading = true;
        self.workspace.store_file_view(view);
        self.spawn_file_load(
            path.clone(),
            &path,
            line,
            preserve,
            RefreshOutcome::Refresh {
                prior_revision,
                prior_problem,
            },
        );
        self.transcript.push_notice(format!("reloading {path}"));
        true
    }

    /// Start a background load for one document tab.
    ///
    /// The generation names the newest request for the path: spawning again
    /// replaces the job, so a superseded answer is dropped by the channel
    /// closing under it rather than painted over the fresher read.
    fn spawn_file_load(
        &mut self,
        key: String,
        raw: &str,
        line: Option<usize>,
        preserve: Option<(usize, String, bool)>,
        outcome: RefreshOutcome,
    ) {
        self.file_generation += 1;
        let job = crate::file_view::spawn(
            self.file_generation,
            PathBuf::from(&self.status.cwd),
            raw.to_owned(),
            line,
        );
        let (refresh, prior_revision, prior_problem) = match outcome {
            RefreshOutcome::Open => (false, String::new(), None),
            RefreshOutcome::Refresh {
                prior_revision,
                prior_problem,
            } => (true, prior_revision, prior_problem),
        };
        self.file_jobs.insert(
            key,
            FileLoad {
                job,
                preserve,
                refresh,
                prior_revision,
                prior_problem,
            },
        );
    }

    /// Apply any finished document loads, dropping superseded answers.
    pub(crate) fn poll_file(&mut self) -> bool {
        let keys: Vec<String> = self.file_jobs.keys().cloned().collect();
        let mut changed = false;
        for key in keys {
            let arrived = self
                .file_jobs
                .get(&key)
                .and_then(|load| load.job.try_recv());
            let Some(mut view) = arrived else {
                continue;
            };
            let Some(load) = self.file_jobs.remove(&key) else {
                continue;
            };
            changed = true;
            // A superseded load's receiver was dropped when its job was
            // replaced in the map, so whatever arrives here is the newest
            // read for its path. A closed tab drops its answer below.
            let _ = load.job.generation;
            let still_open = self.workspace.tabs.iter().any(
                |tab| matches!(tab, crate::workspace::InspectorTab::File { path } if *path == key),
            );
            if !still_open {
                continue;
            }
            if let Some((scroll, search, case_sensitive)) = &load.preserve {
                view.scroll = (*scroll).min(view.lines.len().saturating_sub(1));
                view.search = search.clone();
                view.case_sensitive = *case_sensitive;
                view.recompute_search();
                view.anchor_pending = false;
            }
            if load.refresh {
                let path = view.path.clone();
                if view.revision != load.prior_revision || view.problem != load.prior_problem {
                    self.transcript
                        .push_notice(format!("reloaded {path}; the file changed on disk"));
                } else {
                    self.transcript.push_notice(format!("{path} is unchanged"));
                }
            }
            self.workspace.store_file_view(view);
        }
        changed
    }

    /// Wait for every document load in flight to land, or `timeout` to pass.
    ///
    /// A host with no frame loop (tests) uses this; the terminal loop polls
    /// instead, so a key press never waits on disk.
    pub fn wait_for_file(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.poll_file();
            if self.file_jobs.is_empty() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Start editing the showing document's search text.
    pub fn begin_file_search(&mut self) {
        if !self.workspace.open || self.workspace.inspector != Inspector::File {
            self.transcript
                .push_notice("open a file first; search runs inside the showing document");
            return;
        }
        if self.workspace.file_view.is_none() {
            return;
        }
        self.file_search = true;
        self.completion = None;
        self.arguments = None;
    }

    /// Whether a document search is being typed.
    #[must_use]
    pub fn file_searching(&self) -> bool {
        self.file_search
    }

    /// The keys a document search owns while it is being typed.
    pub(super) fn file_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.file_search = false,
            KeyCode::Enter => {
                if let Some(view) = self.workspace.file_view.as_mut() {
                    view.cycle_search(true);
                }
                self.sync_active_file_view();
            }
            KeyCode::BackTab => {
                if let Some(view) = self.workspace.file_view.as_mut() {
                    view.case_sensitive = !view.case_sensitive;
                    let query = view.search.clone();
                    let sensitive = view.case_sensitive;
                    view.set_search(&query, sensitive);
                }
                self.sync_active_file_view();
            }
            KeyCode::Backspace => {
                if let Some(view) = self.workspace.file_view.as_mut() {
                    view.search.pop();
                    let query = view.search.clone();
                    let sensitive = view.case_sensitive;
                    view.set_search(&query, sensitive);
                }
                self.sync_active_file_view();
            }
            KeyCode::Up | KeyCode::Down => {
                if let Some(view) = self.workspace.file_view.as_mut() {
                    view.cycle_search(key.code == KeyCode::Down);
                }
                self.sync_active_file_view();
            }
            KeyCode::Char(character)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                if let Some(view) = self.workspace.file_view.as_mut() {
                    view.search.push(character);
                    let query = view.search.clone();
                    let sensitive = view.case_sensitive;
                    view.set_search(&query, sensitive);
                }
                self.sync_active_file_view();
            }
            _ => {}
        }
    }

    /// Copy the showing document back into its tab's stored view.
    fn sync_active_file_view(&mut self) {
        if let Some(view) = self.workspace.file_view.clone() {
            self.workspace.store_file_view(view);
        }
    }

    /// The splitter kinds the last drawn layout offers, widest regions first.
    fn available_splitters(&self) -> Vec<SplitterKind> {
        if !self.workspace.open || self.workspace.maximized {
            return Vec::new();
        }
        let layout = if self.hit.splitters.is_empty() {
            let body = self.hit.body.unwrap_or(ratatui::layout::Rect::new(
                0,
                0,
                self.viewport.0,
                self.viewport.1,
            ));
            self.workspace.solve_layout(body)
        } else {
            // The kind order below is the order Tab walks them; the Rects in
            // the hit map are only consulted for their kinds here.
            let mut kinds: Vec<SplitterKind> =
                self.hit.splitters.iter().map(|(kind, _)| *kind).collect();
            kinds.dedup();
            return [
                SplitterKind::Rail,
                SplitterKind::Inspector,
                SplitterKind::Dock,
            ]
            .into_iter()
            .filter(|kind| kinds.contains(kind))
            .collect();
        };
        [
            SplitterKind::Rail,
            SplitterKind::Inspector,
            SplitterKind::Dock,
        ]
        .into_iter()
        .filter(|kind| {
            layout
                .splitters
                .iter()
                .any(|splitter| splitter.between == *kind)
        })
        .collect()
    }

    /// The sizes a resize starts from, so Esc can put every one back.
    fn resize_snapshot(&self) -> ResizeCapture {
        ResizeCapture {
            kind: SplitterKind::Inspector,
            rail_width: self.workspace.rail_width,
            inspector_percent: self.workspace.inspector_percent,
            dock_height: self.workspace.dock_height,
        }
    }

    /// Begin resizing the splitter beside the focused pane.
    ///
    /// With the conversation focused, the inspector boundary is the one a
    /// keyboard user most often wants; Tab inside the mode walks to the
    /// others. The mode itself is only a capture: the sizes move live, Enter
    /// keeps them and Esc restores the snapshot.
    pub fn begin_keyboard_resize(&mut self) {
        if !self.workspace.open {
            return;
        }
        let available = self.available_splitters();
        if available.is_empty() {
            self.transcript
                .push_notice("no splitter to resize at this size");
            return;
        }
        let preferred = match self.workspace.focus {
            Pane::Rail => SplitterKind::Rail,
            Pane::Inspector => SplitterKind::Inspector,
            Pane::Dock => SplitterKind::Dock,
            Pane::Conversation => SplitterKind::Inspector,
        };
        let kind = if available.contains(&preferred) {
            preferred
        } else {
            available[0]
        };
        let mut capture = self.resize_snapshot();
        capture.kind = kind;
        self.resize_capture = Some(capture);
    }

    /// Keep the sizes a resize in flight has reached.
    pub fn commit_resize(&mut self) {
        self.resize_capture = None;
    }

    /// Put the sizes a cancelled resize started from back.
    pub fn cancel_resize(&mut self) {
        if let Some(capture) = self.resize_capture.take() {
            self.workspace.resize_rail(capture.rail_width);
            self.workspace
                .resize_inspector_percent(capture.inspector_percent);
            self.workspace.resize_dock(capture.dock_height);
        }
    }

    /// Whether a splitter resize is in flight.
    #[must_use]
    pub fn resizing(&self) -> bool {
        self.resize_capture.is_some()
    }

    /// Walk a keyboard resize to its next or previous splitter.
    fn cycle_resize(&mut self, forward: bool) {
        let Some(capture) = self.resize_capture else {
            return;
        };
        let available = self.available_splitters();
        if available.len() < 2 || !available.contains(&capture.kind) {
            return;
        }
        let index = available
            .iter()
            .position(|kind| *kind == capture.kind)
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % available.len()
        } else if index == 0 {
            available.len() - 1
        } else {
            index - 1
        };
        if let Some(capture) = self.resize_capture.as_mut() {
            capture.kind = available[next];
        }
    }

    /// The keys a resize in flight owns; everything else is ignored.
    pub(super) fn resize_capture_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.cancel_resize(),
            KeyCode::Enter | KeyCode::F(2) => self.commit_resize(),
            KeyCode::Tab => self.cycle_resize(true),
            KeyCode::BackTab => self.cycle_resize(false),
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
                let Some(capture) = self.resize_capture else {
                    return;
                };
                match capture.kind {
                    SplitterKind::Rail => match key.code {
                        KeyCode::Left => self.workspace.adjust_rail(-1),
                        KeyCode::Right => self.workspace.adjust_rail(1),
                        _ => {}
                    },
                    SplitterKind::Inspector => match key.code {
                        // Left moves the boundary left, widening the inspector.
                        KeyCode::Left => self.workspace.adjust_inspector_percent(1),
                        KeyCode::Right => self.workspace.adjust_inspector_percent(-1),
                        _ => {}
                    },
                    SplitterKind::Dock => match key.code {
                        KeyCode::Up => self.workspace.adjust_dock_height(1),
                        KeyCode::Down => self.workspace.adjust_dock_height(-1),
                        _ => {}
                    },
                }
            }
            _ => {}
        }
    }

    /// Move the splitter a pointer drag captured to a new cell.
    pub fn drag_splitter_to(&mut self, column: u16, row: u16) -> bool {
        let Some(capture) = self.resize_capture else {
            return false;
        };
        let Some(body) = self.hit.body else {
            return false;
        };
        self.workspace.resize_at(capture.kind, body, column, row);
        true
    }

    /// End a pointer drag where the button came up, inside or outside.
    pub fn release_splitter(&mut self) -> bool {
        self.resize_capture.take().is_some()
    }

    /// The splitter whose drawn area owns a cell, when the workspace shows one.
    fn splitter_at(&self, column: u16, row: u16) -> Option<SplitterKind> {
        if !self.workspace.open || self.workspace.maximized || self.modal.is_some() {
            return None;
        }
        self.hit
            .splitters
            .iter()
            .find(|(_, area)| contains(*area, column, row))
            .map(|(kind, _)| *kind)
    }

    /// Save the selection, pin, scroll and scope of the session being left.
    ///
    /// The in-memory copy serves switches inside this process; the store copy
    /// is what a restart reads. A failed write is reported once and never
    /// blocks the switch. The tree digest is left for [`Self::remember_for_exit`]:
    /// a rail switch must not wait on `git status`.
    pub(crate) fn remember_workspace(&mut self) {
        self.save_workspace(None);
    }

    /// Save the view one last time, with the digest a resume compares.
    ///
    /// Only the exit path pays for the two `git` calls; a crash before this
    /// point leaves the tree digest unset, so the resume stays silent rather
    /// than claiming the tree was unchanged.
    pub(crate) fn remember_for_exit(&mut self) {
        let tree = tree_stamp(&self.status.cwd);
        self.save_workspace(tree);
    }

    pub(super) fn save_workspace(&mut self, tree: Option<String>) {
        let Some(id) = self.session_id().map(str::to_owned) else {
            return;
        };
        let snapshot = WorkspaceSnapshot {
            open: self.workspace.open,
            anchor: self.workspace.anchor.clone(),
            selected: self.workspace.selected,
            pinned: self.workspace.pinned,
            inspector: self.workspace.inspector,
            scope: self.workspace.scope,
            expanded: self.workspace.expanded.clone(),
            file: self.workspace.file,
            hunk: self.workspace.hunk,
            change_scroll: self.workspace.scroll,
            transcript_scroll: self.scroll.offset(),
            focus: self.workspace.focus,
            rail_collapsed: self.workspace.rail_collapsed,
            rail_width: self.workspace.rail_width,
            inspector_percent: self.workspace.inspector_percent,
            dock_height: self.workspace.dock_height,
            dock_open: self.workspace.dock_open,
            dock_tab: self.workspace.dock_tab,
            inspector_open: self.workspace.inspector_open,
            maximized: self.workspace.maximized,
            max_conversation_width: self.workspace.max_conversation_width,
            inspector_tabs: self
                .workspace
                .tabs
                .iter()
                .map(|tab| tab.descriptor())
                .collect(),
            active_inspector_tab: self.workspace.active_tab_index(),
            rail_mode: self.workspace.rail_mode,
            pinned_mode: self.pinned_mode,
        };
        let duo_active = self.planner.is_live()
            || self.planner.goal().is_some()
            || self.duo_budget.is_some()
            || !self.planner.decisions().all().is_empty();
        let view = SavedView {
            snapshot: snapshot.clone(),
            check: self
                .checks
                .last()
                .map(|check| (check.command.clone(), check.exit.word())),
            revision: self.changes.as_ref().map(ChangeSet::revision),
            tree,
            planner_sleep: self.planner.sleep_reason(),
            duo_recap: duo_active.then(|| self.duo_recap()),
        };
        let mut failure = None;
        if let (Some(store), Some(session)) = (&self.sessions, self.session.as_ref())
            && let Err(error) = store.save_view(session, &view.to_json().to_string())
        {
            failure = Some(error.to_string());
        }
        if let Some(error) = failure
            && !self.view_warned
        {
            self.view_warned = true;
            self.transcript.push_notice(format!(
                "warning: the view will not be restored after a restart: {error}"
            ));
        }
        if self.workspace_memory.len() >= WORKSPACE_MEMORY
            && !self.workspace_memory.contains_key(&id)
            && let Some(oldest) = self.workspace_memory.keys().next().cloned()
        {
            self.workspace_memory.remove(&oldest);
            self.sleep_memory.remove(&oldest);
        }
        self.sleep_memory
            .insert(id.clone(), self.planner.sleep_reason());
        self.workspace_memory.insert(id, snapshot);
    }

    /// Put a returning session's selection and pin back.
    ///
    /// An in-process switch uses the copy made on the way out. A restart has no
    /// such copy, so it reads the view saved beside the session; a session
    /// without one opens exactly as it does today.
    ///
    /// The change view is re-collected rather than reused: the pinned anchor
    /// is matched against fresh bytes, so a hunk that moved reports `moved`
    /// and one that changed reports `stale` instead of pointing elsewhere.
    pub(super) fn restore_workspace(&mut self, id: &str) {
        let saved = self
            .workspace_memory
            .get(id)
            .cloned()
            .map(|snapshot| {
                let sleep = self.sleep_memory.get(id).cloned().flatten();
                (snapshot, sleep, None)
            })
            .or_else(|| {
                let store = self.sessions.as_ref()?;
                let payload = store.load_view(&SessionId::from_text(id)).ok().flatten()?;
                let value: serde_json::Value = serde_json::from_str(&payload).ok()?;
                let view = SavedView::parse(&value)?;
                Some((view.snapshot, view.planner_sleep, view.duo_recap))
            });
        let Some((snapshot, planner_sleep, duo_recap)) = saved else {
            return;
        };
        if let Some(reason) = planner_sleep.clone() {
            self.planner.sleep(reason);
        }
        if let Some(recap) = duo_recap {
            self.transcript
                .push_notice(format!("recap while you were away:\n{recap}"));
        }
        self.sleep_memory.insert(id.to_owned(), planner_sleep);
        self.workspace_memory
            .insert(id.to_owned(), snapshot.clone());
        self.workspace.open = snapshot.open;
        self.workspace.anchor = snapshot.anchor;
        self.workspace.selected = snapshot.selected;
        self.workspace.pinned = snapshot.pinned;
        self.workspace.inspector = snapshot.inspector;
        self.workspace.scope = snapshot.scope;
        self.workspace.expanded = snapshot.expanded;
        self.workspace.file = snapshot.file;
        self.workspace.hunk = snapshot.hunk;
        self.workspace.scroll = snapshot.change_scroll;
        self.workspace.focus = snapshot.focus;
        self.workspace.rail_mode = snapshot.rail_mode;
        self.workspace.rail_filter.clear();
        self.workspace.rail_files.clear();
        self.rail_filtering = false;
        self.workspace.rail_collapsed = snapshot.rail_collapsed;
        self.workspace.resize_rail(snapshot.rail_width);
        self.workspace
            .resize_inspector_percent(snapshot.inspector_percent);
        self.workspace.resize_dock(snapshot.dock_height);
        self.workspace.dock_open = snapshot.dock_open;
        self.workspace.dock_tab = snapshot.dock_tab;
        self.workspace.inspector_open = snapshot.inspector_open;
        self.workspace.maximized = snapshot.maximized;
        self.workspace.max_conversation_width = snapshot.max_conversation_width;
        if self.workspace.focus == Pane::Dock && !self.workspace.dock_open {
            self.workspace.focus = Pane::Conversation;
        }
        // Tab descriptors carry paths, never lines: rebuild the strip, then
        // re-read each document through the same root check an open uses, so
        // a file deleted or replaced while away shows its current state.
        self.workspace.file_tabs.clear();
        self.workspace.closed_file_tabs.clear();
        self.workspace
            .restore_tabs(&snapshot.inspector_tabs, snapshot.active_inspector_tab);
        let document_paths: Vec<String> = self
            .workspace
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                crate::workspace::InspectorTab::File { path } => Some(path.clone()),
                _ => None,
            })
            .collect();
        for path in document_paths {
            let view = crate::file_view::load(Path::new(&self.status.cwd), &path, None);
            self.workspace.store_file_view(view);
        }
        if self
            .config
            .as_ref()
            .is_some_and(|config| config.workspace.restore_layout == Some(false))
        {
            // The person asked for the file's layout, not this session's:
            // sizes come back from `[ui.workspace]`, focus and dock fold,
            // and the selection, pin and scroll above still restore.
            let workspace_config = self
                .config
                .as_ref()
                .expect("checked above")
                .workspace
                .clone();
            self.apply_ui_workspace(&workspace_config);
            self.workspace.focus = Pane::Conversation;
            self.workspace.dock_open = false;
            self.workspace.maximized = false;
        }
        if self.restore_mode_pin
            && let Some(pin) = snapshot.pinned_mode
        {
            let effective = self.constrain_mode(pin);
            self.pinned_mode = Some(effective);
            if effective != pin {
                self.transcript.push_notice(format!(
                    "policy caps the restored approval mode at {}",
                    effective.label()
                ));
            }
            if self.status.mode != effective {
                self.status.mode = effective;
                self.pending_mode = Some(effective);
                self.transcript.push_notice(format!(
                    "restored pinned approval mode: {}; /manual overrides it",
                    effective.label()
                ));
            }
        }
        self.file_search = false;
        if self.workspace.rail_mode == RailMode::Files {
            self.load_rail_files();
            self.workspace.select_visible_rail();
        }
        self.resize_capture = None;
        self.workspace.clamp(self.transcript.rows().len());
        self.scroll.restore(snapshot.transcript_scroll);
        if self.workspace.inspector == Inspector::Changes {
            self.inspect(snapshot.scope);
        }
    }

    /// Say what the stored session last did and what this restart restored.
    ///
    /// Every line is a stored fact: the last journaled turn, the newest check
    /// that was recorded before the restart, and whether the tree moved while
    /// Niki was closed. Nothing here claims a check is still fresh; the check
    /// line says to re-run it, and the ordinary `stale` badge takes over once
    /// the checks pane has a new result.
    pub(super) fn resume_notice(&mut self, id: &str) {
        let session = SessionId::from_text(id);
        let Some(store) = self.sessions.as_ref() else {
            return;
        };
        let events = store.events(&session).unwrap_or_default();
        let view = store
            .load_view(&session)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<serde_json::Value>(&payload).ok())
            .and_then(|value| SavedView::parse(&value));
        let last_turn = events.iter().map(|event| event.turn).max();
        let stop = events
            .iter()
            .rev()
            .find(|event| event.kind == "turn_end")
            .and_then(|event| serde_json::from_str::<serde_json::Value>(&event.payload).ok())
            .and_then(|payload| payload.get("reason")?.as_str().map(str::to_owned));
        let stamp = tree_stamp(&self.status.cwd);
        let current_revision = self.changes.as_ref().map(ChangeSet::revision);
        let mut notices = Vec::new();
        if let Some(turn) = last_turn {
            let stopped = match stop.as_deref() {
                Some("end_turn") => " · finished".to_owned(),
                Some("cancelled") => " · cancelled".to_owned(),
                Some("error") => " · failed".to_owned(),
                Some(other) => format!(" · {other}"),
                None => String::new(),
            };
            notices.push(format!("left after turn {turn}{stopped}"));
        }
        if let Some(view) = &view {
            if let Some((command, word)) = &view.check {
                let stale = view
                    .revision
                    .as_ref()
                    .zip(current_revision.as_ref())
                    .is_some_and(|(saved, now)| saved != now);
                let state = if stale {
                    "stale: the tree changed since that check"
                } else {
                    "recorded before this restart; re-run to confirm"
                };
                notices.push(format!("last check: {command} · {word} · {state}"));
            }
            if let (Some(saved), Some(now)) = (view.tree.as_ref(), stamp.as_ref()) {
                notices.push(if saved == now {
                    "the tree is unchanged since you left".to_owned()
                } else {
                    "the tree changed since you left".to_owned()
                });
            }
        }
        if let Some(anchor) = &self.workspace.anchor {
            notices.push(format!(
                "pinned {} is open from last time",
                anchor.range_label()
            ));
        }
        for notice in notices {
            self.transcript.push_notice(notice);
        }
    }

    /// Enter on the rail: open the selected session, or say why it cannot.
    pub(super) fn activate_rail(&mut self) -> Option<Command> {
        if self.workspace.rail_mode == RailMode::Files {
            match self.workspace.rail_cursor_row() {
                Some(crate::workspace::RailRow::Dir { path, .. }) => {
                    self.workspace.toggle_rail_dir(&path);
                }
                Some(crate::workspace::RailRow::File { path, .. }) => {
                    self.open_file(&path, None);
                }
                _ => {
                    self.transcript.push_notice("no indexed file is selected");
                }
            }
            return None;
        }
        let entry = self
            .workspace
            .rail
            .get(self.workspace.rail_selected)
            .cloned()?;
        if self.session_id() == Some(entry.id.as_str()) {
            self.transcript
                .push_notice("this is the session you are in");
            return None;
        }
        if !same_root(&entry.cwd, &self.status.cwd) {
            self.transcript.push_notice(format!(
                "{} is rooted at {}; run `niki --root {}` to open it",
                entry.title, entry.cwd, entry.cwd
            ));
            return None;
        }
        self.resume(Some(&entry.id))
    }

    /// Ctrl+X on the rail: fold the attention marker without answering it.
    pub(super) fn dismiss_attention(&mut self) {
        let Some(entry) = self
            .workspace
            .rail
            .get(self.workspace.rail_selected)
            .cloned()
        else {
            return;
        };
        let Some(key) = entry.state.attention_key() else {
            self.transcript
                .push_notice("this session has no attention marker");
            return;
        };
        let marker = format!("{}:{}", entry.id, key);
        if !self.dismissed_attention.insert(marker) {
            return;
        }
        if let Some(row) = self
            .workspace
            .rail
            .iter_mut()
            .find(|row| row.id == entry.id)
        {
            row.state = RailState::Hidden;
        }
        self.transcript.push_notice(format!(
            "hid the attention marker for {}; the request is still pending",
            entry.title
        ));
    }

    /// Move the conversation or rail cursor, keeping the composer untouched.
    pub fn workspace_move(&mut self, delta: isize) {
        if !self.workspace.open {
            return;
        }
        match self.workspace.focus {
            Pane::Rail => {
                self.workspace.move_rail(delta);
            }
            Pane::Inspector if self.workspace.inspector == Inspector::Changes => {
                if let Some(changes) = self.changes.as_ref() {
                    if changes.scope == Scope::AllFiles {
                        self.workspace.move_all(delta, changes);
                    } else {
                        self.workspace.move_change(delta, changes);
                    }
                }
            }
            Pane::Inspector if self.workspace.inspector == Inspector::Checks => {
                self.workspace.move_check(delta, self.checks.len());
            }
            Pane::Inspector if self.workspace.inspector == Inspector::Processes => {
                let listed = self.process_list().len();
                self.workspace.move_process(delta, listed);
            }
            Pane::Inspector if self.workspace.inspector == Inspector::File => {
                self.scroll_file(delta);
            }
            Pane::Inspector if self.workspace.inspector == Inspector::Review => {
                self.scroll_review(delta);
            }
            Pane::Dock => match self.workspace.dock_tab {
                DockTab::Checks => {
                    self.workspace.move_check(delta, self.checks.len());
                }
                DockTab::Processes => {
                    let listed = self.process_list().len();
                    self.workspace.move_process(delta, listed);
                }
                DockTab::Timeline => {
                    let rows = self.transcript.rows().len();
                    self.workspace.move_selection(delta, rows);
                }
            },
            Pane::Conversation | Pane::Inspector => {
                let rows = self.transcript.rows().len();
                self.workspace.move_selection(delta, rows);
            }
        }
    }

    /// Show the change view, opening the workspace and collecting its scope.
    ///
    /// The collection runs on its own thread, so this answers while a turn is
    /// running; the inspector repaints when the answer arrives.
    pub fn inspect_changes(&mut self) {
        if !self.workspace.open {
            let rows = self.transcript.rows().len();
            self.workspace.open(rows);
            self.workspace.rail = self.rail_entries();
        }
        self.workspace.show_changes(self.workspace.scope);
        self.inspect(self.workspace.scope);
    }

    /// Switch the change view to the next scope.
    pub fn cycle_scope(&mut self) {
        if !self.workspace.open || self.workspace.inspector != Inspector::Changes {
            return;
        }
        self.workspace.scope = self.workspace.scope.next();
        self.workspace.show_changes(self.workspace.scope);
        self.inspect(self.workspace.scope);
    }

    /// Open the inspector on the selected row, or refresh the change view.
    ///
    /// In the all-files scope the refresh is also the expansion request: the
    /// selected path is the one whose hunks the next collection reads.
    pub fn inspect_selected(&mut self) {
        if !self.workspace.open {
            return;
        }
        if self.workspace.inspector == Inspector::Changes {
            if self.workspace.scope == Scope::AllFiles
                && let Some(changes) = self.changes.as_ref()
                && let Some(entry) = changes.entries.get(self.workspace.file)
            {
                self.workspace.expanded = Some(entry.path.clone());
            }
            self.inspect(self.workspace.scope);
            return;
        }
        if self.workspace.inspector == Inspector::Checks {
            self.transcript
                .push_notice("checks need no inspect step; f9 attaches the selected one");
            return;
        }
        if self.workspace.inspector == Inspector::Processes {
            self.transcript
                .push_notice("ctrl+x stops the selected process; f9 does not attach it");
            return;
        }
        if self.workspace.inspector == Inspector::File {
            self.transcript
                .push_notice("the file is already open; f9 puts its path and line in the draft");
            return;
        }
        if self.workspace.inspector == Inspector::Preview {
            self.transcript.push_notice(
                "the preview is already open; /preview attach puts its outline in the draft",
            );
            return;
        }
        if self.workspace.inspector == Inspector::Review {
            self.transcript
                .push_notice("the review is already open; /review <path> writes it to a file");
            return;
        }
        if self.workspace.selected.is_none() {
            self.transcript
                .push_notice("select a transcript row with up or down first");
            return;
        }
        self.workspace.show_row();
    }

    /// Pin the selected row or hunk so new output cannot pull it away.
    pub fn pin_selected(&mut self) {
        if !self.workspace.open {
            return;
        }
        if matches!(
            self.workspace.inspector,
            Inspector::Checks | Inspector::Processes
        ) {
            self.transcript
                .push_notice("checks and processes are already pinned evidence");
            return;
        }
        if self.workspace.inspector == Inspector::File {
            self.transcript
                .push_notice("a file view stays where it is; new output does not move it");
            return;
        }
        if self.workspace.inspector == Inspector::Preview {
            self.transcript
                .push_notice("the preview stays on its capture; f9 attaches the outline");
            return;
        }
        if self.workspace.inspector == Inspector::Review {
            self.transcript
                .push_notice("the review is a summary; pin from the changes tab");
            return;
        }
        if self.workspace.inspector == Inspector::Changes {
            if self.all_files_unexpanded() {
                self.transcript
                    .push_notice("f7 expands the selected file first");
                return;
            }
            let Some(changes) = self.changes.as_ref() else {
                self.transcript
                    .push_notice("no change view yet; f4 collects one");
                return;
            };
            match self.workspace.pin_hunk(changes) {
                Some(anchor) => self
                    .transcript
                    .push_notice(format!("pinned {}", anchor.range_label())),
                None => self
                    .transcript
                    .push_notice("select a hunk with up or down first"),
            }
            return;
        }
        let Some(index) = self.workspace.selected else {
            self.transcript
                .push_notice("select a transcript row with up or down first");
            return;
        };
        self.workspace.pinned = Some(index);
        self.workspace.show_row();
    }

    /// Put the inspected row's or hunk's reference in the draft, at the caret.
    ///
    /// A reference is visible and editable, so a correction typed after it
    /// reaches the model with the evidence it names. A pinned hunk wins over
    /// the cursor: the comment stays on the lines the person pinned, and a
    /// stale pin is refused rather than moved to a different hunk.
    pub fn attach_selected(&mut self) {
        if !self.workspace.open {
            return;
        }
        if self.workspace.inspector == Inspector::Changes {
            self.attach_change();
            return;
        }
        if self.workspace.focus == Pane::Dock {
            match self.workspace.dock_tab {
                DockTab::Checks => {
                    self.attach_check();
                    return;
                }
                DockTab::Processes => {
                    self.transcript.push_notice(
                        "the processes dock has no attachment; ctrl+x stops the selection",
                    );
                    return;
                }
                DockTab::Timeline => {}
            }
        }
        if self.workspace.inspector == Inspector::Checks {
            self.attach_check();
            return;
        }
        if self.workspace.inspector == Inspector::Processes {
            self.transcript
                .push_notice("the processes pane has no attachment; ctrl+x stops the selection");
            return;
        }
        if self.workspace.inspector == Inspector::File {
            let Some(view) = self.workspace.file_view.as_ref() else {
                return;
            };
            let reference = match view.line {
                Some(line) => format!("{}:{line} ", view.path),
                None => format!("{} ", view.path),
            };
            self.attach_text(reference);
            return;
        }
        if self.workspace.inspector == Inspector::Preview {
            self.attach_preview();
            return;
        }
        if self.workspace.inspector == Inspector::Review {
            self.transcript
                .push_notice("the review tab is read-only; /review <path> writes the summary");
            return;
        }
        let Some(index) = self.workspace.inspected() else {
            self.transcript
                .push_notice("select a transcript row with up or down first");
            return;
        };
        let Some(row) = self.transcript.rows().get(index) else {
            return;
        };
        let reference = attachment_reference(index, row);
        self.attach_text(reference);
    }

    /// Insert one attached reference and remember it for the receipt.
    pub(super) fn attach_text(&mut self, text: String) {
        let label = text.lines().next().unwrap_or_default().to_owned();
        let lines = text.lines().count();
        let chars = text.chars().count();
        self.composer.insert_str(&text);
        self.history.reset();
        self.refresh_completion();
        self.evidence.push(Evidence {
            text,
            label,
            lines,
            chars,
            revision: self.edit_serial,
        });
    }

    /// Attach the pinned hunk, or the selected one when nothing is pinned.
    pub(super) fn attach_change(&mut self) {
        if self.all_files_unexpanded() {
            self.transcript
                .push_notice("f7 expands the selected file first");
            return;
        }
        let Some(changes) = self.changes.as_ref() else {
            self.transcript
                .push_notice("no change view yet; f4 collects one");
            return;
        };
        let reference = match self.workspace.anchor_state(changes) {
            AnchorState::Fresh(anchor) => {
                let Some((entry, change)) = changes.hunk_at(&anchor) else {
                    self.transcript.push_notice(format!(
                        "the pinned hunk at {} is gone; f8 re-pins the selection",
                        anchor.range_label()
                    ));
                    return;
                };
                change::attachment_text(entry, change)
            }
            AnchorState::Moved(current) => {
                let pinned = self.workspace.anchor.as_ref().expect("moved has an anchor");
                let Some((entry, change)) = changes.hunk_at(&current) else {
                    self.transcript.push_notice(format!(
                        "the pinned hunk at {} is gone; f8 re-pins the selection",
                        pinned.range_label()
                    ));
                    return;
                };
                // The comment keeps its own words but names both ranges, so a
                // moved hunk is offered rather than silently retargeted.
                format!(
                    "[moved from {} to {}]\n{}",
                    pinned.range_label(),
                    current.range_label(),
                    change::attachment_text(entry, change)
                )
            }
            AnchorState::Stale => {
                let anchor = self.workspace.anchor.as_ref().expect("stale has an anchor");
                self.transcript.push_notice(format!(
                    "the pinned hunk at {} changed; f8 re-pins the selection",
                    anchor.range_label()
                ));
                return;
            }
            AnchorState::Gone => {
                let anchor = self.workspace.anchor.as_ref().expect("gone has an anchor");
                self.transcript.push_notice(format!(
                    "{} is no longer in this view; f3 switches to the working tree",
                    anchor.path
                ));
                return;
            }
            AnchorState::None => {
                let Some((entry, change)) = self.workspace.selected_change(changes) else {
                    self.transcript
                        .push_notice("select a hunk with up or down first");
                    return;
                };
                change::attachment_text(entry, change)
            }
        };
        self.attach_text(reference);
    }

    /// Open the receipt for the draft as it stands.
    ///
    /// Only items whose exact text is still in the draft are listed, so an
    /// edited or deleted reference simply stops appearing. The facts name the
    /// limits too: token counts are a rough local estimate and provider-managed
    /// context is not visible here.
    pub fn open_receipt(&mut self) {
        let text = self.composer.text().to_owned();
        let mut items = Vec::new();
        let mut references = 0;
        for evidence in &self.evidence {
            if !text.contains(&evidence.text) {
                continue;
            }
            references += 1;
            items.push(ReceiptItem {
                label: evidence.label.clone(),
                detail: format!(
                    "{} · {} · edit {}",
                    plural(evidence.lines, "line"),
                    plural(evidence.chars, "char"),
                    evidence.revision
                ),
                preview: evidence.text.lines().take(40).map(str::to_owned).collect(),
                target: ReceiptTarget::Text(evidence.text.clone()),
            });
        }
        let mut images = 0;
        for attached in &self.images {
            let chip = image_chip(attached.number, &attached.image.name);
            if !text.contains(&chip) {
                continue;
            }
            images += 1;
            let image = &attached.image;
            items.push(ReceiptItem {
                label: chip.clone(),
                detail: format!(
                    "{}×{} {} · {}",
                    image.width,
                    image.height,
                    image.media_type.extension(),
                    human_bytes(image.byte_size())
                ),
                preview: Vec::new(),
                target: ReceiptTarget::Image(chip),
            });
        }
        let chars = text.chars().count();
        let lines = text.lines().count();
        let mut facts = vec![
            format!(
                "next request: {} · {} · about {} tokens (rough local estimate)",
                plural(lines, "line"),
                plural(chars, "char"),
                chars / 4
            ),
            format!(
                "attached: {} · {} (image bytes are sent beside the text)",
                plural(references, "reference"),
                plural(images, "image")
            ),
        ];
        let pinned = match self.workspace.anchor.as_ref() {
            Some(anchor) => {
                let state = self.changes.as_ref().map_or("not collected", |changes| {
                    self.workspace.anchor_state(changes).word()
                });
                format!("pinned: {} · {state}", anchor.range_label())
            }
            None => "pinned: nothing".to_owned(),
        };
        facts.push(pinned);
        facts.push(format!("model: {}", self.status.model));
        facts.push(
            "not shown: provider-managed context, tool schemas and the system prompt".to_owned(),
        );
        self.modal = Some(Modal::Receipt(ReceiptModal::new(items, facts)));
    }

    /// Whether the all-files list is showing with nothing expanded, so there is
    /// no hunk to pin or attach yet.
    pub(super) fn all_files_unexpanded(&self) -> bool {
        self.changes.as_ref().is_some_and(|changes| {
            changes.scope == Scope::AllFiles
                && changes
                    .entries
                    .get(self.workspace.file)
                    .is_none_or(|entry| entry.hunks.is_empty())
        })
    }

    /// Scroll the review summary by `delta` lines.
    pub(super) fn scroll_review(&mut self, delta: isize) {
        let total = self.review_text().lines().count();
        self.workspace.scroll_changes(delta, total);
    }

    /// Scroll the change view by `delta` lines.
    pub(super) fn scroll_inspector(&mut self, delta: isize) {
        let split = self
            .hit
            .inspector
            .is_some_and(|area| area.width.saturating_sub(2) >= 88);
        let total = self.changes.as_ref().map_or(0, |changes| {
            if split {
                change::split_view_line_count(changes)
            } else {
                change::view_lines(changes).len()
            }
        });
        self.workspace.scroll_changes(delta, total);
    }

    /// Let the inspector own the body, or give it back.
    pub fn maximize_inspector(&mut self) {
        if !self.workspace.open {
            return;
        }
        self.workspace.maximized = !self.workspace.maximized;
        if self.workspace.maximized {
            self.workspace.inspector_open = true;
            self.workspace.focus = Pane::Inspector;
        }
    }

    /// Show the review summary tab, opening the workspace when it is closed.
    pub fn open_review(&mut self) {
        self.ensure_workspace_open();
        self.workspace.show_review();
    }

    /// Show the checks pane, opening the workspace when it is closed.
    pub fn open_checks(&mut self) {
        if !self.workspace.open {
            let rows = self.transcript.rows().len();
            self.workspace.open(rows);
            self.workspace.rail = self.rail_entries();
        }
        self.workspace.show_checks();
        self.workspace.move_check(0, self.checks.len());
    }

    /// Read `raw` and show it in the file inspector, opening the workspace
    /// when it is closed. `line` is 1-based.
    ///
    /// The file is read here, once; a path outside the workspace, a missing or
    /// binary file, or a directory opens the pane with the reason instead.
    pub fn open_file(&mut self, raw: &str, line: Option<usize>) {
        let root = Path::new(&self.status.cwd);
        let placeholder = crate::file_view::loading_view(root, raw, line);
        // Reopening without a named line is a return, not a restart: the
        // scroll and search the tab already had ride along with the load.
        let preserve = if line.is_none() {
            self.workspace
                .file_tabs
                .iter()
                .find(|stored| stored.path == placeholder.path)
                .or_else(|| {
                    self.workspace
                        .file_view
                        .as_ref()
                        .filter(|old| old.path == placeholder.path)
                })
                .map(|previous| {
                    (
                        previous.scroll,
                        previous.search.clone(),
                        previous.case_sensitive,
                    )
                })
        } else {
            None
        };
        if !self.workspace.open {
            let rows = self.transcript.rows().len();
            self.workspace.open(rows);
            self.workspace.rail = self.rail_entries();
        }
        self.file_search = false;
        self.workspace.maximized = false;
        let key = placeholder.path.clone();
        self.workspace.show_file(placeholder);
        self.spawn_file_load(key, raw, line, preserve, RefreshOutcome::Open);
    }

    /// Scroll the file inspector by `delta` lines.
    pub(super) fn scroll_file(&mut self, delta: isize) {
        if let Some(view) = self.workspace.file_view.as_mut() {
            view.scroll_by(delta);
        }
        self.sync_active_file_view();
    }

    /// Handle a left-button press at a terminal cell.
    ///
    /// A splitter starts a drag the following motion events continue; a tab
    /// label, rail row or pane border takes focus. A click on the transcript
    /// then keeps its older meaning: only a token naming a file in the
    /// workspace opens it, and anything else does nothing.
    pub fn click(&mut self, column: u16, row: u16) -> bool {
        if self.modal.is_some() || self.transcript_overlay.is_some() {
            return false;
        }
        if self.resize_capture.is_some() {
            return self.drag_splitter_to(column, row);
        }
        if self.workspace.open && !self.workspace.maximized {
            // The dock's tab labels sit on its top border, which is also the
            // dock splitter's row; the labels win there, and the rest of the
            // border still drags.
            if let Some((tab, _)) = self
                .hit
                .dock_tabs
                .iter()
                .find(|(_, area)| contains(*area, column, row))
                .copied()
            {
                self.workspace.select_dock(tab);
                self.workspace.focus = Pane::Dock;
                return true;
            }
            if let Some(kind) = self.splitter_at(column, row) {
                let mut capture = self.resize_snapshot();
                capture.kind = kind;
                self.resize_capture = Some(capture);
                return self.drag_splitter_to(column, row);
            }
            if let Some(area) = self.hit.rail
                && contains(area, column, row)
            {
                self.workspace.focus = Pane::Rail;
                // Walk the displayed rows the way the renderer draws them:
                // a shown filter takes one row, a session header one, a
                // session two (title and detail), a tree node one.
                let filter_row = usize::from(!self.workspace.rail_filter.is_empty());
                let inner_row = usize::from(
                    row.saturating_sub(area.y.saturating_add(1))
                        .saturating_sub(filter_row as u16),
                );
                let mut top = 0usize;
                for rail_row in self.workspace.rail_rows() {
                    let height = match &rail_row {
                        crate::workspace::RailRow::Session(_) => 2,
                        _ => 1,
                    };
                    if inner_row >= top && inner_row < top + height {
                        match rail_row {
                            crate::workspace::RailRow::Session(index) => {
                                self.workspace.rail_selected = index;
                            }
                            crate::workspace::RailRow::Dir { path, .. } => {
                                self.workspace.toggle_rail_dir(&path);
                            }
                            crate::workspace::RailRow::File { path, .. } => {
                                self.workspace.rail_cursor_path = Some(path);
                            }
                            crate::workspace::RailRow::Header(_) => {}
                        }
                        break;
                    }
                    top += height;
                }
                return true;
            }
            if let Some(area) = self.hit.dock
                && contains(area, column, row)
            {
                self.workspace.dock_open = true;
                self.workspace.focus = Pane::Dock;
                return true;
            }
            if let Some((index, area)) = self
                .hit
                .inspector_tabs
                .iter()
                .find(|(_, area)| contains(*area, column, row))
                .copied()
            {
                let is_file = self
                    .workspace
                    .tabs
                    .get(index)
                    .is_some_and(|tab| tab.is_file());
                let on_close =
                    is_file && column.saturating_add(2) >= area.x.saturating_add(area.width);
                self.file_search = false;
                if on_close {
                    self.workspace.close_tab(index);
                } else {
                    self.workspace.activate_tab(index);
                }
                self.check_active_file_stale();
                return true;
            }
            if let Some(area) = self.hit.inspector
                && contains(area, column, row)
            {
                self.workspace.focus = Pane::Inspector;
                return true;
            }
            if let Some(area) = self.hit.conversation
                && contains(area, column, row)
            {
                self.workspace.focus = Pane::Conversation;
            }
        }
        let Some(area) = self.hit.transcript else {
            return false;
        };
        if !contains(area, column, row) {
            return false;
        }
        let Some(text) = self.hit.lines.get(usize::from(row - area.y)) else {
            return false;
        };
        let Some((raw, line)) = crate::file_view::reference_at(text, usize::from(column - area.x))
        else {
            return false;
        };
        if crate::file_view::resolve(Path::new(&self.status.cwd), &raw).is_none() {
            return false;
        }
        self.open_file(&raw, line);
        true
    }

    /// Show the background-processes pane, opening the workspace when closed.
    pub fn open_processes(&mut self) {
        if !self.workspace.open {
            let rows = self.transcript.rows().len();
            self.workspace.open(rows);
            self.workspace.rail = self.rail_entries();
        }
        self.workspace.show_processes();
        self.workspace.move_process(0, self.process_list().len());
    }

    /// The shell checks this session recorded, oldest first.
    #[must_use]
    pub fn checks(&self) -> &[CheckRecord] {
        &self.checks
    }

    /// The current edit serial; a check with a lower serial is stale.
    #[must_use]
    pub fn edit_serial(&self) -> u64 {
        self.edit_serial
    }

    /// Refresh the tree-digest cache the checks and review panes read.
    ///
    /// The run loop calls this each pass; at most one `git` pair a second,
    /// and only a changed verdict asks for a redraw. `None` is a real answer
    /// — the working directory left the repository — so it replaces the cache
    /// rather than keeping a digest that no longer exists.
    pub(crate) fn poll_checks_tree(&mut self) -> bool {
        if self.checks.is_empty() {
            return false;
        }
        let now = Instant::now();
        if self
            .tree_now
            .as_ref()
            .is_some_and(|probe| now.duration_since(probe.taken) < Duration::from_secs(1))
        {
            return false;
        }
        self.tree_now = Some(TreeProbe {
            digest: tree_stamp(&self.status.cwd),
            taken: now,
        });
        let next = self.tree_verdict_now();
        if next != self.tree_verdict {
            self.tree_verdict = next;
            true
        } else {
            false
        }
    }

    /// The verdict the recorded checks take against the cached tree digest.
    ///
    /// With no check recorded there is nothing to invalidate. A digest side
    /// that is missing cannot be compared, so it reads unverifiable rather
    /// than claiming the tree moved.
    pub(crate) fn tree_verdict_now(&self) -> TreeVerdict {
        let current = self
            .tree_now
            .as_ref()
            .and_then(|probe| probe.digest.as_deref());
        if self
            .checks
            .iter()
            .any(|check| check.tree_state(current) == checks::TreeState::Unverifiable)
        {
            return TreeVerdict::Unverifiable;
        }
        if self
            .checks
            .iter()
            .all(|check| check.tree_state(current) == checks::TreeState::Same)
        {
            if self.checks.is_empty() {
                TreeVerdict::Nothing
            } else {
                TreeVerdict::Current
            }
        } else {
            TreeVerdict::Stale
        }
    }

    /// Whether any recorded check is invalidated by the tree as it stands
    /// now: an external edit or a branch switch between a check and now
    /// moves the digest while no edit serial moves, and a check whose inputs
    /// cannot be compared reads unverified. Reads the cached verdict; the
    /// cache is seeded by [`App::record_check`] and refreshed by
    /// [`App::poll_checks_tree`], so a draw never runs `git`.
    #[must_use]
    pub fn checks_stale_against_tree(&self) -> bool {
        matches!(
            self.tree_verdict,
            TreeVerdict::Stale | TreeVerdict::Unverifiable
        )
    }

    /// The tree digest the checks and review panes show against, as the last
    /// probe saw it. `None` reads as unverifiable: outside a repository, or a
    /// host without `git`. The probe is refreshed by the run loop at most
    /// once a second, so a draw never runs `git`.
    #[must_use]
    pub(crate) fn tree_digest_cached(&self) -> Option<&str> {
        self.tree_now
            .as_ref()
            .and_then(|probe| probe.digest.as_deref())
    }

    /// The background processes the host shared, refreshed from the registry.
    #[must_use]
    pub fn process_list(&self) -> Vec<ProcessInfo> {
        self.processes
            .as_ref()
            .map(|processes| processes.list())
            .unwrap_or_default()
    }

    /// Stop the process selected in the processes pane or dock, and no other.
    pub fn stop_selected_process(&mut self) {
        let in_processes = self.workspace.inspector == Inspector::Processes;
        let in_dock =
            self.workspace.focus == Pane::Dock && self.workspace.dock_tab == DockTab::Processes;
        if !self.workspace.open || !(in_processes || in_dock) {
            self.transcript.push_notice(
                "open the processes pane with f12 first, or select Processes in the dock",
            );
            return;
        }
        let listed = self.process_list();
        let Some(info) = listed.get(self.workspace.process_selected) else {
            self.transcript
                .push_notice("no background process is selected");
            return;
        };
        let Some(processes) = self.processes.clone() else {
            self.transcript.push_notice("no background processes");
            return;
        };
        match processes.stop(info.id) {
            StopOutcome::Signalled => self
                .transcript
                .push_notice(format!("stop requested for process {}", info.id)),
            StopOutcome::AlreadyFinished => self
                .transcript
                .push_notice(format!("process {} had already finished", info.id)),
            StopOutcome::Unknown => self
                .transcript
                .push_notice(format!("no background process {}", info.id)),
        }
    }

    /// Put the selected check's command and bounded output in the draft.
    pub(super) fn attach_check(&mut self) {
        let Some(check) = self.checks.get(self.workspace.check_selected) else {
            self.transcript
                .push_notice("no check is selected; f11 lists them");
            return;
        };
        let reference = check.attachment_text(self.edit_serial);
        self.attach_text(reference);
    }

    /// Scroll the checks detail by `delta` lines.
    pub(super) fn scroll_checks(&mut self, delta: isize) {
        let total = self
            .checks
            .get(self.workspace.check_selected)
            .map_or(0, |record| {
                checks::detail_height(record, self.tree_digest_cached())
            });
        self.workspace.scroll_check(delta, total);
    }

    /// Scroll the process detail by `delta` lines.
    pub(super) fn scroll_processes(&mut self, delta: isize) {
        let total = self
            .process_list()
            .get(self.workspace.process_selected)
            .map_or(0, |info| checks::process_detail(info).len());
        self.workspace.scroll_process(delta, total);
    }
}
