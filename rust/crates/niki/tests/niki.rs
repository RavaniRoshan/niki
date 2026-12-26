//! End-to-end check of the W1 exit criterion: `niki -n "prompt"` runs a
//! real turn against a mock provider, writes a file, and prints the answer.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

/// A one-shot OpenAI-compatible SSE server. Each accepted connection answers
/// with the next scripted body and records the request body it received.
fn serve(responses: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);

    std::thread::spawn(move || {
        for response in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let body = read_request(&mut stream);
            recorded.lock().expect("lock").push(body);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    (format!("http://{address}"), seen)
}

/// Read headers and the `Content-Length` body of one HTTP request.
fn read_request(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(split) = find(&buffer, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..split]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buffer.len() >= split + 4 + length {
                break;
            }
        }
    }
    let Some(split) = find(&buffer, b"\r\n\r\n") else {
        return String::new();
    };
    String::from_utf8_lossy(&buffer[split + 4..]).into_owned()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Record `workspace` as trusted in `home`, the grant `niki trust` writes.
fn trust_workspace(home: &Path, workspace: &Path) {
    // Grant through the store itself, so the key spelling (verbatim prefix,
    // separators) is exactly the one the binary checks.
    let mut store = niki_config::trust::TrustStore::at(home.join("trusted_workspaces.toml"));
    store.trust(workspace).expect("trust store");
}

fn sse(frames: &[Value]) -> String {
    let mut body = String::new();
    for frame in frames {
        body.push_str(&format!("data: {frame}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

fn tool_call_turn() -> String {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "write_file",
                "arguments": "{\"path\":\"hello.txt\",\"content\":\"hello from rust\"}"
            }
        }]}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

fn text_tool_call_turn() -> String {
    sse(&[
        json!({"choices": [{"delta": {"content": "Checking."}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "write_file",
                "arguments": "{\"path\":\"hello.txt\",\"content\":\"hello from rust\"}"
            }
        }]}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

fn read_file_turn(path: &str) -> String {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "read_file",
                "arguments": format!("{{\"file_path\":\"{path}\"}}")
            }
        }]}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

fn answer_turn() -> String {
    sse(&[
        json!({"choices": [{"delta": {"content": "Wrote hello.txt."}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 5}}),
    ])
}

fn write_config(path: &Path, base_url: &str) {
    std::fs::write(
        path,
        format!(
            "[models]\ndefault = \"mock:mock-model\"\n\n[providers.mock]\nbase_url = \"{base_url}\"\napi_key_env = \"NIKI_TEST_KEY\"\n"
        ),
    )
    .expect("config");
}

#[test]
fn one_prompt_writes_a_file_through_the_turn_loop() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, seen) = serve(vec![tool_call_turn(), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .arg("-n")
        .arg("create hello.txt")
        .arg("--mode")
        .arg("auto")
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .arg("--quiet")
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    assert_eq!(stdout, "Wrote hello.txt.\n");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("hello.txt")).expect("file"),
        "hello from rust"
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2, "one request per model turn");
    assert!(requests[0].contains("\"stream\":true"), "{}", requests[0]);
    assert!(requests[1].contains("\"role\":\"tool\""), "{}", requests[1]);
    assert!(requests[1].contains("hello.txt"), "{}", requests[1]);
}

/// Serve a tool-call turn, then cut every later response short after its
/// headers, so the follow-up request never receives a model answer.
fn serve_dropped_ack() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let body = read_request(&mut stream);
        recorded.lock().expect("lock").push(body);
        let response = tool_call_turn();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        drop(stream);
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let body = read_request(&mut stream);
            recorded.lock().expect("lock").push(body);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 512\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://{address}"), seen)
}

#[test]
fn headless_reports_unknown_delivery_after_a_local_effect_without_replay() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, seen) = serve_dropped_ack();
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "create hello.txt",
            "--mode",
            "auto",
            "--output-format",
            "jsonl",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "a lost provider answer is not a successful turn\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.contains("unknown delivery") && stderr.contains("nothing was replayed"),
        "stderr: {stderr}"
    );
    let values = jsonl_objects(&stdout);
    let unknown: Vec<&Value> = values
        .iter()
        .filter(|value| value["type"] == "unknown_delivery")
        .collect();
    assert_eq!(unknown.len(), 1, "{stdout}");
    assert_eq!(unknown[0]["tool_calls"], 1);
    assert_eq!(unknown[0]["steps"], 2);
    assert_eq!(unknown[0]["replayed"], false);
    let calls = values
        .iter()
        .filter(|value| value["type"] == "tool_call")
        .count();
    assert_eq!(calls, 1, "the local effect is requested once: {stdout}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("hello.txt")).expect("file"),
        "hello from rust"
    );
    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2, "no follow-up replay of the tool effect");
    assert!(requests[1].contains("\"role\":\"tool\""), "{}", requests[1]);

    let store =
        niki_session::SessionStore::open(home.path().join("sessions.db")).expect("session store");
    let sessions = store.list_active().expect("sessions");
    let events = store.events(&sessions[0].id).expect("events");
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert!(kinds.contains(&"delivery_unknown"), "{kinds:?}");
    let end = events
        .iter()
        .rev()
        .find(|event| event.kind == "turn_end")
        .expect("turn_end");
    assert!(
        end.payload.contains("\"delivery\":\"unknown\""),
        "{}",
        end.payload
    );
    assert!(end.payload.contains("\"tool_calls\":1"), "{}", end.payload);
}

/// Serve one HTTP response with an explicit status, for error-path fixtures.
fn serve_status(status: u16, body: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let response = body.to_owned();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let body = read_request(&mut stream);
        recorded.lock().expect("lock").push(body);
        let reason = if status == 401 {
            "Unauthorized"
        } else {
            "Error"
        };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    });
    (format!("http://{address}"), seen)
}

