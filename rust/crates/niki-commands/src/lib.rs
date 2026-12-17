//! The slash commands the composer speaks.
//!
//! The grammar is pure so the screen stays terminal-free: the app parses a line
//! that starts with `/` and acts on the variant. Everything a person can type is
//! listed in [`COMMANDS`], which is also what the help overlay draws, so the
//! list and the parser cannot drift apart.

#![forbid(unsafe_code)]

use std::fmt;

use niki_policy::Mode;

/// One command the shell understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    /// Switch to this approval mode for the running session.
    Mode(Mode),
    /// Leave the application.
    Quit,
    /// Show the key and command list.
    Help,
    /// Select a palette by name, or cycle when none is named.
    Theme(Option<String>),
    /// Open the model picker, or switch to a spec directly.
    Model(Option<String>),
    /// Set the reasoning effort for the running session, or show it with no
    /// argument. `low`, `medium`, `high` choose a level; `default` clears it.
    Effort(Option<String>),
    /// Empty the transcript view and start a new session.
    Clear,
    /// Start a new session, which is what `/clear` has always meant.
    New,
    /// Fold older transcript rows out of the view, keeping the session store.
    Compact,
    /// Summarise the conversation so far in a few sentences.
    Recap,
    /// Add a provider and store its key and model.
    Connect,
    /// Show the conversation's size and what the session has spent.
    Context,
    /// Show the split of what the next request would inject.
    ContextDoctor,
    /// Show the working tree's staged, unstaged and untracked changes.
    Diff(Option<String>),
    /// List saved sessions, or resume one by id or one-based index.
    Resume(Option<String>),
    /// Browse saved sessions and preview their first prompt.
    Threads,
    /// Copy a saved session, or this one, and open the copy.
    Fork(Option<String>),
    /// Set the session's goal, or show the active one. The argument is the
    /// outcome; lines shaped `C<N>: sentence` are its criteria.
    Goal(Option<String>),
    /// Hide a session from the default lists, or archive this one and start
    /// fresh.
    Archive(Option<String>),
    /// Write the current session as Markdown, or to the path named.
    Export(Option<String>),
    /// Preview a local review summary, or write it to the path named.
    Review(Option<String>),
    /// Name the current session, or show its title.
    Rename(Option<String>),
    /// Attach an image by path, or list the ones already attached.
    Image(Option<String>),
    /// Read a local page in a headless browser, take a PNG, or attach a result.
    Preview(Option<String>),
    /// List background shell work a turn started.
    Ps,
    /// End one background process by the id `/ps` shows.
    Stop(Option<String>),
    /// List the configured MCP servers and their state.
    Mcp,
    /// List the registered tools.
    Tools,
    /// List the skills discovery found.
    Skills,
    /// Change the `[ui]` settings: theme, motion and the effects.
    Settings,
    /// Show the running session's model, mode, paths and counts.
    Status,
    /// Steer the running turn with the given text, for terminals where the
    /// steer chords are unavailable.
    Steer(Option<String>),
    /// Write an `AGENTS.md` template when the workspace has none.
    Init,
    /// Copy the newest answer to the clipboard.
    Copy,
    /// Compose the prompt in the external editor.
    Editor,
    /// Show what the session has spent.
    Cost,
    /// Show the screen's draw timings and event counts.
    Debug,
    /// Print where the documentation lives.
    Docs,
    /// Print where to file an issue.
    Feedback,
    /// Start a goal with a second, read-only planner lane (`/duo <outcome>`,
    /// which shows the experimental warning first), or control the pair:
    /// `sleep`, `wake`, `pause`, `resume`, `stop`, `solo`, or no argument
    /// for status. The lanes share one goal; the planner never writes.
    Duo(Option<String>),
    /// Try a prompt more than once in separate worktrees, list the takes,
    /// show one's diff, keep one, or drop them.
    Takes(Option<String>),
    /// Put back the files the newest turn with edits changed.
    Undo,
    /// Install the newest release over this binary.
    Update,
    /// Show the version line.
    Version,
    /// Switch to the workspace layout, or back to the classic screen.
    Workspace,
    /// Walk through the workspace layout and its review keys.
    Tour,
    /// Park the composer under a name, or list parked drafts.
    Park(Option<String>),
    /// Show a workspace file in the file inspector, at `path:line`.
    Open(Option<String>),
    /// Open an independent side session, optionally seeded with the
    /// selected evidence or a snapshot of this conversation.
    Side(Option<String>),
    /// Summarise what this release added.
    WhatsNew,
    /// List the parked drafts and recall one.
    Drafts,
    /// Show what the draft will send, and remove one attached item.
    Receipt,
    /// List this workspace's exercises, save the composer as one, recall or
    /// delete one.
    Recipe(Option<String>),
}

