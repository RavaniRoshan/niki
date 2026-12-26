//! `niki` — the Rust entry point.
//!
//! With `-n` it runs one prompt headlessly, reading `config.toml`. With `--acp`
//! it serves an editor over stdin/stdout on that same agent, provider and
//! workspace. `doctor` prints a read-only diagnosis of the install, and
//! `sessions` finds, copies and archives saved sessions so a headless user can
//! work without the app. Without any of them it opens the full-screen app.

#[path = "../doctor.rs"]
mod doctor;
#[path = "../mcp.rs"]
mod mcp;
#[path = "../sessions.rs"]
mod sessions;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use niki_agent::{
    Agent, AgentConfig, AgentEvent, AllowList, CancelHandle, Mode, RunOutcome, WriteAccess,
};
use niki_config::instructions::Instructions;
use niki_config::trust::{ProjectTrust, TrustStore};
use niki_config::{Config, McpTransport, Protocol, config_home};
use niki_hooks::{Event, HookRunner, Hooks, Loaded, Notify};
use niki_mcp::{ToolBridge, ToolSet};
use niki_provider::{
    AnthropicProvider, ChatRequest, Image, MAX_IMAGES, Message, OpenAiProvider, Provider,
    RetryPolicy, StopKind, StopReason, StreamEvent,
};
use niki_render::DiffTheme;
use niki_session::{SessionId, SessionStore};
use niki_skills::SkillCatalog;
use niki_subagents::{GRAPH_TOOL_NAME, SubagentTool, TOOL_NAME};
use niki_tools::{Registry, ToolContext};
use niki_tui_live::decision_model::{DecisionError, DecisionModel, DecisionRequest};
use niki_tui_live::{
    App, HostEvent, McpServerInfo, ModelPicker, SessionFactory, SessionInfo, SessionParts,
    SessionSeed, SessionSupervisor, WorkerHandle, diff_source, run_supervised,
};
use niki_tui_themes::{Effects, GlyphMode, Motion, palette_or_default};
use serde_json::json;

const USAGE: &str = "\
niki — Niki agent (Rust)

USAGE:
    niki -n <PROMPT> [options]   run one prompt and exit
    niki --acp [options]         serve an editor over stdin/stdout
    niki doctor [options]         diagnose the install
    niki sessions list [options]  list saved sessions
    niki sessions fork <ID>       copy a session under a new id
    niki sessions archive <ID>    hide a session from the default list
    niki preview <URL>            read a local page's structure without a window
    niki preview <URL> --screenshot <PATH>
                                  save a PNG of the page or one element
    niki preview --compare <A> <B>
                                  compare two captured PNGs by size and bytes
    niki trust [options]          allow this workspace's hooks, skills and files
    niki untrust [options]        withdraw that permission
    niki update [--check]         install the newest release over this binary
    niki mcp list|add|remove      manage the MCP servers in config.toml
    niki [options]                open the full-screen app

COMMANDS:
    doctor                Read-only self-diagnosis; exit 0 when the install is usable
    sessions list         List saved sessions, newest first; --json prints an array
    sessions fork <ID>    Copy a session's messages into a new one; prints its id
    sessions archive <ID> Mark a session archived; --undo restores it
    preview <URL>         Open a page in a headless browser and print its title,
                          headings, controls, text and console errors; --json
                          prints the full capture object. --screenshot <PATH>
                          saves a PNG instead (viewport, or --selector <CSS>)
    preview --compare <A> <B>
                          Compare two captured PNGs: identical, differ or
                          unmatched, with both sizes and byte counts
    trust                 Allow this workspace's hooks, skills and instruction files
    untrust               Withdraw the grant this workspace holds
    update                Download, verify and install the newest release
    mcp                   List, add and remove MCP servers; `niki mcp --help`

OPTIONS:
    -n, --prompt <TEXT>   Prompt to run headlessly; without it the app opens
    --model <PROVIDER:MODEL>
                          Model to use; defaults to [models].default in config
    --config <PATH>       Config file (default: $NIKI_HOME/config.toml, else
                          ~/.niki/config.toml)
    --root <PATH>         Workspace root (default: the current directory)
    --mode <MODE>         manual, auto or yolo (default: auto; use manual to
                          ask before each action)
    --effort <LEVEL>      low, medium, high or default (overrides
                          [models].effort; providers that support it reason
                          longer at higher levels)
    --allow <SPEC>        Comma-separated shell allow-list of exact commands, e.g.
                          \"cargo test --workspace --locked\"
    --read-only           Refuse the file tools' writes in every mode; shell
                          still follows --mode and --allow
    --sandbox <PROFILE>   Where shell commands run: host (default) or restricted
                          (Linux bubblewrap, shell tool only: workspace
                          writable, no network); overrides [execution].profile
    --max-steps <N>       Model turns allowed (default: 40)
    --image <PATH>        Attach an image to the -n prompt; repeat for more
    --system <TEXT>       Override the system prompt
    --system-file <PATH>  Override the system prompt with a file's text
    --quiet               Do not report tool calls on stderr
    --output-format <text|json|jsonl>
                          text streams the answer (default); json prints one
                          object with the answer, steps, tool calls, usage, the
                          session totals and a context audit; jsonl writes one
                          JSON object per event, one per line
    --output <FORMAT>     Alias for --output-format
    --resume <ID|last>    Continue a saved session by id, or the newest one
    --continue            Continue the newest session for this workspace
    --ephemeral           -n: save no session for this run
    --json                sessions: list as an array, fork as one object; preview:
                          the full capture as one JSON object
    --screenshot <PATH>   preview: write a PNG of the viewport (or --selector)
    --selector <CSS>      preview --screenshot: capture this element's box
    --compare <A> <B>     preview: compare two PNGs by size and bytes
    --all                 sessions list: include archived sessions
    --undo                sessions archive: restore the session instead
    --list                trust: print every trusted workspace
    --check               update: report what is available and install nothing
    --root <PATH>         trust/untrust: the workspace (default: the current
                          directory)
    --version             Print the version line
    --help                Print this text

ENVIRONMENT:
    NIKI_ASCII=1          Draw the app with ASCII characters only
    NIKI_REDUCED_MOTION=1 Draw a static marker instead of an animated one
    NIKI_UPDATE_API=URL   Read releases from this API base instead of GitHub

EXIT STATUS:
    0   the turn finished (a refused tool is a result, not a failure)
    1   configuration, provider or workspace failure
    2   usage error: incompatible commands or arguments
    124 the step budget ran out before the model stopped calling tools
    130 cancelled with Ctrl-C
";

fn main() {
    let code = match run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("niki: {}", sanitize_terminal(&format!("{error:#}")));
            1
        }
    };
    std::process::exit(code);
}

fn run(args: Vec<String>) -> Result<i32> {
    if args.first().map(String::as_str) == Some("mcp") {
        return run_mcp(&args[1..]);
    }
    let options = match parse_options(args)? {
        Parsed::Help => {
            print!("{USAGE}");
            return Ok(0);
        }
        Parsed::Version => {
            println!("niki {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        Parsed::Run(options) => *options,
    };

    if options.preview {
        return run_preview(&options);
    }
    if options.sessions {
        return run_sessions(&options);
    }
    if options.trust || options.untrust {
        return run_trust(&options);
    }
    if options.update {
        return run_update(&options);
    }

    if options.json {
        eprintln!("niki: --json is only for `niki sessions` and `niki preview`");
        return Ok(2);
    }

    if options.doctor {
        if options.acp || options.prompt.is_some() {
            eprintln!("niki: doctor only diagnoses the install; drop --acp and -n to run it");
            return Ok(2);
        }
        return run_doctor(options);
    }

    if options.acp && options.prompt.is_some() {
        eprintln!(
            "niki: --acp and -n cannot be combined; --acp serves an editor on stdin/stdout \
             and -n runs one prompt"
        );
        return Ok(2);
    }

    if !options.images.is_empty() && options.prompt.is_none() {
        eprintln!("niki: --image attaches to a prompt; pass -n <TEXT> with it");
        return Ok(2);
    }

    if options.prompt.as_deref().map(str::trim) == Some("/diff") {
        return headless_diff(&options);
    }

    let config_path = options
        .config
        .clone()
        .unwrap_or_else(|| config_home().join("config.toml"));
    let config =
        Config::load(&config_path).with_context(|| format!("read {}", config_path.display()))?;
    install_env_policy(&config);

    if let Some(prompt) = options.prompt.clone() {
        headless(options, &config, &config_path, prompt)
    } else if options.acp {
        acp(options, config, config_path)
    } else {
        screen(options, config, config_path)
    }
}

/// Teach the process-wide child-environment filter what must not leak.
///
/// Called once after config load, before any entry point spawns a child: the
/// shell tool, hooks, `!` shell, status line, editor, clipboard readers, MCP
/// stdio servers and take children all strip the names registered here. The
/// configured set comes from every provider this config can resolve — the key
/// variable each block names, plus the variable the provider's name would
/// imply — and the keep list is `[execution].env_keep`.
fn install_env_policy(config: &Config) {
    let mut configured: Vec<String> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    for name in config.provider_names() {
        let Some(provider) = config.provider(&name) else {
            continue;
        };
        if let Some(key) = provider.api_key.clone() {
            secrets.push(key);
        }
        if let Some(key_env) = provider.api_key_env.clone() {
            if let Ok(value) = std::env::var(&key_env) {
                secrets.push(value);
            }
            configured.push(key_env);
        }
        let implied = niki_config::edit::env_name(&name);
        if let Ok(value) = std::env::var(&implied) {
            secrets.push(value);
        }
        configured.push(implied);
    }
    for (name, value) in std::env::vars() {
        if niki_exec::credential_env_name(&name) {
            secrets.push(value);
        }
    }
    niki_exec::set_credential_env_names(&configured, &config.env_keep);
    niki_exec::set_credential_secret_values(&secrets);
}

/// `niki mcp …`: edit the MCP servers in `config.toml`.
///
/// It has its own argument grammar (a stdio command follows `--`), so it is
/// dispatched before the general parser. `--config <PATH>` before `--` picks
/// the file, as it does for every other command.
fn run_mcp(args: &[String]) -> Result<i32> {
    let mut rest = Vec::with_capacity(args.len());
    let mut config = None;
    let mut iter = args.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--" => {
                rest.push(argument.clone());
                rest.extend(iter.by_ref().cloned());
                break;
            }
            "--config" => {
                let Some(path) = iter.next() else {
                    eprintln!("niki: --config needs a value");
                    return Ok(2);
                };
                config = Some(PathBuf::from(path));
            }
            _ => rest.push(argument.clone()),
        }
    }
    let config_path = config.unwrap_or_else(|| config_home().join("config.toml"));
    mcp::run(&rest, &config_path)
}

/// `niki doctor`: print the install's state without opening a terminal or a
/// network connection.
///
/// It never writes: the session store is opened only when its database already
/// exists, and MCP servers and hooks are not started.
fn run_doctor(options: Options) -> Result<i32> {
    let config_path = options
        .config
        .clone()
        .unwrap_or_else(|| config_home().join("config.toml"));
    let config_state = match std::fs::metadata(&config_path) {
        Ok(_) => match Config::load(&config_path) {
            Ok(config) => doctor::ConfigState::Loaded(Box::new(config)),
            Err(error) => doctor::ConfigState::Broken(format!("{error}")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => doctor::ConfigState::Missing,
        Err(error) => {
            doctor::ConfigState::Broken(format!("cannot read {}: {error}", config_path.display()))
        }
    };
    let config = match &config_state {
        doctor::ConfigState::Loaded(config) => (**config).clone(),
        doctor::ConfigState::Missing | doctor::ConfigState::Broken(_) => Config::default(),
    };

    let model = doctor_model(&options, &config, &config_path);
    let (provider_name, provider_block) = match &model {
        Ok(spec) => match split_spec(spec) {
            Ok((name, _)) => (Some(name.to_owned()), config.provider(name)),
            Err(_) => (None, None),
        },
        Err(_) => (None, None),
    };
    let credential = match (&provider_name, &provider_block) {
        (Some(name), block) => {
            doctor::credential(block.as_ref(), name, |var| std::env::var(var).ok())
        }
        (None, _) => doctor::Credential::Unknown,
    };

    let home = config_home();
    let sessions = session_count(&home);
    let root = workspace_root(&options).unwrap_or_else(|_| PathBuf::from("."));
    let instructions = instructions_for(&root);
    let skills = skill_catalog(&root);
    let loaded = Hooks::load_with(&root, &home, workspace_trust(&root));
    let hook_events = Event::ALL
        .iter()
        .filter(|event| loaded.hooks.has_handlers(**event))
        .count();

    let inputs = doctor::Inputs {
        config_path,
        config: config_state,
        model,
        credential,
        session_dir: home,
        sessions,
        instruction_files: instructions.len(),
        instruction_bytes: instructions.bytes(),
        skill_count: skills.list().len(),
        skill_warnings: skills.warnings().len(),
        mcp_servers: config.mcp_servers.len(),
        hooks: doctor::HookState {
            events: hook_events,
            warnings: loaded.warnings.len(),
        },
        execution: execution_profile(&options, &config)?,
    };

    let report = doctor::report(&inputs);
    print!("{}", report.render());
    Ok(report.exit_code())
}

/// `niki update`: read the newest release and install it over this binary.
///
/// It is dispatched before the config is read, because an update needs no
/// model, no workspace and no credential — and because a broken config must not
/// be able to stop the fix for it.
fn run_update(options: &Options) -> Result<i32> {
    if options.acp || options.prompt.is_some() || options.doctor {
        eprintln!("niki: update runs on its own; drop --acp, -n and doctor");
        return Ok(2);
    }
    let current = niki_update::current_version();
    let target = niki_update::Target::current()?;
    let fetch = niki_update::HttpFetch::new()?;
    let api = niki_update::api_base();

    match niki_update::check(&current, &fetch, &api, &target)? {
        niki_update::Outcome::UpToDate { .. } => {
            println!("niki {current} is the newest release");
            Ok(0)
        }
        niki_update::Outcome::Newer(plan) => {
            if options.update_check {
                println!(
                    "{} is available; you are on {current}. Run `niki update` to install it",
                    plan.version
                );
                return Ok(0);
            }
            let executable = std::env::current_exe().context("find the running executable")?;
            let installation = niki_update::install(&plan, &fetch, &executable)?;
            println!("{}", installation.describe());
            Ok(0)
        }
    }
}

/// `niki preview <URL>`: read a page in a headless browser and print the
/// structure a terminal can show.
///
/// It is the CLI face of the inspector the app's `/preview` command opens. No
/// process starts unless this command runs; the browser is found on demand and
/// reports exactly what it observed.
fn run_preview(options: &Options) -> Result<i32> {
    if options.acp
        || options.prompt.is_some()
        || options.doctor
        || options.sessions
        || options.trust
        || options.untrust
        || options.update
    {
        eprintln!("niki: preview runs on its own; drop the other commands");
        return Ok(2);
    }
    if let Some((before, after)) = &options.preview_compare {
        if options.preview_url.is_some() || options.preview_screenshot.is_some() {
            eprintln!("niki: --compare reads two files; drop the URL and --screenshot");
            return Ok(2);
        }
        let read = |path: &Path| -> Result<Vec<u8>> {
            std::fs::read(path).with_context(|| format!("read {}", path.display()))
        };
        let left = match read(before) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("niki: {error:#}");
                return Ok(1);
            }
        };
        let right = match read(after) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("niki: {error:#}");
                return Ok(1);
            }
        };
        let comparison = niki_preview::compare(&left, &right);
        if options.json {
            println!("{}", serde_json::to_string_pretty(&comparison)?);
        } else {
            println!("before: {}", before.display());
            println!("after: {}", after.display());
            println!("{}", comparison.detail);
        }
        return Ok(0);
    }
    let Some(url) = options.preview_url.clone() else {
        eprintln!("niki: preview needs a URL; run niki preview http://127.0.0.1:3000");
        return Ok(2);
    };
    if options.preview_selector.is_some() && options.preview_screenshot.is_none() {
        eprintln!("niki: --selector needs --screenshot <PATH>");
        return Ok(2);
    }
    if let Some(path) = &options.preview_screenshot {
        let area = match &options.preview_selector {
            Some(selector) => niki_preview::Area::Selector {
                selector: selector.clone(),
            },
            None => niki_preview::Area::Viewport,
        };
        let shot = match niki_preview::screenshot(&niki_preview::Options::new(url), &area) {
            Ok(shot) => shot,
            Err(error) => {
                eprintln!("niki: {error}");
                return Ok(1);
            }
        };
        if let Err(error) = std::fs::write(path, &shot.png) {
            eprintln!("niki: write {}: {error}", path.display());
            return Ok(1);
        }
        if options.json {
            let mut value = serde_json::to_value(&shot)?;
            value["bytes"] = json!(shot.png.len());
            value["path"] = json!(path.display().to_string());
            println!("{}", serde_json::to_string_pretty(&value)?);
        } else {
            print!("{}", render_screenshot(&shot, path));
        }
        return Ok(0);
    }
    let capture = match niki_preview::capture(&niki_preview::Options::new(url)) {
        Ok(capture) => capture,
        Err(error) => {
            eprintln!("niki: {error}");
            return Ok(1);
        }
    };
    if options.json {
        println!("{}", serde_json::to_string_pretty(&capture)?);
        return Ok(0);
    }
    print!("{}", render_capture(&capture));
    Ok(0)
}

