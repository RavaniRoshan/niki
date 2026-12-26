//! The slash-command dispatcher, and the commands that are not about sessions
//! or the diff.

use super::*;

impl App {
    pub(super) fn slash(&mut self, text: &str) -> Option<Command> {
        let parked = if matches!(niki_commands::parse(text), Ok(SlashCommand::Park(_))) {
            let images: Vec<Image> = self.images.iter().map(|held| held.image.clone()).collect();
            Some((
                self.composer.text().to_owned(),
                self.composer.cursor(),
                images,
            ))
        } else {
            None
        };
        // `/receipt` is run from the palette over a draft that is still in the
        // composer. A typed `/receipt` is the whole draft, so there is nothing
        // to put back; a marker, not an empty string, tells the two apart.
        let receipt = (matches!(niki_commands::parse(text), Ok(SlashCommand::Receipt))
            && self.composer.text().trim() != text.trim())
        .then(|| (self.composer.text().to_owned(), self.composer.cursor()));
        // `/recipe save` stores the draft the palette replaced, and `/recipe
        // <name>` has to see that draft to refuse overwriting it.
        let recipe = (matches!(niki_commands::parse(text), Ok(SlashCommand::Recipe(_)))
            && self.composer.text().trim() != text.trim())
        .then(|| (self.composer.text().to_owned(), self.composer.cursor()));
        // `/duo target` run from the palette keeps the active draft under its
        // own recipient. A typed command replaced the draft already, so there
        // is nothing to file under the old target.
        let duo_draft = (matches!(niki_commands::parse(text), Ok(SlashCommand::Duo(_)))
            && self.composer.text().trim() != text.trim())
        .then(|| (self.composer.text().to_owned(), self.composer.cursor()));
        self.composer.clear();
        let command = match niki_commands::parse(text) {
            Ok(command) => {
                if let Some(info) = text
                    .split_whitespace()
                    .next()
                    .and_then(niki_commands::canonical)
                {
                    self.usage.record(info.name);
                }
                command
            }
            Err(error) => {
                self.transcript.push_notice(error.to_string());
                return None;
            }
        };
        match command {
            SlashCommand::Mode(requested) => {
                let mode = self.constrain_mode(requested);
                if mode != requested {
                    self.transcript.push_notice(format!(
                        "approval mode is capped at {} by policy",
                        mode.label()
                    ));
                }
                self.pinned_mode = Some(mode);
                self.status.mode = mode;
                self.transcript
                    .push_notice(format!("approval mode: {}", mode.label()));
                Some(Command::Mode(mode))
            }
            SlashCommand::Quit => {
                self.queued.clear();
                Some(Command::Quit)
            }
            SlashCommand::Help => {
                self.open_help();
                None
            }
            SlashCommand::Theme(name) => {
                self.theme(name.as_deref());
                None
            }
            SlashCommand::Model(Some(spec)) => Some(Command::SelectModel(spec)),
            SlashCommand::Model(None) => {
                self.open_models();
                None
            }
            SlashCommand::Effort(argument) => {
                let Some(raw) = argument.as_deref() else {
                    let current = self
                        .status
                        .effort
                        .map_or("provider default", |effort| effort.label())
                        .to_owned();
                    self.transcript.push_notice(format!(
                        "reasoning effort: {current} (use /effort low, medium, high or default)"
                    ));
                    return None;
                };
                let Some(effort) = niki_config::ReasoningEffort::parse_setting(raw) else {
                    self.transcript.push_notice(format!(
                        "unknown reasoning effort {raw:?}; use low, medium, high or default"
                    ));
                    return None;
                };
                self.status.set_effort(effort);
                let label = effort.map_or("provider default", |effort| effort.label());
                self.transcript
                    .push_notice(format!("reasoning effort: {label}"));
                Some(Command::SelectEffort(effort))
            }
            SlashCommand::Skills => {
                self.show_skills();
                None
            }
            SlashCommand::Status => {
                self.open_status();
                None
            }
            SlashCommand::Steer(argument) => {
                let Some(text) = argument.as_deref() else {
                    self.transcript.push_notice(
                        "usage: /steer <text>; Alt+Enter and Ctrl+Enter steer the draft \
                         where the terminal reports them",
                    );
                    return None;
                };
                if !self.status.turn.is_busy() {
                    self.transcript.push_notice(
                        "no turn is running; /steer needs a turn in flight (press Enter to send now)",
                    );
                    return None;
                }
                self.steer_text(text, false)
            }
            SlashCommand::Init => {
                if self.refuse_while_busy("/init") {
                    return None;
                }
                match niki_config::instructions::write_scaffold(Path::new(&self.status.cwd)) {
                    Ok(outcome) => self.transcript.push_notice(outcome.message()),
                    Err(error) => self
                        .transcript
                        .push_error(format!("could not write AGENTS.md: {error}")),
                }
                self.refresh_system
                    .as_ref()
                    .map(|refresh| Command::RefreshSystem(refresh()))
            }
            SlashCommand::Clear => self.clear_session("/clear"),
            SlashCommand::New => self.clear_session("/new"),
            SlashCommand::Connect => {
                match &self.config {
                    Some(config) => {
                        self.modal = Some(Modal::Connect(ConnectModal::new(config)));
                    }
                    None => self.transcript.push_notice(
                        "connect needs a configuration file; start niki with --config",
                    ),
                }
                None
            }
            SlashCommand::Settings => {
                self.open_settings();
                None
            }
            SlashCommand::Recap => {
                if self.refuse_while_busy("/recap") {
                    return None;
                }
                self.status.turn = TurnState::Working;
                Some(Command::Recap)
            }
            SlashCommand::Preview(argument) => {
                let rest = argument.as_deref().map(str::trim).unwrap_or("");
                match rest {
                    "" => {
                        let line = match (&self.preview_screenshot, &self.preview_capture) {
                            (Some(shot), _) => format!(
                                "last shot: {}x{} · {} · /preview attach-image puts it in the draft; \
                                 /preview compare reads it against the previous shot",
                                shot.width, shot.height, shot.url
                            ),
                            (None, Some(capture)) => format!(
                                "last capture: {} ({}) · {} · /preview attach puts it in the draft",
                                capture.title, capture.url, capture.capture_id
                            ),
                            (None, None) => "usage: /preview <url> reads a page's structure; \
                                 /preview shot <url> [--selector <css>] takes a PNG; \
                                 /preview attach and attach-image put the last result in the draft"
                                .to_owned(),
                        };
                        self.transcript.push_notice(line);
                        None
                    }
                    "attach" => {
                        self.attach_preview();
                        None
                    }
                    "attach-image" => {
                        self.attach_screenshot();
                        None
                    }
                    "compare" => {
                        self.compare_screenshots();
                        None
                    }
                    "shot" => {
                        self.transcript.push_notice(
                            "usage: /preview shot <url> [--selector <css>] takes a PNG of the viewport \
                             or of one element",
                        );
                        None
                    }
                    rest if rest.starts_with("shot ") => {
                        let (url, selector) = split_shot(&rest["shot ".len()..]);
                        if url.is_empty() {
                            self.transcript
                                .push_notice("usage: /preview shot <url> [--selector <css>]");
                            return None;
                        }
                        self.status.turn = TurnState::Working;
                        Some(Command::Screenshot {
                            url: url.to_owned(),
                            selector: selector.map(str::to_owned),
                        })
                    }
                    url => {
                        self.status.turn = TurnState::Working;
                        Some(Command::Preview(url.to_owned()))
                    }
                }
            }
            SlashCommand::Ps => self.list_processes(),
            SlashCommand::Stop(id) => self.stop_process(id.as_deref()),
            SlashCommand::Open(None) => {
                self.transcript
                    .push_notice("/open takes a workspace path, optionally with :line");
                None
            }
            SlashCommand::Open(Some(raw)) => {
                let (path, line) =
                    crate::file_view::parse_reference(&raw).unwrap_or_else(|| (raw.clone(), None));
                self.open_file(&path, line);
                None
            }
            SlashCommand::Side(how) => self.open_side(how.as_deref()),
            SlashCommand::Goal(argument) => self.set_goal(argument.as_deref()),
            SlashCommand::Duo(argument) => {
                if let Some(target) = argument
                    .as_deref()
                    .and_then(|argument| argument.trim().strip_prefix("target "))
                    .and_then(|name| match name.trim() {
                        "coder" | "@coder" => Some(crate::duo::ComposeTarget::Coder),
                        "planner" | "@planner" => Some(crate::duo::ComposeTarget::Planner),
                        _ => None,
                    })
                {
                    let current = duo_draft
                        .as_ref()
                        .map(|(text, cursor)| (text.as_str(), *cursor));
                    self.switch_recipient(target, current);
                    None
                } else {
                    self.duo_command(argument.as_deref())
                }
            }
            SlashCommand::Compact => {
                if self.refuse_while_busy("/compact") {
                    return None;
                }
                self.status.turn = TurnState::Working;
                Some(Command::Compact)
            }
            SlashCommand::Context => {
                if self.refuse_while_busy("/context") {
                    return None;
                }
                self.status.turn = TurnState::Working;
                Some(Command::Context)
            }
            SlashCommand::Diff(argument) => {
                self.show_diff(argument.as_deref());
                None
            }
            SlashCommand::Resume(target) => self.resume(target.as_deref()),
            SlashCommand::Threads => {
                self.open_threads();
                None
            }
            SlashCommand::Fork(target) => self.fork_session(target.as_deref()),
            SlashCommand::Archive(target) => self.archive_session(target.as_deref()),
            SlashCommand::Export(path) => {
                if self.refuse_while_busy("/export") {
                    return None;
                }
                let line = match (&self.sessions, &self.session) {
                    (Some(store), Some(session)) => match niki_session::export::write(
                        store,
                        session,
                        Path::new(&self.status.cwd),
                        path.as_deref(),
                    ) {
                        Ok(written) => format!("wrote {}", written.display()),
                        Err(error) => error.to_string(),
                    },
                    _ => "no session is saved in this build".to_owned(),
                };
                self.transcript.push_notice(line);
                None
            }
            SlashCommand::Review(path) => {
                if self.refuse_while_busy("/review") {
                    return None;
                }
                let title = self.review_title();
                let session = self.session_id().unwrap_or("unsaved").to_owned();
                let home = std::env::var("HOME").ok();
                let anchor_state = match &self.changes {
                    Some(changes) => self.workspace.anchor_state(changes).word(),
                    None => "not pinned",
                };
                let data = review::Review {
                    title: &title,
                    session: &session,
                    root: &self.status.cwd,
                    model: &self.status.model,
                    mode: self.status.mode.label(),
                    writes: self.status.writes.label(),
                    version: env!("CARGO_PKG_VERSION"),
                    scope: self.changes.as_ref().map(|changes| changes.scope.label()),
                    changes: self.changes.as_ref(),
                    anchor: self.workspace.anchor.as_ref(),
                    anchor_state,
                    checks: &self.checks,
                    edit_serial: self.edit_serial,
                    tree_digest: self.tree_digest_cached(),
                    decision: self
                        .pending
                        .as_ref()
                        .map(|pending| pending.command.as_str()),
                    home: home.as_deref(),
                };
                let line = match path {
                    Some(raw) => {
                        match review::write(&data, Path::new(&self.status.cwd), Some(&raw)) {
                            Ok(written) => format!("wrote {}", written.display()),
                            Err(error) => error.to_string(),
                        }
                    }
                    None => {
                        let text = review::render(&data);
                        let total = text.lines().count();
                        let mut preview: String =
                            text.lines().take(80).collect::<Vec<_>>().join("\n");
                        if total > 80 {
                            preview.push_str(&format!(
                                "\n... ({} more lines; /review <path> writes the whole summary)",
                                total - 80
                            ));
                        }
                        preview
                    }
                };
                self.transcript.push_notice(line);
                None
            }
            SlashCommand::Rename(title) => {
                if self.refuse_while_busy("/rename") {
                    return None;
                }
                let line = match (&self.sessions, &self.session) {
                    (Some(store), Some(session)) => match title.as_deref() {
                        Some(raw) => match store.set_title(session, Some(raw)) {
                            Ok(Some(title)) => format!("renamed to {title}"),
                            Ok(None) => "title cleared".to_owned(),
                            Err(error) => format!("could not rename the session: {error}"),
                        },
                        None => match store.title(session) {
                            Ok(Some(title)) => title,
                            Ok(None) => "untitled".to_owned(),
                            Err(error) => format!("could not read the session title: {error}"),
                        },
                    },
                    _ => "no session is saved in this build".to_owned(),
                };
                self.transcript.push_notice(line);
                None
            }
            SlashCommand::Image(argument) => {
                match argument {
                    Some(path) => match attach::from_path(Path::new(&path)) {
                        Ok(image) => self.attach(image),
                        Err(error) => self.transcript.push_notice(error.to_string()),
                    },
                    None => {
                        let line = self.attachment_line().unwrap_or_else(|| {
                            "no images attached; try /image <path>, paste one, or drag a file in"
                                .to_owned()
                        });
                        self.transcript.push_notice(line);
                    }
                }
                None
            }
            SlashCommand::Mcp => {
                self.list_mcp();
                None
            }
            SlashCommand::ContextDoctor => {
                if self.refuse_while_busy("/context-doctor") {
                    return None;
                }
                self.status.turn = TurnState::Working;
                Some(Command::Audit)
            }
            SlashCommand::Docs => {
                self.transcript.push_notice(
                    "documentation: https://github.com/RavaniRoshan/niki/tree/niki-agent/docs/niki",
                );
                None
            }
            SlashCommand::Feedback => {
                self.transcript
                    .push_notice("issues: https://github.com/RavaniRoshan/niki/issues");
                None
            }
            SlashCommand::Takes(argument) => {
                self.takes_command(argument.as_deref());
                None
            }
            SlashCommand::Undo => {
                if self.refuse_while_busy("/undo") {
                    return None;
                }
                self.undo();
                None
            }
            SlashCommand::Update => {
                if self.refuse_while_busy("/update") {
                    return None;
                }
                self.status.turn = TurnState::Working;
                Some(Command::Update)
            }
            SlashCommand::Copy => self.copy(),
            SlashCommand::Editor => Some(Command::EditPrompt),
            SlashCommand::Cost => {
                self.show_cost();
                None
            }
            SlashCommand::Debug => {
                self.show_diagnostics();
                None
            }
            SlashCommand::Receipt => {
                if let Some((draft, cursor)) = receipt {
                    self.composer.restore_draft(&draft, cursor);
                }
                self.open_receipt();
                None
            }
            SlashCommand::Recipe(target) => {
                if let Some((draft, cursor)) = recipe {
                    self.composer.restore_draft(&draft, cursor);
                }
                self.recipe(target.as_deref());
                None
            }
            SlashCommand::Tools => {
                self.list_tools();
                None
            }
            SlashCommand::Version => {
                self.version();
                None
            }
            SlashCommand::Workspace => {
                self.toggle_workspace();
                None
            }
            SlashCommand::Tour => {
                self.show_tour();
                None
            }
            SlashCommand::Park(name) => {
                let (text, cursor, images) = parked.unwrap_or_default();
                self.park_draft(name.as_deref(), &text, cursor, &images);
                None
            }
            SlashCommand::Drafts => {
                self.open_drafts();
                None
            }
            SlashCommand::WhatsNew => {
                self.show_whats_new();
                None
            }
        }
    }

