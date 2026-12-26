//! One place that decides which native shell runs a command line.
//!
//! The shell tool, the background-process registry and the hook runner all hand
//! a command line to the same platform shell, so what a person sees in the tool
//! description is what actually ran. Unix keeps `/bin/sh -c`. Windows uses
//! `cmd.exe /d /s /c` with the line passed raw, so cmd parses its own quoting
//! rather than receiving an escaped argument.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{OnceLock, RwLock};

/// Credentials that reached the registry and names a user asked to keep.
///
/// Process-wide so every child-spawn site filters with the same policy,
/// including sites that build their `Command` directly instead of through
/// [`shell_command`]. A name in the keep list overrides a credential hit by
/// exact match, so `env_keep` documents an intentional forward and wins over
/// both the configured set and the suffix heuristic.
static CREDENTIAL_ENVS: OnceLock<RwLock<CredentialEnvs>> = OnceLock::new();

/// Secret values known to this process, redacted before text reaches a person.
///
/// Provider keys can come from an environment variable or `credentials.toml`;
/// a failed request may echo one back in its body. Exact values are registered
/// once after config load and stripped from error text, exports and receipts.
static SECRET_VALUES: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();

#[derive(Debug, Default)]
struct CredentialEnvs {
    configured: BTreeSet<String>,
    kept: BTreeSet<String>,
}

/// Record credential variable names so children can be denied them.
///
/// `configured` holds the names provider blocks say their keys come from;
/// `kept` holds `[execution].env_keep` names, which override the filter by
/// exact match. Calling twice merges: a later config load can only widen the
/// set, never unlearn a name that was already there, because a stale child may
/// still be running under the wider policy.
pub fn set_credential_env_names(configured: &[String], kept: &[String]) {
    let lock = CREDENTIAL_ENVS.get_or_init(|| RwLock::new(CredentialEnvs::default()));
    {
        let Ok(mut set) = lock.write() else {
            return;
        };
        set.configured.extend(configured.iter().cloned());
        set.kept.extend(kept.iter().cloned());
    }
    let values: Vec<String> = std::env::vars_os()
        .filter_map(|(name, value)| {
            let name = name.to_str()?.to_owned();
            if !credential_env_name(&name) {
                return None;
            }
            let value = value.into_string().ok()?;
            (value.trim().len() >= 4).then_some(value)
        })
        .collect();
    set_credential_secret_values(&values);
}

/// Record secret values that must never appear in errors, exports or receipts.
///
/// Values shorter than four characters are ignored because replacing them
/// would corrupt ordinary text.
pub fn set_credential_secret_values(values: &[String]) {
    let lock = SECRET_VALUES.get_or_init(|| RwLock::new(BTreeSet::new()));
    let Ok(mut set) = lock.write() else {
        return;
    };
    for value in values {
        let trimmed = value.trim();
        if trimmed.len() >= 4 {
            set.insert(trimmed.to_owned());
        }
    }
}

/// Replace every registered credential value in `text` with `[redacted]`.
#[must_use]
pub fn redact_secrets(text: &str) -> String {
    let Some(lock) = SECRET_VALUES.get() else {
        return text.to_owned();
    };
    let Ok(set) = lock.read() else {
        return text.to_owned();
    };
    if set.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut secrets: Vec<&str> = set.iter().map(String::as_str).collect();
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    let mut out = text.to_owned();
    for secret in secrets {
        if out.contains(secret) {
            out = out.replace(secret, "[redacted]");
        }
    }
    out
}

