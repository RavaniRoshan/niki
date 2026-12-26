//! Takes: one prompt tried more than once, side by side, and one result kept.
//!
//! Each take is a separate headless run of this binary in its own git
//! worktree, started from a snapshot of the working tree as it is now —
//! uncommitted and untracked files included, ignored files not. Nothing a take
//! does touches the person's tree. `keep` applies one take's change to the
//! working tree only while that tree still matches the snapshot exactly, so a
//! keep never lands on top of work done since; otherwise it refuses and says
//! why. The worktrees live under the repository's git directory
//! (`niki-takes/<id>`), so they never show up as untracked files, and they are
//! removed on keep, on drop, and when the app ends.

use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// How a take is started: this binary and the flags it shares with the
/// session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeRunner {
    /// The executable that runs one headless turn.
    pub program: PathBuf,
    /// `--config`, when the session was started with one.
    pub config: Option<PathBuf>,
    /// `--allow`, the session's shell allow-list.
    pub allow: Option<String>,
    /// `--sandbox`, when the session forced one.
    pub sandbox: Option<String>,
    /// Variables set for each take on top of the inherited environment.
    pub env: Vec<(String, String)>,
}

/// Where one take is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeState {
    /// The run has not exited.
    Running,
    /// The run exited; its change and answer are summarised.
    Done(TakeSummary),
    /// The run could not start or its result could not be read.
    Failed(String),
}

/// What a finished take did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakeSummary {
    /// Files the take changed, created or removed.
    pub files: usize,
    /// Lines added across those files.
    pub added: usize,
    /// Lines removed across those files.
    pub removed: usize,
    /// Model turns the run took.
    pub steps: u64,
    /// Tool calls the run made.
    pub tool_calls: u64,
    /// How the run ended: `end_turn`, `error`, `step_limit`, …
    pub reason: String,
    /// The end of the run's answer, on one line.
    pub answer: String,
}

/// One attempt.
#[derive(Debug)]
pub struct Take {
    /// One-based, as `/takes keep <n>` names it.
    pub number: usize,
    /// The worktree root.
    pub dir: PathBuf,
    /// The run's JSONL events.
    log: PathBuf,
    child: Option<Child>,
    /// Where the take is.
    pub state: TakeState,
}

/// Takes of one prompt from one snapshot.
#[derive(Debug)]
pub struct TakeSet {
    /// The prompt every take was given.
    pub prompt: String,
    /// The repository's top level.
    repo: PathBuf,
    /// The session root inside the repository.
    relative: PathBuf,
    /// The snapshot commit every take started from.
    base_commit: String,
    /// The snapshot's tree, which `keep` compares the working tree against.
    base_tree: String,
    /// Where the worktrees and logs live.
    home: PathBuf,
    /// The takes, in order.
    pub takes: Vec<Take>,
}

/// Most takes one prompt may start.
pub const MAX_TAKES: usize = 3;