    /// `/tour`: the five-step map of the workspace review loop.
    ///
    /// One notice per step, so a narrow terminal wraps each line on its own
    /// rather than folding the whole tour into one paragraph.
    pub(super) fn show_tour(&mut self) {
        for line in [
            "tour: five steps through the workspace, starting from a task",
            "1. describe a task in the composer. / lists commands; F5 opens the workspace",
            "2. F6 moves focus between the conversation and the inspector",
            "3. F4 opens Changes; F3 switches this turn / working tree; F8 pins a hunk; F9 attaches it",
            "4. Alt+Enter steers the running turn with what is attached; Enter queues it for the next",
            "5. F11 checks, F12 processes, Ctrl+X stops the selected one. Esc closes overlays",
            "keep work: /park and /drafts set a draft aside; /recipe keeps an instruction with its check command",
            "send and return: /receipt lists what will send; /resume reopens the last visit",
            "more: /review exports a summary, /preview inspects a local page, /help has every key",
        ] {
            self.transcript.push_notice(line);
        }
    }

    /// `/whats-new`: the release's user-visible additions, in one screen.
    pub(super) fn show_whats_new(&mut self) {
        for line in [
            "what's new: the workspace, review and checks are the headline additions",
            "- workspace layout: conversation, project rail and inspector side by side (F5)",
            "- live hunk review: pin a change with F8 and steer the running turn with Alt+Enter",
            "- checks that stay honest: a command's exit code is never painted green as a passing test",
            "- /review writes a local Markdown summary of the chosen changes and checks",
            "- /receipt lists what the draft will send; /recipe keeps an instruction with its check command",
            "- /resume reopens the last visit; /park and /drafts set a draft aside with its caret and images",
            "- /preview inspects a local dev page in a headless browser, on request only",
            "the full record is in CHANGELOG.md under Unreleased",
        ] {
            self.transcript.push_notice(line);
        }
    }