/// The terminal form of one capture: what was found, not a claim about what it
/// means. Page text is untrusted data and is shown as text.
fn render_capture(capture: &niki_preview::Capture) -> String {
    let mut text = String::new();
    text.push_str(&format!("title: {}\n", capture.title));
    text.push_str(&format!("url: {}\n", capture.url));
    text.push_str(&format!(
        "viewport: {}x{} · browser: {} · capture {}\n",
        capture.viewport.width, capture.viewport.height, capture.browser, capture.capture_id
    ));
    if !capture.headings.is_empty() {
        text.push_str("headings:\n");
        for heading in &capture.headings {
            text.push_str(&format!("  {heading}\n"));
        }
    }
    if !capture.controls.is_empty() {
        text.push_str("controls:\n");
        for control in &capture.controls {
            text.push_str(&format!("  {} {:?}\n", control.role, control.name));
        }
    }
    if !capture.console_errors.is_empty() {
        text.push_str("console errors:\n");
        for error in &capture.console_errors {
            text.push_str(&format!("  {error}\n"));
        }
    }
    let visible: Vec<&str> = capture
        .text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(40)
        .collect();
    if !visible.is_empty() {
        text.push_str("text:\n");
        for line in visible {
            text.push_str(&format!("  {line}\n"));
        }
    }
    text
}

/// The terminal form of one screenshot: size, source and where it was written.
fn render_screenshot(shot: &niki_preview::Screenshot, path: &Path) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "captured {}x{} ({} bytes) · {} · {}\n",
        shot.width,
        shot.height,
        shot.png.len(),
        describe_area(&shot.area),
        shot.url
    ));
    text.push_str(&format!(
        "browser: {} · capture {}\n",
        shot.browser, shot.capture_id
    ));
    text.push_str(&format!("wrote {}\n", path.display()));
    text
}

fn describe_area(area: &niki_preview::Area) -> String {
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

/// `niki sessions <verb>` after the flags are checked.
///
/// A missing or contradictory verb is a usage error, which exits 2. An id that
/// names no saved session is a command failure, which exits 1.
fn run_sessions(options: &Options) -> Result<i32> {
    if options.acp || options.prompt.is_some() || options.doctor {
        eprintln!("niki: sessions does not combine with --acp, -n or doctor");
        return Ok(2);
    }
    let Some(verb) = options.sessions_verb else {
        eprintln!("niki: sessions needs a verb; run niki sessions list, fork <id> or archive <id>");
        return Ok(2);
    };
    if options.sessions_all && verb != SessionsVerb::List {
        eprintln!("niki: --all is only for `niki sessions list`");
        return Ok(2);
    }
    if options.sessions_undo && verb != SessionsVerb::Archive {
        eprintln!("niki: --undo is only for `niki sessions archive`");
        return Ok(2);
    }
    match verb {
        SessionsVerb::List => list_sessions(options),
        SessionsVerb::Fork => fork_session(options),
        SessionsVerb::Archive => archive_session(options),
    }
}

/// `niki trust` and `niki untrust`: the workspace-level grant that decides
/// whether project hooks, skills and instruction files are loaded.
///
/// The path is `--root`, or the current directory. It is canonicalised before
/// it reaches the store, so a grant made through one spelling covers the same
/// directory reached another way — and covers nothing else.
fn run_trust(options: &Options) -> Result<i32> {
    if options.acp || options.prompt.is_some() || options.doctor || options.sessions {
        eprintln!("niki: trust does not combine with --acp, -n, doctor or sessions");
        return Ok(2);
    }
    if options.untrust && options.trust_list {
        eprintln!("niki: --list is only for `niki trust`");
        return Ok(2);
    }
    if options.trust_list {
        let trusted = TrustStore::load().list_trusted();
        if trusted.is_empty() {
            println!("no trusted workspaces");
        } else {
            for path in trusted {
                println!("{}", path.display());
            }
        }
        return Ok(0);
    }

    let root = match &options.root {
        Some(path) => path.clone(),
        None => std::env::current_dir().context("read the current directory")?,
    };
    // A verbatim Windows path with a trailing separator is not a path the
    // filesystem accepts; the slash never named another workspace anyway.
    let root_text = root.to_string_lossy();
    let trimmed = root_text.trim_end_matches(['/', '\\']);
    let root_path = if trimmed.is_empty() {
        root.clone()
    } else {
        PathBuf::from(trimmed)
    };
    let workspace = root_path
        .canonicalize()
        .with_context(|| format!("resolve {}", root.display()))?;
    let mut store = TrustStore::load();
    if options.untrust {
        let removed = store
            .untrust(&workspace)
            .with_context(|| format!("update the trust store for {}", workspace.display()))?;
        if removed {
            println!("no longer trusted: {}", workspace.display());
        } else {
            println!("not trusted: {}", workspace.display());
        }
        return Ok(0);
    }
    store
        .trust(&workspace)
        .with_context(|| format!("update the trust store for {}", workspace.display()))?;
    println!("trusted: {}", workspace.display());
    Ok(0)
}

/// `niki sessions list`: print the saved sessions without opening the app.
///
/// A database that is not there lists as empty and is not created. `--root`
/// filters by the workspace key the store itself compares, the stored `cwd`
/// text, and the most recently written session comes first. Archived sessions
/// are left out unless `--all` asks for them.
fn list_sessions(options: &Options) -> Result<i32> {
    let home = config_home();
    let database = home.join("sessions.db");
    let summaries = match std::fs::metadata(&database) {
        Ok(_) => {
            let store = SessionStore::open(&database)
                .with_context(|| format!("open the session store in {}", home.display()))?;
            let mut summaries = match (options.root.as_deref(), options.sessions_all) {
                (Some(root), true) => store.list_for(root),
                (Some(root), false) => store.list_for_active(root),
                (None, true) => store.list(),
                (None, false) => store.list_active(),
            }
            .with_context(|| format!("list the sessions in {}", database.display()))?;
            // `list` orders by creation; a resumed session can be written
            // later, so the command's "newest" is the last stored write. The
            // sort is stable, keeping the store's order for a tie.
            summaries.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
            summaries
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("read {}", database.display()));
        }
    };
    if options.json {
        println!("{}", sessions::json(&summaries));
    } else {
        print!("{}", sessions::text(&summaries));
    }
    Ok(0)
}

/// `niki sessions fork <id>`: copy a session under a new id and print it.
fn fork_session(options: &Options) -> Result<i32> {
    let Some(id) = options.sessions_id.as_deref() else {
        eprintln!("niki: sessions fork needs a session id; run niki sessions list");
        return Ok(2);
    };
    let Some((store, session)) = open_named_session(id)? else {
        return Ok(unknown_session(id));
    };
    let forked = store
        .fork(&session)
        .with_context(|| format!("fork session {id}"))?;
    if options.json {
        println!("{}", sessions::fork_json(forked.as_str(), id));
    } else {
        println!("{forked}");
    }
    Ok(0)
}

/// `niki sessions archive <id>`: hide a session from the default list, or
/// restore it with `--undo`. It prints nothing on success.
fn archive_session(options: &Options) -> Result<i32> {
    let Some(id) = options.sessions_id.as_deref() else {
        eprintln!("niki: sessions archive needs a session id; run niki sessions list");
        return Ok(2);
    };
    let Some((store, session)) = open_named_session(id)? else {
        return Ok(unknown_session(id));
    };
    store
        .set_archived(&session, !options.sessions_undo)
        .with_context(|| format!("update session {id}"))?;
    Ok(0)
}

