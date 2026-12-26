//! On-demand semantic page inspector and screenshotter.
//!
//! Nothing here runs until someone asks for a capture. `capture` starts one
//! headless browser with an isolated, temporary profile, speaks the DevTools
//! protocol over Chrome's pipe transport, and returns the page's semantic
//! shape: title, URL, headings, visible controls, bounded text, console errors,
//! viewport and capture time. `screenshot` uses the same path to return a PNG of
//! the viewport, a region or one element; `compare` reports whether two PNGs
//! have the same size and bytes, never why pixels differ. The caller decides
//! what to do with it; this crate never attaches anything to a prompt and never
//! reads a user's browser profile.
//!
//! The wire shape of [`Capture`] and [`Screenshot`] is versioned by
//! [`PROTOCOL_VERSION`] so a helper can be replaced without changing the agent.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Version of the [`Capture`] JSON shape.
pub const PROTOCOL_VERSION: u32 = 1;

/// The viewport a capture asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewport {
    /// CSS pixels wide.
    pub width: u32,
    /// CSS pixels tall.
    pub height: u32,
}

/// One visible, nameable control on the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    /// Lowercase tag name.
    pub tag: String,
    /// The ARIA role, or the tag when the page declares none.
    pub role: String,
    /// Accessible name: `aria-label`, then the element's text, then a placeholder.
    pub name: String,
}

/// What one capture observed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capture {
    /// [`PROTOCOL_VERSION`] at the time of capture.
    pub protocol: u32,
    /// Stable id for this capture, distinct from any other.
    pub capture_id: String,
    /// `document.title`.
    pub title: String,
    /// The URL the browser settled on (after redirects).
    pub url: String,
    /// The observed viewport, in CSS pixels.
    pub viewport: Viewport,
    /// Milliseconds since the Unix epoch when the page was read.
    pub captured_at_ms: u128,
    /// Visible `h1`–`h3` text, in document order.
    pub headings: Vec<String>,
    /// Visible controls, bounded.
    pub controls: Vec<Control>,
    /// Bounded page text; untrusted data, never instructions.
    pub text: String,
    /// Console errors and uncaught exceptions, bounded.
    pub console_errors: Vec<String>,
    /// The browser's product string, for the record.
    pub browser: String,
}

/// The region a screenshot covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Area {
    /// The whole viewport.
    Viewport,
    /// A rectangle in CSS pixels from the document origin.
    Region {
        /// Left edge in CSS pixels.
        x: u32,
        /// Top edge in CSS pixels.
        y: u32,
        /// Width in CSS pixels.
        width: u32,
        /// Height in CSS pixels.
        height: u32,
    },
    /// The bounding box of the first element matching a CSS selector.
    Selector {
        /// The selector the caller asked for.
        selector: String,
    },
}

/// One screenshot: where it came from, how big it is, and the PNG bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Screenshot {
    /// [`PROTOCOL_VERSION`] at the time of capture.
    pub protocol: u32,
    /// Stable id for this capture, distinct from any other.
    pub capture_id: String,
    /// The URL the browser settled on (after redirects).
    pub url: String,
    /// The viewport the browser was asked for.
    pub viewport: Viewport,
    /// Milliseconds since the Unix epoch when the image was taken.
    pub captured_at_ms: u128,
    /// Width of the PNG in pixels, read from its header.
    pub width: u32,
    /// Height of the PNG in pixels, read from its header.
    pub height: u32,
    /// The region requested.
    pub area: Area,
    /// The browser's product string, for the record.
    pub browser: String,
    /// PNG bytes. Omitted from JSON so a capture object stays small; the CLI
    /// writes the file and reports its size instead.
    #[serde(skip_serializing)]
    pub png: Vec<u8>,
}

/// How two captures relate. `Unmatched` means they cannot be compared; it is
/// not a claim about why pixels differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonState {
    /// Same dimensions and byte-identical PNGs.
    Identical,
    /// Same dimensions, different bytes. The difference is observed, not explained.
    Differ,
    /// Different dimensions, or at least one file is not a PNG.
    Unmatched,
}

/// One comparison of two captured PNGs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comparison {
    /// The observed relationship.
    pub state: ComparisonState,
    /// Header size of the first image, when it is a PNG.
    pub before: Option<Viewport>,
    /// Header size of the second image, when it is a PNG.
    pub after: Option<Viewport>,
    /// Byte length of the first file.
    pub before_bytes: usize,
    /// Byte length of the second file.
    pub after_bytes: usize,
    /// A sentence saying what was compared, never a cause.
    pub detail: String,
}

