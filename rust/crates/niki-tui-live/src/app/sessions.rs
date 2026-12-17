//! Resuming, forking, archiving and listing sessions, and writing turns to the store.

use super::*;

impl App {
    /// `/resume` under the supervisor: choose the session and hand the
    /// switch to the run loop, which keeps every live view and worker.
    ///
    /// Switching never stops a running turn and never reloads this view;
    /// the supervisor trades the active index (or spawns the session) and
    /// this app stays exactly as it was. Shown a session this view already
    /// is, it says so. Without a supervisor this is the classic reload.
    pub(super) fn resume(&mut self, target: Option<&str>) -> Option<Command> {
        if !self.supervised {
            return self.resume_reload(target);
        }
        self.remember_workspace();
        self.stash_draft();
        let Some(store) = &self.sessions else {
            self.transcript
                .push_notice("no sessions are saved in this build");
            return None;
        };
        let summaries = match store.list_active() {
            Ok(summaries) => summaries,
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not list the sessions: {error}"));
                return None;
            }
        };
        let Some(target) = target else {
            self.list_sessions(&summaries);
            return None;
        };
        let id = self.choose_session(&summaries, target)?;
        if self.session_id() == Some(id.as_str()) {
            self.transcript
                .push_notice("this is the session you are in");
            return None;
        }
        Some(Command::SwitchSession(id.as_str().to_owned()))
    }

    /// The session a `/resume` target names: a list index, an id prefix, or
    /// a full id (archived included, because the person named it).
    fn choose_session(&mut self, summaries: &[Summary], target: &str) -> Option<SessionId> {
        let chosen = if let Ok(index) = target.parse::<usize>() {
            index
                .checked_sub(1)
                .and_then(|index| summaries.get(index))
                .map(|summary| summary.id.clone())
        } else if let Some(summary) = summaries
            .iter()
            .find(|summary| summary.id.as_str().starts_with(target))
        {
            Some(summary.id.clone())
        } else {
            let found = {
                let store = self.sessions.as_ref()?;
                store.find(target)
            };
            match found {
                Ok(summary) => summary.map(|summary| summary.id),
                Err(error) => {
                    self.transcript
                        .push_notice(format!("could not look up the session: {error}"));
                    return None;
                }
            }
        };
        if chosen.is_none() {
            self.transcript.push_notice(format!(
                "there is no saved session {target}; /resume lists them"
            ));
        }
        chosen
    }

    /// `/resume` without a supervisor: list live saved sessions, or rebuild
    /// one into this view (and this worker, through `LoadHistory`).
    ///
    /// The list leaves archived sessions out, but a full id still opens one,
    /// because the person named it rather than picking it from the list.
    pub(crate) fn resume_reload(&mut self, target: Option<&str>) -> Option<Command> {
        if self.refuse_while_busy("/resume") {
            return None;
        }
        self.remember_workspace();
        self.stash_draft();
        let summaries = {
            let Some(store) = &self.sessions else {
                self.transcript
                    .push_notice("no sessions are saved in this build");
                return None;
            };
            match store.list_active() {
                Ok(summaries) => summaries,
                Err(error) => {
                    self.transcript
                        .push_notice(format!("could not list the sessions: {error}"));
                    return None;
                }
            }
        };
        let Some(target) = target else {
            self.list_sessions(&summaries);
            return None;
        };
        let id = self.choose_session(&summaries, target)?;
        let Some(store) = &self.sessions else {
            return None;
        };
        let session_root = match store.find(id.as_str()) {
            Ok(Some(summary)) => summary.cwd,
            Ok(None) => self.status.cwd.clone(),
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not look up the session: {error}"));
                return None;
            }
        };
        if !same_root(&session_root, &self.status.cwd) {
            self.transcript.push_notice(format!(
                "{id} is rooted at {session_root}; run `niki --root {session_root}` to open it"
            ));
            return None;
        }
        match store.load(&id) {
            Ok(messages) => {
                let returning = id.as_str().to_owned();
                let (history, report) = niki_agent::history::restore(store, &id, &messages);
                self.restore_stored(&returning, &messages, &report);
                Some(Command::LoadHistory(history))
            }
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not resume {target}: {error}"));
                None
            }
        }
    }

    /// Put a loaded session into this view: replay its rows, clear the state
    /// of whatever ran here before, and restore what the session had.
    ///
    /// Every way a saved session opens — a classic `/resume` reload, a
    /// supervisor-seeded switch, a snapshot side view — runs this one
    /// operation, so a seeded view warns about the same unfinished calls and
    /// missing media the reload path does, and carries no state over from the
    /// view it replaced.
    pub(crate) fn restore_stored(
        &mut self,
        id: &str,
        messages: &[niki_session::Message],
        report: &niki_agent::ReplayReport,
    ) {
        self.transcript.clear();
        for message in messages {
            self.replay(&message.role, &message.content, &message.images);
        }
        let count = messages.len();
        self.transcript
            .push_notice(format!("resumed {id} ({})", plural(count, "message")));
        if report.missing_images > 0 {
            self.transcript.push_notice(format!(
                "{} attached image(s) are no longer on disk; the model will not see them",
                report.missing_images
            ));
        }
        self.session = Some(SessionId::from_text(id));
        self.turn_edits.clear();
        self.undoable.clear();
        self.model_note = None;
        self.checks.clear();
        self.next_check_id = 0;
        self.edit_serial = 0;
        self.pending_check = None;
        self.tree_now = None;
        self.tree_verdict = TreeVerdict::Nothing;
        self.workspace.check_selected = 0;
        self.workspace.checks_scroll = 0;
        self.workspace.process_selected = 0;
        self.workspace.processes_scroll = 0;
        self.resize_capture = None;
        self.rail_filtering = false;
        self.workspace.rail_filter.clear();
        self.changes = None;
        self.workspace.expanded = None;
        self.workspace.anchor = None;
        self.workspace.inspector = Inspector::Row;
        self.saved_turn = count > 0;
        self.turn_start = None;
        self.scroll.reset();
        self.status.turn = TurnState::Idle;
        self.queued.clear();
        self.goal = crate::duo::GoalCoordinator::new();
        self.goal_turn = false;
        self.planner = crate::duo::PlannerLane::new(None);
        self.peer_inbox = crate::duo::PeerInbox::new();
        self.planner_last_messages.clear();
        self.duo_budget = None;
        self.duo_goal = None;
        self.refresh_project_policy();
        self.restore_draft();
        self.warn_unfinished();
        self.restore_workspace(id);
        self.resume_notice(id);
        self.recover_goal_on_open();
    }

    /// Close a stale running goal left by a dead process and surface it.
    ///
    /// Reopening a session never restarts paid goal work on its own: the row
    /// is closed as interrupted, its criteria and legacy status stay visible,
    /// and the person decides whether to set the goal again.
    fn recover_goal_on_open(&mut self) {
        let (Some(store), Some(session)) = (&self.sessions, &self.session) else {
            return;
        };
        let legacy = store.has_legacy_goals(session).unwrap_or(false);
        let mut coordinator = crate::duo::GoalCoordinator::new();
        match coordinator.recover(Some(store), Some(session)) {
            Ok(Some(record)) => {
                let criteria = record
                    .spec
                    .criteria
                    .iter()
                    .map(|criterion| criterion.id.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                let legacy_note = if record.legacy {
                    " Legacy history: this row predates distinct goal ids and its mixed events are marked uncertain."
                } else {
                    ""
                };
                self.transcript.push_notice(format!(
                    "goal {} (rev {}) was interrupted and did not restart: {} (criteria: {criteria}).{legacy_note} Set it again with /goal to continue.",
                    record.goal_id, record.rev, record.spec.outcome
                ));
                let sleep = self.planner.sleep_reason();
                let mut planner = crate::duo::PlannerLane::new(Some(record.spec.clone()));
                if let Some(reason) = sleep {
                    planner.sleep(reason);
                }
                self.planner = planner;
                self.goal = coordinator;
                if legacy && record.legacy {
                    return;
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.transcript.push_notice(format!(
                    "warning: could not recover the stored goal: {error}"
                ));
            }
        }
        if legacy {
            self.transcript.push_notice(
                "legacy goal history in this session is marked uncertain: an older build reused one goal id.",
            );
        }
    }

    /// Load a saved session's stored rows, the history its worker would
    /// continue, and what the rebuild lost, for the supervisor to seed a side
    /// or switched view.
    pub fn session_seed(
        &self,
        id: &str,
    ) -> Option<(
        Vec<niki_session::Message>,
        Vec<Message>,
        String,
        niki_agent::ReplayReport,
    )> {
        let store = self.sessions.as_ref()?;
        let session = SessionId::from_text(id);
        let stored = store.load(&session).ok()?;
        let (history, report) = niki_agent::history::restore(store, &session, &stored);
        let cwd = store
            .find(id)
            .ok()
            .flatten()
            .map(|summary| summary.cwd)
            .unwrap_or_else(|| self.status.cwd.clone());
        Some((stored, history, cwd, report))
    }

    /// `/fork [id]`: copy a saved session — this one by default — and open the
    /// copy, so an experiment never writes over the conversation it came from.
    pub(super) fn fork_session(&mut self, target: Option<&str>) -> Option<Command> {
        if self.refuse_while_busy("/fork") {
            return None;
        }
        if self.sessions.is_none() {
            self.transcript
                .push_notice("no sessions are saved in this build");
            return None;
        }
        let source = match target {
            Some(target) => match self.named_session(target) {
                Ok(Some(id)) => id,
                Ok(None) => {
                    self.transcript.push_notice(format!(
                        "there is no saved session {target}; /resume lists them"
                    ));
                    return None;
                }
                Err(error) => {
                    self.transcript
                        .push_notice(format!("could not look up the session: {error}"));
                    return None;
                }
            },
            None => match &self.session {
                Some(id) => id.clone(),
                None => {
                    self.transcript.push_notice(
                        "this session has not been saved yet; /fork <id> copies a saved one",
                    );
                    return None;
                }
            },
        };
        let forked = self
            .sessions
            .as_ref()
            .expect("the store exists")
            .fork(&source);
        match forked {
            Ok(forked) => {
                let command = self.resume(Some(forked.as_str()));
                self.transcript.push_notice(format!(
                    "forked {} from {}",
                    forked.as_str(),
                    source.as_str()
                ));
                command
            }
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not fork {}: {error}", source.as_str()));
                None
            }
        }
    }

    /// `/archive [id]`: hide a saved session from the lists — this one by
    /// default — and, when it was this one, start fresh.
    ///
    /// The archived session stays reachable by id, which is what `niki
    /// sessions archive` does; nothing is deleted.
    pub(super) fn archive_session(&mut self, target: Option<&str>) -> Option<Command> {
        if self.refuse_while_busy("/archive") {
            return None;
        }
        if self.sessions.is_none() {
            self.transcript
                .push_notice("no sessions are saved in this build");
            return None;
        }
        let (id, current) = match target {
            Some(target) => match self.named_session(target) {
                Ok(Some(id)) => {
                    let current = self.session.as_ref() == Some(&id);
                    (id, current)
                }
                Ok(None) => {
                    self.transcript.push_notice(format!(
                        "there is no saved session {target}; /resume lists them"
                    ));
                    return None;
                }
                Err(error) => {
                    self.transcript
                        .push_notice(format!("could not look up the session: {error}"));
                    return None;
                }
            },
            None => match &self.session {
                Some(id) => (id.clone(), true),
                None => {
                    self.transcript.push_notice(
                        "this session has not been saved yet; /archive <id> hides a saved one",
                    );
                    return None;
                }
            },
        };
        let archived = self
            .sessions
            .as_ref()
            .expect("the store exists")
            .set_archived(&id, true);
        match archived {
            Ok(()) if current => {
                self.transcript.clear();
                self.pastes.clear();
                self.images.clear();
                self.attach_serial = 0;
                self.scroll.reset();
                self.turn_start = None;
                self.queued.clear();
                self.new_session();
                let next = self
                    .session
                    .as_ref()
                    .map_or_else(|| "a fresh session".to_owned(), |id| id.as_str().to_owned());
                self.transcript.push_notice(format!(
                    "archived {} · started {next}; niki sessions archive --undo restores it",
                    id.as_str()
                ));
                Some(Command::ClearApprovals)
            }
            Ok(()) => {
                self.transcript
                    .push_notice(format!("archived {}", id.as_str()));
                if self.workspace.open {
                    self.workspace.rail = self.rail_entries();
                    self.workspace.rail_selected = self
                        .workspace
                        .rail_selected
                        .min(self.workspace.rail.len().saturating_sub(1));
                }
                None
            }
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not archive {}: {error}", id.as_str()));
                None
            }
        }
    }

    /// The saved session `target` names: its id, a unique id prefix, or a
    /// one-based index into the active list `/resume` prints.
    pub(super) fn named_session(&self, target: &str) -> Result<Option<SessionId>, String> {
        let Some(store) = &self.sessions else {
            return Ok(None);
        };
        if let Ok(index) = target.parse::<usize>() {
            let summaries = store.list_active().map_err(|error| error.to_string())?;
            return Ok(index
                .checked_sub(1)
                .and_then(|index| summaries.get(index))
                .map(|summary| summary.id.clone()));
        }
        if let Some(summary) = store
            .list_active()
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|summary| summary.id.as_str().starts_with(target))
        {
            return Ok(Some(summary.id));
        }
        Ok(store
            .find(target)
            .map_err(|error| error.to_string())?
            .map(|summary| summary.id))
    }

    pub(super) fn list_sessions(&mut self, summaries: &[Summary]) {
        if summaries.is_empty() {
            self.transcript.push_notice("no sessions are saved yet");
            return;
        }
        self.transcript
            .push_notice("recent sessions; /resume <index> or /resume <id> opens one".to_owned());
        for (index, summary) in summaries.iter().take(RESUME_LIMIT).enumerate() {
            self.transcript.push_notice(format!(
                "{}. {} ({}); {}",
                index + 1,
                summary.id,
                plural(
                    usize::try_from(summary.messages).unwrap_or(usize::MAX),
                    "message"
                ),
                summary.cwd
            ));
        }
        if summaries.len() > RESUME_LIMIT {
            self.transcript.push_notice(format!(
                "and {} more",
                plural(summaries.len() - RESUME_LIMIT, "session")
            ));
        }
    }

    /// Create the session row a fresh view writes into.
    ///
    /// A new session also forgets the approvals granted "for this session": the
    /// rules live only in memory and must not outlive the session they were
    /// given in. The configured shell allow-list is untouched.
    pub(super) fn new_session(&mut self) {
        self.remember_workspace();
        self.stash_draft();
        self.session = None;
        self.turn_edits.clear();
        self.undoable.clear();
        self.model_note = None;
        self.checks.clear();
        self.next_check_id = 0;
        self.edit_serial = 0;
        self.pending_check = None;
        self.tree_now = None;
        self.tree_verdict = TreeVerdict::Nothing;
        self.workspace.check_selected = 0;
        self.workspace.checks_scroll = 0;
        self.workspace.process_selected = 0;
        self.workspace.processes_scroll = 0;
        self.resize_capture = None;
        self.rail_filtering = false;
        self.workspace.rail_filter.clear();
        self.changes = None;
        self.workspace.expanded = None;
        self.workspace.anchor = None;
        self.workspace.inspector = Inspector::Row;
        self.saved_turn = false;
        self.session_allow = ProgramAllow::default();
        self.preview_capture = None;
        self.preview_screenshot = None;
        self.previous_screenshot = None;
        self.shot_serial = 0;
        let created = self
            .sessions
            .as_ref()
            .map(|store| store.create(&self.status.cwd));
        match created {
            Some(Ok(id)) => self.session = Some(id),
            Some(Err(error)) => self
                .transcript
                .push_notice(format!("warning: this session will not be saved: {error}")),
            None => {}
        }
        self.restore_draft();
        if self.workspace.open {
            self.workspace.rail = self.rail_entries();
            self.workspace.rail_selected = 0;
        }
    }

    /// Append the rows of the turn that just finished to the session store.
    ///
    /// Only the rows of this turn are written, and a failed or cancelled turn
    /// is kept as far as it got (RULES.md 6). The rows commit in one
    /// transaction with the history snapshot, so a save that fails anywhere
    /// leaves no partial transcript behind and the turn stays marked unsaved;
    /// the draft and the transcript on screen are untouched either way.
    pub(super) fn persist_turn(&mut self) {
        let Some(start) = self.turn_start.take() else {
            return;
        };
        let (Some(store), Some(session)) = (&self.sessions, &self.session) else {
            return;
        };
        let images = std::mem::take(&mut self.turn_images);
        let rows_content: Vec<(&'static str, String)> = self
            .transcript
            .rows()
            .iter()
            .skip(start)
            .filter_map(persisted)
            .collect();
        let refs: Vec<(&'static str, &str)> = rows_content
            .iter()
            .map(|(role, content)| (*role, content.as_str()))
            .collect();
        let mut rows: Vec<TurnRow> = Vec::with_capacity(refs.len());
        for (role, content) in &refs {
            // The prompt row carries the images; every other row of the turn
            // is text.
            let row_images: &[Image] = if *role == "user" && !images.is_empty() {
                &images
            } else {
                &[]
            };
            rows.push(TurnRow {
                role,
                content,
                images: row_images,
            });
        }
        let saved = Instant::now();
        let outcome = store.append_turn(session, &rows, None);
        // The screen's own timing, for `/debug`: what committing the turn cost.
        self.timing.finish(saved.elapsed());
        match outcome {
            niki_session::SaveOutcome::Saved => {
                self.saved_turn = true;
            }
            niki_session::SaveOutcome::Failed(error) => {
                self.transcript
                    .push_notice(format!("warning: the session was not saved: {error}"));
            }
        }
    }

    /// Rebuild one stored message into the view.
    ///
    /// A prompt whose images were stored says so when their files have since
    /// gone: the chip stays in the text, but the bytes cannot be shown again and
    /// the row should not pretend otherwise.
    pub(super) fn replay(&mut self, role: &str, content: &str, images: &[SavedImage]) {
        match role {
            "user" => {
                self.transcript.push_user(content);
                let missing = self.missing_media(images);
                if missing > 0 {
                    self.transcript.push_notice(format!(
                        "{missing} attached image{} no longer on disk; reopen the prompt from its file",
                        if missing == 1 { " is" } else { "s are" }
                    ));
                }
            }
            "assistant" => {
                self.transcript.push_assistant(content);
                self.transcript.end_stream();
            }
            "tool_call" => {
                let (name, arguments) = split_record(content);
                self.transcript.push_tool_call(name, arguments);
            }
            "tool_result" => {
                let (name, output) = split_record(content);
                self.transcript.push_tool_result(name, output, false);
            }
            "tool_error" => {
                let (name, output) = split_record(content);
                self.transcript.push_tool_result(name, output, true);
            }
            "error" => self.transcript.push_error(content),
            other => self.transcript.push_notice(format!("{other}: {content}")),
        }
    }

    /// How many of a row's images are no longer readable from the media store.
    pub(super) fn missing_media(&self, images: &[SavedImage]) -> usize {
        if images.is_empty() {
            return 0;
        }
        let Some(dir) = self.sessions.as_ref().and_then(SessionStore::media_dir) else {
            return 0;
        };
        images
            .iter()
            .filter(|image| SessionStore::image(&dir, image).is_none())
            .count()
    }
}