/// The named session in the store under `NIKI_HOME`, when both exist.
///
/// A missing database is an empty store, not an error that creates one.
fn open_named_session(id: &str) -> Result<Option<(SessionStore, SessionId)>> {
    let home = config_home();
    let database = home.join("sessions.db");
    match std::fs::metadata(&database) {
        Ok(_) => {
            let store = SessionStore::open(&database)
                .with_context(|| format!("open the session store in {}", home.display()))?;
            let summary = store
                .find(id)
                .with_context(|| format!("look up session {id}"))?;
            Ok(summary.map(|summary| (store, summary.id)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", database.display())),
    }
}

/// Report an id the store does not know, the way a missing `--resume` does.
fn unknown_session(id: &str) -> i32 {
    eprintln!("niki: no saved session {id:?}; run niki sessions list");
    1
}

/// Where shell commands run: `--sandbox` when given, otherwise config.
///
/// An unknown `--sandbox` value is an error; it never becomes a silent host run.
fn execution_profile(options: &Options, config: &Config) -> Result<niki_exec::Profile> {
    let Some(raw) = options.sandbox.as_deref() else {
        return Ok(config.execution);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "host" => Ok(niki_exec::Profile::Host),
        "restricted" | "sandbox" | "sandboxed" => Ok(niki_exec::Profile::Restricted),
        other => bail!("--sandbox needs \"host\" or \"restricted\", got {other:?}"),
    }
}

/// The model a `doctor` run checks, resolved the way a turn resolves it, with
/// the provider's existence checked as well.
fn doctor_model(options: &Options, config: &Config, config_path: &Path) -> Result<String, String> {
    let spec = model_spec(options, config, config_path).map_err(|error| format!("{error:#}"))?;
    let (provider_name, model) = split_spec(&spec).map_err(|error| format!("{error:#}"))?;
    if model.trim().is_empty() {
        return Err(format!(
            "model spec {spec:?} names no model; use provider:model"
        ));
    }
    if config.provider(provider_name).is_none() {
        return Err(format!(
            "unknown provider {provider_name:?}; this build resolves: {}",
            config.provider_names().join(", ")
        ));
    }
    Ok(spec)
}

/// Count saved sessions without creating a store that is not there yet.
fn session_count(home: &Path) -> Result<usize, String> {
    let database = home.join("sessions.db");
    match std::fs::metadata(&database) {
        Ok(_) => SessionStore::open(&database)
            .and_then(|store| store.list())
            .map(|sessions| sessions.len())
            .map_err(|error| format!("cannot read {}: {error}", database.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(format!("cannot read {}: {error}", database.display())),
    }
}

/// Read every `--image` path into an image the model can see.
///
/// The type and the size come from the bytes, so a misnamed file still encodes
/// as what it is.
fn load_images(paths: &[PathBuf]) -> Result<Vec<Image>> {
    if paths.len() > MAX_IMAGES {
        bail!(
            "--image takes at most {MAX_IMAGES} files, got {}",
            paths.len()
        );
    }
    let mut images = Vec::with_capacity(paths.len());
    for path in paths {
        let data = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let image = Image::from_bytes(name, data).map_err(|error| anyhow::anyhow!("{error}"))?;
        images.push(image);
    }
    Ok(images)
}

/// One turn, answering on stdout. This is the W1 entry point and stays as it
/// was: a script that ran `niki -n …` before still does.
fn headless(options: Options, config: &Config, config_path: &Path, prompt: String) -> Result<i32> {
    if prompt.split_whitespace().next() == Some("/init") {
        return init(&options);
    }
    if prompt.split_whitespace().next() == Some("/rename") {
        return rename(&options, remainder(&prompt).as_deref());
    }
    if prompt.split_whitespace().next() == Some("/export") {
        return export(&options, remainder(&prompt).as_deref());
    }

    let effort = effective_effort(&options, config)?;
    let spec = model_spec(&options, config, config_path)?;
    let (provider_name, _) = split_spec(&spec)?;
    let provider = build_provider(config, provider_name)?;

    let root = workspace_root(&options)?;
    let execution = execution_profile(&options, config)?;
    let ctx = ToolContext::new(root.clone())
        .map(|ctx| ctx.with_profile(execution))
        .with_context(|| format!("open the workspace at {}", root.display()))?;

    // Canonical, like the root the tools resolved: the path a skill is read
    // from must pass the same boundary check that `read_file` applies.
    let skills = skill_catalog(&ctx.root);
    for warning in skills.warnings() {
        // stderr, not stdout: the answer a pipe captures stays the answer.
        eprintln!("niki: warning: {}", sanitize_terminal(&warning.to_string()));
    }

    let instructions = instructions_for(&ctx.root);
    if !instructions.is_empty() {
        eprintln!(
            "niki: {} instruction file(s) loaded ({} bytes)",
            instructions.len(),
            instructions.bytes(),
        );
    }
    if !workspace_trust(&ctx.root).is_trusted() {
        eprintln!("niki: {}", sanitize_terminal(&untrusted_notice(&ctx.root)));
    }

    let images = load_images(&options.images)?;
    let (policy, policy_warnings) = resolve_entry_policy(&options, config, &ctx.root, execution)?;
    for warning in &policy_warnings {
        eprintln!("niki: warning: {}", sanitize_terminal(warning));
    }
    if let Some(notice) = policy.migration_notice()
        && !options.quiet
    {
        eprintln!("niki: {notice}");
    }
    let mode = policy.mode;
    let allow = AllowList::parse(options.allow.as_deref().unwrap_or(""));
    let writes = policy.writes;
    // Reported in the `--json` object after the turn: captured before the
    // policy parts move into the delegation and the agent.
    let capabilities = capabilities_json(mode, writes, &allow);
    let settings = agent_config(&options, &spec, &skills, &instructions, effort)?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("start the async runtime")?;

    let loading = niki_mcp::start_load(
        &config.mcp_servers,
        niki_mcp::startup_timeout(),
        runtime.handle(),
    );
    let mcp_tools = loading.tools();
    let total_servers = config.mcp_servers.len();
    let mut settled = 0usize;
    let grace = std::time::Instant::now();
    while settled < total_servers && grace.elapsed() < std::time::Duration::from_millis(100) {
        match loading.try_recv() {
            Ok(update) => {
                settled += 1;
                if let Some(error) = &update.error {
                    eprintln!("niki: warning: {}", sanitize_terminal(&error.to_string()));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
        }
    }
    if settled < total_servers {
        std::thread::spawn(move || {
            while let Ok(update) = loading.recv() {
                if let Some(error) = &update.error {
                    eprintln!("niki: warning: {}", sanitize_terminal(&error.to_string()));
                }
            }
        });
    }
    let hooks = load_hooks(&root, &config_home());

    let Resumed {
        store,
        session,
        history,
    } = open_session(&options, &root)?;

    let cancel = CancelHandle::new();
    let delegation = Delegation {
        config: config.clone(),
        spec: spec.clone(),
        system: settings.system.clone(),
        mode,
        effort: settings.reasoning_effort,
        allow: allow.clone(),
        writes,
        hooks: Arc::clone(&hooks),
        cancel: cancel.clone(),
    };
    let gate_root = ctx.root.clone();
    let gate_sandbox = ctx.sandbox;
    let subagent = delegation.tool(&ctx, mcp_tools.clone());
    let notify = notifier(config);
    let mut agent = Agent::new(provider, ctx, settings)
        .with_registry(tool_registry(&mcp_tools.snapshot(), Some(subagent)))
        .with_policy(mode, allow)
        .with_local_check_gate(move || local_check_gate(&gate_root, gate_sandbox))
        .with_writes(writes)
        .with_hooks(hooks)
        .with_cancel(cancel.clone())
        .with_history(history);
    if let Some(notify) = &notify {
        agent = agent.with_notify(Arc::clone(notify), spec.clone());
    }
    if let Some(session) = &session {
        agent = agent.with_session_id(session.as_str());
    }

    let quiet = options.quiet;
    let json = options.output == OutputFormat::Json;
    let jsonl = options.output == OutputFormat::Jsonl;
    let mut stream = JsonlStream::new(&spec, session.as_ref().map(SessionId::as_str), &root);
    let saved_prompt = prompt.clone();
    // Write the prompt and the turn's intent before anything can fail: a crash
    // from here on leaves a turn someone can inspect, not a lost prompt.
    let mut journal_turn = 1u32;
    let mut journal_warned = false;
    if let (Some(store), Some(session)) = (&store, &session) {
        match store.append_with_images(session, "user", &saved_prompt, &images) {
            Ok(_) => {
                journal_turn = store.next_turn(session).unwrap_or(1);
                let payload = json!({
                    "prompt": niki_session::bounded_text(&saved_prompt),
                    "images": images.len(),
                });
                if let Err(error) = store.append_event(
                    session,
                    journal_turn,
                    "turn_start",
                    None,
                    None,
                    &payload.to_string(),
                ) {
                    journal_warned = true;
                    eprintln!(
                        "niki: warning: the turn journal is not being written: {}",
                        sanitize_terminal(&error.to_string())
                    );
                }
            }
            Err(error) => {
                journal_warned = true;
                eprintln!(
                    "niki: warning: the session was not saved: {}",
                    sanitize_terminal(&format!("{error:#}"))
                );
            }
        }
    }
    let code = runtime.block_on(async move {
        let signal = cancel.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                signal.cancel();
            }
        });

        let mut out = std::io::stdout().lock();
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut buffered = String::new();
        if jsonl {
            stream.start(&mut out);
        }
        let mut journal_calls = 0u32;
        let mut journal_pending: Vec<String> = Vec::new();
        let mut unknown_delivery: Option<(u32, usize)> = None;
        let result = agent
            .run_with_images(prompt, images, &mut |event| {
                match event {
                    AgentEvent::Text(delta) if json => buffered.push_str(delta),
                    AgentEvent::UnknownDelivery {
                        steps,
                        tool_calls,
                        reason,
                    } => {
                        unknown_delivery = Some((*steps, *tool_calls));
                        if let (Some(store), Some(session)) = (&store, &session) {
                            journal(
                                store,
                                session,
                                journal_turn,
                                "delivery_unknown",
                                None,
                                None,
                                json!({
                                    "steps": steps,
                                    "tool_calls": tool_calls,
                                    "reason": reason,
                                }),
                                &mut journal_warned,
                            );
                        }
                    }
                    AgentEvent::ToolStart { name, arguments } => {
                        journal_calls += 1;
                        let call_id = format!("{journal_turn}.{journal_calls}");
                        journal_pending.push(call_id.clone());
                        if let (Some(store), Some(session)) = (&store, &session) {
                            journal(
                                store,
                                session,
                                journal_turn,
                                "tool_start",
                                Some(&call_id),
                                Some(name),
                                json!({"arguments": niki_session::bounded_text(arguments)}),
                                &mut journal_warned,
                            );
                        }
                        rows.push((
                            "tool_call".to_owned(),
                            format!("{name} {}", one_line(arguments)),
                        ));
                    }
                    AgentEvent::Mutation(mutation) => {
                        if let (Some(store), Some(session), Some(call_id)) =
                            (&store, &session, journal_pending.last())
                        {
                            let path = mutation.path.to_string_lossy();
                            if let Err(error) = store.record_edit_fingerprints(
                                session,
                                call_id,
                                &path,
                                mutation.before_sha.as_deref(),
                                mutation.after_sha.as_deref(),
                                mutation.before_text.as_deref(),
                                mutation.restorable,
                            )
                                && !journal_warned {
                                    journal_warned = true;
                                    eprintln!(
                                        "niki: warning: the edit journal is not being written: {}",
                                        sanitize_terminal(&error.to_string())
                                    );
                                }
                        }
                    }
                    AgentEvent::ToolEnd {
                        name,
                        output,
                        is_error,
                        execution,
                        ..
                    } => {
                        if let Some(call_id) = journal_pending.pop()
                            && let (Some(store), Some(session)) = (&store, &session) {
                                let execution = execution.as_ref().map(|outcome| {
                                    json!({
                                        "exit_code": outcome.exit_code,
                                        "duration_ms": outcome.duration_ms,
                                        "stdout_bytes": outcome.stdout_bytes,
                                        "stderr_bytes": outcome.stderr_bytes,
                                        "stdout_truncated": outcome.stdout_truncated,
                                        "stderr_truncated": outcome.stderr_truncated,
                                    })
                                });
                                journal(
                                    store,
                                    session,
                                    journal_turn,
                                    "tool_end",
                                    Some(&call_id),
                                    Some(name),
                                    json!({
                                        "output": niki_session::bounded_text(output),
                                        "is_error": is_error,
                                        "execution": execution,
                                    }),
                                    &mut journal_warned,
                                );
                            }
                        rows.push(("tool_result".to_owned(), output.clone()));
                    }
                    _ => {}
                }
                if jsonl {
                    stream.event(event, &mut out);
                    if !matches!(event, AgentEvent::Text(_)) {
                        report(event, quiet, &mut out);
                    }
                } else if !(json && matches!(event, AgentEvent::Text(_))) {
                    report(event, quiet, &mut out);
                }
            })
            .await;

        let blocked_actions: Vec<serde_json::Value> = agent
            .blocked_actions()
            .iter()
            .map(|blocked| {
                json!({
                    "tool": blocked.tool,
                    "action": blocked.action,
                    "mode": blocked.mode.label(),
                    "reason": blocked.reason,
                })
            })
            .collect();

        // A call whose end never arrived is unknown, not failed: the journal
        // says so and nothing is replayed.
        if let (Some(store), Some(session)) = (&store, &session) {
            for call_id in std::mem::take(&mut journal_pending) {
                journal(
                    store,
                    session,
                    journal_turn,
                    "tool_end",
                    Some(&call_id),
                    None,
                    json!({"cancelled": true}),
                    &mut journal_warned,
                );
            }
            let reason = match &result {
                Ok(outcome)
                    if matches!(&outcome.stop, StopReason::Other(reason) if reason == "cancelled") =>
                {
                    "cancelled"
                }
                Ok(_) => "end_turn",
                Err(_) => "error",
            };
            if let Some((steps, tool_calls)) = unknown_delivery {
                journal(
                    store,
                    session,
                    journal_turn,
                    "turn_end",
                    None,
                    None,
                    json!({
                        "reason": "unknown_delivery",
                        "steps": steps,
                        "tool_calls": tool_calls,
                        "delivery": "unknown",
                    }),
                    &mut journal_warned,
                );
            } else {
                let steps = result.as_ref().map(|outcome| outcome.steps).unwrap_or(0);
                let tool_calls = result
                    .as_ref()
                    .map(|outcome| outcome.tool_calls)
                    .unwrap_or(0);
                journal(
                    store,
                    session,
                    journal_turn,
                    "turn_end",
                    None,
                    None,
                    json!({"reason": reason, "steps": steps, "tool_calls": tool_calls}),
                    &mut journal_warned,
                );
            }
        }

        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                if jsonl {
                    for blocked in &blocked_actions {
                        stream.blocked_action(&mut out, blocked);
                    }
                    stream.error(&mut out, &format!("{error:#}"));
                    stream.end(
                        &mut out,
                        "error",
                        stream.turns,
                        stream.results,
                        stream.input,
                        stream.output,
                    );
                }
                return Err(error).context("run the turn");
            }
        };

        if jsonl {
            for blocked in &blocked_actions {
                stream.blocked_action(&mut out, blocked);
            }
            stream.end(
                &mut out,
                stop_label(&outcome.stop),
                outcome.steps,
                outcome.tool_calls,
                outcome.usage.input_tokens,
                outcome.usage.output_tokens,
            );
        } else if json {
            let session_usage = agent.session_usage();
            let audit = agent.context_audit();
            let value = json!({
                "answer": outcome.text,
                "steps": outcome.steps,
                "tool_calls": outcome.tool_calls,
                "usage": {
                    "input_tokens": outcome.usage.input_tokens,
                    "output_tokens": outcome.usage.output_tokens,
                },
                "session_usage": {
                    "input_tokens": session_usage.input_tokens,
                    "output_tokens": session_usage.output_tokens,
                    "steps": session_usage.steps,
                },
                "context_audit": {
                    "system": audit.system_tokens,
                    "tool_schemas": audit.tool_schema_tokens,
                    "messages": audit.message_tokens,
                    "tools": audit.tool_count,
                    "total": audit.total_tokens(),
                },
                "mode": mode.label(),
                "capabilities": capabilities,
                "blocked_actions": blocked_actions,
                "stop": stop_label(&outcome.stop),
                "session": session.as_ref().map(SessionId::as_str),
            });
            let _ = writeln!(out, "{value}");
        } else {
            if !quiet {
                for blocked in &blocked_actions {
                    if let Ok(text) = serde_json::to_string(blocked) {
                        eprintln!("niki: blocked action: {text}");
                    }
                }
            }
            let _ = writeln!(out);
        }
        let _ = out.flush();

        if let (Some(store), Some(session)) = (&store, &session) {
            if let Err(error) = record(store, session, &outcome, &rows) {
                eprintln!(
                    "niki: warning: the session was not saved: {}",
                    sanitize_terminal(&format!("{error:#}"))
                );
            } else if let Err(error) = niki_agent::history::save(store, session, agent.messages())
            {
                eprintln!(
                    "niki: warning: the conversation was not saved for --resume: {}",
                    sanitize_terminal(&error.to_string())
                );
            }
        }

        if !quiet {
            eprintln!(
                "\n{} steps, {} tool calls, {} in / {} out tokens",
                outcome.steps,
                outcome.tool_calls,
                outcome.usage.input_tokens,
                outcome.usage.output_tokens,
            );
        }
        Ok::<i32, anyhow::Error>(exit_code(&outcome))
    })?;
    // A failing notifier is warned about from a background thread; give a fast
    // one the moment it needs to reach stderr before the process closes it. A
    // slow program is left behind rather than delaying the exit.
    if let Some(notify) = &notify {
        let _ = notify.wait_for(std::time::Duration::from_millis(250));
    }
    Ok(code)
}

/// `niki -n /diff` prints the working tree's diff instead of running a turn.
fn headless_diff(options: &Options) -> Result<i32> {
    let root = workspace_root(options)?;
    let views = diff_source::collect(
        &root,
        &diff_source::DiffSection::ALL,
        diff_source::RENDER_WIDTH,
        &DiffTheme::default(),
    )?;
    let text = format!("{}\n", diff_source::plain_text(&views));
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(0),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// The saved conversation a headless run continues.
struct Resumed {
    store: Option<SessionStore>,
    session: Option<SessionId>,
    history: Vec<Message>,
}

/// Open the session store and pick the conversation this run appends to.
///
/// Without `--resume` or `--continue` a new session is created. With either,
/// the named session (or the newest live one for this workspace) supplies its
/// user and assistant turns as history; tool rows stay in the store but are
/// not resent, because a stored row carries no tool-call id to answer.
fn open_session(options: &Options, root: &Path) -> Result<Resumed> {
    if options.ephemeral {
        if options.resume.is_some() || options.continue_session {
            bail!("--ephemeral saves no session, so it cannot resume one");
        }
        return Ok(Resumed {
            store: None,
            session: None,
            history: Vec::new(),
        });
    }
    let home = config_home();
    let store = match open_store(&home) {
        Ok(store) => store,
        Err(error) => {
            if options.resume.is_some() || options.continue_session {
                return Err(error).context("resume needs the session store");
            }
            eprintln!(
                "niki: warning: sessions are not saved: {}",
                sanitize_terminal(&format!("{error:#}"))
            );
            return Ok(Resumed {
                store: None,
                session: None,
                history: Vec::new(),
            });
        }
    };

    let wanted = if options.continue_session {
        Some("last".to_owned())
    } else {
        options.resume.clone()
    };
    let Some(wanted) = wanted else {
        let session = store.create(root).context("create a session")?;
        return Ok(Resumed {
            store: Some(store),
            session: Some(session),
            history: Vec::new(),
        });
    };

    let summary = if wanted == "last" {
        store
            .latest_active(root)
            .context("list the saved sessions")?
    } else {
        store.find(&wanted).context("look up the saved session")?
    };
    let summary = summary.with_context(|| {
        format!(
            "no saved session {wanted:?} for {}; run without --resume to start one",
            root.display()
        )
    })?;
    if !paths_match(&summary.cwd, root) {
        bail!(
            "saved session {} is rooted at {}; run `niki --root {}` to resume it",
            summary.id,
            summary.cwd,
            summary.cwd
        );
    }
    let rows = store.load(&summary.id).context("read the saved session")?;
    let (history, report) = niki_agent::history::restore(&store, &summary.id, &rows);
    if report.missing_images > 0 {
        eprintln!(
            "niki: warning: {} attached image(s) are no longer on disk; resumed without them",
            report.missing_images
        );
    }
    Ok(Resumed {
        store: Some(store),
        session: Some(summary.id),
        history,
    })
}

/// Append one canonical journal event, reporting the first failure once.
#[allow(clippy::too_many_arguments)]
fn journal(
    store: &SessionStore,
    session: &SessionId,
    turn: u32,
    kind: &str,
    call_id: Option<&str>,
    name: Option<&str>,
    payload: serde_json::Value,
    warned: &mut bool,
) {
    if let Err(error) = store.append_event(session, turn, kind, call_id, name, &payload.to_string())
        && !*warned
    {
        *warned = true;
        eprintln!(
            "niki: warning: the turn journal is not being written: {}",
            sanitize_terminal(&error.to_string())
        );
    }
}

/// Append the completed turn's tool rows and answer.
///
/// The prompt was written before the run started, so a crash keeps it.
fn record(
    store: &SessionStore,
    session: &SessionId,
    outcome: &RunOutcome,
    rows: &[(String, String)],
) -> Result<()> {
    for (role, content) in rows {
        store
            .append(session, role, content)
            .context("save a tool row")?;
    }
    if !outcome.text.is_empty() {
        store
            .append(session, "assistant", &outcome.text)
            .context("save the answer")?;
    }
    Ok(())
}

/// Why the turn ended, in the JSON output's vocabulary.
fn stop_label(stop: &StopReason) -> &'static str {
    stop.kind().label()
}

/// The capability matrix a headless run reports, per action class.
///
/// The same map the turn loop enforces, so a caller of `--json` sees what the
/// session may do without re-deriving it from mode and allow-list.
fn capabilities_json(mode: Mode, writes: WriteAccess, allow: &AllowList) -> serde_json::Value {
    let matrix = niki_policy::capability_matrix(mode, writes, allow);
    let mut value = serde_json::Map::new();
    for class in niki_policy::ActionClass::all() {
        value.insert(
            class.label().to_owned(),
            serde_json::Value::from(matrix[class].label()),
        );
    }
    serde_json::Value::Object(value)
}

/// The process exit code for a finished turn.
fn exit_code(outcome: &RunOutcome) -> i32 {
    match outcome.stop.kind() {
        StopKind::Cancelled => 130,
        StopKind::StepLimit => 124,
        _ => 0,
    }
}

/// The full-screen app. The agent is built on the worker thread, once per
/// model, so switching model mid-session needs no restart.
fn screen(options: Options, config: Config, config_path: PathBuf) -> Result<i32> {
    if !std::io::stdout().is_terminal() {
        bail!(
            "the full-screen app needs a terminal; pass -n <PROMPT> to run one prompt headlessly"
        );
    }
    let spec = options
        .model
        .clone()
        .or_else(|| config.default_model.clone());
    let effort = effective_effort(&options, &config)?;
    let root = workspace_root(&options)?;
    let execution = execution_profile(&options, &config)?;
    let ctx = ToolContext::new(root.clone())
        .map(|ctx| ctx.with_profile(execution))
        .with_context(|| format!("open the workspace at {}", root.display()))?;
    let (policy, policy_warnings) = resolve_entry_policy(&options, &config, &ctx.root, execution)?;
    let mode = policy.mode;
    let allow = AllowList::parse(options.allow.as_deref().unwrap_or(""));
    let writes = policy.writes;
    let mode_cap = configured_mode_cap(&config);
    let explicit_mode = options.mode.is_some();
    let migration_notice = policy.migration_notice();
    let max_steps = options.max_steps.unwrap_or(40);
    let skills = skill_catalog(&ctx.root);
    // The model cannot use a skill it was never told about, so `--system`
    // replaces the base text, the project instruction chain follows it and the
    // skills section is appended last. The closure recomposes the prompt, so
    // `/init` can hand the worker a fresh one without a restart.
    let base_system = options
        .system
        .clone()
        .unwrap_or_else(|| AgentConfig::default().system);
    let compose: Arc<dyn Fn() -> String + Send + Sync> = {
        let base = base_system;
        let skills = skills.clone();
        let root = ctx.root.clone();
        Arc::new(move || {
            let instructions = instructions_for(&root);
            skills.inject_into(&instructions.inject_into(&base))
        })
    };

    let mut app = App::new(SessionInfo {
        model: spec.clone().unwrap_or_else(|| "no model".to_owned()),
        mode,
        cwd: root,
    });
    app.set_allow_list(allow.clone());
    app.set_writes(writes);
    app.set_mode_cap(mode_cap);
    app.set_restore_mode_pin(!explicit_mode);
    app.status.set_effort(effort);
    app.refresh_project_policy();
    app.set_execution(execution);
    app.set_branch(git_branch(&ctx.root));
    app.set_approver(true);
    app.set_skills(skills);
    for warning in policy_warnings {
        app.transcript.push_notice(format!("warning: {warning}"));
    }
    if let Some(notice) = migration_notice {
        app.transcript.push_notice(notice.to_owned());
    }
    app.set_palette(palette_or_default(config.theme.as_deref()));
    app.color_depth = niki_tui_themes::ColorDepth::from_env();
    app.set_models(ModelPicker::from_config(&config));
    app.set_config(config.clone(), config_path.clone());
    app.set_keymap(niki_tui::Keymap::with_overrides(&config.keys)?);
    app.set_status_line(
        config.status_line.program.as_deref(),
        &config.status_line.args,
    );
    app.set_glyphs(GlyphMode::resolve(
        config.glyphs.as_deref(),
        env_value("NIKI_ASCII").as_deref(),
    ));
    app.set_motion(Motion::resolve(
        config.motion.as_deref(),
        env_value("NIKI_REDUCED_MOTION").as_deref(),
    ));
    app.set_effects(Effects::from_values(
        config.effects.welcome,
        config.effects.progress,
        config.effects.shimmer,
        config.effects.title,
    ));
    attach_sessions(&mut app);
    app.open_workspace_from_config();
    let session_id = app.session_id().map(str::to_owned);
    let untrusted = !workspace_trust(&ctx.root).is_trusted();
    // A workspace with nothing of its own to load has nothing to ask about, so
    // the question is only put when trust would actually admit something.
    if untrusted && project_content_present(&ctx.root) {
        app.prompt_trust(ctx.root.clone());
        let grant_root = ctx.root.clone();
        app.set_trust_grant(move || {
            let mut store = TrustStore::load();
            store.trust(&grant_root).map_err(|error| error.to_string())
        });
    } else if untrusted {
        app.transcript
            .push_notice(format!("warning: {}", untrusted_notice(&ctx.root)));
    }
    let trust_query_root = ctx.root.clone();
    app.set_workspace_trust_query(move || workspace_trust(&trust_query_root).is_trusted());
    let hooks = install_hooks(
        Hooks::load_with(&ctx.root, &config_home(), workspace_trust(&ctx.root)),
        &mut app,
    );
    {
        let compose = Arc::clone(&compose);
        app.set_system_refresh(move || compose());
    }

    // One multi-thread runtime hosts every supervised session's worker, so
    // MCP connections opened on it serve them all.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("start the async runtime")?;
    let has_mcp = !config.mcp_servers.is_empty();
    let loading = niki_mcp::start_load(
        &config.mcp_servers,
        niki_mcp::startup_timeout(),
        runtime.handle(),
    );
    let mcp_tools = loading.tools();
    let mcp_catalog = Arc::new(Mutex::new(connecting_mcp_catalog(&config)));
    app.set_mcp(
        mcp_catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    );
    app.set_tools(current_tool_names(&mcp_tools));
    let (host_sender, host_receiver) = std::sync::mpsc::channel();
    if has_mcp {
        let catalog = Arc::clone(&mcp_catalog);
        let tools = mcp_tools.clone();
        std::thread::spawn(move || {
            while let Ok(update) = loading.recv() {
                let notice = update.error.as_ref().map(ToString::to_string);
                let info = {
                    let mut catalog = catalog
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let transport = catalog
                        .iter()
                        .find(|server| server.name == update.server)
                        .map(|server| server.transport.clone())
                        .unwrap_or_default();
                    let info = McpServerInfo {
                        name: update.server.clone(),
                        transport,
                        tools: update.tools.len(),
                        error: notice.clone(),
                        connecting: false,
                    };
                    if let Some(slot) = catalog.iter_mut().find(|server| server.name == info.name) {
                        *slot = info.clone();
                    } else {
                        catalog.push(info.clone());
                    }
                    info
                };
                let event = HostEvent::McpServer {
                    info,
                    tools: current_tool_names(&tools),
                    notice,
                };
                if host_sender.send(event).is_err() {
                    break;
                }
            }
        });
    } else {
        drop(loading);
    }

    let notify = notifier(&config);
    let take_config = options.config.clone();
    let take_allow = options.allow.clone();
    let take_sandbox = options.sandbox.clone();
    let build_config = config;
    let compact_config = build_config.clone();
    let missing_model = config_path.clone();
    let live_path = config_path.clone();
    let provider_builder = move |spec: &str| -> Result<Box<dyn Provider>, String> {
        if spec.trim().is_empty() {
            return Err(no_model_message(&missing_model));
        }
        // `/connect` writes the provider block and the credential to disk while
        // the app runs. Re-read them when an agent is built so the next turn
        // sees the new provider without a restart.
        let live = live_config(&live_path, &compact_config);
        let (provider_name, _model) = split_spec(spec).map_err(|error| format!("{error:#}"))?;
        build_provider(&live, provider_name).map_err(|error| format!("{error:#}"))
    };
    // An explicit `--sandbox` wins over the value re-read from disk mid-session.
    let forced_execution = options.sandbox.is_some().then_some(execution);
    let provider_arc: Arc<ProviderFn> = Arc::new(provider_builder);
    let build_env = Arc::new(LiveBuildEnv {
        config_path: config_path.clone(),
        config: build_config.clone(),
        system: Arc::clone(&compose),
        allow: allow.clone(),
        writes,
        mode_cap,
        hooks: Arc::clone(&hooks),
        tools: mcp_tools.clone(),
        forced: forced_execution,
        notify: notify.clone(),
        max_steps,
    });
    let max_live = build_config
        .workspace
        .max_live_sessions
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(2)
        .clamp(1, 4);
    let factory = LiveFactory {
        env: Arc::clone(&build_env),
        provider: Arc::clone(&provider_arc),
        handle: runtime.handle().clone(),
        home: config_home(),
        execution,
        mcp_catalog: Arc::clone(&mcp_catalog),
        take_program: std::env::current_exe().ok(),
        take_config: take_config.clone(),
        take_allow: take_allow.clone(),
        take_sandbox: take_sandbox.clone(),
    };
    let env_main = Arc::clone(&build_env);
    let root_cwd = ctx.root.clone();
    let provider_main = {
        let provider = Arc::clone(&provider_arc);
        move |spec: &str| provider(spec)
    };
    let initial_session = session_id.clone();
    let worker = WorkerHandle::spawn_with_handle_and_provider(
        spec.as_deref().unwrap_or(""),
        mode,
        runtime.handle().clone(),
        move |parts| env_main.agent(parts, &root_cwd, initial_session.clone()),
        provider_main,
    );
    if effort.is_some() {
        worker.set_effort(effort);
    }
    app.set_processes(worker.processes());
    if let Ok(program) = std::env::current_exe() {
        app.set_take_runner(niki_tui_live::takes::TakeRunner {
            program,
            config: take_config,
            allow: take_allow,
            sandbox: take_sandbox,
            env: Vec::new(),
        });
    }

    let mut supervisor = SessionSupervisor::new(app, worker, Some(Arc::new(factory)), max_live);
    if has_mcp {
        supervisor.watch_host(host_receiver);
    }
    run_supervised(supervisor).context("run the full-screen app")
}

/// Serve the Agent Client Protocol on stdin/stdout.
///
/// The provider, tools, policy and workspace are the host's: the server builds
/// one agent per session through [`niki_acp::AgentFactory`] and owns the
/// protocol, the session store and the approval round-trip. Nothing but frames
/// may reach stdout while this runs; warnings go to stderr.
fn acp(options: Options, config: Config, config_path: PathBuf) -> Result<i32> {
    let effort = effective_effort(&options, &config)?;
    let spec = model_spec(&options, &config, &config_path)?;
    let execution = execution_profile(&options, &config)?;
    let root = workspace_root(&options)?;
    let (policy, policy_warnings) = resolve_entry_policy(&options, &config, &root, execution)?;
    for warning in &policy_warnings {
        eprintln!("niki: warning: {}", sanitize_terminal(warning));
    }
    let default_mode = policy.mode;
    let mode_cap = configured_mode_cap(&config);
    let allow = AllowList::parse(options.allow.as_deref().unwrap_or(""));
    let writes = policy.writes;
    let project_cap: Option<niki_acp::ProjectPolicyReader> =
        Some(Arc::new(
            |cwd: &Path| match niki_config::load_project_permissions(cwd) {
                Ok(Some(project)) => Ok(niki_acp::ProjectPolicy {
                    mode: project.mode.map(policy_mode),
                    read_only: project.read_only,
                }),
                Ok(None) => Ok(niki_acp::ProjectPolicy::default()),
                Err(error) => Err(error.to_string()),
            },
        ));
    let max_steps = options.max_steps.unwrap_or(40);
    let base_system = options
        .system
        .clone()
        .unwrap_or_else(|| AgentConfig::default().system);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("start the async runtime")?;

    let loading = niki_mcp::start_load(
        &config.mcp_servers,
        niki_mcp::startup_timeout(),
        runtime.handle(),
    );
    let mcp_tools = loading.tools();
    std::thread::spawn(move || {
        while let Ok(update) = loading.recv() {
            if let Some(error) = &update.error {
                eprintln!("niki: warning: {}", sanitize_terminal(&error.to_string()));
            }
        }
    });

    let build_config = config;
    let notify = notifier(&build_config);
    let factory_tools = mcp_tools.clone();
    let factory = Box::new(
        move |seed: niki_acp::SessionSeed| -> Result<Agent, String> {
            let (provider_name, model) = split_spec(&spec).map_err(|error| format!("{error:#}"))?;
            let provider = build_provider(&build_config, provider_name)
                .map_err(|error| format!("{error:#}"))?;
            let ctx = ToolContext::new(seed.cwd.as_path())
                .map(|ctx| ctx.with_profile(execution))
                .map_err(|error| error.to_string())?;
            let gate_root = ctx.root.clone();
            let gate_sandbox = ctx.sandbox;
            let skills = skill_catalog(&ctx.root);
            for warning in skills.warnings() {
                eprintln!("niki: warning: {}", sanitize_terminal(&warning.to_string()));
            }
            let instructions = instructions_for(&ctx.root);
            let system = skills.inject_into(&instructions.inject_into(&base_system));
            if !workspace_trust(&ctx.root).is_trusted() {
                eprintln!("niki: {}", sanitize_terminal(&untrusted_notice(&ctx.root)));
            }
            let settings = AgentConfig {
                model: model.to_owned(),
                system: system.clone(),
                max_steps,
                reasoning_effort: effort,
                ..AgentConfig::default()
            };
            let hooks = load_hooks(&seed.cwd, &config_home());
            let delegation = Delegation {
                config: build_config.clone(),
                spec: spec.clone(),
                system,
                mode: seed.mode,
                effort,
                allow: allow.clone(),
                writes: seed.writes,
                hooks: Arc::clone(&hooks),
                cancel: seed.cancel.clone(),
            };
            let subagent = delegation.tool(&ctx, factory_tools.clone());
            let session_id = seed.session_id.clone();
            let mut agent = Agent::new(provider, ctx, settings)
                .with_registry(tool_registry(&factory_tools.snapshot(), Some(subagent)))
                .with_policy(seed.mode, allow.clone())
                .with_local_check_gate(move || local_check_gate(&gate_root, gate_sandbox))
                .with_writes(seed.writes)
                .with_hooks(hooks)
                .with_cancel(seed.cancel)
                .with_approver(seed.approver)
                .with_history(seed.history)
                .with_session_id(session_id);
            if let Some(notify) = &notify {
                agent = agent.with_notify(Arc::clone(notify), spec.clone());
            }
            Ok(agent)
        },
    );

    let options = niki_acp::ServerOptions::new()
        .with_store(config_home().join("sessions.db"))
        .with_default_mode(default_mode)
        .with_mode_cap(mode_cap)
        .with_writes(writes)
        .with_project_policy(project_cap);
    runtime
        .block_on(niki_acp::serve_stdio(factory, options))
        .context("serve the editor protocol")?;
    Ok(0)
}

/// Open the session store and give the screen a session to write into.
///
/// A store that cannot be opened is a warning, not a failed startup: the screen
/// still works, it just cannot save or resume.
fn attach_sessions(app: &mut App) {
    let home = config_home();
    match open_store(&home) {
        Ok(store) => {
            app.set_session_file(home.join("sessions.db"));
            app.attach_sessions(store);
        }
        Err(error) => app
            .transcript
            .push_notice(format!("warning: sessions are not saved: {error:#}")),
    }
}

/// Open `sessions.db` under `home`, creating the directory when it is missing.
fn open_store(home: &Path) -> Result<SessionStore> {
    create_private_dir(home).with_context(|| format!("create {}", home.display()))?;
    SessionStore::open(home.join("sessions.db"))
        .with_context(|| format!("open the session store in {}", home.display()))
}

/// Create a directory only the current user may read or write.
#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    // `DirBuilder` does not tighten a directory that already exists.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

/// The initial catalog for the screen: every configured server is shown
/// connecting until its background handshake settles.
fn connecting_mcp_catalog(config: &Config) -> Vec<McpServerInfo> {
    config
        .mcp_servers
        .iter()
        .map(|(name, server)| McpServerInfo {
            name: name.clone(),
            transport: describe_transport(&server.transport),
            tools: 0,
            error: None,
            connecting: true,
        })
        .collect()
}

/// The tool names the screen offers: built-ins plus every MCP tool ready now.
fn current_tool_names(tools: &ToolSet) -> Vec<String> {
    let mut names = tool_registry(&tools.snapshot(), None)
        .names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    names.push(TOOL_NAME.to_owned());
    names.push(GRAPH_TOOL_NAME.to_owned());
    names.sort_unstable();
    names
}

/// One line naming where an MCP server runs.
fn describe_transport(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Stdio { command, .. } => format!("stdio {command}"),
        McpTransport::Http { url, .. } => format!("http {url}"),
    }
}

/// What a `task` child inherits from the session that started it.
struct Delegation {
    config: Config,
    spec: String,
    system: String,
    mode: Mode,
    effort: Option<niki_config::ReasoningEffort>,
    writes: WriteAccess,
    allow: AllowList,
    hooks: Arc<dyn HookRunner>,
    cancel: CancelHandle,
}

impl Delegation {
    /// Build the `task` tool. Each call builds a fresh provider, agent and
    /// registry, so a child never inherits the parent's conversation.
    fn tool(&self, ctx: &ToolContext, tools: ToolSet) -> SubagentTool {
        let config = self.config.clone();
        let spec = self.spec.clone();
        let system = self.system.clone();
        let mode = self.mode;
        let effort = self.effort;
        let writes = self.writes;
        let allow = self.allow.clone();
        let hooks = Arc::clone(&self.hooks);
        let ctx = ctx.clone();
        let gate_root = ctx.root.clone();
        let gate_sandbox = ctx.sandbox;
        SubagentTool::new(
            move || tool_registry(&tools.snapshot(), None),
            move |registry, steps| {
                let (provider_name, model) =
                    split_spec(&spec).map_err(|error| format!("{error:#}"))?;
                let provider =
                    build_provider(&config, provider_name).map_err(|error| format!("{error:#}"))?;
                let settings = AgentConfig {
                    model: model.to_owned(),
                    system: system.clone(),
                    max_steps: steps,
                    reasoning_effort: effort,
                    ..AgentConfig::default()
                };
                let child_gate_root = gate_root.clone();
                Ok(Agent::new(provider, ctx.clone(), settings)
                    .with_registry(registry)
                    .with_policy(mode, allow.clone())
                    .with_local_check_gate(move || local_check_gate(&child_gate_root, gate_sandbox))
                    .with_writes(writes)
                    .with_hooks(Arc::clone(&hooks)))
            },
        )
        .with_cancel(self.cancel.clone())
    }
}

/// A provider builder shared by every supervised worker.
type ProviderFn = dyn Fn(&str) -> std::result::Result<Box<dyn Provider>, String> + Send + Sync;

/// The live configuration every supervised worker builds its agents from.
///
/// One environment serves the starting session and every side session the
/// supervisor spawns: the same provider and credential re-reads, the same
/// hooks, MCP tools and delegation policy, differing only in root and
/// session id. MCP connections live on the shared runtime, so a second
/// session registers the same bridges without a second handshake.
struct LiveBuildEnv {
    config_path: PathBuf,
    config: Config,
    system: Arc<dyn Fn() -> String + Send + Sync>,
    allow: AllowList,
    writes: WriteAccess,
    mode_cap: Option<Mode>,
    hooks: Arc<dyn HookRunner>,
    tools: ToolSet,
    forced: Option<niki_exec::Profile>,
    notify: Option<Arc<Notify>>,
    max_steps: u32,
}

impl LiveBuildEnv {
    fn agent(
        &self,
        parts: SessionParts,
        cwd: &Path,
        session_id: Option<String>,
    ) -> std::result::Result<Agent, String> {
        if parts.model.trim().is_empty() {
            return Err(no_model_message(&self.config_path));
        }
        let live = live_config(&self.config_path, &self.config);
        let (provider_name, model) =
            split_spec(&parts.model).map_err(|error| format!("{error:#}"))?;
        let provider =
            build_provider(&live, provider_name).map_err(|error| format!("{error:#}"))?;
        let settings = AgentConfig {
            model: model.to_owned(),
            system: (self.system)(),
            max_steps: self.max_steps,
            reasoning_effort: parts.effort,
            ..AgentConfig::default()
        };
        let delegation = Delegation {
            config: live.clone(),
            spec: parts.model.clone(),
            system: (self.system)(),
            mode: parts.mode,
            effort: parts.effort,
            allow: self.allow.clone(),
            writes: self.writes,
            hooks: Arc::clone(&self.hooks),
            cancel: parts.cancel.clone(),
        };
        let ctx = ToolContext::new(cwd)
            .map_err(|error| error.to_string())?
            .with_profile(self.forced.unwrap_or(live.execution));
        let gate_root = ctx.root.clone();
        let gate_sandbox = ctx.sandbox;
        let subagent = delegation.tool(&ctx, self.tools.clone());
        let mut agent = Agent::new(provider, ctx.clone(), settings)
            .with_registry(tool_registry(&self.tools.snapshot(), Some(subagent)))
            .with_policy(parts.mode, self.allow.clone())
            .with_local_check_gate(move || local_check_gate(&gate_root, gate_sandbox))
            .with_writes(self.writes)
            .with_hooks(Arc::clone(&self.hooks))
            .with_cancel(parts.cancel)
            .with_approver(parts.approver);
        if let Some(notify) = &self.notify {
            agent = agent.with_notify(Arc::clone(notify), parts.model.clone());
        }
        if let Some(session_id) = &session_id {
            agent = agent.with_session_id(session_id.clone());
        }
        Ok(agent)
    }
}

impl LiveBuildEnv {
    /// Build the read-only Planner peer: evidence tools only, guarded Auto,
    /// write access denied, and no hooks, delegation or MCP bridges.
    fn planner_agent(&self, parts: SessionParts, cwd: &Path) -> std::result::Result<Agent, String> {
        if parts.model.trim().is_empty() {
            return Err(no_model_message(&self.config_path));
        }
        let live = live_config(&self.config_path, &self.config);
        let (provider_name, model) =
            split_spec(&parts.model).map_err(|error| format!("{error:#}"))?;
        let provider =
            build_provider(&live, provider_name).map_err(|error| format!("{error:#}"))?;
        let settings = AgentConfig {
            model: model.to_owned(),
            system: niki_agent::planner_system(),
            max_steps: self.max_steps,
            reasoning_effort: parts.effort,
            ..AgentConfig::default()
        };
        let ctx = ToolContext::new(cwd)
            .map_err(|error| error.to_string())?
            .with_profile(self.forced.unwrap_or(live.execution));
        let gate_root = ctx.root.clone();
        let gate_sandbox = ctx.sandbox;
        let mut registry = tool_registry(&self.tools.snapshot(), None);
        registry.retain_only(niki_agent::PLANNER_TOOLS);
        Ok(Agent::new(provider, ctx, settings)
            .with_registry(registry)
            .with_policy(niki_agent::planner_mode(), self.allow.clone())
            .with_local_check_gate(move || local_check_gate(&gate_root, gate_sandbox))
            .with_writes(WriteAccess::Deny)
            .with_cancel(parts.cancel)
            .with_planner_role())
    }
}

/// One stateless, tool-free decision call over a configured provider.
struct ProviderDecisionModel {
    provider: Box<dyn Provider>,
    model: String,
    timeout: std::time::Duration,
    max_tokens: u32,
}

impl DecisionModel for ProviderDecisionModel {
    fn respond(&mut self, request: &DecisionRequest) -> Result<String, DecisionError> {
        let payload = serde_json::to_string(request)
            .map_err(|error| DecisionError::Malformed(error.to_string()))?;
        let chat = ChatRequest {
            model: self.model.clone(),
            system: "You answer one bounded routing question. Reply with only the JSON decision reply or abstain; no commentary.".to_owned(),
            messages: vec![Message::user(payload)],
            tools: Vec::new(),
            max_tokens: self.max_tokens,
            reasoning_effort: None,
        };
        let mut stream = self.provider.stream(chat);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| DecisionError::Unavailable(error.to_string()))?;
        let timeout = self.timeout;
        runtime.block_on(async move {
            let run = async {
                let mut text = String::new();
                while let Some(event) = stream.next().await {
                    match event {
                        Ok(StreamEvent::TextDelta(delta)) => text.push_str(&delta),
                        Ok(StreamEvent::Done(_)) => break,
                        Ok(_) => {}
                        Err(error) => {
                            return Err(DecisionError::Unavailable(error.to_string()));
                        }
                    }
                }
                Ok(text)
            };
            tokio::time::timeout(timeout, run)
                .await
                .map_err(|_| DecisionError::Timeout)?
        })
    }
}