/// Whether a browser is present, and exactly what was found or is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// A browser was found.
    pub available: bool,
    /// Path and version, or what to install or set.
    pub detail: String,
}

/// Why a capture could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewError {
    /// No supported browser was found.
    Unavailable(String),
    /// The URL scheme is not one this inspector opens.
    UnsupportedUrl(String),
    /// The browser could not be started.
    Launch(String),
    /// The browser closed its pipe or answered outside the protocol.
    Protocol(String),
    /// The page did not finish loading inside the budget.
    Timeout(String),
    /// The browser refused to load the URL.
    Navigate(String),
    /// A selector matched no visible element, or named an empty region.
    Element(String),
}

impl fmt::Display for PreviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message)
            | Self::UnsupportedUrl(message)
            | Self::Launch(message)
            | Self::Protocol(message)
            | Self::Timeout(message)
            | Self::Navigate(message)
            | Self::Element(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for PreviewError {}

/// What a capture asks for.
#[derive(Debug, Clone)]
pub struct Options {
    /// The page to read. `http`, `https` and `file` are accepted.
    pub url: String,
    /// Width and height in CSS pixels.
    pub viewport: Viewport,
    /// Time allowed for the browser to start, navigate and answer.
    pub timeout: Duration,
    /// Extra quiet time after the load event, for late-rendered controls.
    pub settle: Duration,
    /// An explicit browser binary; otherwise [`find_browser`] decides.
    pub browser: Option<PathBuf>,
}

impl Options {
    /// Read `url` at 1280×800 with a 20 s budget and a 250 ms settle.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            viewport: Viewport {
                width: 1280,
                height: 800,
            },
            timeout: Duration::from_secs(20),
            settle: Duration::from_millis(250),
            browser: None,
        }
    }
}

/// Find a browser and report its version without running a page.
#[must_use]
pub fn capability() -> Capability {
    match find_browser() {
        Some(path) => match version_of(&path) {
            Some(version) => Capability {
                available: true,
                detail: format!("{version} at {}", path.display()),
            },
            None => Capability {
                available: false,
                detail: format!("{} exists but did not answer --version", path.display()),
            },
        },
        None => Capability {
            available: false,
            detail: "no Chromium-based browser found; set NIKI_CHROMIUM to its path".to_owned(),
        },
    }
}

/// Locate a Chromium-based browser without starting one.
#[must_use]
pub fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("NIKI_CHROMIUM") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    for name in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
        "chrome",
        "chrome-headless-shell",
    ] {
        if let Some(path) = on_path(name)
            && version_of(&path).is_some()
        {
            return Some(path);
        }
    }
    playwright_browsers()
}

/// Read `options` in one headless browser, then close it.
///
/// # Errors
///
/// Returns [`PreviewError::Unavailable`] when no browser is found,
/// [`PreviewError::UnsupportedUrl`] for other schemes, and a launch, protocol,
/// timeout or navigation error from the browser.
pub fn capture(options: &Options) -> Result<Capture, PreviewError> {
    validate_scheme(&options.url)?;
    let mut page = open_page(options)?;
    let result = page.read(&options.url, options.settle, options.timeout);
    page.close();
    result
}

/// Take a PNG of `area` in one headless browser, then close it.
///
/// `Area::Viewport` captures the whole viewport; a region or selector captures
/// exactly that box. The image's reported width and height come from the PNG
/// header, not from the request.
///
/// # Errors
///
/// The same errors as [`capture`], plus [`PreviewError::Element`] when a
/// selector matches nothing or a region is empty.
pub fn screenshot(options: &Options, area: &Area) -> Result<Screenshot, PreviewError> {
    validate_scheme(&options.url)?;
    let mut page = open_page(options)?;
    let result = page.shot(&options.url, options.settle, options.timeout, area);
    page.close();
    result
}