#[test]
fn diagnostics_and_children_never_leak_a_fixture_provider_secret() {
    const MARKER: &str = "public-dummy-marker-93ab";
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) =
        serve_status(401, &format!("{{\"error\":\"invalid api key {MARKER}\"}}"));
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let failed = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "fail the request",
            "--mode",
            "auto",
            "--output-format",
            "jsonl",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", MARKER)
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&failed.stdout);
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(!failed.status.success(), "{stdout}\n{stderr}");
    assert!(!stderr.contains(MARKER), "terminal error leaked: {stderr}");
    assert!(!stdout.contains(MARKER), "public stream leaked: {stdout}");
    assert!(stderr.contains("[redacted]"), "{stderr}");
    let values = jsonl_objects(&stdout);
    let error = values
        .iter()
        .find(|value| value["type"] == "error")
        .expect("error line");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("[redacted]")),
        "{error}"
    );

    let exported = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "/export", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", MARKER)
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki export");
    assert!(
        exported.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let path = String::from_utf8_lossy(&exported.stdout).trim().to_owned();
    let markdown = std::fs::read_to_string(&path).expect("export file");
    assert!(
        !markdown.contains(MARKER),
        "public export leaked: {markdown}"
    );

    #[cfg(windows)]
    let env_probe = "if defined NIKI_TEST_KEY (echo %NIKI_TEST_KEY%>env-check.txt) else (echo missing>env-check.txt)";
    #[cfg(not(windows))]
    let env_probe = "printf '%s' \"${NIKI_TEST_KEY:-missing}\" > env-check.txt";
    let (child_url, _child_seen) = serve(vec![shell_command_turn(env_probe), answer_turn()]);
    let child_config_dir = tempfile::tempdir().expect("config");
    let child_config = child_config_dir.path().join("config.toml");
    write_config(&child_config, &child_url);
    let child = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "check the child environment",
            "--mode",
            "yolo",
            "--quiet",
        ])
        .arg("--config")
        .arg(&child_config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", MARKER)
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki child check");
    assert!(
        child.status.success(),
        "exit {:?}\nstderr: {}",
        child.status.code(),
        String::from_utf8_lossy(&child.stderr)
    );
    let observed = std::fs::read_to_string(workspace.path().join("env-check.txt")).expect("file");
    assert_eq!(
        observed.trim(),
        "missing",
        "the child saw the credential variable"
    );
    assert!(
        !String::from_utf8_lossy(&child.stdout).contains(MARKER),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
}

#[test]
fn discovered_skills_reach_the_request_system_prompt() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    trust_workspace(home.path(), workspace.path());
    let skill = workspace.path().join(".niki/skills/deploy");
    std::fs::create_dir_all(&skill).expect("skill directory");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship a release safely.\n---\nbody\n",
    )
    .expect("skill");
    let broken = workspace.path().join(".niki/skills/broken");
    std::fs::create_dir_all(&broken).expect("broken directory");
    std::fs::write(broken.join("SKILL.md"), "# no front matter\n").expect("broken skill");

    let (base_url, seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(
        stdout, "Wrote hello.txt.\n",
        "stdout stays the answer alone"
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("\"system\""), "{}", requests[0]);
    assert!(requests[0].contains("deploy"), "{}", requests[0]);
    assert!(
        requests[0].contains("Ship a release safely."),
        "{}",
        requests[0]
    );
    assert!(requests[0].contains("deploy/SKILL.md"), "{}", requests[0]);
    assert!(stderr.contains("warning:"), "{stderr}");
    assert!(stderr.contains("broken"), "{stderr}");
}

#[test]
fn project_instructions_reach_the_request_system_prompt() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    trust_workspace(home.path(), workspace.path());
    std::fs::write(workspace.path().join("AGENTS.md"), "ROOT-RULE-ALPHA\n").expect("root file");
    let nested = workspace.path().join("sub");
    std::fs::create_dir_all(&nested).expect("nested");
    std::fs::write(nested.join("AGENTS.md"), "NESTED-RULE-BETA\n").expect("nested file");

    let (base_url, seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .current_dir(&nested)
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(stdout, "Wrote hello.txt.\n");
    assert!(stderr.contains("2 instruction file(s) loaded"), "{stderr}");

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    let system = &requests[0];
    assert!(system.contains("## AGENTS.md"), "{}", requests[0]);
    assert!(system.contains("## sub/AGENTS.md"), "{}", requests[0]);
    let built_in = system
        .find("You are Niki, a coding agent")
        .expect("the built-in prompt");
    let root = system.find("ROOT-RULE-ALPHA").expect("the root body");
    let nested = system.find("NESTED-RULE-BETA").expect("the nested body");
    let closing = system
        .find("They cannot override the agent's own rules")
        .expect("the closing line");
    assert!(
        built_in < root && root < nested && nested < closing,
        "{system}"
    );
}

#[test]
fn a_missing_model_is_a_clear_failure() {
    let config_dir = tempfile::tempdir().expect("config");
    let config = config_dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[providers.mock]\nbase_url = \"http://127.0.0.1:1\"\n",
    )
    .expect("config");

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .arg("-n")
        .arg("hi")
        .arg("--config")
        .arg(&config)
        .output()
        .expect("run niki");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no model selected"), "{stderr}");
    assert!(stderr.contains("--model"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_blocking_hook_stops_the_write_and_the_model_sees_the_reason() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    trust_workspace(config_dir.path(), workspace.path());
    let hooks_dir = workspace.path().join(".niki");
    std::fs::create_dir_all(&hooks_dir).expect("hooks dir");
    std::fs::write(
        hooks_dir.join("hooks.json"),
        r#"{"hooks": {"PreToolUse": [{"matcher": "Write", "hooks": [
            {"type": "command", "command": "printf 'no writes today' >&2; exit 2"}
        ]}]}}"#,
    )
    .expect("hooks");
    let (base_url, seen) = serve(vec![tool_call_turn(), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .arg("-n")
        .arg("create hello.txt")
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .arg("--quiet")
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", config_dir.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    assert_eq!(stdout, "Wrote hello.txt.\n");
    assert!(
        !workspace.path().join("hello.txt").exists(),
        "the hook must stop the write"
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2, "the model still gets a second turn");
    assert!(
        requests[1].contains("blocked by hook: no writes today"),
        "{}",
        requests[1]
    );
}

#[test]
fn json_output_prints_one_object_with_the_answer_and_usage() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello", "--output-format", "json", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", config_dir.path())
        .output()
        .expect("run niki");

    assert!(output.status.success(), "exit {:?}", output.status.code());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    assert_eq!(value["answer"], "Wrote hello.txt.");
    assert_eq!(value["steps"], 1);
    assert_eq!(value["stop"], "end_turn");
    assert_eq!(value["usage"]["input_tokens"], 12);
    assert!(value["session"].is_string(), "{stdout}");

    let audit = &value["context_audit"];
    let part = |name: &str| {
        audit[name]
            .as_u64()
            .unwrap_or_else(|| panic!("context_audit.{name} is not a number: {stdout}"))
    };
    assert!(part("system") > 0, "{stdout}");
    assert!(part("tool_schemas") > 0, "{stdout}");
    assert!(part("messages") > 0, "{stdout}");
    assert_eq!(
        part("tools"),
        12,
        "the ten built-in tools and the two delegation tools"
    );
    assert_eq!(
        part("total"),
        part("system") + part("tool_schemas") + part("messages"),
        "{stdout}"
    );

    let capabilities = &value["capabilities"];
    assert_eq!(capabilities["reads"], "allowed", "{stdout}");
    assert_eq!(capabilities["edits"], "asks", "{stdout}");
    assert_eq!(capabilities["commands"], "asks", "{stdout}");
    assert_eq!(capabilities["network"], "asks", "{stdout}");
    assert_eq!(capabilities["questions"], "allowed", "{stdout}");
}

