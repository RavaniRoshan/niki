use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use niki_tools::{
    MAX_OUTPUT_BYTES, MAX_OUTPUT_LINES, ProcessState, Processes, Registry, Shell, StopOutcome,
    Tool, ToolContext, ToolError, ToolOutput,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn context(dir: &TempDir) -> ToolContext {
    ToolContext::new(dir.path()).expect("workspace root")
}

async fn call(
    registry: &Registry,
    ctx: &ToolContext,
    name: &str,
    args: Value,
) -> Result<ToolOutput, ToolError> {
    let tool = registry.get(name).expect("tool is registered");
    tool.run(args, ctx).await
}

async fn ok(registry: &Registry, ctx: &ToolContext, name: &str, args: Value) -> ToolOutput {
    call(registry, ctx, name, args)
        .await
        .unwrap_or_else(|error| panic!("{name} failed: {error}"))
}

#[tokio::test]
async fn read_file_honours_offset_and_limit() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("notes.txt"), "one\ntwo\nthree\nfour\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "read_file",
        json!({"path": "notes.txt", "offset": 2, "limit": 2}),
    )
    .await;

    assert_eq!(
        output.text,
        "     2\ttwo\n     3\tthree\n\n[showed lines 2-3 of 4; continue with offset=4]"
    );
    assert!(!output.truncated);
}

#[tokio::test]
async fn read_file_treats_offset_zero_and_limit_zero_as_the_smallest_page() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("notes.txt"), "one\ntwo\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "read_file",
        json!({"path": "notes.txt", "offset": 0, "limit": 0}),
    )
    .await;

    assert!(output.text.starts_with("     1\tone\n"), "{}", output.text);
}

/// Groq checks each tool call against the schema before the model's turn is
/// sent back, and ends the stream with an error when a bound is broken, so a
/// model asking `read_file` for offset 0 lost its whole turn. Every tool
/// clamps its numbers itself; the schemas state the range in prose.
#[test]
fn no_builtin_schema_bounds_a_number() {
    fn bounds(value: &Value, path: &str, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    if matches!(
                        key.as_str(),
                        "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
                    ) {
                        found.push(format!("{path}/{key}"));
                    }
                    bounds(inner, &format!("{path}/{key}"), found);
                }
            }
            Value::Array(items) => {
                for (index, inner) in items.iter().enumerate() {
                    bounds(inner, &format!("{path}/{index}"), found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for spec in Registry::new().specs().as_array().expect("specs") {
        bounds(
            &spec["parameters"],
            spec["name"].as_str().expect("name"),
            &mut found,
        );
    }
    assert!(found.is_empty(), "bounded numbers: {found:?}");
}

#[tokio::test]
async fn read_file_hands_an_image_back_instead_of_garbage_text() {
    let dir = TempDir::new().expect("temp dir");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    fs::write(dir.path().join("shot.png"), bytes).expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "read_file", json!({"path": "shot.png"})).await;

    assert_eq!(output.images.len(), 1, "the model can see it");
    assert_eq!((output.images[0].width, output.images[0].height), (2, 1));
    assert!(output.text.contains("shot.png"), "{}", output.text);
    assert!(!output.text.contains('\u{fffd}'), "no binary garbage");
}

#[tokio::test]
async fn read_file_marks_a_truncated_large_file() {
    let dir = TempDir::new().expect("temp dir");
    let mut contents = String::new();
    for line in 1..=5_000 {
        contents.push_str(&format!("line {line}\n"));
    }
    fs::write(dir.path().join("large.txt"), contents).expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "read_file", json!({"path": "large.txt"})).await;

    assert!(output.truncated);
    assert!(output.text.starts_with("     1\tline 1\n"));
    assert!(!output.text.contains("line 5000"));
    assert!(output.text.len() <= MAX_OUTPUT_BYTES);
    assert!(output.text.lines().count() <= MAX_OUTPUT_LINES);
    let shown = output
        .text
        .lines()
        .filter(|line| line.trim_start().starts_with(|c: char| c.is_ascii_digit()))
        .count();
    assert_eq!(shown, MAX_OUTPUT_LINES - 2);
    assert!(
        output.text.ends_with(&format!(
            "[showed lines 1-{shown} of 5000; continue with offset={}]",
            shown + 1
        )),
        "{}",
        &output.text[output.text.len() - 80..]
    );
}