/// The supervisor's factory: a fully wired view and worker per live session.
struct LiveFactory {
    env: Arc<LiveBuildEnv>,
    provider: Arc<ProviderFn>,
    handle: tokio::runtime::Handle,
    home: PathBuf,
    execution: niki_exec::Profile,
    mcp_catalog: Arc<Mutex<Vec<McpServerInfo>>>,
    take_program: Option<PathBuf>,
    take_config: Option<PathBuf>,
    take_allow: Option<String>,
    take_sandbox: Option<String>,
}

impl SessionFactory for LiveFactory {
    fn create(&self, seed: SessionSeed) -> (App, WorkerHandle) {
        let config = &self.env.config;
        let mut app = App::new(SessionInfo {
            model: seed.model.clone(),
            mode: seed.mode,
            cwd: seed.cwd.clone(),
        });
        app.set_allow_list(self.env.allow.clone());
        app.set_writes(self.env.writes);
        app.set_mode_cap(self.env.mode_cap);
        app.refresh_project_policy();
        app.set_execution(self.execution);
        let trust_query_cwd = seed.cwd.clone();
        app.set_workspace_trust_query(move || workspace_trust(&trust_query_cwd).is_trusted());
        app.set_branch(git_branch(&seed.cwd));
        app.status.set_effort(seed.effort);
        app.set_approver(true);
        app.set_skills(skill_catalog(&seed.cwd));
        app.set_palette(palette_or_default(config.theme.as_deref()));
        app.color_depth = niki_tui_themes::ColorDepth::from_env();
        app.set_models(ModelPicker::from_config(config));
        app.set_config(config.clone(), self.env.config_path.clone());
        app.set_keymap(
            niki_tui::Keymap::with_overrides(&config.keys)
                .unwrap_or_else(|_| niki_tui::Keymap::standard()),
        );
        app.set_status_line(
            config.status_line.program.as_deref(),
            &config.status_line.args,
        );
        app.set_glyphs(GlyphMode::resolve(
            config.glyphs.as_deref(),
            env_value("NIKI_ASCII").as_deref(),
        ));
        app.set_motion(Motion::resolve(
            config.motion.as_deref(),
            env_value("NIKI_REDUCED_MOTION").as_deref(),
        ));
        app.set_effects(Effects::from_values(
            config.effects.welcome,
            config.effects.progress,
            config.effects.shimmer,
            config.effects.title,
        ));
        app.set_tools(current_tool_names(&self.env.tools));
        app.set_mcp(
            self.mcp_catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        );
        {
            let compose = Arc::clone(&self.env.system);
            app.set_system_refresh(move || compose());
        }
        if let Some(program) = &self.take_program {
            app.set_take_runner(niki_tui_live::takes::TakeRunner {
                program: program.clone(),
                config: self.take_config.clone(),
                allow: self.take_allow.clone(),
                sandbox: self.take_sandbox.clone(),
                env: Vec::new(),
            });
        }
        match open_store(&self.home) {
            Ok(store) => {
                app.set_session_file(self.home.join("sessions.db"));
                app.attach_sessions_for(store, seed.session_id.as_deref());
            }
            Err(error) => app
                .transcript
                .push_notice(format!("warning: sessions are not saved: {error:#}")),
        }
        app.attach_history(niki_tui_live::History::from_env());
        app.attach_usage(niki_tui_live::CommandUsage::from_env());
        let env = Arc::clone(&self.env);
        let cwd = seed.cwd.clone();
        let session_id = seed.session_id.clone();
        let provider = {
            let provider = Arc::clone(&self.provider);
            move |spec: &str| provider(spec)
        };
        let worker = WorkerHandle::spawn_with_handle_and_provider(
            &seed.model,
            seed.mode,
            self.handle.clone(),
            move |parts| env.agent(parts, &cwd, session_id.clone()),
            provider,
        );
        if seed.effort.is_some() {
            worker.set_effort(seed.effort);
        }
        app.set_processes(worker.processes());
        (app, worker)
    }

