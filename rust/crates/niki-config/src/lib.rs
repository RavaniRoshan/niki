//! The user's `~/.niki/config.toml`.
//!
//! The table names are `[providers.<name>]` for user providers (also accepted
//! under `[models.providers.<name>]`), `[models].default` for the default
//! model and `[models].effort` for the reasoning effort, `[ui]` for the theme, the motion preference and the per-effect
//! switches, `[mcp_servers.<name>]` for MCP servers, and `[notify]` for the
//! program run when a turn ends. Unknown keys are
//! ignored, so a file written for a newer release still loads. [`edit`] makes
//! the small comment-preserving changes the app and `/connect` need, and
//! [`write`] commits one to disk atomically, refusing to overwrite a file that
//! changed since it was read.
//!
//! [`instructions`] writes a workspace `AGENTS.md` when `/init` asks it to,
//! and [`trust`] holds the persisted workspace trust decisions that gate
//! project skills, hooks and instruction files.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};

use serde::Deserialize;

mod builtin;
pub mod credentials;
pub mod edit;
pub mod instructions;
pub mod trust;
pub mod write;

/// The providers the product ships, in picker order.
///
/// Each entry carries the endpoint, the protocol and the key variable a
/// `[providers.*]` block would otherwise have to repeat. The connect screen
/// lists these, so the catalog and the resolver cannot disagree.
#[must_use]
pub fn builtin_providers() -> Vec<(&'static str, Provider)> {
    builtin::BUILTIN_NAMES
        .iter()
        .filter_map(|name| builtin::builtin(name).map(|provider| (*name, provider)))
        .collect()
}

/// The wire protocol a provider speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// OpenAI Chat Completions, which every non-Anthropic provider ships.
    OpenAi,
    /// Anthropic Messages.
    Anthropic,
}

/// One `[providers.<name>]` block.
///
/// Every optional field stays optional: a block may name only `base_url` and
/// rely on the protocol defaults.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Provider {
    /// Human-readable name shown in the model picker.
    pub display_name: Option<String>,
    /// Provider class path, read as the protocol selector.
    pub class_path: Option<String>,
    /// Endpoint base URL.
    pub base_url: Option<String>,
    /// Name of the environment variable that holds the API key.
    pub api_key_env: Option<String>,
    /// Model identifiers this provider exposes.
    pub models: Vec<String>,
    /// Explicit protocol selector, overriding [`Provider::protocol`] inference.
    pub protocol: Option<String>,
    /// Whether the endpoint needs no credential, for a local daemon.
    ///
    /// Unset follows the built-in default: `true` for a local endpoint, `false`
    /// for every hosted one. A user block may set it either way.
    pub keyless: Option<bool>,
    /// The credential itself, when one was stored beside `config.toml`.
    ///
    /// Never written to `config.toml`: the reader fills it from
    /// `credentials.toml`, and the model client prefers it over the
    /// environment variable. `Debug` masks it.
    pub api_key: Option<String>,
}

impl Provider {
    /// The protocol adapter this provider selects.
    ///
    /// An explicit `protocol` key wins when it names a known protocol; a value
    /// this crate does not recognise falls back to the `class_path` inference
    /// rather than rejecting the provider. Without either signal the provider
    /// is OpenAI-compatible, which is what every built-in non-Anthropic
    /// provider is.
    #[must_use]
    pub fn protocol(&self) -> Protocol {
        let explicit = self
            .protocol
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        match explicit.as_deref() {
            Some("anthropic") => Protocol::Anthropic,
            Some("openai" | "openai-compatible" | "openai_compatible") => Protocol::OpenAi,
            _ => match self.class_path.as_deref() {
                Some(path) if path.to_ascii_lowercase().contains("anthropic") => {
                    Protocol::Anthropic
                }
                _ => Protocol::OpenAi,
            },
        }
    }

    /// Whether the endpoint needs no credential.
    #[must_use]
    pub fn keyless(&self) -> bool {
        self.keyless == Some(true)
    }

    fn api_key_env_set(&self) -> bool {
        self.api_key_env
            .as_deref()
            .is_some_and(|name| !name.is_empty() && env::var_os(name).is_some())
    }
}

/// Never prints an API key value, only whether the named variable is set.
impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Provider")
            .field("display_name", &self.display_name)
            .field("class_path", &self.class_path)
            .field("base_url", &self.base_url)
            .field("api_key_env", &self.api_key_env)
            .field("api_key_env_set", &self.api_key_env_set())
            .field("api_key", &self.api_key.as_deref().map(|_| "<stored>"))
            .field("models", &self.models)
            .field("protocol", &self.protocol())
            .field("keyless", &self.keyless())
            .finish()
    }
}

/// One `[mcp_servers.<name>]` entry.
///
/// String values are expanded once, when the config is read: `${VAR}` becomes
/// the value of environment variable `VAR`, and `$$` becomes a literal `$`.
/// Expansion covers `command`, every element of `args`, every value of `env`,
/// `url`, and every value of `headers`. An unset or non-UTF-8 variable, an
/// empty name (`${}`), and a `${` with no closing brace are rejected as
/// [`ConfigError::McpServer`] naming the server and the variable; a missing
/// token never becomes an empty URL or header at runtime. A `$` that starts
/// neither form is literal text.
///
/// `timeout`, in seconds, bounds both the startup handshake and every later
/// request for this server. Unset keeps the client defaults: the global
/// startup budget (`NIKI_MCP_STARTUP_TIMEOUT_SECS` or ten seconds) for the
/// handshake and the one-minute request budget. A zero or negative value is
/// rejected as [`ConfigError::McpServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// How the client reaches this server.
    pub transport: McpTransport,
    /// Per-server budget for the handshake and every later request.
    pub timeout: Option<Duration>,
}

/// The transport a `[mcp_servers.<name>]` entry declares.
///
/// The shape matches `.mcp.json`: `command` plus `args` and `env` for stdio,
/// `url` plus `headers` for HTTP. An entry without a `type` infers the
/// transport from which of `url` and `command` it sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    /// A child process speaking line-delimited JSON-RPC on stdin/stdout.
    Stdio {
        /// Executable to run.
        command: String,
        /// Arguments passed to the executable.
        args: Vec<String>,
        /// Extra environment variables for the child; the parent's are kept.
        env: BTreeMap<String, String>,
        /// Working directory for the child, when one is configured.
        cwd: Option<PathBuf>,
    },
    /// A streamable HTTP endpoint.
    Http {
        /// Endpoint URL.
        url: String,
        /// Headers sent with every request.
        headers: BTreeMap<String, String>,
    },
}

/// One `[notify]` block: the program run once when a turn ends.
///
/// A block without `program` — or with an empty one — spawns nothing. `args`
/// are passed to the program as separate arguments, never through a shell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Notify {
    /// Executable to run.
    pub program: Option<String>,
    /// Arguments passed to the executable, verbatim.
    pub args: Vec<String>,
}

/// One `[status_line]` block: the program whose output becomes the footer.
///
/// The program receives one JSON object on stdin, describing the session, and
/// writes the lines the footer shows on stdout. A block without `program` — or
/// with an empty one — draws the built-in status line. `args` are passed to the
/// program as separate arguments, never through a shell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct StatusLine {
    /// Executable to run.
    pub program: Option<String>,
    /// Arguments passed to the executable, verbatim.
    pub args: Vec<String>,
}

/// The parts of `config.toml` this port consumes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// Provider blocks, keyed by the table name after `providers.`.
    pub providers: BTreeMap<String, Provider>,
    /// `[models].default`, a `provider:model` spec.
    pub default_model: Option<String>,
    /// `[models].effort`: reasoning effort for new turns, when set.
    pub default_effort: Option<ReasoningEffort>,
    /// `[ui].theme`.
    pub theme: Option<String>,
    /// `[ui].motion`: `full` or `reduced`.
    pub motion: Option<String>,
    /// `[ui].glyphs`: `unicode` or `ascii`.
    pub glyphs: Option<String>,
    /// `[ui].welcome`, `.progress`, `.shimmer` and `.title`.
    pub effects: Effects,
    /// `[ui.workspace]`, the workspace layout's starting preferences.
    ///
    /// Every field is optional: absent means the built-in default, and a
    /// saved session view still wins over these on resume unless
    /// `restore_layout` is false.
    pub workspace: UiWorkspace,
    /// MCP servers, keyed by the table name after `mcp_servers.`.
    pub mcp_servers: BTreeMap<String, McpServer>,
    /// `[notify]`, the turn-end program.
    pub notify: Notify,
    /// `[status_line]`, the program that draws the footer.
    pub status_line: StatusLine,
    /// `[keys]`, chord to action overrides, stored exactly as written.
    ///
    /// Validation lives in `niki_tui::Keymap`; the config crate keeps no
    /// keyboard types.
    pub keys: BTreeMap<String, String>,
    /// Provider API keys read from `credentials.toml`, keyed by provider name.
    ///
    /// Filled by [`Config::load`] from the file beside the configuration; an
    /// in-memory config built from text has none.
    pub credentials: BTreeMap<String, String>,
    /// `[execution].profile`: which boundary a shell command runs inside.
    ///
    /// Defaults to [`niki_exec::Profile::Host`]. `restricted` is validated here
    /// and enforced by the tool that builds the command; a host without the
    /// sandbox program refuses the command rather than running it unprotected.
    pub execution: niki_exec::Profile,
    /// `[execution].env_keep`: credential-shaped variables forwarded on
    /// purpose.
    ///
    /// Every child environment is stripped of provider keys and credential-
    /// shaped names unless the exact name appears here. The list is validated
    /// (non-empty, unique) when the file is read and consulted verbatim:
    /// variable names are case-sensitive.
    pub env_keep: Vec<String>,
    /// `[duo]`: the opt-in two-peer limits and optional decision model.
    pub duo: DuoConfig,
    /// `[permissions]`: configured policy caps for new sessions.
    pub permissions: PermissionsConfig,
}

