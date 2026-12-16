//! The `[status_line]` program: one JSON object on stdin, footer lines back.
//!
//! The program is started in a thread of its own, so a slow or hung script can
//! never hold up a frame. A newer request kills the run it supersedes, and a
//! watchdog kills one that outlives [`TIMEOUT`]. Its stdout is sanitised — a
//! control character would otherwise reach the terminal through the frame
//! buffer and drive it.
//!
//! The JSON is built by the app ([`crate::App::status_script_json`]); this
//! module only runs the program and reads the answer.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How long a run may take before the watchdog kills it.
pub const TIMEOUT: Duration = Duration::from_secs(2);

/// At most this many lines of output are used; the footer has two rows.
const MAX_LINES: usize = 2;

/// A configured footer program.
///
/// Constructed once per session with [`StatusScript::new`]; an absent or blank
/// program yields `None`, so a host can install it unconditionally.
#[derive(Debug)]
pub struct StatusScript {
    program: String,
    args: Vec<String>,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
    /// The newest generation the current run answers.
    newest: u64,
    /// The newest generation that has reported, and what it reported.
    answered: Option<Answer>,
    /// The lines the footer draws; empty leaves the built-in status line.
    lines: Vec<String>,
    /// The child in flight, shared with the reader and the watchdog so either
    /// can take it and leave the other with nothing to do.
    running: Mutex<Option<Slot>>,
}

/// The child one run owns.
type Slot = Arc<Mutex<Option<Child>>>;

/// One finished run: the generation it was started for and its lines.
#[derive(Debug)]
struct Answer {
    generation: u64,
    lines: Option<Vec<String>>,
}

impl StatusScript {
    /// Build the runner from a configured program and its arguments.
    ///
    /// Returns `None` when no program is configured, which is the same as
    /// running nothing.
    #[must_use]
    pub fn new(program: Option<&str>, args: &[String]) -> Option<Self> {
        let program = program?.trim();
        if program.is_empty() {
            return None;
        }
        let (sender, answers) = mpsc::channel();
        Some(Self {
            program: program.to_owned(),
            args: args.to_vec(),
            sender,
            answers,
            newest: 0,
            answered: None,
            lines: Vec::new(),
            running: Mutex::new(None),
        })
    }

    /// The generation a newer request would replace, or `None` before the first.
    #[must_use]
    pub fn newest(&self) -> u64 {
        self.newest
    }

