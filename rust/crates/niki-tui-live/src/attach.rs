//! Reading an image from a path or the clipboard.
//!
//! A path arrives three ways: a `/image` argument, a dragged file (the terminal
//! pastes its path as text), and a line a person typed. All three read the
//! bytes and let [`Image::from_bytes`] decide the type, so a screenshot renamed
//! `shot.jpg` still encodes as the PNG it is.
//!
//! The clipboard has no portable reader, so each platform is a command run
//! behind a watchdog. When none of them yields bytes — an empty clipboard, a
//! headless session, Windows without a PNG-speaking helper — the error says
//! what to do instead rather than leaving the press ignored.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use niki_provider::{Image, ImageError};

/// Most images one prompt carries, shared with every other surface.
pub const MAX_IMAGES: usize = niki_provider::MAX_IMAGES;

/// How long one clipboard reader may take before it is killed.
const CLIPBOARD_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Why an attachment could not be read.
#[derive(Debug)]
pub enum AttachError {
    /// The path does not name a readable file.
    NotAFile(PathBuf),
    /// The bytes are not one of the four types both wire formats accept.
    Unsupported(String),
    /// The image is larger than the cap.
    TooLarge(String),
    /// No clipboard reader produced an image.
    Clipboard,
}

impl fmt::Display for AttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFile(path) => write!(f, "{}: no such file", path.display()),
            Self::Unsupported(name) => {
                write!(f, "{name}: not a PNG, JPEG, WebP or GIF image")
            }
            Self::TooLarge(name) => write!(f, "{name}: over the 5 MB limit"),
            Self::Clipboard => {
                write!(
                    f,
                    "no image on the clipboard; try /image <path> or drag a file in"
                )
            }
        }
    }
}

impl std::error::Error for AttachError {}

/// Read one image from a path.
///
/// A `file://` prefix and one layer of surrounding quotes are stripped first,
/// because that is how a browser and most terminals hand a dragged file over.
pub fn from_path(path: &Path) -> Result<Image, AttachError> {
    let path = clean(path);
    if !path.is_file() {
        return Err(AttachError::NotAFile(path));
    }
    let data = std::fs::read(&path).map_err(|_| AttachError::NotAFile(path.clone()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Image::from_bytes(name, data).map_err(|error| match error {
        ImageError::Unsupported(name) => AttachError::Unsupported(name),
        ImageError::TooLarge(name, _) => AttachError::TooLarge(name),
    })
}

/// Turn a pasted path into a filesystem path.
///
/// Quotes and a `file://` scheme are removed; a `file://localhost` authority is
/// dropped too. Nothing else is interpreted, so a name with spaces survives.
#[must_use]
pub fn clean(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let text = text.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(text);
    match text.strip_prefix("file://") {
        Some(rest) => PathBuf::from(rest.strip_prefix("localhost").unwrap_or(rest)),
        None => PathBuf::from(text),
    }
}

/// Read an image from the system clipboard.
///
/// Each reader is tried in turn; the first that prints bytes wins. Windows has
/// no helper that writes PNG to stdout without extra modules, so it reports
/// [`AttachError::Clipboard`] and the person uses a path instead.
pub fn clipboard_image() -> Result<Vec<u8>, AttachError> {
    for &(program, arguments) in readers() {
        let mut command = Command::new(program);
        niki_exec::filter_host_env(&mut command);
        command.args(arguments);
        if let Some(bytes) = run_reader(command) {
            return Ok(bytes);
        }
    }
    Err(AttachError::Clipboard)
}

/// The clipboard readers, in the order they are tried.
fn readers() -> &'static [(&'static str, &'static [&'static str])] {
    if cfg!(target_os = "macos") {
        &[("pngpaste", &["-"])]
    } else if cfg!(target_os = "windows") {
        &[]
    } else {
        &[
            ("wl-paste", &["--no-newline", "--type", "image/png"]),
            (
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"],
            ),
        ]
    }
}

/// Run one reader, keeping only stdout, and kill it when it overruns.
///
/// Reading happens on its own thread so a reader that blocks — waiting for a
/// clipboard owner that never answers — is killed by the timeout rather than
/// holding the screen's key handler.
fn run_reader(mut command: Command) -> Option<Vec<u8>> {
    command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout.read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send(result);
    });
    let result = match receiver.recv_timeout(CLIPBOARD_TIMEOUT) {
        Ok(Ok(bytes)) if !bytes.is_empty() => Some(bytes),
        _ => None,
    };
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_url_and_its_quotes_are_stripped() {
        assert_eq!(
            clean(Path::new("\"file:///tmp/a b.png\"")),
            PathBuf::from("/tmp/a b.png")
        );
        assert_eq!(
            clean(Path::new("file://localhost/tmp/x.png")),
            PathBuf::from("/tmp/x.png")
        );
        assert_eq!(clean(Path::new("/tmp/x.png")), PathBuf::from("/tmp/x.png"));
    }

    #[test]
    fn a_missing_path_is_named_in_the_error() {
        let error = from_path(Path::new("/definitely/not/here.png")).unwrap_err();
        assert!(error.to_string().contains("no such file"));
    }

    #[test]
    fn a_file_that_is_not_an_image_is_refused_but_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.png");
        std::fs::write(&path, b"hello").unwrap();
        let error = from_path(&path).unwrap_err();
        assert!(matches!(error, AttachError::Unsupported(_)));
        assert!(error.to_string().contains("notes.png"));
    }
}
