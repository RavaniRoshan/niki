//! The screen's own state: the composer, the transcript, the status bar and the
//! keys that move between them.
//!
//! Everything here is synchronous and terminal-free, so a test can type a
//! prompt, feed [`AgentEvent`]s and assert exactly what the screen would draw
//! (RULES.md 8, 4).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use niki_agent::{
    AgentEvent, Approval, ApprovalRequest, Compaction, ContextReport, RunOutcome, SessionUsage,
    StopReason, Usage,
};
use niki_commands::SlashCommand;
use niki_config::{Config, Protocol};
use niki_policy::{
    AllowList, Decision, LocalCheckGate, Mode, ProgramAllow, WriteAccess, classify_local_check,
    decide,
};
use niki_provider::{Image, Message};
use niki_render::{DiffTheme, Glyphs};
use niki_session::{SavedImage, SessionId, SessionStore, Summary, TurnRow};
use niki_skills::SkillCatalog;
use niki_tools::{AskRequest, CommandOutcome, ProcessInfo, ProcessState, Processes, StopOutcome};
use niki_tui::{Action, Keymap, chord_label};
use niki_tui_modals::{
    ApprovalModal, ConnectModal, ConnectRequest, DraftEntry, DraftPicker, HelpOverlay, Modal,
    ModelPicker, Outcome, PaletteEntry, PaletteKind, PaletteModal, QuestionModal, QuestionReply,
    ReceiptItem, ReceiptModal, ReceiptTarget, Setting, SettingsModal, SettingsState, StatusCard,
    StatusField, ThreadEntry, ThreadPicker, TrustModal, describe,
};
use niki_tui_themes::{Effects, GlyphMode, Motion, NIKI, PALETTES, Palette, next_palette, palette};

use crate::arguments::{ArgumentCompletion, ArgumentSources, Choice};
use crate::attach;
use crate::change::{self, Anchor, ChangeSet, EditRecord, Scope};
use crate::checks::{self, CheckRecord};
use crate::completion::Completion;
use crate::composer::Composer;
use crate::diagnostics::{FrameStats, TurnTiming, peak_rss_kib};
use crate::diff_source::{self, DiffSection};
use crate::history::History;
use crate::motion;
use crate::review;
use crate::scroll::Scroll;
use crate::status::{
    Status, TurnResult, TurnState, TurnSummary, context_percentage, describe_context,
    format_elapsed, format_tokens, thinking_label, tool_label,
};
use crate::status_script::StatusScript;
use crate::transcript::{Row, RowKind, Transcript};
use crate::transcript_overlay::TranscriptOverlay;
use crate::usage::CommandUsage;
use crate::workspace::{
    AnchorState, Band, DockTab, Inspector, Pane, RailEntry, RailMode, RailState, SplitterKind,
    WorkspaceState, attachment_reference,
};

mod commands;
mod diff_view;
mod panes;
mod sessions;
mod settings;

/// Lines the composer grows to before it scrolls its own text.
const MAX_COMPOSER_LINES: u16 = 5;
/// Lines one wheel notch moves the transcript.
pub const WHEEL_LINES: usize = 3;
/// Newest rows `/compact` keeps in the view.
const COMPACT_KEEP_ROWS: usize = 12;
/// How many sessions `/resume` lists.
const RESUME_LIMIT: usize = 20;
/// How long after one Esc a second one restores the last prompt.
const BACKTRACK_WINDOW: Duration = Duration::from_secs(2);
/// Longest paste kept in the composer as text, in characters.
const PASTE_LIMIT_CHARS: usize = 400;
/// Most lines a paste may have before it collapses to a chip.
const PASTE_LIMIT_LINES: usize = 8;
/// Sessions whose unsent draft is kept when the view switches away.
const DRAFT_SESSIONS: usize = 64;
/// How long a turn may run before its spinner animates, so a fast answer
/// does not flash a frame.
const SPINNER_DELAY: Duration = Duration::from_millis(150);
/// Sessions whose workspace selection and pin are remembered.
const WORKSPACE_MEMORY: usize = 32;

/// What one session had selected and pinned when the person left it.
///
/// This is view state, not model history: the transcript, the agent and the
/// store are unaffected by a switch. A pinned anchor is restored by identity
/// and the change view re-collects, so an edit that moved the hunk shows as
/// `moved` or `stale` rather than silently pointing at a different line.
#[derive(Debug, Clone)]
struct WorkspaceSnapshot {
    /// Whether the workspace layout was open when the person left.
    open: bool,
    anchor: Option<Anchor>,
    selected: Option<usize>,
    pinned: Option<usize>,
    inspector: Inspector,
    scope: Scope,
    expanded: Option<String>,
    file: usize,
    hunk: usize,
    change_scroll: usize,
    transcript_scroll: usize,
    /// The pane the person left focused; defaults to the conversation in a
    /// view saved before focus was recorded.
    focus: Pane,
    rail_collapsed: bool,
    rail_width: u16,
    inspector_percent: u16,
    dock_height: u16,
    dock_open: bool,
    dock_tab: DockTab,
    inspector_open: bool,
    maximized: bool,
    max_conversation_width: Option<u16>,
    /// Tab descriptors (`file:<path>` names a document; its lines are read
    /// again on restore, never stored), empty in a view saved before tabs.
    inspector_tabs: Vec<String>,
    active_inspector_tab: usize,
    rail_mode: RailMode,
    /// The approval mode the person pinned, restored with the session.
    pinned_mode: Option<Mode>,
}

/// The display state a session reopens with, and the facts resume reports.
///
/// This is view state, never model history. It is stored as one opaque JSON row
/// beside the session so a restart can put the selection and the latest check
/// back without replaying or re-running anything.
#[derive(Debug, Clone)]
struct SavedView {
    snapshot: WorkspaceSnapshot,
    /// Command and exit word of the newest check when the view was saved.
    check: Option<(String, String)>,
    /// Digest of the change view the check belongs to, when one was collected.
    revision: Option<String>,
    /// `git HEAD` plus `git status` digest when the view was saved.
    tree: Option<String>,
    /// Manual planner sleep across a reopen, when one was in effect.
    planner_sleep: Option<crate::duo::SleepReason>,
    /// The local Duo return recap saved with the view, when Duo was in use.
    duo_recap: Option<String>,
}

impl SavedView {
    fn parse(value: &serde_json::Value) -> Option<Self> {
        if value.get("v")?.as_u64()? != 1 {
            return None;
        }
        let inspector = match value.get("inspector")?.as_str()? {
            "row" => Inspector::Row,
            "changes" => Inspector::Changes,
            "checks" => Inspector::Checks,
            "processes" => Inspector::Processes,
            "preview" => Inspector::Preview,
            "review" => Inspector::Review,
            _ => return None,
        };
        let scope = match value.get("scope")?.as_str()? {
            "this-turn" => Scope::ThisTurn,
            "working-tree" => Scope::WorkingTree,
            "all-files" => Scope::AllFiles,
            _ => return None,
        };
        let anchor = match value.get("anchor") {
            Some(serde_json::Value::Null) | None => None,
            Some(anchor) => Some(Anchor {
                path: anchor.get("path")?.as_str()?.to_owned(),
                fingerprint: anchor.get("fingerprint")?.as_str()?.to_owned(),
                old_start: u32::try_from(anchor.get("old_start")?.as_u64()?).ok()?,
                new_start: u32::try_from(anchor.get("new_start")?.as_u64()?).ok()?,
                new_end: u32::try_from(anchor.get("new_end")?.as_u64()?).ok()?,
            }),
        };
        let open = value
            .get("open")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let selected = value
            .get("selected")
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| usize::try_from(index).ok());
        let pinned = value
            .get("pinned")
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| usize::try_from(index).ok());
        let expanded = value
            .get("expanded")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let pinned_mode = value
            .get("pinned_mode")
            .and_then(serde_json::Value::as_str)
            .and_then(Mode::parse);
        // Layout fields are additive: a view saved before they existed opens
        // with the defaults a fresh workspace uses, and the stored `v` stays
        // 1 so an older binary can still read the fields it knows.
        let saved_u16 = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .and_then(|number| u16::try_from(number).ok())
        };
        let focus = value
            .get("focus")
            .and_then(serde_json::Value::as_str)
            .and_then(Pane::from_name)
            .unwrap_or(Pane::Conversation);
        let dock_tab = value
            .get("dock_tab")
            .and_then(serde_json::Value::as_str)
            .and_then(DockTab::from_name)
            .unwrap_or(DockTab::Checks);
        let inspector_open = value
            .get("inspector_open")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(matches!(
                inspector,
                Inspector::Changes
                    | Inspector::Checks
                    | Inspector::Processes
                    | Inspector::Preview
                    | Inspector::Review
            ));
        let max_conversation_width = match value.get("max_conversation_width") {
            Some(serde_json::Value::Null) | None => None,
            Some(number) => number
                .as_u64()
                .and_then(|number| u16::try_from(number).ok())
                .filter(|width| *width > 0),
        };
        let inspector_tabs: Vec<String> = value
            .get("inspector_tabs")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let inspector_tabs = if inspector_tabs.is_empty() {
            crate::workspace::InspectorTab::fixed()
                .into_iter()
                .map(|tab| tab.descriptor())
                .collect()
        } else {
            inspector_tabs
        };
        let active_inspector_tab = value
            .get("active_inspector_tab")
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| usize::try_from(index).ok())
            .unwrap_or(match inspector {
                Inspector::Row | Inspector::File => 0,
                Inspector::Changes => 1,
                Inspector::Checks => 2,
                Inspector::Processes => 3,
                Inspector::Review => 4,
                Inspector::Preview => 0,
            });
        let check = match value.get("check") {
            Some(serde_json::Value::Null) | None => None,
            Some(check) => Some((
                check.get("command")?.as_str()?.to_owned(),
                check.get("word")?.as_str()?.to_owned(),
            )),
        };
        let planner_sleep = match value
            .get("planner_sleep")
            .and_then(serde_json::Value::as_str)
        {
            Some("manual") => Some(crate::duo::SleepReason::Manual),
            Some("no-use") => Some(crate::duo::SleepReason::NoUsefulWork),
            _ => None,
        };
        let duo_recap = value
            .get("duo_recap")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        Some(Self {
            snapshot: WorkspaceSnapshot {
                open,
                anchor,
                selected,
                pinned,
                inspector,
                scope,
                expanded,
                file: usize::try_from(value.get("file")?.as_u64()?).ok()?,
                hunk: usize::try_from(value.get("hunk")?.as_u64()?).ok()?,
                change_scroll: usize::try_from(value.get("change_scroll")?.as_u64()?).ok()?,
                transcript_scroll: usize::try_from(value.get("transcript_scroll")?.as_u64()?)
                    .ok()?,
                focus,
                rail_collapsed: value
                    .get("rail_collapsed")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                rail_mode: value
                    .get("rail_mode")
                    .and_then(serde_json::Value::as_str)
                    .and_then(RailMode::from_name)
                    .unwrap_or_default(),
                rail_width: saved_u16("rail_width").unwrap_or(26),
                inspector_percent: saved_u16("inspector_percent").unwrap_or(34),
                dock_height: saved_u16("dock_height").unwrap_or(8),
                dock_open: value
                    .get("dock_open")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                dock_tab,
                inspector_open,
                maximized: value
                    .get("maximized")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                max_conversation_width,
                inspector_tabs,
                active_inspector_tab,
                pinned_mode,
            },
            check,
            revision: value
                .get("revision")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            tree: value
                .get("tree")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            planner_sleep,
            duo_recap,
        })
    }

    fn to_json(&self) -> serde_json::Value {
        let snapshot = &self.snapshot;
        serde_json::json!({
            "v": 1,
            "open": snapshot.open,
            "anchor": snapshot.anchor.as_ref().map(|anchor| serde_json::json!({
                "path": anchor.path,
                "fingerprint": anchor.fingerprint,
                "old_start": anchor.old_start,
                "new_start": anchor.new_start,
                "new_end": anchor.new_end,
            })),
            "selected": snapshot.selected,
            "pinned": snapshot.pinned,
            "inspector": match snapshot.inspector {
                Inspector::Row => "row",
                Inspector::Changes => "changes",
                Inspector::Checks => "checks",
                Inspector::Processes => "processes",
                Inspector::Preview => "preview",
                Inspector::Review => "review",
                // A file view is read from disk when it opens; the tab's
                // descriptor above names the path, and a resume re-reads it
                // rather than trusting stored lines.
                Inspector::File => "row",
            },
            "scope": match snapshot.scope {
                Scope::ThisTurn => "this-turn",
                Scope::WorkingTree => "working-tree",
                Scope::AllFiles => "all-files",
            },
            "expanded": snapshot.expanded,
            "file": snapshot.file,
            "hunk": snapshot.hunk,
            "change_scroll": snapshot.change_scroll,
            "transcript_scroll": snapshot.transcript_scroll,
            "focus": snapshot.focus.name(),
            "rail_collapsed": snapshot.rail_collapsed,
            "rail_width": snapshot.rail_width,
            "inspector_percent": snapshot.inspector_percent,
            "dock_height": snapshot.dock_height,
            "dock_open": snapshot.dock_open,
            "dock_tab": snapshot.dock_tab.name(),
            "inspector_open": snapshot.inspector_open,
            "maximized": snapshot.maximized,
            "max_conversation_width": snapshot.max_conversation_width,
            "inspector_tabs": snapshot.inspector_tabs,
            "active_inspector_tab": snapshot.active_inspector_tab,
            "rail_mode": snapshot.rail_mode.name(),
            "pinned_mode": snapshot.pinned_mode.map(Mode::label),
            "check": self.check.as_ref().map(|(command, word)| serde_json::json!({
                "command": command,
                "word": word,
            })),
            "revision": self.revision,
            "tree": self.tree,
            "planner_sleep": match self.planner_sleep {
                Some(crate::duo::SleepReason::Manual) => Some("manual"),
                Some(crate::duo::SleepReason::NoUsefulWork) => Some("no-use"),
                None => None,
            },
            "duo_recap": self.duo_recap,
        })
    }
}

/// A digest of `git HEAD` and `git status` for `root`, when it is a repository.
///
/// The value is compared across restarts to say whether the tree moved while
/// Niki was closed. A non-repository, or a host without `git`, yields `None`
/// and the resume line stays silent rather than guessing.
pub(crate) fn tree_stamp(root: &str) -> Option<String> {
    let mut head_command = std::process::Command::new("git");
    niki_exec::filter_host_env(&mut head_command);
    let head = head_command
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !head.status.success() {
        return None;
    }
    let mut status_command = std::process::Command::new("git");
    niki_exec::filter_host_env(&mut status_command);
    let status = status_command
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "-z"])
        .output()
        .ok()?;
    let mut bytes = head.stdout;
    bytes.push(0);
    bytes.extend_from_slice(&status.stdout);
    Some(niki_session::digest(&bytes))
}

/// One configured MCP server and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerInfo {
    /// Name after `[mcp_servers.<name>]`.
    pub name: String,
    /// Transport in one line: the command or the URL.
    pub transport: String,
    /// Tools the server advertised; zero when it failed.
    pub tools: usize,
    /// Why the server is not usable, when it is not.
    pub error: Option<String>,
    /// Whether its handshake is still in flight.
    pub connecting: bool,
}

/// One probe of the tree, as the checks and review panes read it.
#[derive(Debug, Clone)]
pub(crate) struct TreeProbe {
    /// The digest, or `None` when there is nothing to digest: the working
    /// directory is not inside a repository, or the host has no `git`.
    pub(crate) digest: Option<String>,
    /// When the probe ran, so the refresh stays throttled.
    pub(crate) taken: Instant,
}

/// The verdict the checks and review panes show against the tree as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TreeVerdict {
    /// No check has been recorded, so there is nothing to invalidate.
    #[default]
    Nothing,
    /// At least one check is unverifiable against the tree as it stands.
    Unverifiable,
    /// Every check is unverifiable or moved: the pane shows the stale note.
    Stale,
    /// Every recorded check's digest matches the tree as it stands.
    Current,
}

/// What a session starts with.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    /// Model spec, `provider:model`.
    pub model: String,
    /// Approval mode to start in.
    pub mode: Mode,
    /// Directory the tools are rooted at.
    pub cwd: PathBuf,
}

/// What the screen asks the host to do after a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run this prompt as a turn.
    Submit(String),
    /// Run this prompt with images attached.
    SubmitImages {
        /// What the person typed, chips and all.
        text: String,
        /// The images the chips still name.
        images: Vec<Image>,
    },
    /// Hand this line to the turn that is running.
    Steer(String),
    /// Run this `!` line locally, without the model.
    Shell(String),
    /// Drop the newest prompt and its answer from the agent's history.
    Rewind,
    /// Stop the running turn; its output stays on screen.
    Cancel,
    /// Leave the application.
    Quit,
    /// The approval mode changed.
    Mode(Mode),
    /// The person answered the approval prompt.
    Answer(Approval),
    /// The person answered, or dismissed, a structured question.
    AnswerQuestion(QuestionReply),
    /// Start a new session: drop the in-memory "for this session" rules and
    /// the conversation the next prompt would continue.
    ClearApprovals,
    /// Replace the conversation the next prompt continues.
    LoadHistory(Vec<Message>),
    /// Switch the supervisor's active view to this saved session.
    SwitchSession(String),
    /// Open a side session: an independent view and worker, seeded with the
    /// given history (empty, selected evidence, or a snapshot of this one).
    OpenSide {
        /// The conversation the side session's worker continues.
        history: Vec<Message>,
        /// Stored rows to replay into its transcript, for a snapshot.
        stored: Vec<niki_session::Message>,
        /// What the rebuild lost in the snapshot, so the side view warns
        /// exactly as a reloaded view does.
        report: niki_agent::ReplayReport,
        /// Evidence text to show as the first side-session row, when shared.
        evidence: Option<String>,
        /// What the side session's notice line calls its context.
        label: String,
    },
    /// The person chose a model spec.
    SelectModel(String),
    /// The reasoning effort changed; `None` restores the provider default.
    SelectEffort(Option<niki_config::ReasoningEffort>),
    /// Compact the agent's history through its provider.
    Compact,
    /// Ask the agent for a short recap of the conversation so far.
    Recap,
    /// Ask the agent for its context report.
    Context,
    /// Ask for the split of what the next request would inject.
    Audit,
    /// Check for a newer release and install it over this binary.
    Update,
    /// Read a local page's structure in a headless browser.
    Preview(String),
    /// Take a PNG of a local page, whole viewport or one selector.
    Screenshot {
        /// The page to open.
        url: String,
        /// The element to capture instead of the viewport.
        selector: Option<String>,
    },
    /// Replace the agent's system prompt, recomposed after `/init`.
    RefreshSystem(String),
    /// Put this text on the terminal clipboard.
    Copy(String),
    /// Hand the draft to the person's editor.
    EditPrompt,
    /// Start a live Duo goal: the coder and the read-only planner begin
    /// together under one shared budget.
    DuoStart {
        /// Prompt for the coder worker.
        coder_prompt: String,
        /// Prompt for the planner worker.
        planner_prompt: String,
        /// Model spec the planner runs, already resolved from config.
        planner_model: String,
        /// Goal id the replies belong to.
        goal_id: String,
        /// Goal revision the replies belong to.
        rev: u32,
    },
    /// Send a direct person message to the live planner worker.
    PlannerSubmit(String),
    /// Steer the planner worker's running turn.
    PlannerSteer(String),
    /// Pause planner calls until an explicit wake.
    PlannerSleep,
    /// Wake the planner and give it its next turn prompt.
    PlannerWake {
        /// Prompt to dispatch when awake.
        prompt: String,
    },
    /// Stop the planner worker and close the Duo goal.
    PlannerStop,
}

/// The bytes the settings screen last read from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum ConfigBaseline {
    /// No file was named, or it could not be read; the screen must not write.
    #[default]
    Unknown,
    /// The file did not exist when the screen opened.
    Missing,
    /// The bytes the file held.
    Read(Vec<u8>),
}

/// What saving one settings row did.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UiWrite {
    /// The file now holds the key.
    Written,
    /// There is no file to write; the session keeps the value.
    SessionOnly,
    /// The file changed since it was read; nothing was written.
    Conflict,
    /// The read, temporary file or rename failed.
    Error(String),
}

/// Whether the `[ui]` table in `bytes` sets `key`.
///
/// The settings screen only needs to answer "did the file choose this value or
/// is it a default", so a line scan is enough; a value containing `#` cannot
/// turn a different key into a match.
fn config_has_ui_key(bytes: &[u8], key: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut in_ui = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_ui = line == "[ui]";
            continue;
        }
        if in_ui
            && let Some((name, _)) = line.split_once('=')
            && name.trim() == key
        {
            return true;
        }
    }
    false
}

/// The whole screen state.
/// What the running turn is doing right now, for the live row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Activity {
    /// The phrase beside the glyph; unused while `thinking` is set.
    label: String,
    /// Whether the phrase describes a plain model wait whose wording grows
    /// with time.
    thinking: bool,
    /// When this activity began, for the thinking stages.
    since: Instant,
}

impl Activity {
    fn thinking(now: Instant) -> Self {
        Self {
            label: String::new(),
            thinking: true,
            since: now,
        }
    }

    fn labelled(label: impl Into<String>, now: Instant) -> Self {
        Self {
            label: label.into(),
            thinking: false,
            since: now,
        }
    }
}