    /// Whether the newest request has not reported yet.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.answered
            .as_ref()
            .is_none_or(|answer| answer.generation != self.newest)
    }

    /// Start the program for `json`, killing the run it supersedes.
    ///
    /// Returns the generation the answer will carry. A program that cannot be
    /// spawned reports an empty answer rather than an error, so a broken
    /// `[status_line]` leaves the built-in footer rather than a panic.
    pub fn request(&mut self, json: &str, columns: u16, lines: u16) -> u64 {
        self.newest += 1;
        let generation = self.newest;
        self.stop_running();

        let mut command = Command::new(&self.program);
        niki_exec::filter_host_env(&mut command);
        command
            .args(&self.args)
            .env("COLUMNS", columns.to_string())
            .env("LINES", lines.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let child = match command.spawn() {
            Ok(child) => child,
            Err(_) => {
                let _ = self.sender.send(Answer {
                    generation,
                    lines: None,
                });
                return generation;
            }
        };
        let slot: Slot = Arc::new(Mutex::new(Some(child)));
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&slot));

        let sender = self.sender.clone();
        let payload = json.to_owned();
        let reader_slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            let Some(mut child) = reader_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            else {
                let _ = sender.send(Answer {
                    generation,
                    lines: None,
                });
                return;
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(payload.as_bytes());
            }
            let mut output = String::new();
            if let Some(mut stdout) = child.stdout.take() {
                let _ = stdout.read_to_string(&mut output);
            }
            let _ = child.wait();
            let _ = sender.send(Answer {
                generation,
                lines: parse(&output),
            });
        });

        std::thread::spawn(move || {
            std::thread::sleep(TIMEOUT);
            if let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        });

        generation
    }

    /// The lines the footer draws, empty when the built-in line applies.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Take the newest answer, if one has arrived.
    ///
    /// An answer for a superseded generation is dropped, so the footer never
    /// shows the output of a state the session has left. Every request reports
    /// — a killed or unspawnable run reports an empty answer — so a superseded
    /// one cannot leave [`Self::is_pending`] stuck. Returns whether an answer
    /// for the newest request arrived, so the caller can redraw once.
    pub fn poll(&mut self) -> bool {
        let mut newest = None;
        loop {
            match self.answers.try_recv() {
                Ok(answer) if answer.generation == self.newest => newest = Some(answer),
                Ok(_) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        let Some(answer) = newest else {
            return false;
        };
        self.lines = answer.lines.unwrap_or_default();
        self.answered = Some(Answer {
            generation: answer.generation,
            lines: None,
        });
        true
    }

    /// Kill the run in flight, if any, so a replaced script leaves no child.
    fn stop_running(&self) {
        let slot = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(slot) = slot
            && let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for StatusScript {
    fn drop(&mut self) {
        self.stop_running();
    }
}

/// The footer lines a run's stdout describes.
///
/// Escapes are removed rather than passed through: the frame buffer writes
/// whatever it holds straight to the terminal, so a script could otherwise
/// move the cursor or set the title. Colour is therefore dropped, and the text
/// is drawn in the footer's own style. Trailing space is trimmed, blank lines
/// are skipped, and at most [`MAX_LINES`] stay. An empty result is `None`,
/// which leaves the built-in footer in place.
fn parse(output: &str) -> Option<Vec<String>> {
    let lines: Vec<String> = output
        .lines()
        .map(|line| plain_text(line).trim_end().to_owned())
        .filter(|line| !line.trim().is_empty())
        .take(MAX_LINES)
        .collect();
    if lines.is_empty() { None } else { Some(lines) }
}

/// One line with escape sequences and control characters removed.
fn plain_text(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\u{1b}' {
            if !character.is_control() {
                text.push(character);
            }
            continue;
        }
        match characters.peek() {
            // CSI: parameters and intermediates, then one final byte.
            Some('[') => {
                characters.next();
                for next in characters.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            }
            // OSC: a string, ended by BEL or by ESC \.
            Some(']') => {
                characters.next();
                while let Some(next) = characters.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && characters.peek() == Some(&'\\') {
                        characters.next();
                        break;
                    }
                }
            }
            // Any other two-character escape.
            Some(_) => {
                characters.next();
            }
            None => {}
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_program_installs_nothing() {
        assert!(StatusScript::new(None, &[]).is_none());
        assert!(StatusScript::new(Some("   "), &[]).is_none());
        assert!(StatusScript::new(Some("sh"), &[]).is_some());
    }

    #[test]
    fn the_output_keeps_two_lines_and_drops_control_characters() {
        let lines = parse("\u{1b}[31mred\u{1b}[0m\n\nsecond\nthird\n").expect("lines");
        assert_eq!(lines, vec!["red", "second"]);
        assert_eq!(parse("\n \n"), None);
    }

    #[test]
    fn escapes_are_removed_so_a_script_cannot_drive_the_terminal() {
        assert_eq!(plain_text("\u{1b}[1;31mred\u{1b}[0m text"), "red text");
        assert_eq!(plain_text("\u{1b}]0;a title\u{7}after"), "after");
        assert_eq!(plain_text("a\tb\u{7}c"), "abc");
        assert_eq!(plain_text("plain"), "plain");
    }

    #[test]
    fn a_run_answers_with_the_generation_it_was_started_for() {
        let mut script =
            StatusScript::new(Some("sh"), &["-c".to_owned(), "cat".to_owned()]).expect("script");
        let generation = script.request("{\"schema\":1}", 80, 24);
        assert_eq!(generation, 1);
        assert!(script.is_pending());

        let lines = wait(&mut script);
        assert_eq!(lines, vec!["{\"schema\":1}".to_owned()]);
        assert!(!script.is_pending());
    }

    #[test]
    fn a_nonzero_exit_and_empty_output_leave_the_builtin_footer() {
        let mut script =
            StatusScript::new(Some("sh"), &["-c".to_owned(), "exit 3".to_owned()]).expect("script");
        script.request("{}", 80, 24);
        assert!(wait(&mut script).is_empty());

        let mut silent =
            StatusScript::new(Some("sh"), &["-c".to_owned(), "true".to_owned()]).expect("script");
        silent.request("{}", 80, 24);
        assert!(wait(&mut silent).is_empty());
    }

    #[test]
    fn the_program_sees_the_terminal_size_in_its_environment() {
        let mut script = StatusScript::new(
            Some("sh"),
            &[
                "-c".to_owned(),
                "printf '%sx%s' \"$LINES\" \"$COLUMNS\"".to_owned(),
            ],
        )
        .expect("script");
        script.request("{}", 132, 43);
        assert_eq!(wait(&mut script), vec!["43x132".to_owned()]);
    }

    #[test]
    fn a_new_request_supersedes_the_one_it_replaces() {
        let mut script = StatusScript::new(
            Some("sh"),
            &[
                "-c".to_owned(),
                "read line; printf '%s' \"$line\"".to_owned(),
            ],
        )
        .expect("script");
        script.request("first", 80, 24);
        let second = script.request("second", 80, 24);
        assert_eq!(second, 2);
        // The superseded answer is dropped, so the footer never shows a state
        // the session has left.
        assert_eq!(wait(&mut script), vec!["second".to_owned()]);
    }

    /// Poll until an answer arrives, then take its lines.
    fn wait(script: &mut StatusScript) -> Vec<String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !script.poll() {
            assert!(
                std::time::Instant::now() < deadline,
                "the script never reported"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        script.lines().to_vec()
    }
}