/// Whether `name` should be stripped from a child's environment.
///
/// True when the config named it as a credential source, or when its name ends
/// (ASCII case-insensitively) in `_API_KEY`, `_KEY`, `_KEY_ID`, `_TOKEN`,
/// `_SECRET`, `_PASSWORD`, `_PASSWD`, `_CREDENTIAL` or `_CREDENTIALS` — the
/// heuristic catches a provider, cloud tool or database the config never
/// mentioned (for example `AWS_SECRET_ACCESS_KEY`, `AWS_ACCESS_KEY_ID`,
/// `DB_PASSWORD`) — except when `[execution].env_keep` names it exactly.
#[must_use]
pub fn credential_env_name(name: &str) -> bool {
    let Some(lock) = CREDENTIAL_ENVS.get() else {
        return false;
    };
    let Ok(set) = lock.read() else {
        return false;
    };
    if set.kept.contains(name) {
        return false;
    }
    if set.configured.contains(name) {
        return true;
    }
    let upper = name.to_ascii_uppercase();
    [
        "_API_KEY",
        "_KEY",
        "_KEY_ID",
        "_TOKEN",
        "_SECRET",
        "_PASSWORD",
        "_PASSWD",
        "_CREDENTIAL",
        "_CREDENTIALS",
    ]
    .iter()
    .any(|suffix| upper.ends_with(suffix))
}

/// Whether `name` is a credential variable the config knows about.
///
/// Only the configured set and the keep list decide here; the suffix
/// heuristic in [`credential_env_name`] is deliberately absent so the
/// restricted profile never widens its fixed keep list on a name like
/// `GITHUB_TOKEN`.
#[must_use]
pub fn configured_env_name(name: &str) -> bool {
    let Some(lock) = CREDENTIAL_ENVS.get() else {
        return false;
    };
    let Ok(set) = lock.read() else {
        return false;
    };
    set.configured.contains(name)
}

/// Whether `name` is on the `[execution].env_keep` list.
#[must_use]
pub fn kept_env_name(name: &str) -> bool {
    let Some(lock) = CREDENTIAL_ENVS.get() else {
        return false;
    };
    let Ok(set) = lock.read() else {
        return false;
    };
    set.kept.contains(name)
}

/// The credential variable names present in `env`, per the active policy.
#[must_use]
pub fn credential_names_in(env: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<String> {
    env.into_iter()
        .filter_map(|(name, _)| {
            name.to_str()
                .filter(|name| credential_env_name(name))
                .map(str::to_owned)
        })
        .collect()
}

/// Deny every credential variable to `command`.
///
/// Applied inside [`shell_command`] for the host profile and available to
/// spawn sites that build their own `Command`. The restricted profile needs no
/// call: `--clearenv` rebuilds its environment from a fixed keep list.
pub fn filter_host_env(command: &mut Command) {
    for name in credential_names_in(std::env::vars_os()) {
        command.env_remove(&name);
    }
}

/// The shell a command line is handed to, as it can be shown to a person.
#[cfg(windows)]
pub const SHELL: &str = "cmd.exe /d /s /c";
/// The shell a command line is handed to, as it can be shown to a person.
#[cfg(not(windows))]
pub const SHELL: &str = "/bin/sh -c";

/// Which boundary a shell command runs inside.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Profile {
    /// The command runs as this process: the workspace boundary is policy,
    /// not a kernel boundary.
    #[default]
    Host,
    /// Linux only: a bubblewrap sandbox with the workspace writable, the rest
    /// of the filesystem read-only, a private `/tmp`, and no network.
    Restricted,
}

impl Profile {
    /// The word the status card, the approval view and `niki doctor` use.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Restricted => "restricted",
        }
    }

    /// Read `[execution].profile` or `--sandbox`. An unrecognised value falls
    /// back to [`Profile::Host`]; config validation rejects it earlier.
    #[must_use]
    pub fn from_value(value: Option<&str>) -> Self {
        match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("restricted" | "sandbox" | "sandboxed") => Self::Restricted,
            _ => Self::Host,
        }
    }
}

/// Whether the restricted profile can be enforced on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// The sandbox program was found and this platform implements it.
    pub available: bool,
    /// What is present, or exactly what is missing.
    pub detail: String,
}

/// Check for the sandbox without running a command.
///
/// The answer is a capability, not a promise: the first sandboxed command can
/// still fail, and the tool refuses rather than falling back to the host.
#[must_use]
pub fn restricted_capability() -> Capability {
    #[cfg(target_os = "linux")]
    {
        match bwrap_path() {
            Some(path) => Capability {
                available: true,
                detail: format!("bubblewrap at {}", path.display()),
            },
            None => Capability {
                available: false,
                detail: "bubblewrap (`bwrap`) is not on PATH".to_owned(),
            },
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Capability {
            available: false,
            detail: "the restricted profile is implemented for Linux only".to_owned(),
        }
    }
}

/// Why a restricted command could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxError {
    /// What is missing or could not be arranged, in words a person can act on.
    pub message: String,
}

