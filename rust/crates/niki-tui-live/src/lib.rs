//! The full-screen terminal application.
//!
//! Three regions, top to bottom: the transcript, the composer and the status
//! bar. The agent runs on a worker thread ([`WorkerHandle`]); its events arrive
//! on a channel, fold into [`App`], and the screen redraws. Cancelling stops new
//! work and keeps the partial transcript (RULES.md 6).
//!
//! The state layer has no terminal in it, so the whole view is checked by
//! feeding events and asserting the resulting state and rendered buffer.

#![forbid(unsafe_code)]

mod app;
mod arguments;
pub mod attach;
pub mod budget;
pub mod change;
pub mod checks;
pub mod clipboard;
mod completion;
mod composer;
mod diagnostics;
pub mod diff_source;
pub mod duo;
mod editor;
mod file_view;
mod history;
mod motion;
pub mod review;
mod run;
mod scroll;
mod status;
mod status_script;
pub mod takes;
mod transcript;
mod transcript_overlay;
mod ui;
mod usage;
mod worker;
mod workspace;

pub use app::{App, Command, McpServerInfo, SessionInfo, WHEEL_LINES};
pub use change::{Anchor, ChangeEntry, ChangeHunk, ChangeSet, EditRecord, Owner, Scope};
pub use checks::{CheckExit, CheckRecord, TreeState};
pub use completion::{Completion, MAX_COMPLETIONS};
pub use composer::Composer;
pub use history::History;
pub use niki_goal::decision_model;
pub use niki_tui_modals::{
    Modal, ModelPicker, Outcome, QuestionModal, QuestionReply, ThreadEntry, ThreadPicker,
};
pub use run::{
    HostEvent, Routed, SessionFactory, SessionSeed, SessionSupervisor, run, run_supervised,
};
pub use scroll::Scroll;
pub use status::{Status, TurnResult, TurnState, TurnSummary};
pub use status_script::StatusScript;
pub use transcript::{Row, RowKind, Transcript};
pub use transcript_overlay::TranscriptOverlay;
pub use ui::{PLACEHOLDER, draw};
pub use usage::CommandUsage;
pub use worker::{SessionParts, WorkerEvent, WorkerHandle};
pub use workspace::{Band, Inspector, Pane, RailEntry, WorkspaceState};