/// The workspace-local permissions file a project may carry.
///
/// The file can only narrow the effective policy: the resolver treats its
/// values as caps, so a project can ask for Manual or read-only but can never
/// elevate permissions by itself.
pub const PROJECT_PERMISSIONS_FILE: &str = ".niki/permissions.toml";

/// A validated permission mode word shared by config and project files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    /// Ask before gated actions.
    Manual,
    /// Guarded Auto: allow safe reads, edits and local checks, ask for the rest.
    Auto,
    /// Run everything the policy does not deny.
    Yolo,
}

impl PermissionMode {
    /// Parse one mode word case-insensitively.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "manual" => Some(Self::Manual),
            "auto" => Some(Self::Auto),
            "yolo" => Some(Self::Yolo),
            _ => None,
        }
    }

    /// The lowercase word configuration and diagnostics use.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
            Self::Yolo => "yolo",
        }
    }
}

/// The reasoning effort a turn may ask the model to spend.
///
/// The vocabulary is shared by `[models].effort`, `--effort`, `/effort` and
/// the provider adapters. An absent value leaves the provider's own default
/// in force, which keeps requests without an effort wire-identical to what
/// they were before the setting existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffort {
    /// A short reasoning pass.
    Low,
    /// A balanced reasoning pass.
    Medium,
    /// A longer reasoning pass.
    High,
}

impl ReasoningEffort {
    /// The values a person may type, in ascending order.
    pub const VALUES: &'static [&'static str] = &["low", "medium", "high"];

    /// Parse one effort word case-insensitively.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// Parse a setting where `default` clears the value.
    ///
    /// Returns `None` when the word is neither a level nor a clear word, so
    /// the caller can report the accepted spellings.
    #[must_use]
    pub fn parse_setting(raw: &str) -> Option<Option<Self>> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "auto" | "off" | "none" => Some(None),
            _ => Self::parse(raw).map(Some),
        }
    }

    /// The lowercase word configuration and diagnostics use.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// The `[permissions]` table: configured caps for new sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionsConfig {
    /// Optional configured cap; it can only make the effective policy stricter.
    pub mode: Option<PermissionMode>,
}

/// The parsed workspace permissions file, before it is applied as a cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectPermissions {
    /// Mode the project asks for; the resolver accepts it only when stricter.
    pub mode: Option<PermissionMode>,
    /// Whether the project asks for a read-only session.
    pub read_only: bool,
}

/// The decision tasks the optional router knows, in configuration order.
pub const DECISION_TASKS: [&str; 4] =
    ["deduplicate", "rank_evidence", "classify_question", "route"];

/// The `[duo]` table: opt-in limits for the two-peer experiment.
///
/// Starting Duo still needs an explicit choice in the session; this block
/// only bounds the run and names the models. `"inherit"` uses the session's
/// configured model. Unknown model references are refused when the block is
/// read, except a disabled decision route whose placeholder stays inert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuoConfig {
    /// Whether configuration permits starting a second worker.
    pub enabled: bool,
    /// Model spec for the Coder, or `"inherit"`.
    pub coder_model: String,
    /// Model spec for the Planner, or `"inherit"`.
    pub planner_model: String,
    /// Combined token allowance for the run.
    pub max_total_tokens: u32,
    /// The Planner's share of the combined allowance.
    pub max_planner_tokens: u32,
    /// Capacity kept for final checks and the joint report.
    pub verification_reserve: u32,
    /// The optional lightweight decision model.
    pub decision: DecisionConfig,
}

impl Default for DuoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            coder_model: "inherit".to_owned(),
            planner_model: "inherit".to_owned(),
            max_total_tokens: 100_000,
            max_planner_tokens: 25_000,
            verification_reserve: 10_000,
            decision: DecisionConfig::default(),
        }
    }
}

/// The `[duo.decision]` table: the optional stateless decision model.
///
/// `enabled` defaults to false; a disabled route needs no model reference and
/// cannot change either peer's behavior. Task names are validated against
/// [`DECISION_TASKS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionConfig {
    /// Whether routine judgments may be routed to the small model.
    pub enabled: bool,
    /// Symbolic model reference, validated against the active configuration
    /// when routing is enabled.
    pub model: Option<String>,
    /// The bounded task names routing may handle.
    pub allowed_tasks: Vec<String>,
    /// Largest sanitized input, in estimated tokens.
    pub max_input_tokens: u32,
    /// Largest structured reply, in estimated tokens.
    pub max_output_tokens: u32,
    /// Per-call timeout in milliseconds.
    pub timeout_ms: u64,
    /// Decision requests allowed per goal.
    pub max_calls_per_goal: u32,
    /// Tokens reserved inside the shared allowance.
    pub max_total_tokens: u32,
}

impl Default for DecisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: None,
            allowed_tasks: DECISION_TASKS
                .iter()
                .map(|task| (*task).to_owned())
                .collect(),
            max_input_tokens: 1500,
            max_output_tokens: 160,
            timeout_ms: 1500,
            max_calls_per_goal: 12,
            max_total_tokens: 5000,
        }
    }
}

/// The `[ui.workspace]` table, before the app applies it.
///
/// Values are validated when the file is read: sizes outside the layout
/// solver's ranges, an unknown mode or protocol, or a `max_live_sessions`
/// outside 1–4 are a [`ConfigError::UiWorkspace`] naming the field, never a
/// silent clamp. `mode` and `image_protocol` are stored lowercased.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiWorkspace {
    /// `classic`, `workspace` or `auto` (the startup default: classic until
    /// `F5` opens the workspace). `workspace` opens it at launch.
    pub mode: Option<String>,
    /// Preferred docked rail width in cells (18–40).
    pub left_width: Option<i64>,
    /// Preferred inspector share of the body width, percent (20–60).
    pub right_width_percent: Option<i64>,
    /// Preferred activity-dock height in rows (5–40).
    pub bottom_height: Option<i64>,
    /// Optional maximum conversation width in cells, centred in its slot.
    pub max_conversation_width: Option<i64>,
    /// Whether a saved session view restores its layout sizes and focus.
    pub restore_layout: Option<bool>,
    /// Whether documents may recheck themselves against disk.
    pub watch_documents: Option<bool>,
    /// Live sessions the supervisor may run at once (1–4).
    pub max_live_sessions: Option<i64>,
    /// Image protocol negotiation: `auto`, `off`, `kitty` or `sixel`.
    pub image_protocol: Option<String>,
}

/// The per-effect switches under `[ui]`, each absent meaning on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effects {
    /// Draw the welcome block on the first screen.
    pub welcome: Option<bool>,
    /// Draw the spinner beside the turn state.
    pub progress: Option<bool>,
    /// Animate the activity marker on a running tool call.
    pub shimmer: Option<bool>,
    /// Set the terminal window title.
    pub title: Option<bool>,
}