impl fmt::Display for SandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SandboxError {}

/// A command that runs `line` through the platform shell.
///
/// The caller still sets the working directory and the standard handles.
#[must_use]
pub fn shell_command(line: &str) -> Command {
    let mut command = raw_shell_command(line);
    filter_host_env(&mut command);
    command
}

/// The platform shell for `line` with the inherited environment untouched.
fn raw_shell_command(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;

        let mut command = Command::new("cmd.exe");
        command.arg("/d").arg("/s").arg("/c");
        // `raw_arg` appends the line as cmd should read it; the standard
        // quoting would escape it for a C runtime instead.
        command.raw_arg(line);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(line);
        command
    }
}

/// A command for `line` under `profile`.
///
/// `root` is the workspace and `cwd` a directory inside it. A restricted
/// command whose sandbox is unavailable is an error: the caller must report it
/// and refuse, never run the line on the host instead. That refusal is the
/// whole difference between a shown profile and an enforced one.
pub fn shell_command_for(
    profile: Profile,
    line: &str,
    cwd: &Path,
    root: &Path,
) -> Result<Command, SandboxError> {
    match profile {
        Profile::Host => Ok(shell_command(line)),
        Profile::Restricted => sandboxed_shell_command(line, cwd, root),
    }
}

/// Build the bubblewrap command line for `line`.
///
/// The workspace stays writable; the rest of the host filesystem is read-only;
/// `/tmp` and `HOME` are a private tmpfs; `/proc`, `/dev` and a fresh session
/// are provided; the network namespace has no interfaces.
pub fn sandboxed_shell_command(
    line: &str,
    cwd: &Path,
    root: &Path,
) -> Result<Command, SandboxError> {
    let capability = restricted_capability();
    if !capability.available {
        return Err(SandboxError {
            message: format!(
                "the restricted profile cannot run here: {}; \
                 refusing to run the command on the host",
                capability.detail
            ),
        });
    }
    let bwrap = bwrap_path().ok_or_else(|| SandboxError {
        message: "the restricted profile needs bubblewrap (`bwrap`) on PATH; \
                  refusing to run the command on the host"
            .to_owned(),
    })?;
    let mut command = Command::new(bwrap);
    command.args(bwrap_args(cwd, root));
    command.arg("/bin/sh").arg("-c").arg(line);
    Ok(command)
}

/// Environment variables a restricted command keeps. Everything else, API
/// keys and tokens included, is dropped by `--clearenv`.
const KEPT_ENV: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "TERM",
    "COLORTERM",
    "NO_COLOR",
    "TZ",
    "USER",
    "LOGNAME",
    "SHELL",
    "CI",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "CARGO_TARGET_DIR",
    "GOPATH",
    "GOROOT",
    "GOCACHE",
    "JAVA_HOME",
    "NVM_DIR",
    "NVM_BIN",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "PYTHONPATH",
    "PKG_CONFIG_PATH",
    "CC",
    "CXX",
];

/// Paths under the home directory that hold credentials. Each one that exists
/// is masked: a directory by an empty tmpfs, a file by `/dev/null`.
const SECRET_HOME_PATHS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".config/gh",
    ".config/gcloud",
    ".config/niki",
    ".local/share/keyrings",
    ".password-store",
];

/// The sandbox arguments shared by every restricted command.
fn bwrap_args(cwd: &Path, root: &Path) -> Vec<OsString> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    bwrap_args_with(
        cwd,
        root,
        home.as_deref(),
        std::env::vars_os(),
        std::env::vars_os(),
    )
}