#[tokio::test]
async fn write_file_creates_nested_directories() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "write_file",
        json!({"path": "a/b/c.txt", "content": "hello"}),
    )
    .await;

    assert!(output.text.contains("a/b/c.txt"));
    assert_eq!(
        fs::read_to_string(dir.path().join("a/b/c.txt")).expect("read back"),
        "hello"
    );
}

#[tokio::test]
async fn edit_file_rejects_a_non_unique_match() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("dup.txt"), "x x\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let result = call(
        &registry,
        &ctx,
        "edit_file",
        json!({"path": "dup.txt", "old": "x", "new": "y"}),
    )
    .await;

    match result {
        Err(ToolError::AmbiguousMatch { count, path, lines }) => {
            assert_eq!(count, 2);
            assert_eq!(path, "dup.txt");
            assert_eq!(lines, " (at line 1)");
        }
        other => panic!("expected AmbiguousMatch, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("dup.txt")).expect("unchanged"),
        "x x\n"
    );
}

#[tokio::test]
async fn edit_file_replaces_every_match_when_asked() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("dup.txt"), "x x\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "edit_file",
        json!({"path": "dup.txt", "old": "x", "new": "y", "replace_all": true}),
    )
    .await;

    assert!(output.text.contains("2 replacements"));
    assert_eq!(
        fs::read_to_string(dir.path().join("dup.txt")).expect("edited"),
        "y y\n"
    );
}

#[tokio::test]
async fn list_dir_is_sorted_and_marks_directories() {
    let dir = TempDir::new().expect("temp dir");
    fs::create_dir(dir.path().join("a")).expect("mkdir a");
    fs::create_dir(dir.path().join("c")).expect("mkdir c");
    fs::write(dir.path().join("b.txt"), "").expect("write b");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "list_dir", json!({"path": "."})).await;

    assert_eq!(output.text, "a/\nb.txt\nc/");
}

#[tokio::test]
async fn shell_reports_exit_code_stdout_and_stderr() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    #[cfg(unix)]
    let (command, expected_command) = (
        "printf out; printf err >&2; exit 3",
        "printf out; printf err >&2; exit 3",
    );
    #[cfg(windows)]
    let (command, expected_command) = (
        "echo out&echo err 1>&2&exit /b 3",
        "echo out&echo err 1>&2&exit /b 3",
    );
    let output = ok(&registry, &ctx, "shell", json!({"command": command})).await;

    let text = output.text.replace("\r\n", "\n");
    assert!(text.starts_with("exit_code: 3"), "{text}");
    assert!(text.contains("--- stdout ---\nout"), "{text}");
    assert!(text.contains("--- stderr ---\nerr"), "{text}");
    let execution = output.execution.expect("a command reports its outcome");
    assert_eq!(execution.exit_code, Some(3));
    assert!(!execution.succeeded(), "exit 3 is not success");
    assert!(!execution.signalled());
    assert_eq!(execution.command, expected_command);
    #[cfg(unix)]
    {
        assert_eq!(execution.stdout_bytes, 3);
        assert_eq!(execution.stderr_bytes, 3);
    }
    assert!(!execution.stdout_truncated);
}

#[tokio::test]
async fn a_restricted_shell_stays_in_the_sandbox_or_refuses() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir).with_profile(niki_exec::Profile::Restricted);
    let registry = Registry::new();
    let capability = niki_exec::restricted_capability();
    let script = "printf sandboxed";

    if !capability.available {
        let error = call(&registry, &ctx, "shell", json!({"command": script}))
            .await
            .expect_err("a restricted profile never falls back to the host");
        assert!(matches!(error, ToolError::Sandbox(_)), "{error:?}");
        assert!(error.to_string().contains("refusing"), "{error}");
        return;
    }

    let output = ok(&registry, &ctx, "shell", json!({"command": script})).await;
    assert!(output.text.contains("sandboxed"), "{}", output.text);
    assert_eq!(
        output.execution.expect("outcome").exit_code,
        Some(0),
        "{}",
        output.text
    );
}

