//! Background shell processes a turn started.
//!
//! A turn usually waits for its shell command to finish. With `background:
//! true` the tool starts the command and returns at once, and the child is kept
//! here so a person can list it and stop it without waiting for the turn. The
//! registry is shared between the turn (which registers) and the screen (which
//! lists and stops), so both sides see the same processes.
//!
//! Status is refreshed when someone looks: [`Processes::list`] and
//! [`Processes::stop`] both reap a child that has already exited, which is
//! enough for a handful of processes and costs no idle task.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::process::Child;

/// Bytes kept from each stream of a background process.
///
/// A background command has no turn to return its output to, so what it prints
/// is kept as a bounded tail: the newest bytes survive and the count of dropped
/// bytes is reported, which lets a check pane show both the tail and the fact
/// that it is a tail.
pub const BACKGROUND_LOG_LIMIT: usize = 16 * 1024;

/// How a background process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    /// Still running.
    Running,
    /// Exited with this code.
    Exited(i32),
    /// Ended on a signal, or the exit code could not be read.
    Signalled,
}

impl ProcessState {
    /// One word for the list: `running`, `exited`, `failed <code>` or `stopped`.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Running => "running".to_owned(),
            Self::Exited(0) => "exited".to_owned(),
            Self::Exited(code) => format!("failed {code}"),
            Self::Signalled => "stopped".to_owned(),
        }
    }
}

/// One process, as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    /// The number `/stop` takes.
    pub id: u64,
    /// The command line as it was handed to the platform shell.
    pub command: String,
    /// The directory the command ran in.
    pub cwd: PathBuf,
    /// The operating system's process id, while it has one.
    pub pid: Option<u32>,
    /// Whether it is still running, and how it ended if not.
    pub state: ProcessState,
    /// How long it has been running, or ran for.
    pub elapsed: Duration,
    /// The newest bytes the process wrote to stdout.
    pub stdout: CapturedLog,
    /// The newest bytes the process wrote to stderr.
    pub stderr: CapturedLog,
}

/// A bounded tail of one stream, with the count that was dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedLog {
    /// The newest bytes, as text.
    pub text: String,
    /// Every byte the stream produced, kept and dropped.
    pub total_bytes: u64,
    /// Bytes dropped from the front to keep the tail inside the cap.
    pub dropped_bytes: u64,
}

impl CapturedLog {
    /// An empty log.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            text: String::new(),
            total_bytes: 0,
            dropped_bytes: 0,
        }
    }

    /// Whether bytes were dropped, so `text` is not the whole stream.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.dropped_bytes > 0
    }

    /// The tail, with a first line naming what was dropped.
    #[must_use]
    pub fn with_truncation_marker(&self) -> String {
        if self.truncated() {
            format!(
                "[truncated: first {} of {} bytes dropped]\n{}",
                self.dropped_bytes, self.total_bytes, self.text
            )
        } else {
            self.text.clone()
        }
    }
}

impl Default for CapturedLog {
    fn default() -> Self {
        Self::empty()
    }
}

/// The shared capture a background process writes into.
#[derive(Debug)]
pub struct CapturedLogs {
    stdout: Mutex<LogBuffer>,
    stderr: Mutex<LogBuffer>,
}

impl CapturedLogs {
    /// A capture that keeps at most `cap` bytes per stream.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            stdout: Mutex::new(LogBuffer::new(cap)),
            stderr: Mutex::new(LogBuffer::new(cap)),
        }
    }

    /// Append a chunk read from stdout.
    pub fn push_stdout(&self, chunk: &[u8]) {
        self.stdout.lock().expect("stdout log").push(chunk);
    }

    /// Append a chunk read from stderr.
    pub fn push_stderr(&self, chunk: &[u8]) {
        self.stderr.lock().expect("stderr log").push(chunk);
    }

    /// The current tails.
    #[must_use]
    pub fn snapshot(&self) -> (CapturedLog, CapturedLog) {
        (
            self.stdout.lock().expect("stdout log").snapshot(),
            self.stderr.lock().expect("stderr log").snapshot(),
        )
    }
}

impl Default for CapturedLogs {
    fn default() -> Self {
        Self::new(BACKGROUND_LOG_LIMIT)
    }
}

#[derive(Debug)]
struct LogBuffer {
    cap: usize,
    bytes: VecDeque<u8>,
    total: u64,
}

impl LogBuffer {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            bytes: VecDeque::new(),
            total: 0,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.total = self.total.saturating_add(chunk.len() as u64);
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(self.cap);
        if overflow == 0 {
            self.bytes.extend(chunk);
            return;
        }
        let drop = overflow.min(self.bytes.len());
        self.bytes.drain(..drop);
        let rest = overflow - drop;
        self.bytes.extend(&chunk[rest..]);
    }

    fn snapshot(&self) -> CapturedLog {
        let kept = self.bytes.len() as u64;
        CapturedLog {
            text: String::from_utf8_lossy(&self.bytes.iter().copied().collect::<Vec<u8>>())
                .into_owned(),
            total_bytes: self.total,
            dropped_bytes: self.total.saturating_sub(kept),
        }
    }
}

/// What `/stop` did with an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// A signal was sent; the next list reaps the exit.
    Signalled,
    /// The process had already finished.
    AlreadyFinished,
    /// No process has that id.
    Unknown,
}

#[derive(Debug)]
struct Entry {
    id: u64,
    command: String,
    cwd: PathBuf,
    pid: Option<u32>,
    started: Instant,
    state: ProcessState,
    child: Option<Child>,
    logs: Arc<CapturedLogs>,
}

