//! The local review summary: selected changes, check evidence and open decisions.
//!
//! The summary is written for another person to read without the conversation.
//! It carries the tested revision, the checks that are stale, the hunk a comment
//! is pinned to, and the approval that is still waiting. It never carries
//! conversation text, and it redacts the home path and anything that looks like
//! a credential before the text reaches the file.
//!
//! The renderer is pure: [`render`] takes plain data and returns Markdown, so
//! the redaction and the freshness rules are checked without a terminal.

use std::path::{Path, PathBuf};

use niki_render::DiffKind;
use niki_session::export::{self, ExportError};

use crate::change::{Anchor, ChangeEntry, ChangeHunk, ChangeSet};
use crate::checks::CheckRecord;

/// The data one review summary is rendered from.
pub struct Review<'a> {
    /// The session's title, or its first prompt.
    pub title: &'a str,
    /// The session id.
    pub session: &'a str,
    /// The workspace the session is rooted at.
    pub root: &'a str,
    /// The model identifier.
    pub model: &'a str,
    /// The approval mode in force.
    pub mode: &'a str,
    /// Whether the file tools may write.
    pub writes: &'a str,
    /// The product version.
    pub version: &'a str,
    /// Which change scope was collected, when one was.
    pub scope: Option<&'a str>,
    /// The collected change set, when one is on screen.
    pub changes: Option<&'a ChangeSet>,
    /// The pinned hunk, when one is.
    pub anchor: Option<&'a Anchor>,
    /// How the pinned hunk relates to the current view.
    pub anchor_state: &'a str,
    /// The checks this session recorded.
    pub checks: &'a [CheckRecord],
    /// The app's edit serial, so a check can be called stale.
    pub edit_serial: u64,
    /// The tree digest now, so a check whose tree moved since it ran (an
    /// external edit or a branch switch) reads stale, and one without a
    /// comparable digest reads unverified.
    pub tree_digest: Option<&'a str>,
    /// The command an approval is waiting for, when one is.
    pub decision: Option<&'a str>,
    /// The home path to redact, when the platform has one.
    pub home: Option<&'a str>,
}

/// Lines of a command's tail the summary keeps for a failed or stale check.
pub const TAIL_LINES: usize = 20;
/// Lines of one hunk the summary keeps before marking it cut.
pub const HUNK_LINES: usize = 400;

/// Render the review summary as Markdown.
#[must_use]
pub fn render(review: &Review<'_>) -> String {
    let clean = |text: &str| redact(text, review.home);
    let mut out = String::new();
    out.push_str("# Review — ");
    out.push_str(&clean(review.title));
    out.push_str("\n\n");

    out.push_str(&format!(
        "Session `{}` · workspace `{}` · niki {}\n",
        clean(review.session),
        clean(review.root),
        review.version
    ));
    out.push_str(&format!(
        "Model `{}` · approval `{}` · `{}`\n",
        clean(review.model),
        review.mode,
        review.writes
    ));

    let stale = stale_checks(review.checks, review.edit_serial).count();
    let unverified_tree = review
        .checks
        .iter()
        .filter(|check| check.stale_against(review.tree_digest))
        .count();
    match (review.scope, review.changes) {
        (Some(scope), Some(changes)) => {
            let hunks: usize = changes.entries.iter().map(|entry| entry.hunks.len()).sum();
            out.push_str(&format!(
                "Changes: {scope} · revision {} · {} file(s), {hunks} hunk(s)\n",
                short_revision(&changes.revision()),
                changes.entries.len()
            ));
        }
        _ => out.push_str("Changes: none collected\n"),
    }
    out.push_str(&format!(
        "Checks: {} recorded · {stale} stale after an edit · {unverified_tree} against a changed or unknown tree\n",
        review.checks.len()
    ));
    out.push_str(
        "\nNo conversation text is included. The home path and values that look like credentials are redacted.\n",
    );

    out.push_str("\n## Selected change\n\n");
    match (review.changes, review.anchor) {
        (Some(changes), Some(anchor)) => match changes.hunk_at(anchor) {
            Some((entry, change)) => {
                out.push_str(&format!(
                    "### {} · {} · pinned {}\n\n",
                    clean(&anchor.range_label()),
                    entry.owner.word(),
                    review.anchor_state
                ));
                push_hunk(&mut out, change, &clean);
            }
            None => out.push_str(&format!(
                "The pinned hunk `{}` is {} in the collected view; the original range is kept.\n",
                clean(&anchor.range_label()),
                review.anchor_state
            )),
        },
        (Some(changes), None) => {
            if changes.entries.is_empty() {
                out.push_str("No files changed in this view.\n");
            }
            for entry in &changes.entries {
                push_entry(&mut out, entry, &clean);
            }
            if let Some(withheld) = &changes.withheld {
                out.push_str(&format!("\n{withheld}\n"));
            }
        }
        (None, Some(anchor)) => out.push_str(&format!(
            "Pinned `{}`; no change set was collected.\n",
            clean(&anchor.range_label())
        )),
        (None, None) => out.push_str("No change set was collected.\n"),
    }

    out.push_str("\n## Checks\n\n");
    if review.checks.is_empty() {
        out.push_str("No checks were recorded.\n");
    } else {
        for check in review.checks {
            push_check(&mut out, check, review.edit_serial, &clean);
        }
    }

    out.push_str("\n## Unresolved decisions\n\n");
    match review.decision {
        Some(command) => {
            out.push_str(&format!("- approval pending: `{}`\n", clean(command)));
        }
        None => out.push_str("- None.\n"),
    }
    out
}