#[tokio::test]
async fn shell_reports_a_zero_exit_as_success_beside_the_text() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "shell", json!({"command": "true"})).await;

    assert!(output.text.starts_with("exit_code: 0\n"));
    let execution = output.execution.expect("a command reports its outcome");
    assert_eq!(execution.exit_code, Some(0));
    assert!(execution.succeeded());
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_ended_by_a_signal_has_no_exit_code() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "shell",
        json!({"command": "kill -TERM $$"}),
    )
    .await;

    let execution = output.execution.expect("a command reports its outcome");
    assert_eq!(execution.exit_code, None);
    assert!(execution.signalled());
    assert!(!execution.succeeded());
    assert!(
        output.text.starts_with("exit_code: signal\n"),
        "{}",
        output.text
    );
}

#[tokio::test]
async fn shell_timeout_kills_a_long_command() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let shell = Shell::with_timeout(Duration::from_millis(200));

    let started = Instant::now();
    let result = Tool::run(&shell, json!({"command": "sleep 5"}), &ctx).await;
    let elapsed = started.elapsed();

    match result {
        Err(ToolError::Timeout { command, .. }) => assert_eq!(command, "sleep 5"),
        other => panic!("expected Timeout, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_secs(4),
        "the child was not killed promptly: {elapsed:?}"
    );
}

#[tokio::test]
async fn shell_finishes_and_stays_bounded_when_a_command_floods_output() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let shell = Shell::with_timeout(Duration::from_secs(30));

    let started = Instant::now();
    let result = Tool::run(
        &shell,
        json!({"command": "yes niki | head -c 4000000"}),
        &ctx,
    )
    .await;
    let elapsed = started.elapsed();

    let output = result.expect("a flooding command still finishes");
    assert!(
        output.truncated,
        "the captured text is reported as cut: {} bytes",
        output.text.len()
    );
    assert!(
        output.text.len() <= MAX_OUTPUT_BYTES + 128,
        "captured text stays at the cap: {} bytes",
        output.text.len()
    );
    assert!(
        output
            .text
            .contains("--- stdout (truncated, first 65536 bytes) ---"),
        "the truncation is visible: {:?}",
        &output.text[..output.text.len().min(200)]
    );
    let execution = output.execution.expect("a command reports its outcome");
    assert_eq!(execution.exit_code, Some(0));
    assert!(execution.stdout_truncated, "the stream cut is recorded");
    assert_eq!(execution.stdout_bytes as usize, MAX_OUTPUT_BYTES);
    assert!(
        elapsed < Duration::from_secs(20),
        "the flood was drained promptly: {elapsed:?}"
    );
}

#[tokio::test]
async fn shell_refuses_background_without_a_registry() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let shell = Shell::new();

    let error = Tool::run(&shell, json!({"command": "true", "background": true}), &ctx)
        .await
        .expect_err("no registry to list or stop the process");

    assert!(error.to_string().contains("interactive app"), "{error}");
}

#[tokio::test]
async fn shell_background_registers_a_process_that_can_be_stopped() {
    let dir = TempDir::new().expect("temp dir");
    let processes = Arc::new(Processes::new());
    let ctx = context(&dir).with_processes(Arc::clone(&processes));
    let shell = Shell::new();

    let output = Tool::run(
        &shell,
        json!({"command": "sleep 5", "background": true}),
        &ctx,
    )
    .await
    .expect("the command starts");

    assert!(
        output.text.contains("started background process 1"),
        "{}",
        output.text
    );
    let listed = processes.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, ProcessState::Running);
    assert_eq!(listed[0].command, "sleep 5");
    assert_eq!(processes.stop(1), StopOutcome::Signalled);
    assert_ne!(wait_finished(&processes, 1).await, ProcessState::Running);
}