/// A command name and what it does, in words for the help overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandInfo {
    /// The name as it is typed, leading slash included.
    pub name: &'static str,
    /// One line for the help overlay.
    pub summary: &'static str,
    /// Other spellings that reach the same handler.
    pub aliases: &'static [&'static str],
}

/// Every command the parser accepts, in a stable order for help.
pub const COMMANDS: &[CommandInfo] = &[
    CommandInfo {
        name: "/archive",
        summary: "Hide a session from the lists, or archive this one and start fresh",
        aliases: &[],
    },
    CommandInfo {
        name: "/auto",
        summary: "Switch to Auto approval mode",
        aliases: &[],
    },
    CommandInfo {
        name: "/clear",
        summary: "Start a fresh session and empty the view",
        aliases: &[],
    },
    CommandInfo {
        name: "/compact",
        summary: "Summarise older turns to keep the conversation within the context window",
        aliases: &[],
    },
    CommandInfo {
        name: "/connect",
        summary: "Add a provider: pick one, store its key and choose a model",
        aliases: &["/auth"],
    },
    CommandInfo {
        name: "/context",
        summary: "Show the conversation's size and the session's token total",
        aliases: &[],
    },
    CommandInfo {
        name: "/context-doctor",
        summary: "Split the next request's tokens: system, tools and messages",
        aliases: &[],
    },
    CommandInfo {
        name: "/copy",
        summary: "Copy the latest answer to the terminal clipboard",
        aliases: &[],
    },
    CommandInfo {
        name: "/cost",
        summary: "Show the session's token totals",
        aliases: &["/tokens"],
    },
    CommandInfo {
        name: "/debug",
        summary: "Show the screen's draw timings and event counts",
        aliases: &[],
    },
    CommandInfo {
        name: "/diff",
        summary: "Show the working tree's staged, unstaged and untracked changes",
        aliases: &[],
    },
    CommandInfo {
        name: "/docs",
        summary: "Print where the documentation lives",
        aliases: &[],
    },
    CommandInfo {
        name: "/drafts",
        summary: "List parked drafts and put one back in the composer",
        aliases: &[],
    },
    CommandInfo {
        name: "/duo",
        summary: "Run the goal with a read-only planner beside the coder (experimental)",
        aliases: &[],
    },
    CommandInfo {
        name: "/editor",
        summary: "Compose the prompt in $EDITOR",
        aliases: &[],
    },
    CommandInfo {
        name: "/effort",
        summary: "Set reasoning effort: low, medium, high or default",
        aliases: &[],
    },
    CommandInfo {
        name: "/export",
        summary: "Write the session to Markdown",
        aliases: &[],
    },
    CommandInfo {
        name: "/feedback",
        summary: "Print where to file an issue",
        aliases: &[],
    },
    CommandInfo {
        name: "/fork",
        summary: "Copy a session, or this one, and open the copy",
        aliases: &[],
    },
    CommandInfo {
        name: "/goal",
        summary: "Set a persistent objective with a finish line",
        aliases: &[],
    },
    CommandInfo {
        name: "/help",
        summary: "This list",
        aliases: &["/keys"],
    },
    CommandInfo {
        name: "/image",
        summary: "Attach an image by path, or list the attached ones",
        aliases: &["/img"],
    },
    CommandInfo {
        name: "/init",
        summary: "Write an AGENTS.md template when the workspace has none",
        aliases: &[],
    },
    CommandInfo {
        name: "/manual",
        summary: "Switch to Manual approval mode",
        aliases: &[],
    },
    CommandInfo {
        name: "/mcp",
        summary: "List MCP servers, their transport and their state",
        aliases: &[],
    },
    CommandInfo {
        name: "/model",
        summary: "Choose a model, or name one with /model provider:model",
        aliases: &[],
    },
    CommandInfo {
        name: "/new",
        summary: "Start a fresh session",
        aliases: &[],
    },
    CommandInfo {
        name: "/open",
        summary: "Show a workspace file beside the chat: /open src/lib.rs:42",
        aliases: &[],
    },
    CommandInfo {
        name: "/park",
        summary: "Park the composer under a name so it survives the turn",
        aliases: &[],
    },
    CommandInfo {
        name: "/preview",
        summary: "Read a local page in a headless browser; shot takes a PNG; attach/attach-image add the result to the draft",
        aliases: &[],
    },
    CommandInfo {
        name: "/ps",
        summary: "List background shell work a turn started",
        aliases: &[],
    },
    CommandInfo {
        name: "/quit",
        summary: "Leave the app",
        aliases: &["/exit", "/q"],
    },
    CommandInfo {
        name: "/recap",
        summary: "Summarise the conversation so far in a few sentences",
        aliases: &[],
    },
    CommandInfo {
        name: "/receipt",
        summary: "Show what the draft will send, item by item, and remove one attachment",
        aliases: &[],
    },
    CommandInfo {
        name: "/recipe",
        summary: "Save this draft as a project exercise; list or recall one, or delete it",
        aliases: &[],
    },
    CommandInfo {
        name: "/rename",
        summary: "Name the current session, or show its title",
        aliases: &[],
    },
    CommandInfo {
        name: "/resume",
        summary: "List saved sessions, or resume one by id or index",
        aliases: &[],
    },
    CommandInfo {
        name: "/review",
        summary: "Preview the local review summary, or write it to a path",
        aliases: &[],
    },
    CommandInfo {
        name: "/settings",
        summary: "Change the theme, motion and effect switches",
        aliases: &[],
    },
    CommandInfo {
        name: "/side",
        summary: "Open a side session: /side, /side evidence or /side snapshot",
        aliases: &[],
    },
    CommandInfo {
        name: "/skills",
        summary: "List project and user skills",
        aliases: &[],
    },
    CommandInfo {
        name: "/status",
        summary: "Show the running session's model, mode, paths and counts",
        aliases: &[],
    },
    CommandInfo {
        name: "/steer",
        summary: "Steer the running turn with text, when Alt+Enter is unavailable",
        aliases: &[],
    },
    CommandInfo {
        name: "/stop",
        summary: "End one background process by the id /ps shows",
        aliases: &[],
    },
    CommandInfo {
        name: "/takes",
        summary: "Try a prompt two or three times side by side, then keep the take you want",
        aliases: &[],
    },
    CommandInfo {
        name: "/theme",
        summary: "Choose a palette, or cycle to the next one",
        aliases: &[],
    },
    CommandInfo {
        name: "/threads",
        summary: "Browse saved sessions and preview their first prompt",
        aliases: &[],
    },
    CommandInfo {
        name: "/tools",
        summary: "List the registered tools",
        aliases: &[],
    },
    CommandInfo {
        name: "/tour",
        summary: "A five-step tour of the workspace layout and the review keys",
        aliases: &[],
    },
    CommandInfo {
        name: "/undo",
        summary: "Put back the files the last turn with edits changed, unless they changed since",
        aliases: &[],
    },
    CommandInfo {
        name: "/update",
        summary: "Install the newest release over this binary",
        aliases: &[],
    },
    CommandInfo {
        name: "/version",
        summary: "Show the version",
        aliases: &["/about"],
    },
    CommandInfo {
        name: "/whats-new",
        summary: "Show what this release added, in one screen",
        aliases: &[],
    },
    CommandInfo {
        name: "/workspace",
        summary: "Switch between the classic screen and the workspace layout",
        aliases: &[],
    },
    CommandInfo {
        name: "/yolo",
        summary: "Switch to YOLO approval mode",
        aliases: &[],
    },
];