    fn create_planner(&self, seed: SessionSeed, model: String) -> Option<WorkerHandle> {
        let env = Arc::clone(&self.env);
        let cwd = seed.cwd.clone();
        let provider = {
            let provider = Arc::clone(&self.provider);
            move |spec: &str| provider(spec)
        };
        let planner = WorkerHandle::spawn_with_handle_and_provider(
            &model,
            niki_agent::planner_mode(),
            self.handle.clone(),
            move |parts| env.planner_agent(parts, &cwd),
            provider,
        );
        if seed.effort.is_some() {
            planner.set_effort(seed.effort);
        }
        Some(planner)
    }

    fn decision_model(
        &self,
        config: &niki_config::DecisionConfig,
    ) -> Option<Box<dyn DecisionModel + Send>> {
        if !config.enabled {
            return None;
        }
        let spec = config.model.as_deref()?.trim();
        if spec.is_empty() {
            return None;
        }
        let live = live_config(&self.env.config_path, &self.env.config);
        let (provider_name, model) = split_spec(spec).ok()?;
        let provider = build_provider(&live, provider_name).ok()?;
        Some(Box::new(ProviderDecisionModel {
            provider,
            model: model.to_owned(),
            timeout: std::time::Duration::from_millis(config.timeout_ms),
            max_tokens: config.max_output_tokens,
        }))
    }
}

/// The built-in tools, every tool discovered from an MCP server, and the `task`
/// tool when the session delegates.
fn tool_registry(tools: &[ToolBridge], subagent: Option<SubagentTool>) -> Registry {
    let mut registry = Registry::new();
    for tool in tools {
        registry.register(tool.clone());
    }
    if let Some(subagent) = subagent {
        registry.register(niki_subagents::GraphTool::new(subagent.clone()));
        registry.register(subagent);
    }
    registry
}

/// The turn-end notifier, when `[notify].program` is configured.
///
/// An absent or blank program yields `None`, and nothing is spawned.
fn notifier(config: &Config) -> Option<Arc<Notify>> {
    Notify::from_program(config.notify.program.as_deref(), config.notify.args.clone()).map(Arc::new)
}

/// Load hooks from the workspace and the user configuration directory for the
/// headless run, where a problem is one warning line on stderr.
fn load_hooks(root: &Path, config_dir: &Path) -> Arc<dyn HookRunner> {
    let loaded = Hooks::load_with(root, config_dir, workspace_trust(root));
    for warning in &loaded.warnings {
        eprintln!("niki: warning: {}", sanitize_terminal(warning));
    }
    Arc::new(loaded.hooks)
}

/// Install hooks in the full-screen app. A broken source is one warning row in
/// the transcript, added before the first frame and not repeated per turn.
fn install_hooks(loaded: Loaded, app: &mut App) -> Arc<dyn HookRunner> {
    for warning in &loaded.warnings {
        app.transcript.push_notice(format!("warning: {warning}"));
    }
    Arc::new(loaded.hooks)
}

#[derive(Default)]
struct Options {
    prompt: Option<String>,
    acp: bool,
    doctor: bool,
    sessions: bool,
    sessions_verb: Option<SessionsVerb>,
    sessions_id: Option<String>,
    sessions_all: bool,
    sessions_undo: bool,
    trust: bool,
    untrust: bool,
    trust_list: bool,
    update: bool,
    update_check: bool,
    preview: bool,
    preview_url: Option<String>,
    preview_screenshot: Option<PathBuf>,
    preview_selector: Option<String>,
    preview_compare: Option<(PathBuf, PathBuf)>,
    json: bool,
    model: Option<String>,
    config: Option<PathBuf>,
    root: Option<PathBuf>,
    mode: Option<String>,
    effort: Option<String>,
    allow: Option<String>,
    read_only: bool,
    sandbox: Option<String>,
    max_steps: Option<u32>,
    images: Vec<PathBuf>,
    system: Option<String>,
    quiet: bool,
    output: OutputFormat,
    resume: Option<String>,
    continue_session: bool,
    ephemeral: bool,
}

/// The verb of the `sessions` family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionsVerb {
    List,
    Fork,
    Archive,
}