pub struct App {
    /// The conversation.
    pub transcript: Transcript,
    /// The prompt being typed.
    pub composer: Composer,
    /// The one-line summary.
    pub status: Status,
    /// How far the transcript is scrolled back.
    pub scroll: Scroll,
    /// Colours in use.
    pub palette: &'static Palette,
    /// How many colours the terminal shows; the finished frame is repainted
    /// to fit.
    pub color_depth: niki_tui_themes::ColorDepth,
    /// Which marker registry to draw with.
    pub glyphs: GlyphMode,
    /// Whether the spinner may animate.
    pub motion: Motion,
    /// Which named effects are drawn at all.
    pub effects: Effects,
    /// The command waiting for the person's answer, if one is.
    pub pending: Option<ApprovalRequest>,
    /// The structured question waiting for the person's answer, if one is.
    pub question: Option<AskRequest>,
    /// The overlay on top of the screen, if one is open.
    pub modal: Option<Modal>,
    /// The whole conversation on one screen, opened by `Ctrl+T`.
    pub transcript_overlay: Option<TranscriptOverlay>,
    /// Wrapped transcript rows, reused across frames until their text, the
    /// width, the markers or the palette changes.
    pub(crate) transcript_cache: crate::ui::TranscriptCache,
    /// What the last draw put where, for clicks and the wheel.
    pub(crate) hit: HitAreas,
    /// The chord table the window dispatches through; `[keys]` overrides it.
    keymap: Keymap,
    /// The models the configuration offers, for `/model`.
    pub models: ModelPicker,
    /// The configuration the session started from, for `/connect`.
    config: Option<Config>,
    /// The file it came from, when the host named one.
    config_path: Option<PathBuf>,
    /// The bytes the settings screen last read, so a write can refuse to
    /// replace a change made in between.
    config_baseline: ConfigBaseline,
    /// The skills discovery found for this session, shown by `/skills`.
    skills: SkillCatalog,
    /// The MCP servers the host connected, shown by `/mcp`.
    mcp: Vec<McpServerInfo>,
    /// Recomposes the system prompt after `/init` writes a file.
    refresh_system: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Records the workspace trust grant the app asked for, if the host can.
    trust_grant: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    /// Reads whether the workspace is trusted, when the host can answer.
    ///
    /// A `!` line runs on the host whatever the execution profile is, so only
    /// this trust answer opens the guarded local-check gate for it.
    workspace_trusted: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Rows the transcript viewport had at the last draw, so one PageUp moves
    /// one screenful.
    pub page: usize,
    /// The session store, when the host opened one.
    sessions: Option<SessionStore>,
    session: Option<SessionId>,
    /// First transcript row of the turn in flight, so only that turn is saved.
    turn_start: Option<usize>,
    /// The journal turn number of the turn in flight, counted within the
    /// session.
    journal_turn: u32,
    /// How many tool calls this turn has journaled.
    journal_calls: u32,
    /// Call ids whose start was journaled and whose end has not arrived.
    journal_pending: Vec<String>,
    /// Whether the journal write failure has already been reported this turn.
    journal_warned: bool,
    /// Steps and tool calls reported by an unknown-delivery event in this turn.
    delivery_unknown: Option<(u32, usize)>,
    /// Files a successful tool call wrote or edited during the turn in flight,
    /// so the closing line counts each one once.
    turn_files: BTreeSet<String>,
    /// The path the tool call now running will write, if it is one of those.
    pending_file: Option<String>,
    /// The file the session store writes, when the host named it.
    session_file: Option<PathBuf>,
    /// Whether any turn has been written to the store yet.
    saved_turn: bool,
    /// Tool names the registry holds, for `/tools`.
    tools: Vec<String>,
    /// Prompts the arrows walk back through.
    history: History,
    /// How often each command has been run, for the list's order.
    usage: CommandUsage,
    /// Prompts typed while a turn was running, oldest first.
    queued: VecDeque<String>,
    /// Whether the turn now running was started by the goal coordinator.
    goal_turn: bool,
    /// Index of the first check recorded during the current turn.
    turn_check_start: usize,
    /// The session's goal coordinator: one active goal, continuation after
    /// every finished turn. Absent activity means no goal and no hooks.
    goal: crate::duo::GoalCoordinator,
    /// The dual-lane terminal state: composer target, per-target drafts and
    /// the newest handoff line. Filled by the `@planner`/`@coder` grammar.
    duo_terminal: crate::duo::DuoTerminal,
    /// The planner lane's runtime state: decisions, sleep and the goal it
    /// investigates for. Inert (asleep, no goal) until `/duo` enables it.
    planner: crate::duo::PlannerLane,
    /// Typed peer messages waiting for their recipient, deduplicated by event
    /// id.
    peer_inbox: crate::duo::PeerInbox,
    /// Messages produced by the most recently finished planner turn, kept for
    /// the host's optional deduplication route.
    planner_last_messages: Vec<crate::duo::PeerMessage>,
    /// Shared token admission for a live Duo goal; `None` outside Duo.
    duo_budget: Option<Arc<crate::budget::DuoBudget>>,
    /// The goal id and revision a live planner worker is investigating for.
    duo_goal: Option<(String, u32)>,
    /// Shell allow-list the live mode consults for a `!` line.
    allow: AllowList,
    /// Programs allowed for the rest of this session by the approval dialog.
    /// Cleared when a new session starts; never written to configuration.
    session_allow: ProgramAllow,
    /// Whether the host can put a `!` command's question to the person.
    approver: bool,
    /// Background shell work the turns started, when the host shares it.
    processes: Option<Arc<Processes>>,
    /// A `!` command waiting for its approval answer.
    local_shell: Option<String>,
    /// When Esc was last pressed with an empty composer.
    last_escape: Option<Instant>,
    /// The command list under the composer, when the draft matches one.
    completion: Option<Completion>,
    /// The argument list under the composer, for `/model `, `/theme `, …
    arguments: Option<ArgumentCompletion>,
    /// The draft the open lists were built from. A key that leaves the draft
    /// as it was keeps the lists, and with them a highlight the person moved.
    completion_draft: Option<String>,
    /// The draft whose command list Esc closed, until the draft changes.
    completion_closed: Option<String>,
    /// Unsent drafts, by session, so switching away and back keeps them.
    drafts: std::collections::BTreeMap<String, String>,
    /// Whether every tool row is drawn instead of the newest few.
    tools_expanded: bool,
    /// Pastes too long for the composer, in the order their chips were placed.
    pastes: Vec<String>,
    /// Images attached to the draft, in the order their chips were placed.
    images: Vec<Attached>,
    /// The number the next attachment takes. It never repeats, so deleting a
    /// chip leaves a gap rather than renumbering a surviving one.
    attach_serial: usize,
    /// References attached in this session, with the exact text each one put
    /// in the draft. The receipt uses the text to show and remove an item; a
    /// reference the person edited no longer matches and is left alone.
    evidence: Vec<Evidence>,
    /// The images the turn in flight was given, kept until the row is stored.
    turn_images: Vec<Image>,
    /// The files the running turn wrote, with the digests its write boundary
    /// recorded, so the inspector can prove which hunks are the agent's.
    turn_edits: Vec<EditRecord>,
    /// The writes of the newest turn that wrote anything, oldest first; what
    /// `/undo` puts back. A turn that writes nothing leaves them in place.
    undoable: Vec<EditRecord>,
    /// Whether the turn in flight has not written yet, so its first write
    /// replaces [`App::undoable`] rather than adding to the previous turn's.
    undo_fresh: bool,
    /// A line the next prompt carries for the model, such as what `/undo` put
    /// back, so the model does not assume its edits are still there.
    model_note: Option<String>,
    /// How `/takes` starts a headless run; `None` where takes are unavailable.
    take_runner: Option<crate::takes::TakeRunner>,
    /// The takes of the newest `/takes` prompt.
    takes: Option<crate::takes::TakeSet>,
    /// Shell calls this session recorded, for the checks pane. The list
    /// survives turns and is cleared when the session changes.
    checks: Vec<CheckRecord>,
    /// The id the next recorded check takes.
    next_check_id: u64,
    /// How many file mutations this session has applied. A check that finished
    /// before the current value is stale.
    edit_serial: u64,
    /// The tree digest as the last throttled poll saw it, with the time it
    /// was taken. `None` is a real probe answer: outside a repository, or a
    /// host without `git`. The checks and review panes read this instead of
    /// running `git` per frame; the run loop refreshes it at most once a
    /// second.
    tree_now: Option<TreeProbe>,
    /// The last computed tree verdict per check set, so a pane redraw costs
    /// no recomputation and no `git` run.
    tree_verdict: TreeVerdict,
    /// The command a shell call in flight named, so a dispatch failure can be
    /// recorded with the command it never ran.
    pending_check: Option<(String, PathBuf)>,
    /// The last change view the inspector collected.
    changes: Option<ChangeSet>,
    /// The collection in flight; a newer request replaces it.
    diff_job: Option<change::Job>,
    /// The request number the screen is waiting for.
    diff_generation: u64,
    /// Whether `Ctrl+Y` may write the clipboard escape.
    clipboard: bool,
    spinner: usize,
    /// Draw time and event counts, for `/debug`.
    frames: FrameStats,
    /// When the running turn was first seen, for the clock on the busy row.
    turn_clock: Option<Instant>,
    /// What the running turn is doing, when it is doing more than waiting on
    /// the model.
    activity: Option<Activity>,
    /// The `[status_line]` program, when the configuration names one.
    status_script: Option<StatusScript>,
    /// The state the newest request described, so an unchanged frame runs
    /// nothing.
    status_script_signature: Option<String>,
    /// Terminal size the footer program is told about in `COLUMNS`/`LINES`.
    viewport: (u16, u16),
    /// The optional workspace layout; classic mode leaves it closed.
    pub(crate) workspace: WorkspaceState,
    /// What each session had selected and pinned when the person left it.
    workspace_memory: BTreeMap<String, WorkspaceSnapshot>,
    /// The planner sleep state remembered per session, restored with the view.
    sleep_memory: BTreeMap<String, Option<crate::duo::SleepReason>>,
    /// The approval mode the person pinned with `/manual`, `/auto`, `/yolo`
    /// or Shift+Tab, restored with a saved session.
    pinned_mode: Option<Mode>,
    /// The mode policy caps this session at, when a configured or project
    /// restriction sets one.
    mode_cap: Option<Mode>,
    /// The cap configuration set, before the project file is applied.
    host_mode_cap: Option<Mode>,
    /// The cap the workspace's `.niki/permissions.toml` set most recently.
    project_mode_cap: Option<Mode>,
    /// Whether that project file asked for a read-only session.
    project_read_only: bool,
    /// Write access the host granted before the project file is applied.
    base_writes: WriteAccess,
    /// Whether a restored session's pinned mode applies; off when the person
    /// named a mode explicitly for this run.
    restore_mode_pin: bool,
    /// A mode restored for the next turn, handed to the worker after a switch.
    pending_mode: Option<Mode>,
    /// Write access changed by a policy refresh, handed to the worker after a
    /// switch or resume.
    pending_writes: Option<WriteAccess>,
    /// A splitter the pointer or F2 is resizing, with the sizes it started
    /// from so Esc can put them back. Transient UI state: never saved.
    resize_capture: Option<ResizeCapture>,
    /// Whether printable keys are editing the showing document's search.
    pub(crate) file_search: bool,
    /// Whether printable keys are editing the rail filter.
    rail_filtering: bool,
    /// When the showing document was last stat-checked for staleness.
    file_check_at: Option<Instant>,
    /// Document loads in flight, by display path; a newer load for the same
    /// path replaces the job, so its stale answer can never paint.
    file_jobs: BTreeMap<String, FileLoad>,
    /// The newest document-load request number.
    file_generation: u64,
    /// Whether the run loop's supervisor owns this view among several live
    /// sessions. Supervised, `/resume` switches views instead of reloading
    /// this worker's history, and it works while a turn runs elsewhere.
    supervised: bool,
    /// Whether a failed view save has already been reported this session.
    view_warned: bool,
    /// Attention markers the person folded, by `<session>:<marker>`.
    dismissed_attention: BTreeSet<String>,
    /// The last page the preview inspector captured, kept until replaced.
    preview_capture: Option<niki_preview::Capture>,
    preview_screenshot: Option<niki_preview::Screenshot>,
    previous_screenshot: Option<niki_preview::Screenshot>,
    shot_serial: u64,
    /// Where the running or newest turn's wall time went, for `/debug`.
    timing: TurnTiming,
}

/// One reference attached to the draft, as the receipt lists it.
struct Evidence {
    /// The exact text the attach action inserted, newline included.
    text: String,
    /// The header line, for the receipt row.
    label: String,
    /// How many lines and characters the reference occupies.
    lines: usize,
    chars: usize,
    /// The edit serial when it was attached, so the receipt can say how old
    /// the evidence is.
    revision: u64,
}

/// How a finished document load should land: a plain open, or a refresh
/// whose notice compares against the read it replaces.
enum RefreshOutcome {
    Open,
    Refresh {
        prior_revision: String,
        prior_problem: Option<String>,
    },
}

/// One document load in flight and how its answer should land.
struct FileLoad {
    job: crate::file_view::Job,
    /// Scroll/search/case to restore on arrival, for a reopen or refresh.
    preserve: Option<(usize, String, bool)>,
    /// Whether this load is a refresh (its notice names the outcome).
    refresh: bool,
    /// The revision the showing read held, for the refresh notice.
    prior_revision: String,
    prior_problem: Option<String>,
}

/// A splitter resize in flight, by pointer or by keyboard.
///
/// The starting sizes are the preferences themselves, not the clamped sizes
/// the last frame drew, so cancelling restores exactly what the person had
/// before the drag began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResizeCapture {
    kind: SplitterKind,
    rail_width: u16,
    inspector_percent: u16,
    dock_height: u16,
}

/// One image attached to the draft, under the number its chip shows.
struct Attached {
    /// The number in `[image #N: name]`; unique for the session.
    number: usize,
    /// The bytes and the size read from them.
    image: Image,
}

impl App {
    /// Start an empty session.
    #[must_use]
    pub fn new(info: SessionInfo) -> Self {
        Self {
            transcript: Transcript::default(),
            composer: Composer::default(),
            status: Status::new(info.model, info.mode, info.cwd.display().to_string()),
            scroll: Scroll::default(),
            palette: &NIKI,
            color_depth: niki_tui_themes::ColorDepth::TrueColor,
            glyphs: GlyphMode::default(),
            motion: Motion::default(),
            effects: Effects::default(),
            pending: None,
            question: None,
            modal: None,
            transcript_overlay: None,
            keymap: Keymap::standard(),
            models: ModelPicker::default(),
            config: None,
            config_path: None,
            config_baseline: ConfigBaseline::Unknown,
            skills: SkillCatalog::default(),
            mcp: Vec::new(),
            refresh_system: None,
            trust_grant: None,
            workspace_trusted: None,
            page: 10,
            sessions: None,
            session: None,
            turn_start: None,
            journal_turn: 1,
            journal_calls: 0,
            journal_pending: Vec::new(),
            journal_warned: false,
            delivery_unknown: None,
            turn_files: BTreeSet::new(),
            pending_file: None,
            session_file: None,
            saved_turn: false,
            tools: Vec::new(),
            history: History::default(),
            usage: CommandUsage::default(),
            queued: VecDeque::new(),
            goal_turn: false,
            turn_check_start: 0,
            goal: crate::duo::GoalCoordinator::new(),
            duo_terminal: crate::duo::DuoTerminal::new(),
            planner: crate::duo::PlannerLane::new(None),
            peer_inbox: crate::duo::PeerInbox::new(),
            planner_last_messages: Vec::new(),
            duo_budget: None,
            duo_goal: None,
            allow: AllowList::default(),
            session_allow: ProgramAllow::default(),
            approver: false,
            processes: None,
            local_shell: None,
            last_escape: None,
            completion: None,
            arguments: None,
            completion_draft: None,
            completion_closed: None,
            drafts: std::collections::BTreeMap::new(),
            tools_expanded: false,
            pastes: Vec::new(),
            images: Vec::new(),
            attach_serial: 0,
            evidence: Vec::new(),
            turn_images: Vec::new(),
            turn_edits: Vec::new(),
            undoable: Vec::new(),
            undo_fresh: false,
            model_note: None,
            take_runner: None,
            takes: None,
            checks: Vec::new(),
            next_check_id: 0,
            edit_serial: 0,
            tree_now: None,
            tree_verdict: TreeVerdict::Nothing,
            pending_check: None,
            changes: None,
            diff_job: None,
            diff_generation: 0,
            clipboard: !clipboard_disabled(),
            spinner: 0,
            frames: FrameStats::new(),
            turn_clock: None,
            activity: None,
            status_script: None,
            status_script_signature: None,
            // Terminal size the footer program is told about in `COLUMNS`/`LINES`.
            viewport: (80, 24),
            workspace: WorkspaceState::default(),
            workspace_memory: BTreeMap::new(),
            sleep_memory: BTreeMap::new(),
            pinned_mode: None,
            mode_cap: None,
            host_mode_cap: None,
            project_mode_cap: None,
            project_read_only: false,
            base_writes: WriteAccess::default(),
            restore_mode_pin: true,
            pending_mode: None,
            pending_writes: None,
            resize_capture: None,
            file_search: false,
            rail_filtering: false,
            file_check_at: None,
            file_jobs: BTreeMap::new(),
            file_generation: 0,
            supervised: false,
            view_warned: false,
            dismissed_attention: BTreeSet::new(),
            preview_capture: None,
            preview_screenshot: None,
            previous_screenshot: None,
            shot_serial: 0,
            timing: TurnTiming::default(),
            transcript_cache: crate::ui::TranscriptCache::default(),
            hit: HitAreas::default(),
        }
    }

    /// Switch palette, which is what `/theme` does.
    pub fn set_palette(&mut self, palette: &'static Palette) {
        self.palette = palette;
    }

    /// Replace the chord table, as the `[keys]` configuration does.
    pub fn set_keymap(&mut self, map: Keymap) {
        self.keymap = map;
    }

    /// The chord table in use.
    #[must_use]
    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// Offer these models to the model picker.
    pub fn set_models(&mut self, models: ModelPicker) {
        self.models = models;
    }

    /// Cap this session's approval mode; a user change can narrow it, never
    /// elevate it above the cap.
    pub fn set_mode_cap(&mut self, cap: Option<Mode>) {
        self.host_mode_cap = cap;
        self.recompute_mode_cap();
    }

    /// Recombine the configured and project caps; the stricter one wins.
    fn recompute_mode_cap(&mut self) {
        self.mode_cap = match (self.host_mode_cap, self.project_mode_cap) {
            (Some(left), Some(right)) => Some(niki_policy::strictest(left, right)),
            (Some(cap), None) | (None, Some(cap)) => Some(cap),
            (None, None) => None,
        };
    }

    /// Re-read the workspace's project permissions and apply any restriction.
    ///
    /// Called when a session is resumed, forked or restored into another view,
    /// so a cap tightened while disconnected still wins over the session pin.
    /// A malformed file is reported and keeps the session on Manual, the safe
    /// side. Writes changed here are handed to the worker by the host through
    /// [`Self::take_pending_writes`].
    pub fn refresh_project_policy(&mut self) {
        let (mode, read_only, warning) = match niki_config::load_project_permissions(Path::new(
            &self.status.cwd,
        )) {
            Ok(Some(project)) => (project.mode.map(permission_mode), project.read_only, None),
            Ok(None) => (None, false, None),
            Err(error) => (
                Some(Mode::Manual),
                false,
                Some(format!(
                    "ignoring malformed project permissions: {error}; keeping manual for this session"
                )),
            ),
        };
        if let Some(warning) = warning {
            self.transcript.push_notice(format!("warning: {warning}"));
        }
        self.project_mode_cap = mode;
        self.project_read_only = read_only;
        self.recompute_mode_cap();
        if let Some(cap) = self.mode_cap {
            let effective = niki_policy::strictest(self.status.mode, cap);
            if effective != self.status.mode {
                self.status.mode = effective;
                self.pending_mode = Some(effective);
                self.transcript.push_notice(format!(
                    "policy caps the approval mode at {}",
                    effective.label()
                ));
            }
            if let Some(pin) = self.pinned_mode {
                self.pinned_mode = Some(niki_policy::strictest(pin, cap));
            }
        }
        let writes = self.effective_writes();
        if writes != self.status.writes {
            self.status.writes = writes;
            self.pending_writes = Some(writes);
            if writes.is_denied() {
                self.transcript
                    .push_notice("project policy is read-only; file tools refuse writes");
            } else {
                self.transcript
                    .push_notice("policy allows workspace writes again");
            }
        }
    }

    /// Write access after the host grant and the project restriction combine.
    fn effective_writes(&self) -> WriteAccess {
        if self.base_writes.is_denied() || self.project_read_only {
            WriteAccess::Deny
        } else {
            WriteAccess::Ask
        }
    }

    /// Whether a resumed session restores the mode the person pinned in it.
    pub fn set_restore_mode_pin(&mut self, restore: bool) {
        self.restore_mode_pin = restore;
    }

    /// Take the mode restored for a switched session, so the host can apply
    /// it to that session's worker.
    pub fn take_pending_mode(&mut self) -> Option<Mode> {
        self.pending_mode.take()
    }

    /// Take write access changed by a policy refresh, so the host can apply it
    /// to that session's worker.
    pub fn take_pending_writes(&mut self) -> Option<WriteAccess> {
        self.pending_writes.take()
    }

    /// Narrow `mode` to this session's cap, when one is set.
    pub(super) fn constrain_mode(&self, mode: Mode) -> Mode {
        self.mode_cap
            .map_or(mode, |cap| niki_policy::strictest(mode, cap))
    }

    /// Remember the configuration and the file it came from, which `/connect`
    /// reads and writes.
    pub fn set_config(&mut self, config: Config, path: PathBuf) {
        self.models = ModelPicker::from_config(&config);
        let workspace = config.workspace.clone();
        self.config = Some(config);
        self.config_path = Some(path);
        self.apply_ui_workspace(&workspace);
    }

    /// Record the MCP servers the host tried, which `/mcp` prints.
    pub fn set_mcp(&mut self, servers: Vec<McpServerInfo>) {
        self.mcp = servers;
    }

    /// Replace one server's recorded state, as a background load reports it.
    pub fn update_mcp_server(&mut self, info: McpServerInfo) {
        if let Some(existing) = self.mcp.iter_mut().find(|server| server.name == info.name) {
            *existing = info;
        } else {
            self.mcp.push(info);
        }
    }