impl Config {
    /// Parse configuration text.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Parse`] when the text is not valid TOML or a
    /// known key has the wrong type, and [`ConfigError::McpServer`] when one
    /// `[mcp_servers.<name>]` entry cannot be used. Unknown keys never fail.
    #[expect(
        clippy::should_implement_trait,
        reason = "the wave API names Config::from_str, and callers should not have to import a trait"
    )]
    pub fn from_str(text: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(text)?;
        raw.into_config()
    }

    /// Read `path`, treating a missing file as [`Config::default`].
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Read`] for any read failure other than the file
    /// being absent, [`ConfigError::ParseFile`] when the file is not valid
    /// TOML, and [`ConfigError::McpServer`] when one MCP entry is malformed.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let mut config = match fs::read_to_string(path) {
            Ok(text) => {
                let raw: RawConfig =
                    toml::from_str(&text).map_err(|source| ConfigError::ParseFile {
                        path: path.to_path_buf(),
                        source,
                    })?;
                raw.into_config()?
            }
            Err(source) if source.kind() == ErrorKind::NotFound => Self::default(),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        config.credentials = credentials::load(&credentials::path_for(path));
        Ok(config)
    }

    /// The provider `name` resolves to: the user's block over the built-in one,
    /// field by field, or `None` when neither exists.
    ///
    /// Built-in endpoints and key variables cover the well-known providers, so
    /// a config that only sets `[models].default` still runs. A user block
    /// overrides whichever fields it sets and inherits the rest.
    #[must_use]
    pub fn provider(&self, name: &str) -> Option<Provider> {
        let user = self.providers.get(name);
        let mut resolved = match (user, builtin::builtin(name)) {
            (Some(user), Some(base)) => Provider {
                display_name: user.display_name.clone().or(base.display_name),
                class_path: user.class_path.clone().or(base.class_path),
                base_url: user.base_url.clone().or(base.base_url),
                api_key_env: user.api_key_env.clone().or(base.api_key_env),
                models: if user.models.is_empty() {
                    base.models
                } else {
                    user.models.clone()
                },
                protocol: user.protocol.clone().or(base.protocol),
                keyless: user.keyless.or(base.keyless),
                api_key: user.api_key.clone().or(base.api_key),
            },
            (Some(user), None) => user.clone(),
            (None, Some(base)) => base,
            (None, None) => return None,
        };
        if resolved.api_key.is_none() {
            resolved.api_key = self.credentials.get(name).cloned();
        }
        Some(resolved)
    }

    /// Every provider name this config can resolve: user blocks first, then the
    /// built-ins the user did not override, in picker order.
    #[must_use]
    pub fn provider_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.providers.keys().cloned().collect();
        for name in builtin::BUILTIN_NAMES {
            if !self.providers.contains_key(*name) {
                names.push((*name).to_owned());
            }
        }
        names
    }
}

/// The user-level Niki directory: `$NIKI_HOME`, else `$HOME/.niki`.
///
/// With neither variable set the fallback is the relative `.niki`, which keeps
/// the function total without inventing a home directory the process does not
/// have.
#[must_use]
pub fn config_home() -> PathBuf {
    resolve_config_home(env::var_os("NIKI_HOME"), env::var_os("HOME"))
}

fn resolve_config_home(niki_home: Option<OsString>, home: Option<OsString>) -> PathBuf {
    if let Some(root) = non_empty(niki_home) {
        return PathBuf::from(root);
    }
    match non_empty(home) {
        Some(home) => PathBuf::from(home).join(".niki"),
        None => PathBuf::from(".niki"),
    }
}

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}

/// Why a configuration file could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file exists but cannot be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// The file that could not be read.
        path: PathBuf,
        /// The underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// The file is not valid TOML.
    #[error("invalid TOML in {path}: {source}")]
    ParseFile {
        /// The file that failed to parse.
        path: PathBuf,
        /// The parser's diagnostic.
        #[source]
        source: toml::de::Error,
    },
    /// Configuration text is not valid TOML.
    #[error("invalid TOML: {0}")]
    Parse(#[from] toml::de::Error),
    /// One MCP server entry is malformed. The message names the server so the
    /// user can fix the block.
    #[error("mcp server `{server}` in config.toml: {message}")]
    McpServer {
        /// The table name after `mcp_servers.`.
        server: String,
        /// What the entry needs or got wrong.
        message: String,
    },
    /// `[execution].profile` names a boundary this build does not have.
    #[error("config.toml: [execution].profile: {message}")]
    Execution {
        /// What is wrong and which values are accepted.
        message: String,
    },
    /// One `[ui.workspace]` value cannot be used.
    #[error("config.toml: [ui.workspace]: {message}")]
    UiWorkspace {
        /// What is wrong and which values are accepted.
        message: String,
    },
    /// One `[duo]` or `[duo.decision]` value cannot be used.
    #[error("config.toml: [duo]: {message}")]
    Duo {
        /// What is wrong and which values are accepted.
        message: String,
    },
    /// One `[permissions]` value cannot be used.
    #[error("config.toml: [permissions]: {message}")]
    Permissions {
        /// What is wrong and which values are accepted.
        message: String,
    },
    /// One `[models]` value cannot be used.
    #[error("config.toml: [models]: {message}")]
    Models {
        /// What is wrong and which values are accepted.
        message: String,
    },
    /// The workspace permissions file cannot be used.
    #[error("{path}: {message}")]
    ProjectPermissions {
        /// The file that failed to parse or validate.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    providers: BTreeMap<String, Provider>,
    models: RawModels,
    ui: RawUi,
    execution: RawExecution,
    mcp_servers: BTreeMap<String, toml::Value>,
    notify: Notify,
    status_line: StatusLine,
    keys: BTreeMap<String, String>,
    duo: RawDuo,
    permissions: RawPermissions,
}

/// The `[permissions]` block, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawPermissions {
    mode: Option<String>,
}

/// The workspace permissions file, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawProjectPermissions {
    mode: Option<String>,
    read_only: Option<bool>,
}

/// The `[execution]` block, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawExecution {
    profile: Option<String>,
    env_keep: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawModels {
    default: Option<String>,
    effort: Option<String>,
    providers: BTreeMap<String, Provider>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawUi {
    theme: Option<String>,
    motion: Option<String>,
    glyphs: Option<String>,
    welcome: Option<bool>,
    progress: Option<bool>,
    shimmer: Option<bool>,
    title: Option<bool>,
    workspace: RawUiWorkspace,
}

/// The `[ui.workspace]` block, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawUiWorkspace {
    mode: Option<String>,
    left_width: Option<i64>,
    right_width_percent: Option<i64>,
    bottom_height: Option<i64>,
    max_conversation_width: Option<i64>,
    restore_layout: Option<bool>,
    watch_documents: Option<bool>,
    max_live_sessions: Option<i64>,
    image_protocol: Option<String>,
}

impl RawUiWorkspace {
    fn into_workspace(self) -> Result<UiWorkspace, ConfigError> {
        let mode = choice(
            self.mode.as_deref(),
            "mode",
            &["classic", "workspace", "auto"],
        )?;
        let image_protocol = choice(
            self.image_protocol.as_deref(),
            "image_protocol",
            &["auto", "off", "kitty", "sixel"],
        )?;
        range(self.left_width, "left_width", 18, 40)?;
        range(self.right_width_percent, "right_width_percent", 20, 60)?;
        range(self.bottom_height, "bottom_height", 5, 40)?;
        range(self.max_live_sessions, "max_live_sessions", 1, 4)?;
        if let Some(width) = self.max_conversation_width
            && (width < 1 || width > i64::from(u16::MAX))
        {
            return Err(ConfigError::UiWorkspace {
                message: format!("max_conversation_width = {width}; use a positive cell count"),
            });
        }
        Ok(UiWorkspace {
            mode,
            left_width: self.left_width,
            right_width_percent: self.right_width_percent,
            bottom_height: self.bottom_height,
            max_conversation_width: self.max_conversation_width,
            restore_layout: self.restore_layout,
            watch_documents: self.watch_documents,
            max_live_sessions: self.max_live_sessions,
            image_protocol,
        })
    }
}

/// A `[ui.workspace]` enum value, lowercased when it is one of the choices.
fn choice(
    value: Option<&str>,
    field: &str,
    accepted: &[&str],
) -> Result<Option<String>, ConfigError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let lowered = value.to_ascii_lowercase();
    if accepted.contains(&lowered.as_str()) {
        Ok(Some(lowered))
    } else {
        Err(ConfigError::UiWorkspace {
            message: format!(
                "{field} = {value:?}; use {}",
                accepted
                    .iter()
                    .map(|choice| format!("\"{choice}\""))
                    .collect::<Vec<_>>()
                    .join(" or ")
            ),
        })
    }
}

/// A `[ui.workspace]` size inside its supported range.
fn range(value: Option<i64>, field: &str, low: i64, high: i64) -> Result<Option<i64>, ConfigError> {
    match value {
        Some(value) if !(low..=high).contains(&value) => Err(ConfigError::UiWorkspace {
            message: format!("{field} = {value}; use {low}–{high}"),
        }),
        value => Ok(value),
    }
}

/// One `[mcp_servers.<name>]` table, before validation.
///
/// Every field is optional here so a malformed entry produces a message that
/// names the server; the typed [`McpTransport`] is built only when the shape
/// makes sense.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMcpServer {
    #[serde(rename = "type", alias = "transport")]
    kind: Option<String>,
    command: Option<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<String>,
    url: Option<String>,
    headers: BTreeMap<String, String>,
    timeout: Option<i64>,
}

impl RawMcpServer {
    fn into_server(self, name: &str) -> Result<McpServer, ConfigError> {
        let timeout = self.timeout(name)?;
        let kind = self.kind.as_deref().map(normalize_kind);
        match kind.as_deref() {
            Some("stdio") => self.stdio(name, timeout),
            Some("http") => self.http(name, timeout),
            Some(other) => Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: format!(
                    "unsupported transport `{other}`; this build speaks `stdio` and `http`"
                ),
            }),
            None if self.url.is_some() => self.http(name, timeout),
            None if self.command.is_some() => self.stdio(name, timeout),
            None => Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: "add `command = \"…\"` for a stdio server or `url = \"…\"` for an \
                          HTTP server"
                    .to_owned(),
            }),
        }
    }

    fn timeout(&self, name: &str) -> Result<Option<Duration>, ConfigError> {
        match self.timeout {
            None => Ok(None),
            Some(seconds) if seconds > 0 => Ok(Some(Duration::from_secs(seconds as u64))),
            Some(_) => Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: "`timeout` must be a positive number of seconds".to_owned(),
            }),
        }
    }

    fn stdio(self, name: &str, timeout: Option<Duration>) -> Result<McpServer, ConfigError> {
        if self.url.is_some() {
            return Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: "a stdio entry cannot also set `url`; remove it or set \
                          `type = \"http\"`"
                    .to_owned(),
            });
        }
        let Some(command) = self.command.filter(|command| !command.trim().is_empty()) else {
            return Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: "a stdio entry needs a `command`".to_owned(),
            });
        };
        let command = expand(&command, name, "command")?;
        let args = self
            .args
            .iter()
            .map(|arg| expand(arg, name, "args"))
            .collect::<Result<Vec<_>, _>>()?;
        let env = expand_map(self.env, name, "env")?;
        let cwd = self.cwd.filter(|cwd| !cwd.is_empty()).map(PathBuf::from);
        Ok(McpServer {
            transport: McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            },
            timeout,
        })
    }

    fn http(self, name: &str, timeout: Option<Duration>) -> Result<McpServer, ConfigError> {
        if self.command.is_some() {
            return Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: "an HTTP entry cannot also set `command`; remove it or set \
                          `type = \"stdio\"`"
                    .to_owned(),
            });
        }
        let Some(url) = self.url.filter(|url| !url.trim().is_empty()) else {
            return Err(ConfigError::McpServer {
                server: name.to_owned(),
                message: "an HTTP entry needs a `url`".to_owned(),
            });
        };
        let url = expand(&url, name, "url")?;
        let headers = expand_map(self.headers, name, "headers")?;
        Ok(McpServer {
            transport: McpTransport::Http { url, headers },
            timeout,
        })
    }
}