#[tokio::test]
async fn a_background_process_that_exits_reports_its_code() {
    let dir = TempDir::new().expect("temp dir");
    let processes = Arc::new(Processes::new());
    let ctx = context(&dir).with_processes(Arc::clone(&processes));
    let shell = Shell::new();

    Tool::run(
        &shell,
        json!({"command": "exit 7", "background": true}),
        &ctx,
    )
    .await
    .expect("the command starts");

    assert_eq!(wait_finished(&processes, 1).await, ProcessState::Exited(7));
}

#[cfg(unix)]
#[tokio::test]
async fn a_background_process_keeps_its_output_tail_and_offsets() {
    let dir = TempDir::new().expect("temp dir");
    let processes = Arc::new(Processes::new());
    let ctx = context(&dir).with_processes(Arc::clone(&processes));
    let shell = Shell::new();

    Tool::run(
        &shell,
        json!({"command": "printf 'hello out'; printf 'hello err' >&2", "background": true}),
        &ctx,
    )
    .await
    .expect("the command starts");

    assert_eq!(wait_finished(&processes, 1).await, ProcessState::Exited(0));
    let info = wait_logged(&processes, 1, 9, 9).await;
    assert_eq!(info.stdout.text, "hello out");
    assert_eq!(info.stdout.total_bytes, 9);
    assert_eq!(info.stdout.dropped_bytes, 0);
    assert!(!info.stdout.truncated());
    assert_eq!(info.stderr.text, "hello err");
    assert_eq!(info.stderr.total_bytes, 9);
}

#[cfg(unix)]
#[tokio::test]
async fn a_flooding_background_process_keeps_a_bounded_tail() {
    let dir = TempDir::new().expect("temp dir");
    let processes = Arc::new(Processes::new());
    let ctx = context(&dir).with_processes(Arc::clone(&processes));
    let shell = Shell::new();

    Tool::run(
        &shell,
        json!({
            "command": "head -c 40000 /dev/zero | tr '\\0' a; printf done >&2",
            "background": true
        }),
        &ctx,
    )
    .await
    .expect("the command starts");

    assert_eq!(wait_finished(&processes, 1).await, ProcessState::Exited(0));
    let info = wait_logged(&processes, 1, 40000, 4).await;
    assert_eq!(info.stdout.total_bytes, 40000);
    assert_eq!(info.stdout.text.len(), niki_tools::BACKGROUND_LOG_LIMIT);
    assert_eq!(
        info.stdout.dropped_bytes,
        40000 - niki_tools::BACKGROUND_LOG_LIMIT as u64
    );
    assert!(info.stdout.truncated());
    assert!(info.stdout.text.bytes().all(|byte| byte == b'a'));
    let marked = info.stdout.with_truncation_marker();
    assert!(marked.starts_with("[truncated:"), "{marked}");
    assert_eq!(info.stderr.text, "done");
}