/// [`bwrap_args`] with the home directory and environment supplied, so the
/// result can be checked without touching the real ones.
fn bwrap_args_with(
    cwd: &Path,
    root: &Path,
    home: Option<&Path>,
    env: impl IntoIterator<Item = (OsString, OsString)>,
    keep_env: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-net",
        "--clearenv",
        "--ro-bind",
        "/",
        "/",
        // A private /tmp, then the workspace bound back over it so work inside
        // the root survives; HOME follows the private tmp.
        "--tmpfs",
        "/tmp",
    ]
    .iter()
    .map(OsString::from)
    .collect();

    // Mask credentials before the workspace is bound, so a workspace that is
    // itself a home directory still gets its own files back.
    if let Some(home) = home {
        for relative in SECRET_HOME_PATHS {
            // Mask what the path resolves to: bwrap cannot mount over a
            // symlink, and a dangling one exposes nothing.
            let Ok(path) = std::fs::canonicalize(home.join(relative)) else {
                continue;
            };
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                args.push(OsString::from("--tmpfs"));
                args.push(path.into_os_string());
            } else {
                args.push(OsString::from("--ro-bind"));
                args.push(OsString::from("/dev/null"));
                args.push(path.into_os_string());
            }
        }
    }

    args.push(OsString::from("--bind"));
    args.push(root.as_os_str().to_owned());
    args.push(root.as_os_str().to_owned());
    for flag in ["--dev", "/dev", "--proc", "/proc"] {
        args.push(OsString::from(flag));
    }

    let mut kept: Vec<(OsString, OsString)> = env
        .into_iter()
        .filter(|(name, _)| {
            name.to_str()
                .is_some_and(|name| KEPT_ENV.contains(&name) || name.starts_with("LC_"))
        })
        .collect();
    // `[execution].env_keep` names an intentional forward: the variable rides
    // into the sandbox exactly as the host profile keeps it.
    let kept_names: std::collections::BTreeSet<String> = kept
        .iter()
        .filter_map(|(name, _)| name.to_str().map(str::to_owned))
        .collect();
    for (name, value) in keep_env {
        let Some(name) = name.to_str() else { continue };
        if kept_names.contains(name) || !kept_env_name(name) {
            continue;
        }
        kept.push((OsString::from(name), value));
    }
    // HOME moves to the private tmp; toolchains found through the real home
    // keep working by naming their directories explicitly.
    if let Some(home) = home {
        for (name, directory) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            let path = home.join(directory);
            if !kept.iter().any(|(kept, _)| kept == name) && path.is_dir() {
                kept.push((OsString::from(name), path.into_os_string()));
            }
        }
    }
    kept.sort();
    kept.push((OsString::from("HOME"), OsString::from("/tmp")));
    for (name, value) in kept {
        args.push(OsString::from("--setenv"));
        args.push(name);
        args.push(value);
    }

    args.push(OsString::from("--chdir"));
    args.push(cwd.as_os_str().to_owned());
    args
}

/// Locate `bwrap` on `PATH` without running it.
fn bwrap_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join("bwrap"))
        .find(|candidate| candidate.is_file())
}

/// Put `command` at the head of its own process group on Unix.
///
/// A stop or a timeout then ends the command and everything it started, rather
/// than leaving grandchildren behind. Windows has no equivalent here; a tree
/// stop walks the parent relation with `taskkill /T`.
pub fn own_process_group(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = command;
    }
}