#[derive(Debug, Default)]
struct Inner {
    next: u64,
    entries: Vec<Entry>,
}

/// The background processes one session started.
///
/// Cloned as an `Arc` into the agent's [`ToolContext`](crate::ToolContext) and
/// the screen, so a process started by a turn can be listed and stopped while
/// the turn runs. Dropping the last clone drops each child, and a child spawned
/// with `kill_on_drop` ends with it.
#[derive(Debug, Default)]
pub struct Processes {
    inner: Mutex<Inner>,
}

impl Processes {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Take ownership of a spawned child and give it the next id.
    ///
    /// `logs` is the capture the child's pipes feed; the registry reads it when
    /// someone lists the process.
    pub fn register(
        &self,
        command: String,
        cwd: PathBuf,
        child: Child,
        logs: Arc<CapturedLogs>,
    ) -> u64 {
        let mut inner = self.inner.lock().expect("process registry");
        inner.next += 1;
        let id = inner.next;
        let pid = child.id();
        inner.entries.push(Entry {
            id,
            command,
            cwd,
            pid,
            started: Instant::now(),
            state: ProcessState::Running,
            child: Some(child),
            logs,
        });
        id
    }

    /// Every process this session started, oldest first, with finished ones
    /// reaped as they are read.
    #[must_use]
    pub fn list(&self) -> Vec<ProcessInfo> {
        let mut inner = self.inner.lock().expect("process registry");
        inner
            .entries
            .iter_mut()
            .map(|entry| {
                refresh(entry);
                let (stdout, stderr) = entry.logs.snapshot();
                ProcessInfo {
                    id: entry.id,
                    command: entry.command.clone(),
                    cwd: entry.cwd.clone(),
                    pid: entry.pid,
                    state: entry.state,
                    elapsed: entry.started.elapsed(),
                    stdout,
                    stderr,
                }
            })
            .collect()
    }

    /// Ask one process to end.
    pub fn stop(&self, id: u64) -> StopOutcome {
        let mut inner = self.inner.lock().expect("process registry");
        let Some(entry) = inner.entries.iter_mut().find(|entry| entry.id == id) else {
            return StopOutcome::Unknown;
        };
        refresh(entry);
        if entry.state != ProcessState::Running {
            return StopOutcome::AlreadyFinished;
        }
        if let Some(pid) = entry.pid {
            niki_exec::kill_tree(pid);
        }
        match entry.child.as_mut() {
            Some(child) => match child.start_kill() {
                Ok(()) => StopOutcome::Signalled,
                Err(_) => StopOutcome::AlreadyFinished,
            },
            None => StopOutcome::AlreadyFinished,
        }
    }

    /// Ask every running background process to end.
    ///
    /// Returns how many were still running and signalled. Used when the
    /// screen closes or receives a hangup: background children lead their own
    /// process groups, so a terminal hangup alone would leave them behind.
    pub fn stop_all(&self) -> usize {
        let mut inner = self.inner.lock().expect("process registry");
        let mut stopped = 0usize;
        for entry in &mut inner.entries {
            refresh(entry);
            if entry.state != ProcessState::Running {
                continue;
            }
            if let Some(pid) = entry.pid {
                niki_exec::kill_tree(pid);
            }
            if let Some(child) = entry.child.as_mut() {
                let _ = child.start_kill();
            }
            stopped += 1;
        }
        stopped
    }

    /// How many processes the session has started, finished ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().expect("process registry").entries.len()
    }

    /// Whether the session has started no processes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Record a child that has exited and release its handle.
fn refresh(entry: &mut Entry) {
    if entry.state != ProcessState::Running {
        return;
    }
    let Some(child) = entry.child.as_mut() else {
        return;
    };
    if let Ok(Some(status)) = child.try_wait() {
        entry.state = match status.code() {
            Some(code) => ProcessState::Exited(code),
            None => ProcessState::Signalled,
        };
        entry.child = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_under_its_cap_keeps_every_byte() {
        let mut buffer = LogBuffer::new(8);
        buffer.push(b"abc");
        buffer.push(b"de");
        let log = buffer.snapshot();
        assert_eq!(log.text, "abcde");
        assert_eq!(log.total_bytes, 5);
        assert_eq!(log.dropped_bytes, 0);
        assert!(!log.truncated());
    }

    #[test]
    fn a_buffer_over_its_cap_keeps_the_newest_bytes() {
        let mut buffer = LogBuffer::new(4);
        buffer.push(b"abcdef");
        let log = buffer.snapshot();
        assert_eq!(log.text, "cdef");
        assert_eq!(log.total_bytes, 6);
        assert_eq!(log.dropped_bytes, 2);
        assert!(log.truncated());
    }

    #[test]
    fn a_chunk_larger_than_the_cap_is_cut_to_its_tail() {
        let mut buffer = LogBuffer::new(3);
        buffer.push(b"abcdefgh");
        let log = buffer.snapshot();
        assert_eq!(log.text, "fgh");
        assert_eq!(log.total_bytes, 8);
        assert_eq!(log.dropped_bytes, 5);
    }

    #[test]
    fn the_truncation_marker_names_what_was_dropped() {
        let log = CapturedLog {
            text: "tail".to_owned(),
            total_bytes: 100,
            dropped_bytes: 96,
        };
        assert_eq!(
            log.with_truncation_marker(),
            "[truncated: first 96 of 100 bytes dropped]\ntail"
        );
    }
}
