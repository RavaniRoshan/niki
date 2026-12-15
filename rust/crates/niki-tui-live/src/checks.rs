//! What each shell call actually did, kept separately from its output text.
//!
//! The checks pane exists so a nonzero exit can never look like a passing
//! test: the badge reads [`CheckExit`], which comes from the process outcome,
//! never from whether the tool dispatch succeeded and never from the text the
//! model reads. A zero exit with no parsed assertions is called a successful
//! command, not a passed test, because this build has no test-result parser.
//!
//! A check records the edit serial it finished at. A later file mutation makes
//! it stale; the pane keeps the result visible and says so, rather than
//! silently presenting old evidence as current.

use std::path::{Path, PathBuf};

use niki_tools::{CommandOutcome, ProcessInfo};

/// Lines of a command's output the pane keeps for display.
pub const MAX_TAIL_LINES: usize = 120;
/// Bytes of a command's output the pane keeps for display.
pub const MAX_TAIL_BYTES: usize = 16 * 1024;

/// What the process did, independent of whether the tool call dispatched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckExit {
    /// The process returned this exit code.
    Exited(i32),
    /// The process ended on a signal, so there is no exit code.
    Signalled,
    /// The shell call failed before a process outcome was reported.
    ///
    /// This covers a refusal, a spawn error and a timeout together: the event
    /// carries no typed reason yet, so the pane says `error` and shows the
    /// tool's text rather than guessing which one it was.
    Error,
}

impl CheckExit {
    /// The one phrase the badge shows.
    #[must_use]
    pub fn word(self) -> String {
        match self {
            Self::Exited(0) => "exited 0".to_owned(),
            Self::Exited(code) => format!("failed {code}"),
            Self::Signalled => "stopped".to_owned(),
            Self::Error => "error".to_owned(),
        }
    }
}

/// How a recorded check's inputs compare to the tree as it stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeState {
    /// The tree digest matches the one the check ran against.
    Same,
    /// Both sides have a digest and they differ: the tree moved after the run
    /// (an external edit or a branch switch).
    Moved,
    /// At least one side has no digest, so nothing can compare the inputs.
    Unverifiable,
}

/// One shell call, as the checks pane shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRecord {
    /// The id `/checks` and the pane list use.
    pub id: u64,
    /// The journal call id the result belongs to, when the turn had one.
    pub call_id: String,
    /// The command line as it was handed to the shell.
    pub command: String,
    /// The directory the command ran in.
    pub cwd: PathBuf,
    /// The process outcome, or `Error` when none was reported.
    pub exit: CheckExit,
    /// How long the process ran; zero when there is no outcome.
    pub duration_ms: u64,
    /// Bytes of stdout kept before the tool cap.
    pub stdout_bytes: u64,
    /// Bytes of stderr kept before the tool cap.
    pub stderr_bytes: u64,
    /// Whether the tool cut either stream at its cap.
    pub truncated: bool,
    /// The newest output, bounded for the pane.
    pub tail: String,
    /// Parsed assertion count, when a parser could count one. This build has
    /// no parser, so a recorded check always carries `None`.
    pub assertions: Option<usize>,
    /// The app's edit serial when the check completed.
    pub edit_serial: u64,
    /// A digest of `git HEAD` and `git status` when the check completed.
    ///
    /// An edit this process saw bumps the edit serial; an external edit or a
    /// branch switch moves this digest instead. Either makes the check stale:
    /// an old passing result must never read as proof of a newer build. A
    /// check outside a repository records `None` and reads `unverified`
    /// against the digest set, since nothing can tell its inputs apart.
    pub tree_digest: Option<String>,
}

impl CheckRecord {
    /// Record a completed shell call from its structured process outcome.
    #[must_use]
    pub fn from_outcome(
        id: u64,
        call_id: String,
        outcome: &CommandOutcome,
        output: &str,
        edit_serial: u64,
        tree_digest: Option<String>,
    ) -> Self {
        let exit = match outcome.exit_code {
            Some(code) => CheckExit::Exited(code),
            None => CheckExit::Signalled,
        };
        Self {
            id,
            call_id,
            command: outcome.command.clone(),
            cwd: outcome.cwd.clone(),
            exit,
            duration_ms: outcome.duration_ms,
            stdout_bytes: outcome.stdout_bytes,
            stderr_bytes: outcome.stderr_bytes,
            truncated: outcome.stdout_truncated || outcome.stderr_truncated,
            tail: bounded_tail(output),
            assertions: None,
            edit_serial,
            tree_digest,
        }
    }