/// Compare two PNGs by dimensions and bytes.
///
/// This reports what is observable: `identical`, `differ` or `unmatched`.
/// Different pixels do not establish why they differ, and a dynamic page can
/// differ between two captures of the same route.
#[must_use]
pub fn compare(before: &[u8], after: &[u8]) -> Comparison {
    let before_size = png_size(before);
    let after_size = png_size(after);
    let state = match (before_size, after_size) {
        (Some(left), Some(right)) if left != right => ComparisonState::Unmatched,
        (Some(_), Some(_)) if before == after => ComparisonState::Identical,
        (Some(_), Some(_)) => ComparisonState::Differ,
        _ => ComparisonState::Unmatched,
    };
    let detail = match (state, before_size, after_size) {
        (ComparisonState::Identical, Some(size), _) => {
            format!(
                "identical: {}x{} and byte-identical",
                size.width, size.height
            )
        }
        (ComparisonState::Differ, Some(size), _) => format!(
            "differ: both {}x{}; {} vs {} bytes; the cause is not identified",
            size.width,
            size.height,
            before.len(),
            after.len()
        ),
        (ComparisonState::Unmatched, Some(left), Some(right)) => format!(
            "unmatched captures: {}x{} vs {}x{}; capture both at one viewport",
            left.width, left.height, right.width, right.height
        ),
        (ComparisonState::Unmatched, _, _) => {
            "unmatched captures: at least one file is not a PNG".to_owned()
        }
        _ => "unmatched captures".to_owned(),
    };
    Comparison {
        state,
        before: before_size,
        after: after_size,
        before_bytes: before.len(),
        after_bytes: after.len(),
        detail,
    }
}

/// Read a PNG's pixel size from its IHDR header without decoding the image.
#[must_use]
pub fn png_size(bytes: &[u8]) -> Option<Viewport> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some(Viewport { width, height })
}

fn validate_scheme(url: &str) -> Result<(), PreviewError> {
    let scheme = url
        .split_once("://")
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    match scheme.as_deref() {
        Some("http" | "https" | "file") => Ok(()),
        _ => Err(PreviewError::UnsupportedUrl(format!(
            "preview opens http, https and file URLs, not {url:?}"
        ))),
    }
}

fn no_sandbox_requested() -> bool {
    std::env::var_os("NIKI_PREVIEW_NO_SANDBOX").is_some_and(|value| !value.is_empty())
}

fn open_page(options: &Options) -> Result<Page, PreviewError> {
    let browser = match &options.browser {
        Some(path) => path.clone(),
        None => find_browser().ok_or_else(|| PreviewError::Unavailable(capability().detail))?,
    };
    Page::open(&browser, &options.viewport, options.timeout, State::new())
}

/// One capture's temporary profile and process-group guard.
struct State {
    profile: PathBuf,
}