impl TakeSet {
    /// Snapshot the working tree under `root` and start `count` takes of
    /// `prompt`.
    ///
    /// # Errors
    ///
    /// Fails when `root` is not inside a git repository, the snapshot or a
    /// worktree cannot be made, or the first take cannot start.
    pub fn start(
        runner: &TakeRunner,
        root: &Path,
        prompt: &str,
        model: &str,
        mode: &str,
        system: Option<&str>,
        count: usize,
    ) -> Result<Self, String> {
        let repo = PathBuf::from(
            git(root, &["rev-parse", "--show-toplevel"])
                .map_err(|_| {
                    "takes need a git repository; this workspace is not in one".to_owned()
                })?
                .trim(),
        );
        let repo = fs::canonicalize(&repo).unwrap_or(repo);
        let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let relative = canonical_root
            .strip_prefix(&repo)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let common = PathBuf::from(git(&repo, &["rev-parse", "--git-common-dir"])?.trim());
        let common = if common.is_absolute() {
            common
        } else {
            repo.join(common)
        };
        let (base_commit, base_tree) = snapshot(&repo, true)?;
        let id = format!(
            "{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
            std::process::id()
        );
        let home = common.join("niki-takes").join(&id);
        fs::create_dir_all(&home).map_err(|error| format!("{}: {error}", home.display()))?;
        let system_file = match system {
            Some(text) => {
                let path = home.join("system.md");
                fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
                Some(path)
            }
            None => None,
        };

        let mut set = Self {
            prompt: prompt.to_owned(),
            repo,
            relative,
            base_commit,
            base_tree,
            home,
            takes: Vec::new(),
        };
        for number in 1..=count.clamp(1, MAX_TAKES) {
            let dir = set.home.join(format!("take-{number}"));
            let dir_text = dir.to_string_lossy().into_owned();
            if let Err(error) = git(
                &set.repo,
                &["worktree", "add", "--detach", &dir_text, &set.base_commit],
            ) {
                set.discard();
                return Err(format!("could not make take {number}'s worktree: {error}"));
            }
            let log = set.home.join(format!("take-{number}.jsonl"));
            let take_root = dir.join(&set.relative);
            let (child, state) = match spawn(
                runner,
                &take_root,
                &log,
                prompt,
                model,
                mode,
                system_file.as_deref(),
            ) {
                Ok(child) => (Some(child), TakeState::Running),
                Err(error) => (None, TakeState::Failed(error)),
            };
            set.takes.push(Take {
                number,
                dir,
                log,
                child,
                state,
            });
        }
        if set
            .takes
            .iter()
            .all(|take| matches!(take.state, TakeState::Failed(_)))
        {
            let reason = match &set.takes[0].state {
                TakeState::Failed(reason) => reason.clone(),
                _ => String::new(),
            };
            set.discard();
            return Err(format!("no take could start: {reason}"));
        }
        Ok(set)
    }

    /// Whether any take is still running.
    #[must_use]
    pub fn running(&self) -> bool {
        self.takes
            .iter()
            .any(|take| take.state == TakeState::Running)
    }

    /// Check on the running takes; returns the numbers that finished now.
    pub fn poll(&mut self) -> Vec<usize> {
        let mut finished = Vec::new();
        for take in &mut self.takes {
            let Some(child) = take.child.as_mut() else {
                continue;
            };
            if let Ok(None) = child.try_wait() {
                continue;
            }
            take.child = None;
            take.state = match summarise(take, &self.base_commit) {
                Ok(summary) => TakeState::Done(summary),
                Err(error) => TakeState::Failed(error),
            };
            finished.push(take.number);
        }
        finished
    }

    /// The change take `number` made, as a `git diff` against the snapshot.
    ///
    /// # Errors
    ///
    /// Fails for an unknown or unfinished take, or when git cannot diff it.
    pub fn patch(&self, number: usize) -> Result<String, String> {
        let take = self.finished(number)?;
        stage(&take.dir)?;
        git(
            &take.dir,
            &[
                "diff",
                "--cached",
                "--binary",
                "--no-color",
                "--no-ext-diff",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                &self.base_commit,
            ],
        )
    }

    /// Apply take `number`'s change to the working tree, then remove every
    /// take.
    ///
    /// # Errors
    ///
    /// Refuses when the working tree no longer matches the snapshot, and
    /// fails when the take is unknown, unfinished or empty, or git cannot
    /// apply its change.
    pub fn keep(&mut self, number: usize) -> Result<String, String> {
        let patch = self.patch(number)?;
        if patch.trim().is_empty() {
            return Err(format!(
                "take {number} changed nothing; there is nothing to keep"
            ));
        }
        let (_, current) = snapshot(&self.repo, false)?;
        if current != self.base_tree {
            return Err(
                "the working tree changed after the takes started, so keeping one could \
                 overwrite that work; nothing was applied. `/takes diff <n>` shows the change \
                 to copy by hand, or `/takes drop` and start again"
                    .to_owned(),
            );
        }
        apply(&self.repo, &patch)?;
        let summary = match &self.finished(number)?.state {
            TakeState::Done(summary) => summary.clone(),
            _ => TakeSummary::default(),
        };
        self.discard();
        Ok(format!(
            "kept take {number}: {} changed, +{} -{}; the other takes were removed",
            plural(summary.files, "file"),
            summary.added,
            summary.removed
        ))
    }

    /// Stop every take and remove the worktrees and logs.
    pub fn discard(&mut self) {
        for take in &mut self.takes {
            if let Some(mut child) = take.child.take() {
                niki_exec::kill_tree(child.id());
                let _ = child.wait();
            }
            let dir = take.dir.to_string_lossy().into_owned();
            let _ = git(&self.repo, &["worktree", "remove", "--force", &dir]);
        }
        self.takes.clear();
        let _ = fs::remove_dir_all(&self.home);
        let _ = git(&self.repo, &["worktree", "prune"]);
    }