/// Write the rendered summary inside `root`, or to the path named.
///
/// # Errors
///
/// Returns [`ExportError::OutsideRoot`] for a path outside the workspace and
/// [`ExportError::Io`] when the file cannot be written. An existing file is
/// never replaced.
pub fn write(
    review: &Review<'_>,
    root: &Path,
    requested: Option<&str>,
) -> Result<PathBuf, ExportError> {
    let text = render(review);
    let name = format!("niki-review-{}.md", review.session);
    export::write_text(root, requested, &name, &text)
}

fn stale_checks(checks: &[CheckRecord], edit_serial: u64) -> impl Iterator<Item = &CheckRecord> {
    checks
        .iter()
        .filter(move |check| check.edit_serial != edit_serial)
}

fn push_entry(out: &mut String, entry: &ChangeEntry, clean: &impl Fn(&str) -> String) {
    out.push_str(&format!(
        "### {} · {} · +{} -{}\n\n",
        clean(&entry.path),
        entry.owner.word(),
        entry.additions,
        entry.deletions
    ));
    if let Some(note) = &entry.note {
        out.push_str(&format!("{}\n\n", clean(note)));
    }
    if entry.hunks.is_empty() && entry.note.is_none() {
        out.push_str("No hunks in this file.\n\n");
    }
    for change in &entry.hunks {
        push_hunk(out, change, clean);
    }
}

fn push_hunk(out: &mut String, change: &ChangeHunk, clean: &impl Fn(&str) -> String) {
    let hunk = &change.hunk;
    out.push_str("```diff\n");
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        hunk.old_start,
        hunk.lines
            .iter()
            .filter(|line| line.old_no.is_some())
            .count(),
        hunk.new_start,
        hunk.lines
            .iter()
            .filter(|line| line.new_no.is_some())
            .count()
    ));
    for (index, line) in hunk.lines.iter().enumerate() {
        if index == HUNK_LINES {
            out.push_str("... (the hunk is longer than the summary keeps)\n");
            break;
        }
        let marker = match line.kind {
            DiffKind::Add => '+',
            DiffKind::Remove => '-',
            DiffKind::Context => ' ',
        };
        out.push(marker);
        out.push_str(&clean(&line.text));
        out.push('\n');
    }
    out.push_str("```\n\n");
}

fn push_check(
    out: &mut String,
    check: &CheckRecord,
    edit_serial: u64,
    clean: &impl Fn(&str) -> String,
) {
    let freshness = if check.edit_serial == edit_serial {
        "current"
    } else {
        "stale"
    };
    out.push_str(&format!(
        "- `{}` in `{}` · {} · {} ms · {freshness}\n",
        clean(&check.command),
        clean(&check.cwd.display().to_string()),
        check.exit.word(),
        check.duration_ms
    ));
    if check.truncated {
        out.push_str("  - output was cut at the tool cap\n");
    }
    if check.assertions.is_none() {
        out.push_str("  - assertions: not counted (this build has no test parser)\n");
    }
    if check.exit != crate::checks::CheckExit::Exited(0) || freshness == "stale" {
        for line in check.tail.lines().take(TAIL_LINES) {
            out.push_str(&format!("  > {}\n", clean(line)));
        }
        if check.tail.lines().count() > TAIL_LINES {
            out.push_str("  > ... (the tail is longer than the summary keeps)\n");
        }
    }
}

fn short_revision(revision: &str) -> &str {
    &revision[..revision.len().min(12)]
}

/// Replace the home path and anything that looks like a credential.
#[must_use]
pub fn redact(text: &str, home: Option<&str>) -> String {
    let mut out = text.to_owned();
    if let Some(home) = home
        && !home.is_empty()
        && out.contains(home)
    {
        out = out.replace(home, "~");
    }
    let out = redact_bearer(&out);
    let out = redact_prefixed(&out);
    let out = redact_assignments(&out);
    niki_exec::redact_secrets(&out)
}