    /// Record a shell call that failed before a process outcome existed.
    #[must_use]
    pub fn from_error(
        id: u64,
        call_id: String,
        command: String,
        cwd: PathBuf,
        output: &str,
        edit_serial: u64,
        tree_digest: Option<String>,
    ) -> Self {
        Self {
            id,
            call_id,
            command,
            cwd,
            exit: CheckExit::Error,
            duration_ms: 0,
            stdout_bytes: 0,
            stderr_bytes: 0,
            truncated: false,
            tail: bounded_tail(output),
            assertions: None,
            edit_serial,
            tree_digest,
        }
    }

    /// Whether a file changed after this check finished.
    #[must_use]
    pub fn stale_at(&self, current_serial: u64) -> bool {
        current_serial > self.edit_serial
    }

    /// How the tree this check ran against compares to the tree on disk now.
    ///
    /// An unknown digest never matches: without a record of the inputs, a
    /// passing result cannot be claimed as proof of the current build, so it
    /// reads unverifiable and asks to be rerun.
    #[must_use]
    pub fn tree_state(&self, current_digest: Option<&str>) -> TreeState {
        match (&self.tree_digest, current_digest) {
            (Some(then), Some(now)) if then == now => TreeState::Same,
            (Some(_), Some(_)) => TreeState::Moved,
            _ => TreeState::Unverifiable,
        }
    }

    /// Whether the tree this check ran against is not the tree on disk now.
    ///
    /// An unknown digest never matches: without a record of the inputs, a
    /// passing result cannot be claimed as proof of the current build, so it
    /// reads unverified and asks to be rerun.
    #[must_use]
    pub fn stale_against(&self, current_digest: Option<&str>) -> bool {
        self.tree_state(current_digest) != TreeState::Same
    }

    /// The badge word, with `stale` appended when the evidence is older than a
    /// later edit.
    #[must_use]
    pub fn badge(&self, current_serial: u64) -> String {
        if self.stale_at(current_serial) {
            format!("{} stale", self.exit.word())
        } else {
            self.exit.word()
        }
    }

    /// The lines the detail half of the pane shows.
    #[must_use]
    pub fn detail_lines(&self, current_serial: u64, current_digest: Option<&str>) -> Vec<String> {
        let mut lines = vec![format!("{}: {}", self.exit.word(), self.command)];
        lines.push(format!("cwd: {}", self.cwd.display()));
        if matches!(self.exit, CheckExit::Error) {
            lines.push("outcome: no process exit was reported".to_owned());
        } else {
            lines.push(format!(
                "duration: {} ms | stdout {} B | stderr {} B",
                self.duration_ms, self.stdout_bytes, self.stderr_bytes
            ));
        }
        if self.truncated {
            lines.push("output was cut at the tool cap".to_owned());
        }
        match self.assertions {
            Some(count) => lines.push(format!("assertions: {count}")),
            None => {
                lines.push("assertions: not counted (this build has no test parser)".to_owned());
            }
        }
        let evidence = if self.call_id.is_empty() {
            "evidence: host shell".to_owned()
        } else {
            format!("evidence: call {}", self.call_id)
        };
        lines.push(format!("{evidence} | edit serial {}", self.edit_serial));
        lines.push(if self.stale_at(current_serial) {
            "stale: a file changed after this run".to_owned()
        } else {
            "fresh: no file changed after this run".to_owned()
        });
        let (state_line, state_note) = match self.tree_state(current_digest) {
            TreeState::Same => ("the tree matches the one this run saw", ""),
            TreeState::Moved => (
                "stale: the tree changed after this run",
                " (external edit or branch switch); rerun before trusting it",
            ),
            // One side has no digest: the inputs cannot be compared, so the
            // claim stays unverified rather than stale-or-fresh.
            TreeState::Unverifiable => (
                "unverified: the inputs cannot be compared against a tree",
                "; rerun to confirm",
            ),
        };
        lines.push(format!("{state_line}{state_note}"));
        lines.push(String::new());
        lines.extend(self.tail.lines().map(str::to_owned));
        lines
    }

    /// What the attach action puts in the draft.
    #[must_use]
    pub fn attachment_text(&self, current_serial: u64) -> String {
        let stale = if self.stale_at(current_serial) {
            "[stale: a file changed after this check]\n"
        } else {
            ""
        };
        format!(
            "[check {}: {} in {}]\n{stale}{}\n",
            self.exit.word(),
            self.command,
            self.cwd.display(),
            self.tail
        )
    }
}