/// Commands that are planned but not answered yet.
///
/// `parse` rejects these. The list exists so the help screen can say what is
/// missing without promising it, and so a command moves out of here the day it
/// is implemented.
pub const ROADMAP: &[CommandInfo] = &[
    CommandInfo {
        name: "/agents",
        summary: "Browse and switch between agents",
        aliases: &[],
    },
    CommandInfo {
        name: "/btw",
        summary: "Ask a side question without changing the conversation",
        aliases: &[],
    },
    CommandInfo {
        name: "/line-numbers",
        summary: "Show or hide line numbers in diffs",
        aliases: &[],
    },
    CommandInfo {
        name: "/plugins",
        summary: "Manage plugins",
        aliases: &[],
    },
    CommandInfo {
        name: "/prompts",
        summary: "Search and reuse an earlier prompt",
        aliases: &[],
    },
    CommandInfo {
        name: "/remember",
        summary: "Save useful context as a skill or note",
        aliases: &[],
    },
    CommandInfo {
        name: "/scrollbar",
        summary: "Show or hide the transcript scrollbar",
        aliases: &[],
    },
    CommandInfo {
        name: "/timestamps",
        summary: "Show or hide message timestamps",
        aliases: &[],
    },
];

/// A line that is not one of the commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCommand {
    name: String,
}