/// Expand `${VAR}` references and `$$` escapes in one configured string.
fn expand(input: &str, server: &str, field: &str) -> Result<String, ConfigError> {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(dollar) = rest.find('$') {
        output.push_str(&rest[..dollar]);
        let after = &rest[dollar + 1..];
        if let Some(literal) = after.strip_prefix('$') {
            output.push('$');
            rest = literal;
        } else if let Some(braced) = after.strip_prefix('{') {
            let Some(close) = braced.find('}') else {
                return Err(ConfigError::McpServer {
                    server: server.to_owned(),
                    message: format!(
                        "unterminated `${{` in `{field}`; write `$${{` for a literal `${{`"
                    ),
                });
            };
            let name = &braced[..close];
            if name.is_empty() {
                return Err(ConfigError::McpServer {
                    server: server.to_owned(),
                    message: format!("empty variable name `${{}}` in `{field}`"),
                });
            }
            let value = env::var(name).map_err(|_| ConfigError::McpServer {
                server: server.to_owned(),
                message: format!(
                    "environment variable `{name}` in `{field}` is not set or is not valid UTF-8"
                ),
            })?;
            output.push_str(&value);
            rest = &braced[close + 1..];
        } else {
            output.push('$');
            rest = after;
        }
    }
    output.push_str(rest);
    Ok(output)
}

fn expand_map(
    values: BTreeMap<String, String>,
    server: &str,
    field: &str,
) -> Result<BTreeMap<String, String>, ConfigError> {
    values
        .into_iter()
        .map(|(key, value)| Ok((key, expand(&value, server, field)?)))
        .collect()
}

fn normalize_kind(kind: &str) -> String {
    match kind.trim().to_ascii_lowercase().as_str() {
        "streamable_http" | "streamable-http" => "http".to_owned(),
        other => other.to_owned(),
    }
}

/// The `[duo]` block, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawDuo {
    enabled: Option<bool>,
    coder_model: Option<String>,
    planner_model: Option<String>,
    max_total_tokens: Option<i64>,
    max_planner_tokens: Option<i64>,
    verification_reserve: Option<i64>,
    decision: RawDecision,
}

/// The `[duo.decision]` block, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawDecision {
    enabled: Option<bool>,
    model: Option<String>,
    allowed_tasks: Option<Vec<String>>,
    max_input_tokens: Option<i64>,
    max_output_tokens: Option<i64>,
    timeout_ms: Option<i64>,
    max_calls_per_goal: Option<i64>,
    max_total_tokens: Option<i64>,
}

impl RawDuo {
    fn into_duo(self, providers: &BTreeMap<String, Provider>) -> Result<DuoConfig, ConfigError> {
        let coder_model = model_reference(
            self.coder_model.as_deref().unwrap_or("inherit"),
            "coder_model",
            true,
            providers,
        )?;
        let planner_model = model_reference(
            self.planner_model.as_deref().unwrap_or("inherit"),
            "planner_model",
            true,
            providers,
        )?;
        let max_total_tokens = to_u32(
            duo_number(self.max_total_tokens, "max_total_tokens", 100_000, 1)?,
            "max_total_tokens",
        )?;
        let max_planner_tokens = to_u32(
            duo_number(self.max_planner_tokens, "max_planner_tokens", 25_000, 0)?,
            "max_planner_tokens",
        )?;
        let verification_reserve = to_u32(
            duo_number(self.verification_reserve, "verification_reserve", 10_000, 0)?,
            "verification_reserve",
        )?;
        if max_planner_tokens > max_total_tokens {
            return Err(ConfigError::Duo {
                message: format!(
                    "max_planner_tokens = {max_planner_tokens} exceeds max_total_tokens = {max_total_tokens}"
                ),
            });
        }
        if verification_reserve > max_total_tokens {
            return Err(ConfigError::Duo {
                message: format!(
                    "verification_reserve = {verification_reserve} exceeds max_total_tokens = {max_total_tokens}"
                ),
            });
        }
        Ok(DuoConfig {
            enabled: self.enabled.unwrap_or(false),
            coder_model,
            planner_model,
            max_total_tokens,
            max_planner_tokens,
            verification_reserve,
            decision: self.decision.into_decision(providers)?,
        })
    }
}

impl RawDecision {
    fn into_decision(
        self,
        providers: &BTreeMap<String, Provider>,
    ) -> Result<DecisionConfig, ConfigError> {
        let defaults = DecisionConfig::default();
        let enabled = self.enabled.unwrap_or(defaults.enabled);
        let model = match self.model {
            Some(model) if model.trim().is_empty() => {
                return Err(ConfigError::Duo {
                    message: "decision.model is empty; name a configured provider reference"
                        .to_owned(),
                });
            }
            Some(model) => Some(model.trim().to_owned()),
            None => None,
        };
        let model = match model {
            Some(model) if enabled => {
                Some(model_reference(&model, "decision.model", false, providers)?)
            }
            None if enabled => {
                return Err(ConfigError::Duo {
                    message: "decision.enabled = true needs decision.model".to_owned(),
                });
            }
            other => other,
        };
        let allowed_tasks = match self.allowed_tasks {
            None => defaults.allowed_tasks,
            Some(values) => {
                let mut allowed: Vec<String> = Vec::with_capacity(values.len());
                for value in values {
                    let normalized = value.trim().to_ascii_lowercase();
                    if !DECISION_TASKS.contains(&normalized.as_str()) {
                        return Err(ConfigError::Duo {
                            message: format!(
                                "decision.allowed_tasks names `{value}`; use {}",
                                DECISION_TASKS
                                    .iter()
                                    .map(|task| format!("\"{task}\""))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        });
                    }
                    if !allowed.contains(&normalized) {
                        allowed.push(normalized);
                    }
                }
                allowed
            }
        };
        Ok(DecisionConfig {
            enabled,
            model,
            allowed_tasks,
            max_input_tokens: to_u32(
                duo_number(self.max_input_tokens, "decision.max_input_tokens", 1500, 1)?,
                "decision.max_input_tokens",
            )?,
            max_output_tokens: to_u32(
                duo_number(self.max_output_tokens, "decision.max_output_tokens", 160, 1)?,
                "decision.max_output_tokens",
            )?,
            timeout_ms: to_u64(
                duo_number(self.timeout_ms, "decision.timeout_ms", 1500, 1)?,
                "decision.timeout_ms",
            )?,
            max_calls_per_goal: to_u32(
                duo_number(
                    self.max_calls_per_goal,
                    "decision.max_calls_per_goal",
                    12,
                    1,
                )?,
                "decision.max_calls_per_goal",
            )?,
            max_total_tokens: to_u32(
                duo_number(self.max_total_tokens, "decision.max_total_tokens", 5000, 1)?,
                "decision.max_total_tokens",
            )?,
        })
    }
}

/// A `[duo]` numeric field: absent takes the default and below-minimum is an
/// explicit error, never a clamp.
fn duo_number(value: Option<i64>, field: &str, default: i64, min: i64) -> Result<i64, ConfigError> {
    let value = value.unwrap_or(default);
    if value < min {
        return Err(ConfigError::Duo {
            message: format!("{field} = {value}; use at least {min}"),
        });
    }
    Ok(value)
}

fn to_u32(value: i64, field: &str) -> Result<u32, ConfigError> {
    u32::try_from(value).map_err(|_| ConfigError::Duo {
        message: format!("{field} = {value} is too large"),
    })
}

fn to_u64(value: i64, field: &str) -> Result<u64, ConfigError> {
    u64::try_from(value).map_err(|_| ConfigError::Duo {
        message: format!("{field} = {value} is out of range"),
    })
}

/// Check a symbolic model reference against the active configuration.
///
/// `"inherit"` is allowed for the peer models only. Every other reference is
/// either `provider:model` or a bare provider profile name, and the provider
/// must resolve from a built-in or a user `[providers.<name>]` block.
fn model_reference(
    value: &str,
    field: &str,
    allow_inherit: bool,
    providers: &BTreeMap<String, Provider>,
) -> Result<String, ConfigError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ConfigError::Duo {
            message: format!("{field} is empty; name a provider reference or \"inherit\""),
        });
    }
    if allow_inherit && value.eq_ignore_ascii_case("inherit") {
        return Ok("inherit".to_owned());
    }
    let (provider, model) = match value.split_once(':') {
        Some((provider, model)) if !provider.trim().is_empty() && !model.trim().is_empty() => {
            (provider.trim(), Some(model.trim()))
        }
        Some(_) => {
            return Err(ConfigError::Duo {
                message: format!(
                    "{field} = {value:?} is not provider:model; name the provider and model"
                ),
            });
        }
        None => (value, None),
    };
    let known = builtin::builtin(provider).is_some() || providers.contains_key(provider);
    if !known {
        return Err(ConfigError::Duo {
            message: format!(
                "{field} = {value:?} refers to unknown provider `{provider}`; configure [providers.{provider}] or use a built-in provider"
            ),
        });
    }
    match model {
        Some(model) => Ok(format!("{provider}:{model}")),
        None => Ok(provider.to_owned()),
    }
}