/// Keep the newest output, with one line saying earlier output was dropped.
#[must_use]
pub fn bounded_tail(text: &str) -> String {
    let mut cut = false;
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.len() > MAX_TAIL_LINES {
        lines = lines.split_off(lines.len() - MAX_TAIL_LINES);
        cut = true;
    }
    let mut kept = lines.join("\n");
    if kept.len() > MAX_TAIL_BYTES {
        let mut start = kept.len() - MAX_TAIL_BYTES;
        while !kept.is_char_boundary(start) {
            start += 1;
        }
        kept = kept[start..].to_owned();
        cut = true;
    }
    if cut {
        format!("[... earlier output omitted]\n{kept}")
    } else {
        kept
    }
}

/// The lines the process detail half of the pane shows.
#[must_use]
pub fn process_detail(info: &ProcessInfo) -> Vec<String> {
    let mut lines = vec![
        format!("{}: {}", info.state.label(), info.command),
        format!("cwd: {}", info.cwd.display()),
        format!(
            "pid: {} | elapsed: {:.1}s",
            info.pid
                .map_or_else(|| "none".to_owned(), |pid| pid.to_string()),
            info.elapsed.as_secs_f64()
        ),
        String::new(),
        "stdout:".to_owned(),
    ];
    let stdout = bounded_tail(&info.stdout.with_truncation_marker());
    if stdout.is_empty() {
        lines.push("(no output)".to_owned());
    } else {
        lines.extend(stdout.lines().map(str::to_owned));
    }
    lines.push(String::new());
    lines.push("stderr:".to_owned());
    let stderr = bounded_tail(&info.stderr.with_truncation_marker());
    if stderr.is_empty() {
        lines.push("(no output)".to_owned());
    } else {
        lines.extend(stderr.lines().map(str::to_owned));
    }
    lines
}

/// The command a shell tool call named, for a record made before the result.
#[must_use]
pub fn shell_command(arguments: &str, cwd: &Path) -> (String, PathBuf) {
    let parsed: serde_json::Value =
        serde_json::from_str(arguments).unwrap_or(serde_json::Value::Null);
    let command = parsed
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("(unknown command)")
        .to_owned();
    let directory = parsed
        .get("cwd")
        .and_then(serde_json::Value::as_str)
        .map_or_else(|| cwd.to_path_buf(), |path| cwd.join(path));
    (command, directory)
}