    /// One line per take for `/takes`.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("takes of: {}", one_line(&self.prompt, 80))];
        for take in &self.takes {
            let line = match &take.state {
                TakeState::Running => format!("take {} · running", take.number),
                TakeState::Failed(reason) => {
                    format!("take {} · failed · {}", take.number, one_line(reason, 120))
                }
                TakeState::Done(summary) => format!(
                    "take {} · {} · {} +{} -{} · {} · {} · {}",
                    take.number,
                    summary.reason,
                    plural(summary.files, "file"),
                    summary.added,
                    summary.removed,
                    plural(usize::try_from(summary.steps).unwrap_or(0), "step"),
                    plural(
                        usize::try_from(summary.tool_calls).unwrap_or(0),
                        "tool call"
                    ),
                    if summary.answer.is_empty() {
                        "no answer text".to_owned()
                    } else {
                        one_line(&summary.answer, 120)
                    }
                ),
            };
            lines.push(line);
        }
        lines
    }

    fn finished(&self, number: usize) -> Result<&Take, String> {
        let take = self
            .takes
            .iter()
            .find(|take| take.number == number)
            .ok_or_else(|| {
                format!(
                    "there is no take {number}; this set has {}",
                    plural(self.takes.len(), "take")
                )
            })?;
        match &take.state {
            TakeState::Done(_) => Ok(take),
            TakeState::Running => Err(format!("take {number} is still running")),
            TakeState::Failed(reason) => Err(format!("take {number} failed: {reason}")),
        }
    }
}

impl Drop for TakeSet {
    fn drop(&mut self) {
        self.discard();
    }
}

/// Start one headless run in `root`, its events written to `log`.
fn spawn(
    runner: &TakeRunner,
    root: &Path,
    log: &Path,
    prompt: &str,
    model: &str,
    mode: &str,
    system: Option<&Path>,
) -> Result<Child, String> {
    let stdout = File::create(log).map_err(|error| format!("{}: {error}", log.display()))?;
    let errors = log.with_extension("stderr");
    let stderr = File::create(&errors).map_err(|error| format!("{}: {error}", errors.display()))?;
    let mut command = Command::new(&runner.program);
    niki_exec::filter_host_env(&mut command);
    command.arg("-n").arg(prompt).arg("--root").arg(root).args([
        "--mode",
        mode,
        "--ephemeral",
        "--quiet",
        "--output-format",
        "jsonl",
    ]);
    if !model.trim().is_empty() {
        command.args(["--model", model]);
    }
    if let Some(config) = &runner.config {
        command.arg("--config").arg(config);
    }
    if let Some(allow) = &runner.allow {
        command.args(["--allow", allow]);
    }
    if let Some(sandbox) = &runner.sandbox {
        command.args(["--sandbox", sandbox]);
    }
    if let Some(system) = system {
        command.arg("--system-file").arg(system);
    }
    command.envs(runner.env.iter().map(|(name, value)| (name, value)));
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    niki_exec::own_process_group(&mut command);
    command
        .spawn()
        .map_err(|error| format!("{}: {error}", runner.program.display()))
}

/// Read a finished take: the size of its change and the end of its run.
fn summarise(take: &Take, base: &str) -> Result<TakeSummary, String> {
    stage(&take.dir)?;
    let numstat = git(&take.dir, &["diff", "--cached", "--numstat", base])?;
    let mut summary = TakeSummary::default();
    for line in numstat.lines() {
        let mut fields = line.split('\t');
        let added = fields.next().unwrap_or("0");
        let removed = fields.next().unwrap_or("0");
        summary.files += 1;
        summary.added += added.parse::<usize>().unwrap_or(0);
        summary.removed += removed.parse::<usize>().unwrap_or(0);
    }
    let events = fs::read_to_string(&take.log).unwrap_or_default();
    let mut answer = String::new();
    let mut error = None;
    for line in events.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match value.get("type").and_then(serde_json::Value::as_str) {
            Some("text") => {
                if let Some(delta) = value.get("delta").and_then(serde_json::Value::as_str) {
                    answer.push_str(delta);
                }
            }
            Some("tool_call") => answer.clear(),
            Some("error") => {
                error = value
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            Some("end") => {
                summary.reason = value
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("ended")
                    .to_owned();
                summary.steps = value
                    .get("steps")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                summary.tool_calls = value
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
            }
            _ => {}
        }
    }
    if summary.reason.is_empty() {
        let stderr = fs::read_to_string(take.log.with_extension("stderr")).unwrap_or_default();
        return Err(error.unwrap_or_else(|| {
            let last = stderr.lines().rev().find(|line| !line.trim().is_empty());
            last.map_or_else(
                || "the run ended without a result".to_owned(),
                str::to_owned,
            )
        }));
    }
    summary.answer = answer.trim().to_owned();
    if let Some(error) = error {
        summary.answer = format!("error: {error}");
    }
    Ok(summary)
}