impl RawPermissions {
    fn into_permissions(self) -> Result<PermissionsConfig, ConfigError> {
        let mode = match self.mode {
            None => None,
            Some(value) => match PermissionMode::parse(&value) {
                Some(mode) => Some(mode),
                None => {
                    return Err(ConfigError::Permissions {
                        message: format!("mode = {value:?}; use \"manual\", \"auto\" or \"yolo\""),
                    });
                }
            },
        };
        Ok(PermissionsConfig { mode })
    }
}

/// Read the workspace-local `.niki/permissions.toml`, if present.
///
/// A missing file yields `None`. A malformed file or an unknown value is an
/// error so the caller can report it visibly and stay on the safe side.
///
/// # Errors
///
/// Returns [`ConfigError::Read`] for a read failure other than absence,
/// [`ConfigError::ParseFile`] for invalid TOML, and
/// [`ConfigError::ProjectPermissions`] for an unknown mode word.
pub fn load_project_permissions(root: &Path) -> Result<Option<ProjectPermissions>, ConfigError> {
    let path = root.join(PROJECT_PERMISSIONS_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(source) if source.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    let raw: RawProjectPermissions =
        toml::from_str(&text).map_err(|source| ConfigError::ParseFile {
            path: path.clone(),
            source,
        })?;
    let mode = match raw.mode {
        None => None,
        Some(value) => match PermissionMode::parse(&value) {
            Some(mode) => Some(mode),
            None => {
                return Err(ConfigError::ProjectPermissions {
                    path,
                    message: format!("mode = {value:?}; use \"manual\", \"auto\" or \"yolo\""),
                });
            }
        },
    };
    Ok(Some(ProjectPermissions {
        mode,
        read_only: raw.read_only.unwrap_or(false),
    }))
}

impl RawConfig {
    fn into_config(self) -> Result<Config, ConfigError> {
        let execution = execution_profile(self.execution.profile.as_deref())?;
        let env_keep = env_keep_list(self.execution.env_keep)?;
        let workspace = self.ui.workspace.into_workspace()?;
        let mut providers = self.models.providers;
        // The README documents `[providers.<name>]`; the reader also accepts
        // `[models.providers.<name>]`. A name present in both resolves to the
        // documented top-level block.
        providers.extend(self.providers);
        let duo = self.duo.into_duo(&providers)?;
        let permissions = self.permissions.into_permissions()?;
        let default_effort = match self.models.effort.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(raw) => match ReasoningEffort::parse_setting(raw) {
                Some(effort) => effort,
                None => {
                    return Err(ConfigError::Models {
                        message: format!(
                            "effort = {raw:?}; use \"low\", \"medium\", \"high\" or \"default\""
                        ),
                    });
                }
            },
        };

        let mut mcp_servers = BTreeMap::new();
        for (name, value) in self.mcp_servers {
            if name.trim().is_empty() {
                return Err(ConfigError::McpServer {
                    server: name,
                    message: "the server name is empty".to_owned(),
                });
            }
            let raw: RawMcpServer = value.try_into().map_err(|source| ConfigError::McpServer {
                server: name.clone(),
                message: source.to_string(),
            })?;
            mcp_servers.insert(name.clone(), raw.into_server(&name)?);
        }

        Ok(Config {
            providers,
            default_model: self.models.default,
            default_effort,
            theme: self.ui.theme,
            motion: self.ui.motion,
            glyphs: self.ui.glyphs,
            effects: Effects {
                welcome: self.ui.welcome,
                progress: self.ui.progress,
                shimmer: self.ui.shimmer,
                title: self.ui.title,
            },
            workspace,
            mcp_servers,
            notify: self.notify,
            status_line: self.status_line,
            keys: self.keys,
            credentials: BTreeMap::new(),
            execution,
            env_keep,
            duo,
            permissions,
        })
    }
}

/// Read `[execution].env_keep`; an empty entry or a duplicate is an error, so
/// an intentional forward is written exactly once and never by accident.
fn env_keep_list(values: Option<Vec<String>>) -> Result<Vec<String>, ConfigError> {
    let Some(values) = values else {
        return Ok(Vec::new());
    };
    let mut kept: Vec<String> = Vec::with_capacity(values.len());
    for value in values {
        let name = value.trim();
        if name.is_empty() {
            return Err(ConfigError::Execution {
                message: "env_keep holds an empty name; name the variable to keep".to_owned(),
            });
        }
        if kept.iter().any(|kept| kept.eq_ignore_ascii_case(name)) {
            return Err(ConfigError::Execution {
                message: format!("env_keep names `{name}` twice; keep a variable once"),
            });
        }
        kept.push(name.to_owned());
    }
    Ok(kept)
}

/// Read `[execution].profile`; an unrecognised value is an error, not a silent
/// downgrade of a profile someone asked for.
fn execution_profile(value: Option<&str>) -> Result<niki_exec::Profile, ConfigError> {
    match value.map(str::trim) {
        None | Some("") => Ok(niki_exec::Profile::Host),
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "host" => Ok(niki_exec::Profile::Host),
            "restricted" | "sandbox" | "sandboxed" => Ok(niki_exec::Profile::Restricted),
            _ => Err(ConfigError::Execution {
                message: format!("unknown profile `{value}`; use \"host\" or \"restricted\""),
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const README_PROVIDER: &str = r#"
[providers.kimi]
display_name = "Kimi"
class_path = "openai:Chat"
base_url = "https://api.moonshot.ai/v1"
api_key_env = "MOONSHOT_API_KEY"
models = ["kimi-k3", "kimi-k2.7-code", "kimi-k2.6"]
"#;

    fn missing_path() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        env::temp_dir().join(format!(
            "niki-config-absent-{}-{nanos}.toml",
            std::process::id()
        ))
    }

    fn provider(class_path: Option<&str>, protocol: Option<&str>) -> Provider {
        Provider {
            class_path: class_path.map(str::to_owned),
            protocol: protocol.map(str::to_owned),
            ..Provider::default()
        }
    }

    #[test]
    fn the_keys_table_keeps_its_chords_and_actions() {
        let config =
            Config::from_str("[keys]\n\"f2\" = \"sessions\"\n\"ctrl+r\" = \"transcript\"\n")
                .expect("config");
        assert_eq!(config.keys.get("f2").map(String::as_str), Some("sessions"));
        assert_eq!(
            config.keys.get("ctrl+r").map(String::as_str),
            Some("transcript")
        );
        assert!(Config::default().keys.is_empty());
    }

    #[test]
    fn readme_provider_block_parses() -> Result<(), ConfigError> {
        let config = Config::from_str(README_PROVIDER)?;
        let expected = Provider {
            display_name: Some("Kimi".to_owned()),
            class_path: Some("openai:Chat".to_owned()),
            base_url: Some("https://api.moonshot.ai/v1".to_owned()),
            api_key_env: Some("MOONSHOT_API_KEY".to_owned()),
            models: vec![
                "kimi-k3".to_owned(),
                "kimi-k2.7-code".to_owned(),
                "kimi-k2.6".to_owned(),
            ],
            protocol: None,
            keyless: None,
            api_key: None,
        };
        assert_eq!(config.providers.get("kimi"), Some(&expected));
        assert_eq!(config.providers.len(), 1);
        assert_eq!(config.default_model, None);
        assert_eq!(config.theme, None);
        Ok(())
    }

    #[test]
    fn unknown_keys_are_ignored() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
top_level_mystery = 7

[providers.kimi]
display_name = "Kimi"
short_name = "Kimi"
params = { temperature = 0 }
models = ["kimi-k3"]

[models]
default = "kimi:kimi-k3"
mystery = true

[ui]
theme = "niki"
unknown = "value"

[not_a_known_table]
anything = "goes"
"#,
        )?;
        let provider = config.providers.get("kimi");
        assert_eq!(
            provider.and_then(|provider| provider.display_name.as_deref()),
            Some("Kimi")
        );
        assert_eq!(config.default_model.as_deref(), Some("kimi:kimi-k3"));
        assert_eq!(config.theme.as_deref(), Some("niki"));
        Ok(())
    }

    #[test]
    fn the_models_effort_setting_parses_and_clears() -> Result<(), ConfigError> {
        let config = Config::from_str("[models]\neffort = \"high\"\n")?;
        assert_eq!(config.default_effort, Some(ReasoningEffort::High));
        let cleared = Config::from_str("[models]\neffort = \"default\"\n")?;
        assert_eq!(cleared.default_effort, None);
        let absent = Config::from_str("[models]\ndefault = \"mock:model\"\n")?;
        assert_eq!(absent.default_effort, None);
        assert_eq!(
            ReasoningEffort::parse_setting(" Medium "),
            Some(Some(ReasoningEffort::Medium))
        );
        assert_eq!(ReasoningEffort::parse_setting("auto"), Some(None));
        assert_eq!(ReasoningEffort::parse_setting("ultra"), None);
        Ok(())
    }

    #[test]
    fn an_unknown_models_effort_names_the_accepted_values() {
        let error = Config::from_str("[models]\neffort = \"extreme\"\n").err();
        let message = error.map(|error| error.to_string()).unwrap_or_default();
        assert!(message.contains("effort = \"extreme\""), "{message}");
        assert!(message.contains("\"high\""), "{message}");
        assert!(message.contains("\"default\""), "{message}");
    }

    #[test]
    fn the_ui_block_carries_motion_and_effect_switches() -> Result<(), ConfigError> {
        let config =
            Config::from_str("[ui]\nmotion = \"reduced\"\nwelcome = false\nshimmer = false\n")?;
        assert_eq!(config.motion.as_deref(), Some("reduced"));
        assert_eq!(config.glyphs, None);
        assert_eq!(
            config.effects,
            Effects {
                welcome: Some(false),
                progress: None,
                shimmer: Some(false),
                title: None,
            }
        );

        let plain = Config::from_str("[ui]\ntheme = \"mono\"\n")?;
        assert_eq!(plain.motion, None);
        assert_eq!(plain.effects, Effects::default());
        Ok(())
    }

    #[test]
    fn every_ui_setting_written_by_the_app_reads_back() -> Result<(), ConfigError> {
        let mut text = String::new();
        for (key, value) in [
            ("theme", "\"mono\""),
            ("motion", "\"reduced\""),
            ("glyphs", "\"ascii\""),
            ("welcome", "false"),
            ("progress", "false"),
            ("shimmer", "false"),
            ("title", "false"),
        ] {
            text = crate::edit::set_ui(&text, key, value);
        }
        let config = Config::from_str(&text)?;
        assert_eq!(config.theme.as_deref(), Some("mono"));
        assert_eq!(config.motion.as_deref(), Some("reduced"));
        assert_eq!(config.glyphs.as_deref(), Some("ascii"));
        assert_eq!(
            config.effects,
            Effects {
                welcome: Some(false),
                progress: Some(false),
                shimmer: Some(false),
                title: Some(false),
            }
        );
        Ok(())
    }

    #[test]
    fn the_workspace_block_carries_layout_preferences() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[ui]
theme = "mono"

[ui.workspace]
mode = "Workspace"
left_width = 30
right_width_percent = 40
bottom_height = 10
max_conversation_width = 120
restore_layout = false
watch_documents = true
max_live_sessions = 2
image_protocol = "Auto"
"#,
        )?;
        assert_eq!(config.theme.as_deref(), Some("mono"));
        assert_eq!(
            config.workspace,
            UiWorkspace {
                mode: Some("workspace".to_owned()),
                left_width: Some(30),
                right_width_percent: Some(40),
                bottom_height: Some(10),
                max_conversation_width: Some(120),
                restore_layout: Some(false),
                watch_documents: Some(true),
                max_live_sessions: Some(2),
                image_protocol: Some("auto".to_owned()),
            }
        );
        assert_eq!(Config::default().workspace, UiWorkspace::default());
        Ok(())
    }

    #[test]
    fn a_bad_workspace_value_names_its_field() {
        for (text, field) in [
            ("[ui.workspace]\nmode = \"windowed\"\n", "mode"),
            ("[ui.workspace]\nleft_width = 99\n", "left_width"),
            (
                "[ui.workspace]\nright_width_percent = 5\n",
                "right_width_percent",
            ),
            ("[ui.workspace]\nbottom_height = 2\n", "bottom_height"),
            (
                "[ui.workspace]\nmax_conversation_width = 0\n",
                "max_conversation_width",
            ),
            (
                "[ui.workspace]\nmax_live_sessions = 9\n",
                "max_live_sessions",
            ),
            (
                "[ui.workspace]\nimage_protocol = \"hologram\"\n",
                "image_protocol",
            ),
        ] {
            match Config::from_str(text) {
                Err(ConfigError::UiWorkspace { message }) => {
                    assert!(message.contains(field), "{field}: {message}");
                }
                other => panic!("{text:?} should fail naming {field}, got {other:?}"),
            }
        }
    }

    #[test]
    fn every_workspace_setting_written_by_the_app_reads_back() -> Result<(), ConfigError> {
        let mut text = String::new();
        for (key, value) in [
            ("mode", "\"workspace\""),
            ("left_width", "30"),
            ("right_width_percent", "40"),
            ("bottom_height", "10"),
            ("restore_layout", "false"),
        ] {
            text = crate::edit::set_ui_workspace(&text, key, value);
        }
        let config = Config::from_str(&text)?;
        assert_eq!(config.workspace.mode.as_deref(), Some("workspace"));
        assert_eq!(config.workspace.left_width, Some(30));
        assert_eq!(config.workspace.right_width_percent, Some(40));
        assert_eq!(config.workspace.bottom_height, Some(10));
        assert_eq!(config.workspace.restore_layout, Some(false));
        Ok(())
    }

    #[test]
    fn models_providers_table_is_read_and_top_level_wins() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[models.providers.legacy]