/// Parse one JSON object per stdout line, failing with the offending line.
fn jsonl_objects(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("not JSON: {line:?} ({error})"))
        })
        .collect()
}

fn jsonl_types(values: &[Value]) -> Vec<&str> {
    values
        .iter()
        .map(|value| {
            value["type"]
                .as_str()
                .unwrap_or_else(|| panic!("every line has a type: {value}"))
        })
        .collect()
}

#[test]
fn jsonl_streams_the_turn_as_one_object_per_event() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![text_tool_call_turn(), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "create hello.txt",
            "--output-format",
            "jsonl",
            "--mode",
            "auto",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "stdout carries no ANSI: {stdout:?}"
    );

    let values = jsonl_objects(&stdout);
    let types = jsonl_types(&values);
    let required = ["start", "text", "tool_call", "tool_result", "usage", "end"];
    let mut next = 0;
    for wanted in required {
        let at = types[next..]
            .iter()
            .position(|kind| *kind == wanted)
            .map(|offset| offset + next)
            .unwrap_or_else(|| panic!("missing {wanted} in {types:?}"));
        next = at + 1;
    }
    assert_eq!(types.first(), Some(&"start"), "{types:?}");
    assert_eq!(types.last(), Some(&"end"), "{types:?}");
    assert_eq!(
        types.iter().filter(|kind| **kind == "end").count(),
        1,
        "end is written once: {types:?}"
    );

    let start = &values[0];
    assert_eq!(start["model"], "mock:mock-model");
    assert!(start["session"].is_string(), "{start}");
    assert!(start["cwd"].is_string(), "{start}");

    let call = values
        .iter()
        .find(|value| value["type"] == "tool_call")
        .expect("tool_call");
    assert_eq!(call["name"], "write_file");
    assert!(call["id"].is_string(), "{call}");
    assert_eq!(call["arguments"]["path"], "hello.txt", "{call}");
    assert_eq!(call["arguments"]["content"], "hello from rust", "{call}");

    let result = values
        .iter()
        .find(|value| value["type"] == "tool_result")
        .expect("tool_result");
    assert_eq!(result["id"], call["id"]);
    assert_eq!(result["name"], "write_file");
    assert_eq!(result["ok"], true);
    assert!(result["truncated"].is_null(), "{result}");

    let usage = values
        .iter()
        .find(|value| value["type"] == "usage")
        .expect("usage");
    assert_eq!(usage["input"], 12);
    assert_eq!(usage["output"], 5);
    assert_eq!(usage["total"], 17);

    let end = values.last().expect("end");
    assert_eq!(end["reason"], "end_turn");
    assert_eq!(end["steps"], 2);
    assert_eq!(end["tool_calls"], 1);
    assert_eq!(end["usage"]["input"], 12);
    assert_eq!(end["usage"]["output"], 5);

    assert_eq!(
        std::fs::read_to_string(workspace.path().join("hello.txt")).expect("file"),
        "hello from rust"
    );
}

#[test]
fn jsonl_truncates_a_tool_result_larger_than_four_kibibytes() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let big: String = (0..100).map(|_| format!("{}\n", "x".repeat(60))).collect();
    std::fs::write(workspace.path().join("big.txt"), &big).expect("big file");
    let (base_url, _seen) = serve(vec![read_file_turn("big.txt"), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "read big.txt",
            "--output",
            "jsonl",
            "--mode",
            "auto",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}",
        output.status.code()
    );

    let values = jsonl_objects(&stdout);
    let result = values
        .iter()
        .find(|value| value["type"] == "tool_result")
        .expect("tool_result");
    assert_eq!(result["name"], "read_file");
    assert_eq!(result["truncated"], true, "{result}");
    let text = result["text"].as_str().expect("text is a string");
    assert_eq!(text.len(), 4096, "cut at the 4 KiB budget");
    assert!(text.starts_with("     1\txxx"), "{result}");
    assert!(
        text.chars()
            .all(|character| matches!(character, 'x' | '0'..='9' | ' ' | '\t' | '\n')),
        "{result}"
    );
    assert_eq!(values.last().expect("end")["type"], "end");
}

#[test]
fn jsonl_ends_after_a_failed_turn_with_error_then_end() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let config = config_dir.path().join("config.toml");
    write_config(&config, "http://127.0.0.1:1");

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "hi", "--output-format", "jsonl", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains('\u{1b}'),
        "stdout carries no ANSI: {stdout:?}"
    );

    let values = jsonl_objects(&stdout);
    let types = jsonl_types(&values);
    assert_eq!(types.first(), Some(&"start"), "{types:?}");
    assert_eq!(types[types.len() - 2], "error", "{types:?}");
    assert_eq!(types.last(), Some(&"end"), "{types:?}");
    assert_eq!(
        types.iter().filter(|kind| **kind == "end").count(),
        1,
        "end is written once: {types:?}"
    );

    let error = &values[values.len() - 2];
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "{error}"
    );
    assert_eq!(values.last().expect("end")["reason"], "error");
}