impl UnknownCommand {
    /// The word that was not recognised.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for UnknownCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = COMMANDS.iter().map(|command| command.name).collect();
        write!(
            formatter,
            "there is no {} command; try {}",
            self.name,
            names.join(", ")
        )
    }
}

impl std::error::Error for UnknownCommand {}

/// The registry entry a typed word reaches, by name or alias.
///
/// This is the same set of spellings [`parse`] accepts, without the leading
/// slash's case folded away: `parse` is exact, so a word that reaches a handler
/// always finds its entry here. An unknown word returns `None` and the caller
/// decides what to say about it.
#[must_use]
pub fn canonical(word: &str) -> Option<&'static CommandInfo> {
    COMMANDS
        .iter()
        .find(|command| command.name == word || command.aliases.contains(&word))
}

/// Parse one line typed into the composer.
///
/// Only the first word is the command. `/rename`, `/export`, `/review` and
/// `/recipe` take the rest of the line as their argument, because a title, a
/// path and an exercise name can all hold spaces;
/// every other command takes only the second word, and a command that takes no
/// argument ignores anything after it.
///
/// # Errors
///
/// Returns [`UnknownCommand`] naming the first word when it is not a command.
pub fn parse(text: &str) -> Result<SlashCommand, UnknownCommand> {
    let mut words = text.split_whitespace();
    let name = words.next().unwrap_or_default();
    let argument = words.next().map(str::to_owned);
    let command = match name {
        "/manual" => SlashCommand::Mode(Mode::Manual),
        "/auto" => SlashCommand::Mode(Mode::Auto),
        "/yolo" => SlashCommand::Mode(Mode::Yolo),
        "/quit" | "/exit" | "/q" => SlashCommand::Quit,
        "/help" | "/keys" => SlashCommand::Help,
        "/theme" => SlashCommand::Theme(argument),
        "/mcp" => SlashCommand::Mcp,
        "/model" => SlashCommand::Model(argument),
        "/effort" => SlashCommand::Effort(argument),
        "/clear" => SlashCommand::Clear,
        "/new" => SlashCommand::New,
        "/compact" => SlashCommand::Compact,
        "/connect" => SlashCommand::Connect,
        "/auth" => SlashCommand::Connect,
        "/copy" => SlashCommand::Copy,
        "/cost" => SlashCommand::Cost,
        "/debug" => SlashCommand::Debug,
        "/editor" => SlashCommand::Editor,
        "/context" => SlashCommand::Context,
        "/context-doctor" => SlashCommand::ContextDoctor,
        "/diff" => SlashCommand::Diff(argument),
        "/docs" => SlashCommand::Docs,
        "/feedback" => SlashCommand::Feedback,
        "/resume" => SlashCommand::Resume(argument),
        "/fork" => SlashCommand::Fork(argument),
        "/goal" => SlashCommand::Goal(remainder(text)),
        "/recap" => SlashCommand::Recap,
        "/receipt" => SlashCommand::Receipt,
        "/recipe" => SlashCommand::Recipe(remainder(text)),
        "/preview" => SlashCommand::Preview(remainder(text)),
        "/ps" => SlashCommand::Ps,
        "/stop" => SlashCommand::Stop(argument),
        "/archive" => SlashCommand::Archive(argument),
        "/threads" => SlashCommand::Threads,
        "/export" => SlashCommand::Export(remainder(text)),
        "/review" => SlashCommand::Review(remainder(text)),
        "/rename" => SlashCommand::Rename(remainder(text)),
        "/image" | "/img" => SlashCommand::Image(remainder(text)),
        "/tokens" => SlashCommand::Cost,
        "/tools" => SlashCommand::Tools,
        "/takes" => SlashCommand::Takes(remainder(text)),
        "/duo" => SlashCommand::Duo(remainder(text)),
        "/undo" => SlashCommand::Undo,
        "/update" => SlashCommand::Update,
        "/skills" => SlashCommand::Skills,
        "/side" => SlashCommand::Side(remainder(text)),
        "/settings" => SlashCommand::Settings,
        "/status" => SlashCommand::Status,
        "/steer" => SlashCommand::Steer(remainder(text)),
        "/init" => SlashCommand::Init,
        "/version" | "/about" => SlashCommand::Version,
        "/workspace" => SlashCommand::Workspace,
        "/park" => SlashCommand::Park(remainder(text)),
        "/open" => SlashCommand::Open(remainder(text)),
        "/drafts" => SlashCommand::Drafts,
        "/tour" => SlashCommand::Tour,
        "/whats-new" => SlashCommand::WhatsNew,
        other => {
            return Err(UnknownCommand {
                name: other.to_owned(),
            });
        }
    };
    Ok(command)
}

