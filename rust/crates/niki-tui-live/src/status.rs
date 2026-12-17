use std::time::Duration;

use niki_agent::{ContextReport, SessionUsage, Usage};
use niki_config::ReasoningEffort;
use niki_policy::{Mode, WriteAccess};

/// What the running turn is doing, in the words the status bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnState {
    /// No turn is running.
    Idle,
    /// The model or a tool is working.
    Working,
    /// The turn is waiting for the person to approve a command.
    Waiting,
    /// The turn stopped short of its own end: a step or output limit. What it
    /// produced is kept, and it is not a finished turn.
    Incomplete,
    /// The person stopped the turn; what it produced is still on screen.
    Cancelled,
    /// The turn ended on a provider failure.
    Failed,
}

impl TurnState {
    /// The label the status bar shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Waiting => "waiting for you",
            Self::Incomplete => "incomplete",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    /// Whether the turn is still running.
    #[must_use]
    pub fn is_busy(self) -> bool {
        matches!(self, Self::Working | Self::Waiting)
    }
}

/// The one-line summary under the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Model identifier as the provider names it.
    pub model: String,
    /// Approval mode in force.
    pub mode: Mode,
    /// Reasoning effort requested from the model, when one is set.
    pub effort: Option<ReasoningEffort>,
    /// Whether the file tools may write at all.
    pub writes: WriteAccess,
    /// What the turn is doing.
    pub turn: TurnState,
    /// Tokens reported so far, when the provider reports them.
    pub tokens: Usage,
    /// The conversation's estimated size, once the agent reports one.
    pub context: Option<ContextReport>,
    /// What the session has spent, once the agent reports it.
    pub usage: Option<SessionUsage>,
    /// The model's context window, when the host knows one.
    pub context_window: Option<usize>,
    /// The checked-out branch, when the workspace is a repository.
    pub git_branch: Option<String>,
    /// Working directory the tools are rooted at.
    pub cwd: String,
    /// Which boundary a shell command runs inside.
    pub execution: niki_exec::Profile,
}

impl Status {
    /// Build a status line for a fresh session.
    #[must_use]
    pub fn new(model: impl Into<String>, mode: Mode, cwd: impl Into<String>) -> Self {
        let model = model.into();
        Self {
            context_window: window_for(&model),
            model,
            mode,
            effort: None,
            writes: WriteAccess::default(),
            turn: TurnState::Idle,
            tokens: Usage::default(),
            context: None,
            usage: None,
            git_branch: None,
            cwd: cwd.into(),
            execution: niki_exec::Profile::Host,
        }
    }

    /// Say which boundary shell commands run inside.
    pub fn set_execution(&mut self, profile: niki_exec::Profile) {
        self.execution = profile;
    }

    /// Record the reasoning effort in force, or clear it to the provider
    /// default.
    pub fn set_effort(&mut self, effort: Option<ReasoningEffort>) {
        self.effort = effort;
    }

    /// The effort field shown beside the mode when one is set.
    fn effort_field(&self) -> Option<String> {
        self.effort
            .map(|effort| format!("effort {}", effort.label()))
    }

    /// Name the checked-out branch, if the workspace has one.
    pub fn set_branch(&mut self, branch: Option<String>) {
        self.git_branch = branch.filter(|branch| !branch.is_empty() && branch != "HEAD");
    }

    /// Switch the model the bar names, and the context window it measures
    /// against.
    pub fn set_model(&mut self, spec: &str) {
        spec.clone_into(&mut self.model);
        self.context_window = window_for(spec);
    }

    /// Remember the agent's context report and session usage.
    pub fn set_context(&mut self, report: ContextReport, usage: SessionUsage) {
        self.context = Some(report);
        self.usage = Some(usage);
    }

    /// The context field: a percentage when the window is known, otherwise the
    /// estimated token count.
    #[must_use]
    pub fn context_label(&self) -> Option<String> {
        let report = self.context?;
        Some(format_context(report.estimated_tokens, self.context_window))
    }

    /// The session's input and output tokens together, when there are any.
    #[must_use]
    pub fn total_label(&self) -> Option<String> {
        let total = match self.usage {
            Some(usage) => usage.total_tokens(),
            None if self.tokens == Usage::default() => return None,
            None => self.tokens.input_tokens + self.tokens.output_tokens,
        };
        Some(format!("{} tok", format_tokens(total)))
    }