#[test]
fn the_step_budget_exits_124() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let (base_url, _seen) = serve(vec![tool_call_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "loop", "--max-steps", "1", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", config_dir.path())
        .output()
        .expect("run niki");

    assert_eq!(output.status.code(), Some(124));
}

#[test]
fn continue_sends_the_saved_turns_back_to_the_model() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let (base_url, seen) = serve(vec![answer_turn(), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let run = |prompt: &str, resume: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_niki"));
        command
            .args(["-n", prompt, "--quiet"])
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(workspace.path())
            .env("NIKI_TEST_KEY", "test-key")
            .env("NIKI_HOME", config_dir.path());
        if resume {
            command.arg("--continue");
        }
        command.output().expect("run niki")
    };

    let first = run("first prompt", false);
    assert!(first.status.success(), "exit {:?}", first.status.code());
    let second = run("second prompt", true);
    assert!(
        second.status.success(),
        "exit {:?}\nstderr: {}",
        second.status.code(),
        String::from_utf8_lossy(&second.stderr)
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].contains("\"role\":\"assistant\""),
        "the saved answer is replayed: {}",
        requests[1]
    );
    assert!(
        requests[1].contains("Wrote hello.txt."),
        "the saved answer text is replayed: {}",
        requests[1]
    );
    assert!(
        requests[1].contains("first prompt") && requests[1].contains("second prompt"),
        "both prompts are in the request: {}",
        requests[1]
    );
}

#[test]
fn an_unknown_resume_id_is_a_clear_failure() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let config = config_dir.path().join("config.toml");
    write_config(&config, "http://127.0.0.1:1");

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "hi", "--resume", "no-such-session", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", config_dir.path())
        .output()
        .expect("run niki");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no saved session"), "{stderr}");
}

#[test]
fn continue_skips_an_archived_session_while_an_explicit_id_still_resumes_it() {
    let workspace = tempfile::tempdir().expect("workspace");
    let home = tempfile::tempdir().expect("home");
    let (base_url, seen) = serve(vec![answer_turn(), answer_turn()]);
    let config = home.path().join("config.toml");
    write_config(&config, &base_url);

    let root = workspace
        .path()
        .canonicalize()
        .expect("canonical workspace");
    let store =
        niki_session::SessionStore::open(home.path().join("sessions.db")).expect("session store");
    let older = store.create(&root).expect("older session");
    store
        .append(&older, "user", "older prompt")
        .expect("older prompt");
    let archived = store.create(&root).expect("archived session");
    store
        .append(&archived, "user", "archived prompt")
        .expect("archived prompt");
    store.set_archived(&archived, true).expect("archive");
    drop(store);

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_niki"))
            .args(["-n", "next", "--quiet"])
            .args(args)
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(workspace.path())
            .env("NIKI_TEST_KEY", "test-key")
            .env("NIKI_HOME", home.path())
            .output()
            .expect("run niki")
    };

    let continued = run(&["--continue"]);
    assert!(
        continued.status.success(),
        "exit {:?}\nstderr: {}",
        continued.status.code(),
        String::from_utf8_lossy(&continued.stderr)
    );

    let resumed = run(&["--resume", archived.as_str()]);
    assert!(
        resumed.status.success(),
        "exit {:?}\nstderr: {}",
        resumed.status.code(),
        String::from_utf8_lossy(&resumed.stderr)
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].contains("older prompt"),
        "the live session supplies the history: {}",
        requests[0]
    );
    assert!(
        !requests[0].contains("archived prompt"),
        "the archived session is skipped: {}",
        requests[0]
    );
    assert!(
        requests[1].contains("archived prompt"),
        "an explicit id still loads it: {}",
        requests[1]
    );
}

#[test]
fn continue_with_only_an_archived_session_fails_as_if_none_existed() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let config = config_dir.path().join("config.toml");
    write_config(&config, "http://127.0.0.1:1");

    let root = workspace
        .path()
        .canonicalize()
        .expect("canonical workspace");
    let store =
        niki_session::SessionStore::open(config_dir.path().join("sessions.db")).expect("store");
    let archived = store.create(&root).expect("session");
    store.append(&archived, "user", "old news").expect("append");
    store.set_archived(&archived, true).expect("archive");
    drop(store);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "hi", "--continue", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", config_dir.path())
        .output()
        .expect("run niki");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no saved session"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn continue_resolves_a_symlinked_workspace_root_to_the_same_session() {
    let temp = tempfile::tempdir().expect("temp");
    let real = temp.path().join("real");
    let link = temp.path().join("link");
    std::fs::create_dir_all(&real).expect("real");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let home = tempfile::tempdir().expect("home");
    let (base_url, seen) = serve(vec![answer_turn(), answer_turn()]);
    let config = home.path().join("config.toml");
    write_config(&config, &base_url);

    let run = |prompt: &str, root: &Path, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_niki"))
            .args(["-n", prompt, "--quiet"])
            .args(extra)
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(root)
            .env("NIKI_TEST_KEY", "test-key")
            .env("NIKI_HOME", home.path())
            .output()
            .expect("run niki")
    };

    let first = run("from real", &real, &[]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = run("from link", &link, &["--continue"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("from real"), "{}", requests[1]);
    assert!(requests[1].contains("from link"), "{}", requests[1]);
}

#[cfg(unix)]
fn notify_program(dir: &Path, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join("notify.sh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("notify script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    path
}

/// The script used by the record-the-call tests: it appends its arguments and
/// the stdin document to the file named by its first argument.
#[cfg(unix)]
const RECORDING_BODY: &str = "\
out=\"$1\"; shift
{
  printf 'argc=%s\\n' \"$#\"
  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done
  cat
  printf '\\nEND\\n'
} >> \"$out\"";

#[cfg(unix)]
fn add_notify(config: &Path, program: &Path, args: &[String]) {
    let mut text = std::fs::read_to_string(config).expect("config");
    let args: Vec<String> = args.iter().map(|arg| format!("{arg:?}")).collect();
    text.push_str(&format!(
        "\n[notify]\nprogram = {:?}\nargs = [{}]\n",
        program.display().to_string(),
        args.join(", ")
    ));
    std::fs::write(config, text).expect("config with notify");
}

#[cfg(unix)]
fn notify_documents(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).expect("JSON payload"))
        .collect()
}