class_path = "openai:Chat"

[models.providers.shared]
display_name = "Read from the models table"

[providers.shared]
display_name = "Read from the providers table"
"#,
        )?;
        assert!(config.providers.contains_key("legacy"));
        assert_eq!(
            config
                .providers
                .get("shared")
                .and_then(|provider| provider.display_name.as_deref()),
            Some("Read from the providers table")
        );
        Ok(())
    }

    #[test]
    fn stdio_mcp_servers_parse() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[mcp_servers.fs]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
env = { LOG_LEVEL = "debug" }
cwd = "/tmp/work"
"#,
        )?;
        let server = config.mcp_servers.get("fs").expect("fs");
        let McpTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } = &server.transport
        else {
            panic!("expected stdio, got {:?}", server.transport);
        };
        assert_eq!(command, "npx");
        assert_eq!(args.len(), 3);
        assert_eq!(env.get("LOG_LEVEL").map(String::as_str), Some("debug"));
        assert_eq!(cwd.as_deref(), Some(Path::new("/tmp/work")));
        Ok(())
    }

    #[test]
    fn http_mcp_servers_parse_and_a_url_selects_the_transport() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[mcp_servers.docs]
url = "https://example.com/mcp"
headers = { Authorization = "Bearer token" }
"#,
        )?;
        let server = config.mcp_servers.get("docs").expect("docs");
        let McpTransport::Http { url, headers } = &server.transport else {
            panic!("expected http, got {:?}", server.transport);
        };
        assert_eq!(url, "https://example.com/mcp");
        assert_eq!(
            headers.get("Authorization").map(String::as_str),
            Some("Bearer token")
        );
        Ok(())
    }

    #[test]
    fn a_notify_block_parses_and_args_are_optional() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[notify]
program = "/usr/local/bin/notify-turn"
args = ["--title", "Niki"]
"#,
        )?;
        assert_eq!(
            config.notify.program.as_deref(),
            Some("/usr/local/bin/notify-turn")
        );
        assert_eq!(config.notify.args, vec!["--title", "Niki"]);

        let without_args = Config::from_str("[notify]\nprogram = \"notify\"\n")?;
        assert!(without_args.notify.args.is_empty());

        let absent = Config::from_str("")?;
        assert_eq!(absent.notify, Notify::default());
        assert_eq!(absent.notify.program, None);
        Ok(())
    }

    #[test]
    fn a_status_line_block_parses_and_args_are_optional() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[status_line]
program = "/usr/local/bin/niki-footer"
args = ["--short"]
"#,
        )?;
        assert_eq!(
            config.status_line.program.as_deref(),
            Some("/usr/local/bin/niki-footer")
        );
        assert_eq!(config.status_line.args, vec!["--short"]);

        let without_args = Config::from_str("[status_line]\nprogram = \"footer\"\n")?;
        assert!(without_args.status_line.args.is_empty());

        let absent = Config::from_str("")?;
        assert_eq!(absent.status_line, StatusLine::default());
        assert_eq!(absent.status_line.program, None);
        Ok(())
    }

    #[test]
    fn an_mcp_entry_with_no_transport_is_an_error_naming_the_server() {
        let error = Config::from_str("[mcp_servers.broken]\nargs = [\"x\"]\n").expect_err("error");
        assert!(matches!(error, ConfigError::McpServer { ref server, .. } if server == "broken"));
        let text = error.to_string();
        assert!(text.contains("broken"), "{text}");
        assert!(text.contains("command"), "{text}");
    }

    #[test]
    fn an_mcp_entry_with_the_wrong_field_type_names_the_server() {
        let error = Config::from_str("[mcp_servers.broken]\ncommand = \"x\"\nargs = 3\n")
            .expect_err("error");
        assert!(matches!(error, ConfigError::McpServer { ref server, .. } if server == "broken"));
        assert!(error.to_string().contains("broken"), "{error}");
    }

    #[test]
    fn an_mcp_entry_cannot_set_both_command_and_url() {
        let error = Config::from_str(
            "[mcp_servers.broken]\ncommand = \"x\"\nurl = \"https://example.com/mcp\"\n",
        )
        .expect_err("error");
        assert!(matches!(error, ConfigError::McpServer { ref server, .. } if server == "broken"));
    }

    #[test]
    fn an_explicit_mcp_type_overrides_the_field_inference() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[mcp_servers.remote]
type = "streamable_http"
url = "https://example.com/mcp"

[mcp_servers.local]
type = "stdio"
command = "server"
"#,
        )?;
        assert!(matches!(
            config.mcp_servers["remote"].transport,
            McpTransport::Http { .. }
        ));
        assert!(matches!(
            config.mcp_servers["local"].transport,
            McpTransport::Stdio { .. }
        ));
        Ok(())
    }

    #[test]
    fn mcp_values_expand_environment_variables_in_every_place() -> Result<(), ConfigError> {
        let path = env::var("PATH").expect("PATH is set for the test process");
        let config = Config::from_str(
            r#"
[mcp_servers.local]
command = "${PATH}"
args = ["--root=${PATH}"]
env = { ROOT = "${PATH}" }

[mcp_servers.remote]
url = "https://example.com/${PATH}"
headers = { Authorization = "Bearer ${PATH}" }
"#,
        )?;
        let McpTransport::Stdio {
            command, args, env, ..
        } = &config.mcp_servers["local"].transport
        else {
            panic!("expected stdio");
        };
        assert_eq!(command, &path);
        let root_arg = format!("--root={path}");
        assert_eq!(
            args.iter().map(String::as_str).collect::<Vec<_>>(),
            vec![root_arg.as_str()]
        );
        assert_eq!(env.get("ROOT"), Some(&path));

        let McpTransport::Http { url, headers } = &config.mcp_servers["remote"].transport else {
            panic!("expected http");
        };
        assert_eq!(url, &format!("https://example.com/{path}"));
        assert_eq!(
            headers.get("Authorization"),
            Some(&format!("Bearer {path}"))
        );
        Ok(())
    }

    #[test]
    fn a_double_dollar_is_one_literal_dollar() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[mcp_servers.local]