#[cfg(unix)]
#[tokio::test]
async fn stopping_a_background_process_ends_its_children() {
    let dir = TempDir::new().expect("temp dir");
    let processes = Arc::new(Processes::new());
    let ctx = context(&dir).with_processes(Arc::clone(&processes));
    let shell = Shell::new();
    let pid_file = dir.path().join("child.pid");

    Tool::run(
        &shell,
        json!({
            "command": "sleep 30 & echo $! > child.pid; wait",
            "background": true
        }),
        &ctx,
    )
    .await
    .expect("the command starts");

    let child = wait_pid(&pid_file).await;
    assert!(process_alive(child), "the child is running");
    assert_eq!(processes.stop(1), StopOutcome::Signalled);
    assert_eq!(wait_finished(&processes, 1).await, ProcessState::Signalled);
    assert!(
        wait_gone(child).await,
        "the background command's child outlived it"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stopping_all_background_processes_ends_them_and_their_children() {
    let dir = TempDir::new().expect("temp dir");
    let processes = Arc::new(Processes::new());
    let ctx = context(&dir).with_processes(Arc::clone(&processes));
    let shell = Shell::new();

    for name in ["first", "second"] {
        Tool::run(
            &shell,
            json!({
                "command": format!("sleep 30 & echo $! > {name}.pid; wait"),
                "background": true
            }),
            &ctx,
        )
        .await
        .expect("the command starts");
    }
    let first = wait_pid(&dir.path().join("first.pid")).await;
    let second = wait_pid(&dir.path().join("second.pid")).await;
    assert!(process_alive(first), "the first child is running");
    assert!(process_alive(second), "the second child is running");

    assert_eq!(processes.stop_all(), 2);
    assert_eq!(wait_finished(&processes, 1).await, ProcessState::Signalled);
    assert_eq!(wait_finished(&processes, 2).await, ProcessState::Signalled);
    assert!(wait_gone(first).await, "the first child outlived stop_all");
    assert!(
        wait_gone(second).await,
        "the second child outlived stop_all"
    );
    assert_eq!(processes.stop_all(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_foreground_timeout_ends_its_children() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let shell = Shell::with_timeout(Duration::from_millis(400));
    let pid_file = dir.path().join("child.pid");

    let result = Tool::run(
        &shell,
        json!({"command": "sleep 30 & echo $! > child.pid; wait"}),
        &ctx,
    )
    .await;
    assert!(
        matches!(result, Err(ToolError::Timeout { .. })),
        "{result:?}"
    );

    let child = wait_pid(&pid_file).await;
    assert!(
        wait_gone(child).await,
        "the timed-out command's child outlived it"
    );
}

/// Read a pid a test command wrote, waiting for the file to appear.
#[cfg(unix)]
async fn wait_pid(path: &std::path::Path) -> u32 {
    for _ in 0..60 {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no pid was written");
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
async fn wait_gone(pid: u32) -> bool {
    for _ in 0..60 {
        if !process_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn stopping_an_unknown_process_says_so() {
    let processes = Processes::new();
    assert_eq!(processes.stop(42), StopOutcome::Unknown);
    assert!(processes.is_empty());
}

/// Poll until the readers have drained `stdout`/`stderr` bytes and the process
/// has finished, then return its row.
#[cfg(unix)]
async fn wait_logged(
    processes: &Processes,
    id: u64,
    stdout_bytes: u64,
    stderr_bytes: u64,
) -> niki_tools::ProcessInfo {
    for _ in 0..60 {
        if let Some(info) = processes.list().into_iter().find(|info| info.id == id)
            && info.state != ProcessState::Running
            && info.stdout.total_bytes == stdout_bytes
            && info.stderr.total_bytes == stderr_bytes
        {
            return info;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("process {id} never drained its output");
}

/// Poll the list until process `id` leaves `Running`, then return its state.
async fn wait_finished(processes: &Processes, id: u64) -> ProcessState {
    for _ in 0..60 {
        if let Some(info) = processes.list().into_iter().find(|info| info.id == id)
            && info.state != ProcessState::Running
        {
            return info.state;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("process {id} never finished");
}

#[tokio::test]
async fn grep_finds_matches_and_skips_noise_directories() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    fs::write(root.join("src/main.rs"), "fn main() {}\nlet needle = 42;\n").expect("write main");
    for skipped in [".git", "node_modules", "target", ".venv", "__pycache__"] {
        let nested = root.join(skipped).join("nested");
        fs::create_dir_all(&nested).expect("mkdir skipped");
        fs::write(nested.join("noise.txt"), "needle\n").expect("write noise");
    }
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "grep", json!({"pattern": "needle\\s*="})).await;

    assert_eq!(output.text, "src/main.rs:2:let needle = 42;");
    assert!(!output.text.contains("node_modules"));
    assert!(!output.text.contains(".git"));
    assert!(!output.text.contains("target"));
    assert!(!output.text.contains(".venv"));
    assert!(!output.text.contains("__pycache__"));

    let scoped = ok(
        &registry,
        &ctx,
        "grep",
        json!({"pattern": "needle", "path": "src", "glob": "**/*.rs"}),
    )
    .await;
    assert_eq!(scoped.text, "src/main.rs:2:let needle = 42;");
}

#[tokio::test]
async fn glob_matches_relative_paths_sorted() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("b")).expect("mkdir b");
    fs::write(root.join("a.rs"), "").expect("write a.rs");
    fs::write(root.join("b/c.rs"), "").expect("write c.rs");
    fs::write(root.join("d.txt"), "").expect("write d.txt");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "glob", json!({"pattern": "**/*.rs"})).await;

    assert_eq!(output.text, "a.rs\nb/c.rs");
}

#[tokio::test]
async fn paths_escaping_the_root_are_refused() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    let read = call(
        &registry,
        &ctx,
        "read_file",
        json!({"path": "../outside.txt"}),
    )
    .await;
    assert!(matches!(read, Err(ToolError::OutsideRoot { .. })));

    let write = call(
        &registry,
        &ctx,
        "write_file",
        json!({"path": "../escape.txt", "content": "nope"}),
    )
    .await;
    assert!(matches!(write, Err(ToolError::OutsideRoot { .. })));

    let absolute = call(&registry, &ctx, "read_file", json!({"path": "/etc/passwd"})).await;
    assert!(matches!(absolute, Err(ToolError::OutsideRoot { .. })));

    fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
    let through_existing = call(
        &registry,
        &ctx,
        "write_file",
        json!({"path": "sub/../../escape.txt", "content": "nope"}),
    )
    .await;
    assert!(matches!(
        through_existing,
        Err(ToolError::OutsideRoot { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_staying_inside_the_root_is_allowed() {
    let dir = TempDir::new().expect("temp dir");
    fs::create_dir(dir.path().join("real")).expect("mkdir real");
    fs::write(dir.path().join("real/x.txt"), "inside").expect("write x");
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("alias")).expect("symlink");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "read_file", json!({"path": "alias/x.txt"})).await;

    assert_eq!(output.text, "     1\tinside\n");
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_leaving_the_root_is_refused() {
    let dir = TempDir::new().expect("temp dir");
    let outside = TempDir::new().expect("outside dir");
    fs::write(outside.path().join("secret.txt"), "top secret").expect("write secret");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).expect("symlink");
    let ctx = context(&dir);
    let registry = Registry::new();

    let result = call(
        &registry,
        &ctx,
        "read_file",
        json!({"path": "link/secret.txt"}),
    )
    .await;

    assert!(matches!(result, Err(ToolError::OutsideRoot { .. })));
}

#[tokio::test]
async fn registry_specs_cover_every_tool() {
    let registry = Registry::new();
    let specs = registry.specs();
    let specs = specs.as_array().expect("specs is an array");

    let names: Vec<&str> = specs
        .iter()
        .filter_map(|spec| spec.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(
        names,
        [
            "edit_file",
            "glob",
            "grep",
            "list_dir",
            "read_file",
            "request_user_input",
            "shell",
            "web_fetch",
            "web_search",
            "write_file"
        ]
    );

    for spec in specs {
        assert!(
            spec.get("description")
                .and_then(Value::as_str)
                .is_some_and(|description| !description.is_empty())
        );
        let parameters = spec.get("parameters").expect("parameters present");
        assert_eq!(
            parameters.get("type").and_then(Value::as_str),
            Some("object")
        );
        assert!(parameters.get("properties").is_some_and(Value::is_object));
    }

    assert!(serde_json::to_string(&specs).is_ok());
    assert!(registry.get("no_such_tool").is_none());
}

#[tokio::test]
async fn write_file_accepts_the_wire_file_path_alias() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "write_file",
        json!({"file_path": "alias.txt", "content": "hello"}),
    )
    .await;

    assert!(output.text.contains("alias.txt"));
    assert_eq!(
        fs::read_to_string(dir.path().join("alias.txt")).expect("read back"),
        "hello"
    );
}

#[tokio::test]
async fn edit_file_accepts_the_wire_string_aliases() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("alias.txt"), "one two\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    ok(
        &registry,
        &ctx,
        "edit_file",
        json!({"file_path": "alias.txt", "old_string": "one", "new_string": "three"}),
    )
    .await;

    assert_eq!(
        fs::read_to_string(dir.path().join("alias.txt")).expect("read back"),
        "three two\n"
    );
}

#[tokio::test]
async fn read_file_accepts_the_wire_file_path_alias() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("alias.txt"), "alias body\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "read_file",
        json!({"file_path": "alias.txt"}),
    )
    .await;

    assert!(output.text.contains("alias body"));
}

#[tokio::test]
async fn the_schemas_advertise_the_canonical_argument_names() {
    let registry = Registry::new();

    for (tool, required) in [
        ("read_file", vec!["file_path"]),
        ("write_file", vec!["file_path", "content"]),
        ("edit_file", vec!["file_path", "old_string", "new_string"]),
    ] {
        let schema = registry.get(tool).expect("tool is registered").schema();
        let names: Vec<&str> = schema["required"]
            .as_array()
            .expect("required list")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(names, required, "{tool} required list");
        for property in required {
            assert!(
                schema["properties"][property].is_object(),
                "{tool} does not describe {property}"
            );
        }
    }
}

#[tokio::test]
async fn write_file_reports_the_path_the_model_named() {
    let dir = TempDir::new().expect("temp dir");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "write_file",
        json!({"file_path": "src/notes.txt", "content": "body"}),
    )
    .await;

    assert_eq!(output.text, "Updated file src/notes.txt");
}

#[tokio::test]
async fn edit_file_refuses_a_file_larger_than_it_will_load() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("huge.bin");
    let file = fs::File::create(&path).expect("create");
    file.set_len(40 * 1024 * 1024).expect("sparse size");
    drop(file);
    let ctx = context(&dir);
    let registry = Registry::new();

    let error = call(
        &registry,
        &ctx,
        "edit_file",
        json!({"file_path": "huge.bin", "old_string": "a", "new_string": "b"}),
    )
    .await
    .expect_err("the edit is refused instead of loading 40 MiB");

    match error {
        ToolError::InvalidArguments(message) => {
            assert!(message.contains("huge.bin"), "{message}");
            assert!(message.contains("the limit is"), "{message}");
        }
        other => panic!("expected InvalidArguments, got {other:?}"),
    }
}

#[tokio::test]
async fn grep_skips_a_file_larger_than_it_will_load() {
    use std::io::Write;

    let dir = TempDir::new().expect("temp dir");
    let mut contents = vec![b'a'; 40 * 1024 * 1024];
    contents[..6].copy_from_slice(b"needle");
    let mut file = fs::File::create(dir.path().join("blob.txt")).expect("create");
    file.write_all(&contents).expect("write");
    drop(file);
    drop(contents);
    fs::write(dir.path().join("small.txt"), "needle here\n").expect("write small");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(&registry, &ctx, "grep", json!({"pattern": "needle"})).await;

    assert!(
        output.text.contains("small.txt:1:needle"),
        "the readable file is searched: {}",
        output.text
    );
    assert!(
        !output.text.contains("blob.txt"),
        "the oversized file is not loaded: {}",
        output.text
    );
}

#[tokio::test]
async fn grep_honours_gitignore_and_its_modes() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::write(root.join(".gitignore"), "generated/\n*.log\n!keep.log\n").expect("ignore");
    fs::create_dir_all(root.join("generated")).expect("dir");
    fs::create_dir_all(root.join("src")).expect("dir");
    fs::write(root.join("generated/out.rs"), "Needle\n").expect("write");
    fs::write(root.join("debug.log"), "needle\n").expect("write");
    fs::write(root.join("keep.log"), "needle\n").expect("write");
    fs::write(
        root.join("src/a.rs"),
        "one\nNeedle two\nthree\nneedle four\n",
    )
    .expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let content = ok(&registry, &ctx, "grep", json!({"pattern": "needle"})).await;
    assert_eq!(content.text, "keep.log:1:needle\nsrc/a.rs:4:needle four");

    let insensitive = ok(
        &registry,
        &ctx,
        "grep",
        json!({"pattern": "needle", "case_insensitive": true, "output_mode": "count"}),
    )
    .await;
    assert_eq!(insensitive.text, "keep.log:1\nsrc/a.rs:2");

    let files = ok(
        &registry,
        &ctx,
        "grep",
        json!({"pattern": "two", "output_mode": "files_with_matches", "glob": "*.rs"}),
    )
    .await;
    assert_eq!(files.text, "src/a.rs");

    let around = ok(
        &registry,
        &ctx,
        "grep",
        json!({"pattern": "two", "context": 1, "path": "src"}),
    )
    .await;
    assert_eq!(
        around.text,
        "src/a.rs-1-one\nsrc/a.rs:2:Needle two\nsrc/a.rs-3-three"
    );

    let named = ok(
        &registry,
        &ctx,
        "grep",
        json!({"pattern": "Needle", "path": "generated"}),
    )
    .await;
    assert_eq!(
        named.text, "generated/out.rs:1:Needle",
        "a directory the caller names is searched even when ignored"
    );

    let none = ok(&registry, &ctx, "grep", json!({"pattern": "absent"})).await;
    assert_eq!(none.text, "no matches for `absent`");
}

#[tokio::test]
async fn glob_honours_gitignore_and_a_path_scope() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::write(root.join(".gitignore"), "out/\n").expect("ignore");
    for path in ["src/a.rs", "src/b/c.rs", "out/d.rs", "tests/e.rs"] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, "").expect("write");
    }
    let ctx = context(&dir);
    let registry = Registry::new();

    let all = ok(&registry, &ctx, "glob", json!({"pattern": "**/*.rs"})).await;
    assert_eq!(all.text, "src/a.rs\nsrc/b/c.rs\ntests/e.rs");

    let scoped = ok(
        &registry,
        &ctx,
        "glob",
        json!({"pattern": "**/*.rs", "path": "src/b"}),
    )
    .await;
    assert_eq!(scoped.text, "src/b/c.rs");

    let none = ok(&registry, &ctx, "glob", json!({"pattern": "*.py"})).await;
    assert_eq!(none.text, "no files match `*.py`");
}