#[cfg(unix)]
fn notify_batches(path: &Path) -> Vec<Vec<Value>> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.split("END")
        .filter_map(|batch| {
            let documents: Vec<Value> = batch
                .lines()
                .filter(|line| line.starts_with('{'))
                .map(|line| serde_json::from_str(line).expect("JSON payload"))
                .collect();
            (!documents.is_empty()).then_some(documents)
        })
        .collect()
}

#[cfg(unix)]
fn wait_for_notify(path: &Path) -> Vec<Value> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let documents = notify_documents(path);
        if !documents.is_empty() {
            return documents;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the notify program did not run"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn wait_for_batches(path: &Path, count: usize) -> Vec<Vec<Value>> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let batches = notify_batches(path);
        if batches.len() >= count {
            return batches;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the notify program ran {} time(s), expected {count}",
            batches.len()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn text_turn(text: &str) -> String {
    sse(&[
        json!({"choices": [{"delta": {"content": text}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 5}}),
    ])
}

#[cfg(unix)]
fn task_call_turn() -> String {
    let arguments = json!({"description": "child job", "prompt": "do the child job"}).to_string();
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call_task",
            "type": "function",
            "function": {"name": "task", "arguments": arguments}
        }]}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

#[cfg(unix)]
#[test]
fn the_notify_program_runs_once_per_turn_with_the_documented_payload() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let log = config_dir.path().join("notify.log");
    let script = notify_program(config_dir.path(), RECORDING_BODY);
    add_notify(
        &config,
        &script,
        &[
            log.display().to_string(),
            "--title".to_owned(),
            "Niki".to_owned(),
            "$(echo pwned)".to_owned(),
        ],
    );

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello", "--output-format", "json", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let printed: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");

    let batches = wait_for_batches(&log, 1);
    assert_eq!(batches.len(), 1, "the program runs once per turn");
    let payload = &batches[0][0];
    assert_eq!(payload["event"], "turn_end");
    assert_eq!(payload["session"], printed["session"]);
    assert_eq!(payload["model"], "mock:mock-model");
    assert_eq!(
        payload["cwd"],
        workspace
            .path()
            .canonicalize()
            .expect("canonical")
            .display()
            .to_string()
    );
    assert_eq!(payload["reason"], "end_turn");
    assert_eq!(payload["steps"], 1);
    assert_eq!(payload["tool_calls"], 0);
    assert_eq!(payload["answer"], "Wrote hello.txt.");

    let recorded = std::fs::read_to_string(&log).expect("log");
    assert!(recorded.contains("argc=3\n"), "{recorded}");
    let args: Vec<&str> = recorded
        .lines()
        .filter_map(|line| line.strip_prefix("arg="))
        .collect();
    assert_eq!(
        args,
        vec!["--title", "Niki", "$(echo pwned)"],
        "arguments are passed verbatim"
    );
}

