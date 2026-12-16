//! The Planner role: the read-only second peer of the Duo experiment.
//!
//! The plan's capability boundaries (§6, "Research contract"): a planner
//! reads the workspace, searches it, retrieves approved evidence, messages
//! its peer and proposes decisions — and never changes a file, runs a
//! command, delegates, calls an unrestricted MCP tool or reaches the web.
//! The restriction is enforced twice, as the plan requires: the registry
//! the planner is built with never contains a forbidden tool (it is not
//! even offered for discovery), and [`PLANNER_FORBIDDEN`] is re-checked at
//! dispatch so a tool that reaches the registry some other way still
//! refuses.
//!
//! The role is a value, not a mode: an [`Agent`] built through
//! [`planner_config`] carries the ceiling for its whole life, and nothing
//! the model says, the peer sends or the session resumes can widen it. The
//! Coder stays whatever policy the person chose.

use niki_policy::Mode;

/// The planner's name in the transcript, the event log and hooks.
pub const PLANNER_ROLE: &str = "planner";

/// The coder's name, for the same records.
pub const CODER_ROLE: &str = "coder";

/// Tools the planner may call, by exact name.
///
/// Read-only workspace evidence plus the two peer tools the coordinator
/// contributes. Web tools are absent on purpose: online research is a
/// separate authorization (plan §6), and the first experiment runs with it
/// off.
pub const PLANNER_TOOLS: &[&str] = &["read_file", "list_dir", "grep", "glob"];

/// Tools the planner must never reach, by class: everything that changes
/// the world or spends outside the workspace.
///
/// The registry constructor keeps these out; the dispatch-time check
/// refuses them if one appears anyway. `shell` covers every command, the
/// `task`/`tasks` pair covers delegation, and the MCP tools are named by
/// their registry names rather than guessed.
pub const PLANNER_FORBIDDEN: &[&str] = &[
    "write_file",
    "edit_file",
    "shell",
    "task",
    "tasks",
    "web_fetch",
    "web_search",
    "request_user_input",
];

/// Whether this tool name is one the planner may call.
#[must_use]
pub fn planner_tool_allowed(name: &str) -> bool {
    PLANNER_TOOLS.contains(&name)
}

/// Whether this tool name is one the planner must never call.
///
/// Forbidden is the wider net: a name not on the allowlist is refused too,
/// so an MCP tool or a future built-in cannot slip through a stale list.
#[must_use]
pub fn planner_tool_forbidden(name: &str) -> bool {
    !PLANNER_TOOLS.contains(&name)
}

/// The system prompt a planner agent runs under.
///
/// The role statement is the plan's: investigate, recommend, and stop when
/// the evidence is covered. A planner never edits: the sentence exists so
/// the model does not try, and the registry enforces it regardless.
#[must_use]
pub fn planner_system() -> String {
    String::from(
        "You are the planner of a two-agent session. Your job is to investigate, \
         not to edit: read the workspace, weigh the evidence, and publish one \
         recommendation at a time with the reasoning behind it. You have no \
         write, shell or web tools — say what should change instead of changing \
         it. Work through the goal's open questions in the order they can \
         change the outcome: user commitments and compatibility first, then \
         expensive architecture choices, then missing failure cases, then \
         independent checks of the coder's evidence. When nothing useful is \
         left to investigate, say so and stop; do not produce commentary about \
         the coder's actions for its own sake.",
    )
}

/// The approval mode a planner lane runs under.
///
/// Guarded Auto is the session default for both Duo peers. The planner's tool
/// allow-list admits only read-only evidence tools, which Auto already permits
/// without asking; keeping the role's own allow-list in force means a widened
/// tool set still has to pass the policy gate.
#[must_use]
pub fn planner_mode() -> Mode {
    Mode::Auto
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowlist_is_read_only_evidence_tools() {
        for name in PLANNER_TOOLS {
            assert!(planner_tool_allowed(name));
            assert!(!planner_tool_forbidden(name));
        }
    }

    #[test]
    fn every_mutating_or_world_reaching_tool_is_refused() {
        for name in PLANNER_FORBIDDEN {
            assert!(
                planner_tool_forbidden(name),
                "{name} must be refused for the planner"
            );
        }
    }

    #[test]
    fn an_unknown_name_is_refused() {
        assert!(planner_tool_forbidden("mcp__unknown__probe"));
        assert!(planner_tool_forbidden("future_builtin"));
    }

    #[test]
    fn the_system_prompt_forbids_editing_in_words_too() {
        let system = planner_system();
        assert!(system.contains("no write, shell or web tools"));
        assert!(system.contains("recommendation"));
    }

    #[test]
    fn the_planner_runs_under_guarded_auto_by_default() {
        assert_eq!(planner_mode(), Mode::Auto);
    }
}