/// Everything after the command word, trimmed, when anything is left.
fn remainder(text: &str) -> Option<String> {
    let mut words = text.trim_start().splitn(2, char::is_whitespace);
    let _name = words.next();
    let rest = words.next().unwrap_or_default().trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_command_parses_to_its_own_variant() {
        let commands: Vec<(SlashCommand, &str)> = vec![
            (SlashCommand::Mode(Mode::Auto), "/auto"),
            (SlashCommand::Archive(None), "/archive"),
            (SlashCommand::Clear, "/clear"),
            (SlashCommand::Compact, "/compact"),
            (SlashCommand::Connect, "/connect"),
            (SlashCommand::Copy, "/copy"),
            (SlashCommand::Cost, "/cost"),
            (SlashCommand::Debug, "/debug"),
            (SlashCommand::Cost, "/tokens"),
            (SlashCommand::Context, "/context"),
            (SlashCommand::ContextDoctor, "/context-doctor"),
            (SlashCommand::Diff(None), "/diff"),
            (SlashCommand::Editor, "/editor"),
            (SlashCommand::Effort(None), "/effort"),
            (
                SlashCommand::Effort(Some("high".to_owned())),
                "/effort high",
            ),
            (SlashCommand::Docs, "/docs"),
            (SlashCommand::Feedback, "/feedback"),
            (SlashCommand::Export(None), "/export"),
            (SlashCommand::Review(None), "/review"),
            (SlashCommand::Fork(None), "/fork"),
            (SlashCommand::Goal(None), "/goal"),
            (
                SlashCommand::Goal(Some("import safely".to_owned())),
                "/goal import safely",
            ),
            (SlashCommand::Help, "/help"),
            (SlashCommand::Init, "/init"),
            (SlashCommand::Mode(Mode::Manual), "/manual"),
            (SlashCommand::Mcp, "/mcp"),
            (SlashCommand::Model(None), "/model"),
            (SlashCommand::New, "/new"),
            (SlashCommand::Preview(None), "/preview"),
            (SlashCommand::Quit, "/quit"),
            (SlashCommand::Recap, "/recap"),
            (SlashCommand::Receipt, "/receipt"),
            (SlashCommand::Recipe(None), "/recipe"),
            (SlashCommand::Rename(None), "/rename"),
            (SlashCommand::Image(None), "/image"),
            (SlashCommand::Resume(None), "/resume"),
            (SlashCommand::Theme(None), "/theme"),
            (SlashCommand::Threads, "/threads"),
            (SlashCommand::Tools, "/tools"),
            (SlashCommand::Takes(None), "/takes"),
            (SlashCommand::Duo(None), "/duo"),
            (SlashCommand::Duo(Some("sleep".to_owned())), "/duo sleep"),
            (SlashCommand::Undo, "/undo"),
            (SlashCommand::Update, "/update"),
            (SlashCommand::Skills, "/skills"),
            (SlashCommand::Side(None), "/side"),
            (SlashCommand::Settings, "/settings"),
            (SlashCommand::Status, "/status"),
            (SlashCommand::Init, "/init"),
            (SlashCommand::Version, "/version"),
            (SlashCommand::Workspace, "/workspace"),
            (SlashCommand::Tour, "/tour"),
            (SlashCommand::Park(None), "/park"),
            (SlashCommand::Open(None), "/open"),
            (SlashCommand::Drafts, "/drafts"),
            (SlashCommand::WhatsNew, "/whats-new"),
            (SlashCommand::Mode(Mode::Yolo), "/yolo"),
        ];
        for (expected, name) in commands {
            assert_eq!(parse(name), Ok(expected), "{name}");
        }
    }

    #[test]
    fn fork_and_archive_take_a_session_id_or_none() {
        assert_eq!(parse("/fork"), Ok(SlashCommand::Fork(None)));
        assert_eq!(
            parse("/fork abc123"),
            Ok(SlashCommand::Fork(Some("abc123".to_owned())))
        );
        assert_eq!(parse("/archive"), Ok(SlashCommand::Archive(None)));
        assert_eq!(
            parse("/archive 2"),
            Ok(SlashCommand::Archive(Some("2".to_owned())))
        );
    }

    #[test]
    fn ps_and_stop_take_the_id_the_list_shows() {
        assert_eq!(parse("/ps"), Ok(SlashCommand::Ps));
        assert_eq!(parse("/ps ignored"), Ok(SlashCommand::Ps));
        assert_eq!(parse("/stop"), Ok(SlashCommand::Stop(None)));
        assert_eq!(
            parse("/stop 2"),
            Ok(SlashCommand::Stop(Some("2".to_owned())))
        );
    }

    #[test]
    fn the_command_list_and_the_parser_agree() {
        let listed: Vec<&str> = COMMANDS.iter().map(|command| command.name).collect();
        assert_eq!(listed.len(), 55);
        for (index, info) in COMMANDS.iter().enumerate() {
            assert!(parse(info.name).is_ok(), "{} does not parse", info.name);
            assert!(!info.summary.is_empty(), "{} has no summary", info.name);
            for other in COMMANDS.iter().skip(index + 1) {
                assert_ne!(info.name, other.name, "duplicate command name");
                assert_ne!(info.summary, other.summary, "duplicate summary");
            }
        }
    }

    #[test]
    fn the_alias_names_reach_their_commands() {
        assert_eq!(parse("/auth"), Ok(SlashCommand::Connect));
        assert_eq!(parse("/tokens"), Ok(SlashCommand::Cost));
    }

    #[test]
    fn context_parses_and_the_tables_keep_their_invariants() {
        assert_eq!(parse("/context"), Ok(SlashCommand::Context));
        assert!(COMMANDS.iter().any(|info| info.name == "/context"));
        assert!(!ROADMAP.iter().any(|info| info.name == "/context"));

        let names: Vec<&str> = COMMANDS.iter().map(|info| info.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "COMMANDS stays sorted for the help overlay");
    }

    #[test]
    fn status_parses_and_is_listed_once() {
        assert_eq!(parse("/status"), Ok(SlashCommand::Status));
        assert!(COMMANDS.iter().any(|info| info.name == "/status"));
        assert!(!ROADMAP.iter().any(|info| info.name == "/status"));
    }

    #[test]
    fn steer_takes_the_rest_of_the_line_and_is_listed_once() {
        assert_eq!(parse("/steer"), Ok(SlashCommand::Steer(None)));
        assert_eq!(
            parse("/steer keep urgent tickets only"),
            Ok(SlashCommand::Steer(Some(
                "keep urgent tickets only".to_owned()
            )))
        );
        assert!(COMMANDS.iter().any(|info| info.name == "/steer"));
        assert!(!ROADMAP.iter().any(|info| info.name == "/steer"));
    }

    #[test]
    fn init_parses_and_is_listed_once() {
        assert_eq!(parse("/init"), Ok(SlashCommand::Init));
        assert!(COMMANDS.iter().any(|info| info.name == "/init"));
        assert!(!ROADMAP.iter().any(|info| info.name == "/init"));
    }

    #[test]
    fn rename_and_export_take_the_rest_of_the_line() {
        assert_eq!(parse("/rename"), Ok(SlashCommand::Rename(None)));
        assert_eq!(parse("/rename   "), Ok(SlashCommand::Rename(None)));
        assert_eq!(
            parse("/rename session two"),
            Ok(SlashCommand::Rename(Some("session two".to_owned())))
        );
        assert_eq!(
            parse("  /rename\tplan the port  "),
            Ok(SlashCommand::Rename(Some("plan the port".to_owned())))
        );
        assert_eq!(parse("/export"), Ok(SlashCommand::Export(None)));
        assert_eq!(parse("/review"), Ok(SlashCommand::Review(None)));
        assert_eq!(
            parse("/review notes/review.md"),
            Ok(SlashCommand::Review(Some("notes/review.md".to_owned())))
        );
        assert_eq!(
            parse("/export notes/today.md"),
            Ok(SlashCommand::Export(Some("notes/today.md".to_owned())))
        );
    }

    #[test]
    fn rename_and_export_are_implemented_rather_than_planned() {
        for name in ["/rename", "/export"] {
            assert!(COMMANDS.iter().any(|info| info.name == name), "{name}");
            assert!(!ROADMAP.iter().any(|info| info.name == name), "{name}");
        }
    }

    #[test]
    fn the_mode_commands_parse_to_the_mode_they_name() {
        assert_eq!(parse("/manual"), Ok(SlashCommand::Mode(Mode::Manual)));
        assert_eq!(parse("/auto"), Ok(SlashCommand::Mode(Mode::Auto)));
        assert_eq!(parse("/yolo"), Ok(SlashCommand::Mode(Mode::Yolo)));
        assert_eq!(
            parse("/auto now"),
            Ok(SlashCommand::Mode(Mode::Auto)),
            "a mode command takes no argument"
        );
        for (name, mode) in [
            ("/manual", Mode::Manual),
            ("/auto", Mode::Auto),
            ("/yolo", Mode::Yolo),
        ] {
            assert!(COMMANDS.iter().any(|info| info.name == name), "{name}");
            assert!(!ROADMAP.iter().any(|info| info.name == name), "{name}");
            assert_eq!(parse(name), Ok(SlashCommand::Mode(mode)), "{name}");
        }
    }

    #[test]
    fn threads_parses_and_is_no_longer_planned() {
        assert_eq!(parse("/threads"), Ok(SlashCommand::Threads));
        assert!(COMMANDS.iter().any(|info| info.name == "/threads"));
        assert!(!ROADMAP.iter().any(|info| info.name == "/threads"));
    }

    #[test]
    fn diff_parses_with_its_optional_section() {
        assert_eq!(parse("/diff"), Ok(SlashCommand::Diff(None)));
        assert_eq!(
            parse("/diff staged"),
            Ok(SlashCommand::Diff(Some("staged".to_owned())))
        );
        assert!(COMMANDS.iter().any(|info| info.name == "/diff"));
        assert!(!ROADMAP.iter().any(|info| info.name == "/diff"));
    }

    #[test]
    fn the_aliases_keep_working() {
        assert_eq!(parse("/exit"), Ok(SlashCommand::Quit));
        assert_eq!(parse("/q"), Ok(SlashCommand::Quit));
        assert_eq!(parse("/keys"), Ok(SlashCommand::Help));
        assert_eq!(parse("/about"), Ok(SlashCommand::Version));
    }

    #[test]
    fn every_alias_is_listed_with_its_command_and_parses_to_it() {
        for info in COMMANDS {
            let canonical = parse(info.name).expect("listed command parses");
            for alias in info.aliases {
                assert_eq!(
                    parse(alias),
                    Ok(canonical.clone()),
                    "{alias} should reach {}",
                    info.name
                );
            }
        }
    }

    #[test]
    fn the_roadmap_names_nothing_the_parser_answers_and_nothing_twice() {
        for info in ROADMAP {
            assert!(
                parse(info.name).is_err(),
                "{} is on the roadmap but parses today; move it to COMMANDS",
                info.name
            );
            assert!(!info.summary.is_empty(), "{} has no summary", info.name);
        }
        for (index, info) in ROADMAP.iter().enumerate() {
            assert!(
                !COMMANDS.iter().any(|done| done.name == info.name),
                "{} is both implemented and planned",
                info.name
            );
            for other in ROADMAP.iter().skip(index + 1) {
                assert_ne!(info.name, other.name, "duplicate roadmap name");
            }
        }
    }

    #[test]
    fn arguments_are_captured_for_the_commands_that_take_one() {
        assert_eq!(
            parse("/theme mono"),
            Ok(SlashCommand::Theme(Some("mono".to_owned())))
        );
        assert_eq!(
            parse("/model groq:llama"),
            Ok(SlashCommand::Model(Some("groq:llama".to_owned())))
        );
        assert_eq!(
            parse("/resume 2"),
            Ok(SlashCommand::Resume(Some("2".to_owned())))
        );
        assert_eq!(
            parse("/clear ignored"),
            Ok(SlashCommand::Clear),
            "a command without arguments ignores the rest"
        );
    }

    #[test]
    fn surrounding_whitespace_and_newlines_are_ignored() {
        assert_eq!(parse("  /tools  \n"), Ok(SlashCommand::Tools));
        assert_eq!(parse("\t/version\t"), Ok(SlashCommand::Version));
    }

    #[test]
    fn an_unknown_word_names_itself_and_every_command() {
        let error = parse("/nope").expect_err("unknown");
        assert_eq!(error.name(), "/nope");
        let text = error.to_string();
        assert!(text.contains("/nope"), "{text}");
        for info in COMMANDS {
            assert!(
                text.contains(info.name),
                "{} missing from {text}",
                info.name
            );
        }
    }

    #[test]
    fn an_empty_line_is_unknown_rather_than_a_command() {
        assert!(parse("").is_err());
        assert!(parse("hello").is_err());
    }

    #[test]
    fn every_name_and_alias_resolves_to_its_entry() {
        for info in COMMANDS {
            assert_eq!(canonical(info.name), Some(info), "{}", info.name);
            for alias in info.aliases {
                assert_eq!(canonical(alias), Some(info), "{alias}");
            }
        }
        assert_eq!(canonical("/nope"), None);
        assert_eq!(canonical("help"), None, "the slash is part of the name");
    }
}