    /// `/clear`: empty the view and start a session of its own.
    /// Store the provider's credential and default model, then switch to it.
    ///
    /// The key goes to `credentials.toml` beside the configuration; everything
    /// else is a line edit of `config.toml` itself. Both land before the screen
    /// reports success, so a failed write leaves the session unchanged.
    pub(super) fn apply_connect(&mut self, request: ConnectRequest) -> Option<Command> {
        let (Some(config), Some(path)) = (&self.config, &self.config_path) else {
            self.transcript
                .push_error("connect needs a configuration file; start niki with --config");
            return None;
        };
        let name = if request.name == "custom" {
            unique_connect_name(config)
        } else {
            request.name.clone()
        };

        if let Some(key) = &request.key {
            let keys = niki_config::credentials::path_for(path);
            if let Err(error) = niki_config::credentials::set(&keys, &name, key) {
                self.transcript
                    .push_error(format!("could not store the key: {error}"));
                return None;
            }
            // A key stored mid-session is as sensitive as one read at start-up:
            // register it so later provider errors, notices and exports redact it.
            niki_exec::set_credential_secret_values(std::slice::from_ref(key));
        }

        let mut text = std::fs::read_to_string(path).unwrap_or_default();
        if let Some(base) = &request.base_url {
            let protocol = match request.protocol {
                Protocol::Anthropic => "anthropic",
                Protocol::OpenAi => "openai",
            };
            text = niki_config::edit::set_provider(&text, &name, base, protocol, request.keyless);
        }
        let spec = format!("{name}:{}", request.model);
        text = niki_config::edit::set_default_model(&text, &spec);

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            self.transcript
                .push_error(format!("could not create {}: {error}", parent.display()));
            return None;
        }
        if let Err(error) = std::fs::write(path, &text) {
            self.transcript
                .push_error(format!("could not write {}: {error}", path.display()));
            return None;
        }