    /// The state line: what the session is, without counts.
    ///
    /// Model, approval mode, what the turn is doing and the directory the tools
    /// are rooted at. Token and context accounting lives on its own line, so a
    /// long session never pushes the directory off the screen.
    #[must_use]
    pub fn state_line(&self, separator: &str, spinner: Option<char>) -> String {
        let mut fields = vec![self.model.clone(), self.mode.label().to_owned()];
        fields.extend(self.effort_field());
        if self.writes.is_denied() {
            fields.push(self.writes.label().to_owned());
        }
        fields.extend(self.git_branch.clone());
        let mut state = self.turn.label().to_owned();
        if let Some(spinner) = spinner {
            state.push(' ');
            state.push(spinner);
        }
        fields.push(state);
        fields.push(self.cwd.clone());
        fields.join(separator)
    }

    /// The state line without the turn field: everything that is true for the
    /// whole session.
    #[must_use]
    pub fn context_line(&self, separator: &str) -> String {
        let mut fields = vec![self.model.clone(), self.mode.label().to_owned()];
        fields.extend(self.effort_field());
        if self.writes.is_denied() {
            fields.push(self.writes.label().to_owned());
        }
        fields.extend(self.git_branch.clone());
        fields.push(self.cwd.clone());
        fields.join(separator)
    }

    /// The context and token accounting, once there is anything to report.
    #[must_use]
    pub fn accounting(&self, separator: &str) -> Option<String> {
        let mut fields = Vec::new();
        if let Some(context) = self.context_label() {
            fields.push(context);
        }
        if let Some(tokens) = self.total_label() {
            fields.push(tokens);
        }
        if fields.is_empty() {
            None
        } else {
            Some(fields.join(separator))
        }
    }
}

/// The context field for a token count and an optional window.
///
/// A window of zero is treated as unknown rather than dividing by it.
#[must_use]
pub fn format_context(tokens: usize, window: Option<usize>) -> String {
    match window.and_then(|window| context_percentage(tokens, window)) {
        Some(percent) => format!("ctx {percent}%"),
        None => format!(
            "ctx {} tok",
            format_tokens(u64::try_from(tokens).unwrap_or(u64::MAX))
        ),
    }
}

/// The whole percentage of `window` that `tokens` occupies, rounded half up.
#[must_use]
pub fn context_percentage(tokens: usize, window: usize) -> Option<u32> {
    if window == 0 {
        return None;
    }
    let tokens = u128::try_from(tokens).ok()?;
    let window = u128::try_from(window).ok()?;
    let percent = (tokens.saturating_mul(100).saturating_add(window / 2)) / window;
    u32::try_from(percent).ok()
}

/// The elapsed seconds of a running turn, in the shortest readable form.
///
/// `12s`, `1m 05s`, `1h 00m 05s` — the same shape the reference client uses so
/// two clock readings a minute apart are comparable at a glance.
#[must_use]
pub fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        return format!("{seconds}s");
    }
    if seconds < 3_600 {
        return format!("{}m {:02}s", seconds / 60, seconds % 60);
    }
    format!(
        "{}h {:02}m {:02}s",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

/// How long a plain model wait stays `Thinking` before it says
/// `Thinking harder`.
pub const THINKING_HARDER_AFTER: Duration = Duration::from_secs(12);

/// How long a plain model wait runs before it says `Taking longer`.
pub const TAKING_LONGER_AFTER: Duration = Duration::from_secs(30);

/// The busy-row phrase for a plain model wait that has lasted `elapsed`.
///
/// The provider reports no reasoning events, so the two later phrases are
/// derived from silence: a wait long enough to notice says so without
/// pretending to know what the model is doing between deltas.
#[must_use]
pub fn thinking_label(elapsed: Duration) -> &'static str {
    if elapsed >= TAKING_LONGER_AFTER {
        "Taking longer"
    } else if elapsed >= THINKING_HARDER_AFTER {
        "Thinking harder"
    } else {
        "Thinking"
    }
}