    /// The MCP servers recorded for `/mcp`, shared with a supervised spawn.
    #[must_use]
    pub fn mcp_servers(&self) -> &[McpServerInfo] {
        &self.mcp
    }

    /// Offer the skills discovery found, which `/skills` prints.
    pub fn set_skills(&mut self, skills: SkillCatalog) {
        self.skills = skills;
    }

    /// Name the checked-out branch, which the state line shows next to the mode.
    pub fn set_branch(&mut self, branch: Option<String>) {
        self.status.set_branch(branch);
    }

    /// Let `/init` recompose the system prompt once it has written a file.
    ///
    /// The host owns the composition, so the screen only asks for the new text
    /// and hands it to the worker; a session that never runs `/init` never
    /// calls it.
    pub fn set_system_refresh(&mut self, refresh: impl Fn() -> String + Send + Sync + 'static) {
        self.refresh_system = Some(Arc::new(refresh));
    }

    /// Let the app record the workspace trust grant it asks about at startup.
    ///
    /// The host owns the store, so the screen only calls this closure when the
    /// person answers the question. A host that never calls it shows no
    /// question: the grant stays a command, and its notice still names it.
    pub fn set_trust_grant(
        &mut self,
        grant: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) {
        self.trust_grant = Some(Arc::new(grant));
    }

    /// Let the app ask whether the workspace is trusted.
    ///
    /// The query is read when a command is gated, so a trust grant recorded
    /// mid-session opens the guarded local-check gate for the next `!` line.
    pub fn set_workspace_trust_query(&mut self, query: impl Fn() -> bool + Send + Sync + 'static) {
        self.workspace_trusted = Some(Arc::new(query));
    }

    fn workspace_is_trusted(&self) -> bool {
        self.workspace_trusted.as_ref().is_some_and(|query| query())
    }

    /// Share the background shell work the host's turns started.
    ///
    /// `/ps` lists it and `/stop` ends one. Both read the registry on the
    /// screen thread, so they work while a turn is waiting on the model.
    pub fn set_processes(&mut self, processes: Arc<Processes>) {
        self.processes = Some(processes);
    }

    /// Whether any background process this session started is still running.
    ///
    /// Such a process owns the workspace for its lifetime, so another
    /// same-root writer waits for it as it would for a running turn.
    #[must_use]
    pub fn has_running_processes(&self) -> bool {
        self.processes.as_ref().is_some_and(|processes| {
            processes
                .list()
                .iter()
                .any(|info| info.state == ProcessState::Running)
        })
    }

    /// Record that this session refuses every file-tool write.
    ///
    /// The status line names it, so the person can see the switch is on.
    pub fn set_writes(&mut self, writes: WriteAccess) {
        self.base_writes = writes;
        self.status.writes = self.effective_writes();
    }

    /// Say which boundary shell commands run inside, for `/status` and the
    /// approval prompt. Changing it mid-session does not rebuild the agent.
    pub fn set_execution(&mut self, profile: niki_exec::Profile) {
        self.status.set_execution(profile);
    }

    /// Install the `[status_line]` program, which draws the footer.
    ///
    /// A blank program installs nothing, so the built-in status line stays.
    pub fn set_status_line(&mut self, program: Option<&str>, args: &[String]) {
        self.status_script = StatusScript::new(program, args);
    }

    /// The size the footer program is told about in `COLUMNS` and `LINES`.
    pub fn set_viewport(&mut self, columns: u16, lines: u16) {
        self.viewport = (columns, lines);
    }

    /// Let `/takes` start headless runs through `runner`.
    pub fn set_take_runner(&mut self, runner: crate::takes::TakeRunner) {
        self.take_runner = Some(runner);
    }

    /// Whether a `/takes` run is still going, so the loop polls it often.
    #[must_use]
    pub fn takes_running(&self) -> bool {
        self.takes
            .as_ref()
            .is_some_and(crate::takes::TakeSet::running)
    }

    /// Whether any document load is still in flight, so the loop wakes for
    /// its answer instead of sleeping a full idle period between keystrokes.
    #[must_use]
    pub fn files_loading(&self) -> bool {
        !self.file_jobs.is_empty()
    }

    /// Report takes that finished since the last poll; `true` when one did.
    pub fn poll_takes(&mut self) -> bool {
        let Some(set) = self.takes.as_mut() else {
            return false;
        };
        let finished = set.poll();
        if finished.is_empty() {
            return false;
        }
        let lines = set.lines();
        let all_done = !set.running();
        for number in finished {
            if let Some(line) = lines.get(number) {
                self.transcript.push_notice(line.clone());
            }
        }
        if all_done {
            self.transcript.push_notice(
                "every take finished: /takes diff <n> shows one, /takes keep <n> applies it, \
                 /takes drop removes them",
            );
        }
        true
    }

    /// Run the footer program when the state it describes has changed.
    ///
    /// One run per distinct state: the signature covers the turn, the mode, the
    /// effort, the write switch, the queue, the model, the branch, the directory
    /// and the context reading. A run still in flight is killed when a newer one
    /// starts, so the footer never shows an old state.
    pub fn sync_status_script(&mut self) {
        if self.status_script.is_none() {
            return;
        }
        let signature = self.status_script_signature_now();
        if self.status_script_signature.as_deref() == Some(signature.as_str()) {
            return;
        }
        let json = self.status_script_json();
        let (columns, lines) = self.viewport;
        if let Some(script) = self.status_script.as_mut() {
            script.request(&json, columns, lines);
        }
        self.status_script_signature = Some(signature);
    }

    /// Take the footer program's newest answer; true when the frame changed.
    pub fn poll_status_script(&mut self) -> bool {
        let Some(script) = self.status_script.as_mut() else {
            return false;
        };
        script.poll()
    }

    /// Whether the footer program has not answered its newest request yet.
    #[must_use]
    pub fn status_script_pending(&self) -> bool {
        self.status_script
            .as_ref()
            .is_some_and(StatusScript::is_pending)
    }

    /// The lines the footer program drew; empty means the built-in footer.
    #[must_use]
    pub fn status_script_lines(&self) -> &[String] {
        match &self.status_script {
            Some(script) => script.lines(),
            None => &[],
        }
    }