/// The number of lines [`CheckRecord::detail_lines`] will produce, for the
/// scroll bound. It runs over the bounded tail, so it stays cheap.
#[must_use]
pub fn detail_height(record: &CheckRecord, current_digest: Option<&str>) -> usize {
    record
        .detail_lines(record.edit_serial, current_digest)
        .len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(code: Option<i32>) -> CommandOutcome {
        CommandOutcome {
            command: "cargo test".to_owned(),
            cwd: PathBuf::from("/work"),
            exit_code: code,
            duration_ms: 12,
            stdout_bytes: 40,
            stderr_bytes: 0,
            stdout_truncated: false,
            stderr_truncated: false,
        }
    }

    fn record(code: Option<i32>, serial: u64) -> CheckRecord {
        CheckRecord::from_outcome(1, "1.1".to_owned(), &outcome(code), "ok\n", serial, None)
    }

    #[test]
    fn exit_zero_is_a_successful_command_not_a_passed_test() {
        let record = record(Some(0), 4);
        assert_eq!(record.exit.word(), "exited 0");
        assert_eq!(record.badge(4), "exited 0");
        let detail = record.detail_lines(4, None).join("\n");
        assert!(detail.contains("not counted"));
        assert!(!detail.contains("passed"));
    }

    #[test]
    fn a_nonzero_exit_never_reads_as_passing() {
        let record = record(Some(1), 4);
        assert_eq!(record.badge(4), "failed 1");
        let detail = record.detail_lines(4, None).join("\n");
        assert!(!detail.contains("exited 0"));
        assert!(!detail.contains(" passed"));
    }

    #[test]
    fn a_signal_is_stopped_not_failed() {
        let record = record(None, 4);
        assert_eq!(record.badge(4), "stopped");
    }

    #[test]
    fn an_error_without_a_process_outcome_says_so() {
        let record = CheckRecord::from_error(
            2,
            "1.2".to_owned(),
            "make test".to_owned(),
            PathBuf::from("/work"),
            "refused: manual approval",
            4,
            None,
        );
        assert_eq!(record.exit.word(), "error");
        let detail = record.detail_lines(4, None).join("\n");
        assert!(detail.contains("no process exit was reported"));
        assert!(detail.contains("refused: manual approval"));
    }

    #[test]
    fn a_tree_digest_change_invalidates_even_a_serial_fresh_check() {
        let mut outcome = outcome(Some(0));
        outcome.command = "cargo test".to_owned();
        let record = CheckRecord::from_outcome(
            1,
            "1.1".to_owned(),
            &outcome,
            "ok\n",
            4,
            Some("tree-a".to_owned()),
        );
        // Same serial, same digest: current evidence.
        assert!(!record.stale_at(4));
        assert!(!record.stale_against(Some("tree-a")));
        // An external edit or a branch switch moved the tree while the serial
        // stayed: the passing result must not read as proof of this build.
        assert!(record.stale_against(Some("tree-b")));
        let detail = record.detail_lines(4, Some("tree-b")).join("\n");
        assert!(
            detail.contains("the tree changed after this run"),
            "{detail}"
        );
        assert!(detail.contains("rerun before trusting it"));
        // The unchanged tree still reads fresh.
        let unchanged = record.detail_lines(4, Some("tree-a")).join("\n");
        assert!(unchanged.contains("the tree matches the one this run saw"));
        // And the verdict is named, not just boolean.
        assert_eq!(record.tree_state(Some("tree-a")), TreeState::Same);
        assert_eq!(record.tree_state(Some("tree-b")), TreeState::Moved);
        assert_eq!(record.tree_state(None), TreeState::Unverifiable);
    }

    #[test]
    fn a_check_without_a_comparable_digest_reads_unverified() {
        let record = record(Some(0), 4);
        // The check ran inside a repository but the reader has no digest:
        // nothing can compare, so the claim stays unverified.
        assert!(record.stale_against(Some("tree-b")));
        let detail = record.detail_lines(4, Some("tree-b")).join("\n");
        assert!(detail.contains("unverified"));
        assert!(detail.contains("rerun to confirm"));
        // And when neither side has a digest, the same holds.
        assert!(record.stale_against(None));
        let outside = record.detail_lines(4, None).join("\n");
        assert!(outside.contains("unverified"));
        assert_eq!(record.tree_state(None), TreeState::Unverifiable);
    }

    #[test]
    fn a_later_edit_marks_a_check_stale_but_keeps_it() {
        let record = record(Some(0), 4);
        assert!(!record.stale_at(4));
        assert!(record.stale_at(5));
        assert_eq!(record.badge(5), "exited 0 stale");
        assert!(
            record
                .detail_lines(5, None)
                .join("\n")
                .contains("stale: a file changed")
        );
        assert!(record.attachment_text(5).contains("[stale:"));
    }

    #[test]
    fn the_tail_keeps_the_end_and_marks_the_cut() {
        let long: String = (0..200).map(|line| format!("line {line}\n")).collect();
        let tail = bounded_tail(&long);
        assert!(tail.starts_with("[... earlier output omitted]"));
        assert!(tail.contains("line 199"));
        assert!(!tail.contains("line 0\n"));
        let flood = "x".repeat(MAX_TAIL_BYTES * 2);
        let tail = bounded_tail(&flood);
        assert!(tail.starts_with("[... earlier output omitted]"));
        assert!(tail.len() <= MAX_TAIL_BYTES + 40);
    }

    #[test]
    fn the_attachment_names_the_command_the_exit_and_the_directory() {
        let record = record(Some(2), 4);
        let text = record.attachment_text(4);
        assert!(text.contains("[check failed 2: cargo test in /work]"));
        assert!(text.contains("ok"));
    }

    #[test]
    fn a_shell_start_reads_its_command_and_directory() {
        let (command, cwd) = shell_command(
            r#"{"command":"cargo test","cwd":"crates/niki"}"#,
            Path::new("/work"),
        );
        assert_eq!(command, "cargo test");
        assert_eq!(cwd, PathBuf::from("/work/crates/niki"));
        let (command, cwd) = shell_command("not json", Path::new("/work"));
        assert_eq!(command, "(unknown command)");
        assert_eq!(cwd, PathBuf::from("/work"));
    }
}