/// A two-or-three-word label for a tool call, for the busy row.
///
/// The arguments come from the model and are treated as untrusted text:
/// control characters are removed and names are clipped, so a path cannot
/// inject a terminal escape or push the clock off the row.
#[must_use]
pub fn tool_label(name: &str, arguments: &str) -> String {
    let path = || {
        argument_str(arguments, &["file_path", "path"])
            .as_deref()
            .and_then(file_name)
            .map(|file| clip_label(file, 20))
    };
    match name {
        "read_file" => path().map_or_else(
            || "Reading file".to_owned(),
            |file| format!("Reading {file}"),
        ),
        "write_file" => path().map_or_else(
            || "Writing file".to_owned(),
            |file| format!("Writing {file}"),
        ),
        "edit_file" => path().map_or_else(
            || "Editing file".to_owned(),
            |file| format!("Editing {file}"),
        ),
        "list_dir" => "Listing files".to_owned(),
        "grep" => "Searching code".to_owned(),
        "glob" => "Finding files".to_owned(),
        "shell" => shell_label(arguments),
        "web_fetch" => "Fetching page".to_owned(),
        "web_search" => "Searching web".to_owned(),
        "request_user_input" => "Waiting for input".to_owned(),
        "task" => "Running subagent".to_owned(),
        "tasks" => "Running subagents".to_owned(),
        "recall" => "Searching archive".to_owned(),
        _ => {
            let short = name.rsplit("__").next().unwrap_or(name);
            let short = short.rsplit('.').next().unwrap_or(short);
            let short = clip_label(short, 18);
            if short.is_empty() {
                "Running tool".to_owned()
            } else {
                format!("Calling {short}")
            }
        }
    }
}

fn argument_str(arguments: &str, keys: &[&str]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    keys.iter()
        .find_map(|key| value.get(*key).and_then(serde_json::Value::as_str))
        .map(str::to_owned)
}

/// The last path component, ignoring empty trailing separators.
fn file_name(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .map(str::trim)
}

/// One line with control characters dropped and a character bound.
fn clip_label(text: &str, limit: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|character| !character.is_control())
        .take(limit.saturating_add(1))
        .collect();
    if cleaned.chars().count() > limit {
        format!("{}…", cleaned.chars().take(limit).collect::<String>())
    } else {
        cleaned.trim().to_owned()
    }
}