    /// What the state signature names, so a change starts one run.
    fn status_script_signature_now(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.status.turn.label(),
            self.status.mode.label(),
            self.status.effort.map_or("", |effort| effort.label()),
            self.status.writes.label(),
            self.queued.len(),
            self.status.model,
            self.status.git_branch.as_deref().unwrap_or(""),
            self.status.cwd,
            self.session_id().unwrap_or(""),
            self.status
                .context
                .map_or(0, |context| context.estimated_tokens),
        )
    }

    /// The JSON the footer program reads on stdin, schema 1.
    ///
    /// A fact the session does not know is left out rather than sent as a
    /// null or a zero, so a script can tell "no branch" from "not known".
    #[must_use]
    pub fn status_script_json(&self) -> String {
        let mut root = serde_json::Map::new();
        root.insert("schema".to_owned(), serde_json::Value::from(1));
        let mut model = serde_json::Map::new();
        model.insert(
            "id".to_owned(),
            serde_json::Value::from(self.status.model.clone()),
        );
        if let Some((provider, _)) = self.status.model.split_once(':') {
            model.insert("provider".to_owned(), serde_json::Value::from(provider));
        }
        root.insert("model".to_owned(), serde_json::Value::Object(model));
        if let Some(id) = self.session_id() {
            let mut session = serde_json::Map::new();
            session.insert("id".to_owned(), serde_json::Value::from(id));
            root.insert("session".to_owned(), serde_json::Value::Object(session));
        }
        let mut workspace = serde_json::Map::new();
        workspace.insert(
            "cwd".to_owned(),
            serde_json::Value::from(self.status.cwd.clone()),
        );
        if let Some(branch) = &self.status.git_branch {
            workspace.insert(
                "git_branch".to_owned(),
                serde_json::Value::from(branch.clone()),
            );
        }
        root.insert("workspace".to_owned(), serde_json::Value::Object(workspace));
        let mut mode = serde_json::Map::new();
        mode.insert(
            "approval".to_owned(),
            serde_json::Value::from(self.status.mode.label()),
        );
        mode.insert(
            "writes".to_owned(),
            serde_json::Value::from(self.status.writes.label()),
        );
        root.insert("mode".to_owned(), serde_json::Value::Object(mode));
        if let Some(effort) = self.status.effort {
            root.insert("effort".to_owned(), serde_json::Value::from(effort.label()));
        }
        root.insert(
            "turn".to_owned(),
            serde_json::json!({ "state": self.status.turn.label() }),
        );
        root.insert(
            "queue".to_owned(),
            serde_json::json!({ "length": self.queued.len() }),
        );
        if let (Some(context), Some(window)) = (self.status.context, self.status.context_window)
            && let Some(percent) = context_percentage(context.estimated_tokens, window)
        {
            root.insert(
                "context".to_owned(),
                serde_json::json!({
                    "window_size": window,
                    "used_percentage": percent,
                }),
            );
        }
        root.insert(
            "version".to_owned(),
            serde_json::Value::from(env!("CARGO_PKG_VERSION")),
        );
        serde_json::Value::Object(root).to_string()
    }

    /// Ask whether this workspace may load its own hooks, skills and
    /// instruction files.
    ///
    /// The question is put once, at startup, and only for a workspace that has
    /// project content and no grant. Declining leaves nothing behind, so the
    /// next launch asks again.
    pub fn prompt_trust(&mut self, workspace: impl Into<PathBuf>) {
        self.modal = Some(Modal::Trust(TrustModal::new(workspace)));
    }

    /// Save turns and resume earlier ones through this store.
    ///
    /// A session row is created immediately, so quitting before the first turn
    /// still leaves a session `/resume` can show.
    pub fn attach_sessions(&mut self, store: SessionStore) {
        self.attach_sessions_for(store, None);
    }

    /// Attach a store already holding `session`, for a supervised view the
    /// supervisor opens on a saved session instead of a fresh row.
    pub fn attach_sessions_for(&mut self, store: SessionStore, session: Option<&str>) {
        self.sessions = Some(store);
        match session {
            Some(id) => {
                self.session = Some(SessionId::from_text(id));
                self.saved_turn = true;
            }
            None => self.new_session(),
        }
    }

    /// Mark this view as one of the supervisor's live sessions.
    pub fn set_supervised(&mut self, supervised: bool) {
        self.supervised = supervised;
    }

    /// Whether the supervisor owns this view among several live sessions.
    #[must_use]
    pub fn is_supervised(&self) -> bool {
        self.supervised
    }

    /// Replay stored rows into a fresh side view's transcript.
    ///
    /// The worker's history is seeded separately by the supervisor; these
    /// rows are only what the person reads, and are never re-persisted as a
    /// new turn.
    pub fn seed_history(&mut self, stored: &[niki_session::Message]) {
        self.transcript.clear();
        for message in stored {
            self.replay(&message.role, &message.content, &message.images);
        }
        self.saved_turn = !stored.is_empty();
        self.scroll.reset();
    }

    /// Show shared evidence as a side view's first row.
    pub fn seed_evidence(&mut self, evidence: &str, label: &str) {
        self.transcript.push_user(evidence.to_owned());
        self.transcript
            .push_notice(format!("side session: {label}"));
    }

    /// The conversation as plain text for the terminal's own scrollback, once
    /// the full-screen view is gone.
    ///
    /// Prompts and answers are kept whole and wrapped to `width`; a tool call,
    /// its result, a failure and a turn's closing line are one line each;
    /// notices are left out. At most `max_lines` lines are kept, newest last,
    /// and a saved session ends with how to reopen it. `None` when nothing was
    /// said.
    #[must_use]
    pub fn exit_record(&self, width: usize, max_lines: usize) -> Option<String> {
        if !self.transcript.has_conversation() {
            return None;
        }
        let width = width.clamp(20, 200);
        let marks = self.marks();
        let one_line = |text: &str| -> String {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut out = String::new();
            for character in flat.chars() {
                if niki_render::display_width(&out) + 2 > width {
                    out.push('…');
                    break;
                }
                out.push(character);
            }
            out
        };
        let wrapped = |lines: &mut Vec<String>, marker: &str, text: &str| {
            let indent = " ".repeat(niki_render::display_width(marker) + 1);
            let inner = width.saturating_sub(indent.len()).max(10);
            for (index, chunk) in niki_render::wrap(text, inner).into_iter().enumerate() {
                if index == 0 {
                    lines.push(format!("{marker} {chunk}"));
                } else {
                    lines.push(format!("{indent}{chunk}"));
                }
            }
        };
        let mut lines: Vec<String> = Vec::new();
        for row in self.transcript.rows() {
            let title = row.title.as_deref().unwrap_or("");
            match row.kind {
                RowKind::User => {
                    if !lines.is_empty() {
                        lines.push(String::new());
                    }
                    wrapped(&mut lines, marks.user, &row.text);
                }
                RowKind::Assistant => wrapped(&mut lines, marks.assistant, row.text.trim()),
                RowKind::ToolCall => {
                    lines.push(one_line(&format!("{} {title} {}", marks.tool, row.text)));
                }
                RowKind::ToolResult => {
                    let first = row.text.lines().next().unwrap_or("");
                    lines.push(one_line(&format!("  {} {title} {first}", marks.ok)));
                }
                RowKind::Error => {
                    let first = row.text.lines().next().unwrap_or("");
                    lines.push(one_line(&format!("  {} {title} {first}", marks.failed)));
                }
                RowKind::Diff => lines.push(one_line(&format!("  diff {title}"))),
                RowKind::Summary | RowKind::SummaryFailed => lines.push(one_line(&row.text)),
                RowKind::Notice => {}
            }
        }
        if lines.len() > max_lines {
            let dropped = lines.len() - max_lines;
            lines.drain(..dropped);
            lines.insert(0, format!("… {}", plural(dropped, "earlier line")));
        }
        if let (true, Some(id)) = (self.saved_turn, self.session_id()) {
            lines.push(String::new());
            lines.push("this session is saved; to return to it, run niki and type:".to_owned());
            lines.push(format!("  /resume {id}"));
        }
        Some(lines.join("\n") + "\n")
    }

    /// The session the screen is writing to, when the host opened a store.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_ref().map(SessionId::as_str)
    }

    /// The name a review summary gives this session.
    ///
    /// The stored title wins, then the first prompt's first non-empty line,
    /// and only then the session id. The fallback keeps the summary readable
    /// when the host never opened a store.
    #[must_use]
    pub fn review_title(&self) -> String {
        if let (Some(session), Some(store)) = (&self.session, &self.sessions) {
            if let Ok(Some(summary)) = store.find(session.as_str()) {
                if let Some(title) = summary
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                {
                    return title.to_owned();
                }
                if let Some(first) = summary.first_prompt.as_deref()
                    && let Some(line) = first.lines().map(str::trim).find(|line| !line.is_empty())
                {
                    return line.chars().take(80).collect();
                }
            }
            return format!(
                "session {}",
                &session.as_str()[..session.as_str().len().min(8)]
            );
        }
        "untitled session".to_owned()
    }

    /// Tell the status card where the session store writes.
    ///
    /// The host opens the database, so it owns the path. A host that never
    /// calls this leaves the card printing `unknown` for that line.
    pub fn set_session_file(&mut self, path: impl Into<PathBuf>) {
        self.session_file = Some(path.into());
    }

    /// The tool names `/tools` lists.
    pub fn set_tools(&mut self, tools: Vec<String>) {
        self.tools = tools;
    }

    /// Read and append the prompt history at this file from now on.
    ///
    /// The screen starts with none so a test never touches the person's file;
    /// the event loop attaches the one under `$NIKI_HOME` at startup.
    pub fn attach_history(&mut self, history: History) {
        self.history = history;
    }

    /// Give the command list the counts it ranks by.
    pub fn attach_usage(&mut self, usage: CommandUsage) {
        self.usage = usage;
    }

    /// The command usage this launch has counted.
    #[must_use]
    pub fn usage(&self) -> &CommandUsage {
        &self.usage
    }

    /// The prompt history, newest last.
    #[must_use]
    pub fn history(&self) -> &History {
        &self.history
    }

    /// Allow or refuse `Ctrl+Y`, which a test uses in place of the environment.
    pub fn set_clipboard(&mut self, enabled: bool) {
        self.clipboard = enabled;
    }

    /// Give `!` lines the shell allow-list the agent was built with.
    pub fn set_allow_list(&mut self, allow: AllowList) {
        self.allow = allow;
    }

    /// Say whether the host can put a `!` command's question to the person.
    ///
    /// Without an approver such a command is refused, as a headless shell call
    /// is, rather than waiting for an answer nobody can give.
    pub fn set_approver(&mut self, available: bool) {
        self.approver = available;
    }

    /// The prompts waiting for the turn in flight to end, oldest first.
    #[must_use]
    pub fn queued(&self) -> &VecDeque<String> {
        &self.queued
    }

    /// Which recipient the composer currently addresses.
    #[must_use]
    pub fn recipient(&self) -> crate::duo::ComposeTarget {
        self.duo_terminal.target
    }

    /// Whether the configuration opted into the live two-worker Duo lane.
    #[must_use]
    pub fn duo_live_enabled(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|config| config.duo.enabled)
    }

    /// The configured Duo limits and optional router settings.
    #[must_use]
    pub fn duo_config(&self) -> niki_config::DuoConfig {
        self.config
            .as_ref()
            .map(|config| config.duo.clone())
            .unwrap_or_default()
    }

    /// The shared token admission ledger for the current Duo goal.
    #[must_use]
    pub fn duo_budget_arc(&self) -> Option<Arc<crate::budget::DuoBudget>> {
        self.duo_budget.clone()
    }

    /// Replace the shared Duo budget, for tests and host wiring.
    pub fn set_duo_budget(&mut self, budget: Arc<crate::budget::DuoBudget>) {
        self.duo_budget = Some(budget);
    }

    /// Start a fresh shared budget from the active configuration.
    pub(crate) fn start_duo_budget(&mut self) -> Arc<crate::budget::DuoBudget> {
        let config = self.duo_config();
        let budget = Arc::new(crate::budget::DuoBudget::new(
            u64::from(config.max_total_tokens),
            u64::from(config.max_planner_tokens),
            u64::from(config.verification_reserve),
        ));
        self.duo_budget = Some(Arc::clone(&budget));
        budget
    }

    /// Attach the live planner worker to this view's lane state.
    pub fn planner_started(&mut self, goal_id: &str, rev: u32) {
        self.duo_goal = Some((goal_id.to_owned(), rev));
        self.planner.set_live(true);
        self.planner.set_working(true);
        self.planner.set_error(None);
        self.planner_last_messages.clear();
    }

    /// Allocate the next planner turn number.
    pub fn planner_begin_turn(&mut self) -> u64 {
        self.planner.next_turn()
    }

    /// The peer messages the most recently finished planner turn produced.
    #[must_use]
    pub fn planner_last_messages(&self) -> &[crate::duo::PeerMessage] {
        &self.planner_last_messages
    }

    /// The live planner worker's last failure, when one is recorded.
    #[must_use]
    pub fn planner_last_error(&self) -> Option<&str> {
        self.planner.last_error()
    }

    /// Whether a goal is active and driving continuations.
    #[must_use]
    pub fn goal_active(&self) -> bool {
        self.goal.active()
    }

    /// The active goal's id, revision and spec, when one is running.
    #[must_use]
    pub fn active_goal_record(&self) -> Option<(String, u32, niki_goal::GoalSpec)> {
        self.goal
            .goal()
            .map(|record| (record.goal_id.clone(), record.rev, record.spec.clone()))
    }

    /// Seed the planner lane's goal from the active goal record when absent.
    pub fn planner_restore_goal(&mut self) {
        if self.planner.goal().is_none()
            && let Some(record) = self.goal.goal()
        {
            self.planner.set_goal(Some(record.spec.clone()));
        }
    }

    /// Mark the live planner worker busy or idle.
    pub fn planner_set_working(&mut self, working: bool) {
        self.planner.set_working(working);
    }

    /// Mark the live planner worker failed.
    pub fn planner_set_error(&mut self, error: Option<String>) {
        self.planner.set_error(error);
    }

    /// Detach the live planner worker and clear the Duo goal binding.
    pub fn planner_detached(&mut self) {
        self.planner.set_live(false);
        self.planner.set_working(false);
        self.planner.set_goal(None);
        self.duo_goal = None;
    }

    /// Put the planner lane to sleep; a live worker is told to cancel.
    pub fn planner_sleep_manual(&mut self) {
        self.planner.sleep(crate::duo::SleepReason::Manual);
        self.planner.set_working(false);
    }

    /// Wake the planner lane, preserving a manual sleep unless `manual`.
    pub fn planner_wake(&mut self, manual: bool) {
        self.planner.wake(manual);
    }

    /// Whether the planner may take a model call now.
    #[must_use]
    pub fn planner_eligible(&self) -> bool {
        self.planner.eligible()
    }

    /// Whether the planner is in a manual sleep that only a wake ends.
    #[must_use]
    pub fn planner_manual_sleep(&self) -> bool {
        self.planner.sleep_reason() == Some(crate::duo::SleepReason::Manual)
    }

    /// Whether a live planner worker is attached.
    #[must_use]
    pub fn planner_is_live(&self) -> bool {
        self.planner.is_live()
    }

    /// The planner's current prompt for the active goal, when one is open.
    #[must_use]
    pub fn duo_planner_prompt(&self) -> Option<String> {
        let record = self.goal.goal()?;
        let spec = self.planner.goal()?;
        Some(crate::duo::planner_turn_prompt(
            &record.goal_id,
            record.rev,
            spec,
        ))
    }

    /// Wake the planner on fresh evidence if it merely slept for lack of
    /// useful work; a manual sleep never wakes this way. Returns whether the
    /// lane woke.
    pub fn planner_wake_on_evidence(&mut self) -> bool {
        if self.planner.sleep_reason() == Some(crate::duo::SleepReason::NoUsefulWork) {
            self.planner.wake(false);
            self.transcript
                .push_notice("planner woken once: fresh evidence in the workspace");
            return true;
        }
        false
    }

    /// Record a user answer to a decision; a later peer proposal cannot
    /// replace the person's choice.
    pub fn answer_decision(&mut self, id: &str) {
        self.planner.answer_decision(id);
        if let Some(decision) = self.planner.decisions().get(id) {
            self.transcript.push_notice(format!(
                "decision {id} answered: {} (your choice governs)",
                decision.recommendation
            ));
        } else {
            self.transcript
                .push_notice(format!("no decision {id} is on record"));
        }
    }

    /// Fold one event from the live planner worker into attributed rows.
    pub fn apply_planner_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Text(delta) => self.transcript.push_peer_text("planner", &delta),
            AgentEvent::ToolStart { name, arguments } => {
                self.transcript
                    .push_peer_tool_call("planner", &name, &arguments);
            }
            AgentEvent::ToolEnd {
                name,
                output,
                is_error,
                ..
            } => {
                self.transcript
                    .push_peer_tool_result("planner", &name, &output, is_error);
            }
            AgentEvent::Usage(usage) => add_usage(&mut self.status.tokens, usage),
            AgentEvent::Notice(text) => {
                self.transcript
                    .push_notice(format!("planner: {}", niki_exec::redact_secrets(&text)));
            }
            AgentEvent::StepLimit { steps } => {
                self.transcript
                    .push_notice(format!("planner stopped after {steps} model turns"));
            }
            AgentEvent::Cancelled => {
                self.transcript.end_stream();
                self.transcript.push_notice("planner turn cancelled");
            }
            AgentEvent::UnknownDelivery {
                tool_calls, reason, ..
            } => {
                self.transcript.push_notice(format!(
                    "planner: {}",
                    niki_agent::unknown_delivery_message(tool_calls, &reason)
                ));
            }
            AgentEvent::Mutation(mutation) => {
                self.transcript.push_notice(format!(
                    "planner attempted a mutation ({}); refused by the read-only role",
                    mutation.path.display()
                ));
            }
        }
    }

    /// Apply one finished planner turn: parse its typed reply, record
    /// decisions, deduplicate messages and return the coder block to deliver.
    pub fn finish_planner(
        &mut self,
        result: Result<RunOutcome, String>,
        goal_id: &str,
        rev: u32,
        turn: u64,
    ) -> Option<String> {
        self.planner.set_working(false);
        self.transcript.end_stream();
        self.planner_last_messages.clear();
        let outcome = match result {
            Ok(outcome) => {
                self.planner.set_error(None);
                outcome
            }
            Err(message) => {
                let message = niki_exec::redact_secrets(&message);
                self.planner.set_error(Some(message.clone()));
                self.transcript
                    .push_notice(format!("planner failed: {message}; the coder continues"));
                return None;
            }
        };
        let current = self
            .goal
            .goal()
            .map(|record| (record.goal_id.clone(), record.rev));
        if current.as_ref() != Some(&(goal_id.to_owned(), rev)) {
            self.transcript
                .push_notice("stale planner reply ignored (goal or revision changed)");
            return None;
        }
        let output = crate::duo::parse_planner_output(goal_id, rev, turn, &outcome.text);
        self.planner_last_messages = output.messages.clone();
        let produced = output.produced();
        for decision in output.decisions {
            let id = decision.id.clone();
            let class = decision.class;
            let recommendation = decision.recommendation.clone();
            let default = decision.default.clone();
            let source = decision.on_silence().map(|(_, source)| source);
            self.planner.record_decision(decision, source);
            if class == niki_goal::DecisionClass::Authority {
                self.transcript.push_notice(format!(
                    "planner decision {id} (authority): {recommendation} — restricted action held; your answer is required"
                ));
            } else if let Some(default) = default {
                self.transcript.push_notice(format!(
                    "planner decision {id} ({}): {recommendation}; authorized default on silence: {default}",
                    class.label()
                ));
            } else {
                self.transcript.push_notice(format!(
                    "planner decision {id} ({}): {recommendation}; no default recorded",
                    class.label()
                ));
            }
        }
        for message in output.messages {
            self.peer_inbox.deliver(message);
        }
        let drained = self.peer_inbox.drain(crate::duo::PeerRole::Coder);
        self.planner.record_turn(produced);
        if self.planner.sleep_reason() == Some(crate::duo::SleepReason::NoUsefulWork) && produced {
            self.planner.wake(false);
        }
        if self.planner.sleep_reason() == Some(crate::duo::SleepReason::NoUsefulWork) {
            self.transcript
                .push_notice("planner asleep: no useful work left");
        }
        if drained.is_empty() {
            None
        } else {
            Some(crate::duo::peer_block(&drained))
        }
    }

    /// Note a router outcome in the transcript, attributed and without
    /// changing any permission.
    pub fn apply_router_trace(&mut self, text: impl Into<String>) {
        self.transcript
            .push_notice(format!("decision router: {}", text.into()));
    }

    /// A local, model-free recap of the Duo state for a person returning.
    ///
    /// It reads only App state and the shared budget ledger: decision sources,
    /// test state, actual spend with missing-usage uncertainty, and unfinished
    /// work or planner state.
    #[must_use]
    pub fn duo_recap(&self) -> String {
        let mut lines = Vec::new();
        match self.goal.goal() {
            Some(record) => {
                lines.push(format!(
                    "goal {} rev {}: {} ({} unmet)",
                    record.goal_id,
                    record.rev,
                    record.spec.outcome,
                    self.goal.unmet().len()
                ));
            }
            None => {
                if let Some(record) = self.goal.recovered() {
                    lines.push(format!(
                        "goal {} was interrupted; {} — set it again to continue",
                        record.goal_id, record.spec.outcome
                    ));
                } else {
                    lines.push("goal: none active".to_owned());
                }
            }
        }
        let decisions = self.planner.decisions().all();
        if decisions.is_empty() {
            lines.push("decisions: none recorded".to_owned());
        } else {
            for decision in decisions {
                let source = if decision.answered {
                    "user".to_owned()
                } else {
                    match self.planner.decision_source(&decision.id) {
                        Some(source) => source.label().to_owned(),
                        None if decision.class == niki_goal::DecisionClass::Authority => {
                            "held — authority; waits for your answer".to_owned()
                        }
                        None => "no source".to_owned(),
                    }
                };
                lines.push(format!(
                    "decision {} ({}): {} — source: {source}",
                    decision.id,
                    decision.class.label(),
                    decision.recommendation
                ));
            }
        }
        let check = self
            .checks
            .last()
            .map(|check| format!("{} — {}", check.command, check.exit.word()))
            .unwrap_or_else(|| "no check recorded".to_owned());
        lines.push(format!(
            "test state: {check}; evidence: {}",
            self.goal.last_evidence().label()
        ));
        if let Some(budget) = &self.duo_budget {
            let entries = budget.entries();
            let missing = budget.missing_usage();
            let in_flight = entries
                .iter()
                .filter(|entry| entry.settled.is_none())
                .count();
            let reserved: u64 = entries
                .iter()
                .filter(|entry| entry.settled.is_none())
                .map(|entry| entry.reserved)
                .sum();
            lines.push(format!(
                "spend: {} tokens actually settled; planner {}; decision router {}; {in_flight} in flight reserving {reserved}; {} missing-usage charge(s) held conservatively",
                budget.spent_total(),
                budget.spent_by_role("planner"),
                budget.spent_decision(),
                missing.len()
            ));
        } else {
            lines.push("spend: no live Duo budget recorded".to_owned());
        }
        let unfinished = if self.goal.unmet().is_empty() {
            if self.goal.active() {
                "goal still open".to_owned()
            } else {
                "none recorded".to_owned()
            }
        } else {
            format!("criteria still unmet: {}", self.goal.unmet().join(", "))
        };
        let planner = if !self.planner.is_live() {
            if self.planner.sleep_reason().is_some() {
                format!(
                    "asleep ({})",
                    self.planner
                        .sleep_reason()
                        .map(|reason| reason.label())
                        .unwrap_or("sleeping")
                )
            } else if self.planner.goal().is_some() {
                "not attached".to_owned()
            } else {
                "unavailable".to_owned()
            }
        } else if let Some(error) = self.planner.last_error() {
            format!("failed: {error}")
        } else if self.planner.is_working() {
            "working".to_owned()
        } else if let Some(reason) = self.planner.sleep_reason() {
            format!("asleep ({})", reason.label())
        } else {
            "idle".to_owned()
        };
        lines.push(format!("unfinished: {unfinished}"));
        lines.push(format!("planner: {planner}"));
        lines.push("recap source: local state only; no model calls".to_owned());
        lines.join("\n")
    }

    /// Switch the composer between recipients, filing the active draft under
    /// the old target and restoring the new target's own text and cursor.
    fn switch_recipient(
        &mut self,
        target: crate::duo::ComposeTarget,
        current: Option<(&str, usize)>,
    ) {
        if target == self.duo_terminal.target {
            return;
        }
        let active = self.composer.text().to_owned();
        let cursor = self.composer.cursor();
        let (text, at) = current.unwrap_or((&active, cursor));
        self.duo_terminal.switch_target(target, (text, at));
        let (text, cursor) = self.duo_terminal.restore_active();
        self.composer.restore_draft(&text, cursor);
        self.history.reset();
        self.completion = None;
        self.arguments = None;
    }

    /// The command list under the composer, when one is open.
    #[must_use]
    pub fn completion(&self) -> Option<&Completion> {
        self.completion.as_ref()
    }

    /// The argument list under the composer, when one is open.
    #[must_use]
    pub fn arguments(&self) -> Option<&ArgumentCompletion> {
        self.arguments.as_ref()
    }

    /// Insert pasted text literally.
    ///
    /// A bracketed paste is text, not keys: newlines and colons stay in the
    /// draft and only Enter sends it. While a modal is open the modal owns the
    /// keyboard, so the paste is dropped rather than reaching the composer.
    ///
    /// A paste too long to read in the composer collapses to a numbered chip,
    /// `[pasted #1, 42 lines]`. The text is kept whole and is put back when the
    /// draft is sent, so a twenty-thousand-character paste never becomes
    /// twenty-thousand characters of composer row.
    pub fn handle_paste(&mut self, text: &str) {
        if self.modal.is_some() || self.transcript_overlay.is_some() {
            return;
        }
        // A dragged file arrives as its path in a paste. When every line names
        // an image, attach them; anything else stays text.
        if let Some(images) = image_paths(text) {
            for image in images {
                self.attach(image);
            }
            self.history.reset();
            self.refresh_completion();
            return;
        }
        if text.chars().count() > PASTE_LIMIT_CHARS || text.lines().count() > PASTE_LIMIT_LINES {
            self.pastes.push(text.to_owned());
            let chip = paste_chip(self.pastes.len(), text);
            self.composer.insert_str(&chip);
        } else {
            self.composer.insert_str(text);
        }
        self.history.reset();
        self.refresh_completion();
    }

    /// Attach one image and put its chip where the caret is.
    fn attach(&mut self, image: Image) {
        if self.images.len() >= attach::MAX_IMAGES {
            self.transcript.push_notice(format!(
                "a prompt carries at most {} images",
                attach::MAX_IMAGES
            ));
            return;
        }
        self.attach_serial += 1;
        let number = self.attach_serial;
        let chip = image_chip(number, &image.name);
        self.composer.insert_str(&chip);
        self.history.reset();
        self.refresh_completion();
        self.images.push(Attached { number, image });
    }

    /// Read the clipboard and attach what it holds, or say what to do instead.
    fn paste_image(&mut self) {
        match attach::clipboard_image() {
            Ok(bytes) => match Image::from_bytes("clipboard", bytes) {
                Ok(image) => self.attach(image),
                Err(error) => self.transcript.push_notice(error.to_string()),
            },
            Err(error) => self.transcript.push_notice(error.to_string()),
        }
    }

    /// The images whose chip still sits in the draft, handed over and forgotten.
    ///
    /// A chip edited away drops its image, so what is sent is what the person
    /// can read. A chip that survives stays in the text as a label beside the
    /// bytes it names.
    fn take_images(&mut self, text: &str) -> Vec<Image> {
        let attached = std::mem::take(&mut self.images);
        let mut kept = Vec::new();
        for entry in attached {
            if text.contains(&image_chip(entry.number, &entry.image.name)) {
                kept.push(entry.image);
            }
        }
        kept
    }

    /// One line describing every attachment, or `None` when there are none.
    #[must_use]
    pub fn attachment_line(&self) -> Option<String> {
        if self.images.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .images
            .iter()
            .map(|entry| {
                let image = &entry.image;
                format!(
                    "{}  {}×{} {}  {}",
                    image.name,
                    image.width,
                    image.height,
                    image.media_type.extension(),
                    human_bytes(image.byte_size())
                )
            })
            .collect();
        Some(parts.join("  ·  "))
    }

    /// Rows the attachment line needs above the composer.
    #[must_use]
    pub fn attachment_height(&self) -> u16 {
        u16::from(!self.images.is_empty())
    }

    /// Switch the marker registry.
    pub fn set_glyphs(&mut self, glyphs: GlyphMode) {
        self.glyphs = glyphs;
    }

    /// Switch animation on or off.
    pub fn set_motion(&mut self, motion: Motion) {
        self.motion = motion;
    }

    /// Switch the named effects on or off.
    pub fn set_effects(&mut self, effects: Effects) {
        self.effects = effects;
    }

    /// The markers to draw with.
    #[must_use]
    pub fn marks(&self) -> Glyphs {
        Glyphs::for_ascii(self.glyphs.is_ascii())
    }

    /// The separator between status fields, in a character the terminal can
    /// draw.
    #[must_use]
    pub fn separator(&self) -> &'static str {
        if self.glyphs.is_ascii() {
            " | "
        } else {
            " · "
        }
    }

    /// The status bar's state line: what the session is, with the queue depth
    /// when one is waiting.
    ///
    /// Counts live on [`Self::accounting_line`] instead, so the directory never
    /// scrolls off a long session.
    #[must_use]
    pub fn status_line(&self) -> String {
        // While a turn runs the live row above the composer already carries the
        // spinner and the state word; repeating them here would say "working"
        // twice, one line apart.
        let line = if self.status.turn == TurnState::Working {
            self.status.context_line(self.separator())
        } else {
            self.status.state_line(self.separator(), self.spinner())
        };
        if self.queued.is_empty() {
            line
        } else {
            format!("{line}{}queued {}", self.separator(), self.queued.len())
        }
    }

    /// The context and token accounting, once the agent has reported any.
    #[must_use]
    pub fn accounting_line(&self) -> Option<String> {
        self.status.accounting(self.separator())
    }

    /// Start the clock the first time a busy turn is drawn, and clear it once
    /// the turn ends.
    ///
    /// Called from the draw path so every transition — submit, steer, approve,
    /// cancel, fail — is covered without each one having to remember. A wait
    /// for an answer clears the activity so its phrase does not grow while the
    /// approval card owns the screen; returning to work begins a fresh
    /// `Thinking` stage.
    pub fn sync_turn_clock(&mut self) {
        match self.status.turn {
            TurnState::Working => {
                let now = Instant::now();
                if self.turn_clock.is_none() {
                    self.turn_clock = Some(now);
                }
                if self.activity.is_none() {
                    self.activity = Some(Activity::thinking(now));
                }
            }
            TurnState::Waiting => {
                if self.turn_clock.is_none() {
                    self.turn_clock = Some(Instant::now());
                }
                self.activity = None;
            }
            TurnState::Idle | TurnState::Incomplete | TurnState::Cancelled | TurnState::Failed => {
                self.turn_clock = None;
                self.activity = None;
            }
        }
    }

    /// The live row above the composer while a turn runs.
    ///
    /// An elapsed clock is the difference between "something is happening" and
    /// "something happened two hundred seconds ago and may be wedged". The
    /// heading names what the turn is doing now, in two or three words, so the
    /// row answers "what is it waiting on?" as well as "is it alive?". The
    /// interrupt key is named here rather than only in the key list because
    /// this is the moment a person looks for it.
    #[must_use]
    pub fn working_line(&self) -> Option<String> {
        self.working_line_at(Instant::now())
    }

    /// The live row that belongs to `now`.
    #[must_use]
    pub fn working_line_at(&self, now: Instant) -> Option<String> {
        let started = self
            .turn_clock
            .filter(|_| self.status.turn == TurnState::Working)?;
        let elapsed = now.saturating_duration_since(started);
        Some(format!(
            "{} {} ({}{}esc to interrupt)",
            self.loading_glyph(),
            self.activity_label(now),
            crate::status::format_elapsed(elapsed),
            self.separator()
        ))
    }

    /// The phrase beside the busy-row glyph.
    ///
    /// A tool or stream keeps its concrete phrase until the next event; a plain
    /// model wait advances through the time stages on [`thinking_label`].
    fn activity_label(&self, now: Instant) -> String {
        if let Some(activity) = &self.activity {
            if activity.thinking {
                return thinking_label(now.saturating_duration_since(activity.since)).to_owned();
            }
            return activity.label.clone();
        }
        let started = self.turn_clock.unwrap_or(now);
        thinking_label(now.saturating_duration_since(started)).to_owned()
    }

    /// Whether anything real has happened: a prompt, a turn, or a token count.
    ///
    /// A notice — a trust warning, a theme change — is not a start.
    #[must_use]
    pub fn started(&self) -> bool {
        self.transcript.has_conversation()
            || self.status.turn != TurnState::Idle
            || self.status.tokens != Usage::default()
    }

    /// The key hints for the footer's second line, shortened to fit `width`.
    ///
    /// The list runs most useful first, so a narrow terminal keeps `/` and `?`
    /// and drops the rest rather than clipping one in half.
    #[must_use]
    pub fn hints(&self, width: usize) -> String {
        let mut items: Vec<(String, &'static str)> = Vec::with_capacity(6);
        // A resize in flight owns the keys, so its hints come before anything
        // else and survive the narrowest footer.
        if let Some(capture) = self.resize_capture {
            items.push((capture.kind.label().to_owned(), "resize"));
            items.push(("arrows".to_owned(), "move"));
            items.push(("enter".to_owned(), "keep"));
            items.push(("esc".to_owned(), "cancel"));
        }
        if self.file_search {
            items.push(("type".to_owned(), "file search"));
            items.push(("enter".to_owned(), "next match"));
            items.push(("esc".to_owned(), "done"));
        }
        if self.rail_filtering {
            items.push(("type".to_owned(), "rail filter"));
            items.push(("enter".to_owned(), "done"));
            items.push(("esc".to_owned(), "done"));
        }
        // What is waiting behind the running turn is the most useful thing the
        // footer can name, so it comes first and survives a narrow width.
        if !self.queued.is_empty() {
            items.push(("↑".to_owned(), "takes one back"));
        }
        items.push(("/".to_owned(), "commands"));
        let chord = |action: Action| self.keymap.binding_for(action).map(chord_label);
        if let Some(chord) = chord(Action::Help) {
            items.push((chord, "keys"));
        }
        if let Some(chord) = chord(Action::Workspace) {
            items.push((chord, "workspace"));
        }
        if self.workspace.open {
            if let Some(chord) = chord(Action::FocusNext) {
                items.push((chord, "focus"));
            }
            if self.workspace.focus == Pane::Inspector
                && self.workspace.inspector_open
                && self.composer.is_empty()
            {
                items.push(("enter".to_owned(), "actions"));
            }
            if self.workspace.focus == Pane::Dock && self.workspace.dock_open {
                items.push(("arrows".to_owned(), "activity tab"));
            }
        }
        if let Some(chord) = chord(Action::Transcript) {
            items.push((chord, "transcript"));
        }
        if let Some(chord) = chord(Action::Quit) {
            items.push((chord, "quit"));
        }
        let separator = self.separator();
        let mut line = String::new();
        for (index, (key, action)) in items.iter().enumerate() {
            let hint = format!("{key} {action}");
            let candidate = if index == 0 {
                hint
            } else {
                format!("{line}{separator}{hint}")
            };
            if niki_render::display_width(&candidate) > width {
                break;
            }
            line = candidate;
        }
        line
    }

    /// The spinner frame, if one may animate.
    ///
    /// Reduced motion answers a static star rather than nothing: the turn is
    /// still visibly working. With the `progress` effect off there is no
    /// glyph at all, and the state word alone carries the information.
    #[must_use]
    pub fn spinner(&self) -> Option<char> {
        self.spinner_at(Instant::now())
    }

    /// The spinner frame that belongs to `now`.
    ///
    /// A turn that has only just started draws no frame: a fast answer would
    /// otherwise flash one. The busy row itself appears at once, so the
    /// acknowledgement is never delayed.
    #[must_use]
    pub fn spinner_at(&self, now: Instant) -> Option<char> {
        if !self.status.turn.is_busy() || !self.effects.progress {
            return None;
        }
        if let Some(started) = self.turn_clock
            && now.saturating_duration_since(started) < SPINNER_DELAY
        {
            return None;
        }
        if !self.motion.allows_spinner() {
            return Some(if self.glyphs.is_ascii() {
                motion::RESTING_ASCII
            } else {
                motion::RESTING_UNICODE
            });
        }
        let frames: &[char] = if self.glyphs.is_ascii() {
            &motion::ASCII_LOADING
        } else {
            &motion::UNICODE_LOADING
        };
        frames.get(self.spinner % frames.len()).copied()
    }

    /// The busy row's glyph: the phased star while motion is allowed, or the
    /// resting star when motion is reduced or the `progress` effect is off.
    ///
    /// The row always carries a glyph, so it never looks like plain static
    /// text, even when it does not animate.
    #[must_use]
    pub fn loading_glyph(&self) -> char {
        if !self.effects.progress || !self.motion.allows_spinner() {
            return if self.glyphs.is_ascii() {
                motion::RESTING_ASCII
            } else {
                motion::RESTING_UNICODE
            };
        }
        let frames: &[char] = if self.glyphs.is_ascii() {
            &motion::ASCII_LOADING
        } else {
            &motion::UNICODE_LOADING
        };
        frames[self.spinner % frames.len()]
    }

    /// The marker on a tool call that is still running.
    ///
    /// Without motion or without the `shimmer` effect it stays on the first
    /// frame, so a long step is still marked as alive rather than frozen.
    #[must_use]
    pub fn activity_glyph(&self) -> char {
        let frames = if self.glyphs.is_ascii() {
            motion::ACTIVITY_ASCII
        } else {
            motion::ACTIVITY_UNICODE
        };
        if !self.effects.shimmer || !self.motion.allows_spinner() {
            return frames[0];
        }
        frames[(self.spinner / motion::ACTIVITY_TICKS) % frames.len()]
    }

    /// Advance the spinner; the screen calls this on every idle tick.
    pub fn tick(&mut self) {
        self.spinner = self.spinner.wrapping_add(1);
    }

    /// The terminal window title: the project, then what the turn is doing.
    ///
    /// A terminal the person is not looking at still says whether the turn is
    /// working, and while it waits for an answer the marker blinks every half
    /// second. Reduced motion or the `title` effect off makes it static; ASCII
    /// mode uses ` - ` and `*`/`o`. Control characters are stripped so a path
    /// cannot inject a terminal escape.
    #[must_use]
    pub fn title(&self) -> String {
        let project = Path::new(&self.status.cwd)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("niki");
        let separator = if self.glyphs.is_ascii() {
            " - "
        } else {
            " — "
        };
        let (state, marker) = match self.status.turn {
            TurnState::Idle => ("idle", None),
            TurnState::Working => ("working", None),
            TurnState::Waiting => {
                let (on, off) = if self.glyphs.is_ascii() {
                    ('*', 'o')
                } else {
                    ('●', '○')
                };
                let lit = !self.motion.allows_spinner() || (self.spinner / 5).is_multiple_of(2);
                ("needs you", Some(if lit { on } else { off }))
            }
            TurnState::Incomplete => ("incomplete", None),
            TurnState::Cancelled => ("cancelled", None),
            TurnState::Failed => ("failed", None),
        };
        let title = match marker {
            Some(marker) => format!("{marker} {project}{separator}{state}"),
            None => format!("{project}{separator}{state}"),
        };
        title
            .chars()
            .filter(|character| !character.is_control())
            .collect()
    }

    /// Rows the composer block needs: its text plus the rule above it.
    #[must_use]
    pub fn composer_height(&self) -> u16 {
        let lines = u16::try_from(self.composer.line_count()).unwrap_or(u16::MAX);
        lines.clamp(1, MAX_COMPOSER_LINES) + 1
    }

    /// Rows the command list needs under the composer: one per match and one
    /// for the highlighted command's description.
    #[must_use]
    pub fn completion_height(&self) -> u16 {
        let rows = match (&self.completion, &self.arguments) {
            (Some(completion), _) => completion.commands().len() + 1,
            (None, Some(arguments)) => arguments.choices().len() + 1,
            (None, None) => return 0,
        };
        u16::try_from(rows).unwrap_or(u16::MAX)
    }

    /// Handle one key press.
    ///
    /// The composer owns the keys a person typing expects — characters,
    /// arrows, Home and End, Enter to send and Esc to clear — so the transcript
    /// is scrolled with PageUp, PageDown and the mouse wheel instead. The
    /// command list and the prompt history take the arrows while each is open.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Command> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        // The cancel and quit chords are fixed: matched here, before any modal
        // or overlay, so a `[keys]` entry can neither move them nor hide them.
        if control {
            let action = match key.code {
                KeyCode::Char('c') => Some(Action::Cancel),
                KeyCode::Char('d') => Some(Action::Quit),
                _ => None,
            };
            if let Some(action) = action {
                return self.perform_action(action);
            }
        }
        // On the rail, Ctrl+X folds an attention marker; on the processes
        // pane the same chord stops the selected process.
        if control
            && key.code == KeyCode::Char('x')
            && self.workspace.open
            && self.workspace.focus == Pane::Rail
        {
            self.dismiss_attention();
            return None;
        }
        if self.modal.is_some() {
            return self.modal_key(key);
        }
        if self.transcript_overlay.is_some() {
            let stays = self
                .transcript_overlay
                .as_mut()
                .is_some_and(|overlay| overlay.handle_key(key));
            if !stays {
                self.transcript_overlay = None;
            }
            return None;
        }
        // A splitter resize owns the keys until Enter keeps it or Esc puts the
        // starting sizes back. Ctrl+C and Ctrl+D above still work, and a modal
        // above still takes its keys first.
        if self.resize_capture.is_some() {
            self.resize_capture_key(key);
            return None;
        }
        // While a document search is being typed, printable keys belong to
        // the query, not the draft.
        if self.file_search {
            self.file_search_key(key);
            return None;
        }
        if self.rail_filtering {
            self.rail_filter_key(key);
            return None;
        }
        // The focused inspector's tab keys switch tabs without ever touching
        // the draft: Ctrl+Tab/Ctrl+W and Alt+arrows are the widget's chords.
        if self.workspace.open && self.workspace.focus == Pane::Inspector {
            if key.modifiers.contains(KeyModifiers::ALT)
                && matches!(key.code, KeyCode::Left | KeyCode::Right)
            {
                self.cycle_inspector_tab(key.code == KeyCode::Right);
                return None;
            }
            if control && key.code == KeyCode::Tab {
                self.cycle_inspector_tab(true);
                return None;
            }
            if control && key.code == KeyCode::BackTab {
                self.cycle_inspector_tab(false);
                return None;
            }
            if control && key.code == KeyCode::Char('w') {
                self.close_active_inspector_tab();
                return None;
            }
        }
        // The focused dock's left and right arrows choose its tab; they are
        // the focused widget's keys, not the composer's cursor.
        if self.workspace.open
            && self.workspace.focus == Pane::Dock
            && matches!(key.code, KeyCode::Left | KeyCode::Right)
        {
            self.cycle_activity_dock(key.code == KeyCode::Right);
            return None;
        }
        // While the workspace is open and the composer is empty, the arrows
        // move the pane cursor rather than the prompt history: a person
        // reviewing rows must not overwrite a draft or recall an old prompt.
        if self.workspace.open
            && self.composer.is_empty()
            && self.completion.is_none()
            && key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
        {
            self.workspace_move(if key.code == KeyCode::Up { -1 } else { 1 });
            return None;
        }
        let command = if let Some(action) = self.keymap.action_for(key) {
            self.perform_action(action)
        } else {
            match key.code {
                KeyCode::Enter => self.enter(key.modifiers),
                KeyCode::Esc => self.escape(),
                KeyCode::Tab if !key.modifiers.contains(KeyModifiers::SHIFT) => self.tab(),
                KeyCode::Backspace => {
                    self.composer.backspace();
                    self.history.reset();
                    None
                }
                KeyCode::Delete => {
                    self.composer.delete();
                    self.history.reset();
                    None
                }
                KeyCode::Left => {
                    self.composer.left();
                    self.history.reset();
                    None
                }
                KeyCode::Right => {
                    self.composer.right();
                    self.history.reset();
                    None
                }
                KeyCode::Up => {
                    self.up();
                    None
                }
                KeyCode::Down => {
                    self.down();
                    None
                }
                KeyCode::Home => {
                    self.composer.home();
                    self.history.reset();
                    None
                }
                KeyCode::End => {
                    self.composer.end();
                    self.history.reset();
                    None
                }
                KeyCode::PageUp => {
                    let step = -(self.page.saturating_sub(1).max(1) as isize);
                    if (self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Checks)
                        || (self.workspace.focus == Pane::Dock
                            && self.workspace.dock_tab == DockTab::Checks)
                    {
                        self.scroll_checks(step);
                    } else if (self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Processes)
                        || (self.workspace.focus == Pane::Dock
                            && self.workspace.dock_tab == DockTab::Processes)
                    {
                        self.scroll_processes(step);
                    } else if self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Changes
                    {
                        self.scroll_inspector(step);
                    } else if self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::File
                    {
                        self.scroll_file(step);
                    } else if self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Review
                    {
                        self.scroll_review(step);
                    } else {
                        self.scroll.up(self.page.saturating_sub(1).max(1));
                    }
                    None
                }
                KeyCode::PageDown => {
                    let step = self.page.saturating_sub(1).max(1) as isize;
                    if (self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Checks)
                        || (self.workspace.focus == Pane::Dock
                            && self.workspace.dock_tab == DockTab::Checks)
                    {
                        self.scroll_checks(step);
                    } else if (self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Processes)
                        || (self.workspace.focus == Pane::Dock
                            && self.workspace.dock_tab == DockTab::Processes)
                    {
                        self.scroll_processes(step);
                    } else if self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Changes
                    {
                        self.scroll_inspector(step);
                    } else if self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::File
                    {
                        self.scroll_file(step);
                    } else if self.workspace.focus == Pane::Inspector
                        && self.workspace.inspector == Inspector::Review
                    {
                        self.scroll_review(step);
                    } else {
                        self.scroll.down(self.page.saturating_sub(1).max(1));
                    }
                    None
                }
                KeyCode::Char(character) if control && character.eq_ignore_ascii_case(&'z') => {
                    let redo = character == 'Z' || key.modifiers.contains(KeyModifiers::SHIFT);
                    let changed = if redo {
                        self.composer.redo()
                    } else {
                        self.composer.undo()
                    };
                    self.history.reset();
                    if !changed {
                        self.transcript.push_notice(if redo {
                            "nothing to redo"
                        } else {
                            "nothing to undo"
                        });
                    }
                    None
                }
                KeyCode::Char('z') if key.modifiers.contains(KeyModifiers::ALT) => {
                    if !self.composer.redo() {
                        self.transcript.push_notice("nothing to redo");
                    }
                    self.history.reset();
                    None
                }
                KeyCode::Char('?') if self.composer.is_empty() => {
                    self.open_help();
                    None
                }
                KeyCode::Char(character)
                    if !control && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    self.composer.insert_char(character);
                    self.history.reset();
                    None
                }
                _ => None,
            }
        };
        self.refresh_completion();
        command
    }

    /// Run one action from the key table, returning what the host must do.
    fn perform_action(&mut self, action: Action) -> Option<Command> {
        match action {
            Action::Cancel => {
                self.cancel();
                Some(Command::Cancel)
            }
            Action::Quit => {
                self.queued.clear();
                Some(Command::Quit)
            }
            Action::NewSession => self.clear_session("/new"),
            Action::SessionBrowser => {
                self.open_threads();
                None
            }
            Action::Transcript => {
                self.open_transcript();
                None
            }
            Action::CopyAnswer => self.copy(),
            Action::ToggleToolOutput => {
                self.toggle_tools();
                None
            }
            Action::OpenEditor => Some(Command::EditPrompt),
            Action::Help => {
                self.open_help();
                None
            }
            Action::ToggleAutoApprove => {
                let requested = self.status.mode.cycle();
                let mode = self.constrain_mode(requested);
                if mode != requested {
                    self.transcript.push_notice(format!(
                        "approval mode is capped at {} by policy",
                        mode.label()
                    ));
                }
                self.pinned_mode = Some(mode);
                self.status.mode = mode;
                Some(Command::Mode(mode))
            }
            Action::AttachImage => {
                self.paste_image();
                None
            }
            Action::CommandPalette => {
                self.open_palette();
                None
            }
            Action::Workspace => {
                self.toggle_workspace();
                None
            }
            Action::ToggleRail => {
                self.toggle_rail();
                None
            }
            Action::ToggleRailFiles => {
                self.toggle_rail_files();
                None
            }
            Action::RailFilter => {
                self.begin_rail_filter();
                None
            }
            Action::ToggleDock => {
                self.toggle_activity_dock();
                None
            }
            Action::DockNext => {
                self.cycle_activity_dock(true);
                None
            }
            Action::DockPrevious => {
                self.cycle_activity_dock(false);
                None
            }
            Action::Resize => {
                self.begin_keyboard_resize();
                None
            }
            Action::InspectorNext => {
                self.cycle_inspector_tab(true);
                None
            }
            Action::InspectorPrevious => {
                self.cycle_inspector_tab(false);
                None
            }
            Action::CloseInspectorTab => {
                self.close_active_inspector_tab();
                None
            }
            Action::ReopenInspectorTab => {
                self.reopen_inspector_tab();
                None
            }
            Action::RefreshFile => {
                self.refresh_active_file();
                None
            }
            Action::FileSearch => {
                self.begin_file_search();
                None
            }
            Action::Review => {
                self.open_review();
                None
            }
            Action::FocusNext => {
                self.focus_next_pane();
                None
            }
            Action::Inspect => {
                self.inspect_selected();
                None
            }
            Action::Pin => {
                self.pin_selected();
                None
            }
            Action::AttachEvidence => {
                self.attach_selected();
                None
            }
            Action::Changes => {
                self.inspect_changes();
                None
            }
            Action::Scope => {
                self.cycle_scope();
                None
            }
            Action::Maximize => {
                self.maximize_inspector();
                None
            }
            Action::Checks => {
                self.open_checks();
                None
            }
            Action::Processes => {
                self.open_processes();
                None
            }
            Action::StopProcess => {
                self.stop_selected_process();
                None
            }
            Action::Back => {
                if self.file_search {
                    self.file_search = false;
                    None
                } else if self.rail_filtering {
                    self.rail_filtering = false;
                    None
                } else if self.resize_capture.is_some() {
                    self.cancel_resize();
                    None
                } else if self.workspace.back() {
                    None
                } else {
                    self.escape()
                }
            }
            Action::SwitchTarget => {
                let next = match self.duo_terminal.target {
                    crate::duo::ComposeTarget::Coder => crate::duo::ComposeTarget::Planner,
                    crate::duo::ComposeTarget::Planner => crate::duo::ComposeTarget::Coder,
                };
                self.switch_recipient(next, None);
                None
            }
            _ => None,
        }
    }

    /// Switch palette by name, or to the next one when no name is given.
    pub fn theme(&mut self, name: Option<&str>) {
        match name {
            Some(name) => match palette(name) {
                Some(found) => {
                    self.palette = found;
                    self.transcript
                        .push_notice(format!("theme: {}", found.title));
                }
                None => {
                    let names: Vec<&str> = PALETTES.iter().map(|entry| entry.name).collect();
                    self.transcript.push_notice(format!(
                        "there is no {name} theme; try {}",
                        names.join(", ")
                    ));
                }
            },
            None => {
                let next = next_palette(self.palette.name);
                self.palette = next;
                self.transcript
                    .push_notice(format!("theme: {}", next.title));
            }
        }
    }

    /// Print the discovered skills into the transcript.
    ///
    /// One row per skill, with the description and the path to read: the same
    /// three things the model is given, so a person can tell why the model
    /// reached for a skill and where its instructions live.
    fn show_skills(&mut self) {
        if self.skills.is_empty() {
            self.transcript
                .push_notice("no skills found; add one at .niki/skills/<name>/SKILL.md");
            return;
        }
        for skill in self.skills.list() {
            self.transcript.push_notice(format!(
                "{}: {}\n  {}",
                skill.name(),
                skill.description(),
                skill.location()
            ));
        }
        for warning in self.skills.warnings() {
            self.transcript.push_notice(format!("skipped: {warning}"));
        }
    }

    /// Move the transcript one wheel notch, away from the newest line or back
    /// towards it. While the whole transcript is open, the wheel moves it.
    pub fn wheel(&mut self, up: bool) {
        self.wheel_at(up, None);
    }

    /// Scroll for the wheel with the pointer at `at` (column, row).
    ///
    /// Over the file inspector the wheel scrolls the file; anywhere else it
    /// scrolls the transcript, as [`App::wheel`] always has.
    pub fn wheel_at(&mut self, up: bool, at: Option<(u16, u16)>) {
        let over_file = self.transcript_overlay.is_none()
            && self.workspace.open
            && self.workspace.inspector == Inspector::File
            && at.is_some_and(|(column, row)| {
                self.hit
                    .inspector
                    .is_some_and(|area| contains(area, column, row))
            });
        if over_file {
            let step = WHEEL_LINES as isize;
            self.scroll_file(if up { -step } else { step });
            return;
        }
        if let Some(overlay) = self.transcript_overlay.as_mut() {
            if up {
                overlay.scroll_up(WHEEL_LINES);
            } else {
                overlay.scroll_down(WHEEL_LINES);
            }
            return;
        }
        if up {
            self.scroll.up(WHEEL_LINES);
        } else {
            self.scroll.down(WHEEL_LINES);
        }
    }

    /// Open the keymap overlay.
    pub fn open_help(&mut self) {
        self.modal = Some(Modal::Help(HelpOverlay::with_bindings(
            self.keymap().bindings(),
        )));
    }

    /// Open the status card, or close it when it is already open.
    ///
    /// The card is read-only: opening it sends nothing to the model and writes
    /// no transcript row.
    pub fn open_status(&mut self) {
        if matches!(self.modal, Some(Modal::Status(_))) {
            self.modal = None;
            return;
        }
        self.modal = Some(Modal::Status(StatusCard::new(self.status_fields())));
    }

    /// The status card's labelled lines, read from the state the screen holds.
    fn status_fields(&self) -> Vec<StatusField> {
        let spec = &self.status.model;
        let provider = spec
            .split_once(':')
            .map_or(spec.as_str(), |(provider, _)| provider);
        let mut fields = vec![
            StatusField::new("model", spec.clone()),
            StatusField::new("provider", provider),
            StatusField::new("mode", self.status.mode.label()),
            StatusField::new(
                "effort",
                self.status
                    .effort
                    .map_or("provider default", |effort| effort.label()),
            ),
            StatusField::new("session", self.session_label()),
            StatusField::new("session file", self.session_file_label()),
            StatusField::new("workspace", self.status.cwd.clone()),
            StatusField::new("execution", self.execution_label()),
            StatusField::new("capabilities", self.capabilities_label()),
            StatusField::new("tokens", self.tokens_label()),
            StatusField::new("skills", self.skills.list().len().to_string()),
        ];
        let mcp = self.mcp_tool_count();
        if mcp > 0 {
            fields.push(StatusField::new("mcp tools", mcp.to_string()));
        }
        fields.push(StatusField::new(
            "client",
            format!("niki {}", env!("CARGO_PKG_VERSION")),
        ));
        fields
    }

    /// The boundary shell commands run inside, and what it does not cover.
    fn execution_label(&self) -> String {
        match self.status.execution {
            niki_exec::Profile::Host => "host (policy only)".to_owned(),
            niki_exec::Profile::Restricted => {
                "restricted shell (hooks and MCP servers stay on the host)".to_owned()
            }
        }
    }

    /// The effective capability per action class, from the policy in force.
    ///
    /// The same matrix the gate enforces, so what the card says is what a call
    /// meets: `reads allowed · edits asks · commands asks · network asks ·
    /// integrations asks · questions allowed`, with read-only shown as
    /// `denied`.
    fn capabilities_label(&self) -> String {
        let matrix =
            niki_policy::capability_matrix(self.status.mode, self.status.writes, &self.allow);
        niki_policy::ActionClass::all()
            .iter()
            .map(|class| format!("{} {}", class.label(), matrix[class].label()))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn session_label(&self) -> String {
        let Some(id) = &self.session else {
            return "not saved".to_owned();
        };
        if self.saved_turn {
            id.as_str().to_owned()
        } else {
            format!("{} new", id.as_str())
        }
    }

    fn session_file_label(&self) -> String {
        self.session_file
            .as_ref()
            .map_or_else(|| "unknown".to_owned(), |path| path.display().to_string())
    }

    fn tokens_label(&self) -> String {
        let Some(report) = self.status.context else {
            return "not measured yet".to_owned();
        };
        let used = format_tokens(u64::try_from(report.estimated_tokens).unwrap_or(u64::MAX));
        match self.status.context_window {
            Some(window) if window > 0 => {
                let limit = format_tokens(u64::try_from(window).unwrap_or(u64::MAX));
                match context_percentage(report.estimated_tokens, window) {
                    Some(percent) => format!("{used} / {limit} ({percent}%)"),
                    None => format!("{used} / {limit}"),
                }
            }
            _ => format!("{used} / unknown"),
        }
    }

    fn mcp_tool_count(&self) -> usize {
        self.tools
            .iter()
            .filter(|name| name.starts_with("mcp__"))
            .count()
    }

    /// Open the whole conversation, starting at its newest line.
    pub fn open_transcript(&mut self) {
        self.transcript_overlay = Some(TranscriptOverlay::new());
    }

    /// Whether the transcript draws every tool row.
    #[must_use]
    pub fn tools_expanded(&self) -> bool {
        self.tools_expanded
    }

    /// Show every tool row, or go back to the newest few of each run.
    ///
    /// Collapsing loses nothing: the rows are still in the transcript and
    /// `Ctrl+T` opens the whole conversation.
    pub fn toggle_tools(&mut self) {
        self.tools_expanded = !self.tools_expanded;
        let notice = if self.tools_expanded {
            "showing every tool call"
        } else {
            "collapsing long tool runs; ctrl+e shows all"
        };
        self.transcript.push_notice(notice);
        self.scroll.reset();
    }

    /// Open the model picker over the configured models.
    pub fn open_models(&mut self) {
        self.modal = Some(Modal::Models(self.models.clone()));
    }

    /// Open the session browser over the live sessions the store holds.
    ///
    /// The rows come from the same listing `/resume` prints, so choosing one
    /// takes the same path `/resume <id>` does. Archived sessions are left
    /// out; an archived id still opens through `/resume <id>`.
    pub fn open_threads(&mut self) {
        if self.refuse_while_busy("/threads") {
            return;
        }
        let Some(store) = &self.sessions else {
            self.transcript
                .push_notice("no sessions are saved in this build");
            return;
        };
        let summaries = match store.list_active() {
            Ok(summaries) => summaries,
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not list the sessions: {error}"));
                return;
            }
        };
        if summaries.is_empty() {
            self.transcript.push_notice("no sessions are saved yet");
            return;
        }
        let entries = summaries.iter().map(thread_entry).collect();
        self.modal = Some(Modal::Threads(ThreadPicker::new(entries)));
    }

    /// `/park [name]`: keep the composer on the draft shelf.
    ///
    /// The name defaults to the first line, shortened to fit a row. Parking
    /// writes only to the local store, so it is safe during a running turn and
    /// never sends anything. The text and images are passed in because the
    /// command line has already cleared the composer by the time it dispatches.
    pub fn park_draft(&mut self, name: Option<&str>, text: &str, cursor: usize, images: &[Image]) {
        let Some(store) = &self.sessions else {
            self.transcript
                .push_notice("no session store is open; the draft was not parked");
            return;
        };
        if text.trim().is_empty() && images.is_empty() {
            self.transcript
                .push_notice("nothing to park: the composer is empty");
            return;
        }
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| draft_name(text));
        match store.park_draft(Path::new(&self.status.cwd), &name, text, cursor, images) {
            Ok(_) => {
                self.transcript.push_notice(format!(
                    "parked `{name}` with {} image(s); /drafts recalls it",
                    images.len()
                ));
            }
            Err(error) => self
                .transcript
                .push_notice(format!("could not park `{name}`: {error}")),
        }
    }

    /// `/drafts`: list the parked drafts for this workspace.
    pub fn open_drafts(&mut self) {
        let Some(store) = &self.sessions else {
            self.transcript
                .push_notice("no session store is open; drafts are unavailable");
            return;
        };
        let drafts = match store.drafts(Path::new(&self.status.cwd)) {
            Ok(drafts) => drafts,
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not list the drafts: {error}"));
                return;
            }
        };
        if drafts.is_empty() {
            self.transcript
                .push_notice("no drafts are parked yet; /park saves the composer");
            return;
        }
        let entries = drafts
            .iter()
            .map(|draft| DraftEntry::new(draft.id, &draft.name, &draft.text, draft.images.len()))
            .collect();
        self.modal = Some(Modal::Drafts(DraftPicker::new(entries)));
    }

    /// `/recipe`: keep an instruction and the command that checks it.
    ///
    /// A recipe belongs to one workspace root. Run with no argument from the
    /// palette, a non-empty composer is saved under its first line; with an
    /// empty composer the command lists what is saved. `save` reads the
    /// composer and leaves it alone; `recall` fills an empty composer and
    /// prints the saved verification command without running it, because a
    /// command still needs the normal approval flow. Nothing here calls a
    /// model.
    pub fn recipe(&mut self, target: Option<&str>) {
        enum RecipeAction {
            List,
            Save(String),
            Delete(String),
            Recall(String),
        }
        let action = match target.map(str::trim).filter(|rest| !rest.is_empty()) {
            None => {
                let draft = self.composer.text().trim().to_owned();
                if draft.is_empty() {
                    RecipeAction::List
                } else {
                    RecipeAction::Save(draft_name(&draft))
                }
            }
            Some("list") => RecipeAction::List,
            Some(rest) => {
                if let Some(name) = rest.strip_prefix("save ") {
                    RecipeAction::Save(name.trim().to_owned())
                } else if rest == "save" {
                    RecipeAction::Save(String::new())
                } else if let Some(name) = rest
                    .strip_prefix("delete ")
                    .or_else(|| rest.strip_prefix("rm "))
                {
                    RecipeAction::Delete(name.trim().to_owned())
                } else {
                    RecipeAction::Recall(rest.to_owned())
                }
            }
        };
        let Some(store) = &self.sessions else {
            self.transcript
                .push_notice("no session store is open; exercises are unavailable");
            return;
        };
        let root = Path::new(&self.status.cwd).to_path_buf();
        match action {
            RecipeAction::List => {
                let recipes = match store.recipes(&root) {
                    Ok(recipes) => recipes,
                    Err(error) => {
                        self.transcript
                            .push_notice(format!("could not list the exercises: {error}"));
                        return;
                    }
                };
                if recipes.is_empty() {
                    self.transcript.push_notice(
                        "no exercises saved here; /recipe save <name> keeps the draft and its last check",
                    );
                    return;
                }
                for recipe in recipes {
                    self.transcript.push_notice(format!(
                        "exercise `{}` · {}",
                        recipe.name,
                        recipe.instruction.lines().next().unwrap_or_default()
                    ));
                    self.transcript
                        .push_notice(match recipe.command.as_deref() {
                            Some(command) => format!("  verification: {command}"),
                            None => "  no verification command recorded".to_owned(),
                        });
                }
            }
            RecipeAction::Save(name) => {
                let instruction = self.composer.text().trim().to_owned();
                if instruction.is_empty() {
                    self.transcript
                        .push_notice("nothing to save: the composer is empty");
                    return;
                }
                let name = if name.is_empty() {
                    draft_name(&instruction)
                } else {
                    name
                };
                let command = self.checks.last().map(|check| check.command.clone());
                match store.save_recipe(&root, &name, &instruction, command.as_deref()) {
                    Ok(_) => self.transcript.push_notice(match &command {
                        Some(command) => {
                            format!("saved `{name}` with its verification command: {command}")
                        }
                        None => format!(
                            "saved `{name}`; no check has run this session, so it has no verification command"
                        ),
                    }),
                    Err(error) => self
                        .transcript
                        .push_notice(format!("could not save `{name}`: {error}")),
                }
            }
            RecipeAction::Delete(name) => {
                if name.is_empty() {
                    self.transcript
                        .push_notice("name the exercise: /recipe delete <name>");
                    return;
                }
                match store.delete_recipe(&root, &name) {
                    Ok(true) => self
                        .transcript
                        .push_notice(format!("deleted `{name}`; the draft is untouched")),
                    Ok(false) => self.transcript.push_notice(format!(
                        "no exercise named `{name}` here; /recipe lists them"
                    )),
                    Err(error) => self
                        .transcript
                        .push_notice(format!("could not delete `{name}`: {error}")),
                }
            }
            RecipeAction::Recall(name) => {
                if !self.composer.text().trim().is_empty() {
                    self.transcript.push_notice(format!(
                        "the composer holds a draft; park or clear it before recalling `{name}`"
                    ));
                    return;
                }
                let recipe = match store.recipe(&root, &name) {
                    Ok(recipe) => recipe,
                    Err(error) => {
                        self.transcript
                            .push_notice(format!("could not read `{name}`: {error}"));
                        return;
                    }
                };
                let Some(recipe) = recipe else {
                    self.transcript.push_notice(format!(
                        "no exercise named `{name}` here; /recipe lists them"
                    ));
                    return;
                };
                self.composer.clear();
                self.composer.insert_str(&recipe.instruction);
                self.history.reset();
                self.refresh_completion();
                self.transcript.push_notice(format!(
                    "recalled `{}` · {}",
                    recipe.name,
                    plural(recipe.instruction.lines().count(), "line")
                ));
                self.transcript
                    .push_notice(match recipe.command.as_deref() {
                        Some(command) => format!(
                            "verification: {command} (preview only; nothing runs until you send it)"
                        ),
                        None => "no verification command was saved with this exercise".to_owned(),
                    });
            }
        }
    }

    /// Recall a parked draft: text, caret and the images it still has.
    fn recall_draft(&mut self, id: i64) {
        self.modal = None;
        let Some(store) = &self.sessions else {
            return;
        };
        let record = match store.draft(id) {
            Ok(Some(record)) => record,
            Ok(None) => {
                self.transcript.push_notice("that draft is no longer saved");
                return;
            }
            Err(error) => {
                self.transcript
                    .push_notice(format!("could not read the draft: {error}"));
                return;
            }
        };
        self.composer.restore_draft(&record.text, record.cursor);
        self.images.clear();
        self.attach_serial = 0;
        self.evidence.clear();
        if let Some(dir) = store.media_dir() {
            for saved in &record.images {
                if let Some(image) = SessionStore::image(&dir, saved) {
                    self.attach_serial += 1;
                    let number = self.attach_serial;
                    self.images.push(Attached { number, image });
                }
            }
        }
        let missing = record.images.len().saturating_sub(self.images.len());
        self.transcript.push_notice(if missing == 0 {
            format!(
                "recalled `{}`; ctrl+z restores the previous draft",
                record.name
            )
        } else {
            format!(
                "recalled `{}` with {missing} missing image(s); ctrl+z restores the previous draft",
                record.name
            )
        });
    }

    /// Rename one parked draft and reopen the shelf on the new label.
    fn rename_draft(&mut self, id: i64, name: &str) {
        let Some(store) = &self.sessions else {
            return;
        };
        match store.rename_draft(id, name) {
            Ok(true) => {
                self.transcript.push_notice(format!("renamed to `{name}`"));
                self.open_drafts();
            }
            Ok(false) => {
                self.modal = None;
                self.transcript.push_notice("that draft is no longer saved");
            }
            Err(error) => {
                self.modal = None;
                self.transcript
                    .push_notice(format!("could not rename the draft: {error}"));
            }
        }
    }

    /// Remove one parked draft and reopen the shelf on what is left.
    fn delete_draft(&mut self, id: i64) {
        let Some(store) = &self.sessions else {
            return;
        };
        match store.remove_draft(id) {
            Ok(true) => {
                self.transcript.push_notice("draft removed");
                self.open_drafts();
            }
            Ok(false) => {
                self.modal = None;
                self.transcript.push_notice("that draft is no longer saved");
            }
            Err(error) => {
                self.modal = None;
                self.transcript
                    .push_notice(format!("could not remove the draft: {error}"));
            }
        }
    }

    fn modal_key(&mut self, key: KeyEvent) -> Option<Command> {
        let outcome = self.modal.as_mut()?.handle_key(key);
        match outcome {
            Outcome::Stay => None,
            Outcome::Close => {
                // A settings screen restores its staged values on the way out,
                // so the live screen follows the modal back before it drops it.
                if let Some(Modal::Settings(modal)) = self.modal.as_ref() {
                    let state = modal.state().clone();
                    self.sync_settings(state);
                }
                self.modal = None;
                self.pending = None;
                self.question = None;
                self.local_shell = None;
                None
            }
            Outcome::Answer(answer) => {
                self.modal = None;
                self.pending = None;
                self.question = None;
                if let Some(command) = self.local_shell.take() {
                    return self.local_answer(command, answer);
                }
                self.status.turn = TurnState::Working;
                Some(Command::Answer(answer))
            }
            Outcome::Question(reply) => {
                self.modal = None;
                self.question = None;
                self.status.turn = TurnState::Working;
                Some(Command::AnswerQuestion(reply))
            }
            Outcome::Model(spec) => {
                self.modal = None;
                Some(Command::SelectModel(spec))
            }
            Outcome::Connected(request) => {
                self.modal = None;
                self.apply_connect(request)
            }
            Outcome::Sync => {
                let state = match self.modal.as_ref() {
                    Some(Modal::Settings(modal)) => modal.state().clone(),
                    _ => return None,
                };
                self.sync_settings(state);
                None
            }
            Outcome::Apply(settings) => {
                self.commit_settings(&settings);
                None
            }
            Outcome::ReloadConfig => {
                self.reload_config_after_conflict();
                None
            }
            Outcome::OverwriteConfig => {
                self.overwrite_settings_after_conflict();
                None
            }
            Outcome::Session(id) => {
                self.modal = None;
                self.resume(Some(&id))
            }
            Outcome::Draft(id) => {
                self.recall_draft(id);
                None
            }
            Outcome::DeleteDraft(id) => {
                self.delete_draft(id);
                None
            }
            Outcome::Rename(id, name) => {
                self.rename_draft(id, &name);
                None
            }
            Outcome::Trust => {
                self.modal = None;
                self.grant_trust()
            }
            Outcome::Palette(choice) => {
                self.modal = None;
                match choice.kind {
                    PaletteKind::Command => self.slash(&choice.key),
                    PaletteKind::Action => {
                        Action::from_str(&choice.key).and_then(|action| self.perform_action(action))
                    }
                }
            }
            Outcome::ReceiptRemove(target) => {
                match target {
                    ReceiptTarget::Text(text) => {
                        let label = text.lines().next().unwrap_or_default().to_owned();
                        if self.composer.remove(&text) {
                            self.evidence.retain(|evidence| evidence.text != text);
                            self.transcript
                                .push_notice(format!("removed {label} from the draft"));
                        } else {
                            self.transcript.push_notice(
                                "the reference changed or is gone; edit it in the composer",
                            );
                        }
                    }
                    ReceiptTarget::Image(chip) => {
                        if self.composer.remove(&chip) {
                            self.images.retain(|attached| {
                                image_chip(attached.number, &attached.image.name) != chip
                            });
                            self.transcript
                                .push_notice(format!("removed {chip} from the draft"));
                        } else {
                            self.transcript
                                .push_notice("the image chip is no longer in the draft");
                        }
                    }
                }
                self.open_receipt();
                None
            }
        }
    }

    /// Record the grant the question asked for, then recompose the system
    /// prompt so the project's instruction files reach the next turn.
    ///
    /// Project hooks are loaded once at startup, so they wait for the next
    /// launch; the notice says so rather than implying otherwise.
    fn grant_trust(&mut self) -> Option<Command> {
        let grant = self.trust_grant.as_ref()?;
        match grant() {
            Ok(()) => {
                let root = self.status.cwd.clone();
                self.transcript.push_notice(format!(
                    "trusted {root} · project skills and instruction files load from the next turn; project hooks load on the next launch"
                ));
                self.refresh_system
                    .as_ref()
                    .map(|refresh| Command::RefreshSystem(refresh()))
            }
            Err(error) => {
                self.transcript
                    .push_error(format!("could not record trust: {error}"));
                None
            }
        }
    }

    /// Drop the overlay and any answer it was waiting for, and the queue with
    /// it: a stopped turn is not going to be followed by what waited on it.
    fn cancel(&mut self) {
        self.modal = None;
        self.pending = None;
        self.question = None;
        self.local_shell = None;
        self.queued.clear();
        if self.status.turn == TurnState::Waiting {
            self.status.turn = TurnState::Working;
        }
    }

    /// Fold one event from the running turn into the screen.
    pub fn apply(&mut self, event: AgentEvent) {
        // Coarse turn timings only: which class of thing happened first and
        // how long the shell processes said they took. No content is kept.
        match &event {
            AgentEvent::Text(_) => self.timing.provider_first(),
            AgentEvent::ToolStart { .. } => self.timing.provider_first(),
            AgentEvent::Usage(_) => self.timing.provider_first(),
            AgentEvent::ToolEnd {
                execution: Some(outcome),
                ..
            } => self.timing.tool(Duration::from_millis(outcome.duration_ms)),
            _ => {}
        }
        match event {
            AgentEvent::Text(delta) => {
                self.transcript.push_assistant(&delta);
                if self.status.turn == TurnState::Idle {
                    self.status.turn = TurnState::Working;
                }
                self.activity = Some(Activity::labelled("Writing response", Instant::now()));
            }
            AgentEvent::ToolStart { name, arguments } => {
                self.journal_calls += 1;
                let call_id = format!("{}.{}", self.journal_turn, self.journal_calls);
                self.journal_pending.push(call_id.clone());
                let payload = serde_json::json!({
                    "arguments": niki_session::bounded_text(&arguments),
                });
                self.journal_event("tool_start", Some(&call_id), Some(&name), payload);
                self.pending_file = written_path(&name, &arguments);
                if name == "shell" {
                    self.pending_check = Some(checks::shell_command(
                        &arguments,
                        Path::new(&self.status.cwd),
                    ));
                }
                self.activity = Some(Activity::labelled(
                    tool_label(&name, &arguments),
                    Instant::now(),
                ));
                self.transcript.push_tool_call(&name, &arguments);
            }
            AgentEvent::ToolEnd {
                name,
                output,
                is_error,
                execution,
            } => {
                if is_error {
                    self.pending_file = None;
                } else if let Some(path) = self.pending_file.take() {
                    self.turn_files.insert(path);
                }
                // A `!` line runs straight through the host and reports only an
                // end; there is no journaled start to pair it with.
                let call_id = self.journal_pending.pop();
                if let Some(call_id) = &call_id {
                    let execution = execution.as_ref().map(|outcome| {
                        serde_json::json!({
                            "exit_code": outcome.exit_code,
                            "duration_ms": outcome.duration_ms,
                            "stdout_bytes": outcome.stdout_bytes,
                            "stderr_bytes": outcome.stderr_bytes,
                            "stdout_truncated": outcome.stdout_truncated,
                            "stderr_truncated": outcome.stderr_truncated,
                        })
                    });
                    let payload = serde_json::json!({
                        "output": niki_session::bounded_text(&output),
                        "is_error": is_error,
                        "execution": execution,
                    });
                    self.journal_event("tool_end", Some(call_id), Some(&name), payload);
                }
                self.record_check(
                    &name,
                    &output,
                    is_error,
                    execution.as_ref(),
                    call_id.as_deref(),
                );
                self.transcript.push_tool_result(&name, &output, is_error);
                self.activity = Some(Activity::thinking(Instant::now()));
            }
            AgentEvent::Mutation(mutation) => {
                // Every check that finished before this edit is now stale; the
                // pane keeps it and says so rather than deleting the evidence.
                self.edit_serial = self.edit_serial.saturating_add(1);
                // The screen keeps the record even without a session store:
                // the change inspector proves authorship from it, and a test
                // or an unsaved session still needs that proof.
                let record = EditRecord {
                    path: mutation.path.clone(),
                    before_sha: mutation.before_sha.clone(),
                    after_sha: mutation.after_sha.clone(),
                    before_text: mutation.before_text.clone(),
                };
                if std::mem::take(&mut self.undo_fresh) {
                    self.undoable.clear();
                }
                self.undoable.push(record.clone());
                self.turn_edits.push(record);
                let call_id = self.journal_pending.last().cloned();
                let (Some(call_id), Some(store), Some(session)) =
                    (call_id, &self.sessions, &self.session)
                else {
                    return;
                };
                let path = mutation.path.to_string_lossy();
                if let Err(error) = store.record_edit_fingerprints(
                    session,
                    &call_id,
                    &path,
                    mutation.before_sha.as_deref(),
                    mutation.after_sha.as_deref(),
                    mutation.before_text.as_deref(),
                    mutation.restorable,
                ) && !self.journal_warned
                {
                    self.journal_warned = true;
                    self.transcript.push_notice(format!(
                        "warning: the edit journal is not being written: {error}"
                    ));
                }
            }
            AgentEvent::Usage(usage) => add_usage(&mut self.status.tokens, usage),
            AgentEvent::Notice(text) => {
                let notice = niki_exec::redact_secrets(&text);
                if notice.contains("shrinking it and retrying") {
                    self.activity = Some(Activity::labelled("Shrinking context", Instant::now()));
                } else if notice.contains("retrying in") {
                    self.activity = Some(Activity::labelled("Retrying request", Instant::now()));
                }
                self.transcript.push_notice(notice);
            }
            AgentEvent::StepLimit { steps } => self
                .transcript
                .push_notice(format!("stopped after {steps} model turns")),
            AgentEvent::UnknownDelivery {
                steps,
                tool_calls,
                reason,
            } => {
                self.delivery_unknown = Some((steps, tool_calls));
                let payload = serde_json::json!({
                    "steps": steps,
                    "tool_calls": tool_calls,
                    "reason": reason,
                });
                self.journal_event("delivery_unknown", None, None, payload);
                self.transcript
                    .push_notice(niki_agent::unknown_delivery_message(tool_calls, &reason));
            }
            AgentEvent::Cancelled => {
                self.journal_cancelled_calls();
                self.transcript.end_stream();
                self.transcript.push_notice("cancelled");
                self.status.turn = TurnState::Cancelled;
                self.activity = None;
            }
        }
    }

    /// Put a finished shell call in the checks pane.
    ///
    /// Only `shell` calls become checks: a read or an edit has no process
    /// outcome, and a background start is a process, not a result. A call that
    /// failed before the process existed is kept as `error` with the command it
    /// named, so the pane never loses the attempt.
    fn record_check(
        &mut self,
        name: &str,
        output: &str,
        is_error: bool,
        execution: Option<&CommandOutcome>,
        call_id: Option<&str>,
    ) {
        if name != "shell" {
            return;
        }
        let id = self.next_check_id;
        self.next_check_id = self.next_check_id.saturating_add(1);
        let call = call_id.unwrap_or_default().to_owned();
        // A check's proof binds to the tree it ran against: record the digest
        // now, and every later read compares against it. Outside a repository
        // the digest is `None` and the check reads unverified. The probe is
        // also the cache seed, so the pane's first draw costs no new `git` run.
        let digest = tree_stamp(&self.status.cwd);
        self.tree_now = Some(TreeProbe {
            digest: digest.clone(),
            taken: Instant::now(),
        });
        let digest = digest.as_deref();
        if let Some(outcome) = execution {
            self.checks.push(CheckRecord::from_outcome(
                id,
                call,
                outcome,
                output,
                self.edit_serial,
                digest.map(str::to_owned),
            ));
            self.pending_check = None;
            self.tree_verdict = self.tree_verdict_now();
            return;
        }
        let pending = self.pending_check.take();
        if is_error {
            let (command, cwd) =
                pending.unwrap_or_else(|| ("(shell)".to_owned(), PathBuf::from(&self.status.cwd)));
            self.checks.push(CheckRecord::from_error(
                id,
                call,
                command,
                cwd,
                output,
                self.edit_serial,
                digest.map(str::to_owned),
            ));
            self.tree_verdict = self.tree_verdict_now();
        }
    }

    /// Record that the policy needs an answer before a command runs, and ask.
    pub fn request_approval(&mut self, request: ApprovalRequest) {
        let mut boundary = self.approval_boundary(false);
        if request.mode == Mode::Auto
            && classify_local_check(&request.command).is_some()
            && !self.workspace_is_trusted()
        {
            boundary.push_str(" · workspace not trusted, so Auto asks before running project code");
        }
        self.modal = Some(Modal::Approval(
            ApprovalModal::new(request.clone()).with_boundary(boundary),
        ));
        self.pending = Some(request);
        self.status.turn = TurnState::Waiting;
    }

    /// What to say about the boundary under an approval prompt.
    ///
    /// A `!` line runs locally through the host shell whatever the configured
    /// profile is, so the prompt says so rather than implying the sandbox.
    fn approval_boundary(&self, local: bool) -> String {
        if local {
            return "runs on the host as you; `!` does not use the sandbox".to_owned();
        }
        match self.status.execution {
            niki_exec::Profile::Host => {
                "runs on the host; the workspace policy is not a kernel boundary".to_owned()
            }
            niki_exec::Profile::Restricted => {
                "runs in the restricted sandbox: workspace writable, no network".to_owned()
            }
        }
    }

    /// Show a structured question from `request_user_input` and wait for one
    /// answer.
    pub fn request_question(&mut self, request: AskRequest) {
        self.modal = Some(Modal::Question(QuestionModal::new(request.clone())));
        self.question = Some(request);
        self.status.turn = TurnState::Waiting;
    }

    /// Fold the end of a turn into the screen, then start the first queued
    /// prompt.
    ///
    /// Returns the prompt the host must hand to the worker, when one was
    /// queued and the turn ended normally. A cancelled turn discards its queue
    /// before it gets here, and a failed one leaves the queue on screen for the
    /// person to decide about.
    pub fn finish(&mut self, result: Result<RunOutcome, String>) -> Option<Command> {
        let result = result.map_err(|message| niki_exec::redact_secrets(&message));
        self.pending = None;
        self.question = None;
        self.transcript.end_stream();
        let elapsed = self.turn_clock.take().map(|at| at.elapsed());
        self.activity = None;
        let ran = self.turn_start.is_some();
        let cancelled = matches!(&result, Ok(outcome) if is_cancelled(&outcome.stop));
        let closing = match &result {
            Ok(outcome) if is_cancelled(&outcome.stop) => {
                self.status.turn = TurnState::Cancelled;
                self.closing_line(TurnResult::Stopped, elapsed, Some(outcome), None)
            }
            Ok(outcome) if outcome.stop.kind().is_incomplete() => {
                self.status.turn = TurnState::Incomplete;
                self.closing_line(TurnResult::Incomplete, elapsed, Some(outcome), None)
            }
            Ok(outcome) => {
                self.status.turn = TurnState::Idle;
                self.closing_line(TurnResult::Done, elapsed, Some(outcome), None)
            }
            Err(message) => {
                self.transcript
                    .push_error(format!("the turn failed: {message}"));
                self.status.turn = TurnState::Failed;
                self.closing_line(TurnResult::Failed, elapsed, None, Some(message))
            }
        };
        if ran {
            if result.is_err() {
                self.transcript.push_failed_summary(closing);
            } else {
                self.transcript.push_summary(closing);
            }
            self.finish_journal(&result);
        }
        self.persist_turn();
        let goal_turn = std::mem::take(&mut self.goal_turn);
        // Every outcome settles the goal exactly once: interruption, a limit
        // or a provider failure must reach the coordinator instead of leaving
        // the stored row running. A queued stop wins over autonomous work.
        let evidence = if goal_turn && self.goal.active() {
            let (state, notice) = self.goal_evidence(&result);
            if let Some(line) = notice {
                self.transcript.push_notice(line);
            }
            state
        } else {
            niki_goal::EvidenceState::Reported
        };
        let mut goal_command = if goal_turn && self.goal.active() {
            self.goal
                .on_turn_finished_with_evidence(self.sessions.as_ref(), &result, evidence)
        } else {
            None
        };
        if goal_turn
            && self.goal.persistence_fault()
            && let Some(error) = self.goal.last_error()
        {
            self.transcript.push_notice(format!(
                "goal persistence fault: {error}; further goal dispatch is blocked until a new goal is set"
            ));
        }
        if cancelled {
            self.queued.clear();
            if !goal_turn && self.goal.active() {
                self.goal.stop(self.sessions.as_ref());
            }
            goal_command = None;
        }
        if cancelled {
            return None;
        }
        if self.status.turn == TurnState::Idle
            && let Some(prompt) = self.queued.pop_front()
        {
            return Some(self.begin_turn(prompt, Vec::new()));
        }
        if let Some(Command::Submit(prompt)) = goal_command.take() {
            return self.begin_goal_turn(prompt);
        }
        // An unrelated follow-up turn must not satisfy or close the goal;
        // once it ends, the goal's own continuation resumes from its state.
        if !goal_turn
            && self.status.turn == TurnState::Idle
            && self.queued.is_empty()
            && self.goal.active()
            && let Some(Command::Submit(prompt)) = self.goal.resume_command()
        {
            return self.begin_goal_turn(prompt);
        }
        None
    }

    /// Begin a turn the goal coordinator drives, after reserving its tokens.
    ///
    /// A reservation that cannot be written stops the turn before a paid
    /// request can leave and leaves the coordinator faulted.
    fn begin_goal_turn(&mut self, text: String) -> Option<Command> {
        let reservation = self
            .config
            .as_ref()
            .map_or(100_000, |config| u64::from(config.duo.max_total_tokens));
        if let Err(error) = self
            .goal
            .reserve_dispatch(self.sessions.as_ref(), reservation)
        {
            self.transcript.push_notice(format!(
                "goal turn not dispatched: the token reservation was not saved ({error}); no paid request was sent"
            ));
            return None;
        }
        let command = self.begin_turn(text, Vec::new());
        self.goal_turn = true;
        Some(command)
    }

    /// Classify the independent evidence recorded during the goal turn.
    ///
    /// A failed shell check, or a passing check made stale by a later edit in
    /// the same turn, overrides a self-reported `unmet: none`. No check in
    /// the turn leaves the report a claim and says so in the recap.
    fn goal_evidence(
        &self,
        result: &Result<RunOutcome, String>,
    ) -> (niki_goal::EvidenceState, Option<String>) {
        let finished = matches!(
            result,
            Ok(outcome)
                if !is_cancelled(&outcome.stop) && !outcome.stop.kind().is_incomplete()
        );
        if !finished {
            return (niki_goal::EvidenceState::Reported, None);
        }
        let start = self.turn_check_start.min(self.checks.len());
        let Some(last) = self.checks.get(start..).and_then(|turn| turn.last()) else {
            return (
                niki_goal::EvidenceState::Reported,
                Some("goal evidence: model report only (no fresh check in this turn)".to_owned()),
            );
        };
        let tree = tree_stamp(&self.status.cwd);
        let moved = matches!(last.tree_state(tree.as_deref()), checks::TreeState::Moved);
        if !matches!(last.exit, checks::CheckExit::Exited(0)) {
            return (
                niki_goal::EvidenceState::Failed,
                Some(format!(
                    "goal check failed ({}): `{}`; the report is not accepted until a fresh check passes",
                    last.exit.word(),
                    last.command
                )),
            );
        }
        if last.stale_at(self.edit_serial) || moved {
            return (
                niki_goal::EvidenceState::Failed,
                Some(format!(
                    "goal evidence is stale: `{}` ran before the latest edit; check the latest files again",
                    last.command
                )),
            );
        }
        (
            niki_goal::EvidenceState::Verified,
            Some(format!(
                "goal evidence checked: `{}` exited 0",
                last.command
            )),
        )
    }

    /// The words that close a turn, from what the run reported.
    fn closing_line(
        &self,
        result: TurnResult,
        elapsed: Option<Duration>,
        outcome: Option<&RunOutcome>,
        failure: Option<&String>,
    ) -> String {
        TurnSummary {
            result,
            elapsed,
            output_tokens: outcome.map_or(0, |outcome| outcome.usage.output_tokens),
            files: self.turn_files.len(),
            tool_calls: outcome.map_or(0, |outcome| outcome.tool_calls),
            failure: failure.cloned(),
        }
        .line(self.separator())
    }

    /// Enter and its modifiers: send, queue, add a line, or steer.
    ///
    /// A turn in flight changes what the keys mean: Enter queues the draft for
    /// when the turn ends, and Alt+Enter or Ctrl+Enter hands it to the turn that
    /// is running. With nothing running they keep their composer meanings.
    fn enter(&mut self, modifiers: KeyModifiers) -> Option<Command> {
        if modifiers.is_empty()
            && self.composer.is_empty()
            && self.completion.is_none()
            && self.workspace.open
            && self.workspace.focus == Pane::Rail
        {
            return self.activate_rail();
        }
        if modifiers.is_empty()
            && self.composer.is_empty()
            && self.completion.is_none()
            && self.workspace.open
            && self.workspace.inspector_open
            && self.workspace.focus == Pane::Inspector
        {
            self.open_context_actions();
            return None;
        }
        if modifiers.is_empty()
            && self.composer.is_empty()
            && self.completion.is_none()
            && self.workspace.open
            && self.workspace.focus == Pane::Dock
        {
            match self.workspace.dock_tab {
                DockTab::Checks => self.attach_check(),
                DockTab::Processes => self.stop_selected_process(),
                DockTab::Timeline => {}
            }
            return None;
        }
        if modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) {
            if self.status.turn.is_busy() {
                return self.steer();
            }
            self.composer.newline();
            self.history.reset();
            return None;
        }
        if modifiers.contains(KeyModifiers::SHIFT) {
            self.composer.newline();
            self.history.reset();
            return None;
        }
        self.submit()
    }

    /// Esc, Esc: the first keeps its meaning, the second restores the prompt
    /// the composer sent last.
    fn escape(&mut self) -> Option<Command> {
        if self.completion.is_some() || self.arguments.is_some() {
            self.completion_closed = Some(self.composer.text().to_owned());
            self.completion = None;
            self.arguments = None;
            return None;
        }
        if !self.composer.is_empty() {
            self.composer.clear();
            self.pastes.clear();
            self.images.clear();
            self.history.reset();
            self.last_escape = None;
            return None;
        }
        let now = Instant::now();
        if self.status.turn == TurnState::Working {
            self.queued.clear();
            self.last_escape = Some(now);
            return Some(Command::Cancel);
        }
        if self
            .last_escape
            .is_some_and(|first| now.duration_since(first) < BACKTRACK_WINDOW)
        {
            self.last_escape = None;
            return self.backtrack();
        }
        self.last_escape = Some(now);
        None
    }

    /// Put the newest prompt back in the composer and drop what answered it.
    ///
    /// The view and the agent's history lose the prompt; the session store is
    /// left alone, because a turn that was already saved is still a turn that
    /// happened.
    fn backtrack(&mut self) -> Option<Command> {
        let Some(index) = self.transcript.last_user() else {
            self.transcript
                .push_notice("there is no earlier prompt to restore");
            return None;
        };
        let prompt = self.transcript.rows()[index].text.clone();
        self.transcript.truncate(index);
        self.turn_start = None;
        self.set_draft(&prompt);
        self.history.reset();
        self.scroll.reset();
        Some(Command::Rewind)
    }

    /// The line Enter runs when a list is open under the composer.
    ///
    /// What was typed wins unless the person moved the highlight:
    ///
    /// - a highlight moved with Up or Down runs the highlighted row, command or
    ///   argument;
    /// - a typed command name or alias (`/q`, `/model`) runs as typed, whatever
    ///   the list ranks first;
    /// - a fragment that names no command (`/con`) runs the top row when that
    ///   row matched by name or alias, because sending the fragment could only
    ///   fail; a row found through its description is not adopted;
    /// - a draft with an argument is sent as typed.
    fn adopt_completion(&mut self, text: &str) -> String {
        if let Some(arguments) = self.arguments.as_ref() {
            if !arguments.moved() {
                return text.to_owned();
            }
            let completed = arguments.completed();
            self.set_draft(&completed);
            self.arguments = None;
            return completed;
        }
        if text.chars().any(char::is_whitespace) {
            return text.to_owned();
        }
        let Some(completion) = self.completion.as_ref() else {
            return text.to_owned();
        };
        let selected = completion.selected().name;
        if !completion.moved() {
            if niki_commands::canonical(text).is_some() || completion.selected_by_description() {
                return text.to_owned();
            }
        } else if selected == text {
            return text.to_owned();
        }
        self.set_draft(selected);
        self.completion = None;
        selected.to_owned()
    }

    fn submit(&mut self) -> Option<Command> {
        self.expand_pastes();
        if self.clean_draft() {
            return None;
        }
        let text = self.composer.text().trim().to_owned();
        if text.is_empty() {
            return None;
        }
        if let Some(command) = text.strip_prefix('!') {
            return self.passthrough(command.trim().to_owned());
        }
        if text.starts_with('/') {
            self.history.reset();
            let text = self.adopt_completion(&text);
            return self.slash(&text);
        }
        // A leading `@planner` addresses the read-only lane as typed peer
        // data; it never steers the coder's running turn. `@coder` drops
        // the token and continues below, so an explicit address and a bare
        // line reach the writer the same way.
        let (target, text) = {
            let (target, rest) = crate::duo::ComposeTarget::parse_prefix(&text);
            (target.unwrap_or(self.duo_terminal.target), rest.to_owned())
        };
        if text.is_empty() {
            return None;
        }
        if target == crate::duo::ComposeTarget::Planner {
            if self.planner.is_live() {
                let text = text.trim().to_owned();
                if text.is_empty() {
                    return None;
                }
                if self.planner_manual_sleep() {
                    self.transcript
                        .push_notice("planner is asleep; /duo wake before sending it a message");
                    return None;
                }
                self.composer.clear();
                self.evidence.clear();
                self.history.reset();
                self.transcript.push_user(text.clone());
                self.scroll.reset();
                return Some(Command::PlannerSubmit(text));
            }
            self.transcript.push_notice(
                "the planner lane is not running yet; the draft is kept so you can \
                 send it another way",
            );
            return None;
        }
        if self.status.turn.is_busy() {
            if self.has_attached(&text) {
                self.transcript.push_notice(
                    "an attached image waits for the running turn; press enter again when it ends",
                );
                return None;
            }
            return self.queue(text);
        }
        self.history.record(&text);
        let images = self.take_images(&text);
        self.evidence.clear();
        Some(self.begin_turn(text, images))
    }

    /// Whether any attached image still has its chip in the draft.
    fn has_attached(&self, text: &str) -> bool {
        self.images
            .iter()
            .any(|entry| text.contains(&image_chip(entry.number, &entry.image.name)))
    }

    /// Put collapsed pastes back into the draft, in the order their chips sit.
    fn expand_pastes(&mut self) {
        if self.pastes.is_empty() {
            return;
        }
        let mut text = self.composer.text().to_owned();
        for (index, pasted) in self.pastes.iter().enumerate() {
            let chip = paste_chip(index + 1, pasted);
            if text.contains(&chip) {
                text = text.replacen(&chip, pasted, 1);
            }
        }
        self.pastes.clear();
        self.set_draft(&text);
    }

    /// Strip invisible characters from the draft before it can be sent.
    ///
    /// A tag character or a bidi override is invisible, survives a paste and
    /// carries an instruction nobody read. The cleaned text goes back into the
    /// composer with a notice, and the send waits for the next Enter: what the
    /// model receives is what the person can see. Returns whether the draft was
    /// rewritten, in which case nothing is sent this time.
    fn clean_draft(&mut self) -> bool {
        let (cleaned, removed) = niki_render::strip_invisible(self.composer.text());
        if removed == 0 {
            return false;
        }
        self.composer.clear();
        self.composer.insert_str(&cleaned);
        self.transcript.push_notice(format!(
            "removed {}; press enter again to send",
            plural(removed, "invisible character")
        ));
        true
    }

    /// Hold a prompt until the turn in flight ends.
    fn queue(&mut self, text: String) -> Option<Command> {
        self.composer.clear();
        self.evidence.clear();
        self.history.record(&text);
        self.queued.push_back(text);
        self.scroll.reset();
        None
    }

    /// Hand the draft to the running turn, without starting another one.
    ///
    /// A leading `@planner` goes to the live read-only Planner when it is
    /// awake; if that lane is unavailable the draft stays in the composer and
    /// nothing reaches the coder. `@coder` is stripped so the marker never
    /// reaches the model as text.
    fn steer(&mut self) -> Option<Command> {
        self.expand_pastes();
        if self.clean_draft() {
            return None;
        }
        let raw = self.composer.text().trim().to_owned();
        if raw.is_empty() {
            return None;
        }
        self.steer_text(&raw, true)
    }

    /// Route explicit steer text into the running turn. `/steer <text>` is the
    /// keyboard fallback for terminals that consume the steer chords.
    fn steer_text(&mut self, raw: &str, from_draft: bool) -> Option<Command> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let (prefix, rest) = crate::duo::ComposeTarget::parse_prefix(raw);
        let target = prefix.unwrap_or(self.duo_terminal.target);
        if target == crate::duo::ComposeTarget::Planner {
            let text = rest.trim().to_owned();
            if self.planner.is_live() && !self.planner_manual_sleep() && !text.is_empty() {
                self.composer.clear();
                self.evidence.clear();
                self.history.reset();
                return Some(Command::PlannerSteer(text));
            }
            if self.planner.is_live() && self.planner_manual_sleep() {
                self.transcript
                    .push_notice("planner is asleep; /duo wake before steering it");
                return None;
            }
            if from_draft {
                self.transcript.push_notice(
                    "the planner lane is not running yet; the draft is kept and nothing \
                     was sent to the coder",
                );
            } else {
                self.transcript.push_notice(
                    "the planner lane is not running yet; nothing was sent to the coder",
                );
            }
            return None;
        }
        let text = rest.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        self.composer.clear();
        self.evidence.clear();
        self.history.reset();
        self.transcript.push_user(text.clone());
        self.scroll.reset();
        Some(Command::Steer(text))
    }

    /// Run a `!` line locally under the same policy a shell call obeys.
    fn passthrough(&mut self, command: String) -> Option<Command> {
        if self.status.turn.is_busy() {
            self.transcript
                .push_notice("! waits until the turn finishes; press ctrl+c to stop it");
            return None;
        }
        self.composer.clear();
        self.history.reset();
        if command.is_empty() {
            return None;
        }
        // `!` runs on the host whatever the profile is, so only trust opens
        // the guarded local-check gate; the restricted sandbox does not cover
        // a line the person typed.
        let local_checks = LocalCheckGate::resolve(self.workspace_is_trusted(), false);
        let local_check_asks = self.status.mode == Mode::Auto
            && local_checks == LocalCheckGate::Ask
            && classify_local_check(&command).is_some();
        match decide(self.status.mode, &self.allow, &command, local_checks) {
            Decision::Allow => Some(self.start_shell(command)),
            Decision::Ask if self.session_allow.permits(&command) => {
                Some(self.start_shell(command))
            }
            Decision::Ask if self.approver => {
                self.local_shell = Some(command.clone());
                let mut boundary = self.approval_boundary(true);
                if local_check_asks {
                    boundary.push_str(
                        " · workspace not trusted, so Auto asks before running project code",
                    );
                }
                self.modal = Some(Modal::Approval(
                    ApprovalModal::new(ApprovalRequest::command(command, self.status.mode))
                        .with_boundary(boundary),
                ));
                None
            }
            Decision::Ask => {
                let message = if local_check_asks {
                    format!(
                        "refused: `{command}` builds or tests this workspace's own code, \
                         which is not trusted for unattended checks, and this run has nobody \
                         to ask (mode: auto). Trust the workspace with `niki trust`, add the \
                         command to the allow-list, or run it yourself."
                    )
                } else {
                    format!(
                        "refused: `{command}` needs approval and this run has nobody to ask \
                         (mode: {}). Set the mode to yolo, add the command to the allow-list, \
                         or run it yourself.",
                        self.status.mode.label()
                    )
                };
                self.refuse_shell(&command, &message);
                None
            }
            Decision::Deny => {
                self.refuse_shell(&command, &format!("refused by policy: `{command}`"));
                None
            }
        }
    }

    /// Record a shell line a person asked for, in the shape the model's calls
    /// leave, and ask the host to run it.
    fn start_shell(&mut self, command: String) -> Command {
        let arguments = shell_arguments(&command);
        self.transcript.push_tool_call("shell", &arguments);
        self.scroll.reset();
        Command::Shell(command)
    }

    /// Record a `!` line that never ran, the way a refused tool call reads.
    fn refuse_shell(&mut self, command: &str, message: &str) {
        let arguments = shell_arguments(command);
        self.transcript.push_tool_call("shell", &arguments);
        self.transcript.push_tool_result("shell", message, true);
        self.scroll.reset();
    }

    /// Answer a `!` command's own approval question.
    fn local_answer(&mut self, command: String, answer: Approval) -> Option<Command> {
        match answer {
            Approval::Once => Some(self.start_shell(command)),
            Approval::Always => {
                self.session_allow.add(&command);
                Some(self.start_shell(command))
            }
            Approval::Deny => {
                self.refuse_shell(&command, &format!("refused: `{command}` was not approved"));
                None
            }
        }
    }

    /// Record a prompt as the turn in flight and hand it to the host.
    fn begin_turn(&mut self, text: String, images: Vec<Image>) -> Command {
        self.composer.clear();
        self.images.clear();
        self.last_escape = None;
        self.turn_start = Some(self.transcript.rows().len());
        self.timing = TurnTiming::start();
        self.turn_files.clear();
        self.pending_file = None;
        self.turn_edits.clear();
        self.turn_check_start = self.checks.len();
        self.undo_fresh = true;
        self.changes = None;
        self.workspace.expanded = None;
        self.begin_journal(&text, images.len());
        self.transcript.push_user(text.clone());
        self.scroll.reset();
        self.status.turn = TurnState::Working;
        self.spinner = 0;
        self.turn_images = images.clone();
        // The note reaches the model only; the row and the journal keep what
        // the person typed.
        let text = match self.model_note.take() {
            Some(note) => format!("{note}\n\n{text}"),
            None => text,
        };
        if images.is_empty() {
            Command::Submit(text)
        } else {
            Command::SubmitImages { text, images }
        }
    }

    /// Take the next journal turn number and record the prompt durably.
    ///
    /// The journal is the canonical record of the turn; the transcript rows
    /// are the screen's copy, and a clipped row must not be what a restart
    /// reads back.
    fn begin_journal(&mut self, prompt: &str, images: usize) {
        self.journal_turn = match (&self.sessions, &self.session) {
            (Some(store), Some(session)) => store.next_turn(session).unwrap_or(1),
            _ => 1,
        };
        self.journal_calls = 0;
        self.journal_pending.clear();
        self.journal_warned = false;
        self.delivery_unknown = None;
        let payload = serde_json::json!({
            "prompt": niki_session::bounded_text(prompt),
            "images": images,
        });
        self.journal_event("turn_start", None, None, payload);
    }

    /// Append one canonical journal event, reporting a failed write once.
    fn journal_event(
        &mut self,
        kind: &str,
        call_id: Option<&str>,
        name: Option<&str>,
        payload: serde_json::Value,
    ) {
        let (Some(store), Some(session)) = (&self.sessions, &self.session) else {
            return;
        };
        let text = payload.to_string();
        if let Err(error) =
            store.append_event(session, self.journal_turn, kind, call_id, name, &text)
            && !self.journal_warned
        {
            self.journal_warned = true;
            self.transcript.push_notice(format!(
                "warning: the turn journal is not being written: {error}"
            ));
        }
    }

    /// Close the journal for a turn that has stopped.
    fn finish_journal(&mut self, result: &Result<RunOutcome, String>) {
        self.journal_cancelled_calls();
        let reason = match result {
            Ok(outcome) if is_cancelled(&outcome.stop) => "cancelled",
            Ok(outcome) => outcome.stop.kind().label(),
            Err(_) => "error",
        };
        let unknown = result.is_err().then_some(self.delivery_unknown).flatten();
        let steps = result
            .as_ref()
            .ok()
            .map_or(unknown.map_or(0, |(steps, _)| steps), |outcome| {
                outcome.steps
            });
        let tool_calls = result
            .as_ref()
            .ok()
            .map_or(unknown.map_or(0, |(_, calls)| calls), |outcome| {
                outcome.tool_calls
            });
        if let Some((_, calls)) = unknown {
            let payload = serde_json::json!({
                "reason": "unknown_delivery",
                "steps": steps,
                "tool_calls": calls,
                "delivery": "unknown",
            });
            self.journal_event("turn_end", None, None, payload);
            return;
        }
        let payload = serde_json::json!({
            "reason": reason,
            "steps": steps,
            "tool_calls": tool_calls,
        });
        self.journal_event("turn_end", None, None, payload);
    }

    /// Say when the newest journaled turn stopped mid-call.
    ///
    /// The store cannot know whether the process that started the call actually
    /// ran it, so a resumed turn reports the unknown instead of replaying it.
    fn warn_unfinished(&mut self) {
        let names = {
            let (Some(store), Some(session)) = (&self.sessions, &self.session) else {
                return;
            };
            match store.unfinished_calls(session) {
                Ok(calls) if !calls.is_empty() => {
                    let mut names: Vec<String> =
                        calls.iter().filter_map(|call| call.name.clone()).collect();
                    if names.is_empty() {
                        names.push("a tool call".to_owned());
                    }
                    Some(names.join(", "))
                }
                _ => None,
            }
        };
        let unknown = if names.is_none() {
            match (&self.sessions, &self.session) {
                (Some(store), Some(session)) => {
                    store.unknown_delivery_tool_calls(session).ok().flatten()
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(names) = names {
            self.transcript.push_notice(format!(
                "the previous turn stopped during {names}; its outcome is unknown, so nothing was replayed"
            ));
        } else if let Some(calls) = unknown {
            self.transcript.push_notice(format!(
                "unknown delivery: the previous turn ran {calls} tool call(s) before the provider failed; \
                 their effects were kept and nothing was replayed"
            ));
        }
    }

    /// Record that a tool start has no observed ending.
    fn journal_cancelled_calls(&mut self) {
        for call_id in std::mem::take(&mut self.journal_pending) {
            let payload = serde_json::json!({ "cancelled": true });
            self.journal_event("tool_end", Some(&call_id), None, payload);
        }
    }

    /// The rest of an earlier prompt, when the draft is the start of one.
    ///
    /// `None` while the command list is open, when the cursor is not at the end
    /// of the draft, or when history has nothing that extends it.
    #[must_use]
    pub fn inline_suggestion(&self) -> Option<String> {
        if self.completion.is_some() {
            return None;
        }
        let text = self.composer.text();
        let (row, column) = self.composer.row_col();
        if row != 0 || column != text.chars().count() {
            return None;
        }
        self.history.suffix_for(text)
    }

    /// Tab: finish the command list, else take the history suggestion.
    fn tab(&mut self) -> Option<Command> {
        if self.completion.is_some() {
            return self.complete();
        }
        if let Some(arguments) = self.arguments.as_ref() {
            let completed = arguments.completed();
            self.composer.clear();
            self.composer.insert_str(&completed);
            self.history.reset();
            self.refresh_completion();
            return None;
        }
        if let Some(suffix) = self.inline_suggestion() {
            self.composer.insert_str(&suffix);
            self.history.reset();
        }
        None
    }

    /// Tab: put the highlighted command in the draft, ready for its argument.
    fn complete(&mut self) -> Option<Command> {
        let completion = self.completion.as_ref()?;
        let completed = completion.completed();
        self.composer.clear();
        self.composer.insert_str(&completed);
        self.history.reset();
        None
    }

    /// Up: the list takes it first, then the history, then the composer cursor.
    fn up(&mut self) {
        if let Some(completion) = self.completion.as_mut() {
            completion.up();
            return;
        }
        if let Some(arguments) = self.arguments.as_mut() {
            arguments.up();
            return;
        }
        // A draft over the composer is never replaced: what is waiting behind
        // the turn is only taken back into an empty one.
        if self.composer.is_empty()
            && let Some(prompt) = self.queued.pop_back()
        {
            self.set_draft(&prompt);
            self.history.reset();
            return;
        }
        let browsing = self.history.is_browsing();
        let single_line = self.composer.line_count() == 1;
        if self.composer.is_empty() || (browsing && single_line) {
            let current = self.composer.text().to_owned();
            if let Some(prompt) = self.history.older(&current) {
                self.set_draft(&prompt);
            }
            return;
        }
        self.composer.up();
        self.history.reset();
    }

    /// Down: the list takes it first, then the history, then the cursor.
    fn down(&mut self) {
        if let Some(completion) = self.completion.as_mut() {
            completion.down();
            return;
        }
        if let Some(arguments) = self.arguments.as_mut() {
            arguments.down();
            return;
        }
        let single_line = self.composer.line_count() == 1;
        if self.history.is_browsing() && single_line {
            if let Some(prompt) = self.history.newer() {
                self.set_draft(&prompt);
            }
            return;
        }
        self.composer.down();
        self.history.reset();
    }

    fn set_draft(&mut self, text: &str) {
        self.composer.clear();
        if !text.is_empty() {
            self.composer.insert_str(text);
        }
    }

    /// The key an unsent draft is filed under: the session it was typed in, or
    /// the empty string while this session has no id yet.
    fn draft_key(&self) -> String {
        self.session
            .as_ref()
            .map(|id| id.as_str().to_owned())
            .unwrap_or_default()
    }

    /// File the composer's text under the session being left.
    ///
    /// A blank draft is removed rather than stored, so the map holds only what
    /// a person would be sorry to lose. Past the cap the oldest key goes; the
    /// draft being filed is never the one dropped.
    fn stash_draft(&mut self) {
        let key = self.draft_key();
        let text = self.composer.text().to_owned();
        if text.trim().is_empty() {
            self.drafts.remove(&key);
            return;
        }
        if self.drafts.len() >= DRAFT_SESSIONS
            && !self.drafts.contains_key(&key)
            && let Some(oldest) = self.drafts.keys().next().cloned()
        {
            self.drafts.remove(&oldest);
        }
        self.drafts.insert(key, text);
    }

    /// Put the draft filed for the session being opened back in the composer.
    ///
    /// A session with nothing filed starts empty rather than inheriting what
    /// was typed somewhere else. Chips from the old draft go with it.
    fn restore_draft(&mut self) {
        let key = self.draft_key();
        let text = self.drafts.get(&key).cloned().unwrap_or_default();
        self.pastes.clear();
        self.images.clear();
        self.set_draft(&text);
        self.history.reset();
    }

    /// Take back what the editor left: the new draft, or the reason the old
    /// one stays.
    ///
    /// The text replaces the draft rather than joining it, and [`Self::set_draft`]
    /// leaves the cursor after the last character, so the person can keep
    /// typing or send it straight away.
    pub fn finish_edit(&mut self, result: Result<String, String>) {
        match result {
            Ok(text) => {
                self.set_draft(&text);
                self.last_escape = None;
                self.history.reset();
                self.refresh_completion();
            }
            Err(message) => self.transcript.push_notice(message),
        }
    }

    /// Recompute the command list from the draft, keeping a highlight the
    /// person moved on the command it is on while that one is still listed.
    ///
    /// A highlight on the first row is the list's default rather than a
    /// choice, so when the first row changes the narrowed list starts on its
    /// own first row instead of pinning a command that is merely still
    /// matched.
    fn refresh_completion(&mut self) {
        let draft = self.composer.text();
        if self.completion_closed.as_deref() == Some(draft) {
            self.completion = None;
            self.arguments = None;
            return;
        }
        self.completion_closed = None;
        if self.completion_draft.as_deref() == Some(draft)
            && (self.completion.is_some() || self.arguments.is_some())
        {
            return;
        }
        self.completion_draft = Some(draft.to_owned());
        // Typing keeps the highlight where it was but clears `moved`: after a
        // keystroke the draft is what the person means again.
        let selected = self
            .completion
            .as_ref()
            .filter(|completion| completion.selected_index() > 0)
            .map(|completion| completion.selected().name);
        self.completion = Completion::of(draft, &self.usage);
        if let (Some(completion), Some(name)) = (self.completion.as_mut(), selected) {
            completion.reselect(name);
        }

        let draft = draft.to_owned();
        let previous = self
            .arguments
            .as_ref()
            .filter(|arguments| arguments.selected_index() > 0)
            .map(|arguments| arguments.selected().value.clone());
        self.arguments = if self.completion.is_none() {
            ArgumentCompletion::of(&draft, &self.argument_sources(&draft))
        } else {
            None
        };
        if let (Some(arguments), Some(value)) = (self.arguments.as_mut(), previous) {
            arguments.reselect(&value);
        }
    }

    /// The values the argument list may offer for `draft`. Only the source the
    /// typed command needs is gathered.
    fn argument_sources(&self, draft: &str) -> ArgumentSources {
        let mut sources = ArgumentSources::default();
        let command = draft.split_whitespace().next().unwrap_or_default();
        match command {
            "/model" => {
                sources.models = self
                    .models
                    .choices()
                    .iter()
                    .map(|choice| Choice {
                        value: choice.spec.clone(),
                        note: choice.provider.clone(),
                    })
                    .collect();
            }
            "/theme" => {
                sources.themes = PALETTES
                    .iter()
                    .map(|palette| Choice {
                        value: palette.name.to_owned(),
                        note: palette.title.to_owned(),
                    })
                    .collect();
            }
            "/stop" => {
                sources.processes = self
                    .process_list()
                    .into_iter()
                    .filter(|process| process.state == niki_tools::ProcessState::Running)
                    .map(|process| Choice {
                        value: process.id.to_string(),
                        note: process.command,
                    })
                    .collect();
            }
            _ => {}
        }
        sources
    }

    /// Copy the newest answer to the terminal clipboard, or say why not.
    fn copy(&mut self) -> Option<Command> {
        let answer = self
            .transcript
            .rows()
            .iter()
            .rev()
            .find(|row| row.kind == RowKind::Assistant)
            .map(|row| row.text.clone());
        let Some(answer) = answer else {
            self.transcript.push_notice("no answer to copy yet");
            return None;
        };
        let characters = answer.chars().count();
        if !self.clipboard {
            self.transcript.push_notice(format!(
                "copy: {characters} characters (clipboard disabled)"
            ));
            return None;
        }
        self.transcript
            .push_notice(format!("copy: {characters} characters"));
        Some(Command::Copy(answer))
    }
}

/// How one transcript row is written to the store, if it is written at all.
///
/// Roles are `user`, `assistant`, `tool_call`, `tool_result`, `tool_error` and
/// `error`; a tool row's first line is its name and the rest is its arguments or
/// output, so a resumed transcript shows the same rows. Notices, diffs and the
/// closing line of a turn are view furniture and stay out of the store: a
/// resumed session must not show a second summary for a turn already read.
fn persisted(row: &Row) -> Option<(&'static str, String)> {
    let record = match row.kind {
        RowKind::User => ("user", row.text.clone()),
        RowKind::Assistant => ("assistant", row.text.clone()),
        RowKind::ToolCall => ("tool_call", titled(row)),
        RowKind::ToolResult => ("tool_result", titled(row)),
        RowKind::Error if row.title.is_some() => ("tool_error", titled(row)),
        RowKind::Error => ("error", row.text.clone()),
        RowKind::Notice | RowKind::Diff | RowKind::Summary | RowKind::SummaryFailed => return None,
    };
    Some(record)
}

fn titled(row: &Row) -> String {
    match &row.title {
        Some(title) => format!("{title}\n{}", row.text),
        None => row.text.clone(),
    }
}

fn split_record(content: &str) -> (&str, &str) {
    content.split_once('\n').unwrap_or((content, ""))
}

/// One session browser row from a store summary.
fn thread_entry(summary: &Summary) -> ThreadEntry {
    ThreadEntry::new(
        summary.id.as_str(),
        summary.title.as_deref().or(summary.first_prompt.as_deref()),
        summary.messages,
        summary.cwd.as_str(),
    )
}

/// The argument string a shell call shows in its transcript row.
fn shell_arguments(command: &str) -> String {
    serde_json::json!({ "command": command }).to_string()
}

/// The chip that stands in for a long paste in the composer.
fn paste_chip(number: usize, text: &str) -> String {
    let lines = text.lines().count().max(1);
    format!("[pasted #{number}, {}]", plural(lines, "line"))
}

/// The chip that stands in for an attached image in the composer.
fn image_chip(number: usize, name: &str) -> String {
    format!("[image #{number}: {name}]")
}

/// Every line of a paste as an image, when every line names one.
///
/// A single path with spaces, a quoted path, a `file://` URL and a stack of
/// dropped files all pass; anything that is not an image file fails whole, so a
/// paste of ordinary text is never half-attached.
fn image_paths(text: &str) -> Option<Vec<Image>> {
    let mut images = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        images.push(attach::from_path(Path::new(line)).ok()?);
    }
    (!images.is_empty()).then_some(images)
}

/// A byte count in the unit a person reads it in.
fn human_bytes(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let amount = bytes as f64;
    if amount >= MB {
        format!("{:.1} MB", amount / MB)
    } else if amount >= KB {
        format!("{:.0} kB", amount / KB)
    } else {
        format!("{bytes} B")
    }
}

fn describe_changes(changes: &ChangeSet) -> String {
    if changes.entries.is_empty() {
        return format!("no changes in the {}", changes.scope.label());
    }
    let files = changes.entries.len();
    if changes.scope == Scope::AllFiles {
        return format!("{}: {}", changes.scope.label(), plural(files, "file"));
    }
    let hunks = changes.hunk_count();
    format!(
        "{}: {} and {}",
        changes.scope.label(),
        plural(files, "file"),
        plural(hunks, "hunk")
    )
}

/// The draft text `/preview attach` inserts: what the capture found, in a
/// bounded form. Page text is untrusted data and is deliberately not copied;
/// the names and the route are what a correction can point at.
fn preview_outline(capture: &niki_preview::Capture) -> String {
    let mut text = format!("Page {} — {}\n", capture.title, capture.url);
    if !capture.headings.is_empty() {
        text.push_str("Headings: ");
        text.push_str(&capture.headings.join("; "));
        text.push('\n');
    }
    for control in capture.controls.iter().take(20) {
        text.push_str(&format!("- {} {:?}\n", control.role, control.name));
    }
    if !capture.console_errors.is_empty() {
        text.push_str(&format!(
            "Console errors: {}\n",
            capture.console_errors.len()
        ));
    }
    text
}

/// Split `/preview shot` arguments into a URL and an optional selector.
fn split_shot(rest: &str) -> (&str, Option<&str>) {
    match rest.split_once(" --selector ") {
        Some((url, selector)) => {
            let selector = selector.trim();
            (url.trim(), (!selector.is_empty()).then_some(selector))
        }
        None => (rest.trim(), None),
    }
}

pub(crate) fn describe_preview_area(area: &niki_preview::Area) -> String {
    match area {
        niki_preview::Area::Viewport => "viewport".to_owned(),
        niki_preview::Area::Region {
            x,
            y,
            width,
            height,
        } => format!("region {x},{y} {width}x{height}"),
        niki_preview::Area::Selector { selector } => format!("selector {selector:?}"),
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn add_usage(total: &mut Usage, usage: Usage) {
    total.input_tokens += usage.input_tokens;
    total.output_tokens += usage.output_tokens;
}

fn is_cancelled(stop: &StopReason) -> bool {
    matches!(stop, StopReason::Other(reason) if reason == "cancelled")
}

/// The file a successful `write_file` or `edit_file` call will have changed.
fn written_path(name: &str, arguments: &str) -> Option<String> {
    if name != "write_file" && name != "edit_file" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    ["file_path", "path"]
        .iter()
        .find_map(|key| value.get(key).and_then(|path| path.as_str()))
        .map(str::to_owned)
}

/// A name for a custom provider that no table already uses.
fn unique_connect_name(config: &Config) -> String {
    if !config.providers.contains_key("custom") {
        return "custom".to_owned();
    }
    for suffix in 2..1000 {
        let candidate = format!("custom{suffix}");
        if !config.providers.contains_key(&candidate) {
            return candidate;
        }
    }
    "custom".to_owned()
}

fn clipboard_disabled() -> bool {
    matches!(std::env::var("NIKI_NO_CLIPBOARD").as_deref(), Ok("1"))
}

/// The diff colours the current palette paints with.
fn diff_theme(palette: &Palette) -> DiffTheme {
    let rgb = |color: niki_tui_themes::Rgb| niki_render::Rgb::new(color.r, color.g, color.b);
    DiffTheme::new(
        rgb(palette.ok),
        rgb(palette.error),
        rgb(palette.accent),
        rgb(palette.muted),
    )
}

/// Whether two roots name the same directory.
///
/// The worker is started once with one root, so a session under a different
/// root cannot be resumed in this process; the rail says so instead of
/// pretending it switched.
/// A shelf name from the draft's first line, short enough for one row.
fn draft_name(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("untitled draft");
    let mut name: String = line.chars().take(40).collect();
    if line.chars().count() > 40 {
        name.push('…');
    }
    name
}

/// What an action is called when it is offered beside the evidence it acts on.
///
/// The key stays the action's `[keys]` name so ordinary vocabulary finds it;
/// only the label carries the context, because "attach evidence" says less than
/// "put this row in the draft" when the row is already under the cursor.
fn context_label(inspector: Inspector, action: Action) -> &'static str {
    match (inspector, action) {
        (Inspector::Row, Action::AttachEvidence) => "put this row in the draft",
        (Inspector::Changes, Action::AttachEvidence) => "ask about these lines",
        (Inspector::Checks, Action::AttachEvidence) => "use this output in prompt",
        (Inspector::Row, Action::Pin) => "pin this row",
        (Inspector::Changes, Action::Pin) => "pin this hunk",
        (Inspector::Row, Action::Back) => "back to the conversation",
        (Inspector::File, Action::AttachEvidence) => "put path:line in the draft",
        (Inspector::Preview, Action::AttachEvidence) => "put the page outline in the draft",
        (
            Inspector::Checks | Inspector::Processes | Inspector::File | Inspector::Preview,
            Action::Back,
        ) => "back to the conversation",
        _ => action.as_str(),
    }
}

fn permission_mode(mode: niki_config::PermissionMode) -> Mode {
    match mode {
        niki_config::PermissionMode::Manual => Mode::Manual,
        niki_config::PermissionMode::Auto => Mode::Auto,
        niki_config::PermissionMode::Yolo => Mode::Yolo,
    }
}

fn same_root(left: &str, right: &str) -> bool {
    let canon = |path: &str| {
        Path::new(path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(path))
    };
    canon(left) == canon(right)
}

/// Where the last draw put the parts a click or the wheel can hit.
#[derive(Debug, Clone, Default)]
pub(crate) struct HitAreas {
    /// The workspace body the last draw solved, for splitter drags.
    pub body: Option<ratatui::layout::Rect>,
    /// The conversation pane, border included.
    pub conversation: Option<ratatui::layout::Rect>,
    /// The transcript's area on screen.
    pub transcript: Option<ratatui::layout::Rect>,
    /// The text of each transcript line on screen, top to bottom.
    pub lines: Vec<String>,
    /// The inspector pane, border included.
    pub inspector: Option<ratatui::layout::Rect>,
    /// The rail or its drawer.
    pub rail: Option<ratatui::layout::Rect>,
    /// The activity dock.
    pub dock: Option<ratatui::layout::Rect>,
    /// The draggable boundaries and the one-cell area each owns.
    pub splitters: Vec<(crate::workspace::SplitterKind, ratatui::layout::Rect)>,
    /// The activity dock's tab labels and the cells each one owns.
    pub dock_tabs: Vec<(DockTab, ratatui::layout::Rect)>,
    /// The inspector tab strip's labels and the cells each one owns.
    pub inspector_tabs: Vec<(usize, ratatui::layout::Rect)>,
}

/// Whether the cell at `column`, `row` lies inside `area`.
fn contains(area: ratatui::layout::Rect, column: u16, row: u16) -> bool {
    column >= area.x
        && column < area.x.saturating_add(area.width)
        && row >= area.y
        && row < area.y.saturating_add(area.height)
}

#[cfg(test)]
mod tests;