        match Config::load(path) {
            Ok(reloaded) => {
                self.models = ModelPicker::from_config(&reloaded);
                self.config = Some(reloaded);
            }
            Err(error) => self.transcript.push_error(format!(
                "the configuration was written but does not read back: {error}"
            )),
        }
        self.status.model.clone_from(&spec);
        self.transcript
            .push_notice(format!("connected {name}; the default model is {spec}"));
        Some(Command::SelectModel(spec))
    }

    pub(super) fn clear_session(&mut self, name: &str) -> Option<Command> {
        if self.refuse_while_busy(name) {
            return None;
        }
        self.transcript.clear();
        self.pastes.clear();
        self.images.clear();
        self.attach_serial = 0;
        self.evidence.clear();
        self.scroll.reset();
        self.turn_start = None;
        self.queued.clear();
        self.new_session();
        self.transcript.push_notice("started a fresh session");
        Some(Command::ClearApprovals)
    }

    /// Fold the view after the agent reported a real compaction.
    ///
    /// The view changes only when the agent replaced something. A provider
    /// failure leaves every row in place and prints an error line.
    pub fn compacted(&mut self, result: Result<Compaction, String>, fallback: bool) {
        self.status.turn = TurnState::Idle;
        match result {
            Ok(compaction) if compaction.replaced > 0 => {
                let dropped = self.transcript.fold(COMPACT_KEEP_ROWS);
                self.scroll.reset();
                let model = if fallback { " without a model" } else { "" };
                self.transcript.push_notice(format!(
                    "compacted {} messages{} into a {} token summary; folded {} earlier rows out of the view",
                    compaction.replaced, model, compaction.summary_tokens, dropped
                ));
            }
            Ok(_) => self.transcript.push_notice("nothing to compact"),
            Err(error) => self
                .transcript
                .push_error(format!("compaction failed: {error}")),
        }
    }

    /// Keep the model's conversation beside the session's rows, so `/resume`
    /// gives back its tool calls and results instead of only the text.
    pub fn keep_history(&mut self, messages: &[niki_agent::Message]) {
        let (Some(store), Some(session)) = (&self.sessions, &self.session) else {
            return;
        };
        if messages.is_empty() {
            return;
        }
        if let Err(error) = niki_agent::history::save(store, session, messages)
            && !self.journal_warned
        {
            self.journal_warned = true;
            self.transcript.push_notice(format!(
                "warning: the conversation was not saved for resume: {error}"
            ));
        }
    }

    /// Print the recap `/recap` asked for, then return to idle.
    ///
    /// The recap is text for the person, not a turn: it is one notice row and
    /// nothing is sent to the agent afterwards.
    pub fn recapped(&mut self, result: Result<String, String>) {
        self.status.turn = TurnState::Idle;
        match result {
            Ok(text) if !text.is_empty() => self.transcript.push_notice(format!("recap: {text}")),
            Ok(_) => self
                .transcript
                .push_notice("nothing to recap yet; send a prompt first"),
            Err(error) => self.transcript.push_error(format!("recap failed: {error}")),
        }
    }

    /// Remember the agent's context report without printing it.
    pub fn set_context(&mut self, report: ContextReport, usage: SessionUsage) {
        self.status.set_context(report, usage);
    }

    /// Print what `/update` found or did, then return to idle.
    ///
    /// A successful install replaced the file this process is running from;
    /// the process keeps running the old image until it is restarted, so the
    /// notice says so.
    pub fn updated(&mut self, result: Result<String, String>) {
        self.status.turn = TurnState::Idle;
        match result {
            Ok(text) => self.transcript.push_notice(text),
            Err(error) => self
                .transcript
                .push_error(format!("update failed: {error}")),
        }
    }

    /// The last semantic page capture, for the preview tab to draw.
    #[must_use]
    pub(crate) fn captured_page(&self) -> Option<&niki_preview::Capture> {
        self.preview_capture.as_ref()
    }

    /// The last screenshot, for the preview tab's metadata lines.
    #[must_use]
    pub(crate) fn captured_shot(&self) -> Option<&niki_preview::Screenshot> {
        self.preview_screenshot.as_ref()
    }

    /// The shot before the last, kept for `/preview compare`.
    #[must_use]
    pub(crate) fn previous_captured_shot(&self) -> Option<&niki_preview::Screenshot> {
        self.previous_screenshot.as_ref()
    }

    /// The edit serial the last screenshot was taken at.
    #[must_use]
    pub(crate) fn screenshot_serial(&self) -> u64 {
        self.shot_serial
    }

    /// The review summary text the Review tab draws.
    ///
    /// The same pure render `/review` writes to a file or previews in the
    /// transcript: collected changes, real check exits with freshness, the
    /// pinned hunk's state and any waiting decision, never conversation text.
    #[must_use]
    pub fn review_text(&self) -> String {
        let title = self.review_title();
        let session = self.session_id().unwrap_or("unsaved").to_owned();
        let home = std::env::var("HOME").ok();
        let anchor_state = match &self.changes {
            Some(changes) => self.workspace.anchor_state(changes).word(),
            None => "not pinned",
        };
        let data = review::Review {
            title: &title,
            session: &session,
            root: &self.status.cwd,
            model: &self.status.model,
            mode: self.status.mode.label(),
            writes: self.status.writes.label(),
            version: env!("CARGO_PKG_VERSION"),
            scope: self.changes.as_ref().map(|changes| changes.scope.label()),
            changes: self.changes.as_ref(),
            anchor: self.workspace.anchor.as_ref(),
            anchor_state,
            checks: &self.checks,
            edit_serial: self.edit_serial,
            tree_digest: self.tree_digest_cached(),
            decision: self
                .pending
                .as_ref()
                .map(|pending| pending.command.as_str()),
            home: home.as_deref(),
        };
        review::render(&data)
    }

    /// Print what `/preview` found, then return to idle.
    ///
    /// The capture is kept only for `/preview attach`; nothing from the page
    /// reaches the draft or the model without that explicit second action.
    pub fn previewed(&mut self, result: Result<niki_preview::Capture, String>) {
        self.status.turn = TurnState::Idle;
        match result {
            Ok(capture) => {
                let mut line = format!(
                    "preview: {} — {} · {} headings, {} controls, {} console errors · capture {}",
                    capture.title,
                    capture.url,
                    capture.headings.len(),
                    capture.controls.len(),
                    capture.console_errors.len(),
                    capture.capture_id
                );
                if let Some(first) = capture.console_errors.first() {
                    line.push_str(&format!(" · first error: {first}"));
                }
                line.push_str(" · /preview attach puts this outline in the draft");
                self.transcript.push_notice(line);
                self.preview_capture = Some(capture);
                if self.workspace.open {
                    self.workspace.show_preview();
                }
            }
            Err(error) => self
                .transcript
                .push_error(format!("preview failed: {error}")),
        }
    }

    /// Put the last capture's outline in the draft, at the caret.
    pub(super) fn attach_preview(&mut self) {
        let Some(capture) = &self.preview_capture else {
            self.transcript
                .push_notice("no capture yet; run /preview <url> first");
            return;
        };
        let outline = preview_outline(capture);
        self.attach_text(outline);
    }

    /// Report one screenshot and keep it for `/preview attach-image` and
    /// `/preview compare`. Nothing reaches the draft or the model until the
    /// person asks; the previous shot is kept so the next one can be compared.
    pub fn previewed_screenshot(&mut self, result: Result<niki_preview::Screenshot, String>) {
        self.status.turn = TurnState::Idle;
        match result {
            Ok(shot) => {
                let mut line = format!(
                    "preview shot: {}x{} · {} bytes · {} · capture {}",
                    shot.width,
                    shot.height,
                    shot.png.len(),
                    describe_preview_area(&shot.area),
                    shot.capture_id
                );
                line.push_str(
                    " · /preview attach-image adds it to the draft; /preview compare reads it \
                     against the previous shot",
                );
                self.transcript.push_notice(line);
                self.shot_serial = self.edit_serial;
                self.previous_screenshot = self.preview_screenshot.take();
                self.preview_screenshot = Some(shot);
                if self.workspace.open {
                    self.workspace.show_preview();
                }
            }
            Err(error) => self
                .transcript
                .push_error(format!("preview shot failed: {error}")),
        }
    }

    /// Attach the last screenshot as an image chip, only on explicit request.
    ///
    /// Whether the endpoint accepts images is not known here, so the notice
    /// says the endpoint decides instead of claiming the model will see it.
    pub(super) fn attach_screenshot(&mut self) {
        let Some(shot) = self.preview_screenshot.clone() else {
            self.transcript
                .push_notice("no screenshot yet; run /preview shot <url> first");
            return;
        };
        let stale = self.edit_serial != self.shot_serial;
        match Image::from_bytes(format!("preview-{}.png", shot.capture_id), shot.png) {
            Ok(image) => {
                self.attach(image);
                let mut line = format!(
                    "attached the {}x{} preview image; the endpoint decides whether it accepts images",
                    shot.width, shot.height
                );
                if stale {
                    line.push_str(" · stale: the working tree changed since the shot was taken");
                }
                self.transcript.push_notice(line);
            }
            Err(error) => self
                .transcript
                .push_notice(format!("preview image could not be attached: {error}")),
        }
    }

    /// Compare the newest two shots, reporting only what the files show.
    pub(super) fn compare_screenshots(&mut self) {
        let (Some(before), Some(after)) = (&self.previous_screenshot, &self.preview_screenshot)
        else {
            self.transcript.push_notice(
                "need two screenshots: /preview shot <url> twice, then /preview compare",
            );
            return;
        };
        let comparison = niki_preview::compare(&before.png, &after.png);
        self.transcript
            .push_notice(format!("preview compare: {}", comparison.detail));
    }

    /// Print the report `/context` asked for and remember it.
    /// Print the `/context-doctor` split and return to idle.
    pub fn show_audit(&mut self, audit: niki_agent::ContextAudit) {
        self.status.turn = TurnState::Idle;
        self.transcript.push_notice(format!(
            "context: {} system + {} tool schemas + {} messages = {} tokens across {} tools",
            format_tokens(u64::try_from(audit.system_tokens).unwrap_or(u64::MAX)),
            format_tokens(u64::try_from(audit.tool_schema_tokens).unwrap_or(u64::MAX)),
            format_tokens(u64::try_from(audit.message_tokens).unwrap_or(u64::MAX)),
            format_tokens(u64::try_from(audit.total_tokens()).unwrap_or(u64::MAX)),
            audit.tool_count
        ));
    }

    pub fn show_context(&mut self, report: ContextReport, usage: SessionUsage) {
        self.status.set_context(report, usage);
        self.status.turn = TurnState::Idle;
        self.transcript.push_notice(describe_context(report, usage));
    }

    /// `/tools`: every registered tool, MCP ones included, one row each.
    /// `/cost`: the tokens the provider has reported for this session.
    ///
    /// Dollars are deliberately absent: a price table would be stale the day a
    /// provider changes it, and a wrong number is worse than none. The token
    /// totals are what every provider reports and what a person can price.
    /// Record one painted frame for `/debug`.
    pub fn record_frame(&mut self, draw: std::time::Duration, events: usize) {
        self.frames.record(draw, events);
    }

    /// `/debug`: the screen's own counters, as the loop measured them.
    ///
    /// Every line is a number the loop produced; nothing is estimated and no
    /// conversation content is recorded.
    pub(super) fn show_diagnostics(&mut self) {
        let average = self.frames.average().as_secs_f64() * 1_000.0;
        let p95 = self.frames.percentile(0.95).as_secs_f64() * 1_000.0;
        let last = self.frames.last().as_secs_f64() * 1_000.0;
        let mut lines = format!(
            "diagnostics\n  frame: {average:.2} ms average over {} drawn, {p95:.2} ms p95, {last:.2} ms last\n  events folded into the last frame: {}",
            self.frames.frames(),
            self.frames.events(),
        );
        lines.push_str(&format!(
            "\n  transcript rows: {}",
            self.transcript.rows().len()
        ));
        lines.push_str(&format!("\n  turn: {}", self.status.turn.label()));
        // Where the newest turn's wall time went, from clocks the loop and the
        // worker already kept. The state of each leg is named, never guessed.
        let timing = &self.timing;
        let said = |what: Option<Duration>| {
            what.map_or_else(
                || "no reading".to_owned(),
                |value| format!("{:.1} ms", value.as_secs_f64() * 1_000.0),
            )
        };
        let tools_ms = format!("{:.1} ms", timing.tools.as_secs_f64() * 1_000.0);
        lines.push_str(&format!(
            "\n  turn timings: total {} · provider first output {} · shell processes {tools_ms} over {} call(s) · storage commit {}",
            said(timing.total),
            said(timing.provider),
            timing.tool_calls,
            said(timing.storage),
        ));
        lines.push_str(&format!(
            "\n  queue depth: {} · file loads in flight: {} · peak resident memory: {}",
            self.queued.len(),
            self.file_jobs.len(),
            peak_rss_kib().map_or_else(
                || "unknown on this platform".to_owned(),
                |kib| format!("{kib} KiB")
            ),
        ));
        if let Some(report) = self.status.context {
            lines.push_str(&format!(
                "\n  context: {} messages, about {} tokens",
                report.messages,
                format_tokens(report.estimated_tokens as u64),
            ));
            if let Some(window) = self.status.context_window {
                lines.push_str(&format!(" of {}", format_tokens(window as u64)));
            }
        }
        self.transcript.push_notice(lines);
    }

    pub(super) fn show_cost(&mut self) {
        let Some(usage) = self.status.usage else {
            self.transcript
                .push_notice("no tokens have been reported yet");
            return;
        };
        self.transcript.push_notice(format!(
            "tokens: {} in / {} out / {} total over {} steps",
            format_tokens(usage.input_tokens),
            format_tokens(usage.output_tokens),
            format_tokens(usage.total_tokens()),
            usage.steps
        ));
    }

    /// `/mcp`: every configured server, its transport and its state.
    pub(super) fn list_mcp(&mut self) {
        if self.mcp.is_empty() {
            self.transcript.push_notice("no MCP servers are configured");
            return;
        }
        for server in &self.mcp {
            let state = if server.connecting {
                "connecting".to_owned()
            } else {
                match &server.error {
                    Some(error) => format!("failed: {error}"),
                    None if server.tools == 1 => "1 tool".to_owned(),
                    None => format!("{} tools", server.tools),
                }
            };
            self.transcript
                .push_notice(format!("{}  {}  {state}", server.name, server.transport));
        }
    }

    pub(super) fn list_tools(&mut self) {
        if self.tools.is_empty() {
            self.transcript.push_notice("no tools are registered");
            return;
        }
        for name in &self.tools {
            self.transcript.push_notice(name.clone());
        }
    }

    /// `/version`: the line the person sees, in the product's name.
    pub(super) fn version(&mut self) {
        self.transcript.push_notice(format!(
            "Niki Agent {} (Rust client)",
            env!("CARGO_PKG_VERSION")
        ));
    }

    /// `/takes`: start takes of a prompt, list them, show or keep one, or
    /// drop them.
    pub(super) fn takes_command(&mut self, argument: Option<&str>) {
        let argument = argument.map(str::trim).unwrap_or("");
        let mut words = argument.splitn(2, char::is_whitespace);
        let verb = words.next().unwrap_or("");
        let rest = words.next().unwrap_or("").trim();
        let number = || rest.parse::<usize>().ok();
        match verb {
            "" => match &self.takes {
                Some(set) => {
                    for line in set.lines() {
                        self.transcript.push_notice(line);
                    }
                }
                None => self.transcript.push_notice(
                    "usage: /takes [2|3] <prompt> runs the prompt in separate worktrees; \
                     /takes lists them, /takes diff <n>, /takes keep <n>, /takes drop",
                ),
            },
            "drop" => match self.takes.take() {
                Some(mut set) => {
                    set.discard();
                    self.transcript
                        .push_notice("dropped the takes and removed their worktrees");
                }
                None => self.transcript.push_notice("there are no takes to drop"),
            },
            "diff" => {
                let Some(set) = &self.takes else {
                    self.transcript
                        .push_notice("there are no takes; /takes <prompt> starts some");
                    return;
                };
                let Some(number) = number() else {
                    self.transcript.push_notice("usage: /takes diff <n>");
                    return;
                };
                match set.patch(number) {
                    Ok(patch) if patch.trim().is_empty() => self
                        .transcript
                        .push_notice(format!("take {number} changed nothing")),
                    Ok(patch) => {
                        let width = usize::from(self.viewport.0.max(40)).saturating_sub(4);
                        let files =
                            diff_source::file_changes(&patch, width, &diff_theme(self.palette));
                        self.transcript
                            .push_notice(format!("take {number}: {}", plural(files.len(), "file")));
                        for file in files {
                            match file.note {
                                Some(note) => self
                                    .transcript
                                    .push_notice(format!("{}: {note}", file.path)),
                                None => self.transcript.push_diff(&file.path, file.rendered),
                            }
                        }
                    }
                    Err(error) => self.transcript.push_notice(error),
                }
            }
            "keep" => {
                if self.refuse_while_busy("/takes keep") {
                    return;
                }
                let Some(number) = number() else {
                    self.transcript.push_notice("usage: /takes keep <n>");
                    return;
                };
                let Some(set) = self.takes.as_mut() else {
                    self.transcript.push_notice("there are no takes to keep");
                    return;
                };
                let prompt = set.prompt.clone();
                match set.keep(number) {
                    Ok(line) => {
                        self.takes = None;
                        self.edit_serial = self.edit_serial.saturating_add(1);
                        self.changes = None;
                        self.model_note = Some(format!(
                            "[The person applied take {number} of a separate attempt at \"{}\" \
                             to the working tree. Files may differ from what you last read; read \
                             them again before relying on them.]",
                            prompt.replace('"', "'")
                        ));
                        self.transcript.push_notice(line);
                    }
                    Err(error) => self.transcript.push_notice(error),
                }
            }
            _ => {
                let (count, prompt) = match verb.parse::<usize>() {
                    Ok(count) => (count, rest),
                    Err(_) => (2, argument),
                };
                if prompt.is_empty() {
                    self.transcript.push_notice("usage: /takes [2|3] <prompt>");
                    return;
                }
                if !(2..=crate::takes::MAX_TAKES).contains(&count) {
                    self.transcript
                        .push_notice(format!("takes run 2 or 3 attempts, not {count}"));
                    return;
                }
                if self.takes_running() {
                    self.transcript.push_notice(
                        "takes are still running; /takes drop stops them before starting more",
                    );
                    return;
                }
                let Some(runner) = self.take_runner.clone() else {
                    self.transcript
                        .push_notice("takes are not available in this build");
                    return;
                };
                // Older takes go first, so their worktrees never outlive the
                // set that replaces them.
                if let Some(mut old) = self.takes.take() {
                    old.discard();
                }
                let mode = match self.status.mode {
                    Mode::Manual => "auto",
                    other => other.label(),
                };
                let system = self.refresh_system.as_ref().map(|compose| compose());
                match crate::takes::TakeSet::start(
                    &runner,
                    Path::new(&self.status.cwd),
                    prompt,
                    &self.status.model,
                    mode,
                    system.as_deref(),
                    count,
                ) {
                    Ok(set) => {
                        self.transcript.push_notice(format!(
                            "started {count} takes in separate worktrees with {} in {mode} mode; \
                             each runs the prompt once, so this costs about {count}× the tokens. \
                             Your working tree is not touched until /takes keep <n>",
                            self.status.model
                        ));
                        self.takes = Some(set);
                    }
                    Err(error) => self.transcript.push_notice(error),
                }
            }
        }
    }

    /// Put back every file the newest editing turn changed.
    ///
    /// A file is restored only while it still holds exactly what that turn
    /// left; a file someone changed since is reported and left alone, so an
    /// undo never overwrites later work. A file the turn created is removed.
    /// The next prompt tells the model which files went back.
    pub(super) fn undo(&mut self) {
        if self.undoable.is_empty() {
            self.transcript
                .push_notice("nothing to undo: no turn in this session changed a file");
            return;
        }
        let records = std::mem::take(&mut self.undoable);
        let mut paths: Vec<&PathBuf> = Vec::new();
        for record in &records {
            if !paths.contains(&&record.path) {
                paths.push(&record.path);
            }
        }
        let root = PathBuf::from(&self.status.cwd);
        let shown = |path: &Path| {
            path.strip_prefix(&root)
                .unwrap_or(path)
                .display()
                .to_string()
        };
        let mut restored = Vec::new();
        let mut skipped = Vec::new();
        for path in paths {
            let mut writes = records.iter().filter(|record| &record.path == path);
            // INFALLIBLE: `path` was taken from these records.
            let Some(first) = writes.next() else {
                continue;
            };
            let last = writes.next_back().unwrap_or(first);
            let current = match std::fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    skipped.push(format!("{} ({error})", shown(path)));
                    continue;
                }
            };
            if !last.holds(current.as_deref()) {
                skipped.push(format!("{} (changed after the turn wrote it)", shown(path)));
                continue;
            }
            let outcome = match (&first.before_sha, &first.before_text) {
                (None, _) => match std::fs::remove_file(path) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok("removed"),
                },
                (Some(_), Some(text)) => std::fs::write(path, text).map(|()| "restored"),
                (Some(_), None) => {
                    skipped.push(format!(
                        "{} (its earlier content was not kept: binary or over 256 KiB)",
                        shown(path)
                    ));
                    continue;
                }
            };
            match outcome {
                Ok(word) => restored.push(format!("{} {word}", shown(path))),
                Err(error) => skipped.push(format!("{} ({error})", shown(path))),
            }
        }
        if !restored.is_empty() {
            self.edit_serial = self.edit_serial.saturating_add(1);
            self.changes = None;
            self.model_note = Some(format!(
                "[The person undid your file changes from an earlier turn: {}. Those files are \
                 back to how they were before that turn; read them again before relying on \
                 their contents.]",
                restored.join(", ")
            ));
        }
        let mut line = if restored.is_empty() {
            "undo put nothing back".to_owned()
        } else {
            format!("undo: {}", restored.join(", "))
        };
        if !skipped.is_empty() {
            line.push_str(&format!("; left alone: {}", skipped.join(", ")));
        }
        if !restored.is_empty() {
            line.push_str("; the next prompt tells the model");
        }
        self.transcript.push_notice(line);
    }

    /// Print the background processes the turns started, one row each.
    pub(super) fn list_processes(&mut self) -> Option<Command> {
        let Some(processes) = self.processes.clone() else {
            self.transcript.push_notice("no background processes");
            return None;
        };
        let listed = processes.list();
        if listed.is_empty() {
            self.transcript.push_notice(
                "no background processes; a turn starts one with `background: true` on the shell tool",
            );
            return None;
        }
        for info in listed {
            self.transcript.push_notice(format!(
                "process {} · {} · {} · {}",
                info.id,
                info.state.label(),
                format_elapsed(info.elapsed),
                info.command
            ));
        }
        None
    }

    /// Ask one background process to end, by the id `/ps` printed.
    pub(super) fn stop_process(&mut self, argument: Option<&str>) -> Option<Command> {
        let Some(processes) = self.processes.clone() else {
            self.transcript.push_notice("no background processes");
            return None;
        };
        let Some(argument) = argument else {
            self.transcript
                .push_notice("usage: /stop <id>; /ps lists the ids");
            return None;
        };
        let Ok(id) = argument.parse::<u64>() else {
            self.transcript.push_notice(format!(
                "`{argument}` is not a process id; /ps lists the ids"
            ));
            return None;
        };
        match processes.stop(id) {
            StopOutcome::Signalled => self
                .transcript
                .push_notice(format!("stop requested for process {id}")),
            StopOutcome::AlreadyFinished => self
                .transcript
                .push_notice(format!("process {id} had already finished")),
            StopOutcome::Unknown => self
                .transcript
                .push_notice(format!("no background process {id}")),
        }
        None
    }

    /// Refuse a command that would pull rows out from under a running turn.
    pub(super) fn refuse_while_busy(&mut self, command: &str) -> bool {
        if !self.status.turn.is_busy() {
            return false;
        }
        self.transcript.push_notice(format!(
            "{command} waits until the turn finishes; press ctrl+c to stop it"
        ));
        true
    }
}