/// Record every change in a take's worktree in its own index, so new files
/// count. The take's index is its own; the person's is never touched.
fn stage(dir: &Path) -> Result<(), String> {
    git(dir, &["add", "-A"]).map(|_| ())
}

/// The working tree as a commit and its tree: tracked changes and untracked
/// files that are not ignored, read through a scratch index so the person's
/// index is left alone. `commit` is false when only the tree is needed.
fn snapshot(repo: &Path, commit: bool) -> Result<(String, String), String> {
    let index = PathBuf::from(git(repo, &["rev-parse", "--git-path", "niki-takes-index"])?.trim());
    let index = if index.is_absolute() {
        index
    } else {
        repo.join(index)
    };
    let _ = fs::remove_file(&index);
    let with_index = |args: &[&str]| git_env(repo, args, &[("GIT_INDEX_FILE", &index)]);
    let head = git(repo, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok();
    let read = match &head {
        Some(_) => with_index(&["read-tree", "HEAD"]),
        None => with_index(&["read-tree", "--empty"]),
    };
    let result = read
        .and_then(|_| with_index(&["add", "-A"]))
        .and_then(|_| with_index(&["write-tree"]));
    let _ = fs::remove_file(&index);
    let tree = result?.trim().to_owned();
    if !commit {
        return Ok((String::new(), tree));
    }
    let mut args = vec!["commit-tree", tree.as_str(), "-m", "niki takes snapshot"];
    let parent = head.map(|head| head.trim().to_owned());
    if let Some(parent) = &parent {
        args.extend(["-p", parent.as_str()]);
    }
    let identity = [
        ("GIT_AUTHOR_NAME", Path::new("Niki takes")),
        ("GIT_AUTHOR_EMAIL", Path::new("niki@localhost")),
        ("GIT_COMMITTER_NAME", Path::new("Niki takes")),
        ("GIT_COMMITTER_EMAIL", Path::new("niki@localhost")),
    ];
    let commit = git_env(repo, &args, &identity)?.trim().to_owned();
    Ok((commit, tree))
}

/// Apply a patch to the working tree, not the index.
fn apply(repo: &Path, patch: &str) -> Result<(), String> {
    let mut command = Command::new("git");
    niki_exec::filter_host_env(&mut command);
    let mut child = command
        .arg("-C")
        .arg(repo)
        .args(["apply", "--binary", "--whitespace=nowarn", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("git: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|error| format!("git apply: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("git apply: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git apply refused the change: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_env(dir, args, &[])
}

fn git_env(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String, String> {
    let mut command = Command::new("git");
    niki_exec::filter_host_env(&mut command);
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .stdin(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().map_err(|error| format!("git: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

fn one_line(text: &str, limit: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let kept: String = flat.chars().take(limit.saturating_sub(1)).collect();
    format!("{kept}…")
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    /// A repository with one commit, an uncommitted edit and an untracked
    /// file, and a stand-in for the binary that edits the worktree it is given.
    #[cfg(unix)]
    fn fixture() -> (tempfile::TempDir, PathBuf, TakeRunner) {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        run(&repo, &["init", "-q"]);
        fs::write(repo.join("lib.txt"), "one\n").expect("write");
        fs::write(repo.join(".gitignore"), "ignored.txt\n").expect("write");
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-qm", "init"]);
        fs::write(repo.join("lib.txt"), "one\ntwo\n").expect("edit");
        fs::write(repo.join("notes.txt"), "untracked\n").expect("untracked");
        fs::write(repo.join("ignored.txt"), "secret\n").expect("ignored");

        // `--root <dir>` is the third argument pair the runner passes; the
        // script appends a line naming the take's prompt and ends with a
        // JSONL `end` event, the way `niki -n --output-format jsonl` does.
        let script = temp.path().join("fake-niki.sh");
        fs::write(
            &script,
            "#!/bin/sh\nprompt=\"$2\"\nroot=\"$4\"\n\
             echo \"$prompt\" >> \"$root/lib.txt\"\n\
             [ -f \"$root/notes.txt\" ] && echo seen >> \"$root/lib.txt\"\n\
             [ -f \"$root/ignored.txt\" ] && echo leaked >> \"$root/lib.txt\"\n\
             printf '%s\\n' '{\"type\":\"text\",\"delta\":\"did it\"}' \
             '{\"type\":\"end\",\"reason\":\"end_turn\",\"steps\":2,\"tool_calls\":1}'\n",
        )
        .expect("script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let runner = TakeRunner {
            program: script,
            config: None,
            allow: None,
            sandbox: None,
            env: Vec::new(),
        };
        (temp, repo, runner)
    }

    #[cfg(unix)]
    fn wait(set: &mut TakeSet) {
        for _ in 0..200 {
            set.poll();
            if !set.running() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("the takes did not finish");
    }

    #[cfg(unix)]
    #[test]
    fn takes_start_from_the_working_tree_and_keep_applies_one() {
        let (_temp, repo, runner) = fixture();
        let mut set =
            TakeSet::start(&runner, &repo, "add three", "m:x", "auto", None, 2).expect("start");
        assert_eq!(set.takes.len(), 2);
        wait(&mut set);
        let lines = set.lines();
        assert!(lines[1].contains("end_turn · 1 file +2 -0"), "{lines:?}");
        assert!(lines[1].ends_with("did it"), "{lines:?}");

        let patch = set.patch(1).expect("patch");
        assert!(patch.contains("+add three"), "{patch}");
        assert!(
            patch.contains("+seen"),
            "the untracked file was in the snapshot"
        );
        assert!(!patch.contains("leaked"), "an ignored file was not copied");
        assert_eq!(
            fs::read_to_string(repo.join("lib.txt")).expect("read"),
            "one\ntwo\n",
            "a take never touches the working tree"
        );

        let home = set.home.clone();
        let kept = set.keep(1).expect("keep");
        assert!(kept.starts_with("kept take 1: 1 file changed"), "{kept}");
        assert_eq!(
            fs::read_to_string(repo.join("lib.txt")).expect("read"),
            "one\ntwo\nadd three\nseen\n"
        );
        assert!(set.takes.is_empty(), "every take is removed after a keep");
        assert!(!home.exists());
        let worktrees = git(&repo, &["worktree", "list"]).expect("list");
        assert_eq!(worktrees.lines().count(), 1, "{worktrees}");
    }

    #[cfg(unix)]
    #[test]
    fn keep_refuses_when_the_working_tree_moved() {
        let (_temp, repo, runner) = fixture();
        let mut set =
            TakeSet::start(&runner, &repo, "add three", "m:x", "auto", None, 1).expect("start");
        wait(&mut set);
        fs::write(repo.join("lib.txt"), "the person kept typing\n").expect("edit");
        let refused = set.keep(1).expect_err("refused");
        assert!(
            refused.contains("changed after the takes started"),
            "{refused}"
        );
        assert_eq!(
            fs::read_to_string(repo.join("lib.txt")).expect("read"),
            "the person kept typing\n",
            "nothing was applied"
        );
        assert_eq!(set.takes.len(), 1, "the take is still there to look at");
        set.discard();
        assert_eq!(
            git(&repo, &["worktree", "list"])
                .expect("list")
                .lines()
                .count(),
            1
        );
    }

    #[test]
    fn a_directory_outside_git_is_refused() {
        let temp = tempfile::tempdir().expect("temp");
        let runner = TakeRunner {
            program: PathBuf::from("niki"),
            config: None,
            allow: None,
            sandbox: None,
            env: Vec::new(),
        };
        let error =
            TakeSet::start(&runner, temp.path(), "x", "m:x", "auto", None, 2).expect_err("refused");
        assert!(error.contains("git repository"), "{error}");
    }
}
