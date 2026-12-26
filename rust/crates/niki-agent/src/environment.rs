//! The facts about the machine and workspace the model is told up front.
//!
//! A model that does not know the platform guesses the shell syntax; one that
//! does not know the date guesses which release is current; one that does not
//! know the branch has to spend a step asking. These are read once when an
//! agent first builds a request and kept for its life, so the system prompt is
//! a stable prefix a provider can cache.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// The environment section appended to the system prompt.
#[must_use]
pub fn describe(root: &Path) -> String {
    let mut lines = vec![
        "# Environment".to_owned(),
        format!("- Workspace root: {}", root.display()),
        format!(
            "- Platform: {} ({}); shell commands run through `{}`",
            std::env::consts::OS,
            std::env::consts::ARCH,
            niki_exec::SHELL
        ),
    ];
    if let Some(date) = today() {
        lines.push(format!("- Date: {date}"));
    }
    lines.push(format!("- Git: {}", git_summary(root)));
    lines.join("\n")
}

/// Today's date in UTC as `YYYY-MM-DD`.
fn today() -> Option<String> {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let days = i64::try_from(seconds / 86_400).ok()?;
    let (year, month, day) = civil_from_days(days);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Convert days since 1970-01-01 to a proleptic Gregorian date.
///
/// Howard Hinnant's `civil_from_days`, exact for every date this program will
/// see and free of a calendar dependency.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// The branch and the size of the uncommitted change, in one line.
fn git_summary(root: &Path) -> String {
    let Some(branch) = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]) else {
        return "not a git repository (or git is not installed)".to_owned();
    };
    let branch = branch.trim();
    let branch = if branch == "HEAD" {
        "a detached HEAD".to_owned()
    } else {
        format!("branch `{branch}`")
    };
    // Untracked files are left out: listing them walks the whole tree, which
    // is slow in a large repository and says little about the task.
    match git(root, &["status", "--porcelain", "--untracked-files=no"]) {
        Some(status) => match status.lines().filter(|line| !line.is_empty()).count() {
            0 => format!("{branch}, no uncommitted changes to tracked files at session start"),
            1 => format!("{branch}, 1 tracked file with uncommitted changes at session start"),
            count => {
                format!("{branch}, {count} tracked files with uncommitted changes at session start")
            }
        },
        None => branch,
    }
}

/// Run one read-only git command in `root`, returning stdout on success.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    niki_exec::filter_host_env(&mut command);
    let output = command
        .arg("-C")
        .arg(root)
        .args(["--no-optional-locks", "-c", "core.quotepath=off"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_become_calendar_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(20_789), (2026, 12, 2));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn a_plain_directory_is_described_without_git() {
        let dir = tempfile::tempdir().expect("dir");
        let text = describe(dir.path());
        assert!(text.starts_with("# Environment\n"), "{text}");
        assert!(text.contains(&dir.path().display().to_string()));
        assert!(text.contains(std::env::consts::OS));
        assert!(text.contains("- Date: "));
        assert!(text.contains("not a git repository"), "{text}");
    }
}