#[tokio::test]
async fn edit_file_applies_several_edits_as_one_unit() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn a() {}\nfn b() {}\nfn c() {}\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "edit_file",
        json!({
            "file_path": "lib.rs",
            "old_string": "fn a() {}",
            "new_string": "fn alpha() {}",
            "edits": [{"old_string": "fn c() {}\n", "new_string": ""}]
        }),
    )
    .await;
    assert_eq!(output.text, "edited lib.rs: 2 replacements");
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "fn alpha() {}\nfn b() {}\n"
    );
    assert_eq!(output.mutations.len(), 1);

    let failed = call(
        &registry,
        &ctx,
        "edit_file",
        json!({
            "file_path": "lib.rs",
            "old_string": "fn b() {}",
            "new_string": "fn beta() {}",
            "edits": [{"old_string": "fn missing() {}", "new_string": "x"}]
        }),
    )
    .await;
    let message = failed.expect_err("the second edit misses").to_string();
    assert!(message.contains("edit 2 of 2"), "{message}");
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "fn alpha() {}\nfn b() {}\n",
        "nothing is written when any edit fails"
    );
}

#[tokio::test]
async fn edit_file_keeps_crlf_endings_and_explains_a_miss() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("win.txt");
    fs::write(&path, "first\r\nsecond\r\nthird\r\n").expect("write");
    let ctx = context(&dir);
    let registry = Registry::new();

    let output = ok(
        &registry,
        &ctx,
        "edit_file",
        json!({"file_path": "win.txt", "old_string": "first\nsecond", "new_string": "1\n2"}),
    )
    .await;
    assert!(output.text.contains("CRLF"), "{}", output.text);
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "1\r\n2\r\nthird\r\n"
    );

    let miss = call(
        &registry,
        &ctx,
        "edit_file",
        json!({"file_path": "win.txt", "old_string": "2\nfourth", "new_string": "x"}),
    )
    .await;
    let message = miss.expect_err("misses").to_string();
    assert!(
        message.contains("closest text is at lines 2-3"),
        "{message}"
    );
}