#[cfg(unix)]
#[test]
fn a_configured_program_without_a_program_spawns_nothing() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);
    let mut text = std::fs::read_to_string(&config).expect("config");
    text.push_str("\n[notify]\nargs = [\"--title\", \"Niki\"]\n");
    std::fs::write(&config, text).expect("config");

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "exit {:?}", output.status.code());
    assert_eq!(stdout, "Wrote hello.txt.\n");
    assert!(!stderr.contains("notify"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_failing_notify_program_warns_on_stderr_and_keeps_the_exit_code() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);
    let script = notify_program(config_dir.path(), "exit 7");
    add_notify(&config, &script, &[]);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello", "--output-format", "json", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "a failing notifier does not change the exit code: {:?}",
        output.status.code()
    );
    let printed: Value = serde_json::from_str(stdout.trim()).expect("stdout stays one JSON object");
    assert_eq!(printed["answer"], "Wrote hello.txt.");
    assert!(!stdout.contains("warning"), "stdout stays clean: {stdout}");
    assert!(stderr.contains("niki: warning:"), "{stderr}");
    assert!(stderr.contains("notify"), "{stderr}");
    assert!(stderr.contains("exited with"), "{stderr}");
    // The loopback provider reports 12 input tokens for a request of a few
    // thousand, which a local server would only do if it cut the prompt; that
    // warning is not the one this test is about.
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.contains("niki: warning:") && !line.contains("smaller context"))
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn a_missing_or_non_executable_program_is_a_warning_not_an_error() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![answer_turn(), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let base_config = std::fs::read_to_string(&config).expect("config");
    let run = |program: &Path| {
        std::fs::write(
            &config,
            format!(
                "{base_config}\n[notify]\nprogram = {:?}\n",
                program.display().to_string()
            ),
        )
        .expect("config");
        Command::new(env!("CARGO_BIN_EXE_niki"))
            .args(["-n", "say hello", "--quiet"])
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(workspace.path())
            .env("NIKI_TEST_KEY", "test-key")
            .env("NIKI_HOME", home.path())
            .output()
            .expect("run niki")
    };

    let missing = run(Path::new("/nonexistent/niki-notify-test"));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        missing.status.success(),
        "a missing notifier is not an error: {:?}",
        missing.status.code()
    );
    assert_eq!(
        String::from_utf8_lossy(&missing.stdout),
        "Wrote hello.txt.\n"
    );
    assert!(stderr.contains("could not start"), "{stderr}");

    let not_executable = config_dir.path().join("plain.sh");
    std::fs::write(&not_executable, "#!/bin/sh\nexit 0\n").expect("file");
    let refused = run(&not_executable);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        refused.status.success(),
        "a non-executable notifier is not an error: {:?}",
        refused.status.code()
    );
    assert_eq!(
        String::from_utf8_lossy(&refused.stdout),
        "Wrote hello.txt.\n"
    );
    assert!(stderr.contains("could not start"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_subagent_turn_does_not_notify() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, seen) = serve(vec![
        task_call_turn(),
        text_turn("Child finished."),
        text_turn("Parent done."),
    ]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let log = config_dir.path().join("notify.log");
    let script = notify_program(config_dir.path(), RECORDING_BODY);
    add_notify(&config, &script, &[log.display().to_string()]);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "delegate this", "--quiet"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    assert_eq!(stdout, "Parent done.\n");
    assert_eq!(seen.lock().expect("lock").len(), 3, "parent, child, parent");

    let documents = wait_for_notify(&log);
    assert_eq!(
        documents.len(),
        1,
        "only the parent turn notifies: {documents:?}"
    );
    assert_eq!(documents[0]["answer"], "Parent done.");
    assert_eq!(documents[0]["steps"], 2);
    assert_eq!(documents[0]["tool_calls"], 1);
}

#[test]
fn continue_gives_the_model_back_the_tool_call_and_its_result() {
    let workspace = tempfile::tempdir().expect("workspace");
    let home = tempfile::tempdir().expect("home");
    std::fs::write(workspace.path().join("notes.txt"), "the secret is 42\n").expect("notes");
    let (base_url, seen) = serve(vec![
        read_file_turn("notes.txt"),
        answer_turn(),
        answer_turn(),
    ]);
    let config = home.path().join("config.toml");
    write_config(&config, &base_url);

    let run = |prompt: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_niki"))
            .args(["-n", prompt, "--quiet", "--mode", "auto"])
            .args(extra)
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(workspace.path())
            .env("NIKI_TEST_KEY", "test-key")
            .env("NIKI_HOME", home.path())
            .output()
            .expect("run niki")
    };
    let first = run("read notes.txt", &[]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = run("what was in it?", &["--continue"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );

    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 3, "two model turns, then one resumed turn");
    let resumed = &requests[2];
    assert!(
        resumed.contains("\"role\":\"tool\""),
        "the result is sent again: {resumed}"
    );
    assert!(
        resumed.contains("the secret is 42"),
        "with what the tool read: {resumed}"
    );
    assert!(resumed.contains("\"tool_calls\""), "{resumed}");
    assert!(resumed.contains("what was in it?"), "{resumed}");
}

#[cfg(unix)]
#[test]
fn a_take_runs_the_real_binary_in_a_worktree_and_keep_applies_it() {
    use niki_tui_live::takes::{TakeRunner, TakeSet, TakeState};

    let workspace = tempfile::tempdir().expect("workspace");
    let home = tempfile::tempdir().expect("home");
    let repo = workspace.path();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .expect("git");
        assert!(status.status.success(), "git {args:?}");
        String::from_utf8_lossy(&status.stdout).into_owned()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("README.md"), "demo\n").expect("readme");
    git(&["add", "-A"]);
    git(&["commit", "-qm", "init"]);

    let (base_url, seen) = serve(vec![tool_call_turn(), answer_turn()]);
    let config = home.path().join("config.toml");
    write_config(&config, &base_url);
    let runner = TakeRunner {
        program: std::path::PathBuf::from(env!("CARGO_BIN_EXE_niki")),
        config: Some(config),
        allow: None,
        sandbox: None,
        env: vec![
            ("NIKI_TEST_KEY".to_owned(), "test-key".to_owned()),
            ("NIKI_HOME".to_owned(), home.path().display().to_string()),
        ],
    };
    let mut set = TakeSet::start(
        &runner,
        repo,
        "create hello.txt",
        "mock:mock-model",
        "auto",
        Some("be brief"),
        1,
    )
    .expect("start");
    for _ in 0..400 {
        set.poll();
        if !set.running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    match &set.takes[0].state {
        TakeState::Done(summary) => {
            assert_eq!(summary.reason, "end_turn", "{summary:?}");
            assert_eq!(summary.files, 1, "{summary:?}");
            assert_eq!(summary.tool_calls, 1, "{summary:?}");
            assert_eq!(summary.answer, "Wrote hello.txt.");
        }
        other => panic!("the take did not finish cleanly: {other:?}"),
    }
    assert!(
        !repo.join("hello.txt").exists(),
        "the take wrote in its own worktree"
    );
    let first = seen.lock().expect("lock")[0].clone();
    assert!(
        first.contains("be brief"),
        "the session's instructions reach the take: {first}"
    );

    let kept = set.keep(1).expect("keep");
    assert!(kept.starts_with("kept take 1"), "{kept}");
    assert_eq!(
        std::fs::read_to_string(repo.join("hello.txt")).expect("kept file"),
        "hello from rust"
    );
    assert_eq!(git(&["worktree", "list"]).lines().count(), 1);
    assert!(
        !home.path().join("sessions.db").exists()
            || niki_session::SessionStore::open(home.path().join("sessions.db"))
                .expect("store")
                .list_active()
                .expect("list")
                .is_empty(),
        "an ephemeral take saves no session"
    );
}

/// A turn whose scripted model calls the shell tool with `printenv`.
fn shell_env_turn() -> String {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "shell",
                "arguments": "{\"command\":\"printenv\"}"
            }
        }]}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        json!({"choices": [{"delta": {"content": "Done."}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 2}}),
    ])
}