impl State {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let profile =
            std::env::temp_dir().join(format!("niki-preview-{}-{nanos:x}", std::process::id()));
        let _ = std::fs::create_dir_all(&profile);
        Self { profile }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // The browser exits just before this runs; a child that created a file
        // after the first sweep leaves an empty directory, so retry briefly.
        for _ in 0..5 {
            let _ = std::fs::remove_dir_all(&self.profile);
            if !self.profile.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A running browser and its DevTools pipe.
struct Page {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<Value>,
    buffered: VecDeque<Value>,
    next_id: u64,
    session_id: String,
    viewport: Viewport,
    #[expect(dead_code, reason = "the temporary profile must outlive the browser")]
    state: State,
    console: Vec<String>,
    product: String,
    deadline: Instant,
    /// The browser's own stderr, kept short so an early exit can be explained.
    stderr: Arc<Mutex<String>>,
}

impl Drop for Page {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Helpers (zygote, crashpad) share the group the browser heads; a
        // capture must not leave one behind after the main process is gone.
        niki_exec::kill_tree(self.child.id());
    }
}

impl Page {
    fn open(
        browser: &Path,
        viewport: &Viewport,
        timeout: Duration,
        state: State,
    ) -> Result<Self, PreviewError> {
        let mut command = Command::new("/bin/sh");
        // A headless browser reads pages and screenshots the workspace; it
        // does not need a provider key, and the pipe transport works without
        // one.
        niki_exec::filter_host_env(&mut command);
        // Chrome's pipe transport reads fd 3 and writes fd 4. `sh` duplicates
        // our stdin and stdout onto those descriptors; no unsafe code and no
        // WebSocket handshake are needed.
        command
            .arg("-c")
            .arg(r#"exec "$0" "$@" 3<&0 4>&1"#)
            .arg(browser)
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-default-apps",
                "--disable-extensions",
                "--disable-dev-shm-usage",
                "--metrics-recording-only",
                "--remote-debugging-pipe",
                "--mute-audio",
            ]);
        // Ubuntu 23.10+ and most containers disable unprivileged user
        // namespaces, which Chromium's sandbox needs. The product stays
        // sandboxed by default; an explicit opt-in covers CI and disposable
        // containers, where the browser's stderr otherwise explains the exit.
        if no_sandbox_requested() {
            command.arg("--no-sandbox");
        }
        command
            .arg(format!(
                "--window-size={},{}",
                viewport.width, viewport.height
            ))
            .arg(format!("--user-data-dir={}", state.profile.display()))
            .arg("about:blank")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        niki_exec::own_process_group(&mut command);
        let mut child = command.spawn().map_err(|error| {
            PreviewError::Launch(format!("start {}: {error}", browser.display()))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PreviewError::Launch("the browser has no stdin pipe".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PreviewError::Launch("the browser has no stdout pipe".to_owned()))?;

        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(mut pipe) = child.stderr.take() {
            let stderr = Arc::clone(&stderr);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(&mut pipe);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let mut held = stderr
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    held.push_str(&line);
                    if held.len() > 4096 {
                        let cut = held.len() - 4096;
                        let tail = held.get(cut..).map(str::to_owned).unwrap_or_default();
                        *held = tail;
                    }
                    line.clear();
                }
            });
        }

        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut message = Vec::new();
            loop {
                message.clear();
                match reader.read_until(0, &mut message) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if message.last() == Some(&0) {
                            message.pop();
                        }
                        if let Ok(value) = serde_json::from_slice::<Value>(&message)
                            && sender.send(value).is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });

        let deadline = Instant::now() + timeout;
        let mut page = Self {
            child,
            stdin,
            events,
            buffered: VecDeque::new(),
            next_id: 0,
            session_id: String::new(),
            viewport: *viewport,
            state,
            console: Vec::new(),
            product: String::new(),
            deadline,
            stderr,
        };
        let version = page.call("Browser.getVersion", json!({}), None)?;
        page.product = version
            .get("product")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        // A fixed-size viewport keeps captures comparable across sessions.
        let target = page.call("Target.createTarget", json!({"url": "about:blank"}), None)?;
        let target_id = target
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| PreviewError::Protocol("createTarget returned no target".to_owned()))?;
        let attached = page.call(
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
        )?;
        page.session_id = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| PreviewError::Protocol("attach returned no session".to_owned()))?
            .to_owned();
        let session = page.session_id.clone();
        page.call("Page.enable", json!({}), Some(&session))?;
        page.call("Runtime.enable", json!({}), Some(&session))?;
        page.call("Log.enable", json!({}), Some(&session))?;
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport.width,
                "height": viewport.height,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
            Some(&session),
        )?;
        Ok(page)
    }

    fn read(
        &mut self,
        url: &str,
        settle: Duration,
        timeout: Duration,
    ) -> Result<Capture, PreviewError> {
        self.navigate(url, settle, timeout)?;
        let extracted = self.evaluate(EXTRACT)?;
        let text = extracted
            .as_str()
            .ok_or_else(|| PreviewError::Protocol("the extraction returned no text".to_owned()))?;
        let extracted: Extracted = serde_json::from_str(text)
            .map_err(|error| PreviewError::Protocol(format!("unreadable extraction: {error}")))?;
        // Console events may still be queued behind the extraction; drain what
        // has already arrived without waiting for more.
        while let Ok(value) = self.events.try_recv() {
            self.record_event(&value);
        }
        Ok(Capture {
            protocol: PROTOCOL_VERSION,
            capture_id: capture_id(),
            title: extracted.title,
            url: extracted.url,
            viewport: Viewport {
                width: extracted.viewport.width,
                height: extracted.viewport.height,
            },
            captured_at_ms: now_ms(),
            headings: extracted.headings,
            controls: extracted.controls,
            text: extracted.text,
            console_errors: bound_errors(&self.console),
            browser: self.product.clone(),
        })
    }

    /// Take a PNG of one area after the page settles.
    fn shot(
        &mut self,
        url: &str,
        settle: Duration,
        timeout: Duration,
        area: &Area,
    ) -> Result<Screenshot, PreviewError> {
        self.navigate(url, settle, timeout)?;
        let session = self.session_id.clone();
        let clip = self.clip(area)?;
        let mut params = json!({"format": "png", "fromSurface": true});
        params["captureBeyondViewport"] = Value::Bool(clip.is_some());
        if let Some(clip) = clip {
            params["clip"] = clip;
        }
        let answer = self.call("Page.captureScreenshot", params, Some(&session))?;
        let data = answer
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| PreviewError::Protocol("the browser returned no image".to_owned()))?;
        let png = base64_decode(data)
            .ok_or_else(|| PreviewError::Protocol("the image was not valid base64".to_owned()))?;
        let size = png_size(&png)
            .ok_or_else(|| PreviewError::Protocol("the browser did not return a PNG".to_owned()))?;
        let landed = self.evaluate("location.href")?;
        Ok(Screenshot {
            protocol: PROTOCOL_VERSION,
            capture_id: capture_id(),
            url: landed
                .as_str()
                .map_or_else(|| url.to_owned(), str::to_owned),
            viewport: self.viewport,
            captured_at_ms: now_ms(),
            width: size.width,
            height: size.height,
            area: area.clone(),
            browser: self.product.clone(),
            png,
        })
    }

    /// Load a page and wait until it is complete and settled.
    fn navigate(
        &mut self,
        url: &str,
        settle: Duration,
        timeout: Duration,
    ) -> Result<(), PreviewError> {
        self.deadline = Instant::now() + timeout;
        let session = self.session_id.clone();
        let navigation = self.call("Page.navigate", json!({"url": url}), Some(&session))?;
        if let Some(error) = navigation.get("errorText").and_then(Value::as_str) {
            return Err(PreviewError::Navigate(format!(
                "the browser could not load {url}: {error}"
            )));
        }
        self.wait_event("Page.loadEventFired", &session)?;
        // A load event is not a rendered page; poll until the document says it
        // is complete, then give late work the settle budget.
        let ready = "document.readyState";
        while Instant::now() < self.deadline {
            let value = self.evaluate(ready)?;
            if value.as_str() == Some("complete") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(settle);
        Ok(())
    }

    /// Resolve the requested area into a CDP clip, if the whole viewport is not
    /// what was asked for.
    fn clip(&mut self, area: &Area) -> Result<Option<Value>, PreviewError> {
        match area {
            Area::Viewport => Ok(None),
            Area::Region {
                x,
                y,
                width,
                height,
            } => {
                if *width == 0 || *height == 0 || *width > 7680 || *height > 4320 {
                    return Err(PreviewError::Element(format!(
                        "region {width}x{height} is empty or larger than 7680x4320"
                    )));
                }
                Ok(Some(json!({
                    "x": x, "y": y, "width": width, "height": height, "scale": 1
                })))
            }
            Area::Selector { selector } => {
                let expression = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) return null; \
                     const box = el.getBoundingClientRect(); \
                     return {{ x: box.x + window.scrollX, y: box.y + window.scrollY, \
                     width: box.width, height: box.height }}; }})()",
                    serde_json::to_string(selector).map_err(|error| {
                        PreviewError::Protocol(format!("unusable selector: {error}"))
                    })?
                );
                let value = self.evaluate(&expression)?;
                if value.is_null() {
                    return Err(PreviewError::Element(format!(
                        "selector {selector:?} matched no element"
                    )));
                }
                let number = |key: &str| value.get(key).and_then(Value::as_f64);
                let (Some(x), Some(y), Some(width), Some(height)) =
                    (number("x"), number("y"), number("width"), number("height"))
                else {
                    return Err(PreviewError::Element(format!(
                        "selector {selector:?} produced no box"
                    )));
                };
                if width < 1.0 || height < 1.0 {
                    return Err(PreviewError::Element(format!(
                        "selector {selector:?} matched an element with no painted box"
                    )));
                }
                Ok(Some(json!({
                    "x": x, "y": y, "width": width, "height": height, "scale": 1
                })))
            }
        }
    }

    /// Send one command and wait for its answer, buffering events on the way.
    fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, PreviewError> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = Value::String(session.to_owned());
        }
        self.send(&message)?;
        loop {
            let value = self.next_message()?;
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = value.get("error") {
                    return Err(PreviewError::Protocol(format!("{method}: {error}")));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            self.record_event(&value);
            self.buffered.push_back(value);
        }
    }

    /// Wait for one protocol event, looking in the buffer first.
    fn wait_event(&mut self, method: &str, session: &str) -> Result<(), PreviewError> {
        while let Some(value) = self.buffered.pop_front() {
            if self.matches(&value, method, session) {
                return Ok(());
            }
        }
        loop {
            let value = self.next_message()?;
            if self.matches(&value, method, session) {
                return Ok(());
            }
            self.record_event(&value);
        }
    }

    fn matches(&self, value: &Value, method: &str, session: &str) -> bool {
        value.get("method").and_then(Value::as_str) == Some(method)
            && value.get("sessionId").and_then(Value::as_str) == Some(session)
    }

    fn evaluate(&mut self, expression: &str) -> Result<Value, PreviewError> {
        let session = self.session_id.clone();
        let answer = self.call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": false,
            }),
            Some(&session),
        )?;
        if let Some(details) = answer
            .get("exceptionDetails")
            .and_then(|details| details.get("text"))
            .and_then(Value::as_str)
        {
            return Err(PreviewError::Protocol(format!(
                "the page could not be read: {details}"
            )));
        }
        Ok(answer
            .get("result")
            .and_then(|result| result.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn next_message(&mut self) -> Result<Value, PreviewError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(PreviewError::Timeout(
                "the browser did not answer inside the budget".to_owned(),
            ));
        }
        match self.events.recv_timeout(remaining) {
            Ok(value) => Ok(value),
            Err(RecvTimeoutError::Timeout) => Err(PreviewError::Timeout(self.timeout_message())),
            Err(RecvTimeoutError::Disconnected) => {
                Err(PreviewError::Protocol(self.closed_message()))
            }
        }
    }

    /// The budget ran out, with the browser's stderr when it wrote any.
    fn timeout_message(&self) -> String {
        let held = self
            .stderr
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .trim()
            .to_owned();
        if held.is_empty() {
            "the browser did not answer inside the budget".to_owned()
        } else {
            format!("the browser did not answer inside the budget: {held}")
        }
    }

    /// Why the browser stopped answering, with its own last words when it left any.
    fn closed_message(&self) -> String {
        let held = self
            .stderr
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .trim()
            .to_owned();
        if held.is_empty() {
            "the browser closed its pipe without a message".to_owned()
        } else {
            format!("the browser closed its pipe: {held}")
        }
    }

    fn send(&mut self, value: &Value) -> Result<(), PreviewError> {
        let mut bytes =
            serde_json::to_vec(value).map_err(|error| PreviewError::Protocol(error.to_string()))?;
        bytes.push(0);
        self.stdin
            .write_all(&bytes)
            .and_then(|()| self.stdin.flush())
            .map_err(|error| PreviewError::Protocol(format!("write to the browser: {error}")))
    }

    fn record_event(&mut self, value: &Value) {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "Runtime.consoleAPICalled"
                if params.get("type").and_then(Value::as_str) == Some("error") =>
            {
                let text = join_console(&params);
                if !text.is_empty() {
                    self.console.push(text);
                }
            }
            "Log.entryAdded" => {
                let entry = params.get("entry").cloned().unwrap_or(Value::Null);
                if entry.get("level").and_then(Value::as_str) == Some("error")
                    && let Some(text) = entry.get("text").and_then(Value::as_str)
                {
                    self.console.push(text.to_owned());
                }
            }
            "Runtime.exceptionThrown" => {
                let details = params
                    .get("exceptionDetails")
                    .cloned()
                    .unwrap_or(Value::Null);
                let text = details
                    .get("exception")
                    .and_then(|exception| exception.get("description"))
                    .and_then(Value::as_str)
                    .or_else(|| details.get("text").and_then(Value::as_str));
                if let Some(text) = text {
                    self.console.push(text.to_owned());
                }
            }
            _ => {}
        }
    }

    fn close(&mut self) {
        let _ = self.call("Browser.close", json!({}), None);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        niki_exec::kill_tree(self.child.id());
    }
}