/// The busy-row phrase for a shell command, in two or three words.
///
/// The command is classified by its first meaningful segment so a long
/// pipeline does not widen the row or echo a secret from its arguments.
fn shell_label(arguments: &str) -> String {
    let Some(command) = argument_str(arguments, &["command"]) else {
        return "Running command".to_owned();
    };
    let segment = command
        .lines()
        .next()
        .unwrap_or("")
        .split(['&', ';', '|'])
        .map(str::trim)
        .find(|segment| !segment.is_empty() && !is_shell_wrapper(segment))
        .unwrap_or(command.as_str());
    let mut words = segment
        .split_whitespace()
        .filter(|word| !(word.contains('=') && !word.starts_with('-')));
    let Some(program) = words.next() else {
        return "Running command".to_owned();
    };
    let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let program = program.to_ascii_lowercase();
    let subcommand = words.next().map(str::to_ascii_lowercase);
    let sub = subcommand.as_deref();
    match (program.as_str(), sub) {
        ("cargo", Some("test" | "nextest")) => "Running tests".to_owned(),
        ("cargo", Some("bench")) => "Running benchmarks".to_owned(),
        ("cargo", Some("fmt")) => "Formatting code".to_owned(),
        ("cargo", Some("clippy")) => "Linting code".to_owned(),
        ("cargo", Some("build")) => "Building project".to_owned(),
        ("cargo", Some("check")) => "Checking project".to_owned(),
        ("cargo", Some("run")) => "Running program".to_owned(),
        ("cargo", Some("doc")) => "Building docs".to_owned(),
        ("cargo", Some("add" | "install")) => "Installing packages".to_owned(),
        ("cargo", _) => "Running cargo".to_owned(),
        ("npm" | "pnpm" | "yarn" | "bun", Some("test" | "check" | "lint")) => {
            "Running tests".to_owned()
        }
        ("npm" | "pnpm" | "yarn" | "bun", Some("install" | "add" | "i")) => {
            "Installing packages".to_owned()
        }
        ("npm" | "pnpm" | "yarn" | "bun", Some("build")) => "Building project".to_owned(),
        ("npm" | "pnpm" | "yarn" | "bun", Some("run")) => "Running program".to_owned(),
        ("npm" | "pnpm" | "yarn" | "bun", _) => "Running script".to_owned(),
        ("pytest" | "jest" | "vitest" | "mocha" | "rspec" | "phpunit", _) => {
            "Running tests".to_owned()
        }
        ("go", Some("test")) => "Running tests".to_owned(),
        ("go", Some("build")) => "Building project".to_owned(),
        ("go", Some("run")) => "Running program".to_owned(),
        ("go", _) => "Running go".to_owned(),
        ("git", Some("diff" | "status" | "show" | "log")) => "Checking changes".to_owned(),
        ("git", Some("commit")) => "Committing changes".to_owned(),
        ("git", Some("push")) => "Pushing changes".to_owned(),
        ("git", Some("pull" | "fetch" | "clone")) => "Fetching changes".to_owned(),
        ("git", Some("checkout" | "switch" | "rebase" | "merge")) => "Updating branch".to_owned(),
        ("git", _) => "Running git".to_owned(),
        ("ls" | "dir" | "tree", _) => "Listing files".to_owned(),
        ("rg" | "grep" | "ag", _) => "Searching code".to_owned(),
        ("find" | "fd", _) => "Finding files".to_owned(),
        ("rm" | "mv" | "cp" | "mkdir" | "touch" | "chmod", _) => "Changing files".to_owned(),
        ("curl" | "wget", _) => "Fetching data".to_owned(),
        ("cat" | "head" | "tail" | "less", _) => "Reading file".to_owned(),
        ("make", _) => "Building project".to_owned(),
        ("python" | "python3" | "node" | "deno" | "ruby" | "perl", _) => {
            "Running script".to_owned()
        }
        ("docker", _) => "Using containers".to_owned(),
        ("sh" | "bash" | "zsh", _) => "Running shell".to_owned(),
        _ => "Running command".to_owned(),
    }
}

/// Whether a shell segment only sets up the next command (`cd`, an
/// environment assignment) rather than doing work of its own.
fn is_shell_wrapper(segment: &str) -> bool {
    let Some(first) = segment.split_whitespace().next() else {
        return true;
    };
    matches!(first, "cd" | "export" | "source" | "pushd" | "popd")
        || (first.contains('=') && !first.starts_with('-'))
}

/// `count` with a comma between each group of three digits.
#[must_use]
pub fn format_tokens(count: u64) -> String {
    let digits = count.to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
}

/// A token count in the shortest form a closing line can carry.
///
/// `480`, `1.2k`, `2k`, `28k`, `1.3M` — one decimal, rounded to the nearest
/// tenth, and a trailing `.0` dropped.
#[must_use]
pub fn format_compact_tokens(count: u64) -> String {
    if count < 1_000 {
        return count.to_string();
    }
    let (unit, scale) = if count < 1_000_000 {
        ("k", 100)
    } else {
        ("M", 100_000)
    };
    let tenths = (count + scale / 2) / scale;
    if tenths.is_multiple_of(10) {
        format!("{}{unit}", tenths / 10)
    } else {
        format!("{}.{}{unit}", tenths / 10, tenths % 10)
    }
}

/// How a turn ended, in the words its closing line uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnResult {
    /// The turn ended on its own terms.
    Done,
    /// The turn stopped short of its own end: a step or output limit.
    Incomplete,
    /// The person stopped it; what it produced is kept.
    Stopped,
    /// The turn ended on a provider or tool failure.
    Failed,
}

/// What one finished turn did, ready to be written as one line.
///
/// Every field except `result` may be unknown, and an unknown field is left out
/// rather than printed as a zero: a provider that reports no tokens has not
/// spent none, and a turn whose clock never ran has no duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSummary {
    /// How the turn ended.
    pub result: TurnResult,
    /// Wall time from the first event to the last, when the clock was running.
    pub elapsed: Option<Duration>,
    /// Completion tokens the provider reported for the turn.
    pub output_tokens: u64,
    /// Files a successful tool call wrote or edited.
    pub files: usize,
    /// Tool calls the run made.
    pub tool_calls: usize,
    /// The provider's message, for a failed turn.
    pub failure: Option<String>,
}