command = "server"
args = ["price=$$5", "literal=$${NOT_A_VARIABLE}", "tail=$$"]
"#,
        )?;
        let McpTransport::Stdio { args, .. } = &config.mcp_servers["local"].transport else {
            panic!("expected stdio");
        };
        assert_eq!(
            args.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["price=$5", "literal=${NOT_A_VARIABLE}", "tail=$"]
        );
        Ok(())
    }

    #[test]
    fn an_unset_variable_is_an_error_naming_the_server_and_variable() {
        let error = Config::from_str(
            r#"
[mcp_servers.tokened]
url = "https://example.com/${NIKI_CONFIG_TEST_SURELY_UNSET}"
"#,
        )
        .expect_err("an unset variable");
        assert!(
            matches!(error, ConfigError::McpServer { ref server, .. } if server == "tokened"),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(text.contains("tokened"), "{text}");
        assert!(text.contains("NIKI_CONFIG_TEST_SURELY_UNSET"), "{text}");
    }

    #[test]
    fn an_unterminated_reference_is_an_error_naming_the_server() {
        let error = Config::from_str("[mcp_servers.broken]\ncommand = \"${PATH\"\n")
            .expect_err("an unterminated reference");
        assert!(
            matches!(error, ConfigError::McpServer { ref server, .. } if server == "broken"),
            "{error:?}"
        );
        assert!(error.to_string().contains("unterminated"), "{error}");
    }

    #[test]
    fn an_mcp_timeout_must_be_a_positive_number_of_seconds() {
        for value in ["0", "-1", "-30"] {
            let error = Config::from_str(&format!(
                "[mcp_servers.slow]\ncommand = \"server\"\ntimeout = {value}\n"
            ))
            .expect_err("a non-positive timeout");
            assert!(
                matches!(error, ConfigError::McpServer { ref server, .. } if server == "slow"),
                "{error:?}"
            );
            assert!(error.to_string().contains("timeout"), "{error}");
        }
    }

    #[test]
    fn an_mcp_timeout_is_optional_and_read_in_seconds() -> Result<(), ConfigError> {
        let config = Config::from_str("[mcp_servers.slow]\ncommand = \"server\"\ntimeout = 30\n")?;
        assert_eq!(
            config.mcp_servers["slow"].timeout,
            Some(Duration::from_secs(30))
        );

        let absent = Config::from_str("[mcp_servers.slow]\ncommand = \"server\"\n")?;
        assert_eq!(absent.mcp_servers["slow"].timeout, None);
        Ok(())
    }

    #[test]
    fn a_missing_file_is_the_default_config() -> Result<(), ConfigError> {
        let config = Config::load(&missing_path())?;
        assert_eq!(config, Config::default());
        Ok(())
    }

    #[test]
    fn malformed_toml_is_an_error() {
        let error = Config::from_str("providers = [").err();
        assert!(matches!(error, Some(ConfigError::Parse(_))));

        let wrong_type = Config::from_str("models = 3").err();
        assert!(matches!(wrong_type, Some(ConfigError::Parse(_))));
    }

    #[test]
    fn protocol_is_inferred_from_class_path() {
        assert_eq!(
            provider(Some("openai:Chat"), None).protocol(),
            Protocol::OpenAi
        );
        assert_eq!(
            provider(Some("anthropic:Chat"), None).protocol(),
            Protocol::Anthropic
        );
        assert_eq!(provider(None, None).protocol(), Protocol::OpenAi);
        assert_eq!(
            provider(Some("custom:Client"), None).protocol(),
            Protocol::OpenAi
        );
    }

    #[test]
    fn an_explicit_protocol_key_overrides_the_class_path() {
        assert_eq!(
            provider(Some("openai:Chat"), Some("anthropic")).protocol(),
            Protocol::Anthropic
        );
        assert_eq!(
            provider(Some("anthropic:Chat"), Some("openai")).protocol(),
            Protocol::OpenAi
        );
        assert_eq!(
            provider(Some("openai:Chat"), Some("nonsense")).protocol(),
            Protocol::OpenAi
        );
    }

    #[test]
    fn a_builtin_provider_resolves_without_a_block() -> Result<(), ConfigError> {
        let config = Config::from_str("[models]\ndefault = \"anthropic:claude\"\n")?;
        let provider = config.provider("anthropic").expect("built-in");
        assert_eq!(
            provider.base_url.as_deref(),
            Some("https://api.anthropic.com")
        );
        assert_eq!(provider.api_key_env.as_deref(), Some("ANTHROPIC_API_KEY"));
        assert_eq!(provider.protocol(), Protocol::Anthropic);
        assert!(!provider.keyless());
        Ok(())
    }

    #[test]
    fn a_local_builtin_needs_no_credential() -> Result<(), ConfigError> {
        let config = Config::from_str("")?;
        let provider = config.provider("ollama").expect("built-in");
        assert!(provider.keyless());
        assert_eq!(
            provider.base_url.as_deref(),
            Some("http://localhost:11434/v1")
        );
        Ok(())
    }

    #[test]
    fn a_user_block_overrides_fields_and_inherits_the_rest() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[providers.anthropic]
base_url = "https://gateway.example.com/anthropic"
models = ["claude-custom"]
"#,
        )?;
        let provider = config.provider("anthropic").expect("merged");
        assert_eq!(
            provider.base_url.as_deref(),
            Some("https://gateway.example.com/anthropic")
        );
        assert_eq!(provider.api_key_env.as_deref(), Some("ANTHROPIC_API_KEY"));
        assert_eq!(provider.models, vec!["claude-custom".to_owned()]);
        assert_eq!(provider.protocol(), Protocol::Anthropic);
        Ok(())
    }

    #[test]
    fn an_unknown_provider_resolves_to_nothing() -> Result<(), ConfigError> {
        let config = Config::from_str("")?;
        assert_eq!(config.provider("nope"), None);
        assert!(config.provider_names().contains(&"anthropic".to_owned()));
        assert!(config.provider_names().contains(&"ollama".to_owned()));
        Ok(())
    }

    #[test]
    fn config_home_prefers_niki_home_then_home() {
        assert_eq!(
            resolve_config_home(Some("/tmp/niki".into()), Some("/home/user".into())),
            PathBuf::from("/tmp/niki")
        );
        assert_eq!(
            resolve_config_home(None, Some("/home/user".into())),
            PathBuf::from("/home/user/.niki")
        );
        assert_eq!(
            resolve_config_home(Some("".into()), Some("/home/user".into())),
            PathBuf::from("/home/user/.niki")
        );
        assert_eq!(resolve_config_home(None, None), PathBuf::from(".niki"));
    }

    #[test]
    fn debug_names_the_key_variable_without_its_value() {
        let provider = Provider {
            api_key_env: Some("NIKI_TEST_SURELY_UNSET_API_KEY".to_owned()),
            ..Provider::default()
        };
        let output = format!("{provider:?}");
        assert!(output.contains("NIKI_TEST_SURELY_UNSET_API_KEY"));
        assert!(output.contains("api_key_env_set: false"));
        assert!(!output.contains("sk-"));

        let set = Provider {
            api_key_env: Some("PATH".to_owned()),
            ..Provider::default()
        };
        if let Ok(path) = env::var("PATH") {
            let output = format!("{set:?}");
            assert!(output.contains("api_key_env_set: true"));
            assert!(!output.contains(&path));
        }
    }

    #[test]
    fn the_execution_profile_is_read_and_a_typo_is_refused() -> Result<(), ConfigError> {
        assert_eq!(Config::from_str("")?.execution, niki_exec::Profile::Host);
        assert_eq!(
            Config::from_str("[execution]\nprofile = \"restricted\"\n")?.execution,
            niki_exec::Profile::Restricted
        );
        // The same words the shell builder accepts, through the usual path.
        assert_eq!(
            Config::from_str("[execution]\nprofile = \" Sandbox \"\n")?.execution,
            niki_exec::Profile::Restricted
        );
        let error = Config::from_str("[execution]\nprofile = \"restrictd\"\n")
            .expect_err("an unknown profile is not a silent host run");
        assert!(error.to_string().contains("[execution].profile"), "{error}");
        assert!(error.to_string().contains("restrictd"), "{error}");
        Ok(())
    }

    #[test]
    fn env_keep_is_read_trimmed_and_unique_but_empty_or_duplicate_names_are_refused()
    -> Result<(), ConfigError> {
        let kept =
            Config::from_str("[execution]\nenv_keep = [\" NIKI_TEST_KEEP \", \"CI\"]\n")?.env_keep;
        assert_eq!(kept, vec!["NIKI_TEST_KEEP", "CI"]);

        assert!(Config::from_str("")?.env_keep.is_empty());
        assert!(
            Config::from_str("[execution]\nenv_keep = []\n")?
                .env_keep
                .is_empty()
        );

        let empty = Config::from_str("[execution]\nenv_keep = [\" \"]\n")
            .expect_err("an empty name is not a forward");
        assert!(empty.to_string().contains("[execution]"), "{empty}");
        assert!(empty.to_string().contains("env_keep"), "{empty}");

        let duplicate = Config::from_str("[execution]\nenv_keep = [\"CI\", \"ci\"]\n")
            .expect_err("a name kept twice is written by accident");
        assert!(duplicate.to_string().contains("env_keep"), "{duplicate}");
        Ok(())
    }

    #[test]
    fn debug_of_a_config_does_not_leak_a_key() {
        let mut config = Config::default();
        config.providers.insert(
            "kimi".to_owned(),
            Provider {
                api_key_env: Some("PATH".to_owned()),
                ..Provider::default()
            },
        );
        let output = format!("{config:?}");
        if let Ok(path) = env::var("PATH") {
            assert!(!output.contains(&path));
        }
    }

    #[test]
    fn duo_defaults_are_opt_in_and_old_configs_stay_valid() -> Result<(), ConfigError> {
        let config = Config::from_str(README_PROVIDER)?;
        assert_eq!(config.duo, DuoConfig::default());
        assert!(!config.duo.enabled);
        assert!(!config.duo.decision.enabled);
        assert_eq!(config.duo.coder_model, "inherit");
        assert_eq!(config.duo.planner_model, "inherit");
        assert_eq!(config.duo.max_total_tokens, 100_000);
        assert_eq!(config.duo.max_planner_tokens, 25_000);
        assert_eq!(config.duo.verification_reserve, 10_000);
        assert_eq!(config.duo.decision.allowed_tasks, DECISION_TASKS);
        assert_eq!(config.duo.decision.max_input_tokens, 1500);
        assert_eq!(config.duo.decision.max_output_tokens, 160);
        assert_eq!(config.duo.decision.timeout_ms, 1500);
        assert_eq!(config.duo.decision.max_calls_per_goal, 12);
        assert_eq!(config.duo.decision.max_total_tokens, 5000);
        Ok(())
    }

    #[test]
    fn duo_block_parses_limits_and_decision_shape() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[duo]