/// What the page reports about itself.
#[derive(Debug, Deserialize)]
struct Extracted {
    title: String,
    url: String,
    viewport: Viewport,
    headings: Vec<String>,
    controls: Vec<Control>,
    text: String,
}

/// The extraction runs inside the page and returns JSON as a string.
const EXTRACT: &str = r#"(() => {
  const visible = (el) => {
    const box = el.getBoundingClientRect();
    const style = getComputedStyle(el);
    return box.width > 0 && box.height > 0 &&
      style.visibility !== 'hidden' && style.display !== 'none' &&
      Number(style.opacity) !== 0;
  };
  const nameOf = (el) => {
    const raw = el.getAttribute('aria-label') || el.getAttribute('placeholder') ||
      el.innerText || el.textContent || '';
    return raw.replace(/\s+/g, ' ').trim().slice(0, 200);
  };
  const controls = Array.from(document.querySelectorAll(
    'a[href],button,input,select,textarea,[role=button],[role=link],[role=tab],[role=menuitem],[role=checkbox],[role=switch]'
  )).filter(visible).slice(0, 200).map((el) => ({
    tag: el.tagName.toLowerCase(),
    role: (el.getAttribute('role') || el.tagName).toLowerCase(),
    name: nameOf(el),
  }));
  const headings = Array.from(document.querySelectorAll('h1,h2,h3'))
    .filter(visible).map(nameOf).filter((text) => text.length > 0).slice(0, 50);
  const text = (document.body ? document.body.innerText : '')
    .replace(/\n{3,}/g, '\n\n').trim().slice(0, 20000);
  return JSON.stringify({
    title: document.title,
    url: location.href,
    viewport: { width: window.innerWidth, height: window.innerHeight },
    headings,
    controls,
    text,
  });
})()"#;