/// Kill a process and the children it started.
///
/// On Unix the process is expected to head its own group (see
/// [`own_process_group`]). On Windows the tree is walked by parent id.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: `kill` takes a signal number and an id; a negative id names a
        // process group. Failure (the group already gone) is ignored.
        unsafe {
            let _ = libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let mut command = Command::new("taskkill");
        filter_host_env(&mut command);
        let _ = command
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Kills the process group of `pid` when dropped, unless disarmed.
///
/// A future that is dropped on a timeout or a cancel never reaches the code
/// that would stop its child, so ownership has to travel with a guard.
#[derive(Debug)]
pub struct KillTree {
    pid: u32,
    armed: bool,
}

impl KillTree {
    /// A guard that will kill `pid`'s group on drop.
    #[must_use]
    pub fn new(pid: u32) -> Self {
        Self { pid, armed: true }
    }

    /// Keep the group alive: the process finished cleanly.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for KillTree {
    fn drop(&mut self) {
        if self.armed {
            kill_tree(self.pid);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn skill_directories_stay_readable_in_the_restricted_profile() {
        // The host filesystem is bound read-only, so a skill's files and
        // scripts stay visible; masking a skills directory would break every
        // skill that ships a helper.
        for skills in [".niki/skills", ".agents/skills"] {
            assert!(
                !super::SECRET_HOME_PATHS
                    .iter()
                    .any(|masked| skills.starts_with(masked) || masked.starts_with(skills)),
                "{skills} must not be masked"
            );
        }
    }

    use super::*;

    #[test]
    fn the_shell_is_named_and_can_run_a_line() {
        assert!(!SHELL.is_empty());
        let output = shell_command("printf niki")
            .output()
            .expect("the platform shell runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "niki");
    }

    #[test]
    fn the_profile_value_is_read_or_defaults_to_host() {
        assert_eq!(Profile::from_value(None), Profile::Host);
        assert_eq!(Profile::from_value(Some(" host ")), Profile::Host);
        assert_eq!(Profile::from_value(Some("restricted")), Profile::Restricted);
        assert_eq!(Profile::from_value(Some("sandbox")), Profile::Restricted);
        assert_eq!(Profile::from_value(Some("nonsense")), Profile::Host);
        assert_eq!(Profile::Host.label(), "host");
        assert_eq!(Profile::Restricted.label(), "restricted");
    }

    #[test]
    fn the_sandbox_arguments_keep_the_root_writable_and_cut_the_network() {
        let args = bwrap_args(Path::new("/work/a"), Path::new("/work"));
        let text: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for wanted in [
            "--die-with-parent",
            "--new-session",
            "--unshare-net",
            "--ro-bind",
            "--tmpfs",
            "--bind",
            "--chdir",
        ] {
            assert!(text.iter().any(|arg| arg == wanted), "missing {wanted}");
        }
        // `--bind /work /work`: the root is writable inside an otherwise
        // read-only filesystem, and the working directory is the requested one.
        let bind = text.iter().position(|arg| arg == "--bind").expect("bind");
        assert_eq!(text[bind + 1], "/work");
        assert_eq!(text[bind + 2], "/work");
        assert_eq!(text.last().map(String::as_str), Some("/work/a"));
    }

    #[test]
    fn the_sandbox_drops_secrets_from_the_environment_and_the_home_directory() {
        let home = tempfile::tempdir().expect("home");
        std::fs::create_dir_all(home.path().join(".ssh")).expect("ssh");
        std::fs::write(home.path().join(".netrc"), "machine x").expect("netrc");
        std::fs::create_dir_all(home.path().join(".cargo")).expect("cargo");
        let env = [
            ("PATH", "/usr/bin"),
            ("LC_ALL", "C.UTF-8"),
            ("ANTHROPIC_API_KEY", "sk-secret"),
            ("GITHUB_TOKEN", "ghp-secret"),
            ("HOME", "/home/someone"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let args = bwrap_args_with(
            Path::new("/work"),
            Path::new("/work"),
            Some(home.path()),
            env,
            [],
        );
        let text: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = text.join(" ");

        assert!(text.iter().any(|arg| arg == "--clearenv"));
        assert!(!joined.contains("sk-secret") && !joined.contains("ghp-secret"));
        assert!(joined.contains("--setenv PATH /usr/bin"));
        assert!(joined.contains("--setenv LC_ALL C.UTF-8"));
        assert!(joined.contains("--setenv HOME /tmp"));
        let cargo = home.path().join(".cargo");
        assert!(joined.contains(&format!("--setenv CARGO_HOME {}", cargo.display())));

        let ssh = std::fs::canonicalize(home.path().join(".ssh")).expect("canonical ssh");
        let netrc = std::fs::canonicalize(home.path().join(".netrc")).expect("canonical netrc");
        assert!(joined.contains(&format!("--tmpfs {}", ssh.display())));
        assert!(joined.contains(&format!("--ro-bind /dev/null {}", netrc.display())));
        // Masks come before the workspace bind, so the workspace wins.
        let mask = text
            .iter()
            .position(|arg| *arg == ssh.display().to_string())
            .expect("mask");
        let bind = text.iter().position(|arg| arg == "--bind").expect("bind");
        assert!(mask < bind);
    }

    #[cfg(unix)]
    #[test]
    fn the_sandbox_masks_resolved_secret_paths_under_a_symlinked_home() {
        let temp = tempfile::tempdir().expect("temp");
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        std::fs::create_dir_all(real.join(".ssh")).expect("ssh");
        std::fs::write(real.join(".netrc"), "machine x").expect("netrc");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let args = bwrap_args_with(Path::new("/work"), Path::new("/work"), Some(&link), [], []);
        let text: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = text.join(" ");
        let canonical = real.canonicalize().expect("canonical");

        assert!(joined.contains(&format!("--tmpfs {}", canonical.join(".ssh").display())));
        assert!(joined.contains(&format!(
            "--ro-bind /dev/null {}",
            canonical.join(".netrc").display()
        )));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_host_profile_still_builds_the_platform_shell() {
        let mut command = shell_command_for(
            Profile::Host,
            "printf niki",
            Path::new("/tmp"),
            Path::new("/tmp"),
        )
        .expect("host command");
        let output = command.output().expect("runs");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "niki");
    }

    /// Whether the dedicated sandbox job demands real confinement. When set, a
    /// missing bubblewrap fails this test instead of returning early.
    #[cfg(target_os = "linux")]
    fn require_sandbox() -> bool {
        std::env::var_os("NIKI_REQUIRE_SANDBOX")
            .is_some_and(|value| !value.is_empty() && value != "0")
    }

    /// Whether any process on the host still carries `marker` in its argv.
    #[cfg(target_os = "linux")]
    fn descendant_alive(marker: &str) -> bool {
        let needle = marker.as_bytes();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        entries.flatten().any(|entry| {
            let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                return false;
            };
            cmdline.windows(needle.len()).any(|window| window == needle)
        })
    }

    /// A real denial matrix. When `NIKI_REQUIRE_SANDBOX` is set (the dedicated
    /// CI sandbox job) a missing bubblewrap fails the test. Otherwise a
    /// developer machine without bubblewrap records the missing capability
    /// rather than claiming enforcement.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_restricted_profile_denies_outside_writes_and_network_but_allows_the_root() {
        let capability = restricted_capability();
        if !capability.available {
            assert!(
                !require_sandbox(),
                "bubblewrap is required for this run but unavailable: {}",
                capability.detail
            );
            eprintln!("skipped: {}", capability.detail);
            return;
        }
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        let inside = root.join("inside.txt");
        // `/var/tmp` is on the read-only host bind, unlike `/tmp` which the
        // sandbox replaces with a private tmpfs, so a write there must fail.
        let outside_directory = tempfile::Builder::new()
            .prefix("niki-sandbox-outside-")
            .tempdir_in("/var/tmp")
            .expect("outside tempdir");
        let outside = outside_directory.path().join("outside.txt");

        // A loopback listener on the host is the network canary: the host can
        // reach it, the private network namespace cannot, and it stays up.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        assert!(
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2))
                .is_ok(),
            "the host can reach the network canary"
        );

        // Under `/var/tmp` too, so the read-only host bind exposes these files
        // and only the profile's secret-path masks hide them.
        let home = tempfile::Builder::new()
            .prefix("niki-sandbox-home-")
            .tempdir_in("/var/tmp")
            .expect("fake home");
        std::fs::create_dir_all(home.path().join(".ssh")).expect("ssh");
        std::fs::write(home.path().join(".ssh").join("id_rsa"), "ssh-canary").expect("key");
        std::fs::write(home.path().join(".netrc"), "netrc-canary").expect("netrc");
        std::fs::create_dir_all(home.path().join(".aws")).expect("aws");
        std::fs::write(home.path().join(".aws").join("credentials"), "aws-canary")
            .expect("aws credentials");

        // `sleep` would drop a shell comment from its argv; python keeps the
        // marker argument so the host-side scan can still see a live process.
        let marker = format!("niki-sandbox-descendant-{}", std::process::id());
        let probe_marker = format!("{marker}-probe");
        let mut probe = Command::new("python3")
            .args(["-c", "import time; time.sleep(30)", &probe_marker])
            .spawn()
            .expect("host probe");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !descendant_alive(&probe_marker) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let saw_probe = descendant_alive(&probe_marker);
        let _ = probe.kill();
        let _ = probe.wait();
        assert!(
            saw_probe,
            "the descendant scan must see a live host process"
        );

        let script = format!(
            "touch ./inside.txt && printf inside-ok; \
             touch '{outside}' 2>/dev/null && printf outside-ok || printf outside-denied; \
             printf ' '; \
             python3 -c 'import socket; socket.create_connection((\"{ip}\", {port}), 2)' \
               2>/dev/null && printf net-ok || printf net-denied; \
             printf ' '; \
             [ -n \"$NIKI_SANDBOX_PROBE\" ] && printf env-leaked || printf env-clean; \
             printf ' '; \
             [ -n \"$NIKI_TEST_API_KEY\" ] && printf key-leaked || printf key-clean; \
             printf ' '; \
             if [ -n \"$(cat '{ssh}' 2>/dev/null)\" ]; then printf ssh-leaked; else printf ssh-hidden; fi; \
             printf ' '; \
             if [ -n \"$(cat '{netrc}' 2>/dev/null)\" ]; then printf netrc-leaked; else printf netrc-hidden; fi; \
             printf ' '; \
             if [ -n \"$(cat '{aws}' 2>/dev/null)\" ]; then printf aws-leaked; else printf aws-hidden; fi; \
             printf ' '; \
             python3 -c 'import subprocess; subprocess.Popen([\"python3\", \"-c\", \"import time; time.sleep(30)\", \"{marker}\"])' \
               2>/dev/null && printf spawned || printf spawn-failed",
            outside = outside.display(),
            ip = address.ip(),
            port = address.port(),
            ssh = home.path().join(".ssh").join("id_rsa").display(),
            netrc = home.path().join(".netrc").display(),
            aws = home.path().join(".aws").join("credentials").display(),
            marker = marker,
        );
        let args = bwrap_args_with(
            root,
            root,
            Some(home.path()),
            std::env::vars_os(),
            std::env::vars_os(),
        );
        let mut command = Command::new(bwrap_path().expect("bwrap"));
        command.args(args).arg("/bin/sh").arg("-c").arg(&script);
        command.env("NIKI_SANDBOX_PROBE", "secret");
        command.env("NIKI_TEST_API_KEY", "sk-canary");
        let output = command.output().expect("runs");
        let text = String::from_utf8_lossy(&output.stdout);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "the sandboxed shell failed: {text} / {errors}"
        );
        for wanted in [
            "inside-ok",
            "outside-denied",
            "net-denied",
            "env-clean",
            "key-clean",
            "ssh-hidden",
            "netrc-hidden",
            "aws-hidden",
            "spawned",
        ] {
            assert!(text.contains(wanted), "missing {wanted}: {text} / {errors}");
        }
        assert!(
            inside.exists(),
            "the workspace write is visible to the host"
        );
        assert!(!outside.exists(), "the outside write never landed");
        assert!(
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2))
                .is_ok(),
            "the network canary is still reachable from the host"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while descendant_alive(&marker) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            !descendant_alive(&marker),
            "a sandboxed descendant outlived its sandbox"
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_restricted_profile_is_refused_off_linux() {
        assert!(!restricted_capability().available);
        let error = shell_command_for(
            Profile::Restricted,
            "printf niki",
            Path::new("."),
            Path::new("."),
        )
        .expect_err("the restricted profile is Linux-only");
        assert!(
            error.message.contains("Linux only") && error.message.contains("refusing"),
            "{error}"
        );
    }
    #[test]
    fn registered_secret_values_are_redacted_from_messages() {
        super::set_credential_secret_values(&["public-dummy-marker-93ab".to_owned()]);
        let cleaned = super::redact_secrets(
            "mock returned HTTP 401: key public-dummy-marker-93ab was refused",
        );
        assert!(!cleaned.contains("public-dummy-marker-93ab"), "{cleaned}");
        assert!(cleaned.contains("[redacted]"), "{cleaned}");
    }

    #[test]
    fn the_host_filter_drops_credential_names_and_honors_the_keep_list() {
        // The registry is process-wide, so the test both feeds it and reads it
        // back through `shell_command` like a real child-spawn site would.
        super::set_credential_env_names(
            &["NIKI_TEST_KEY".to_owned()],
            &["NIKI_TEST_KEEP".to_owned()],
        );
        assert!(super::credential_env_name("NIKI_TEST_KEY"));
        assert!(super::credential_env_name("SOMETHING_TOKEN"));
        assert!(super::credential_env_name("SOMETHING_SECRET"));
        assert!(super::credential_env_name("SOMETHING_ELSE_API_KEY"));
        assert!(super::credential_env_name("AWS_SECRET_ACCESS_KEY"));
        assert!(super::credential_env_name("aws_secret_access_key"));
        assert!(super::credential_env_name("DB_PASSWORD"));
        assert!(super::credential_env_name("AWS_ACCESS_KEY_ID"));
        assert!(super::credential_env_name("API_KEY"));
        assert!(!super::credential_env_name("PATH"));
        assert!(!super::credential_env_name("NIKI_TEST_KEEP"));
        assert!(!super::credential_env_name("TOKEN_COUNT"));
        assert!(!super::credential_env_name("SECRET_ID"));
        assert!(!super::credential_env_name("KEYBOARD_LAYOUT"));

        let command = super::shell_command("true");
        let removed: Vec<String> = command
            .get_envs()
            .filter_map(|(name, value)| {
                let name = name.to_str()?;
                value.is_none().then(|| name.to_owned())
            })
            .collect();
        // Whatever this machine's environment holds, only credential-shaped
        // names are marked for removal, and a keep-list name never is.
        assert!(
            removed.iter().all(|name| super::credential_env_name(name)),
            "{removed:?}"
        );
        assert!(
            !removed.contains(&"NIKI_TEST_KEEP".to_owned()),
            "{removed:?}"
        );
        assert!(super::configured_env_name("NIKI_TEST_KEY"));
        assert!(!super::configured_env_name("SOMETHING_TOKEN"));
        assert!(super::kept_env_name("NIKI_TEST_KEEP"));
        assert!(!super::kept_env_name("PATH"));

        // The name scan behind `filter_host_env`, checked with a fixed
        // environment so the assertion does not depend on this machine.
        let scanned = super::credential_names_in([
            (OsString::from("NIKI_TEST_KEY"), OsString::from("v")),
            (OsString::from("PATH"), OsString::from("/usr/bin")),
            (OsString::from("SOMETHING_TOKEN"), OsString::from("v")),
            (OsString::from("NIKI_TEST_KEEP"), OsString::from("v")),
        ]);
        let mut scanned = scanned;
        scanned.sort();
        assert_eq!(scanned, ["NIKI_TEST_KEY", "SOMETHING_TOKEN"]);
    }

    #[test]
    fn the_restricted_profile_keeps_env_keep_names_but_not_other_secrets() {
        super::set_credential_env_names(
            &["NIKI_TEST_KEY".to_owned()],
            &["NIKI_TEST_KEEP".to_owned()],
        );
        let env = [
            ("PATH", "/usr/bin"),
            ("NIKI_TEST_KEEP", "wanted"),
            ("NIKI_TEST_KEY", "key-value"),
            ("SOMETHING_TOKEN", "token-value"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let args = super::bwrap_args_with(
            Path::new("/work"),
            Path::new("/work"),
            None,
            env.iter().cloned(),
            env.iter().cloned(),
        );
        let text: Vec<String> = args
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let joined = text.join(" ");
        assert!(
            joined.contains("--setenv NIKI_TEST_KEEP wanted"),
            "{joined}"
        );
        assert!(!joined.contains("key-value"), "{joined}");
        assert!(!joined.contains("token-value"), "{joined}");
        assert!(joined.contains("--setenv PATH /usr/bin"), "{joined}");
    }
}