/// What the headless run writes to stdout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum OutputFormat {
    /// Stream the answer text as the model produces it.
    #[default]
    Text,
    /// Print one JSON object after the turn ends.
    Json,
    /// Stream each event as one JSON object per line.
    Jsonl,
}

enum Parsed {
    Help,
    Version,
    Run(Box<Options>),
}

fn parse_options(args: Vec<String>) -> Result<Parsed> {
    let mut options = Options::default();
    let mut iter = args.into_iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "-n" | "--prompt" => options.prompt = Some(value(&argument, iter.next())?),
            "--acp" => options.acp = true,
            "--model" => options.model = Some(value(&argument, iter.next())?),
            "--config" => options.config = Some(PathBuf::from(value(&argument, iter.next())?)),
            "--root" => options.root = Some(PathBuf::from(value(&argument, iter.next())?)),
            "--mode" => options.mode = Some(value(&argument, iter.next())?),
            "--effort" => options.effort = Some(value(&argument, iter.next())?),
            "--allow" => options.allow = Some(value(&argument, iter.next())?),
            "--read-only" => options.read_only = true,
            "--sandbox" => options.sandbox = Some(value(&argument, iter.next())?),
            "--max-steps" => {
                let raw = value(&argument, iter.next())?;
                options.max_steps = Some(
                    raw.parse()
                        .with_context(|| format!("--max-steps needs a number, got {raw:?}"))?,
                );
            }
            "--image" => options
                .images
                .push(PathBuf::from(value(&argument, iter.next())?)),
            "--system" => options.system = Some(value(&argument, iter.next())?),
            "--output-format" | "--output" => {
                let raw = value(&argument, iter.next())?;
                options.output = match raw.as_str() {
                    "text" => OutputFormat::Text,
                    "json" => OutputFormat::Json,
                    "jsonl" => OutputFormat::Jsonl,
                    other => {
                        bail!("--output-format takes text, json or jsonl, got {other:?}");
                    }
                };
            }
            "--resume" => options.resume = Some(value(&argument, iter.next())?),
            "--system-file" => {
                let path = PathBuf::from(value(&argument, iter.next())?);
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("read --system-file {}", path.display()))?;
                options.system = Some(text);
            }
            "--continue" => options.continue_session = true,
            "--ephemeral" => options.ephemeral = true,
            "--quiet" | "-q" => options.quiet = true,
            "--help" | "-h" => return Ok(Parsed::Help),
            "--version" | "-V" => return Ok(Parsed::Version),
            "--json" => options.json = true,
            "doctor" if !options.doctor => options.doctor = true,
            "sessions" if !options.sessions => options.sessions = true,
            "trust" if !options.trust && !options.untrust => options.trust = true,
            "untrust" if !options.untrust && !options.trust => options.untrust = true,
            "update" if !options.update => options.update = true,
            "preview" if !options.preview => options.preview = true,
            "--screenshot" if options.preview => {
                options.preview_screenshot = Some(PathBuf::from(value(&argument, iter.next())?));
            }
            "--selector" if options.preview => {
                options.preview_selector = Some(value(&argument, iter.next())?);
            }
            "--compare" if options.preview => {
                let before = PathBuf::from(value(&argument, iter.next())?);
                let after = PathBuf::from(value(&argument, iter.next())?);
                options.preview_compare = Some((before, after));
            }
            "--check" if options.update => options.update_check = true,
            "--list" if options.trust || options.untrust => options.trust_list = true,
            "list" if options.sessions && options.sessions_verb.is_none() => {
                options.sessions_verb = Some(SessionsVerb::List);
            }
            "fork" if options.sessions && options.sessions_verb.is_none() => {
                options.sessions_verb = Some(SessionsVerb::Fork);
            }
            "archive" if options.sessions && options.sessions_verb.is_none() => {
                options.sessions_verb = Some(SessionsVerb::Archive);
            }
            url if options.preview && options.preview_url.is_none() => {
                options.preview_url = Some(url.to_owned());
            }
            "--all" if options.sessions => options.sessions_all = true,
            "--undo" if options.sessions => options.sessions_undo = true,
            id if options.sessions
                && options.sessions_id.is_none()
                && matches!(
                    options.sessions_verb,
                    Some(SessionsVerb::Fork | SessionsVerb::Archive)
                ) =>
            {
                options.sessions_id = Some(id.to_owned());
            }
            other if other.starts_with('-') && other.len() > 1 => {
                bail!("unknown option {other}; run niki --help")
            }
            positional => bail!("unexpected argument {positional:?}; the prompt is passed with -n"),
        }
    }
    Ok(Parsed::Run(Box::new(options)))
}

fn value(flag: &str, value: Option<String>) -> Result<String> {
    value.with_context(|| format!("{flag} needs a value"))
}

/// The `provider:model` spec to run, from the flag or from the config.
fn model_spec(options: &Options, config: &Config, config_path: &Path) -> Result<String> {
    options
        .model
        .clone()
        .or_else(|| config.default_model.clone())
        .with_context(|| {
            format!(
                "no model selected: set [models].default in {} or pass --model provider:model",
                config_path.display()
            )
        })
}

/// The message shown when the app opens without a model.
///
/// The full-screen app starts without one so a person can browse, read help and
/// connect a provider first; the turn that needs inference asks for the model.
fn no_model_message(config_path: &Path) -> String {
    format!(
        "no model selected: set [models].default in {} or pass --model provider:model, or run /connect",
        config_path.display()
    )
}

/// The configuration an agent build reads: the file as it is now, so a provider
/// connected while the app runs is visible on the next turn.
fn live_config(path: &Path, fallback: &Config) -> Config {
    Config::load(path).unwrap_or_else(|_| fallback.clone())
}

fn split_spec(spec: &str) -> Result<(&str, &str)> {
    spec.split_once(':').with_context(|| {
        format!("model spec {spec:?} is not provider:model (for example groq:openai/gpt-oss-120b)")
    })
}

fn build_provider(config: &Config, provider_name: &str) -> Result<Box<dyn Provider>> {
    let block = config.provider(provider_name).with_context(|| {
        format!(
            "unknown provider {provider_name:?}; this build resolves: {}",
            config.provider_names().join(", ")
        )
    })?;
    match block.protocol() {
        Protocol::OpenAi => Ok(Box::new(
            OpenAiProvider::from_config(provider_name, &block, RetryPolicy::default())
                .context("build the provider")?,
        )),
        Protocol::Anthropic => Ok(Box::new(
            AnthropicProvider::from_config(provider_name, &block, RetryPolicy::default())
                .context("build the provider")?,
        )),
    }
}

fn paths_match(left: &str, right: &Path) -> bool {
    let canon = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    canon(Path::new(left)) == canon(right)
}

fn workspace_root(options: &Options) -> Result<PathBuf> {
    let root = options
        .root
        .clone()
        .map_or_else(std::env::current_dir, Ok)
        .context("resolve the workspace")?;
    // A relative `--root` would otherwise reach the screen as `.`; the trust
    // store and the tools already compare canonical paths.
    Ok(root.canonicalize().unwrap_or(root))
}

/// The checked-out branch, when the workspace is a Git repository.
///
/// Run once at start-up, off the draw path. A missing `git`, a detached HEAD,
/// and a directory that is not a repository all leave the state line without a
/// branch rather than delaying the first frame.
fn git_branch(root: &Path) -> Option<String> {
    let mut command = std::process::Command::new("git");
    niki_exec::filter_host_env(&mut command);
    let output = command
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!branch.is_empty() && branch != "HEAD").then_some(branch)
}

/// Discover the project skills, the user's skills and the built-ins.
///
/// The user directory follows `NIKI_HOME`, so a profile selected for this run is
/// the profile whose skills are used. Without `NIKI_HOME`, the shared
/// `~/.agents/skills` is read after `~/.niki/skills`; a profile chosen with
/// `NIKI_HOME` reads only its own.
fn skill_catalog(root: &Path) -> SkillCatalog {
    let own = config_home().join("skills");
    let shared = shared_user_skills(
        std::env::var_os("NIKI_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    );
    let mut user_dirs: Vec<&Path> = vec![own.as_path()];
    if let Some(shared) = &shared {
        user_dirs.push(shared.as_path());
    }
    SkillCatalog::discover_in(root, &user_dirs, workspace_trust(root))
}

/// `~/.agents/skills`, unless `NIKI_HOME` selects a profile of its own.
fn shared_user_skills(
    niki_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if niki_home.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    let home = home.filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home).join(niki_skills::AGENTS_USER_DIR))
}

fn agent_config(
    options: &Options,
    spec: &str,
    skills: &SkillCatalog,
    instructions: &Instructions,
    effort: Option<niki_config::ReasoningEffort>,
) -> Result<AgentConfig> {
    let (_, model) = split_spec(spec)?;
    Ok(AgentConfig {
        model: model.trim().to_owned(),
        system: system_prompt(options, skills, instructions),
        max_steps: options.max_steps.unwrap_or(40),
        reasoning_effort: effort,
        ..AgentConfig::default()
    })
}

/// The instruction chain for this workspace and the directory the agent runs
/// from.
fn instructions_for(root: &Path) -> Instructions {
    let cwd = std::env::current_dir().unwrap_or_else(|_| root.to_path_buf());
    Instructions::discover_with(root, &cwd, &config_home(), workspace_trust(root))
}

/// The trust decision for a workspace, read from the trusted-workspace store.
///
/// A store that cannot be read trusts nothing, so a corrupt or unreadable file
/// suppresses project content rather than admitting it.
fn workspace_trust(root: &Path) -> ProjectTrust {
    TrustStore::load().decision(root)
}

/// Whether Auto may run guarded local checks unattended for `root` inside
/// `sandbox`.
///
/// A classified local check builds or tests the workspace's own code, so it
/// runs unattended only when the workspace is trusted or the restricted
/// profile has its sandbox available and confines the whole shell process
/// tree. Everything else asks; a sandbox that is configured but unavailable
/// does not open the gate.
fn local_check_gate(root: &Path, sandbox: niki_exec::Profile) -> niki_policy::LocalCheckGate {
    let trusted = workspace_trust(root).is_trusted();
    let sandbox_ready =
        sandbox == niki_exec::Profile::Restricted && niki_exec::restricted_capability().available;
    niki_policy::LocalCheckGate::resolve(trusted, sandbox_ready)
}

/// The one line a run prints when project content is not loaded.
fn untrusted_notice(root: &Path) -> String {
    format!(
        "project hooks, skills and instruction files are not loaded: {} is not trusted; run niki trust to allow them",
        root.display()
    )
}

/// Whether the workspace holds project content that a grant would admit.
///
/// The same two places the loaders look: instruction files beside the root and
/// the `.niki` directory that holds project skills and hooks. A directory with
/// neither has nothing to trust, so the app does not ask.
fn project_content_present(root: &Path) -> bool {
    root.join("AGENTS.md").is_file() || root.join(".niki").is_dir()
}

/// The system prompt one turn is sent with: the base text, the project
/// instruction chain and the closing line, then the skills.
fn system_prompt(options: &Options, skills: &SkillCatalog, instructions: &Instructions) -> String {
    let base = options
        .system
        .clone()
        .unwrap_or_else(|| AgentConfig::default().system);
    skills.inject_into(&instructions.inject_into(&base))
}

/// `/init` in a headless run: scaffold `AGENTS.md` and print one line.
fn init(options: &Options) -> Result<i32> {
    let root = workspace_root(options)?;
    match niki_config::instructions::write_scaffold(&root) {
        Ok(outcome) => {
            println!("{}", outcome.message());
            Ok(0)
        }
        Err(error) => {
            eprintln!(
                "niki: could not write {}: {error}",
                root.join("AGENTS.md").display()
            );
            Ok(1)
        }
    }
}

/// `/rename` in a headless run: name the current session and print one line.
///
/// Without `--resume`/`--continue` the newest live session for the workspace
/// is the current one, and a workspace with none gets a session to name, the
/// way the screen creates one at startup.
fn rename(options: &Options, title: Option<&str>) -> Result<i32> {
    let root = workspace_root(options)?;
    rename_in(&config_home(), &root, options, title)
}

fn rename_in(home: &Path, root: &Path, options: &Options, title: Option<&str>) -> Result<i32> {
    let (store, session) = current_or_new_session(home, root, options)?;
    match title {
        Some(raw) => match store.set_title(&session, Some(raw)) {
            Ok(Some(title)) => println!("renamed to {title}"),
            Ok(None) => println!("title cleared"),
            Err(error) => {
                eprintln!("niki: could not rename the session: {error}");
                return Ok(1);
            }
        },
        None => match store.title(&session) {
            Ok(Some(title)) => println!("{title}"),
            Ok(None) => println!("untitled"),
            Err(error) => {
                eprintln!("niki: could not read the session title: {error}");
                return Ok(1);
            }
        },
    }
    Ok(0)
}

/// `/export` in a headless run: write the current session and print its path.
fn export(options: &Options, path: Option<&str>) -> Result<i32> {
    let root = workspace_root(options)?;
    export_in(&config_home(), &root, options, path)
}

fn export_in(home: &Path, root: &Path, options: &Options, path: Option<&str>) -> Result<i32> {
    let Some((store, session)) = named_session(home, root, options, false)? else {
        eprintln!(
            "niki: no saved session for {}; run a prompt first",
            root.display()
        );
        return Ok(1);
    };
    match niki_session::export::write(&store, &session, root, path) {
        Ok(written) => {
            println!("{}", written.display());
            Ok(0)
        }
        Err(error) => {
            eprintln!("niki: {error}");
            Ok(1)
        }
    }
}

/// The session a headless command names: `--resume`/`--continue` when given,
/// else the newest live one for the workspace.
///
/// `create` lets a command that would name a session make one when the
/// workspace has none; an export never writes into a session it invented.
fn named_session(
    home: &Path,
    root: &Path,
    options: &Options,
    create: bool,
) -> Result<Option<(SessionStore, SessionId)>> {
    let store = open_store(home)?;
    if options.continue_session {
        let latest = store
            .latest_active(root)
            .context("list the saved sessions")?;
        if let Some(summary) = latest {
            return Ok(Some((store, summary.id)));
        }
        return if create {
            let id = store.create(root).context("create a session")?;
            Ok(Some((store, id)))
        } else {
            Ok(None)
        };
    }
    if let Some(id) = &options.resume {
        let summary = store
            .find(id)
            .context("look up the saved session")?
            .with_context(|| {
                format!(
                    "no saved session {id:?} for {}; run without --resume to start one",
                    root.display()
                )
            })?;
        return Ok(Some((store, summary.id)));
    }
    let latest = store
        .latest_active(root)
        .context("list the saved sessions")?;
    if let Some(summary) = latest {
        return Ok(Some((store, summary.id)));
    }
    if create {
        let id = store.create(root).context("create a session")?;
        return Ok(Some((store, id)));
    }
    Ok(None)
}

fn current_or_new_session(
    home: &Path,
    root: &Path,
    options: &Options,
) -> Result<(SessionStore, SessionId)> {
    named_session(home, root, options, true)?.context("create a session")
}

/// Everything after the command word, trimmed, when anything is left.
fn remainder(text: &str) -> Option<String> {
    let mut words = text.trim_start().splitn(2, char::is_whitespace);
    let _name = words.next();
    let rest = words.next().unwrap_or_default().trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Resolve the reasoning effort from `--effort` or `[models].effort`.
///
/// A flag word the vocabulary does not know is a visible error instead of a
/// silent fallback; `default` clears the configured value for this run.
fn effective_effort(
    options: &Options,
    config: &Config,
) -> Result<Option<niki_config::ReasoningEffort>> {
    let Some(raw) = options.effort.as_deref() else {
        return Ok(config.default_effort);
    };
    niki_config::ReasoningEffort::parse_setting(raw)
        .with_context(|| format!("unknown effort {raw:?}; use low, medium, high or default"))
}

/// Parse `--mode`: absent means the entry-point default, an unknown word is a
/// visible error instead of a silent fallback.
fn parse_mode_argument(raw: Option<&str>) -> Result<Option<Mode>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("--mode needs manual, auto or yolo");
    }
    match niki_policy::parse_mode(trimmed) {
        Some(mode) => Ok(Some(mode)),
        None => bail!("unknown mode {trimmed:?}; use manual, auto or yolo"),
    }
}