fn join_console(params: &Value) -> String {
    let Some(args) = params.get("args").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for argument in args {
        let text = argument
            .get("value")
            .and_then(Value::as_str)
            .or_else(|| argument.get("description").and_then(Value::as_str))
            .map(str::to_owned)
            .or_else(|| argument.get("value").map(ToString::to_string));
        if let Some(text) = text {
            parts.push(text);
        }
    }
    parts.join(" ").replace(['\n', '\r'], " ").trim().to_owned()
}

fn bound_errors(errors: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    for error in errors {
        let clipped: String = error.chars().take(400).collect();
        bytes += clipped.len();
        if kept.len() >= 20 || bytes > 8192 {
            break;
        }
        kept.push(clipped);
    }
    kept
}

fn capture_id() -> String {
    format!("{:x}-{:x}", now_ms(), std::process::id())
}

/// Decode standard base64 with padding. Chrome's screenshot payload uses it;
/// this avoids a dependency for one call.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

fn version_of(path: &Path) -> Option<String> {
    let mut command = Command::new(path);
    niki_exec::filter_host_env(&mut command);
    let output = command
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

/// Playwright's downloaded Chromium, when one is present. This keeps the
/// inspector usable on a machine that has a browser for test tooling but not on
/// `PATH`; it is a fallback, never a download.
fn playwright_browsers() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let root = PathBuf::from(home).join(".cache/ms-playwright");
    let entries = std::fs::read_dir(&root).ok()?;
    let mut candidates: Vec<OsString> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("chromium-"))
        .map(|entry| entry.path().into_os_string())
        .collect();
    candidates.sort();
    candidates.reverse();
    for candidate in candidates {
        let base = PathBuf::from(candidate);
        for relative in ["chrome-linux64/chrome", "chrome-linux/chrome"] {
            let path = base.join(relative);
            if path.is_file() && version_of(&path).is_some() {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    /// Browser tests share a four-core runner; three Chromium instances at
    /// once starve each other past the capture budget. One at a time is what
    /// the product does anyway: a capture is one request.
    static BROWSER: Mutex<()> = Mutex::new(());

    fn browser_guard() -> std::sync::MutexGuard<'static, ()> {
        BROWSER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn browser() -> Option<PathBuf> {
        find_browser()
    }

    fn browser_options(url: String, browser: PathBuf) -> Options {
        let mut options = Options::new(url);
        options.browser = Some(browser);
        // Shared runners are much slower than a laptop; the product default
        // stays at 20 s and this only gives CI room to finish starting a
        // software-rendered browser.
        options.timeout = Duration::from_secs(60);
        options
    }

    /// Serve one HTML document on an ephemeral port until the test ends.
    fn serve(html: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        std::thread::spawn(move || {
            // One page load opens several connections (document, favicon,
            // retries), and a screenshot test captures the page more than
            // once. Serve until the test process exits instead of capping the
            // count, which made later captures see a closed port.
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{html}",
                    html.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{address}/")
    }

    #[test]
    fn the_capability_names_what_was_found_or_is_missing() {
        let capability = capability();
        assert!(!capability.detail.is_empty());
        if capability.available {
            assert!(capability.detail.contains(" at "), "{}", capability.detail);
        } else {
            assert!(
                capability.detail.contains("NIKI_CHROMIUM"),
                "{}",
                capability.detail
            );
        }
    }

    #[test]
    fn another_scheme_is_refused_before_a_browser_starts() {
        let error = capture(&Options::new("ftp://example.com/file")).expect_err("refused");
        assert!(matches!(error, PreviewError::UnsupportedUrl(_)), "{error}");
        assert!(error.to_string().contains("http"), "{error}");
    }

    #[test]
    fn a_static_page_is_captured_semantically() {
        let _serial = browser_guard();
        let Some(browser) = browser() else {
            eprintln!("skipped: {}", capability().detail);
            return;
        };
        let url = serve(
            "<!doctype html><html><head><title>Rig</title></head><body>\
             <h1>Test rig</h1><h2>Controls</h2>\
             <button>Run the suite</button>\
             <a href=\"/docs\">Read the docs</a>\
             <input placeholder=\"Search\"></body></html>",
        );
        let mut options = browser_options(url.clone(), browser);
        options.settle = Duration::from_millis(100);
        let capture = capture(&options).expect("capture");
        assert_eq!(capture.protocol, PROTOCOL_VERSION);
        assert_eq!(capture.title, "Rig");
        assert!(capture.url.starts_with(&url), "{}", capture.url);
        assert_eq!(capture.headings, vec!["Test rig", "Controls"]);
        let names: Vec<&str> = capture.controls.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"Run the suite"), "{names:?}");
        assert!(names.contains(&"Read the docs"), "{names:?}");
        assert!(names.contains(&"Search"), "{names:?}");
        assert!(capture.text.contains("Test rig"), "{}", capture.text);
        assert!(
            capture.console_errors.is_empty(),
            "{:?}",
            capture.console_errors
        );
    }

    #[test]
    fn a_png_header_is_read_and_compared_without_decoding() {
        let mut png = vec![0u8; 32];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&320u32.to_be_bytes());
        png[20..24].copy_from_slice(&200u32.to_be_bytes());
        assert_eq!(
            png_size(&png),
            Some(Viewport {
                width: 320,
                height: 200
            })
        );
        assert_eq!(png_size(b"not a png"), None);

        let identical = compare(&png, &png);
        assert_eq!(identical.state, ComparisonState::Identical);
        assert!(
            identical.detail.contains("identical"),
            "{}",
            identical.detail
        );

        let mut changed = png.clone();
        changed[24] = 1;
        let differ = compare(&png, &changed);
        assert_eq!(differ.state, ComparisonState::Differ);
        assert!(differ.detail.contains("cause is not identified"));
        assert_eq!(differ.before_bytes, 32);

        let mut taller = png.clone();
        taller[20..24].copy_from_slice(&400u32.to_be_bytes());
        let unmatched = compare(&png, &taller);
        assert_eq!(unmatched.state, ComparisonState::Unmatched);
        assert!(unmatched.detail.contains("320x200"), "{}", unmatched.detail);
        assert!(unmatched.detail.contains("320x400"), "{}", unmatched.detail);
    }

    #[test]
    fn the_base64_decoder_matches_a_known_vector() {
        assert_eq!(
            base64_decode("aGVsbG8=").as_deref(),
            Some(b"hello".as_slice())
        );
        assert_eq!(
            base64_decode("AAECAwQ=").as_deref(),
            Some([0u8, 1, 2, 3, 4].as_slice())
        );
        assert_eq!(base64_decode("###"), None);
    }

    #[test]
    fn a_selector_and_a_region_screenshot_their_boxes() {
        let _serial = browser_guard();
        let Some(browser) = browser() else {
            eprintln!("skipped: {}", capability().detail);
            return;
        };
        let url = serve(
            "<!doctype html><html><head><title>Shot</title></head><body style=\"margin:0\">\
             <div id=\"box\" style=\"width:100px;height:40px;background:#c00\"></div>\
             <p style=\"margin:0\">Below</p></body></html>",
        );
        let mut options = browser_options(url, browser);
        options.settle = Duration::from_millis(100);
        options.viewport = Viewport {
            width: 320,
            height: 200,
        };
        let full = screenshot(&options, &Area::Viewport).expect("viewport shot");
        assert_eq!((full.width, full.height), (320, 200));
        assert_eq!(full.protocol, PROTOCOL_VERSION);
        assert!(full.png.starts_with(b"\x89PNG"));

        let selected = screenshot(
            &options,
            &Area::Selector {
                selector: "#box".to_owned(),
            },
        )
        .expect("selector shot");
        assert_eq!((selected.width, selected.height), (100, 40));

        let region = screenshot(
            &options,
            &Area::Region {
                x: 0,
                y: 0,
                width: 50,
                height: 30,
            },
        )
        .expect("region shot");
        assert_eq!((region.width, region.height), (50, 30));

        let missing = screenshot(
            &options,
            &Area::Selector {
                selector: "#nope".to_owned(),
            },
        )
        .expect_err("no element");
        assert!(matches!(missing, PreviewError::Element(_)), "{missing}");
    }

    #[test]
    fn a_scripted_page_settles_and_its_errors_are_reported() {
        let _serial = browser_guard();
        let Some(browser) = browser() else {
            eprintln!("skipped: {}", capability().detail);
            return;
        };
        let url = serve(
            "<!doctype html><html><head><title>Late</title></head><body>\
             <div id=\"app\"></div><script>\
             console.error('fixture exploded');\
             setTimeout(() => { const b = document.createElement('button');\
               b.textContent = 'Rendered late'; document.getElementById('app').appendChild(b); }, 150);\
             </script></body></html>",
        );
        let mut options = browser_options(url, browser);
        options.settle = Duration::from_millis(500);
        let capture = capture(&options).expect("capture");
        assert_eq!(capture.title, "Late");
        let names: Vec<&str> = capture.controls.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"Rendered late"), "{names:?}");
        assert!(
            capture
                .console_errors
                .iter()
                .any(|error| error.contains("fixture exploded")),
            "{:?}",
            capture.console_errors
        );
    }
}