impl TurnSummary {
    /// The closing line, fields joined by `separator`.
    #[must_use]
    pub fn line(&self, separator: &str) -> String {
        let mut parts = vec![match self.result {
            TurnResult::Done => "done".to_owned(),
            TurnResult::Incomplete => "incomplete".to_owned(),
            TurnResult::Stopped => "stopped".to_owned(),
            TurnResult::Failed => "failed".to_owned(),
        }];
        if let Some(elapsed) = self.elapsed {
            parts.push(format_elapsed(elapsed));
        }
        if self.output_tokens > 0 {
            parts.push(format!("{} out", format_compact_tokens(self.output_tokens)));
        }
        if self.files > 0 {
            parts.push(count_of(self.files, "file changed", "files changed"));
        }
        if self.tool_calls > 0 {
            parts.push(count_of(self.tool_calls, "tool call", "tool calls"));
        }
        if self.result == TurnResult::Failed {
            if let Some(failure) = &self.failure {
                let failure = clip_line(failure, 120);
                if !failure.is_empty() {
                    parts.push(failure);
                }
            }
            parts.push("send a new prompt to continue".to_owned());
        }
        parts.join(separator)
    }
}

fn count_of(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// The first line of a message, shortened to `limit` characters.
fn clip_line(text: &str, limit: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() > limit {
        format!("{}…", line.chars().take(limit).collect::<String>())
    } else {
        line.to_owned()
    }
}

/// One line describing what `/context` prints.
#[must_use]
pub fn describe_context(report: ContextReport, usage: SessionUsage) -> String {
    format!(
        "context: {} messages, {} estimated tokens, last {} in / {} out, {} steps, {} session tokens",
        report.messages,
        format_tokens(u64::try_from(report.estimated_tokens).unwrap_or(u64::MAX)),
        format_tokens(report.last_input_tokens),
        format_tokens(report.last_output_tokens),
        report.steps,
        format_tokens(usage.total_tokens()),
    )
}

/// The published context window for a `provider:model` spec, when known.
fn window_for(spec: &str) -> Option<usize> {
    let model = spec.split_once(':').map_or(spec, |(_, model)| model);
    niki_provider::models::context_window(model).and_then(|window| usize::try_from(window).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status::new("mock:mock-model", Mode::Manual, "/work")
    }

    #[test]
    fn a_known_branch_sits_between_the_mode_and_the_turn() {
        let mut status = status();
        status.set_branch(Some("niki-agent".to_owned()));
        assert_eq!(
            status.state_line(" · ", None),
            "mock:mock-model · manual · niki-agent · idle · /work"
        );
        assert_eq!(
            status.context_line(" · "),
            "mock:mock-model · manual · niki-agent · /work"
        );
    }

    #[test]
    fn a_detached_head_is_not_a_branch() {
        let mut status = status();
        status.set_branch(Some("HEAD".to_owned()));
        assert_eq!(status.git_branch, None);
        status.set_branch(Some(String::new()));
        assert_eq!(status.git_branch, None);
        status.set_branch(None);
        assert_eq!(status.git_branch, None);
    }

    #[test]
    fn the_context_line_leaves_the_turn_out() {
        let mut status = status();
        status.turn = TurnState::Working;
        assert_eq!(
            status.context_line(" · "),
            "mock:mock-model · manual · /work"
        );
    }

    #[test]
    fn reasoning_effort_sits_after_the_mode_and_is_omitted_by_default() {
        let mut status = status();
        assert!(!status.context_line(" · ").contains("effort"));
        status.set_effort(Some(ReasoningEffort::High));
        assert_eq!(
            status.state_line(" · ", None),
            "mock:mock-model · manual · effort high · idle · /work"
        );
        assert_eq!(
            status.context_line(" · "),
            "mock:mock-model · manual · effort high · /work"
        );
        status.set_effort(None);
        assert_eq!(
            status.context_line(" · "),
            "mock:mock-model · manual · /work"
        );
    }

    #[test]
    fn a_read_only_session_says_so_after_the_mode() {
        let mut status = status();
        status.writes = WriteAccess::Deny;
        assert_eq!(
            status.context_line(" · "),
            "mock:mock-model · manual · read-only · /work"
        );
        assert_eq!(
            status.state_line(" · ", None),
            "mock:mock-model · manual · read-only · idle · /work"
        );
    }

    #[test]
    fn the_state_line_names_every_field_in_a_fixed_order() {
        let status = status();
        assert_eq!(
            status.state_line(" | ", None),
            "mock:mock-model | manual | idle | /work"
        );
        assert_eq!(status.accounting(" | "), None);
    }

    #[test]
    fn tokens_move_to_the_accounting_line_once_the_provider_reports_them() {
        let mut status = status();
        status.tokens = Usage {
            input_tokens: 12,
            output_tokens: 5,
        };
        assert_eq!(
            status.state_line(" | ", None),
            "mock:mock-model | manual | idle | /work",
            "the state line never carries counts"
        );
        assert_eq!(status.accounting(" | ").as_deref(), Some("17 tok"));
        assert_eq!(status.total_label().as_deref(), Some("17 tok"));
    }

    #[test]
    fn session_usage_overrides_the_per_run_counters() {
        let mut status = status();
        status.tokens = Usage {
            input_tokens: 12,
            output_tokens: 5,
        };
        status.set_context(
            ContextReport {
                messages: 4,
                estimated_tokens: 1_234,
                last_input_tokens: 900,
                last_output_tokens: 120,
                steps: 2,
            },
            SessionUsage {
                input_tokens: 1_000,
                output_tokens: 234,
                steps: 2,
            },
        );
        assert_eq!(
            status.accounting(" | ").as_deref(),
            Some("ctx 1,234 tok | 1,234 tok")
        );
    }

    #[test]
    fn a_known_window_shows_a_rounded_percentage() {
        let mut status = status();
        status.context_window = Some(8_000);
        status.set_context(
            ContextReport {
                messages: 1,
                estimated_tokens: 1_000,
                ..ContextReport::default()
            },
            SessionUsage::default(),
        );
        assert_eq!(status.context_label().as_deref(), Some("ctx 13%"));
        assert_eq!(status.accounting(" | ").as_deref(), Some("ctx 13% | 0 tok"));
        assert_eq!(
            status.state_line(" | ", None),
            "mock:mock-model | manual | idle | /work"
        );
    }

    #[test]
    fn an_unknown_window_shows_the_estimate_instead() {
        assert_eq!(format_context(1_234, None), "ctx 1,234 tok");
        assert_eq!(format_context(1_234, Some(0)), "ctx 1,234 tok");
        assert_eq!(format_context(1_234, Some(4_936)), "ctx 25%");
    }

    #[test]
    fn percentages_round_half_up_and_never_divide_by_zero() {
        assert_eq!(context_percentage(0, 100), Some(0));
        assert_eq!(context_percentage(1, 8), Some(13));
        assert_eq!(context_percentage(2, 3), Some(67));
        assert_eq!(context_percentage(7, 8), Some(88));
        assert_eq!(context_percentage(15, 16), Some(94));
        assert_eq!(context_percentage(150, 100), Some(150));
        assert_eq!(context_percentage(1, 0), None);
    }

    #[test]
    fn elapsed_reads_as_seconds_then_minutes_then_hours() {
        assert_eq!(format_elapsed(Duration::from_secs(0)), "0s");
        assert_eq!(format_elapsed(Duration::from_secs(59)), "59s");
        assert_eq!(format_elapsed(Duration::from_secs(60)), "1m 00s");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1m 05s");
        assert_eq!(format_elapsed(Duration::from_secs(3_599)), "59m 59s");
        assert_eq!(format_elapsed(Duration::from_secs(3_600)), "1h 00m 00s");
        assert_eq!(format_elapsed(Duration::from_secs(7_389)), "2h 03m 09s");
    }

    #[test]
    fn a_plain_wait_escalates_its_wording_with_time() {
        assert_eq!(thinking_label(Duration::ZERO), "Thinking");
        assert_eq!(
            thinking_label(THINKING_HARDER_AFTER - Duration::from_millis(1)),
            "Thinking"
        );
        assert_eq!(thinking_label(THINKING_HARDER_AFTER), "Thinking harder");
        assert_eq!(
            thinking_label(TAKING_LONGER_AFTER - Duration::from_millis(1)),
            "Thinking harder"
        );
        assert_eq!(thinking_label(TAKING_LONGER_AFTER), "Taking longer");
        assert_eq!(thinking_label(Duration::from_secs(600)), "Taking longer");
    }

    #[test]
    fn tool_labels_name_the_action_in_a_few_words() {
        assert_eq!(
            tool_label("read_file", r#"{"file_path":"src/app.rs"}"#),
            "Reading app.rs"
        );
        assert_eq!(
            tool_label("edit_file", r#"{"path":"rust/crates/lib.rs"}"#),
            "Editing lib.rs"
        );
        assert_eq!(
            tool_label("write_file", r#"{"file_path":""}"#),
            "Writing file"
        );
        assert_eq!(tool_label("list_dir", "{}"), "Listing files");
        assert_eq!(tool_label("grep", r#"{"pattern":"fn"}"#), "Searching code");
        assert_eq!(
            tool_label("glob", r#"{"pattern":"**/*.rs"}"#),
            "Finding files"
        );
        assert_eq!(
            tool_label("web_fetch", r#"{"url":"https://x"}"#),
            "Fetching page"
        );
        assert_eq!(
            tool_label("web_search", r#"{"query":"x"}"#),
            "Searching web"
        );
        assert_eq!(tool_label("request_user_input", "{}"), "Waiting for input");
        assert_eq!(tool_label("task", "{}"), "Running subagent");
        assert_eq!(tool_label("tasks", "{}"), "Running subagents");
        assert_eq!(tool_label("recall", "{}"), "Searching archive");
        assert_eq!(tool_label("mcp__docs__search", "{}"), "Calling search");
        assert_eq!(tool_label("unknown", "{}"), "Calling unknown");
        assert_eq!(tool_label("read_file", "not json"), "Reading file");
    }

    #[test]
    fn tool_labels_drop_control_characters_and_clip_long_names() {
        assert_eq!(
            tool_label("read_file", r#"{"file_path":"a/evil\u001b[31m.rs"}"#),
            "Reading evil[31m.rs"
        );
        let long = tool_label(
            "read_file",
            r#"{"file_path":"a/abcdefghijklmnopqrstuvwxyz.rs"}"#,
        );
        assert!(long.starts_with("Reading "), "{long}");
        assert!(long.ends_with('…'), "{long}");
        assert!(long.chars().count() <= "Reading ".len() + 21, "{long}");
    }

    #[test]
    fn shell_labels_classify_the_command_without_echoing_arguments() {
        let shell = |command: &str| tool_label("shell", &format!(r#"{{"command":"{command}"}}"#));
        assert_eq!(shell("cargo test --workspace"), "Running tests");
        assert_eq!(shell("cd rust && cargo clippy -j 2"), "Linting code");
        assert_eq!(
            shell("CARGO_TERM_COLOR=never cargo fmt --all"),
            "Formatting code"
        );
        assert_eq!(shell("cargo build --release"), "Building project");
        assert_eq!(shell("git diff --stat"), "Checking changes");
        assert_eq!(shell("rg TODO src"), "Searching code");
        assert_eq!(shell("rm -rf build"), "Changing files");
        assert_eq!(
            shell("echo secret-token-123"),
            "Running command",
            "arguments are never echoed"
        );
        assert_eq!(tool_label("shell", "not json"), "Running command");
    }

    #[test]
    fn token_counts_are_grouped_in_threes() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(1_000), "1,000");
        assert_eq!(format_tokens(12_345), "12,345");
        assert_eq!(format_tokens(1_234_567), "1,234,567");
    }

    #[test]
    fn the_context_description_names_every_field() {
        let line = describe_context(
            ContextReport {
                messages: 3,
                estimated_tokens: 1_234,
                last_input_tokens: 900,
                last_output_tokens: 120,
                steps: 2,
            },
            SessionUsage {
                input_tokens: 1_000,
                output_tokens: 234,
                steps: 2,
            },
        );
        assert_eq!(
            line,
            "context: 3 messages, 1,234 estimated tokens, last 900 in / 120 out, 2 steps, 1,234 session tokens"
        );
    }

    #[test]
    fn the_spinner_sits_inside_the_turn_field() {
        let mut status = status();
        status.turn = TurnState::Working;
        assert_eq!(
            status.state_line(" | ", Some('*')),
            "mock:mock-model | manual | working * | /work"
        );
        assert_eq!(
            status.state_line(" | ", None),
            "mock:mock-model | manual | working | /work"
        );
    }

    #[test]
    fn every_turn_state_has_a_label() {
        assert_eq!(TurnState::Idle.label(), "idle");
        assert_eq!(TurnState::Working.label(), "working");
        assert_eq!(TurnState::Waiting.label(), "waiting for you");
        assert_eq!(TurnState::Cancelled.label(), "cancelled");
        assert_eq!(TurnState::Failed.label(), "failed");
        assert!(TurnState::Working.is_busy());
        assert!(TurnState::Waiting.is_busy());
        assert!(!TurnState::Idle.is_busy());
        assert!(!TurnState::Cancelled.is_busy());
    }

    #[test]
    fn compact_tokens_round_to_one_decimal() {
        assert_eq!(format_compact_tokens(0), "0");
        assert_eq!(format_compact_tokens(480), "480");
        assert_eq!(format_compact_tokens(1_234), "1.2k");
        assert_eq!(format_compact_tokens(2_000), "2k");
        assert_eq!(format_compact_tokens(28_000), "28k");
        assert_eq!(format_compact_tokens(1_250_000), "1.3M");
    }

    fn ended() -> TurnSummary {
        TurnSummary {
            result: TurnResult::Done,
            elapsed: Some(Duration::from_secs(14)),
            output_tokens: 2_800,
            files: 1,
            tool_calls: 3,
            failure: None,
        }
    }

    #[test]
    fn a_done_summary_names_the_time_the_tokens_and_what_changed() {
        assert_eq!(
            ended().line(" · "),
            "done · 14s · 2.8k out · 1 file changed · 3 tool calls"
        );
        assert_eq!(
            ended().line(" | "),
            "done | 14s | 2.8k out | 1 file changed | 3 tool calls"
        );
    }

    #[test]
    fn a_stopped_summary_says_stopped_and_keeps_the_tallies() {
        let summary = TurnSummary {
            result: TurnResult::Stopped,
            output_tokens: 1_200,
            ..ended()
        };
        assert_eq!(
            summary.line(" · "),
            "stopped · 14s · 1.2k out · 1 file changed · 3 tool calls"
        );
    }

    #[test]
    fn a_failed_summary_names_the_failure_and_the_next_step() {
        let summary = TurnSummary {
            result: TurnResult::Failed,
            output_tokens: 0,
            files: 0,
            tool_calls: 0,
            failure: Some("provider mock failed: 503".to_owned()),
            ..ended()
        };
        assert_eq!(
            summary.line(" · "),
            "failed · 14s · provider mock failed: 503 · send a new prompt to continue"
        );
    }

    #[test]
    fn a_summary_omits_what_it_does_not_know() {
        let summary = TurnSummary {
            elapsed: None,
            output_tokens: 0,
            files: 0,
            tool_calls: 0,
            ..ended()
        };
        assert_eq!(
            summary.line(" · "),
            "done",
            "no clock, no tokens, no tallies"
        );

        let plural = TurnSummary {
            files: 2,
            tool_calls: 1,
            ..summary
        };
        assert_eq!(plural.line(" · "), "done · 2 files changed · 1 tool call");
    }

    #[test]
    fn a_failure_message_keeps_to_one_line() {
        let summary = TurnSummary {
            result: TurnResult::Failed,
            output_tokens: 0,
            files: 0,
            tool_calls: 0,
            failure: Some("the stream broke\nafter one chunk".to_owned()),
            ..ended()
        };
        assert_eq!(
            summary.line(" · "),
            "failed · 14s · the stream broke · send a new prompt to continue"
        );
    }
}