fn policy_mode(mode: niki_config::PermissionMode) -> Mode {
    match mode {
        niki_config::PermissionMode::Manual => Mode::Manual,
        niki_config::PermissionMode::Auto => Mode::Auto,
        niki_config::PermissionMode::Yolo => Mode::Yolo,
    }
}

/// The configured policy cap, when `[permissions].mode` sets one.
fn configured_mode_cap(config: &Config) -> Option<Mode> {
    config.permissions.mode.map(policy_mode)
}

/// Resolve one entry point's effective policy with provenance.
///
/// The project permissions file is loaded here and treated as a cap; a
/// malformed file is a visible warning and falls back to a Manual cap, the
/// safe side.
fn resolve_entry_policy(
    options: &Options,
    config: &Config,
    root: &Path,
    execution: niki_exec::Profile,
) -> Result<(niki_policy::EffectivePolicy, Vec<String>)> {
    let explicit_mode = parse_mode_argument(options.mode.as_deref())?;
    let mut warnings = Vec::new();
    let (project_mode, project_read_only) = match niki_config::load_project_permissions(root) {
        Ok(Some(project)) => (project.mode.map(policy_mode), project.read_only),
        Ok(None) => (None, false),
        Err(error) => {
            warnings.push(format!(
                "ignoring malformed project permissions: {error}; keeping manual for this session"
            ));
            (Some(Mode::Manual), false)
        }
    };
    let inputs = niki_policy::PolicyInputs {
        config_mode: configured_mode_cap(config),
        project_mode,
        project_read_only,
        explicit_mode,
        read_only: options.read_only,
        restricted_execution: matches!(execution, niki_exec::Profile::Restricted),
        ..niki_policy::PolicyInputs::default()
    };
    Ok((niki_policy::resolve_policy(&inputs), warnings))
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Print one event. Answer text goes to stdout so `niki -n … > out.txt`
/// captures the answer; tool activity goes to stderr so a pipe stays clean.
fn report(event: &AgentEvent, quiet: bool, out: &mut impl Write) {
    match event {
        AgentEvent::Text(delta) => {
            let (clean, _) = niki_render::strip_invisible(delta);
            let _ = out.write_all(clean.as_bytes());
            let _ = out.flush();
        }
        AgentEvent::ToolStart { name, arguments } if !quiet => {
            let _ = out.flush();
            eprintln!("· {} {}", sanitize_terminal(name), one_line(arguments));
        }
        AgentEvent::ToolEnd {
            name,
            output,
            is_error,
            ..
        } if !quiet => {
            let mark = if *is_error { '✗' } else { '✓' };
            eprintln!("  {mark} {} {}", sanitize_terminal(name), one_line(output));
        }
        AgentEvent::StepLimit { steps } if !quiet => {
            eprintln!("niki: step limit of {steps} reached");
        }
        AgentEvent::Notice(text) => {
            let _ = out.flush();
            eprintln!("niki: {}", sanitize_terminal(text));
        }
        AgentEvent::UnknownDelivery {
            tool_calls, reason, ..
        } => {
            let _ = out.flush();
            eprintln!(
                "niki: {}",
                sanitize_terminal(&niki_agent::unknown_delivery_message(*tool_calls, reason))
            );
        }
        AgentEvent::Cancelled if !quiet => {
            eprintln!("niki: cancelled");
        }
        _ => {}
    }
}

/// Room for one tool result on a JSON line. A file read or a shell command can
/// be far larger than a pipeline wants to buffer.
const JSONL_TOOL_TEXT_BYTES: usize = 4096;

/// Writes a turn as JSON Lines: one object per event, in order.
struct JsonlStream {
    model: String,
    session: String,
    cwd: String,
    calls: u64,
    pending: Option<String>,
    turns: u32,
    results: usize,
    input: u64,
    output: u64,
}

impl JsonlStream {
    fn new(model: &str, session: Option<&str>, cwd: &Path) -> Self {
        Self {
            model: model.to_owned(),
            session: session.unwrap_or("").to_owned(),
            cwd: cwd.display().to_string(),
            calls: 0,
            pending: None,
            turns: 0,
            results: 0,
            input: 0,
            output: 0,
        }
    }

    fn start(&self, out: &mut impl Write) {
        self.write(
            out,
            json!({
                "type": "start",
                "model": self.model.as_str(),
                "session": self.session.as_str(),
                "cwd": self.cwd.as_str(),
            }),
        );
    }

    fn event(&mut self, event: &AgentEvent, out: &mut impl Write) {
        match event {
            AgentEvent::Text(delta) => {
                self.write(out, json!({"type": "text", "delta": delta}));
            }
            AgentEvent::ToolStart { name, arguments } => {
                self.calls += 1;
                let id = format!("call_{}", self.calls);
                self.pending = Some(id.clone());
                let arguments = serde_json::from_str::<serde_json::Value>(arguments)
                    .unwrap_or_else(|_| json!({ "raw": arguments }));
                self.write(
                    out,
                    json!({
                        "type": "tool_call",
                        "id": id,
                        "name": name,
                        "arguments": arguments,
                    }),
                );
            }
            AgentEvent::ToolEnd {
                name,
                output,
                is_error,
                execution,
            } => {
                self.results += 1;
                let id = self.pending.take().unwrap_or_else(|| {
                    self.calls += 1;
                    format!("call_{}", self.calls)
                });
                let (text, truncated) = truncate_tool_text(output);
                let mut value = json!({
                    "type": "tool_result",
                    "id": id,
                    "name": name,
                    "ok": !is_error,
                    "text": text,
                });
                if truncated {
                    value["truncated"] = json!(true);
                }
                if let Some(execution) = execution {
                    value["process"] = json!({
                        "exit_code": execution.exit_code,
                        "duration_ms": execution.duration_ms,
                        "stdout_bytes": execution.stdout_bytes,
                        "stderr_bytes": execution.stderr_bytes,
                        "stdout_truncated": execution.stdout_truncated,
                        "stderr_truncated": execution.stderr_truncated,
                    });
                }
                self.write(out, value);
            }
            AgentEvent::Usage(usage) => {
                self.turns += 1;
                self.input += usage.input_tokens;
                self.output += usage.output_tokens;
                self.write(
                    out,
                    json!({
                        "type": "usage",
                        "input": usage.input_tokens,
                        "output": usage.output_tokens,
                        "total": usage.input_tokens + usage.output_tokens,
                    }),
                );
            }
            AgentEvent::Mutation(_) => {}
            AgentEvent::UnknownDelivery {
                steps,
                tool_calls,
                reason,
            } => {
                self.write(
                    out,
                    json!({
                        "type": "unknown_delivery",
                        "steps": steps,
                        "tool_calls": tool_calls,
                        "reason": reason,
                        "replayed": false,
                    }),
                );
            }
            AgentEvent::Notice(_) | AgentEvent::StepLimit { .. } | AgentEvent::Cancelled => {}
        }
    }

    fn blocked_action(&self, out: &mut impl Write, action: &serde_json::Value) {
        let mut value = action.clone();
        if let Some(object) = value.as_object_mut() {
            object.insert("type".to_owned(), json!("blocked_action"));
        }
        self.write(out, value);
    }

    fn error(&self, out: &mut impl Write, message: &str) {
        let message = niki_exec::redact_secrets(message);
        self.write(out, json!({"type": "error", "message": message}));
    }

    fn end(
        &self,
        out: &mut impl Write,
        reason: &str,
        steps: u32,
        tool_calls: usize,
        input: u64,
        output: u64,
    ) {
        self.write(
            out,
            json!({
                "type": "end",
                "reason": reason,
                "steps": steps,
                "tool_calls": tool_calls,
                "usage": {"input": input, "output": output},
            }),
        );
    }

    fn write(&self, out: &mut impl Write, value: serde_json::Value) {
        if let Ok(line) = serde_json::to_string(&value) {
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
}

/// Cut a tool result to the JSON-lines budget without splitting a character.
fn truncate_tool_text(text: &str) -> (&str, bool) {
    if text.len() <= JSONL_TOOL_TEXT_BYTES {
        return (text, false);
    }
    let mut end = JSONL_TOOL_TEXT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// Remove the control characters that let a string drive the terminal.
///
/// A tool result, a file name or a hook message can carry CSI/OSC sequences
/// (clipboard writes, title changes, cursor moves). `is_control` covers C0,
/// DEL and C1.
fn sanitize_terminal(text: &str) -> String {
    let clean: String = text
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    niki_exec::redact_secrets(&clean)
}

/// Shorten a multi-line argument or result to one readable line.
fn one_line(text: &str) -> String {
    let mut line: String = text
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    if line.chars().count() > 120 {
        line = line.chars().take(117).collect::<String>() + "...";
    }
    line
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shared_skills_directory_is_read_only_without_a_profile() {
        use std::ffi::OsStr;
        assert_eq!(
            super::shared_user_skills(None, Some(OsStr::new("/home/me"))),
            Some(std::path::PathBuf::from("/home/me/.agents/skills"))
        );
        assert_eq!(
            super::shared_user_skills(Some(OsStr::new("/tmp/p")), Some(OsStr::new("/home/me"))),
            None
        );
        assert_eq!(
            super::shared_user_skills(Some(OsStr::new("")), Some(OsStr::new("/home/me"))),
            Some(std::path::PathBuf::from("/home/me/.agents/skills"))
        );
        assert_eq!(super::shared_user_skills(None, None), None);
    }

    use super::*;

    #[test]
    fn headless_text_output_strips_controls_and_invisible_characters() {
        let event = AgentEvent::Text("ok \x1b[31mred\x1b[0m\n\tkeep\u{202e}\u{200b}".to_owned());
        let mut out = Vec::new();
        report(&event, false, &mut out);
        assert_eq!(
            String::from_utf8(out).expect("utf8"),
            "ok [31mred[0m\n\tkeep"
        );
    }

    #[test]
    fn parse_mode_argument_defaults_to_none_and_rejects_unknown_words() {
        assert_eq!(parse_mode_argument(None).expect("absent"), None);
        assert_eq!(
            parse_mode_argument(Some("manual")).expect("manual"),
            Some(Mode::Manual)
        );
        assert_eq!(
            parse_mode_argument(Some(" yolo ")).expect("yolo"),
            Some(Mode::Yolo)
        );
        let blank = parse_mode_argument(Some("   ")).expect_err("blank");
        assert!(format!("{blank:#}").contains("--mode needs"), "{blank:#}");
        let unknown = parse_mode_argument(Some("fast")).expect_err("unknown");
        assert!(
            format!("{unknown:#}").contains("unknown mode"),
            "{unknown:#}"
        );
    }

    #[test]
    fn effective_effort_prefers_the_flag_and_rejects_unknown_words() {
        use niki_config::ReasoningEffort;
        let config = Config::from_str("[models]\neffort = \"medium\"\n").expect("config");
        let inherited = Options::default();
        assert_eq!(
            effective_effort(&inherited, &config).expect("inherited"),
            Some(ReasoningEffort::Medium)
        );
        let high = Options {
            effort: Some("HIGH".to_owned()),
            ..Options::default()
        };
        assert_eq!(
            effective_effort(&high, &config).expect("high"),
            Some(ReasoningEffort::High)
        );
        let cleared = Options {
            effort: Some("default".to_owned()),
            ..Options::default()
        };
        assert_eq!(effective_effort(&cleared, &config).expect("cleared"), None);
        let unknown = Options {
            effort: Some("turbo".to_owned()),
            ..Options::default()
        };
        let error = effective_effort(&unknown, &config).expect_err("unknown");
        assert!(format!("{error:#}").contains("unknown effort"), "{error:#}");

        let parsed = parse_options(vec![
            "-n".to_owned(),
            "hi".to_owned(),
            "--effort".to_owned(),
            "low".to_owned(),
        ])
        .expect("parses");
        let Parsed::Run(options) = parsed else {
            panic!("expected a run");
        };
        assert_eq!(options.effort.as_deref(), Some("low"));
    }

    #[test]
    fn the_entry_policy_resolves_caps_and_project_files_with_provenance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let config = Config::from_str("").expect("config");
        let options = Options::default();
        let host = niki_exec::Profile::Host;

        let (policy, warnings) =
            resolve_entry_policy(&options, &config, root, host).expect("policy");
        assert_eq!(policy.mode, Mode::Auto);
        assert_eq!(policy.writes, WriteAccess::Ask);
        assert!(warnings.is_empty());
        assert!(policy.migration_notice().is_some());
        assert!(policy.provenance.iter().any(|entry| {
            entry.source == niki_policy::PolicySource::BuiltInDefault && entry.applied
        }));

        let manual = Options {
            mode: Some("manual".to_owned()),
            ..Options::default()
        };
        let (policy, _) = resolve_entry_policy(&manual, &config, root, host).expect("policy");
        assert_eq!(policy.mode, Mode::Manual);
        assert!(policy.migration_notice().is_none());

        let bad = Options {
            mode: Some("fast".to_owned()),
            ..Options::default()
        };
        let error = resolve_entry_policy(&bad, &config, root, host).expect_err("refused");
        assert!(format!("{error:#}").contains("unknown mode"), "{error:#}");

        let capped = Config::from_str("[permissions]\nmode = \"manual\"\n").expect("config");
        let yolo = Options {
            mode: Some("yolo".to_owned()),
            ..Options::default()
        };
        let (policy, _) = resolve_entry_policy(&yolo, &capped, root, host).expect("policy");
        assert_eq!(policy.mode, Mode::Manual, "a config cap narrows yolo");

        std::fs::create_dir_all(root.join(".niki")).expect("mkdir");
        std::fs::write(root.join(".niki/permissions.toml"), "mode = \"yolo\"\n").expect("write");
        let (policy, _) = resolve_entry_policy(&options, &config, root, host).expect("policy");
        assert_eq!(policy.mode, Mode::Auto, "a project file cannot elevate");

        std::fs::write(
            root.join(".niki/permissions.toml"),
            "mode = \"manual\"\nread_only = true\n",
        )
        .expect("write");
        let (policy, _) = resolve_entry_policy(&options, &config, root, host).expect("policy");
        assert_eq!(policy.mode, Mode::Manual);
        assert_eq!(policy.writes, WriteAccess::Deny);

        std::fs::write(root.join(".niki/permissions.toml"), "not toml").expect("write");
        let (policy, warnings) =
            resolve_entry_policy(&options, &config, root, host).expect("policy");
        assert_eq!(policy.mode, Mode::Manual, "malformed means safe side");
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("malformed project permissions"),
            "{warnings:?}"
        );

        let read_only = Options {
            read_only: true,
            ..Options::default()
        };
        let (policy, _) = resolve_entry_policy(
            &read_only,
            &config,
            dir.path().join("empty").as_path(),
            host,
        )
        .expect("policy");
        assert_eq!(policy.writes, WriteAccess::Deny);
    }

    #[test]
    fn the_registry_carries_both_delegation_tools() {
        let stub = niki_subagents::SubagentTool::new(niki_tools::Registry::new, |_, _| {
            Err("not built in this test".to_owned())
        });
        let registry = tool_registry(&[], Some(stub));
        let names = registry.names();
        assert!(names.contains(&"task"), "{names:?}");
        assert!(names.contains(&"tasks"), "{names:?}");
    }

    #[test]
    fn a_recorded_image_prompt_rebuilds_with_its_image() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&2u32.to_be_bytes());
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        let image = Image::from_bytes("shot.png", bytes).expect("a png header");
        let outcome = RunOutcome {
            text: "seen".to_owned(),
            steps: 1,
            tool_calls: 0,
            stop: StopReason::EndTurn,
            usage: niki_agent::Usage::default(),
        };

        store
            .append_with_images(&session, "user", "look", std::slice::from_ref(&image))
            .expect("prompt");
        record(&store, &session, &outcome, &[]).expect("record");

        let rows = store.load(&session).expect("load");
        let (history, report) =
            niki_agent::history::from_stored(&rows, store.media_dir().as_deref());
        assert!(report.is_complete(), "{report:?}");
        assert_eq!(history[0].content, "look");
        assert_eq!(history[0].images.len(), 1);
    }

    #[test]
    fn a_directory_outside_a_repository_has_no_branch() {
        let temp = tempfile::tempdir().expect("tempdir");
        assert_eq!(git_branch(temp.path()), None);
    }

    #[test]
    fn a_repository_reports_its_checked_out_branch() {
        let temp = tempfile::tempdir().expect("tempdir");
        let init = std::process::Command::new("git")
            .arg("-C")
            .arg(temp.path())
            .args(["init", "-b", "a-branch"])
            .output();
        // A machine without git is not a failure of the product.
        let Ok(init) = init else { return };
        if !init.status.success() {
            return;
        }
        std::fs::write(temp.path().join("f"), "x").expect("file");
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(temp.path())
            .args(["-c", "user.email=a@b", "-c", "user.name=a", "add", "f"])
            .output();
        let commit = std::process::Command::new("git")
            .arg("-C")
            .arg(temp.path())
            .args([
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=a",
                "commit",
                "-m",
                "one",
            ])
            .output()
            .expect("commit");
        assert!(commit.status.success());
        assert_eq!(git_branch(temp.path()).as_deref(), Some("a-branch"));
    }

    #[test]
    fn tool_output_cannot_drive_the_terminal() {
        let hostile = "ok\u{1b}]52;c;ZWNobyBwd25lZA==\u{7}done";
        let line = one_line(hostile);
        assert!(!line.contains('\u{1b}'), "{line:?}");
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.contains("done"), "{line:?}");

        let notice = sanitize_terminal("warn\u{9b}2Jning\nnext");
        assert!(!notice.contains('\u{9b}'), "{notice:?}");
        assert!(notice.contains("next"), "{notice:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_session_home_and_database_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join(".niki");
        let _store = open_store(&home).expect("store");

        let home_mode = std::fs::metadata(&home)
            .expect("home metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(home_mode, 0o700, "{home_mode:o}");

        let database = home.join("sessions.db");
        let database_mode = std::fs::metadata(&database)
            .expect("database metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(database_mode, 0o600, "{database_mode:o}");
    }

    #[test]
    fn the_theme_setting_selects_the_palette() {
        let light = Config::from_str("[ui]\ntheme = \"light\"\n").expect("config");
        assert_eq!(
            palette_or_default(light.theme.as_deref()).name,
            "high-contrast"
        );
        let colourblind = Config::from_str("[ui]\ntheme = \"colour-blind\"\n").expect("config");
        assert_eq!(
            palette_or_default(colourblind.theme.as_deref()).name,
            "colorblind"
        );
        let unknown = Config::from_str("[ui]\ntheme = \"purple\"\n").expect("config");
        assert_eq!(palette_or_default(unknown.theme.as_deref()).name, "niki");
        assert_eq!(palette_or_default(None).name, "niki");
    }

    #[test]
    fn the_glyph_and_motion_flags_read_the_environment_values() {
        assert_eq!(GlyphMode::from_value(Some("1")), GlyphMode::Ascii);
        assert_eq!(GlyphMode::from_value(None), GlyphMode::Unicode);
        assert_eq!(Motion::from_value(Some("1")), Motion::Reduced);
        assert_eq!(Motion::from_value(None), Motion::Full);
    }

    #[test]
    fn the_acp_flag_rejects_a_headless_prompt() {
        let args = vec!["--acp".to_owned(), "-n".to_owned(), "hi".to_owned()];
        assert_eq!(run(args).expect("run"), 2);
    }

    #[test]
    fn the_acp_flag_does_not_ask_for_a_prompt() {
        let Ok(Parsed::Run(options)) = parse_options(vec!["--acp".to_owned()]) else {
            panic!("not a run");
        };
        assert!(options.acp);
        assert!(options.prompt.is_none());
    }

    #[test]
    fn image_flag_repeats_and_needs_a_value() {
        let Ok(Parsed::Run(options)) = parse_options(vec![
            "-n".to_owned(),
            "hi".to_owned(),
            "--image".to_owned(),
            "a.png".to_owned(),
            "--image".to_owned(),
            "b.png".to_owned(),
        ]) else {
            panic!("the arguments parse");
        };
        assert_eq!(options.images.len(), 2);
        assert!(
            parse_options(vec!["-n".to_owned(), "hi".to_owned(), "--image".to_owned()]).is_err()
        );
    }

    #[test]
    fn a_model_spec_splits_into_provider_and_model() {
        let (provider, model) = split_spec("groq:llama-3.3-70b").expect("spec");
        assert_eq!(provider, "groq");
        assert_eq!(model, "llama-3.3-70b");
        assert!(split_spec("llama").is_err());
    }

    #[test]
    fn a_provider_connected_while_the_app_runs_is_visible_on_the_next_build() {
        let directory = tempfile::tempdir().expect("config directory");
        let path = directory.path().join("config.toml");
        std::fs::write(
            &path,
            "[providers.custom]\n\
             base_url = \"http://127.0.0.1:9/v1\"\n\
             protocol = \"openai\"\n\
             keyless = true\n\
             \n\
             [models]\n\
             default = \"custom:test-model\"\n",
        )
        .expect("write config");

        let startup = Config::default();
        assert!(startup.provider("custom").is_none());

        let live = live_config(&path, &startup);
        assert!(live.provider("custom").is_some());
        assert_eq!(live.default_model.as_deref(), Some("custom:test-model"));
    }

    #[test]
    fn the_no_model_message_says_how_to_connect() {
        let message = no_model_message(Path::new("/tmp/niki/config.toml"));
        assert!(message.contains("/connect"), "{message}");
        assert!(message.contains("/tmp/niki/config.toml"), "{message}");
    }

    #[test]
    fn discovered_skills_reach_the_system_prompt() {
        let project = tempfile::tempdir().expect("project");
        let user = tempfile::tempdir().expect("user");
        let directory = project.path().join(".niki/skills/deploy");
        std::fs::create_dir_all(&directory).expect("skill directory");
        std::fs::write(
            directory.join("SKILL.md"),
            "---\nname: deploy\ndescription: Ship a release safely.\n---\nbody\n",
        )
        .expect("skill");

        let skills = SkillCatalog::discover(project.path(), user.path());
        let instructions = Instructions::default();
        let settings = agent_config(
            &Options::default(),
            "mock:mock-model",
            &skills,
            &instructions,
            None,
        )
        .expect("config");
        assert!(settings.system.contains("## Skills"), "{}", settings.system);
        assert!(settings.system.contains("deploy"));
        assert!(settings.system.contains("Ship a release safely."));
        assert!(settings.system.contains("deploy/SKILL.md"));

        let custom = Options {
            system: Some("custom base".to_owned()),
            ..Options::default()
        };
        let settings =
            agent_config(&custom, "mock:mock-model", &skills, &instructions, None).expect("config");
        assert!(
            settings.system.starts_with("custom base"),
            "{}",
            settings.system
        );
        assert!(settings.system.contains("deploy/SKILL.md"));
    }

    #[test]
    fn project_instructions_follow_the_built_in_prompt_and_precede_the_skills() {
        let project = tempfile::tempdir().expect("project");
        let user_home = tempfile::tempdir().expect("user home");
        std::fs::write(project.path().join("AGENTS.md"), "REPO-INSTRUCTIONS\n")
            .expect("instructions");
        let directory = project.path().join(".niki/skills/deploy");
        std::fs::create_dir_all(&directory).expect("skill directory");
        std::fs::write(
            directory.join("SKILL.md"),
            "---\nname: deploy\ndescription: Ship a release safely.\n---\nbody\n",
        )
        .expect("skill");

        let skills = SkillCatalog::discover(project.path(), user_home.path());
        let instructions = Instructions::discover(project.path(), project.path(), user_home.path());
        let system = system_prompt(&Options::default(), &skills, &instructions);

        let built_in = system
            .find(niki_agent::DEFAULT_SYSTEM_PROMPT)
            .expect("the built-in prompt");
        let body = system.find("REPO-INSTRUCTIONS").expect("the file body");
        let skills_section = system.find("## Skills").expect("the skills section");
        assert_eq!(built_in, 0, "the built-in prompt stays first");
        assert!(body < skills_section, "{system}");
        assert!(
            system.contains(niki_config::instructions::CLOSING),
            "{system}"
        );
    }

    #[test]
    fn init_headless_writes_the_scaffold_and_keeps_it_on_the_second_run() {
        let directory = tempfile::tempdir().expect("tempdir");
        let config = directory.path().join("config.toml");
        let root = directory.path().join("workspace");
        std::fs::create_dir_all(&root).expect("workspace");
        let args = vec![
            "-n".to_owned(),
            "/init".to_owned(),
            "--root".to_owned(),
            root.display().to_string(),
            "--config".to_owned(),
            config.display().to_string(),
        ];

        assert_eq!(run(args.clone()).expect("first run"), 0);
        assert_eq!(
            std::fs::read_to_string(root.join("AGENTS.md")).expect("scaffold"),
            niki_config::instructions::SCAFFOLD
        );

        std::fs::write(root.join("AGENTS.md"), "hand written").expect("edit");
        assert_eq!(run(args).expect("second run"), 0);
        assert_eq!(
            std::fs::read_to_string(root.join("AGENTS.md")).expect("kept"),
            "hand written"
        );
    }

    #[test]
    fn rename_headless_names_and_clears_the_current_session() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join(".niki");
        let root = temp.path().join("workspace");
        std::fs::create_dir_all(&root).expect("workspace");

        assert_eq!(
            rename_in(&home, &root, &Options::default(), Some("  plan the port  "))
                .expect("rename"),
            0
        );
        let store = SessionStore::open(home.join("sessions.db")).expect("store");
        let summary = store
            .latest_active(&root)
            .expect("list")
            .expect("a session");
        assert_eq!(summary.title.as_deref(), Some("plan the port"));

        assert_eq!(
            rename_in(&home, &root, &Options::default(), None).expect("show"),
            0,
            "no argument prints the title rather than changing it"
        );
        assert_eq!(
            rename_in(&home, &root, &Options::default(), Some("   ")).expect("clear"),
            0
        );
        let summary = store
            .latest_active(&root)
            .expect("list")
            .expect("a session");
        assert_eq!(summary.title, None, "an empty title clears it");
    }

    #[test]
    fn export_headless_writes_the_session_without_overwriting() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join(".niki");
        let root = temp.path().join("workspace");
        std::fs::create_dir_all(&root).expect("workspace");

        assert_eq!(
            rename_in(&home, &root, &Options::default(), Some("export me")).expect("rename"),
            0
        );
        {
            let store = SessionStore::open(home.join("sessions.db")).expect("store");
            let session = store
                .latest_active(&root)
                .expect("list")
                .expect("a session")
                .id;
            store.append(&session, "user", "hello").expect("prompt");
            store.append(&session, "assistant", "hi").expect("answer");
        }

        assert_eq!(
            export_in(&home, &root, &Options::default(), None).expect("first export"),
            0
        );
        assert_eq!(
            export_in(&home, &root, &Options::default(), None).expect("second export"),
            0
        );

        let mut names: Vec<String> = std::fs::read_dir(&root)
            .expect("workspace")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names.iter().any(|name| name.ends_with("-2.md")),
            "{names:?}"
        );
        assert!(
            names.iter().any(|name| !name.contains("-2.md")),
            "{names:?}"
        );

        let second = names
            .iter()
            .find(|name| name.ends_with("-2.md"))
            .expect("the second file");
        let text = std::fs::read_to_string(root.join(second)).expect("markdown");
        assert!(text.starts_with("# export me\n"), "{text}");
        assert!(text.contains("## You\n\nhello"), "{text}");
    }

    #[test]
    fn export_headless_refuses_a_path_outside_the_workspace() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join(".niki");
        let root = temp.path().join("workspace");
        std::fs::create_dir_all(&root).expect("workspace");

        assert_eq!(
            rename_in(&home, &root, &Options::default(), Some("keep me")).expect("rename"),
            0
        );
        assert_eq!(
            export_in(&home, &root, &Options::default(), Some("../outside.md")).expect("export"),
            1
        );
        assert!(!temp.path().join("outside.md").exists());
    }

    #[test]
    fn a_workspace_without_instruction_files_keeps_the_old_prompt_exactly() {
        let project = tempfile::tempdir().expect("project");
        let user_home = tempfile::tempdir().expect("user home");
        let instructions = Instructions::discover(project.path(), project.path(), user_home.path());
        let system = system_prompt(&Options::default(), &SkillCatalog::default(), &instructions);
        assert_eq!(system, niki_agent::DEFAULT_SYSTEM_PROMPT);
    }

    #[test]
    fn the_session_store_is_created_under_the_config_home() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join(".niki");
        let store = open_store(&home).expect("store");
        let session = store.create(temp.path()).expect("session");
        assert_eq!(store.list().expect("list").len(), 1);
        assert!(store.load(&session).expect("load").is_empty());
        assert!(home.join("sessions.db").exists());
    }

    #[test]
    fn a_broken_mcp_server_is_a_warning_and_the_session_still_starts() {
        use niki_tui_live::TurnState;

        let config = Config::from_str(
            r#"
[mcp_servers.also_broken]
command = "/nonexistent/niki-mcp-startup-2"

[mcp_servers.broken]
command = "/nonexistent/niki-mcp-startup"
"#,
        )
        .expect("config");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let mut app = App::new(SessionInfo {
            model: "mock:mock-model".to_owned(),
            mode: Mode::Manual,
            cwd: PathBuf::from("/work"),
        });

        let initial = connecting_mcp_catalog(&config);
        assert_eq!(initial.len(), 2);
        assert!(
            initial.iter().all(|server| server.connecting),
            "{initial:?}"
        );
        app.set_mcp(initial);

        let loading = niki_mcp::start_load(
            &config.mcp_servers,
            niki_mcp::startup_timeout(),
            runtime.handle(),
        );
        let tools = loading.tools();
        assert!(tools.snapshot().is_empty(), "neither server can start");
        assert_eq!(app.status.turn, TurnState::Idle);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut errors = Vec::new();
        while errors.len() < 2 && std::time::Instant::now() < deadline {
            match loading.try_recv() {
                Ok(update) => {
                    if let Some(error) = update.error {
                        let text = error.to_string();
                        app.update_mcp_server(McpServerInfo {
                            name: update.server,
                            transport: String::new(),
                            tools: 0,
                            error: Some(text.clone()),
                            connecting: false,
                        });
                        errors.push(text);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors.iter().any(|error| error.contains("also_broken")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| error.contains("broken")),
            "{errors:?}"
        );
        let catalog = app.mcp_servers();
        assert!(catalog.iter().all(|server| !server.connecting));
        assert!(catalog.iter().all(|server| server.error.is_some()));
    }

    #[test]
    fn a_broken_hooks_file_is_one_warning_row_and_the_session_starts() {
        use niki_tui_live::{RowKind, TurnState};

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join(".niki")).expect("mkdir");
        std::fs::write(dir.path().join(".niki/hooks.json"), "{ not json").expect("write");
        let mut app = App::new(SessionInfo {
            model: "mock:mock-model".to_owned(),
            mode: Mode::Manual,
            cwd: dir.path().to_path_buf(),
        });

        let loaded = Hooks::load(dir.path(), &dir.path().join("home"));
        let _hooks = install_hooks(loaded, &mut app);

        assert_eq!(app.status.turn, TurnState::Idle);
        let notices: Vec<&str> = app
            .transcript
            .rows()
            .iter()
            .filter(|row| row.kind == RowKind::Notice)
            .map(|row| row.text.as_str())
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].starts_with("warning: "), "{}", notices[0]);
        assert!(notices[0].contains("hooks.json"), "{}", notices[0]);
    }
}