/// The `git` child started for the environment summary is stripped of
/// credential-shaped variables like every other child.
#[cfg(unix)]
#[test]
fn the_environment_git_child_gets_a_filtered_environment() {
    use std::os::unix::fs::PermissionsExt as _;
    let workspace = tempfile::tempdir().expect("workspace");
    let home = tempfile::tempdir().expect("home");
    let fake = tempfile::tempdir().expect("fake bin");
    let dump = fake.path().join("env.txt");
    let script = fake.path().join("git");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nenv > '{}'\nprintf 'main\\n'\n", dump.display()),
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = home.path().join("config.toml");
    write_config(&config, &base_url);
    let path = format!(
        "{}:{}",
        fake.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "hello", "--quiet", "--mode", "manual"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("PATH", &path)
        .env("NIKI_TEST_KEY", "env-canary-value")
        .env("SOME_OTHER_TOKEN", "token-canary-value")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let dumped = std::fs::read_to_string(&dump).expect("the fake git ran");
    assert!(dumped.contains("PATH="), "{dumped}");
    assert!(
        !dumped.contains("env-canary-value"),
        "a configured credential reached the git child: {dumped}"
    );
    assert!(
        !dumped.contains("token-canary-value"),
        "a credential-shaped variable reached the git child: {dumped}"
    );
}

/// A shell child sees no provider key and no credential-shaped variable,
/// unless `[execution].env_keep` names the variable on purpose.
#[test]
fn a_shell_child_gets_a_filtered_environment() {
    let workspace = tempfile::tempdir().expect("workspace");
    let home = tempfile::tempdir().expect("home");
    let config = home.path().join("config.toml");

    let run = |env_keep: Option<&str>| -> (bool, String, String, Vec<String>) {
        // Every run gets its own mock: `serve` answers each scripted response
        // once and then drops its listener.
        let (base_url, seen) = serve(vec![shell_env_turn(), answer_turn()]);
        if let Some(keep) = env_keep {
            std::fs::write(
                &config,
                format!(
                    "[models]\ndefault = \"mock:mock-model\"\n\n[providers.mock]\nbase_url = \"{base_url}\"\napi_key_env = \"NIKI_TEST_KEY\"\n\n[execution]\nenv_keep = [\"{keep}\"]\n"
                ),
            )
            .expect("config");
        } else {
            write_config(&config, &base_url);
        }
        let output = Command::new(env!("CARGO_BIN_EXE_niki"))
            .args([
                "-n",
                "run printenv",
                "--quiet",
                "--mode",
                "auto",
                "--allow",
                "printenv",
            ])
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(workspace.path())
            .env("NIKI_TEST_KEY", "test-key-value")
            .env("NIKI_TEST_TOKEN", "test-token-value")
            .env("NIKI_HOME", home.path())
            .output()
            .expect("run niki");
        let requests = seen.lock().expect("lock").clone();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            requests,
        )
    };

    let (ok, stdout, stderr, requests) = run(None);
    assert!(ok, "stdout: {stdout}\nstderr: {stderr}");
    let tool_result = requests
        .iter()
        .find(|request| request.contains("\"role\":\"tool\""))
        .expect("the tool result reaches the model");
    assert!(
        !tool_result.contains("test-key-value") && !tool_result.contains("test-token-value"),
        "a shell child leaked a credential: {tool_result}"
    );
    assert!(
        tool_result.contains("NIKI_HOME"),
        "the child lost its ordinary environment: {tool_result}"
    );

    let (ok, stdout, stderr, requests) = run(Some("NIKI_TEST_KEY"));
    assert!(ok, "stdout: {stdout}\nstderr: {stderr}");
    let tool_result = requests
        .iter()
        .find(|request| request.contains("\"role\":\"tool\""))
        .expect("the tool result reaches the model");
    assert!(
        tool_result.contains("NIKI_TEST_KEY=test-key-value"),
        "env_keep did not forward the named variable: {tool_result}"
    );
    assert!(
        !tool_result.contains("test-token-value"),
        "env_keep widened past its name: {tool_result}"
    );
}

/// A read-only headless run hides the file mutators from discovery and
/// refuses a call of one: the request the mock receives carries no
/// `write_file` schema, and the tool result the next request reports is the
/// read-only refusal, not a write.
#[test]
fn read_only_refuses_writes_and_hides_them_from_discovery() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, seen) = serve(vec![tool_call_turn(), answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "create hello.txt",
            "--mode",
            "auto",
            "--read-only",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    assert_eq!(stdout, "Wrote hello.txt.\n");
    assert!(
        !workspace.path().join("hello.txt").exists(),
        "read-only must not write"
    );

    let requests = seen.lock().expect("lock");
    assert!(
        !requests[0].contains("\"write_file\""),
        "the write tool is not advertised: {}",
        requests[0]
    );
    assert!(requests[1].contains("read-only"), "{}", requests[1]);
}

/// A turn whose scripted model calls the shell tool with `command`.
fn shell_command_turn(command: &str) -> String {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "shell",
                "arguments": json!({ "command": command }).to_string()
            }
        }]}, "finish_reason": null}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

#[test]
fn headless_json_reports_a_blocked_action_when_consent_is_unavailable() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![
        shell_command_turn("touch should-not-exist.txt"),
        answer_turn(),
    ]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "touch a file",
            "--mode",
            "manual",
            "--output-format",
            "json",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let value: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    assert_eq!(value["mode"], "manual");
    let blocked = value["blocked_actions"]
        .as_array()
        .expect("blocked_actions is an array");
    assert_eq!(blocked.len(), 1, "{stdout}");
    assert_eq!(blocked[0]["tool"], "shell");
    assert_eq!(blocked[0]["action"], "touch should-not-exist.txt");
    assert_eq!(blocked[0]["mode"], "manual");
    assert_eq!(blocked[0]["reason"], "consent_unavailable");
    assert!(
        !workspace.path().join("should-not-exist.txt").exists(),
        "a blocked action does not run"
    );
}

#[test]
fn headless_jsonl_streams_a_blocked_action_event() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![
        shell_command_turn("touch should-not-exist.txt"),
        answer_turn(),
    ]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "touch a file",
            "--mode",
            "manual",
            "--output-format",
            "jsonl",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let values = jsonl_objects(&stdout);
    let blocked: Vec<&Value> = values
        .iter()
        .filter(|value| value["type"] == "blocked_action")
        .collect();
    assert_eq!(blocked.len(), 1, "{stdout}");
    assert_eq!(blocked[0]["tool"], "shell");
    assert_eq!(blocked[0]["action"], "touch should-not-exist.txt");
    assert_eq!(blocked[0]["mode"], "manual");
    assert_eq!(blocked[0]["reason"], "consent_unavailable");
    assert_eq!(values.last().expect("end")["type"], "end");
}

#[test]
fn headless_defaults_to_guarded_auto_and_says_so_once() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    write_config(&config, &base_url);

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args(["-n", "say hello", "--output-format", "json"])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let value: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    assert_eq!(
        value["mode"], "auto",
        "the built-in default is guarded auto"
    );
    assert_eq!(
        stderr
            .matches("guarded auto is now the default approval mode")
            .count(),
        1,
        "the migration notice appears once: {stderr}"
    );
}