const SECRET_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "access_key",
    "private_key",
    "secret",
    "password",
    "passwd",
    "credential",
    "authorization",
    "token",
];

const TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "github_pat_",
    "glpat-",
    "npm_",
    "pypi-",
    "AIza",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
];

fn word_start(bytes: &[u8], index: usize) -> bool {
    index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_')
}

fn redact_bearer(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut last = 0;
    let mut index = 0;
    while index + 6 <= text.len() {
        let bearer =
            bytes[index..index + 6].eq_ignore_ascii_case(b"bearer") && word_start(bytes, index);
        if !bearer {
            index += 1;
            continue;
        }
        let mut start = index + 6;
        while start < bytes.len() && bytes[start].is_ascii_whitespace() {
            start += 1;
        }
        let mut end = start;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && bytes[end] != b'"'
            && bytes[end] != b'\''
        {
            end += 1;
        }
        if end > start {
            out.push_str(&text[last..start]);
            out.push_str("[redacted]");
            last = end;
            index = end;
        } else {
            index += 1;
        }
    }
    out.push_str(&text[last..]);
    out
}

fn redact_prefixed(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut last = 0;
    let mut index = 0;
    while index < text.len() {
        let mut hit = None;
        for prefix in TOKEN_PREFIXES {
            if index + prefix.len() <= text.len()
                && bytes[index..index + prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
                && word_start(bytes, index)
            {
                hit = Some(*prefix);
                break;
            }
        }
        let Some(prefix) = hit else {
            index += 1;
            continue;
        };
        let mut end = index + prefix.len();
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
        {
            end += 1;
        }
        if end.saturating_sub(index + prefix.len()) < 8 {
            index += 1;
            continue;
        }
        out.push_str(&text[last..index]);
        out.push_str(prefix);
        out.push_str("[redacted]");
        last = end;
        index = end;
    }
    out.push_str(&text[last..]);
    out
}

fn redact_assignments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut last = 0;
    let mut index = 0;
    while index < text.len() {
        if !text.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let mut found = None;
        for key in SECRET_KEYS {
            if index + key.len() > text.len()
                || !bytes[index..index + key.len()].eq_ignore_ascii_case(key.as_bytes())
                || !word_start(bytes, index)
            {
                continue;
            }
            let mut separator = index + key.len();
            while separator < bytes.len() && (bytes[separator] == b' ' || bytes[separator] == b'\t')
            {
                separator += 1;
            }
            if separator < bytes.len() && (bytes[separator] == b'=' || bytes[separator] == b':') {
                found = Some(separator);
                break;
            }
        }
        let Some(separator) = found else {
            index += 1;
            continue;
        };
        let mut value = separator + 1;
        while value < bytes.len() && (bytes[value] == b' ' || bytes[value] == b'\t') {
            value += 1;
        }
        let mut end = value;
        if value < bytes.len() && (bytes[value] == b'"' || bytes[value] == b'\'') {
            let quote = bytes[value];
            end += 1;
            while end < bytes.len() {
                if bytes[end] == b'\\' {
                    end = (end + 2).min(bytes.len());
                } else if bytes[end] == quote {
                    end += 1;
                    break;
                } else {
                    end += 1;
                }
            }
        } else {
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && bytes[end] != b','
                && bytes[end] != b';'
            {
                end += 1;
            }
        }
        if end == value {
            index = separator + 1;
            continue;
        }
        out.push_str(&text[last..value]);
        out.push_str("[redacted]");
        last = end;
        index = end;
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use niki_render::{DiffKind, DiffLine, Hunk};

    use super::*;
    use crate::change::{ChangeHunk, ChangeSet, Owner, Scope};
    use crate::checks::{CheckExit, CheckRecord};

    fn hunk(start: u32, text: &str) -> Hunk {
        Hunk {
            old_start: start,
            new_start: start,
            lines: vec![
                DiffLine {
                    kind: DiffKind::Context,
                    old_no: Some(start),
                    new_no: Some(start),
                    text: "keep this line".to_owned(),
                },
                DiffLine {
                    kind: DiffKind::Add,
                    old_no: None,
                    new_no: Some(start + 1),
                    text: text.to_owned(),
                },
            ],
        }
    }

    fn changes(text: &str) -> ChangeSet {
        ChangeSet {
            scope: Scope::ThisTurn,
            entries: vec![ChangeEntry {
                path: "src/app.rs".to_owned(),
                owner: Owner::Agent,
                note: None,
                hunks: vec![ChangeHunk {
                    hunk: hunk(10, text),
                    owner: Owner::Agent,
                }],
                fingerprint: "f".repeat(64),
                additions: 1,
                deletions: 0,
            }],
            withheld: None,
        }
    }

    fn check(exit: CheckExit, serial: u64, tail: &str) -> CheckRecord {
        CheckRecord {
            id: 1,
            call_id: "call-1".to_owned(),
            command: "cargo test".to_owned(),
            cwd: PathBuf::from("/home/ana/project"),
            exit,
            duration_ms: 42,
            stdout_bytes: 8,
            stderr_bytes: 0,
            truncated: false,
            tail: tail.to_owned(),
            assertions: None,
            edit_serial: serial,
            tree_digest: None,
        }
    }

    fn review<'a>(
        changes: &'a ChangeSet,
        checks: &'a [CheckRecord],
        decision: Option<&'a str>,
    ) -> Review<'a> {
        Review {
            title: "fix the race",
            session: "abc-123",
            root: "/home/ana/project",
            model: "custom:test-model",
            mode: "manual",
            writes: "allow writes",
            version: "2.9.0",
            scope: Some("changed this turn"),
            changes: Some(changes),
            anchor: None,
            anchor_state: "not pinned",
            checks,
            edit_serial: 4,
            tree_digest: None,
            decision,
            home: Some("/home/ana"),
        }
    }

    #[test]
    fn credentials_and_the_home_path_are_redacted() {
        let text = "OPENAI_API_KEY=sk-live-abcdef123456 at /home/ana/work \
                    password: \"hunter two\" Bearer abcdefghijklmnop";
        let clean = redact(text, Some("/home/ana"));
        assert!(!clean.contains("sk-live"), "{clean}");
        assert!(!clean.contains("hunter two"), "{clean}");
        assert!(!clean.contains("abcdefghijklmnop"), "{clean}");
        assert!(!clean.contains("/home/ana"), "{clean}");
        assert!(clean.contains("~/work"), "{clean}");
        assert!(clean.contains("[redacted]"), "{clean}");
    }

    #[test]
    fn a_bare_token_and_a_command_assignment_are_redacted() {
        let clean = redact(
            "export GITHUB_TOKEN=ghp_abcdefghijklmnopqrst && echo ghp_zyxwvutsrqponm",
            None,
        );
        assert!(!clean.contains("ghp_abcdefghijklmnopqrst"), "{clean}");
        assert!(!clean.contains("ghp_zyxwvutsrqponm"), "{clean}");
        assert!(clean.contains("GITHUB_TOKEN="), "{clean}");
    }

    #[test]
    fn a_failed_stale_check_stays_visible_with_its_tail() {
        let changes = changes("a correct line");
        let checks = [check(CheckExit::Exited(1), 3, "assertion failed: order")];
        let text = render(&review(&changes, &checks, Some("cargo test --all")));
        assert!(text.contains("failed 1"), "{text}");
        assert!(text.contains("stale"), "{text}");
        assert!(text.contains("assertion failed: order"), "{text}");
        assert!(
            text.contains("approval pending: `cargo test --all`"),
            "{text}"
        );
        assert!(text.contains("src/app.rs · agent"), "{text}");
        assert!(text.contains("+a correct line"), "{text}");
        assert!(!text.contains("/home/ana"), "{text}");
        assert!(text.contains("revision"), "{text}");
    }

    #[test]
    fn a_pinned_hunk_is_the_only_change_the_summary_shows() {
        let changes = changes("a correct line");
        let anchor = changes.entries[0].anchor(0).expect("anchor");
        let checks = [check(CheckExit::Exited(0), 4, "")];
        let mut data = review(&changes, &checks, None);
        data.anchor = Some(&anchor);
        data.anchor_state = "fresh";
        let text = render(&data);
        assert!(text.contains("pinned fresh"), "{text}");
        assert!(text.contains("src/app.rs:10-11"), "{text}");
        assert!(text.contains("current"), "{text}");
        assert!(!text.contains("failed"), "{text}");
    }

    #[test]
    fn writing_refuses_to_replace_a_file() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().canonicalize().expect("root");
        let changes = changes("line");
        let checks: [CheckRecord; 0] = [];
        let text = render(&review(&changes, &checks, None));
        let first =
            export::write_text(&root, Some("review.md"), "unused.md", &text).expect("first write");
        let second =
            export::write_text(&root, Some("review.md"), "unused.md", &text).expect("second write");
        assert_eq!(first.file_name().unwrap(), "review.md");
        assert_eq!(second.file_name().unwrap(), "review-2.md");
    }
}