enabled = true
coder_model = "groq:llama-3.3-70b"
planner_model = "inherit"
max_total_tokens = 50000
max_planner_tokens = 12000
verification_reserve = 5000

[duo.decision]
enabled = true
model = "groq:llama-3.3-70b"
allowed_tasks = ["rank_evidence", "Classify_Question", "rank_evidence"]
max_input_tokens = 800
max_output_tokens = 120
timeout_ms = 900
max_calls_per_goal = 6
max_total_tokens = 2000
"#,
        )?;
        assert!(config.duo.enabled);
        assert_eq!(config.duo.coder_model, "groq:llama-3.3-70b");
        assert_eq!(config.duo.planner_model, "inherit");
        assert_eq!(config.duo.max_total_tokens, 50_000);
        assert_eq!(config.duo.max_planner_tokens, 12_000);
        assert_eq!(config.duo.verification_reserve, 5_000);
        let decision = &config.duo.decision;
        assert!(decision.enabled);
        assert_eq!(decision.model.as_deref(), Some("groq:llama-3.3-70b"));
        assert_eq!(
            decision.allowed_tasks,
            ["rank_evidence", "classify_question"]
        );
        assert_eq!(decision.max_input_tokens, 800);
        assert_eq!(decision.max_output_tokens, 120);
        assert_eq!(decision.timeout_ms, 900);
        assert_eq!(decision.max_calls_per_goal, 6);
        assert_eq!(decision.max_total_tokens, 2000);
        Ok(())
    }

    #[test]
    fn a_disabled_decision_placeholder_loads_but_enabling_requires_a_real_reference()
    -> Result<(), ConfigError> {
        let placeholder = r#"
[duo.decision]
enabled = false
model = "configured-decision-model"
"#;
        let config = Config::from_str(placeholder)?;
        assert!(!config.duo.decision.enabled);
        assert_eq!(
            config.duo.decision.model.as_deref(),
            Some("configured-decision-model")
        );

        let enabled = placeholder.replace("enabled = false", "enabled = true");
        let error = Config::from_str(&enabled).expect_err("enabling needs a real provider");
        assert!(error.to_string().contains("[duo]"), "{error}");
        assert!(error.to_string().contains("decision.model"), "{error}");
        assert!(error.to_string().contains("unknown provider"), "{error}");
        Ok(())
    }

    #[test]
    fn duo_model_references_validate_against_user_providers() -> Result<(), ConfigError> {
        let config = Config::from_str(
            r#"
[providers.local]
base_url = "http://127.0.0.1:11434/v1"
models = ["qwen"]

[duo]
enabled = true
coder_model = "local:qwen"
planner_model = "local"

[duo.decision]
enabled = true
model = "local:qwen"
"#,
        )?;
        assert_eq!(config.duo.coder_model, "local:qwen");
        assert_eq!(config.duo.planner_model, "local");
        assert_eq!(config.duo.decision.model.as_deref(), Some("local:qwen"));

        let unknown = Config::from_str(
            r#"
[duo]
planner_model = "ghost:model"
"#,
        )
        .expect_err("an unknown provider is refused");
        assert!(unknown.to_string().contains("planner_model"), "{unknown}");
        assert!(
            unknown.to_string().contains("unknown provider"),
            "{unknown}"
        );
        Ok(())
    }

    #[test]
    fn duo_invalid_limits_and_tasks_are_refused() {
        let overshare = Config::from_str(
            r#"
[duo]
max_total_tokens = 1000
max_planner_tokens = 2000
"#,
        )
        .expect_err("the planner cannot hold more than the combined allowance");
        assert!(
            overshare.to_string().contains("max_planner_tokens"),
            "{overshare}"
        );

        let reserve = Config::from_str(
            r#"
[duo]
max_total_tokens = 1000
max_planner_tokens = 0
verification_reserve = 2000
"#,
        )
        .expect_err("the reserve cannot exceed the combined allowance");
        assert!(
            reserve.to_string().contains("verification_reserve"),
            "{reserve}"
        );

        let task = Config::from_str(
            r#"
[duo.decision]
allowed_tasks = ["decide_everything"]
"#,
        )
        .expect_err("an unknown task is refused");
        assert!(task.to_string().contains("allowed_tasks"), "{task}");
        assert!(task.to_string().contains("decide_everything"), "{task}");

        let missing_model =
            Config::from_str("[duo.decision]\nenabled = true\n").expect_err("needs a model");
        assert!(
            missing_model.to_string().contains("decision.model"),
            "{missing_model}"
        );

        let empty_model = Config::from_str("[duo.decision]\nmodel = \"  \"\n")
            .expect_err("an empty model is refused");
        assert!(
            empty_model.to_string().contains("decision.model"),
            "{empty_model}"
        );

        let timeout = Config::from_str("[duo.decision]\ntimeout_ms = 0\n")
            .expect_err("a zero timeout is refused");
        assert!(
            timeout.to_string().contains("decision.timeout_ms"),
            "{timeout}"
        );

        let negative = Config::from_str("[duo]\nmax_total_tokens = -1\n")
            .expect_err("a negative allowance is refused");
        assert!(
            negative.to_string().contains("max_total_tokens"),
            "{negative}"
        );
    }

    #[test]
    fn permissions_default_to_no_cap_and_validate_mode_words() -> Result<(), ConfigError> {
        assert_eq!(Config::default().permissions.mode, None);
        let missing = Config::load(
            &tempfile::tempdir()
                .expect("tempdir")
                .path()
                .join("absent.toml"),
        )?;
        assert_eq!(missing.permissions.mode, None);

        let manual = Config::from_str("[permissions]\nmode = \"manual\"\n")?;
        assert_eq!(manual.permissions.mode, Some(PermissionMode::Manual));
        let auto = Config::from_str("[permissions]\nmode = \" AUTO \"\n")?;
        assert_eq!(auto.permissions.mode, Some(PermissionMode::Auto));

        let malformed =
            Config::from_str("[permissions]\nmode = \"administrator\"\n").expect_err("bad mode");
        assert!(
            malformed.to_string().contains("[permissions]"),
            "{malformed}"
        );
        assert!(
            malformed.to_string().contains("administrator"),
            "{malformed}"
        );
        Ok(())
    }

    #[test]
    fn project_permissions_parse_or_fail_visibly() -> Result<(), ConfigError> {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(load_project_permissions(dir.path())?, None);

        std::fs::create_dir_all(dir.path().join(".niki")).expect("mkdir");
        std::fs::write(
            dir.path().join(PROJECT_PERMISSIONS_FILE),
            "mode = \"manual\"\nread_only = true\n",
        )
        .expect("write");
        let parsed = load_project_permissions(dir.path())?.expect("present");
        assert_eq!(parsed.mode, Some(PermissionMode::Manual));
        assert!(parsed.read_only);

        std::fs::write(
            dir.path().join(PROJECT_PERMISSIONS_FILE),
            "mode = \"yolo\"\nextra = true\n",
        )
        .expect("write");
        let unknown = load_project_permissions(dir.path()).expect_err("unknown key");
        assert!(
            unknown.to_string().contains("permissions.toml"),
            "{unknown}"
        );

        std::fs::write(
            dir.path().join(PROJECT_PERMISSIONS_FILE),
            "mode = \"root\"\n",
        )
        .expect("write");
        let invalid = load_project_permissions(dir.path()).expect_err("bad mode");
        assert!(invalid.to_string().contains("mode = \"root\""), "{invalid}");
        Ok(())
    }
}