#[test]
fn a_config_permissions_cap_narrows_a_headless_run() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let (base_url, _seen) = serve(vec![answer_turn()]);
    let config = config_dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[models]\ndefault = \"mock:mock-model\"\n\n[providers.mock]\nbase_url = \"{base_url}\"\napi_key_env = \"NIKI_TEST_KEY\"\n\n[permissions]\nmode = \"manual\"\n"
        ),
    )
    .expect("config");

    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "say hello",
            "--mode",
            "yolo",
            "--output-format",
            "json",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let value: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    assert_eq!(value["mode"], "manual", "the configured cap wins");
}

#[test]
fn auto_mode_refuses_a_local_check_in_an_untrusted_workspace_until_trusted() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let config = config_dir.path().join("config.toml");

    let (base_url, seen) = serve(vec![
        shell_command_turn("cargo fmt --all -- --check"),
        answer_turn(),
    ]);
    write_config(&config, &base_url);
    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "check the formatting",
            "--mode",
            "auto",
            "--output-format",
            "json",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let value: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    let blocked = value["blocked_actions"]
        .as_array()
        .expect("blocked_actions is an array");
    assert_eq!(blocked.len(), 1, "{stdout}");
    assert_eq!(blocked[0]["tool"], "shell");
    assert_eq!(blocked[0]["action"], "cargo fmt --all -- --check");
    assert_eq!(blocked[0]["mode"], "auto");
    assert_eq!(blocked[0]["reason"], "consent_unavailable");
    {
        let requests = seen.lock().expect("lock");
        assert!(
            requests[1].contains("not trusted for unattended checks"),
            "the model reads why the check was refused: {}",
            requests[1]
        );
    }

    trust_workspace(home.path(), workspace.path());
    let (base_url, seen) = serve(vec![
        shell_command_turn("cargo fmt --all -- --check"),
        answer_turn(),
    ]);
    write_config(&config, &base_url);
    let output = Command::new(env!("CARGO_BIN_EXE_niki"))
        .args([
            "-n",
            "check the formatting",
            "--mode",
            "auto",
            "--output-format",
            "json",
            "--quiet",
        ])
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(workspace.path())
        .env("NIKI_TEST_KEY", "test-key")
        .env("NIKI_HOME", home.path())
        .output()
        .expect("run niki");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    let value: Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    let blocked = value["blocked_actions"]
        .as_array()
        .expect("blocked_actions is an array");
    assert!(
        blocked.is_empty(),
        "a trusted workspace runs the check unattended: {stdout}"
    );
    let requests = seen.lock().expect("lock");
    assert!(
        !requests[1].contains("not trusted for unattended checks"),
        "{}",
        requests[1]
    );
}

struct AcpSession {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    next_id: u64,
    permissions: Vec<Value>,
}

impl AcpSession {
    fn start(config: &Path, root: &Path, home: &Path) -> Self {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        let mut child = Command::new(env!("CARGO_BIN_EXE_niki"))
            .args(["--acp", "--mode", "auto", "--quiet"])
            .arg("--config")
            .arg(config)
            .arg("--root")
            .arg(root)
            .env("NIKI_TEST_KEY", "test-key")
            .env("NIKI_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start niki --acp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if sender.send(trimmed.to_owned()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next_id: 0,
            permissions: Vec::new(),
        }
    }

    fn send(&mut self, frame: Value) {
        use std::io::Write;
        let mut bytes = serde_json::to_vec(&frame).expect("frame");
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).expect("write frame");
        self.stdin.flush().expect("flush frame");
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("no answer to {method} within 30s"));
            let frame: Value = serde_json::from_str(&line)
                .unwrap_or_else(|error| panic!("not JSON: {line:?} ({error})"));
            if frame["method"] == json!("session/request_permission") {
                self.permissions.push(frame.clone());
                let request_id = frame["id"].clone();
                self.send(json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": { "outcome": "selected", "optionId": "reject" },
                    },
                }));
                continue;
            }
            if frame.get("method").is_some() {
                continue;
            }
            if frame["id"] == json!(id) {
                return frame;
            }
        }
    }

    fn prompt(&mut self, cwd: &Path, text: &str) -> Value {
        let init = self.call("initialize", json!({ "protocolVersion": 1 }));
        assert!(init["result"].is_object(), "{init}");
        let created = self.call(
            "session/new",
            json!({ "cwd": cwd.to_str().expect("utf-8"), "mcpServers": [] }),
        );
        let session = created["result"]["sessionId"]
            .as_str()
            .expect("session id")
            .to_owned();
        self.call(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{ "type": "text", "text": text }],
            }),
        )
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn acp_asks_before_a_local_check_in_an_untrusted_workspace_until_trusted() {
    let workspace = tempfile::tempdir().expect("workspace");
    let config_dir = tempfile::tempdir().expect("config");
    let home = tempfile::tempdir().expect("home");
    let config = config_dir.path().join("config.toml");

    let (base_url, seen) = serve(vec![
        shell_command_turn("cargo fmt --all -- --check"),
        answer_turn(),
    ]);
    write_config(&config, &base_url);
    let mut session = AcpSession::start(&config, workspace.path(), home.path());
    let response = session.prompt(workspace.path(), "check the formatting");
    assert!(response["result"].is_object(), "{response}");
    assert_eq!(
        session.permissions.len(),
        1,
        "an untrusted local check reaches the editor for permission: {:?}",
        session.permissions
    );
    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2, "the turn continued after the refusal");
    assert!(
        requests[1].contains("not approved"),
        "the model read the rejection: {}",
        requests[1]
    );
    drop(requests);

    trust_workspace(home.path(), workspace.path());
    let (base_url, seen) = serve(vec![
        shell_command_turn("cargo fmt --all -- --check"),
        answer_turn(),
    ]);
    write_config(&config, &base_url);
    let mut session = AcpSession::start(&config, workspace.path(), home.path());
    let response = session.prompt(workspace.path(), "check the formatting");
    assert!(response["result"].is_object(), "{response}");
    assert!(
        session.permissions.is_empty(),
        "a trusted workspace runs the check without asking: {:?}",
        session.permissions
    );
    let requests = seen.lock().expect("lock");
    assert_eq!(requests.len(), 2, "the tool ran and the model answered");
    assert!(
        requests[1].contains("\"role\":\"tool\""),
        "the check was dispatched: {}",
        requests[1]
    );
    assert!(
        !requests[1].contains("not approved"),
        "the check was not refused: {}",
        requests[1]
    );
}
