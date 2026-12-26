use super::*;
use crate::change::{ChangeEntry, ChangeHunk, Owner};
use niki_tools::{AskOption, AskRequest};
use niki_tui::Keymap;
use std::collections::BTreeMap;

fn change_hunk(new_start: u32, text: &str) -> niki_render::Hunk {
    niki_render::Hunk {
        old_start: new_start,
        new_start,
        lines: vec![niki_render::DiffLine {
            kind: niki_render::DiffKind::Add,
            old_no: None,
            new_no: Some(new_start),
            text: text.to_owned(),
        }],
    }
}

fn change_view(files: &[(&str, Vec<niki_render::Hunk>)]) -> ChangeSet {
    ChangeSet {
        scope: Scope::ThisTurn,
        entries: files
            .iter()
            .map(|(path, hunks)| ChangeEntry {
                path: (*path).to_owned(),
                owner: Owner::Agent,
                note: None,
                hunks: hunks
                    .iter()
                    .cloned()
                    .map(|hunk| ChangeHunk {
                        hunk,
                        owner: Owner::Agent,
                    })
                    .collect(),
                fingerprint: "f".to_owned(),
                additions: 1,
                deletions: 0,
            })
            .collect(),
        withheld: None,
    }
}

fn collected(app: &mut App, changes: ChangeSet) {
    app.apply_collection(change::Outcome {
        generation: 0,
        views: None,
        changes,
        error: None,
    });
}

fn app() -> App {
    App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: PathBuf::from("/work"),
    })
}

#[test]
fn recipient_switches_preserve_drafts_cursors_and_inline_email_stays_plain() {
    let mut app = app();
    type_text(&mut app, "fix the parser cursor");
    for _ in 0..6 {
        let _ = press(&mut app, KeyCode::Left);
    }
    let coder = (app.composer.text().to_owned(), app.composer.cursor());
    assert_eq!(coder.1, 15);

    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
    assert_eq!(app.recipient().label(), "@planner");
    assert_eq!(
        app.composer.text(),
        "",
        "the planner starts with its own draft"
    );

    type_text(&mut app, "email ops@planner.example about the parser");
    for _ in 0..5 {
        let _ = press(&mut app, KeyCode::Left);
    }
    let planner = (app.composer.text().to_owned(), app.composer.cursor());

    // `/duo target` from the palette keeps the active draft under its target.
    app.slash("/duo target coder");
    assert_eq!(app.recipient().label(), "@coder");
    assert_eq!(
        (app.composer.text().to_owned(), app.composer.cursor()),
        coder
    );

    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
    assert_eq!(app.recipient().label(), "@planner");
    assert_eq!(
        (app.composer.text().to_owned(), app.composer.cursor()),
        planner
    );

    // A typed `/duo target` command switches without filing the command text.
    app.composer.clear();
    type_text(&mut app, "/duo target coder");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.recipient().label(), "@coder");
    assert_eq!(app.composer.text(), coder.0);

    app.composer.restore_draft(
        "send to ops@planner.example and @coder now",
        "send".chars().count(),
    );
    let command = press(&mut app, KeyCode::Enter);
    let Some(Command::Submit(sent)) = command else {
        panic!("expected the coder submission, got {command:?}");
    };
    assert_eq!(sent, "send to ops@planner.example and @coder now");
}

#[test]
fn park_keeps_the_composer_and_recall_restores_it() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    type_text(&mut app, "keep this\nand this");
    app.slash("/park shorter error");

    let drafts = app
        .sessions
        .as_ref()
        .expect("store")
        .drafts(&root)
        .expect("drafts");
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].name, "shorter error");
    assert_eq!(drafts[0].text, "keep this\nand this");
    assert_eq!(drafts[0].cursor, 18, "the caret is where it was parked");

    app.composer.clear();
    app.slash("/drafts");
    assert!(matches!(app.modal, Some(Modal::Drafts(_))));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.composer.text(), "keep this\nand this");
    assert_eq!(app.composer.cursor(), 18);
    assert!(app.modal.is_none());
}

#[test]
fn a_recipe_saves_the_draft_and_the_last_check() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    app.checks.push(CheckRecord::from_error(
        1,
        "call-1".to_owned(),
        "cargo test --workspace".to_owned(),
        root.clone(),
        "boom",
        0,
        None,
    ));
    let draft = "shorten this failure\nfor a first-time contributor";
    type_text(&mut app, draft);

    app.slash("/recipe save shorter error");

    assert_eq!(app.composer.text(), draft, "saving keeps the draft");
    let saved = app
        .sessions
        .as_ref()
        .expect("store")
        .recipe(&root, "shorter error")
        .expect("read")
        .expect("a saved exercise");
    assert_eq!(saved.instruction, draft);
    assert_eq!(saved.command.as_deref(), Some("cargo test --workspace"));
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("saved `shorter error`"), "{}", last.text);
    assert!(
        last.text.contains("cargo test --workspace"),
        "{}",
        last.text
    );
}

#[test]
fn bare_recipe_saves_the_draft_under_its_first_line() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    type_text(
        &mut app,
        "lead with the recovery command\nand keep the exit code",
    );

    app.slash("/recipe");

    assert_eq!(
        app.composer.text(),
        "lead with the recovery command\nand keep the exit code",
        "the palette path keeps the draft"
    );
    let saved = app
        .sessions
        .as_ref()
        .expect("store")
        .recipe(&root, "lead with the recovery command")
        .expect("read")
        .expect("a saved exercise");
    assert_eq!(
        saved.instruction,
        "lead with the recovery command\nand keep the exit code"
    );
    let last = app.transcript.rows().last().expect("a notice");
    assert!(
        last.text.contains("saved `lead with the recovery command`"),
        "{}",
        last.text
    );
}

#[test]
fn a_save_without_a_check_says_there_is_no_verification_command() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    type_text(&mut app, "explain the failing step first");

    app.slash("/recipe save order-the-error");

    let saved = app
        .sessions
        .as_ref()
        .expect("store")
        .recipe(&root, "order-the-error")
        .expect("read")
        .expect("a saved exercise");
    assert!(saved.command.is_none());
    let last = app.transcript.rows().last().expect("a notice");
    assert!(
        last.text.contains("no verification command"),
        "{}",
        last.text
    );
}

#[test]
fn recalling_a_recipe_fills_an_empty_composer_and_refuses_to_replace_a_draft() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    app.checks.push(CheckRecord::from_error(
        1,
        "call-1".to_owned(),
        "cargo test --workspace".to_owned(),
        root.clone(),
        "boom",
        0,
        None,
    ));
    type_text(&mut app, "shorten this failure");
    app.slash("/recipe save shorter error");
    app.composer.clear();

    app.slash("/recipe shorter error");

    assert_eq!(app.composer.text(), "shorten this failure");
    let rows = app.transcript.rows();
    let tail: Vec<&str> = rows
        .iter()
        .rev()
        .take(2)
        .map(|row| row.text.as_str())
        .collect();
    assert!(
        tail.iter()
            .any(|text| text.contains("cargo test --workspace")
                && text.contains("nothing runs until you send it")),
        "{tail:?}"
    );

    app.composer.clear();
    type_text(&mut app, "keep me");
    app.slash("/recipe shorter error");
    assert_eq!(app.composer.text(), "keep me", "the draft is not replaced");
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("park or clear it"), "{}", last.text);
}

#[test]
fn recipes_list_for_their_workspace_survive_a_restart_and_delete() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    type_text(&mut app, "shorten this failure");
    app.slash("/recipe save shorter error");
    app.composer.clear();

    app.slash("/recipe");
    let rows = app.transcript.rows();
    let listed: Vec<&str> = rows
        .iter()
        .rev()
        .take(3)
        .map(|row| row.text.as_str())
        .collect();
    assert!(
        listed.iter().any(|text| text.contains("shorter error")),
        "{listed:?}"
    );

    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    next.attach_sessions(store(&temp));
    next.slash("/recipe");
    assert!(
        next.transcript
            .rows()
            .iter()
            .any(|row| row.text.contains("shorter error")),
        "a restart still lists the saved exercise"
    );

    let other = temp.path().join("elsewhere");
    std::fs::create_dir_all(&other).expect("dir");
    assert!(
        app.sessions
            .as_ref()
            .expect("store")
            .recipes(&other)
            .expect("recipes")
            .is_empty(),
        "another workspace sees none of them"
    );

    app.slash("/recipe delete shorter error");
    assert!(
        app.sessions
            .as_ref()
            .expect("store")
            .recipes(&root)
            .expect("recipes")
            .is_empty()
    );
    app.slash("/recipe delete shorter error");
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("no exercise named"), "{}", last.text);
}

#[test]
fn parking_the_same_name_replaces_the_old_row_and_d_removes_it() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    type_text(&mut app, "one");
    app.slash("/park idea");
    app.composer.clear();
    type_text(&mut app, "two");
    app.slash("/park idea");
    let drafts = app
        .sessions
        .as_ref()
        .expect("store")
        .drafts(&root)
        .expect("drafts");
    assert_eq!(drafts.len(), 1, "the name is the key");
    assert_eq!(drafts[0].text, "two");

    app.slash("/drafts");
    press(&mut app, KeyCode::Delete);
    assert!(
        app.sessions
            .as_ref()
            .expect("store")
            .drafts(&root)
            .expect("drafts")
            .is_empty()
    );
}

#[test]
fn ctrl_r_in_the_shelf_renames_the_parked_draft() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    type_text(&mut app, "one");
    app.slash("/park idea");
    app.slash("/drafts");
    press_ctrl(&mut app, 'r');
    for _ in 0.."idea".len() {
        press(&mut app, KeyCode::Backspace);
    }
    type_text(&mut app, "short");
    press(&mut app, KeyCode::Enter);
    let drafts = app
        .sessions
        .as_ref()
        .expect("store")
        .drafts(&root)
        .expect("drafts");
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].name, "short");
    assert_eq!(drafts[0].text, "one");
}

#[test]
fn parking_an_empty_composer_writes_nothing() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    app.slash("/park nothing");
    assert!(
        app.sessions
            .as_ref()
            .expect("store")
            .drafts(&root)
            .expect("drafts")
            .is_empty()
    );
}

#[test]
fn review_previews_then_writes_without_overwriting_or_leaking_a_secret() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    collected(
        &mut app,
        change_view(&[(
            "src/app.rs",
            vec![change_hunk(3, "token=ghp_abcdefghijklmnopqrst")],
        )]),
    );
    app.pending = Some(ApprovalRequest::command("cargo test", Mode::Manual));

    app.slash("/review");
    let preview = app
        .transcript
        .rows()
        .last()
        .map(|row| row.text.clone())
        .expect("a notice");
    assert!(preview.contains("## Selected change"), "{preview}");
    assert!(!preview.contains("ghp_abcdefghijklmnopqrst"), "{preview}");
    assert!(!root.join("niki-review").exists(), "preview wrote a file");

    app.slash("/review review.md");
    let written = root.join("review.md");
    let text = std::fs::read_to_string(&written).expect("written summary");
    assert!(text.contains("approval pending: `cargo test`"), "{text}");
    assert!(text.contains("src/app.rs"), "{text}");
    assert!(!text.contains("ghp_abcdefghijklmnopqrst"), "{text}");
    assert!(text.contains("## Checks"), "{text}");

    app.slash("/review review.md");
    assert!(
        root.join("review-2.md").exists(),
        "a second write must not replace the first"
    );
}

fn store(temp: &tempfile::TempDir) -> SessionStore {
    SessionStore::open(temp.path().join("sessions.db")).expect("session store")
}

fn outcome() -> RunOutcome {
    RunOutcome {
        text: String::new(),
        steps: 1,
        tool_calls: 0,
        stop: StopReason::EndTurn,
        usage: Usage::default(),
    }
}

fn press(app: &mut App, code: KeyCode) -> Option<Command> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn press_ctrl(app: &mut App, character: char) -> Option<Command> {
    app.handle_key(KeyEvent::new(
        KeyCode::Char(character),
        KeyModifiers::CONTROL,
    ))
}

fn stroke(app: &mut App, code: KeyCode) {
    let _ = press(app, code);
}

fn type_text(app: &mut App, text: &str) {
    for character in text.chars() {
        stroke(app, KeyCode::Char(character));
    }
}

#[test]
fn ps_lists_background_work_and_stop_explains_a_missing_id() {
    let mut app = app();
    app.set_processes(Arc::new(Processes::new()));

    type_text(&mut app, "/ps");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(
        last.text.contains("no background processes"),
        "{}",
        last.text
    );

    type_text(&mut app, "/stop");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("usage: /stop <id>"), "{}", last.text);

    type_text(&mut app, "/stop 7");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(
        last.text.contains("no background process 7"),
        "{}",
        last.text
    );

    type_text(&mut app, "/stop x");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("is not a process id"), "{}", last.text);
}

#[test]
fn ps_without_a_registry_says_there_is_nothing_to_list() {
    let mut app = app();
    type_text(&mut app, "/ps");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(
        last.text.contains("no background processes"),
        "{}",
        last.text
    );
}

#[test]
fn context_doctor_splits_the_next_request() {
    let mut app = app();
    app.show_audit(niki_agent::ContextAudit {
        system_tokens: 800,
        tool_schema_tokens: 1200,
        message_tokens: 200,
        tool_count: 12,
    });
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(
        last.text,
        "context: 800 system + 1,200 tool schemas + 200 messages = 2,200 tokens across 12 tools"
    );
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn context_doctor_asks_the_worker() {
    let mut app = app();
    type_text(&mut app, "/context-doctor");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::Audit));
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn cost_reports_the_tokens_the_provider_counted() {
    let mut app = app();
    app.set_context(
        ContextReport::default(),
        SessionUsage {
            input_tokens: 1200,
            output_tokens: 345,
            steps: 3,
        },
    );
    type_text(&mut app, "/cost");
    assert!(press(&mut app, KeyCode::Enter).is_none());
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(
        last.text,
        "tokens: 1,200 in / 345 out / 1,545 total over 3 steps"
    );
}

#[test]
fn cost_before_any_turn_says_nothing_has_been_counted() {
    let mut app = app();
    type_text(&mut app, "/cost");
    assert!(press(&mut app, KeyCode::Enter).is_none());
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.text, "no tokens have been reported yet");
}

#[test]
fn copy_and_editor_are_the_commands_behind_the_chords() {
    let mut app = app();
    type_text(&mut app, "/editor");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::EditPrompt));
    type_text(&mut app, "/copy");
    assert!(press(&mut app, KeyCode::Enter).is_none());
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.text, "no answer to copy yet");
}

#[test]
fn mcp_lists_each_server_with_its_transport_and_state() {
    let mut app = app();
    app.set_mcp(vec![
        McpServerInfo {
            name: "files".to_owned(),
            transport: "stdio mcp-files".to_owned(),
            tools: 3,
            error: None,
            connecting: false,
        },
        McpServerInfo {
            name: "remote".to_owned(),
            transport: "http https://example.test/mcp".to_owned(),
            tools: 0,
            error: Some("connect timed out".to_owned()),
            connecting: false,
        },
        McpServerInfo {
            name: "slow".to_owned(),
            transport: "stdio mcp-slow".to_owned(),
            tools: 0,
            error: None,
            connecting: true,
        },
    ]);
    type_text(&mut app, "/mcp");
    assert!(press(&mut app, KeyCode::Enter).is_none());
    let texts: Vec<&str> = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(texts[0], "files  stdio mcp-files  3 tools");
    assert_eq!(
        texts[1],
        "remote  http https://example.test/mcp  failed: connect timed out"
    );
    assert_eq!(texts[2], "slow  stdio mcp-slow  connecting");
}

#[test]
fn an_mcp_update_replaces_the_server_in_place() {
    let mut app = app();
    let mut info = McpServerInfo {
        name: "slow".to_owned(),
        transport: "stdio mcp-slow".to_owned(),
        tools: 0,
        error: None,
        connecting: true,
    };
    app.set_mcp(vec![info.clone()]);
    info.connecting = false;
    info.tools = 2;
    app.update_mcp_server(info);
    assert_eq!(app.mcp_servers().len(), 1);
    assert_eq!(app.mcp_servers()[0].tools, 2);
    assert!(!app.mcp_servers()[0].connecting);
}

#[test]
fn mcp_without_servers_says_so() {
    let mut app = app();
    type_text(&mut app, "/mcp");
    assert!(press(&mut app, KeyCode::Enter).is_none());
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.text, "no MCP servers are configured");
}

#[test]
fn typing_and_enter_sends_a_prompt() {
    let mut app = app();
    type_text(&mut app, "list the files");
    assert_eq!(app.composer.text(), "list the files");
    assert_eq!(app.status.turn, TurnState::Idle);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("list the files".to_owned()))
    );
    assert!(app.composer.is_empty());
    assert_eq!(app.transcript.rows().len(), 1);
    assert_eq!(app.transcript.rows()[0].kind, RowKind::User);
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn an_empty_enter_sends_nothing() {
    let mut app = app();
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    type_text(&mut app, "   ");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(app.transcript.is_empty());
}

#[test]
fn control_g_hands_the_draft_to_the_editor_without_starting_a_turn() {
    let mut app = app();
    let edit = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert_eq!(
        app.handle_key(edit),
        Some(Command::EditPrompt),
        "an empty composer can still be edited"
    );
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(app.transcript.is_empty(), "no turn is recorded");

    type_text(&mut app, "half a thought");
    assert_eq!(app.handle_key(edit), Some(Command::EditPrompt));
    assert_eq!(app.composer.text(), "half a thought");
    assert_eq!(app.status.turn, TurnState::Idle);
    assert!(app.transcript.is_empty(), "ctrl+g never starts a turn");
}

#[test]
fn a_finished_edit_replaces_the_draft_and_leaves_the_cursor_at_the_end() {
    let mut app = app();
    type_text(&mut app, "replace me");
    app.finish_edit(Ok("a longer\nreplacement".to_owned()));
    assert_eq!(app.composer.text(), "a longer\nreplacement");
    assert_eq!(app.composer.row_col(), (1, 11));
    assert!(app.transcript.is_empty());
}

#[test]
fn a_failed_edit_keeps_the_draft_and_says_why() {
    let mut app = app();
    type_text(&mut app, "half a thought");
    app.finish_edit(Err("editor exited with status 3".to_owned()));
    assert_eq!(app.composer.text(), "half a thought");
    let last = app.transcript.rows().last().expect("a warning");
    assert_eq!(last.kind, RowKind::Notice);
    assert_eq!(last.text, "editor exited with status 3");
}

#[test]
fn alt_enter_starts_a_second_line_instead_of_sending() {
    let mut app = app();
    type_text(&mut app, "first");
    let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT);
    assert_eq!(app.handle_key(key), None);
    type_text(&mut app, "second");
    assert_eq!(app.composer.line_count(), 2);
    assert_eq!(app.composer_height(), 3);
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(Command::Submit("first\nsecond".to_owned()))
    );
}

#[test]
fn escape_clears_the_draft_before_it_stops_a_turn() {
    let mut app = app();
    type_text(&mut app, "half a thought");
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.composer.is_empty());

    app.status.turn = TurnState::Working;
    assert_eq!(press(&mut app, KeyCode::Esc), Some(Command::Cancel));
    app.status.turn = TurnState::Idle;
    assert_eq!(press(&mut app, KeyCode::Esc), None);
}

#[test]
fn a_remapped_chord_runs_its_action() {
    let mut app = app();
    app.set_keymap(
        Keymap::with_overrides(&BTreeMap::from([("ctrl+q".to_owned(), "new".to_owned())]))
            .expect("override"),
    );
    app.transcript.push_user("before".to_owned());
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    let screen = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !screen.contains("before"),
        "the old view was cleared: {screen}"
    );
    assert!(screen.contains("started a fresh session"), "{screen}");
}

#[test]
fn a_modal_keeps_the_keys_a_remap_would_take() {
    let mut app = app();
    app.open_help();
    app.set_keymap(
        Keymap::with_overrides(&BTreeMap::from([("alt+u".to_owned(), "quit".to_owned())]))
            .expect("override"),
    );
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::ALT)),
        None
    );
    assert!(app.modal.is_some(), "the help modal still owns the screen");
}

#[test]
fn the_composer_still_gets_characters_and_tab() {
    let mut app = app();
    type_text(&mut app, "ab");
    assert_eq!(app.composer.text(), "ab");
    assert_eq!(press(&mut app, KeyCode::Tab), None);
}

fn seeded(prompts: &[&str]) -> App {
    let mut app = app();
    let mut history = History::default();
    for prompt in prompts {
        let _ = history.record(prompt);
    }
    app.attach_history(history);
    app
}

#[test]
fn tab_takes_the_rest_of_a_remembered_prompt() {
    let mut app = seeded(&["run the workspace tests twice"]);
    type_text(&mut app, "run the work");
    assert_eq!(
        app.inline_suggestion().as_deref(),
        Some("space tests twice")
    );
    stroke(&mut app, KeyCode::Tab);
    assert_eq!(app.composer.text(), "run the workspace tests twice");
}

#[test]
fn enter_sends_what_was_typed_not_the_suggestion() {
    let mut app = seeded(&["run the workspace tests twice"]);
    type_text(&mut app, "run the work");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("run the work".to_owned()))
    );
}

#[test]
fn the_command_list_keeps_tab_for_itself() {
    let mut app = seeded(&["/help the tests"]);
    type_text(&mut app, "/he");
    assert!(app.completion().is_some(), "the list is open");
    assert_eq!(app.inline_suggestion(), None);
}

#[test]
fn a_cursor_before_the_end_suggests_nothing() {
    let mut app = seeded(&["run the workspace tests twice"]);
    type_text(&mut app, "run the work");
    stroke(&mut app, KeyCode::Left);
    assert_eq!(app.inline_suggestion(), None);
}

#[test]
fn recalling_a_prompt_suggests_nothing() {
    let mut app = seeded(&["run the workspace tests twice"]);
    stroke(&mut app, KeyCode::Up);
    assert!(!app.composer.is_empty());
    assert_eq!(app.inline_suggestion(), None);
}

#[test]
fn control_keys_quit_and_cancel() {
    let mut app = app();
    type_text(&mut app, "keep this");
    let cancel = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.handle_key(cancel), Some(Command::Cancel));
    assert_eq!(
        app.composer.text(),
        "keep this",
        "a cancel must not throw away the draft"
    );
    let quit = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert_eq!(app.handle_key(quit), Some(Command::Quit));
}

#[test]
fn the_quit_command_leaves_and_an_unknown_one_explains_itself() {
    let mut app = app();
    type_text(&mut app, "/quit");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::Quit));

    type_text(&mut app, "/nope");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.contains("/nope"), "{}", last.text);
    assert!(app.composer.is_empty());
}

#[test]
fn the_tour_prints_the_workspace_keys() {
    let mut app = app();
    type_text(&mut app, "/tour");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let text: String = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "F5",
        "F4",
        "F8",
        "Alt+Enter",
        "Ctrl+X",
        "/receipt",
        "/recipe",
    ] {
        assert!(
            text.contains(expected),
            "tour is missing {expected}: {text}"
        );
    }
    assert!(app.composer.is_empty());
}

#[test]
fn whats_new_names_the_review_surface() {
    let mut app = app();
    type_text(&mut app, "/whats-new");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let text: String = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("/review"), "{text}");
    assert!(text.contains("/park"), "{text}");
    assert!(text.contains("/drafts"), "{text}");
    assert!(text.contains("/receipt"), "{text}");
    assert!(text.contains("/recipe"), "{text}");
    assert!(text.contains("/resume"), "{text}");
    assert!(text.contains("Unreleased"), "{text}");
    assert!(app.composer.is_empty());
}

#[test]
fn backtab_cycles_the_approval_mode() {
    let mut app = app();
    assert_eq!(
        press(&mut app, KeyCode::BackTab),
        Some(Command::Mode(Mode::Auto))
    );
    assert_eq!(app.status.mode, Mode::Auto);
    assert_eq!(
        press(&mut app, KeyCode::BackTab),
        Some(Command::Mode(Mode::Yolo))
    );
    assert_eq!(
        press(&mut app, KeyCode::BackTab),
        Some(Command::Mode(Mode::Manual))
    );
}

#[test]
fn the_mode_commands_set_the_status_line_and_reach_the_host() {
    let mut app = app();
    for (command, mode) in [
        ("/auto", Mode::Auto),
        ("/yolo", Mode::Yolo),
        ("/manual", Mode::Manual),
    ] {
        type_text(&mut app, command);
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Some(Command::Mode(mode)),
            "{command}"
        );
        assert_eq!(app.status.mode, mode, "{command}");
        assert!(
            app.status_line().contains(mode.label()),
            "{command}: {}",
            app.status_line()
        );
        assert!(app.composer.is_empty());
        assert_eq!(app.status.turn, TurnState::Idle, "a mode is not a turn");
    }
}

#[test]
fn page_up_scrolls_back_and_page_down_returns_to_the_newest_line() {
    let mut app = app();
    app.page = 11;
    stroke(&mut app, KeyCode::PageUp);
    assert_eq!(app.scroll.offset(), 10);
    stroke(&mut app, KeyCode::PageUp);
    assert_eq!(app.scroll.offset(), 20);
    stroke(&mut app, KeyCode::PageDown);
    assert_eq!(app.scroll.offset(), 10);
    stroke(&mut app, KeyCode::PageDown);
    assert_eq!(app.scroll.offset(), 0);
}

#[test]
fn the_wheel_moves_the_transcript_a_few_lines_at_a_time() {
    let mut app = app();
    app.wheel(true);
    assert_eq!(app.scroll.offset(), WHEEL_LINES);
    app.wheel(true);
    assert_eq!(app.scroll.offset(), WHEEL_LINES * 2);
    app.wheel(false);
    assert_eq!(app.scroll.offset(), WHEEL_LINES);
    app.wheel(false);
    app.wheel(false);
    assert_eq!(app.scroll.offset(), 0, "it stops at the newest line");
}

#[test]
fn answer_text_and_tool_activity_build_the_transcript() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.apply(AgentEvent::Text("Looking at ".to_owned()));
    app.apply(AgentEvent::Text("the tree.".to_owned()));
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: "{\"command\":\"ls\"}".to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "Cargo.toml\nsrc".to_owned(),
        is_error: false,
        execution: None,
    });
    app.apply(AgentEvent::Text("Two entries.".to_owned()));

    let rows = app.transcript.rows();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].kind, RowKind::Assistant);
    assert_eq!(rows[0].text, "Looking at the tree.");
    assert_eq!(rows[1].kind, RowKind::ToolCall);
    assert_eq!(rows[1].title.as_deref(), Some("shell"));
    assert_eq!(rows[2].kind, RowKind::ToolResult);
    assert_eq!(rows[2].text, "Cargo.toml\nsrc");
    assert_eq!(rows[3].kind, RowKind::Assistant);
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn usage_and_notices_reach_the_status_and_the_transcript() {
    let mut app = app();
    app.apply(AgentEvent::Usage(Usage {
        input_tokens: 12,
        output_tokens: 5,
    }));
    app.apply(AgentEvent::Usage(Usage {
        input_tokens: 3,
        output_tokens: 1,
    }));
    assert_eq!(app.status.tokens.input_tokens, 15);
    assert_eq!(app.status.tokens.output_tokens, 6);
    assert!(
        app.accounting_line()
            .is_some_and(|line| line.contains("21 tok")),
        "{:?}",
        app.accounting_line()
    );

    app.apply(AgentEvent::StepLimit { steps: 40 });
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.contains("40"), "{}", last.text);
}

#[test]
fn a_cancelled_turn_keeps_what_it_wrote() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.apply(AgentEvent::Text("half an answer".to_owned()));
    app.apply(AgentEvent::Cancelled);
    assert_eq!(app.status.turn, TurnState::Cancelled);
    assert_eq!(app.transcript.rows()[0].text, "half an answer");
    assert_eq!(
        app.transcript.rows().last().map(|row| row.text.as_str()),
        Some("cancelled")
    );

    let mut outcome = RunOutcome {
        text: String::new(),
        steps: 1,
        tool_calls: 0,
        stop: StopReason::Other("cancelled".to_owned()),
        usage: Usage::default(),
    };
    assert_eq!(app.finish(Ok(outcome.clone())), None);
    assert_eq!(app.status.turn, TurnState::Cancelled);

    outcome.stop = StopReason::EndTurn;
    assert_eq!(app.finish(Ok(outcome)), None);
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_failed_turn_says_so_in_the_transcript() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    assert_eq!(
        app.finish(Err("provider mock failed: 503".to_owned())),
        None
    );
    assert_eq!(app.status.turn, TurnState::Failed);
    let last = app.transcript.rows().last().expect("an error");
    assert_eq!(last.kind, RowKind::Error);
    assert!(last.text.contains("503"), "{}", last.text);
}

#[test]
fn an_approval_request_waits_for_the_person() {
    let mut app = app();
    app.request_approval(ApprovalRequest::command("rm -rf build", Mode::Manual));
    assert_eq!(app.status.turn, TurnState::Waiting);
    assert_eq!(
        app.pending.as_ref().map(|request| request.command.as_str()),
        Some("rm -rf build")
    );
    assert!(app.status_line().contains("waiting for you"));
}

#[test]
fn an_approval_request_opens_a_prompt_that_y_and_a_answer_once() {
    let mut app = app();
    app.request_approval(ApprovalRequest::command("cargo publish", Mode::Manual));
    assert!(matches!(app.modal, Some(Modal::Approval(_))));
    let command = press(&mut app, KeyCode::Char('y'));
    assert_eq!(command, Some(Command::Answer(Approval::Once)));
    assert!(app.modal.is_none());
    assert!(app.pending.is_none());
    assert_eq!(app.status.turn, TurnState::Working);

    app.request_approval(ApprovalRequest::command("cargo publish", Mode::Manual));
    assert_eq!(
        press(&mut app, KeyCode::Char('a')),
        Some(Command::Answer(Approval::Once)),
        "a is the other allow-once key"
    );
}

#[test]
fn s_allows_for_the_session() {
    let mut app = app();
    app.request_approval(ApprovalRequest::command("cargo publish", Mode::Manual));
    assert_eq!(
        press(&mut app, KeyCode::Char('s')),
        Some(Command::Answer(Approval::Always))
    );
    assert!(app.modal.is_none());
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn an_approval_prompt_can_be_refused_with_d_n_or_escape() {
    for code in [KeyCode::Char('d'), KeyCode::Char('n'), KeyCode::Esc] {
        let mut app = app();
        app.request_approval(ApprovalRequest::command("rm -rf build", Mode::Auto));
        assert_eq!(
            press(&mut app, code),
            Some(Command::Answer(Approval::Deny)),
            "{code:?}"
        );
        assert!(app.modal.is_none());
    }
}

#[test]
fn arrows_and_tab_move_the_highlight_and_enter_takes_it() {
    let mut app = app();
    app.request_approval(ApprovalRequest::command("cargo publish", Mode::Manual));
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(press(&mut app, KeyCode::Tab), None);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Answer(Approval::Deny))
    );

    let mut app = self::app();
    app.request_approval(ApprovalRequest::command("cargo publish", Mode::Manual));
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Answer(Approval::Always))
    );
}

fn question(allow_freeform: bool) -> AskRequest {
    AskRequest {
        question: "Which store?".to_owned(),
        options: vec![
            AskOption {
                label: "SQLite".to_owned(),
                description: None,
            },
            AskOption {
                label: "JSON".to_owned(),
                description: None,
            },
        ],
        allow_freeform,
        multi_select: false,
    }
}

#[test]
fn a_question_opens_a_prompt_and_down_enter_answers_the_second_option() {
    let mut app = app();
    app.request_question(question(false));
    assert!(matches!(app.modal, Some(Modal::Question(_))));
    assert_eq!(app.status.turn, TurnState::Waiting);
    assert!(app.status_line().contains("waiting for you"));

    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::AnswerQuestion(QuestionReply::Choice(
            "JSON".to_owned()
        )))
    );
    assert!(app.modal.is_none());
    assert!(app.question.is_none());
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn escape_cancels_a_question() {
    let mut app = app();
    app.request_question(question(false));
    assert_eq!(
        press(&mut app, KeyCode::Esc),
        Some(Command::AnswerQuestion(QuestionReply::Cancelled))
    );
    assert!(app.modal.is_none());
    assert!(app.question.is_none());
}

#[test]
fn the_trust_question_grants_and_recomposes_the_prompt() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut app = app();
    app.set_system_refresh(|| "fresh system prompt".to_owned());
    let granted = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&granted);
    app.set_trust_grant(move || {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    app.prompt_trust("/work");
    assert!(matches!(app.modal, Some(Modal::Trust(_))));

    assert_eq!(
        press(&mut app, KeyCode::Char('y')),
        Some(Command::RefreshSystem("fresh system prompt".to_owned())),
        "the project instructions must reach the next turn"
    );
    assert!(granted.load(Ordering::SeqCst), "the grant was recorded");
    assert!(app.modal.is_none());
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("trusted /work"), "{}", last.text);
    assert!(last.text.contains("next launch"), "{}", last.text);
}

#[test]
fn declining_the_trust_question_records_nothing_and_asks_again() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut app = app();
    let granted = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&granted);
    app.set_trust_grant(move || {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    app.prompt_trust("/work");
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(!granted.load(Ordering::SeqCst), "escape must not grant");
    assert!(app.modal.is_none());

    // The default highlight declines too, so a stray Enter cannot grant.
    app.prompt_trust("/work");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(!granted.load(Ordering::SeqCst));
}

#[test]
fn a_grant_that_cannot_be_written_says_so_and_keeps_the_notice_off() {
    let mut app = app();
    app.set_trust_grant(|| Err("permission denied".to_owned()));
    app.prompt_trust("/work");
    assert_eq!(press(&mut app, KeyCode::Char('y')), None);
    let last = app.transcript.rows().last().expect("an error row");
    assert!(
        last.text
            .contains("could not record trust: permission denied"),
        "{}",
        last.text
    );
}

#[test]
fn without_a_host_grant_the_question_does_nothing() {
    let mut app = app();
    app.prompt_trust("/work");
    assert_eq!(press(&mut app, KeyCode::Char('y')), None);
    assert!(app.modal.is_none());
    assert!(
        !app.transcript
            .rows()
            .iter()
            .any(|row| row.text.contains("trusted")),
        "nothing must claim a grant that was never written"
    );
}

#[test]
fn q_is_typed_into_the_free_text_row_instead_of_closing_it() {
    let mut app = app();
    app.request_question(question(true));
    assert_eq!(press(&mut app, KeyCode::Char('q')), None);
    assert!(
        matches!(app.modal, Some(Modal::Question(_))),
        "q must not close the prompt"
    );
    let Some(Modal::Question(modal)) = &app.modal else {
        unreachable!("the prompt is open")
    };
    assert_eq!(modal.freeform(), "q");
    assert!(modal.is_freeform_selected());
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::AnswerQuestion(QuestionReply::Freeform(
            "q".to_owned()
        )))
    );
}

#[test]
fn q_is_ignored_when_the_question_refuses_free_text() {
    let mut app = app();
    app.request_question(question(false));
    assert_eq!(press(&mut app, KeyCode::Char('q')), None);
    assert!(matches!(app.modal, Some(Modal::Question(_))));
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::AnswerQuestion(QuestionReply::Choice(
            "SQLite".to_owned()
        )))
    );
}

#[test]
fn space_marks_options_and_enter_answers_them_all() {
    let mut app = app();
    app.request_question(AskRequest {
        multi_select: true,
        ..question(false)
    });
    assert_eq!(press(&mut app, KeyCode::Char(' ')), None);
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(press(&mut app, KeyCode::Char(' ')), None);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::AnswerQuestion(QuestionReply::Choices(vec![
            "SQLite".to_owned(),
            "JSON".to_owned()
        ])))
    );
    assert!(app.modal.is_none());
}

#[test]
fn a_modal_keeps_the_composer_to_itself() {
    let mut app = app();
    app.open_help();
    type_text(&mut app, "hello");
    assert!(
        app.composer.is_empty(),
        "typing must not reach the composer"
    );
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.modal.is_none());

    app.open_help();
    type_text(&mut app, "?");
    assert!(app.modal.is_none(), "? closes the keymap");
}

#[test]
fn question_mark_opens_help_only_on_an_empty_draft() {
    let mut app = app();
    type_text(&mut app, "why?");
    assert!(app.modal.is_none(), "? belongs to the draft while typing");
    assert_eq!(app.composer.text(), "why?");
    app.composer.clear();
    stroke(&mut app, KeyCode::Char('?'));
    assert!(matches!(app.modal, Some(Modal::Help(_))));
}

#[test]
fn the_model_commands_open_the_picker_or_switch_directly() {
    let mut app = app();
    app.set_models(ModelPicker::from_config(&niki_config::Config::default()));
    type_text(&mut app, "/model");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(matches!(app.modal, Some(Modal::Models(_))));
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.modal.is_none());

    type_text(&mut app, "/model groq:llama");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SelectModel("groq:llama".to_owned()))
    );
    assert!(app.modal.is_none());
}

#[test]
fn the_effort_command_sets_clears_reports_and_rejects_unknown_values() {
    let mut app = app();
    type_text(&mut app, "/effort");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice").text.clone();
    assert!(last.contains("provider default"), "{last}");

    type_text(&mut app, "/effort high");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SelectEffort(Some(
            niki_config::ReasoningEffort::High
        )))
    );
    assert_eq!(
        app.status.effort,
        Some(niki_config::ReasoningEffort::High),
        "the screen records the level at once"
    );
    assert!(app.status.state_line(" · ", None).contains("effort high"));

    type_text(&mut app, "/effort");
    press(&mut app, KeyCode::Enter);
    let last = app.transcript.rows().last().expect("a notice").text.clone();
    assert!(last.contains("reasoning effort: high"), "{last}");

    type_text(&mut app, "/effort default");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SelectEffort(None))
    );
    assert_eq!(app.status.effort, None);

    type_text(&mut app, "/effort turbo");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice").text.clone();
    assert!(last.contains("unknown reasoning effort"), "{last}");
    assert!(last.contains("medium"), "{last}");
    assert_eq!(app.status.effort, None);
}

#[test]
fn the_theme_command_selects_a_palette_by_name_or_cycles() {
    let mut app = app();
    type_text(&mut app, "/theme mono");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.palette.name, "mono");
    assert!(app.composer.is_empty());

    type_text(&mut app, "/theme");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.palette.name, "niki", "cycling wraps from the last");

    type_text(&mut app, "/theme");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.palette.name, "high-contrast");
}

#[test]
fn an_unknown_theme_says_what_is_on_offer_and_changes_nothing() {
    let mut app = app();
    type_text(&mut app, "/theme purple");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.palette.name, "niki");
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.kind, RowKind::Notice);
    for name in ["niki", "high-contrast", "colorblind", "mono"] {
        assert!(
            last.text.contains(name),
            "{name} missing from {}",
            last.text
        );
    }
}

#[test]
fn the_help_command_opens_the_keymap() {
    let mut app = app();
    type_text(&mut app, "/help");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(matches!(app.modal, Some(Modal::Help(_))));
    assert!(app.composer.is_empty());
}

#[test]
fn the_skills_command_lists_name_description_and_path() {
    let project = tempfile::tempdir().expect("project");
    let user = tempfile::tempdir().expect("user");
    let directory = project.path().join(".niki/skills/deploy");
    std::fs::create_dir_all(&directory).expect("skill directory");
    std::fs::write(
        directory.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship a release safely.\n---\nbody\n",
    )
    .expect("skill");

    let mut app = app();
    app.set_skills(SkillCatalog::discover(project.path(), user.path()));
    type_text(&mut app, "/skills");
    assert_eq!(press(&mut app, KeyCode::Enter), None);

    let texts: Vec<&str> = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("deploy")
            && text.contains("Ship a release safely.")
            && text.contains("deploy/SKILL.md")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("commit:") && text.contains("built-in")),
        "the built-in skills are listed too: {texts:?}"
    );
    assert!(app.composer.is_empty());
    assert_eq!(app.status.turn, TurnState::Idle, "a command is not a turn");
}

#[test]
fn init_writes_the_scaffold_once_and_refreshes_the_system_prompt() {
    let project = tempfile::tempdir().expect("project");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: project.path().to_path_buf(),
    });
    app.set_system_refresh(|| "fresh system prompt".to_owned());

    type_text(&mut app, "/init");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::RefreshSystem("fresh system prompt".to_owned()))
    );
    let path = project.path().join("AGENTS.md");
    assert_eq!(
        std::fs::read_to_string(&path).expect("scaffold"),
        niki_config::instructions::SCAFFOLD
    );
    let first = app.transcript.rows().last().expect("a notice").text.clone();
    assert!(first.contains("wrote"), "{first}");

    std::fs::write(&path, "hand written").expect("edit");
    type_text(&mut app, "/init");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::RefreshSystem("fresh system prompt".to_owned()))
    );
    let second = app.transcript.rows().last().expect("a notice").text.clone();
    assert!(second.contains("already exists"), "{second}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("kept"),
        "hand written"
    );
}

#[test]
fn the_skills_command_reports_a_skill_it_could_not_load() {
    let project = tempfile::tempdir().expect("project");
    let user = tempfile::tempdir().expect("user");
    let directory = project.path().join(".niki/skills/broken");
    std::fs::create_dir_all(&directory).expect("skill directory");
    std::fs::write(directory.join("SKILL.md"), "# no front matter\n").expect("skill");

    let mut app = app();
    app.set_skills(SkillCatalog::discover(project.path(), user.path()));
    type_text(&mut app, "/skills");
    assert_eq!(press(&mut app, KeyCode::Enter), None);

    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.text.starts_with("skipped: ") && row.text.contains("broken")),
        "{:?}",
        app.transcript.rows()
    );
}

#[test]
fn skills_without_a_catalog_say_where_to_add_one() {
    let mut app = app();
    type_text(&mut app, "/skills");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.contains(".niki/skills"), "{}", last.text);
}

#[test]
fn cancelling_closes_a_prompt_without_leaving_the_turn_waiting() {
    let mut app = app();
    app.request_approval(ApprovalRequest::command("cargo publish", Mode::Manual));
    let cancel = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.handle_key(cancel), Some(Command::Cancel));
    assert!(app.modal.is_none());
    assert!(app.pending.is_none());
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn a_turn_that_just_started_draws_no_spinner_frame() {
    let mut app = app();
    app.status.turn = TurnState::Waiting;
    app.sync_turn_clock();
    let started = app.turn_clock.expect("the clock starts with the turn");

    assert_eq!(
        app.spinner_at(started),
        None,
        "nothing flashes on the first frame"
    );
    assert_eq!(
        app.spinner_at(started + SPINNER_DELAY - Duration::from_millis(1)),
        None,
        "the frame waits out the delay"
    );
    assert!(
        app.spinner_at(started + SPINNER_DELAY).is_some(),
        "and appears once the wait is real"
    );
    assert!(
        !app.status_line().is_empty(),
        "the busy row is drawn at once, frame or no frame"
    );
}

#[test]
fn running_a_command_counts_it_under_its_canonical_name() {
    let mut app = app();
    type_text(&mut app, "/keys");
    press(&mut app, KeyCode::Enter);
    assert_eq!(
        app.usage().count("/help"),
        1,
        "an alias counts for the command it reaches"
    );
    press(&mut app, KeyCode::Esc);

    type_text(&mut app, "/help");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.usage().count("/help"), 2);
    press(&mut app, KeyCode::Esc);

    type_text(&mut app, "/nope");
    press(&mut app, KeyCode::Enter);
    assert_eq!(
        app.usage().count("/nope"),
        0,
        "an unknown word is not counted"
    );
}

#[test]
fn the_spinner_animates_only_when_it_may() {
    let mut app = app();
    // A waiting turn keeps the state word and the spinner in the footer; a
    // working one hands both to the live row above the composer.
    app.status.turn = TurnState::Waiting;
    let first = app.spinner().expect("a frame while working");
    assert!(app.status_line().contains(first));
    app.tick();
    let second = app.spinner().expect("a frame while working");
    assert_ne!(first, second);

    app.set_motion(Motion::Reduced);
    assert_eq!(
        app.spinner(),
        Some('✻'),
        "reduced motion keeps a static star"
    );
    assert!(app.status_line().contains("waiting for you ✻"));
    assert!(!app.status_line().contains(motion::UNICODE_LOADING[1]));

    app.set_motion(Motion::Full);
    app.set_glyphs(GlyphMode::Ascii);
    let frame = app.spinner().expect("a frame while working");
    assert!(frame.is_ascii(), "{frame}");
    app.set_motion(Motion::Reduced);
    assert_eq!(app.spinner(), Some('*'), "the ASCII resting star");
}

#[test]
fn the_progress_effect_can_switch_the_spinner_off() {
    let mut app = app();
    app.status.turn = TurnState::Waiting;
    app.set_effects(Effects {
        progress: false,
        ..Effects::ALL
    });
    assert_eq!(app.spinner(), None);
    assert!(app.status_line().contains("waiting"), "the state remains");
}

#[test]
fn the_activity_marker_blinks_and_holds_still_without_motion() {
    let mut app = app();
    let first = app.activity_glyph();
    assert_eq!(first, '•');
    for _ in 0..motion::ACTIVITY_TICKS {
        app.tick();
    }
    assert_eq!(app.activity_glyph(), '◦', "the bullet dims after 600 ms");

    app.set_motion(Motion::Reduced);
    assert_eq!(app.activity_glyph(), '•', "reduced motion holds it lit");

    app.set_motion(Motion::Full);
    app.set_effects(Effects {
        shimmer: false,
        ..Effects::ALL
    });
    assert_eq!(
        app.activity_glyph(),
        '•',
        "the effect off is still a marker"
    );

    app.set_effects(Effects::ALL);
    app.set_glyphs(GlyphMode::Ascii);
    app.spinner = 0;
    assert_eq!(app.activity_glyph(), '*');
}

#[test]
fn the_busy_row_names_what_the_turn_is_doing() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.sync_turn_clock();
    let started = app.turn_clock.expect("the clock starts with the turn");

    let line = app.working_line_at(started).expect("busy row");
    assert!(line.starts_with("· Thinking ("), "{line}");
    assert!(line.contains("esc to interrupt"), "{line}");

    let harder = app
        .working_line_at(started + crate::status::THINKING_HARDER_AFTER)
        .expect("busy row");
    assert!(harder.starts_with("· Thinking harder ("), "{harder}");

    let longer = app
        .working_line_at(started + crate::status::TAKING_LONGER_AFTER)
        .expect("busy row");
    assert!(longer.starts_with("· Taking longer ("), "{longer}");
}

#[test]
fn events_update_the_busy_row_phrase() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.sync_turn_clock();
    let now = app.turn_clock.expect("the clock starts with the turn");

    app.apply(AgentEvent::ToolStart {
        name: "read_file".to_owned(),
        arguments: r#"{"file_path":"src/app.rs"}"#.to_owned(),
    });
    let line = app.working_line_at(now).expect("busy row");
    assert!(line.contains("Reading app.rs ("), "{line}");

    app.apply(AgentEvent::ToolEnd {
        name: "read_file".to_owned(),
        output: "ok".to_owned(),
        is_error: false,
        execution: None,
    });
    let line = app.working_line_at(now).expect("busy row");
    assert!(line.contains("Thinking ("), "{line}");

    app.apply(AgentEvent::Text("hi".to_owned()));
    let line = app.working_line_at(now).expect("busy row");
    assert!(line.contains("Writing response ("), "{line}");

    app.apply(AgentEvent::Notice(
        "provider busy; retrying in 2s".to_owned(),
    ));
    let line = app.working_line_at(now).expect("busy row");
    assert!(line.contains("Retrying request ("), "{line}");

    app.apply(AgentEvent::Notice(
        "the conversation is too long for the model; shrinking it and retrying".to_owned(),
    ));
    let line = app.working_line_at(now).expect("busy row");
    assert!(line.contains("Shrinking context ("), "{line}");

    app.apply(AgentEvent::Cancelled);
    assert_eq!(app.working_line_at(now), None);
    assert_eq!(app.activity, None);
}

#[test]
fn a_wait_for_an_answer_starts_a_fresh_thinking_stage() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.sync_turn_clock();
    let started = app.turn_clock.expect("the clock starts with the turn");

    app.status.turn = TurnState::Waiting;
    app.sync_turn_clock();
    assert_eq!(app.activity, None);
    assert!(
        app.working_line_at(started + crate::status::TAKING_LONGER_AFTER)
            .is_none(),
        "no live row while the approval card owns the screen"
    );

    app.status.turn = TurnState::Working;
    app.sync_turn_clock();
    let back = Instant::now();
    let line = app.working_line_at(back).expect("busy row");
    assert!(
        line.contains("Thinking ("),
        "the stage is measured from the return to work: {line}"
    );
}

#[test]
fn the_loading_glyph_pulses_and_holds_a_star_without_motion() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    assert_eq!(app.loading_glyph(), motion::UNICODE_LOADING[0]);
    app.tick();
    assert_eq!(app.loading_glyph(), motion::UNICODE_LOADING[1]);
    app.tick();
    assert_eq!(app.loading_glyph(), motion::UNICODE_LOADING[2]);

    app.set_motion(Motion::Reduced);
    assert_eq!(app.loading_glyph(), motion::RESTING_UNICODE);
    app.set_motion(Motion::Full);
    app.set_effects(Effects {
        progress: false,
        ..Effects::ALL
    });
    assert_eq!(
        app.loading_glyph(),
        motion::RESTING_UNICODE,
        "the effect off still leaves a marker"
    );

    app.set_effects(Effects::ALL);
    app.set_glyphs(GlyphMode::Ascii);
    app.spinner = 0;
    assert_eq!(app.loading_glyph(), motion::ASCII_LOADING[0]);
    app.tick();
    assert_eq!(app.loading_glyph(), motion::ASCII_LOADING[1]);
    app.set_motion(Motion::Reduced);
    assert_eq!(app.loading_glyph(), motion::RESTING_ASCII);
}

#[test]
fn the_status_line_uses_separators_the_terminal_can_draw() {
    let mut app = app();
    assert_eq!(app.status_line(), "mock:mock-model · manual · idle · /work");
    app.set_glyphs(GlyphMode::Ascii);
    assert_eq!(app.status_line(), "mock:mock-model | manual | idle | /work");
    app.set_glyphs(GlyphMode::Unicode);
    assert!(!app.status_line().is_ascii());
}

#[test]
fn the_hints_drop_whole_keys_to_fit_the_width() {
    let mut app = app();
    let wide = app.hints(120);
    for hint in [
        "/ commands",
        "f1 keys",
        "f5 workspace",
        "ctrl+t transcript",
        "ctrl+d quit",
    ] {
        assert!(wide.contains(hint), "{hint}: {wide}");
    }
    let narrow = app.hints(12);
    assert!(
        niki_render::display_width(&narrow) <= 12,
        "{narrow:?} is wider than the terminal"
    );
    assert!(narrow.contains('/'), "{narrow:?}");
    assert!(!narrow.contains("ctrl+d"), "{narrow:?}");
    assert_eq!(app.hints(0), "");

    app.set_glyphs(GlyphMode::Ascii);
    assert!(app.hints(120).is_ascii());
}

#[test]
fn the_workspace_command_opens_the_layout_and_lists_the_saved_sessions() {
    let temp = tempfile::tempdir().expect("tempdir");
    let store = store(&temp);
    store.create("/work/one").expect("session");
    store.create("/work/two").expect("session");
    let mut app = app();
    app.attach_sessions(store);

    type_text(&mut app, "/workspace");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(app.workspace_open());
    let rail = &app.workspace().rail;
    assert!(
        rail.iter().any(|entry| entry.cwd == "/work/one")
            && rail.iter().any(|entry| entry.cwd == "/work/two"),
        "{rail:?}"
    );

    type_text(&mut app, "/workspace");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(!app.workspace_open(), "the command toggles the layout");
}

#[test]
fn opening_the_workspace_keeps_the_draft_and_the_stream_keeps_the_focus() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    type_text(&mut app, "keep this");
    stroke(&mut app, KeyCode::F(5));
    assert!(app.workspace_open());
    assert_eq!(app.composer.text(), "keep this");
    assert_eq!(app.workspace().selected, Some(1));

    stroke(&mut app, KeyCode::F(7));
    assert_eq!(app.workspace().focus, Pane::Inspector);
    app.apply(AgentEvent::Text(" and one more line".to_owned()));
    assert_eq!(
        app.workspace().focus,
        Pane::Inspector,
        "new output does not pull focus away from the inspector"
    );
    assert_eq!(app.workspace().selected, Some(1), "the row stays selected");

    stroke(&mut app, KeyCode::F(5));
    assert!(!app.workspace_open());
    assert_eq!(app.composer.text(), "keep this", "closing keeps the draft");
}

#[test]
fn the_alt_chords_drive_the_review_loop_without_function_keys() {
    let alt = |app: &mut App, character: char| {
        app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::ALT))
    };
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    type_text(&mut app, "keep this");

    let _ = alt(&mut app, 'w');
    assert!(app.workspace_open(), "alt+w opens the workspace");
    assert_eq!(app.composer.text(), "keep this", "no letter was typed");
    let _ = alt(&mut app, 'i');
    assert_eq!(app.workspace().focus, Pane::Inspector, "alt+i inspects");
    let _ = alt(&mut app, 'w');
    assert!(!app.workspace_open(), "alt+w closes it again");
    assert_eq!(app.composer.text(), "keep this");
}

#[test]
fn keyboard_resize_previews_then_enter_keeps_and_esc_restores() {
    let mut app = app();
    app.set_viewport(160, 40);
    app.transcript.push_user("fix the test".to_owned());
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(7));
    let before = app.workspace().inspector_percent;

    stroke(&mut app, KeyCode::F(2));
    assert!(app.resizing(), "f2 captures the inspector boundary");
    stroke(&mut app, KeyCode::Left);
    assert_eq!(
        app.workspace().inspector_percent,
        before + 1,
        "left moves the boundary left, widening the inspector"
    );
    stroke(&mut app, KeyCode::Esc);
    assert!(!app.resizing());
    assert_eq!(
        app.workspace().inspector_percent,
        before,
        "esc puts the starting size back"
    );

    stroke(&mut app, KeyCode::F(2));
    stroke(&mut app, KeyCode::Right);
    stroke(&mut app, KeyCode::Enter);
    assert!(!app.resizing());
    assert_eq!(app.workspace().inspector_percent, before - 1);
}

#[test]
fn the_dock_and_rail_toggle_without_taking_the_draft() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    type_text(&mut app, "keep this");
    stroke(&mut app, KeyCode::F(5));

    app.toggle_activity_dock();
    assert!(app.workspace().dock_open);
    assert_eq!(app.workspace().focus, Pane::Dock);
    stroke(&mut app, KeyCode::Right);
    assert_eq!(app.workspace().dock_tab, DockTab::Processes);
    stroke(&mut app, KeyCode::Left);
    assert_eq!(app.workspace().dock_tab, DockTab::Checks);
    stroke(&mut app, KeyCode::Esc);
    assert!(!app.workspace().dock_open, "esc folds the focused dock");
    assert_eq!(app.workspace().focus, Pane::Conversation);

    app.toggle_rail();
    assert!(app.workspace().rail_collapsed);
    app.toggle_rail();
    assert!(!app.workspace().rail_collapsed);
    assert_eq!(app.workspace().focus, Pane::Rail);
    assert_eq!(app.composer.text(), "keep this");
}

#[test]
fn the_workspace_config_sets_the_starting_sizes_and_mode() {
    let mut app = app();
    let mut config = Config::default();
    config.workspace.left_width = Some(33);
    config.workspace.right_width_percent = Some(41);
    config.workspace.bottom_height = Some(9);
    config.workspace.max_conversation_width = Some(110);
    config.workspace.mode = Some("workspace".to_owned());
    app.set_config(config, PathBuf::from("config.toml"));
    assert_eq!(app.workspace().rail_width, 33);
    assert_eq!(app.workspace().inspector_percent, 41);
    assert_eq!(app.workspace().dock_height, 9);
    assert_eq!(app.workspace().max_conversation_width, Some(110));
    assert!(!app.workspace_open(), "set_config alone does not open it");
    app.open_workspace_from_config();
    assert!(app.workspace_open(), "mode = workspace opens at launch");
}

#[test]
fn restore_layout_false_keeps_the_config_sizes_over_the_saved_ones() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().canonicalize().expect("root");
    let mut earlier = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    earlier.attach_sessions(store(&temp));
    let id = earlier.session_id().expect("session").to_owned();
    earlier.workspace.open = true;
    earlier.workspace.rail_width = 39;
    earlier.workspace.dock_open = true;
    earlier.workspace.focus = Pane::Dock;
    earlier.remember_workspace();

    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root,
    });
    let mut config = Config::default();
    config.workspace.left_width = Some(21);
    config.workspace.restore_layout = Some(false);
    next.set_config(config, PathBuf::from("config.toml"));
    next.attach_sessions(store(&temp));
    type_text(&mut next, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut next, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(next.workspace().rail_width, 21, "the file's size wins");
    assert_eq!(next.workspace().focus, Pane::Conversation);
    assert!(!next.workspace().dock_open);
}

#[test]
fn the_inspection_chords_pin_and_attach_the_selected_row() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    stroke(&mut app, KeyCode::F(5));

    stroke(&mut app, KeyCode::F(8));
    assert!(app.workspace().inspector_open);
    assert_eq!(app.workspace().pinned, Some(1));
    assert_eq!(app.workspace().focus, Pane::Inspector);

    stroke(&mut app, KeyCode::F(9));
    assert!(
        app.composer.text().starts_with("[row 1 · answer]"),
        "{}",
        app.composer.text()
    );
    assert!(app.composer.text().contains("the test now passes"));
}

fn context_entries(app: &App) -> Vec<PaletteEntry> {
    let Some(Modal::Palette(palette)) = app.modal.as_ref() else {
        panic!("the context sheet is open");
    };
    palette
        .matches()
        .into_iter()
        .map(|(entry, _)| entry.clone())
        .collect()
}

#[test]
fn enter_on_the_inspector_offers_the_actions_for_the_selected_row() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(7));
    assert_eq!(app.workspace().focus, Pane::Inspector);
    assert!(
        app.hints(160).contains("enter actions"),
        "the footer names the sheet: {}",
        app.hints(160)
    );

    stroke(&mut app, KeyCode::Enter);
    let entries = context_entries(&app);
    let attach = entries
        .iter()
        .find(|entry| entry.key == "attach")
        .expect("the attach action");
    assert_eq!(attach.label, "put this row in the draft");
    assert_eq!(attach.chord.as_deref(), Some("f9"));
    assert!(attach.disabled.is_none());
    let pin = entries
        .iter()
        .find(|entry| entry.key == "pin")
        .expect("the pin action");
    assert_eq!(pin.label, "pin this row");
    assert_eq!(pin.chord.as_deref(), Some("f8"));
    assert!(
        entries.iter().all(|entry| entry.key != "workspace"),
        "the sheet holds the actions for the row, not the whole registry"
    );
    assert_eq!(app.composer.text(), "", "opening writes nothing");

    stroke(&mut app, KeyCode::Esc);
    assert!(app.modal.is_none(), "escape closes the sheet");
    assert_eq!(app.composer.text(), "", "closing leaves the draft alone");
    assert_eq!(
        app.workspace().selected,
        Some(1),
        "and the cursor stays put"
    );
}

#[test]
fn choosing_attach_in_the_context_sheet_writes_the_same_reference_as_f9() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(7));

    stroke(&mut app, KeyCode::Enter);
    stroke(&mut app, KeyCode::Enter);
    assert!(app.modal.is_none(), "choosing a row closes the sheet");
    assert!(
        app.composer.text().starts_with("[row 1 · answer]"),
        "{}",
        app.composer.text()
    );
    assert!(app.composer.text().contains("the test now passes"));
}

#[test]
fn the_checks_sheet_explains_an_empty_list_and_enter_does_nothing() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(11));
    assert_eq!(app.workspace().inspector, Inspector::Checks);

    stroke(&mut app, KeyCode::Enter);
    let entries = context_entries(&app);
    let attach = entries
        .iter()
        .find(|entry| entry.key == "attach")
        .expect("the attach action");
    assert_eq!(attach.label, "use this output in prompt");
    assert_eq!(
        attach.disabled.as_deref(),
        Some("no checks recorded yet"),
        "an empty list is a reason, not a silent no-op"
    );

    stroke(&mut app, KeyCode::Enter);
    assert!(
        app.modal.is_some(),
        "enter on a disabled row leaves the sheet open"
    );
    assert_eq!(app.composer.text(), "");
}

#[test]
fn the_change_sheet_speaks_about_hunks_and_offers_the_scope_switch() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    let _ = app.wait_for_diff(Duration::from_secs(5));
    stroke(&mut app, KeyCode::Enter);

    let entries = context_entries(&app);
    let attach = entries
        .iter()
        .find(|entry| entry.key == "attach")
        .expect("the attach action");
    assert_eq!(attach.label, "ask about these lines");
    let pin = entries
        .iter()
        .find(|entry| entry.key == "pin")
        .expect("the pin action");
    assert_eq!(pin.label, "pin this hunk");
    let scope = entries
        .iter()
        .find(|entry| entry.key == "scope")
        .expect("the scope action");
    assert!(scope.disabled.is_none(), "the change view is collected");
}

#[test]
fn the_receipt_lists_the_draft_and_removes_one_reference() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(7));
    stroke(&mut app, KeyCode::F(9));
    assert!(app.composer.text().starts_with("[row 1"));

    app.slash("/receipt");
    let Some(Modal::Receipt(receipt)) = app.modal.as_ref() else {
        panic!("the receipt is open");
    };
    assert!(
        receipt
            .facts()
            .iter()
            .any(|fact| fact.starts_with("next request")),
        "{:?}",
        receipt.facts()
    );
    assert_eq!(receipt.items().len(), 1);
    assert!(receipt.items()[0].label.starts_with("[row 1"));
    assert!(
        receipt
            .preview()
            .iter()
            .any(|line| line.contains("the test now passes")),
        "the preview is the bytes the request carries"
    );

    stroke(&mut app, KeyCode::Char('d'));
    assert!(
        matches!(app.modal, Some(Modal::Receipt(_))),
        "the sheet reopens on what is left"
    );
    assert!(app.composer.is_empty(), "the only item was the reference");
    let Some(Modal::Receipt(receipt)) = app.modal.as_ref() else {
        panic!("the receipt is still open");
    };
    assert!(receipt.items().is_empty());
    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.text.contains("removed [row 1"))
    );
}

#[test]
fn the_receipt_removes_an_image_chip_and_its_bytes() {
    let mut app = app();
    let image = Image::from_bytes("shot.png", png(2, 1)).expect("a png header");
    app.attach(image);
    assert!(app.composer.text().contains("[image #1: shot.png]"));

    app.slash("/receipt");
    let Some(Modal::Receipt(receipt)) = app.modal.as_ref() else {
        panic!("the receipt is open");
    };
    assert_eq!(receipt.items().len(), 1);
    assert_eq!(receipt.items()[0].label, "[image #1: shot.png]");
    assert!(receipt.items()[0].detail.contains("2×1 png"));

    stroke(&mut app, KeyCode::Char('d'));
    assert!(app.composer.is_empty());
    assert!(app.images.is_empty(), "the bytes go with the chip");
}

#[test]
fn an_edited_reference_is_not_listed_or_removed() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(7));
    stroke(&mut app, KeyCode::F(9));
    let edited = app
        .composer
        .text()
        .replace("the test now passes", "I changed this line");
    app.composer.restore_draft(&edited, edited.chars().count());

    app.slash("/receipt");
    let Some(Modal::Receipt(receipt)) = app.modal.as_ref() else {
        panic!("the receipt is open");
    };
    assert!(
        receipt.items().is_empty(),
        "an edited reference no longer matches its recorded text"
    );
    stroke(&mut app, KeyCode::Char('d'));
    assert_eq!(app.composer.text(), edited, "nothing is half-deleted");
}

#[test]
fn the_focus_chord_cycles_only_the_panes_the_band_shows() {
    let mut app = app();
    app.transcript.push_user("a prompt".to_owned());
    stroke(&mut app, KeyCode::F(5));
    assert_eq!(app.workspace().focus, Pane::Conversation);
    stroke(&mut app, KeyCode::F(6));
    assert_eq!(app.workspace().focus, Pane::Inspector);
    stroke(&mut app, KeyCode::F(6));
    assert_eq!(
        app.workspace().focus,
        Pane::Conversation,
        "the medium band has no rail to focus"
    );
}

#[test]
fn the_changes_chord_opens_the_inspector_and_collects_the_turn() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    assert!(app.workspace_open(), "f4 opens the workspace");
    assert_eq!(app.workspace().inspector, Inspector::Changes);
    assert_eq!(app.workspace().focus, Pane::Inspector);
    assert_eq!(app.workspace().scope, Scope::ThisTurn);
    assert!(app.wait_for_diff(Duration::from_secs(5)));
    let changes = app.changes().expect("a collected view");
    assert!(changes.entries.is_empty(), "a fresh turn wrote nothing");
}

#[test]
fn the_change_cursor_moves_with_the_arrows_and_the_scope_chord_switches() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    let _ = app.wait_for_diff(Duration::from_secs(5));
    collected(
        &mut app,
        change_view(&[
            ("a.rs", vec![change_hunk(1, "one")]),
            ("b.rs", vec![change_hunk(2, "two")]),
        ]),
    );
    stroke(&mut app, KeyCode::Down);
    assert_eq!(app.workspace().file, 1);
    stroke(&mut app, KeyCode::Down);
    assert_eq!(app.workspace().file, 1, "the cursor stops at the last hunk");
    stroke(&mut app, KeyCode::Up);
    assert_eq!(app.workspace().file, 0);

    stroke(&mut app, KeyCode::PageDown);
    assert!(app.workspace().scroll > 0, "a page moves the change view");
    stroke(&mut app, KeyCode::PageUp);
    assert_eq!(app.workspace().scroll, 0);

    stroke(&mut app, KeyCode::F(3));
    assert_eq!(app.workspace().scope, Scope::WorkingTree);
    let _ = app.wait_for_diff(Duration::from_secs(5));
    stroke(&mut app, KeyCode::F(3));
    assert_eq!(app.workspace().scope, Scope::AllFiles);
    let _ = app.wait_for_diff(Duration::from_secs(5));
    stroke(&mut app, KeyCode::F(3));
    assert_eq!(app.workspace().scope, Scope::ThisTurn);
    let _ = app.wait_for_diff(Duration::from_secs(5));
}

#[test]
fn the_refresh_chord_expands_the_selected_all_files_entry() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    let _ = app.wait_for_diff(Duration::from_secs(5));
    let mut set = change_view(&[("a.rs", Vec::new()), ("b.rs", Vec::new())]);
    set.scope = Scope::AllFiles;
    app.workspace.scope = Scope::AllFiles;
    collected(&mut app, set);
    assert_eq!(app.workspace().file, 0);

    stroke(&mut app, KeyCode::Down);
    assert_eq!(app.workspace().file, 1, "the list moves file to file");
    stroke(&mut app, KeyCode::F(7));
    assert_eq!(app.workspace().expanded.as_deref(), Some("b.rs"));
    let _ = app.wait_for_diff(Duration::from_secs(5));
}

#[test]
fn the_change_chords_pin_and_attach_the_selected_hunk() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    let _ = app.wait_for_diff(Duration::from_secs(5));
    collected(
        &mut app,
        change_view(&[("src/a.rs", vec![change_hunk(1, "changed")])]),
    );

    stroke(&mut app, KeyCode::F(8));
    let anchor = app.workspace().anchor.clone().expect("a pinned hunk");
    assert_eq!(anchor.range_label(), "src/a.rs:1");
    assert_eq!(
        app.workspace().anchor_state(app.changes().expect("a view")),
        AnchorState::Fresh(anchor)
    );

    stroke(&mut app, KeyCode::F(9));
    assert_eq!(
        app.composer.text(),
        "[src/a.rs:1  agent]\n+changed\n",
        "the exact text the model receives"
    );
}

#[test]
fn attaching_a_moved_hunk_names_both_ranges() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    let _ = app.wait_for_diff(Duration::from_secs(5));
    collected(
        &mut app,
        change_view(&[("src/a.rs", vec![change_hunk(1, "changed")])]),
    );
    stroke(&mut app, KeyCode::F(8));
    collected(
        &mut app,
        change_view(&[("src/a.rs", vec![change_hunk(40, "changed")])]),
    );
    stroke(&mut app, KeyCode::F(9));
    assert!(
        app.composer
            .text()
            .starts_with("[moved from src/a.rs:1 to src/a.rs:40]\n"),
        "{}",
        app.composer.text()
    );
}

#[test]
fn a_stale_pin_is_refused_rather_than_silently_moved() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(4));
    let _ = app.wait_for_diff(Duration::from_secs(5));
    collected(
        &mut app,
        change_view(&[("src/a.rs", vec![change_hunk(1, "changed")])]),
    );
    stroke(&mut app, KeyCode::F(8));
    collected(
        &mut app,
        change_view(&[("src/a.rs", vec![change_hunk(9, "different")])]),
    );
    stroke(&mut app, KeyCode::F(9));
    assert_eq!(app.composer.text(), "");
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("changed; f8 re-pins"), "{}", last.text);
}

#[test]
fn escape_gives_back_the_maximized_inspector_a_layer_at_a_time() {
    let mut app = app();
    app.transcript.push_user("a prompt".to_owned());
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(10));
    assert!(app.workspace().maximized);
    assert_eq!(app.workspace().focus, Pane::Inspector);

    stroke(&mut app, KeyCode::Esc);
    assert!(!app.workspace().maximized);
    assert_eq!(app.workspace().focus, Pane::Inspector);

    stroke(&mut app, KeyCode::Esc);
    assert!(!app.workspace().inspector_open);
    assert_eq!(app.workspace().focus, Pane::Conversation);
}

#[test]
fn the_palette_ranks_exact_names_and_explains_a_disabled_action() {
    let mut app = app();
    app.transcript.push_user("a prompt".to_owned());
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(matches!(app.modal, Some(Modal::Palette(_))));

    for character in "inspect".chars() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    let entry = match &app.modal {
        Some(Modal::Palette(palette)) => palette.selected_entry().cloned().expect("a row"),
        _ => panic!("the palette closed"),
    };
    assert_eq!(entry.key, "inspect");
    assert_eq!(entry.disabled.as_deref(), Some("workspace is closed"));

    let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(app.modal, Some(Modal::Palette(_))),
        "a disabled row keeps the palette open"
    );

    for _ in 0.."inspect".len() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    }
    for character in "workspace".chars() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.modal.is_none(), "Enter runs the chosen command");
    assert!(app.workspace_open(), "the command row opened the layout");
}

#[test]
fn the_footer_starts_with_keys_then_shows_the_accounting() {
    let mut app = app();
    assert!(!app.started());
    assert!(app.accounting_line().is_none());

    type_text(&mut app, "hi");
    press(&mut app, KeyCode::Enter);
    assert!(app.started(), "sending a prompt begins the session");

    app.apply(AgentEvent::Usage(Usage {
        input_tokens: 4,
        output_tokens: 2,
    }));
    assert_eq!(app.accounting_line().as_deref(), Some("6 tok"));
}

#[test]
fn a_notice_does_not_start_the_session() {
    let mut app = app();
    app.apply(AgentEvent::Notice("warning: not trusted".to_owned()));
    assert!(!app.started());
}

#[test]
fn the_title_names_the_project_and_the_state() {
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: PathBuf::from("/work/demo"),
    });
    assert_eq!(app.title(), "demo — idle");
    app.status.turn = TurnState::Working;
    assert_eq!(app.title(), "demo — working");

    app.status.turn = TurnState::Waiting;
    assert_eq!(app.title(), "● demo — needs you");
    for _ in 0..5 {
        app.tick();
    }
    assert_eq!(app.title(), "○ demo — needs you", "the marker blinks");

    app.set_motion(Motion::Reduced);
    assert_eq!(
        app.title(),
        "● demo — needs you",
        "reduced motion holds the marker lit"
    );
    app.set_glyphs(GlyphMode::Ascii);
    assert_eq!(app.title(), "* demo - needs you");
}

#[test]
fn the_title_strips_control_characters_from_the_path() {
    let app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: PathBuf::from("/work/bad\u{1b}]0;pwned\u{7}"),
    });
    assert!(!app.title().contains('\u{1b}'), "{:?}", app.title());
    assert!(!app.title().contains('\u{7}'), "{:?}", app.title());
}

#[test]
fn the_composer_grows_with_its_text_up_to_a_limit() {
    let mut app = app();
    assert_eq!(app.composer_height(), 2);
    for line in 0..10 {
        if line > 0 {
            let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        }
        type_text(&mut app, "x");
    }
    assert_eq!(app.composer_height(), MAX_COMPOSER_LINES + 1);
}

#[test]
fn marks_follow_the_glyph_mode() {
    let mut app = app();
    assert_eq!(app.marks().user, "›");
    app.set_glyphs(GlyphMode::Ascii);
    assert_eq!(app.marks().user, ">");
    assert_eq!(app.palette.name, "niki");
}

#[test]
fn clear_starts_a_new_session_without_dropping_the_store() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let first = app.session_id().expect("first session").to_owned();
    let id = app.sessions.as_ref().expect("store").list().expect("list")[0]
        .id
        .clone();
    app.sessions
        .as_ref()
        .expect("store")
        .append(&id, "user", "keep me")
        .expect("append");

    type_text(&mut app, "/clear");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::ClearApprovals)
    );

    let second = app.session_id().expect("second session").to_owned();
    assert_ne!(first, second, "a new session id");
    assert_eq!(app.transcript.rows().len(), 1, "the view is empty again");
    assert_eq!(app.transcript.rows()[0].kind, RowKind::Notice);
    assert!(
        app.transcript.rows()[0].text.contains("fresh session"),
        "{}",
        app.transcript.rows()[0].text
    );
    let store = app.sessions.as_ref().expect("store");
    assert_eq!(store.list().expect("list").len(), 2, "the store keeps both");
    let kept = store.load(&id).expect("load");
    assert_eq!(kept.len(), 1, "clearing the view deletes nothing");
    assert_eq!(kept[0].content, "keep me");
}

#[test]
fn fork_copies_the_current_session_and_opens_the_copy() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let first = app.session_id().expect("session").to_owned();
    let id = app.sessions.as_ref().expect("store").list().expect("list")[0]
        .id
        .clone();
    app.sessions
        .as_ref()
        .expect("store")
        .append(&id, "user", "the original")
        .expect("append");

    type_text(&mut app, "/fork");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));

    let second = app.session_id().expect("session").to_owned();
    assert_ne!(first, second, "the copy is a new session");
    let store = app.sessions.as_ref().expect("store");
    let copied = store
        .find(&second)
        .expect("find")
        .expect("the copy is stored");
    assert!(copied.messages >= 1, "the copy kept the original messages");
    // Opening the copy replays its rows, so the transcript names it.
    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.text.contains(&format!("resumed {second}"))),
        "{:?}",
        app.transcript
            .rows()
            .iter()
            .map(|row| &row.text)
            .collect::<Vec<_>>()
    );
    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.text.contains(&format!("forked {second} from {first}"))),
        "the notice names both sessions"
    );
}

#[test]
fn fork_takes_a_saved_session_by_id() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let mine = app.session_id().expect("session").to_owned();
    type_text(&mut app, &format!("/fork {mine}"));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    let opened = app.session_id().expect("session").to_owned();
    assert_ne!(opened, mine, "the copy is what opens, not the source");
}

#[test]
fn archive_hides_the_current_session_and_starts_fresh() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let first = app.session_id().expect("session").to_owned();

    type_text(&mut app, "/archive");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::ClearApprovals)
    );

    let second = app.session_id().expect("session").to_owned();
    assert_ne!(first, second, "a fresh session takes over");
    let store = app.sessions.as_ref().expect("store");
    assert!(
        !store
            .list_active()
            .expect("list")
            .iter()
            .any(|summary| summary.id.as_str() == first),
        "the archived session leaves the active list"
    );
    assert!(
        store.find(&first).expect("find").is_some(),
        "archiving deletes nothing"
    );
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains(&first), "{}", last.text);
    assert!(last.text.contains("started"), "{}", last.text);
}

#[test]
fn archive_of_another_session_keeps_this_one_open() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let current = app.session_id().expect("session").to_owned();
    let other = app
        .sessions
        .as_ref()
        .expect("store")
        .create("/work/other")
        .expect("create");

    type_text(&mut app, &format!("/archive {}", other.as_str()));
    assert_eq!(press(&mut app, KeyCode::Enter), None);

    assert_eq!(app.session_id(), Some(current.as_str()), "still open");
    let store = app.sessions.as_ref().expect("store");
    assert!(
        !store
            .list_active()
            .expect("list")
            .iter()
            .any(|summary| summary.id.as_str() == other.as_str()),
        "the named session is archived"
    );
}

#[test]
fn fork_and_archive_wait_for_a_running_turn() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    app.status.turn = TurnState::Working;
    type_text(&mut app, "/fork");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(
        last.text.contains("waits until the turn finishes"),
        "{}",
        last.text
    );
}

#[test]
fn compact_folds_older_rows_after_the_agent_reports_a_compaction() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let id = app.sessions.as_ref().expect("store").list().expect("list")[0]
        .id
        .clone();
    app.sessions
        .as_ref()
        .expect("store")
        .append(&id, "user", "stored")
        .expect("append");
    for index in 0..(COMPACT_KEEP_ROWS + 8) {
        app.transcript.push_user(format!("row {index}"));
    }

    app.compacted(
        Ok(Compaction {
            replaced: 8,
            summary_tokens: 42,
        }),
        false,
    );

    let rows = app.transcript.rows();
    assert_eq!(rows.len(), COMPACT_KEEP_ROWS + 1, "kept rows and a notice");
    assert_eq!(rows[0].text, "row 8", "the oldest rows left the view");
    let last = rows.last().expect("notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.contains("compacted 8 messages"), "{}", last.text);
    assert!(last.text.contains("42 token summary"), "{}", last.text);
    assert_eq!(
        app.sessions
            .as_ref()
            .expect("store")
            .load(&id)
            .expect("load")
            .len(),
        1,
        "compaction never writes or deletes stored messages"
    );
}

#[test]
fn a_compaction_that_replaced_nothing_leaves_the_view_untouched() {
    let mut app = app();
    for index in 0..(COMPACT_KEEP_ROWS + 8) {
        app.transcript.push_user(format!("row {index}"));
    }
    let before: Vec<String> = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect();

    app.compacted(Ok(Compaction::default()), false);

    let after: Vec<String> = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect();
    assert_eq!(after[..before.len()], before[..], "no row moved");
    let last = app.transcript.rows().last().expect("notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.contains("nothing to compact"), "{}", last.text);
}

#[test]
fn a_recap_is_one_notice_row_and_the_turn_ends() {
    let mut app = app();
    app.status.turn = TurnState::Working;

    app.recapped(Ok("You asked for the parser fix; it is done.".to_owned()));

    assert_eq!(app.status.turn, TurnState::Idle);
    assert_eq!(app.transcript.rows().len(), 1);
    let last = app.transcript.rows().last().expect("a notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(
        last.text.starts_with("recap: You asked for the parser fix"),
        "{}",
        last.text
    );
}

#[test]
fn an_empty_recap_says_why_and_a_failed_one_is_an_error() {
    let mut app = app();
    app.recapped(Ok(String::new()));
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("nothing to recap yet"), "{}", last.text);

    let mut failed = self::app();
    failed.recapped(Err("provider scripted failed: 503".to_owned()));
    let last = failed.transcript.rows().last().expect("an error");
    assert_eq!(last.kind, RowKind::Error);
    assert!(last.text.contains("503"), "{}", last.text);
    assert_eq!(failed.status.turn, TurnState::Idle);
}

#[test]
fn a_provider_error_keeps_the_view_and_shows_the_error() {
    let mut app = app();
    for index in 0..(COMPACT_KEEP_ROWS + 8) {
        app.transcript.push_user(format!("row {index}"));
    }
    let before = app.transcript.rows().len();

    app.compacted(Err("provider scripted failed: 503".to_owned()), false);

    assert_eq!(app.transcript.rows().len(), before + 1);
    let last = app.transcript.rows().last().expect("error");
    assert_eq!(last.kind, RowKind::Error);
    assert!(last.text.contains("503"), "{}", last.text);
}

#[test]
fn a_fallback_compaction_says_it_had_no_model() {
    let mut app = app();
    for index in 0..(COMPACT_KEEP_ROWS + 2) {
        app.transcript.push_user(format!("row {index}"));
    }
    app.compacted(
        Ok(Compaction {
            replaced: 4,
            summary_tokens: 9,
        }),
        true,
    );
    let last = app.transcript.rows().last().expect("notice");
    assert!(
        last.text.contains("compacted 4 messages without a model"),
        "{}",
        last.text
    );
    assert!(last.text.contains("9 token summary"), "{}", last.text);
}

#[test]
fn the_context_command_asks_for_a_report_and_prints_it() {
    let mut app = app();
    type_text(&mut app, "/context");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::Context));
    assert_eq!(app.status.turn, TurnState::Working);

    app.show_context(
        ContextReport {
            messages: 3,
            estimated_tokens: 1_234,
            last_input_tokens: 900,
            last_output_tokens: 120,
            steps: 2,
        },
        SessionUsage {
            input_tokens: 1_000,
            output_tokens: 234,
            steps: 2,
        },
    );

    assert_eq!(app.status.turn, TurnState::Idle);
    let last = app.transcript.rows().last().expect("notice");
    assert_eq!(last.kind, RowKind::Notice);
    for expected in [
        "3 messages",
        "1,234 estimated tokens",
        "2 steps",
        "1,234 session tokens",
    ] {
        assert!(last.text.contains(expected), "{expected}: {}", last.text);
    }
    let accounting = app.accounting_line().expect("accounting after /context");
    assert!(accounting.contains("ctx 1,234 tok"), "{accounting}");
    assert!(accounting.contains("1,234 tok"), "{accounting}");
}

#[test]
fn the_rail_names_a_pending_approval_and_folding_it_keeps_the_request() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root,
    });
    app.attach_sessions(store(&temp));
    app.toggle_workspace();
    app.status.turn = TurnState::Waiting;
    app.pending = Some(ApprovalRequest::command("cargo test", Mode::Manual));
    app.workspace.rail = app.rail_entries();

    let entry = app.workspace.rail.first().expect("the current session");
    assert_eq!(entry.state, RailState::Waiting("cargo test".to_owned()));

    app.workspace.focus = Pane::Rail;
    app.workspace.rail_selected = 0;
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)),
        None
    );
    assert_eq!(app.workspace.rail[0].state, RailState::Hidden);
    assert!(
        app.pending.is_some(),
        "dismissal must not answer the request"
    );
    assert!(
        app.transcript
            .rows()
            .last()
            .expect("notice")
            .text
            .contains("still pending"),
        "{}",
        app.transcript.rows().last().expect("notice").text
    );

    app.workspace.rail = app.rail_entries();
    assert_eq!(
        app.workspace.rail[0].state,
        RailState::Hidden,
        "a refresh must not bring the folded marker back"
    );
}

#[test]
fn a_rail_row_opens_only_a_session_with_the_same_root_and_keeps_the_pin() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    app.attach_sessions(store(&temp));
    let first = app.session_id().expect("session").to_owned();
    let store = app.sessions.as_ref().expect("store");
    let second = store.create(&root).expect("second session");
    let elsewhere = store.create("/elsewhere").expect("other root");

    let anchor = Anchor {
        path: "src/app.rs".to_owned(),
        fingerprint: "fingerprint".to_owned(),
        old_start: 1,
        new_start: 1,
        new_end: 4,
    };
    app.toggle_workspace();
    app.workspace.anchor = Some(anchor.clone());
    app.workspace.selected = Some(0);
    app.workspace.focus = Pane::Rail;

    let at = |app: &mut App, id: &str| {
        app.workspace.rail = app.rail_entries();
        app.workspace
            .rail
            .iter()
            .position(|entry| entry.id == id)
            .expect("the session is in the rail")
    };

    let index = at(&mut app, second.as_str());
    app.workspace.rail_selected = index;
    assert!(
        matches!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(Command::LoadHistory(_))
        ),
        "Enter on a same-root row resumes it"
    );
    assert_eq!(app.session_id(), Some(second.as_str()));
    assert!(
        app.workspace.anchor.is_none(),
        "a new session starts unpinned"
    );

    let index = at(&mut app, &first);
    app.workspace.rail_selected = index;
    assert!(matches!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(app.session_id(), Some(first.as_str()));
    assert_eq!(
        app.workspace.anchor,
        Some(anchor),
        "the pin returns with its session"
    );

    let index = at(&mut app, elsewhere.as_str());
    app.workspace.rail_selected = index;
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        None,
        "a different root cannot be resumed in this process"
    );
    assert_eq!(app.session_id(), Some(first.as_str()));
    assert!(
        app.transcript
            .rows()
            .last()
            .expect("notice")
            .text
            .contains("niki --root"),
        "{}",
        app.transcript.rows().last().expect("notice").text
    );
}

#[test]
fn resume_lists_sessions_and_rebuilds_the_selected_one() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut earlier = app();
    earlier.attach_sessions(store(&temp));
    let id = earlier.session_id().expect("session").to_owned();

    type_text(&mut earlier, "hello");
    assert_eq!(
        press(&mut earlier, KeyCode::Enter),
        Some(Command::Submit("hello".to_owned()))
    );
    earlier.apply(AgentEvent::Text("hi there".to_owned()));
    assert_eq!(earlier.finish(Ok(outcome())), None);

    type_text(&mut earlier, "/resume");
    assert_eq!(press(&mut earlier, KeyCode::Enter), None);
    assert!(
        earlier
            .transcript
            .rows()
            .iter()
            .any(|row| row.kind == RowKind::Notice && row.text.contains(&id)),
        "the listing names the session"
    );

    let mut next = app();
    next.attach_sessions(store(&temp));
    assert_ne!(
        next.session_id(),
        Some(id.as_str()),
        "a fresh launch starts its own session"
    );
    type_text(&mut next, "/resume 2");
    assert!(matches!(
        press(&mut next, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));

    assert_eq!(next.session_id(), Some(id.as_str()));
    let rows = next.transcript.rows();
    assert!(
        rows.iter()
            .any(|row| row.kind == RowKind::User && row.text == "hello"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.kind == RowKind::Assistant && row.text == "hi there"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.kind == RowKind::Notice && row.text.contains("resumed")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.text.contains("left after turn 1 · finished")),
        "{rows:?}"
    );
}

#[test]
fn a_restart_reopens_the_saved_selection_and_last_check() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().canonicalize().expect("root");
    let mut earlier = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.clone(),
    });
    earlier.attach_sessions(store(&temp));
    let id = earlier.session_id().expect("session").to_owned();
    earlier.workspace.open = true;
    earlier.workspace.inspector = Inspector::Checks;
    earlier.workspace.scope = Scope::AllFiles;
    earlier.workspace.focus = Pane::Dock;
    earlier.workspace.rail_collapsed = true;
    earlier.workspace.rail_width = 31;
    earlier.workspace.inspector_percent = 41;
    earlier.workspace.dock_height = 9;
    earlier.workspace.dock_open = true;
    earlier.workspace.dock_tab = DockTab::Processes;
    earlier.workspace.maximized = true;
    earlier.checks.push(CheckRecord::from_error(
        1,
        "1.1".to_owned(),
        "cargo test".to_owned(),
        root.clone(),
        "boom",
        0,
        None,
    ));
    earlier.remember_workspace();

    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root,
    });
    next.attach_sessions(store(&temp));
    assert!(next.workspace_memory.is_empty(), "a restart starts cold");
    type_text(&mut next, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut next, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert!(next.workspace.open, "the layout reopens with the session");
    assert_eq!(next.workspace.inspector, Inspector::Checks);
    assert_eq!(next.workspace.scope, Scope::AllFiles);
    assert_eq!(next.workspace.focus, Pane::Dock);
    assert!(next.workspace.rail_collapsed);
    assert_eq!(next.workspace.rail_width, 31);
    assert_eq!(next.workspace.inspector_percent, 41);
    assert_eq!(next.workspace.dock_height, 9);
    assert!(next.workspace.dock_open);
    assert_eq!(next.workspace.dock_tab, DockTab::Processes);
    assert!(next.workspace.maximized);
    let rows = next.transcript.rows();
    assert!(
        rows.iter()
            .any(|row| row.text.contains("last check: cargo test · error")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.text.contains("recorded before this restart")),
        "{rows:?}"
    );
}

#[test]
fn resume_reports_images_the_media_directory_lost() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sessions = store(&temp);
    let session = sessions.create(temp.path()).expect("create");
    let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10];
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    let image = Image::from_bytes("shot.png", bytes).expect("a png header");
    sessions
        .append_with_images(&session, "user", "look", &[image])
        .expect("append");
    sessions
        .append(&session, "assistant", "seen")
        .expect("append");
    std::fs::remove_dir_all(sessions.media_dir().expect("media")).expect("remove media");

    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: temp.path().to_path_buf(),
    });
    app.attach_sessions(sessions);
    type_text(&mut app, &format!("/resume {}", session.as_str()));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    let last = app.transcript.rows().last().expect("notice").text.clone();
    assert!(last.contains("attached image"), "{last}");
}

#[test]
fn resume_names_a_session_it_cannot_find() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let current = app.session_id().expect("session").to_owned();

    type_text(&mut app, "/resume 9");
    assert_eq!(press(&mut app, KeyCode::Enter), None);

    assert_eq!(app.session_id(), Some(current.as_str()));
    let last = app.transcript.rows().last().expect("notice");
    assert!(last.text.contains("no saved session 9"), "{}", last.text);
}

#[test]
fn threads_browses_filters_and_resumes_the_chosen_session() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut earlier = app();
    earlier.attach_sessions(store(&temp));

    let deploy = earlier.session_id().expect("session").to_owned();
    type_text(&mut earlier, "deploy the site");
    assert_eq!(
        press(&mut earlier, KeyCode::Enter),
        Some(Command::Submit("deploy the site".to_owned()))
    );
    earlier.apply(AgentEvent::Text("done".to_owned()));
    assert_eq!(earlier.finish(Ok(outcome())), None);

    type_text(&mut earlier, "/clear");
    assert_eq!(
        press(&mut earlier, KeyCode::Enter),
        Some(Command::ClearApprovals)
    );
    let parser = earlier.session_id().expect("second session").to_owned();
    type_text(&mut earlier, "fix the parser");
    assert_eq!(
        press(&mut earlier, KeyCode::Enter),
        Some(Command::Submit("fix the parser".to_owned()))
    );
    earlier.apply(AgentEvent::Text("patched".to_owned()));
    assert_eq!(earlier.finish(Ok(outcome())), None);

    let mut next = app();
    next.attach_sessions(store(&temp));
    let own = next.session_id().expect("own session").to_owned();

    type_text(&mut next, "/threads");
    assert_eq!(press(&mut next, KeyCode::Enter), None);
    let entries = match &next.modal {
        Some(Modal::Threads(picker)) => picker.entries().to_vec(),
        other => panic!("expected the session browser, got {other:?}"),
    };
    assert_eq!(entries.len(), 3, "the own session and the two earlier ones");
    let row = entries
        .iter()
        .find(|entry| entry.id == deploy)
        .expect("the deploy session");
    assert_eq!(row.preview, "deploy the site");
    assert_eq!(row.message_label(), "2 messages");
    assert_eq!(row.cwd, "/work");
    assert!(
        entries
            .iter()
            .any(|entry| entry.id == own && entry.preview == niki_tui_modals::NO_PROMPT),
        "a session with no prompt shows the placeholder: {entries:?}"
    );
    assert!(entries.iter().any(|entry| entry.id == parser));

    assert_eq!(press(&mut next, KeyCode::Esc), None);
    assert!(next.modal.is_none(), "escape closes without choosing");
    assert_eq!(next.session_id(), Some(own.as_str()));

    type_text(&mut next, "/threads");
    assert_eq!(press(&mut next, KeyCode::Enter), None);
    type_text(&mut next, "DePlOy");
    assert!(matches!(
        press(&mut next, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));

    assert!(next.modal.is_none());
    assert_eq!(next.session_id(), Some(deploy.as_str()));
    let rows = next.transcript.rows();
    assert!(
        rows.iter()
            .any(|row| row.kind == RowKind::User && row.text == "deploy the site"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.kind == RowKind::Assistant && row.text == "done"),
        "{rows:?}"
    );
}

#[test]
fn archived_sessions_are_hidden_from_the_pickers_but_resume_by_id_still_works() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let own = app.session_id().expect("session").to_owned();

    let archived = {
        let store = store(&temp);
        let archived = store.create("/work").expect("session");
        store.append(&archived, "user", "old news").expect("append");
        store.set_archived(&archived, true).expect("archive");
        archived
    };

    type_text(&mut app, "/threads");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let entries = match &app.modal {
        Some(Modal::Threads(picker)) => picker.entries().to_vec(),
        other => panic!("expected the session browser, got {other:?}"),
    };
    assert_eq!(
        entries.len(),
        1,
        "only the live session is offered: {entries:?}"
    );
    assert!(entries.iter().any(|entry| entry.id == own));
    assert!(!entries.iter().any(|entry| entry.id == archived.as_str()));
    assert_eq!(press(&mut app, KeyCode::Esc), None);

    type_text(&mut app, "/resume");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let notices: Vec<&str> = app
        .transcript
        .rows()
        .iter()
        .filter(|row| row.kind == RowKind::Notice)
        .map(|row| row.text.as_str())
        .collect();
    assert!(
        notices.iter().any(|text| text.contains(&own)),
        "{notices:?}"
    );
    assert!(
        !notices.iter().any(|text| text.contains(archived.as_str())),
        "{notices:?}"
    );

    type_text(&mut app, &format!("/resume {archived}"));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(app.session_id(), Some(archived.as_str()));
    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.kind == RowKind::User && row.text == "old news"),
        "{:?}",
        app.transcript.rows()
    );
}

#[test]
fn tools_lists_every_registered_name() {
    let mut app = app();
    app.set_tools(vec![
        "read_file".to_owned(),
        "shell".to_owned(),
        "mcp__fixture__echo".to_owned(),
    ]);
    type_text(&mut app, "/tools");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let listed: Vec<&str> = app
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(listed, ["read_file", "shell", "mcp__fixture__echo"]);
    assert!(
        app.transcript
            .rows()
            .iter()
            .all(|row| row.kind == RowKind::Notice)
    );
}

#[test]
fn version_names_the_product() {
    let mut app = app();
    type_text(&mut app, "/version");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().expect("notice");
    assert_eq!(last.kind, RowKind::Notice);
    assert!(last.text.starts_with("Niki Agent "), "{}", last.text);
    assert!(
        last.text.contains(env!("CARGO_PKG_VERSION")),
        "{}",
        last.text
    );
}

#[test]
fn a_finished_turn_is_appended_to_the_session_store() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let id = app.sessions.as_ref().expect("store").list().expect("list")[0]
        .id
        .clone();

    type_text(&mut app, "list the files");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("list the files".to_owned()))
    );
    app.apply(AgentEvent::Text("Looking.".to_owned()));
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: "{\"command\":\"ls\"}".to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "a.txt".to_owned(),
        is_error: false,
        execution: None,
    });
    assert_eq!(app.finish(Ok(outcome())), None);

    let messages = app
        .sessions
        .as_ref()
        .expect("store")
        .load(&id)
        .expect("load");
    let records: Vec<(&str, &str)> = messages
        .iter()
        .map(|message| (message.role.as_str(), message.content.as_str()))
        .collect();
    assert_eq!(
        records,
        [
            ("user", "list the files"),
            ("assistant", "Looking."),
            ("tool_call", "shell\n{\"command\":\"ls\"}"),
            ("tool_result", "shell\na.txt"),
        ]
    );
}

#[test]
fn a_finished_image_turn_stores_the_bytes_beside_the_row() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let id = app.sessions.as_ref().expect("store").list().expect("list")[0]
        .id
        .clone();
    let path = image_file(&temp, "shot.png");

    app.handle_paste(path.to_str().expect("utf8 path"));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SubmitImages { .. })
    ));
    app.apply(AgentEvent::Text("I see it.".to_owned()));
    assert_eq!(app.finish(Ok(outcome())), None);

    let messages = app
        .sessions
        .as_ref()
        .expect("store")
        .load(&id)
        .expect("load");
    assert_eq!(messages[0].images.len(), 1, "the prompt row keeps it");
    assert_eq!(messages[0].content, "[image #1: shot.png]");
    let dir = app
        .sessions
        .as_ref()
        .expect("store")
        .media_dir()
        .expect("media dir");
    assert!(
        SessionStore::image(&dir, &messages[0].images[0]).is_some(),
        "the bytes are readable back"
    );
}

#[test]
fn a_typing_run_undoes_with_one_key_and_redo_brings_it_back() {
    let mut app = app();
    type_text(&mut app, "fix the");
    let undo = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(app.handle_key(undo), None);
    assert_eq!(app.composer.text(), "", "the whole run comes back at once");

    assert_eq!(app.handle_key(undo), None);
    assert!(
        app.transcript
            .rows()
            .last()
            .is_some_and(|row| row.text.contains("nothing to undo")),
        "the second undo says so instead of guessing"
    );

    let redo = KeyEvent::new(
        KeyCode::Char('z'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    assert_eq!(app.handle_key(redo), None);
    assert_eq!(app.composer.text(), "fix the");

    assert_eq!(app.handle_key(undo), None);
    let alt = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT);
    assert_eq!(app.handle_key(alt), None, "alt+z is the fallback redo");
    assert_eq!(app.composer.text(), "fix the");
}

#[test]
fn an_unsent_draft_waits_in_the_session_it_was_typed_in() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let first = app.session_id().expect("session").to_owned();

    type_text(&mut app, "half a thought");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL)),
        Some(Command::ClearApprovals)
    );
    assert!(app.composer.is_empty(), "the new session starts clean");
    assert_ne!(app.session_id(), Some(first.as_str()));

    type_text(&mut app, &format!("/resume {first}"));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(app.session_id(), Some(first.as_str()));
    assert_eq!(app.composer.text(), "half a thought");
}

#[test]
fn a_blank_draft_is_not_kept_and_a_sent_one_is_forgotten() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let first = app.session_id().expect("session").to_owned();

    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL)),
        Some(Command::ClearApprovals)
    );
    type_text(&mut app, "  ");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL)),
        Some(Command::ClearApprovals)
    );

    type_text(&mut app, &format!("/resume {first}"));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert!(app.composer.is_empty(), "whitespace is not a draft");
}

/// A 2×1 PNG: signature and IHDR. [`Image`] reads the header only.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    bytes
}

fn image_file(dir: &tempfile::TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, png(2, 1)).expect("write a png");
    path
}

#[test]
fn a_paste_that_is_one_image_path_becomes_an_attachment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = image_file(&dir, "shot.png");
    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    assert_eq!(app.composer.text(), "[image #1: shot.png]");
    match press(&mut app, KeyCode::Enter) {
        Some(Command::SubmitImages { text, images }) => {
            assert_eq!(text, "[image #1: shot.png]");
            assert_eq!(images.len(), 1);
            assert_eq!((images[0].width, images[0].height), (2, 1));
        }
        other => panic!("expected an image turn, got {other:?}"),
    }
}

#[test]
fn a_paste_of_two_image_paths_attaches_both() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first = image_file(&dir, "a.png");
    let second = image_file(&dir, "b.png");
    let mut app = app();
    app.handle_paste(&format!("{}\n{}", first.display(), second.display()));
    assert_eq!(app.composer.text(), "[image #1: a.png][image #2: b.png]");
    match press(&mut app, KeyCode::Enter) {
        Some(Command::SubmitImages { images, .. }) => assert_eq!(images.len(), 2),
        other => panic!("expected two images, got {other:?}"),
    }
}

#[test]
fn a_paste_of_a_text_path_stays_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, b"hello").expect("write");
    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    assert_eq!(app.composer.text(), path.to_str().expect("utf8 path"));
    assert!(app.images.is_empty());
}

#[test]
fn a_paste_mixing_an_image_and_a_sentence_stays_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = image_file(&dir, "shot.png");
    let mut app = app();
    app.handle_paste(&format!("look at {}\nand this too", path.display()));
    assert!(app.images.is_empty());
    assert!(app.composer.text().starts_with("look at "));
}

#[test]
fn deleting_half_of_a_chip_drops_its_image() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = image_file(&dir, "shot.png");
    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    app.set_draft("[image #1: sh");
    match press(&mut app, KeyCode::Enter) {
        Some(Command::Submit(text)) => assert_eq!(text, "[image #1: sh"),
        other => panic!("expected text only, got {other:?}"),
    }
}

#[test]
fn the_image_line_names_each_attachment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = image_file(&dir, "shot.png");
    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    assert_eq!(
        app.attachment_line(),
        Some(format!("shot.png  2×1 png  {} B", png(2, 1).len()))
    );
}

#[test]
fn the_image_command_attaches_and_then_lists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = image_file(&dir, "hero.png");
    let mut app = app();
    type_text(&mut app, &format!("/image {}", path.display()));
    stroke(&mut app, KeyCode::Enter);
    assert_eq!(app.composer.text(), "[image #1: hero.png]");
    app.set_draft("");
    type_text(&mut app, "/image");
    stroke(&mut app, KeyCode::Enter);
    let notice = app
        .transcript
        .rows()
        .last()
        .expect("a notice row")
        .text
        .clone();
    assert!(notice.contains("hero.png  "), "{notice}");
}

#[test]
fn clearing_the_draft_forgets_its_images() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = image_file(&dir, "shot.png");
    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    assert!(app.attachment_line().is_some());
    stroke(&mut app, KeyCode::Esc);
    assert!(app.composer.is_empty());
    assert!(app.images.is_empty());
    assert_eq!(app.attachment_height(), 0);
}

#[test]
fn a_long_paste_collapses_to_a_chip_and_is_put_back_on_send() {
    let mut app = app();
    let pasted = "x".repeat(2_000);
    app.handle_paste(&pasted);
    assert_eq!(app.composer.text(), "[pasted #1, 1 line]");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(pasted.clone())),
        "the model receives the whole paste"
    );
}

#[test]
fn a_multi_line_paste_collapses_and_keeps_its_line_count() {
    let mut app = app();
    let pasted = (0..40)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.handle_paste(&pasted);
    assert_eq!(app.composer.text(), "[pasted #1, 40 lines]");
}

#[test]
fn two_pastes_are_two_chips_and_expand_in_place() {
    let mut app = app();
    let first = "a".repeat(500);
    let second = "b".repeat(500);
    app.handle_paste(&first);
    type_text(&mut app, " and ");
    app.handle_paste(&second);
    assert_eq!(
        app.composer.text(),
        "[pasted #1, 1 line] and [pasted #2, 1 line]".to_owned()
    );
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(format!("{first} and {second}")))
    );
}

#[test]
fn a_cleared_composer_forgets_its_pastes_and_numbers_from_one() {
    let mut app = app();
    app.handle_paste(&"x".repeat(500));
    assert_eq!(app.composer.text(), "[pasted #1, 1 line]");
    stroke(&mut app, KeyCode::Esc);
    assert!(app.composer.is_empty());
    app.handle_paste(&"y".repeat(500));
    assert_eq!(app.composer.text(), "[pasted #1, 1 line]");
}

#[test]
fn a_chip_the_person_edited_is_sent_as_written() {
    let mut app = app();
    app.handle_paste(&"x".repeat(500));
    app.composer.clear();
    type_text(&mut app, "keep this");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("keep this".to_owned())),
        "nothing matches, so nothing is expanded"
    );
}

#[test]
fn a_paste_keeps_its_text_literally_and_never_sends() {
    let mut app = app();
    let pasted = "fn main() {\n    println!(\"hi\");\n}\n:wq";
    app.handle_paste(pasted);
    assert!(app.transcript.is_empty(), "a paste is not a turn");
    assert_eq!(app.status.turn, TurnState::Idle);
    assert_eq!(app.composer.text(), pasted);
    assert_eq!(app.composer.line_count(), 4);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(pasted.to_owned()))
    );
}

#[test]
fn a_paste_during_a_turn_waits_in_the_composer_like_typed_text() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.handle_paste("next\nprompt");
    assert_eq!(app.composer.text(), "next\nprompt");
    assert!(app.transcript.is_empty());
    assert_eq!(app.status.turn, TurnState::Working);
}

#[test]
fn a_paste_is_dropped_while_a_modal_owns_the_keys() {
    let mut app = app();
    app.open_help();
    app.handle_paste("ignored");
    assert!(app.composer.is_empty());
}

#[test]
fn enter_queues_while_a_turn_runs_and_the_turn_end_starts_the_first_one() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "first queued");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(
        app.composer.is_empty(),
        "the queued prompt leaves the draft"
    );
    type_text(&mut app, "second queued");
    assert_eq!(press(&mut app, KeyCode::Enter), None);

    assert_eq!(app.queued().len(), 2);
    assert!(
        app.status_line().contains("queued 2"),
        "{}",
        app.status_line()
    );
    assert!(
        app.transcript
            .rows()
            .iter()
            .all(|row| row.kind != RowKind::User),
        "a queued prompt is not a sent message: {:?}",
        app.transcript.rows()
    );
    assert_eq!(app.status.turn, TurnState::Working, "nothing was started");

    assert_eq!(
        app.finish(Ok(outcome())),
        Some(Command::Submit("first queued".to_owned())),
        "the turn ended, so the first queued prompt starts"
    );
    assert_eq!(app.queued().len(), 1);
    assert_eq!(app.status.turn, TurnState::Working);
    assert_eq!(
        app.transcript.rows().last().map(|row| row.text.as_str()),
        Some("first queued")
    );
    assert!(
        app.status_line().contains("queued 1"),
        "{}",
        app.status_line()
    );
}

#[test]
fn a_cancelled_turn_discards_the_queue() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "waiting");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.queued().len(), 1);

    assert_eq!(press(&mut app, KeyCode::Esc), Some(Command::Cancel));
    assert!(app.queued().is_empty(), "a stopped turn discards its queue");
    assert!(
        !app.status_line().contains("queued"),
        "{}",
        app.status_line()
    );
}

#[test]
fn clear_and_quit_discard_the_queue() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "waiting");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    type_text(&mut app, "/quit");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::Quit));
    assert!(app.queued().is_empty());

    let mut app = self::app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "waiting");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.finish(Err("boom".to_owned())), None);
    assert_eq!(app.status.turn, TurnState::Failed);
    assert_eq!(app.queued().len(), 1, "a failed turn keeps the queue");

    type_text(&mut app, "/clear");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::ClearApprovals)
    );
    assert!(app.queued().is_empty());
}

#[test]
fn alt_enter_steers_a_running_turn_without_starting_a_second_one() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.apply(AgentEvent::Text("half an answer".to_owned()));

    type_text(&mut app, "also check the tests");
    let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT);
    assert_eq!(
        app.handle_key(key),
        Some(Command::Steer("also check the tests".to_owned()))
    );
    assert!(app.composer.is_empty());
    assert_eq!(app.status.turn, TurnState::Working, "no second turn starts");
    assert!(app.queued().is_empty(), "a steer is not queued");
    let rows = app.transcript.rows();
    assert_eq!(rows[1].kind, RowKind::User);
    assert_eq!(rows[1].text, "also check the tests");

    let control = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
    type_text(&mut app, "and the docs");
    assert_eq!(
        app.handle_key(control),
        Some(Command::Steer("and the docs".to_owned())),
        "ctrl+enter steers when the terminal reports it"
    );
}

#[test]
fn slash_steer_is_the_keyboard_fallback_while_a_turn_runs() {
    let mut running = app();
    running.status.turn = TurnState::Working;
    type_text(&mut running, "/steer keep urgent tickets");
    assert_eq!(
        press(&mut running, KeyCode::Enter),
        Some(Command::Steer("keep urgent tickets".to_owned()))
    );
    assert_eq!(
        running.status.turn,
        TurnState::Working,
        "no second turn starts"
    );
    assert!(running.queued().is_empty(), "a steer is not queued");
    assert_eq!(running.transcript.rows()[0].kind, RowKind::User);
    assert_eq!(running.transcript.rows()[0].text, "keep urgent tickets");

    let mut idle = app();
    type_text(&mut idle, "/steer hello");
    assert_eq!(press(&mut idle, KeyCode::Enter), None);
    assert!(
        idle.transcript
            .rows()
            .last()
            .is_some_and(|row| row.text.contains("no turn is running")),
        "{:?}",
        idle.transcript.rows()
    );

    let mut planner = app();
    planner.status.turn = TurnState::Working;
    type_text(&mut planner, "/steer @planner look at this");
    assert_eq!(press(&mut planner, KeyCode::Enter), None);
    assert!(
        planner
            .transcript
            .rows()
            .last()
            .is_some_and(|row| row.text.contains("planner lane is not running")),
        "{:?}",
        planner.transcript.rows()
    );
}

#[test]
fn a_second_escape_restores_the_last_prompt_and_drops_its_rows() {
    let mut app = app();
    type_text(&mut app, "fix the parser");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("fix the parser".to_owned()))
    );
    app.apply(AgentEvent::Text("patched".to_owned()));
    assert_eq!(app.finish(Ok(outcome())), None);
    assert_eq!(app.transcript.rows().len(), 3, "prompt, answer and summary");

    assert_eq!(press(&mut app, KeyCode::Esc), None, "the first one arms it");
    assert!(app.composer.is_empty());
    assert_eq!(app.transcript.rows().len(), 3, "one press changes nothing");

    assert_eq!(press(&mut app, KeyCode::Esc), Some(Command::Rewind));
    assert_eq!(app.composer.text(), "fix the parser");
    assert_eq!(app.composer.row_col(), (0, 14), "the cursor ends after it");
    assert!(
        app.transcript
            .rows()
            .iter()
            .all(|row| row.kind != RowKind::User),
        "{:?}",
        app.transcript.rows()
    );
    assert_eq!(app.transcript.rows().len(), 0, "the answer goes with it");
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_single_escape_does_not_backtrack() {
    let mut app = app();
    type_text(&mut app, "keep me");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("keep me".to_owned()))
    );
    assert_eq!(app.finish(Ok(outcome())), None);

    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.composer.is_empty(), "the draft stays empty");
    assert_eq!(
        app.transcript.rows().len(),
        2,
        "the prompt and the summary: {:?}",
        app.transcript.rows()
    );
}

#[test]
fn a_second_escape_after_the_window_only_arms_the_backtrack_again() {
    let mut app = app();
    type_text(&mut app, "too late");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("too late".to_owned()))
    );
    app.status.turn = TurnState::Idle;
    app.last_escape = Some(Instant::now() - BACKTRACK_WINDOW - Duration::from_millis(1));

    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert_eq!(app.transcript.rows().len(), 1);
    assert!(app.composer.is_empty());
}

#[test]
fn a_bang_line_runs_under_the_policy_without_the_model() {
    let mut app = app();
    app.status.mode = Mode::Yolo;
    type_text(&mut app, "!printf hello");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Shell("printf hello".to_owned()))
    );
    assert!(app.composer.is_empty());
    assert_eq!(
        app.status.turn,
        TurnState::Idle,
        "a shell line is not a turn"
    );
    let rows = app.transcript.rows();
    assert_eq!(rows.len(), 1, "the call row; the result is the host's");
    assert_eq!(rows[0].kind, RowKind::ToolCall);
    assert_eq!(rows[0].title.as_deref(), Some("shell"));
    assert_eq!(rows[0].text, r#"{"command":"printf hello"}"#);

    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "exit_code: 0\n--- stdout ---\nhello\n".to_owned(),
        is_error: false,
        execution: None,
    });
    assert_eq!(app.transcript.rows().len(), 2);
    assert_eq!(app.transcript.rows()[1].kind, RowKind::ToolResult);
}

#[test]
fn a_bang_line_in_auto_runs_only_when_the_allow_list_permits_it() {
    let mut app = app();
    app.status.mode = Mode::Auto;
    type_text(&mut app, "!printf hi");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(
        app.transcript.rows().last().map(|row| row.kind),
        Some(RowKind::Error),
        "auto asks for a command it cannot permit, and nobody can answer"
    );

    let mut permitted = self::app();
    permitted.status.mode = Mode::Auto;
    permitted.set_allow_list(AllowList::parse("printf *"));
    type_text(&mut permitted, "!printf hi");
    assert_eq!(
        press(&mut permitted, KeyCode::Enter),
        Some(Command::Shell("printf hi".to_owned()))
    );
}

#[test]
fn a_bang_line_in_manual_asks_when_someone_can_answer() {
    let mut app = app();
    app.set_approver(true);
    type_text(&mut app, "!cargo publish");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(matches!(app.modal, Some(Modal::Approval(_))));
    assert_eq!(app.status.turn, TurnState::Idle, "no turn is waiting");
    assert!(
        app.transcript.is_empty(),
        "the call is shown only once it may run: {:?}",
        app.transcript.rows()
    );

    assert_eq!(
        press(&mut app, KeyCode::Char('y')),
        Some(Command::Shell("cargo publish".to_owned()))
    );
    assert!(app.modal.is_none());
    let rows = app.transcript.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, RowKind::ToolCall);
}

#[test]
fn a_session_answer_covers_the_program_until_clear() {
    let mut app = app();
    app.set_approver(true);
    type_text(&mut app, "!cargo publish");
    assert_eq!(press(&mut app, KeyCode::Enter), None, "manual asks first");
    assert_eq!(
        press(&mut app, KeyCode::Char('s')),
        Some(Command::Shell("cargo publish".to_owned()))
    );

    type_text(&mut app, "!cargo test");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Shell("cargo test".to_owned())),
        "the same program does not ask again"
    );
    assert!(app.modal.is_none());
    assert!(
        !app.allow.permits("cargo test"),
        "the session rule never reaches the configured allow-list"
    );

    type_text(&mut app, "!git status");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(
        matches!(app.modal, Some(Modal::Approval(_))),
        "a different program still asks"
    );
    assert_eq!(press(&mut app, KeyCode::Char('d')), None);
    assert!(app.modal.is_none());
    assert!(
        app.transcript
            .rows()
            .last()
            .is_some_and(|row| row.kind == RowKind::Error && row.text.contains("not approved")),
        "the denial is recorded like any refused `!` line"
    );

    type_text(&mut app, "/clear");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::ClearApprovals)
    );
    type_text(&mut app, "!cargo publish");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(
        matches!(app.modal, Some(Modal::Approval(_))),
        "/clear forgets the session rule"
    );
}

#[test]
fn a_bang_line_in_manual_with_no_approver_is_refused() {
    let mut app = app();
    type_text(&mut app, "!touch refused.txt");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(app.modal.is_none(), "nobody could answer a prompt");
    let rows = app.transcript.rows();
    assert_eq!(rows.len(), 2, "the call and the refusal: {rows:?}");
    assert_eq!(rows[0].kind, RowKind::ToolCall);
    assert_eq!(rows[1].kind, RowKind::Error);
    assert!(rows[1].text.contains("nobody to ask"), "{}", rows[1].text);
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_bang_with_only_whitespace_does_nothing() {
    let mut app = app();
    type_text(&mut app, "!   ");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(app.transcript.is_empty());
    assert!(app.modal.is_none());
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn view_commands_wait_for_the_running_turn() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    for command in ["/clear", "/compact", "/context", "/resume", "/threads"] {
        type_text(&mut app, command);
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        let last = app.transcript.rows().last().expect("notice");
        assert!(
            last.text.contains("waits until the turn finishes"),
            "{command}: {}",
            last.text
        );
    }
    assert_eq!(app.session_id(), None, "nothing was cleared or resumed");
}

fn card_fields(app: &mut App) -> Vec<(String, String)> {
    app.open_status();
    let Some(Modal::Status(card)) = app.modal.take() else {
        panic!("the status card is open");
    };
    card.fields()
        .iter()
        .map(|field| (field.label.clone(), field.value.clone()))
        .collect()
}

fn value<'a>(fields: &'a [(String, String)], label: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(name, _)| name == label)
        .map(|(_, value)| value.as_str())
}

#[test]
fn the_status_command_opens_and_closes_the_card_without_a_transcript_row() {
    let mut app = app();
    let before = app.transcript.rows().len();
    type_text(&mut app, "/status");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(matches!(app.modal, Some(Modal::Status(_))));
    assert!(app.composer.is_empty());
    assert_eq!(app.transcript.rows().len(), before, "no row was added");
    assert_eq!(app.status.turn, TurnState::Idle);

    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.modal.is_none(), "escape closes the card");

    app.open_status();
    stroke(&mut app, KeyCode::Char('q'));
    assert!(app.modal.is_none(), "q closes the card");

    app.open_status();
    assert!(matches!(app.modal, Some(Modal::Status(_))));
    app.open_status();
    assert!(app.modal.is_none(), "opening it again closes it");
    assert_eq!(app.transcript.rows().len(), before);
}

#[test]
fn the_status_card_reports_the_state_the_app_holds() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("project");
    let user = tempfile::tempdir().expect("user");
    let directory = project.path().join(".niki/skills/deploy");
    std::fs::create_dir_all(&directory).expect("skill directory");
    std::fs::write(
        directory.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship a release safely.\n---\nbody\n",
    )
    .expect("skill");

    let mut app = app();
    app.attach_sessions(store(&temp));
    let session = format!("{} new", app.session_id().expect("session"));
    let skills = SkillCatalog::discover(project.path(), user.path());
    let skill_count = skills.list().len().to_string();
    app.set_skills(skills);
    app.set_tools(vec![
        "read_file".to_owned(),
        "mcp__fixture__echo".to_owned(),
        "mcp__fixture__clock".to_owned(),
    ]);
    app.set_session_file("/home/me/.niki/sessions.db");
    app.status.context_window = Some(8_000);
    app.set_context(
        ContextReport {
            messages: 2,
            estimated_tokens: 1_000,
            last_input_tokens: 900,
            last_output_tokens: 100,
            steps: 1,
        },
        SessionUsage {
            input_tokens: 900,
            output_tokens: 100,
            steps: 1,
        },
    );
    let client = format!("niki {}", env!("CARGO_PKG_VERSION"));

    let fields = card_fields(&mut app);
    assert_eq!(value(&fields, "model"), Some("mock:mock-model"));
    assert_eq!(value(&fields, "provider"), Some("mock"));
    assert_eq!(value(&fields, "mode"), Some("manual"));
    assert_eq!(value(&fields, "session"), Some(session.as_str()));
    assert_eq!(
        value(&fields, "session file"),
        Some("/home/me/.niki/sessions.db")
    );
    assert_eq!(value(&fields, "workspace"), Some("/work"));
    assert_eq!(value(&fields, "tokens"), Some("1,000 / 8,000 (13%)"));
    assert_eq!(value(&fields, "skills"), Some(skill_count.as_str()));
    assert_ne!(
        skill_count, "0",
        "the catalog the test discovered is not empty"
    );
    assert_eq!(value(&fields, "mcp tools"), Some("2"));
    assert_eq!(value(&fields, "client"), Some(client.as_str()));
}

#[test]
fn the_status_card_says_what_it_does_not_know_and_omits_absent_mcp_tools() {
    let mut app = app();
    app.set_tools(vec!["read_file".to_owned(), "shell".to_owned()]);
    let fields = card_fields(&mut app);
    assert!(
        !fields.iter().any(|(label, _)| label == "mcp tools"),
        "no MCP tools, so no line: {fields:?}"
    );
    assert_eq!(value(&fields, "tokens"), Some("not measured yet"));
    assert_eq!(value(&fields, "session"), Some("not saved"));
    assert_eq!(value(&fields, "session file"), Some("unknown"));
}

#[test]
fn a_finished_turn_closes_with_one_summary_row() {
    let mut app = app();
    type_text(&mut app, "fix the parser");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("fix the parser".to_owned()))
    );
    app.apply(AgentEvent::Text("patched".to_owned()));
    let mut outcome = outcome();
    outcome.usage = Usage {
        input_tokens: 12,
        output_tokens: 2_800,
    };
    assert_eq!(app.finish(Ok(outcome)), None);

    let last = app.transcript.rows().last().expect("a summary");
    assert_eq!(last.kind, RowKind::Summary);
    assert!(last.text.starts_with("done"), "{}", last.text);
    assert!(last.text.contains("2.8k out"), "{}", last.text);
    assert!(
        !last.text.contains("file changed"),
        "no file was written: {}",
        last.text
    );
}

#[test]
fn a_stopped_turn_closes_with_a_stopped_summary() {
    let mut app = app();
    type_text(&mut app, "write something long");
    let _ = press(&mut app, KeyCode::Enter);
    app.apply(AgentEvent::Text("half an answer".to_owned()));
    app.apply(AgentEvent::Cancelled);
    let mut cancelled = outcome();
    cancelled.stop = StopReason::Other("cancelled".to_owned());
    assert_eq!(app.finish(Ok(cancelled)), None);

    let rows = app.transcript.rows();
    assert_eq!(rows[rows.len() - 2].text, "cancelled", "the notice stays");
    assert_eq!(rows[rows.len() - 1].kind, RowKind::Summary);
    assert!(rows[rows.len() - 1].text.starts_with("stopped"));

    let closing = rows.len();
    assert_eq!(app.finish(Ok(outcome())), None);
    assert_eq!(
        app.transcript.rows().len(),
        closing,
        "a turn is summarised once: {:?}",
        app.transcript.rows()
    );
}

#[test]
fn a_failed_turn_closes_with_a_failed_summary_after_the_error() {
    let mut app = app();
    type_text(&mut app, "do the thing");
    let _ = press(&mut app, KeyCode::Enter);
    app.apply(AgentEvent::Text("part of an answer".to_owned()));
    assert_eq!(
        app.finish(Err("provider mock failed: 503".to_owned())),
        None
    );

    let rows = app.transcript.rows();
    let last = rows.last().expect("a summary");
    assert_eq!(last.kind, RowKind::SummaryFailed);
    assert!(last.text.starts_with("failed"), "{}", last.text);
    assert!(last.text.contains("503"), "{}", last.text);
    assert!(
        last.text.contains("send a new prompt to continue"),
        "{}",
        last.text
    );
    assert!(
        rows.iter()
            .any(|row| row.kind == RowKind::Error && row.text.contains("503")),
        "the full message stays in the transcript"
    );
}

#[test]
fn no_turn_ran_so_no_summary_is_written() {
    let mut app = app();
    assert_eq!(app.finish(Ok(outcome())), None);
    assert!(
        app.transcript.rows().is_empty(),
        "{:?}",
        app.transcript.rows()
    );
}

#[test]
fn each_file_written_in_a_turn_counts_once() {
    let mut app = app();
    type_text(&mut app, "write it twice");
    let _ = press(&mut app, KeyCode::Enter);
    for _ in 0..2 {
        app.apply(AgentEvent::ToolStart {
            name: "write_file".to_owned(),
            arguments: r#"{"file_path":"src/a.rs","content":"x"}"#.to_owned(),
        });
        app.apply(AgentEvent::ToolEnd {
            name: "write_file".to_owned(),
            output: "wrote src/a.rs".to_owned(),
            is_error: false,
            execution: None,
        });
    }
    app.apply(AgentEvent::ToolStart {
        name: "edit_file".to_owned(),
        arguments: r#"{"path":"src/b.rs","old_text":"a","new_text":"b"}"#.to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "edit_file".to_owned(),
        output: "edited src/b.rs".to_owned(),
        is_error: false,
        execution: None,
    });
    let mut outcome = outcome();
    outcome.tool_calls = 3;
    assert_eq!(app.finish(Ok(outcome)), None);

    let text = app
        .transcript
        .rows()
        .last()
        .expect("a summary")
        .text
        .clone();
    assert!(text.contains("2 files changed"), "{text}");
    assert!(text.contains("3 tool calls"), "{text}");
}

#[test]
fn a_failed_write_does_not_count_as_a_changed_file() {
    let mut app = app();
    type_text(&mut app, "try to write");
    let _ = press(&mut app, KeyCode::Enter);
    app.apply(AgentEvent::ToolStart {
        name: "write_file".to_owned(),
        arguments: r#"{"file_path":"/etc/passwd","content":"x"}"#.to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "write_file".to_owned(),
        output: "refused: outside the workspace".to_owned(),
        is_error: true,
        execution: None,
    });
    let mut outcome = outcome();
    outcome.tool_calls = 1;
    assert_eq!(app.finish(Ok(outcome)), None);

    let text = app
        .transcript
        .rows()
        .last()
        .expect("a summary")
        .text
        .clone();
    assert!(!text.contains("file changed"), "{text}");
    assert!(text.contains("1 tool call"), "{text}");
}

#[test]
fn a_summary_is_view_furniture_and_stays_out_of_the_session() {
    let mut app = app();
    app.transcript.push_user("hello");
    app.transcript.push_summary("done · 14s");
    app.transcript.push_failed_summary("failed · 12s");
    assert!(persisted(&app.transcript.rows()[1]).is_none());
    assert!(persisted(&app.transcript.rows()[2]).is_none());
}

#[test]
fn up_takes_a_queued_prompt_back_out_of_the_queue() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "first queued");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    type_text(&mut app, "second queued");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.queued().len(), 2);

    stroke(&mut app, KeyCode::Up);
    assert_eq!(
        app.composer.text(),
        "second queued",
        "the newest comes back"
    );
    assert_eq!(app.queued().len(), 1);
    assert_eq!(app.queued()[0], "first queued");

    stroke(&mut app, KeyCode::Up);
    assert_eq!(app.queued().len(), 1, "a draft is not taken back over");
}

#[test]
fn the_footer_offers_the_take_back_once_something_is_queued() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    assert!(!app.status_line().contains("queued"), "nothing queued yet");
    type_text(&mut app, "waiting");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(
        app.status_line().contains("queued 1"),
        "{}",
        app.status_line()
    );
    assert!(
        app.hints(80).contains("takes one back"),
        "{}",
        app.hints(80)
    );

    stroke(&mut app, KeyCode::Up);
    assert!(
        !app.hints(80).contains("takes one back"),
        "the queue is empty again: {}",
        app.hints(80)
    );
}

#[test]
fn the_take_back_hint_survives_a_narrow_footer() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "waiting");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert!(
        app.hints(16).contains("takes one back"),
        "{}",
        app.hints(16)
    );
}

#[test]
fn a_draft_with_invisible_characters_is_cleaned_before_it_is_sent() {
    let mut app = app();
    app.composer.insert_str("summarise");
    app.composer.insert_str("\u{E0049}\u{E0047}");
    assert_eq!(press(&mut app, KeyCode::Enter), None, "nothing is sent");
    assert_eq!(
        app.composer.text(),
        "summarise",
        "the draft is the clean one"
    );
    let notice = app.transcript.rows().last().expect("a notice");
    assert_eq!(notice.kind, RowKind::Notice);
    assert!(
        notice.text.contains("2 invisible characters"),
        "{}",
        notice.text
    );
    assert!(notice.text.contains("press enter again"), "{}", notice.text);

    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("summarise".to_owned())),
        "the second enter sends what the person saw"
    );
}

#[test]
fn a_steer_is_cleaned_too() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.composer.insert_str("also check\u{200B}the tests");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
        None,
        "the invisible character is reported first"
    );
    assert_eq!(app.composer.text(), "also checkthe tests");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
        Some(Command::Steer("also checkthe tests".to_owned()))
    );
}

#[test]
fn a_clean_draft_is_sent_on_the_first_enter() {
    let mut app = app();
    type_text(&mut app, "no tricks");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("no tricks".to_owned()))
    );
    assert!(
        app.transcript
            .rows()
            .iter()
            .all(|row| row.kind != RowKind::Notice),
        "no notice for a clean draft: {:?}",
        app.transcript.rows()
    );
}

#[test]
fn the_footer_json_names_the_session_and_leaves_unknown_facts_out() {
    let mut app = app();
    app.set_branch(Some("niki-agent".to_owned()));
    app.status.writes = WriteAccess::Deny;
    let json: serde_json::Value =
        serde_json::from_str(&app.status_script_json()).expect("valid JSON");
    assert_eq!(json["schema"], 1);
    assert_eq!(json["model"]["id"], "mock:mock-model");
    assert_eq!(json["model"]["provider"], "mock");
    assert_eq!(json["workspace"]["cwd"], "/work");
    assert_eq!(json["workspace"]["git_branch"], "niki-agent");
    assert_eq!(json["mode"]["approval"], "manual");
    assert_eq!(json["mode"]["writes"], "read-only");
    assert_eq!(json["turn"]["state"], "idle");
    assert_eq!(json["queue"]["length"], 0);
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        json.get("session").is_none(),
        "a session id the store never issued is omitted"
    );
    assert!(
        json.get("context").is_none(),
        "a context reading the agent never reported is omitted"
    );
    assert!(
        json.get("effort").is_none(),
        "the provider default effort is omitted"
    );
}

#[test]
fn the_footer_json_carries_a_set_effort_level() {
    let mut app = app();
    app.status
        .set_effort(Some(niki_config::ReasoningEffort::High));
    let json: serde_json::Value =
        serde_json::from_str(&app.status_script_json()).expect("valid JSON");
    assert_eq!(json["effort"], "high");
}

#[test]
fn the_footer_json_reports_a_known_context_share() {
    let mut app = app();
    app.status.context = Some(niki_agent::ContextReport {
        estimated_tokens: 41_000,
        ..niki_agent::ContextReport::default()
    });
    app.status.context_window = Some(100_000);
    let json: serde_json::Value =
        serde_json::from_str(&app.status_script_json()).expect("valid JSON");
    assert_eq!(json["context"]["window_size"], 100_000);
    assert_eq!(json["context"]["used_percentage"], 41);
}

#[test]
fn a_configured_footer_program_replaces_the_status_line_once_per_state() {
    let mut app = app();
    app.set_status_line(
        Some("sh"),
        &["-c".to_owned(), "printf 'on branch %s' \"$PWD\"".to_owned()],
    );
    app.sync_status_script();
    assert!(
        app.status_script_pending(),
        "the first state runs the program"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !app.poll_status_script() {
        assert!(
            std::time::Instant::now() < deadline,
            "the footer program never answered"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(app.status_script_lines().len(), 1);
    assert!(app.status_script_lines()[0].starts_with("on branch "));

    // The same state runs nothing: an idle session stays idle.
    app.sync_status_script();
    assert!(!app.status_script_pending());
}

#[test]
fn an_unconfigured_footer_program_leaves_the_builtin_lines() {
    let mut app = app();
    app.set_status_line(None, &[]);
    app.sync_status_script();
    assert!(app.status_script_lines().is_empty());
    assert!(!app.status_script_pending());
    assert!(!app.poll_status_script());
}

#[test]
fn a_saved_turn_drops_the_new_marker_from_the_session() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let id = app.session_id().expect("session").to_owned();
    type_text(&mut app, "hello");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit("hello".to_owned()))
    );
    assert_eq!(app.finish(Ok(outcome())), None);
    let fields = card_fields(&mut app);
    assert_eq!(value(&fields, "session"), Some(id.as_str()));
}

fn tool_start(name: &str, arguments: &str) -> AgentEvent {
    AgentEvent::ToolStart {
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    }
}

fn tool_end(name: &str, output: &str, is_error: bool) -> AgentEvent {
    AgentEvent::ToolEnd {
        name: name.to_owned(),
        output: output.to_owned(),
        is_error,
        execution: None,
    }
}

#[test]
fn repeated_tool_names_get_distinct_journaled_call_ids() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let session = app.session.as_ref().expect("session").clone();
    type_text(&mut app, "look");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(_))
    ));

    app.apply(tool_start("read_file", r#"{"file_path":"a"}"#));
    app.apply(tool_end("read_file", "alpha", false));
    app.apply(tool_start("read_file", r#"{"file_path":"b"}"#));
    app.apply(tool_end("read_file", "refused", true));
    assert_eq!(app.finish(Ok(outcome())), None);

    let store = app.sessions.as_ref().expect("store");
    let events = store.events(&session).expect("events");
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "turn_start",
            "tool_start",
            "tool_end",
            "tool_start",
            "tool_end",
            "turn_end"
        ]
    );
    let starts: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "tool_start")
        .collect();
    assert_eq!(starts[0].call_id.as_deref(), Some("1.1"));
    assert_eq!(starts[1].call_id.as_deref(), Some("1.2"));
    let ends: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "tool_end")
        .collect();
    assert_eq!(ends[0].call_id.as_deref(), Some("1.1"));
    assert_eq!(ends[1].call_id.as_deref(), Some("1.2"));
    assert!(ends[0].payload.contains("alpha"));
    assert!(ends[1].payload.contains("\"is_error\":true"));
}

#[test]
fn a_duplicate_tool_end_does_not_write_a_second_result() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let session = app.session.as_ref().expect("session").clone();
    type_text(&mut app, "look");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(_))
    ));
    app.apply(tool_start("shell", r#"{"command":"true"}"#));
    app.apply(tool_end("shell", "done", false));
    app.apply(tool_end("shell", "done", false));
    assert_eq!(app.finish(Ok(outcome())), None);

    let store = app.sessions.as_ref().expect("store");
    let events = store.events(&session).expect("events");
    let ends = events
        .iter()
        .filter(|event| event.kind == "tool_end")
        .count();
    assert_eq!(ends, 1, "the duplicate end has no start left to pair with");
}

#[test]
fn a_turn_end_reports_why_it_stopped() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let session = app.session.as_ref().expect("session").clone();
    type_text(&mut app, "hello");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(_))
    ));
    assert_eq!(app.finish(Err("provider died".to_owned())), None);

    let store = app.sessions.as_ref().expect("store");
    let events = store.events(&session).expect("events");
    let end = events.last().expect("an end");
    assert_eq!(end.kind, "turn_end");
    assert!(
        end.payload.contains("\"reason\":\"error\""),
        "{}",
        end.payload
    );
}

#[test]
fn a_failed_turn_and_review_redact_a_registered_provider_secret() {
    const MARKER: &str = "public-dummy-marker-93ab";
    niki_exec::set_credential_secret_values(&[MARKER.to_owned()]);
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    type_text(&mut app, "fail");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(_))
    ));
    assert_eq!(
        app.finish(Err(format!(
            "provider failed: HTTP 401: invalid key {MARKER}"
        ))),
        None
    );
    let rows = app.transcript.rows();
    let shown: String = rows
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!shown.contains(MARKER), "{shown}");
    assert!(shown.contains("[redacted]"), "{shown}");
    let review = crate::review::redact(&format!("failed with {MARKER}"), None);
    assert!(!review.contains(MARKER), "{review}");
    assert!(review.contains("[redacted]"), "{review}");
}

#[test]
fn a_key_connected_mid_session_is_redacted_from_later_messages() {
    const MARKER: &str = "public-dummy-marker-connect-7c41";
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    let mut app = config_app(&path);
    let request = ConnectRequest {
        name: "groq".to_owned(),
        base_url: Some("http://127.0.0.1:9".to_owned()),
        protocol: Protocol::OpenAi,
        key: Some(MARKER.to_owned()),
        keyless: false,
        model: "m".to_owned(),
    };
    let command = app.apply_connect(request);
    assert!(
        matches!(command, Some(Command::SelectModel(_))),
        "{command:?}"
    );
    let stored =
        std::fs::read_to_string(directory.path().join("credentials.toml")).expect("stored");
    assert!(stored.contains(MARKER), "{stored}");
    let cleaned = niki_exec::redact_secrets(&format!("provider failed with key {MARKER}"));
    assert!(!cleaned.contains(MARKER), "{cleaned}");
    assert!(cleaned.contains("[redacted]"), "{cleaned}");
}

#[test]
fn unknown_delivery_is_noticed_and_journaled_with_the_effect_count() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let session = app.session.as_ref().expect("session").clone();
    type_text(&mut app, "write it");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(_))
    ));
    app.apply(tool_start(
        "write_file",
        r#"{"path":"a.txt","content":"x"}"#,
    ));
    app.apply(tool_end("write_file", "wrote a.txt", false));
    app.apply(AgentEvent::UnknownDelivery {
        steps: 2,
        tool_calls: 1,
        reason: "connection reset by peer".to_owned(),
    });
    assert_eq!(app.finish(Err("provider connection lost".to_owned())), None);

    let rows = app.transcript.rows();
    assert!(
        rows.iter().any(|row| {
            row.text.contains("unknown delivery")
                && row.text.contains("1 tool call")
                && row.text.contains("nothing was replayed")
        }),
        "{rows:?}"
    );
    let store = app.sessions.as_ref().expect("store");
    let events = store.events(&session).expect("events");
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert!(kinds.contains(&"delivery_unknown"), "{kinds:?}");
    let end = events.last().expect("an end");
    assert_eq!(end.kind, "turn_end");
    assert!(
        end.payload.contains("\"delivery\":\"unknown\""),
        "{}",
        end.payload
    );
    assert!(end.payload.contains("\"tool_calls\":1"), "{}", end.payload);
    assert!(end.payload.contains("\"steps\":2"), "{}", end.payload);
}

#[test]
fn resuming_after_unknown_delivery_reports_effects_kept_and_not_replayed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut original = app();
    original.attach_sessions(store(&temp));
    let session = original.session.as_ref().expect("session").clone();
    type_text(&mut original, "write it");
    assert!(matches!(
        press(&mut original, KeyCode::Enter),
        Some(Command::Submit(_))
    ));
    original.apply(tool_start(
        "write_file",
        r#"{"path":"a.txt","content":"x"}"#,
    ));
    original.apply(tool_end("write_file", "wrote a.txt", false));
    original.apply(AgentEvent::UnknownDelivery {
        steps: 2,
        tool_calls: 1,
        reason: "connection reset by peer".to_owned(),
    });
    assert_eq!(
        original.finish(Err("provider connection lost".to_owned())),
        None
    );
    drop(original);

    let mut resumed = app();
    resumed.attach_sessions(
        SessionStore::open(temp.path().join("sessions.db")).expect("reopen store"),
    );
    type_text(&mut resumed, &format!("/resume {}", session.as_str()));
    assert!(matches!(
        press(&mut resumed, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    let rows = resumed.transcript.rows();
    assert!(
        rows.iter().any(|row| {
            row.text.contains("unknown delivery")
                && row.text.contains("previous turn ran 1 tool call")
                && row.text.contains("nothing was replayed")
        }),
        "{rows:?}"
    );
}

#[test]
fn a_finished_shell_line_does_not_fabricate_a_call() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.attach_sessions(store(&temp));
    let session = app.session.as_ref().expect("session").clone();
    type_text(&mut app, "run it");
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Submit(_))
    ));
    // A `!` line arrives as an end with no start.
    app.apply(tool_end("shell", "done", false));
    assert_eq!(app.finish(Ok(outcome())), None);

    let store = app.sessions.as_ref().expect("store");
    let events = store.events(&session).expect("events");
    assert!(
        events.iter().all(|event| event.kind != "tool_end"),
        "an unmatched end must not invent a call"
    );
}

fn shell_check(app: &mut App, exit: i32, output: &str) {
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: r#"{"command":"cargo test"}"#.to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: output.to_owned(),
        // A nonzero exit is a completed tool call; the badge must read the
        // process outcome, not this flag.
        is_error: false,
        execution: Some(CommandOutcome {
            command: "cargo test".to_owned(),
            cwd: PathBuf::from("/work"),
            exit_code: Some(exit),
            duration_ms: 25,
            stdout_bytes: u64::try_from(output.len()).unwrap_or(u64::MAX),
            stderr_bytes: 0,
            stdout_truncated: false,
            stderr_truncated: false,
        }),
    });
}

#[test]
fn a_shell_result_becomes_a_check_whose_badge_reads_the_exit() {
    let mut app = app();
    shell_check(&mut app, 0, "test result: ok. 10 passed");
    assert_eq!(app.checks().len(), 1);
    assert_eq!(app.checks()[0].badge(app.edit_serial()), "exited 0");
    let detail = app.checks()[0]
        .detail_lines(app.edit_serial(), None)
        .join("\n");
    assert!(detail.contains("not counted"), "{detail}");

    shell_check(&mut app, 1, "FAILED");
    assert_eq!(app.checks()[1].badge(app.edit_serial()), "failed 1");
    let detail = app.checks()[1]
        .detail_lines(app.edit_serial(), None)
        .join("\n");
    assert!(!detail.contains("exited 0"), "{detail}");
}

fn app_at(root: &Path) -> App {
    App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root.to_path_buf(),
    })
}

fn last_notice(app: &App) -> String {
    app.transcript
        .rows()
        .iter()
        .rev()
        .find(|row| row.kind == RowKind::Notice)
        .map(|row| row.text.clone())
        .unwrap_or_default()
}

#[test]
fn the_exit_record_keeps_the_conversation_and_drops_notices() {
    let mut app = app();
    assert_eq!(
        app.exit_record(80, 100),
        None,
        "nothing said, nothing printed"
    );
    app.transcript.push_notice("trust warning");
    assert_eq!(
        app.exit_record(80, 100),
        None,
        "a notice alone is not a conversation"
    );

    app.transcript.push_user("fix the login redirect");
    app.apply(AgentEvent::ToolStart {
        name: "read_file".to_owned(),
        arguments: r#"{"file_path":"auth.py"}"#.to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "read_file".to_owned(),
        output: "line one\nline two".to_owned(),
        is_error: false,
        execution: None,
    });
    app.apply(AgentEvent::Text(
        "Patched auth.py so the query string survives.".to_owned(),
    ));
    let record = app.exit_record(80, 100).expect("a record");
    let lines: Vec<&str> = record.lines().collect();
    assert!(lines[0].ends_with("fix the login redirect"), "{record}");
    assert!(
        lines.iter().any(|line| line.contains("read_file")),
        "{record}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("line one") && !line.contains("line two")),
        "a tool result is one line: {record}"
    );
    assert!(record.contains("Patched auth.py"), "{record}");
    assert!(!record.contains("trust warning"), "{record}");
    assert!(
        lines
            .iter()
            .all(|line| niki_render::display_width(line) <= 80)
    );

    let short = app.exit_record(80, 2).expect("a record");
    assert!(short.starts_with("… "), "{short}");
    assert_eq!(short.lines().count(), 3);
}

#[test]
fn takes_explains_itself_and_refuses_what_it_cannot_do() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = app_at(&root);

    app.slash("/takes");
    assert!(last_notice(&app).starts_with("usage: /takes [2|3] <prompt>"));
    app.slash("/takes diff 1");
    assert!(last_notice(&app).starts_with("there are no takes"));
    app.slash("/takes keep 1");
    assert!(last_notice(&app).starts_with("there are no takes"));
    app.slash("/takes drop");
    assert_eq!(last_notice(&app), "there are no takes to drop");
    app.slash("/takes 5 fix it");
    assert_eq!(last_notice(&app), "takes run 2 or 3 attempts, not 5");
    app.slash("/takes fix it");
    assert_eq!(last_notice(&app), "takes are not available in this build");

    app.set_take_runner(crate::takes::TakeRunner {
        program: PathBuf::from("niki"),
        config: None,
        allow: None,
        sandbox: None,
        env: Vec::new(),
    });
    app.slash("/takes fix it");
    assert!(
        last_notice(&app).contains("need a git repository"),
        "{}",
        last_notice(&app)
    );
    assert!(!app.takes_running());
}

#[test]
fn undo_puts_back_the_newest_editing_turn_and_tells_the_model() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = app_at(&root);
    let edited = root.join("a.rs");
    let created = root.join("new.rs");

    // An older turn's write is replaced by the newer turn's.
    let _ = app.begin_turn("first".to_owned(), Vec::new());
    app.apply(AgentEvent::Mutation(niki_tools::FileMutation::new(
        &root.join("old.rs"),
        Some(b"o"),
        Some(b"p"),
    )));
    app.status.turn = TurnState::Idle;
    let _ = app.begin_turn("change things".to_owned(), Vec::new());
    std::fs::write(&edited, "middle").expect("write");
    app.apply(AgentEvent::Mutation(niki_tools::FileMutation::new(
        &edited,
        Some(b"before"),
        Some(b"middle"),
    )));
    std::fs::write(&edited, "after").expect("write");
    app.apply(AgentEvent::Mutation(niki_tools::FileMutation::new(
        &edited,
        Some(b"middle"),
        Some(b"after"),
    )));
    std::fs::write(&created, "made").expect("write");
    app.apply(AgentEvent::Mutation(niki_tools::FileMutation::new(
        &created,
        None,
        Some(b"made"),
    )));
    app.status.turn = TurnState::Idle;

    assert_eq!(app.slash("/undo"), None);
    assert_eq!(std::fs::read_to_string(&edited).expect("read"), "before");
    assert!(!created.exists(), "a file the turn created is removed");
    let notice = last_notice(&app);
    assert!(notice.contains("a.rs restored"), "{notice}");
    assert!(notice.contains("new.rs removed"), "{notice}");
    assert!(!notice.contains("old.rs"), "only the newest turn: {notice}");

    match app.begin_turn("next".to_owned(), Vec::new()) {
        Command::Submit(text) => {
            assert!(text.starts_with("[The person undid"), "{text}");
            assert!(text.contains("a.rs restored"), "{text}");
            assert!(text.ends_with("\n\nnext"), "{text}");
        }
        other => panic!("expected a prompt, got {other:?}"),
    }
    let shown = app
        .transcript
        .rows()
        .iter()
        .rev()
        .find(|row| row.kind == RowKind::User)
        .map(|row| row.text.clone());
    assert_eq!(
        shown.as_deref(),
        Some("next"),
        "the row keeps what was typed"
    );

    app.status.turn = TurnState::Idle;
    app.slash("/undo");
    assert!(last_notice(&app).starts_with("nothing to undo"));
}

#[test]
fn undo_leaves_a_file_that_changed_since_alone() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut app = app_at(&root);
    let path = root.join("a.rs");
    let _ = app.begin_turn("edit".to_owned(), Vec::new());
    app.apply(AgentEvent::Mutation(niki_tools::FileMutation::new(
        &path,
        Some(b"before"),
        Some(b"after"),
    )));
    app.status.turn = TurnState::Idle;
    std::fs::write(&path, "the person's own edit").expect("write");

    app.slash("/undo");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "the person's own edit"
    );
    let notice = last_notice(&app);
    assert!(
        notice.contains("left alone: a.rs (changed after"),
        "{notice}"
    );
    match app.begin_turn("next".to_owned(), Vec::new()) {
        Command::Submit(text) => assert_eq!(text, "next", "nothing was undone"),
        other => panic!("expected a prompt, got {other:?}"),
    }
}

#[test]
fn a_later_edit_marks_the_check_stale_without_deleting_it() {
    let mut app = app();
    shell_check(&mut app, 0, "ok");
    app.apply(AgentEvent::Mutation(niki_tools::FileMutation::new(
        Path::new("/work/a.rs"),
        Some(b"before"),
        Some(b"after"),
    )));
    assert_eq!(app.edit_serial(), 1);
    assert_eq!(app.checks().len(), 1);
    assert_eq!(app.checks()[0].badge(1), "exited 0 stale");
    assert!(
        app.checks()[0]
            .detail_lines(1, None)
            .join("\n")
            .contains("stale: a file changed")
    );
}

#[test]
fn a_shell_error_keeps_the_command_it_never_ran() {
    let mut app = app();
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: r#"{"command":"make test","cwd":"work"}"#.to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "refused: manual approval".to_owned(),
        is_error: true,
        execution: None,
    });
    assert_eq!(app.checks().len(), 1);
    let check = &app.checks()[0];
    assert_eq!(check.badge(0), "error");
    let detail = check.detail_lines(0, None).join("\n");
    assert!(detail.contains("make test"), "{detail}");
    assert!(detail.contains("no process exit was reported"), "{detail}");
}

#[test]
fn f11_opens_checks_and_f9_attaches_the_selected_one() {
    let mut app = app();
    shell_check(&mut app, 0, "ok");
    shell_check(&mut app, 1, "FAILED");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::F(11), KeyModifiers::NONE)),
        None
    );
    assert!(app.workspace_open());
    assert_eq!(app.workspace().inspector, Inspector::Checks);
    assert_eq!(app.workspace().focus, Pane::Inspector);
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        None
    );
    assert_eq!(app.workspace().check_selected, 1);
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::F(9), KeyModifiers::NONE)),
        None
    );
    assert!(
        app.composer
            .text()
            .starts_with("[check failed 1: cargo test in /work]"),
        "{}",
        app.composer.text()
    );
}

#[test]
fn a_new_session_drops_the_checks_and_their_serial() {
    let mut app = app();
    shell_check(&mut app, 0, "ok");
    app.new_session();
    assert!(app.checks().is_empty());
    assert_eq!(app.edit_serial(), 0);
    assert_eq!(app.next_check_id, 0);
}

fn git_repo() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    let run = |arguments: &[&str]| {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(temp.path())
            .args(["-c", "user.email=test@example.com"])
            .args(["-c", "user.name=Test"])
            .args(arguments)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {arguments:?} failed");
    };
    run(&["init", "-q"]);
    // `tree_stamp` digests `git rev-parse HEAD`, so the fixture needs a
    // commit before a digest exists.
    std::fs::write(temp.path().join("seed.txt"), "seed").expect("seed");
    run(&["add", "seed.txt"]);
    run(&["commit", "-qm", "seed"]);
    temp
}

#[test]
fn an_external_tree_change_invalidates_a_check_even_when_no_edit_was_applied() {
    let temp = git_repo();
    let root = temp.path().canonicalize().expect("root");
    let mut app = app_at(&root);

    // The check records the digest of the tree it ran against; nothing has
    // moved since, so the pane reads it as current.
    shell_check(&mut app, 0, "ok");
    assert!(!app.checks_stale_against_tree());
    let detail = app.checks()[0]
        .detail_lines(app.edit_serial(), app.tree_digest_cached())
        .join("\n");
    assert!(
        detail.contains("the tree matches the one this run saw"),
        "{detail}"
    );

    // An edit outside Niki moves the tree while the edit serial stays. The
    // throttled poll is aged by hand so the test stays instant; a real run
    // refreshes within a second.
    std::fs::write(root.join("external.txt"), "changed outside").expect("write");
    assert_eq!(app.edit_serial(), 0, "no Niki edit was applied");
    app.tree_now.as_mut().expect("probe").taken -= std::time::Duration::from_secs(2);
    assert!(app.poll_checks_tree(), "the verdict changed");
    assert!(app.checks_stale_against_tree());
    let detail = app.checks()[0]
        .detail_lines(app.edit_serial(), app.tree_digest_cached())
        .join("\n");
    assert!(
        detail.contains("the tree changed after this run"),
        "{detail}"
    );

    // Undoing the external edit restores the digest and clears the note.
    std::fs::remove_file(root.join("external.txt")).expect("remove");
    app.tree_now.as_mut().expect("probe").taken -= std::time::Duration::from_secs(2);
    assert!(app.poll_checks_tree(), "the verdict changed back");
    assert!(!app.checks_stale_against_tree());
}

#[test]
fn a_check_outside_a_repository_never_reads_as_current() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().canonicalize().expect("root");
    let mut app = app_at(&root);
    shell_check(&mut app, 0, "ok");
    // Nothing can compare the inputs, so the pane asks for a rerun rather
    // than letting a bare exit read as proof.
    assert!(app.checks_stale_against_tree());
    let detail = app.checks()[0]
        .detail_lines(app.edit_serial(), app.tree_digest_cached())
        .join("\n");
    assert!(detail.contains("unverified"), "{detail}");
    assert!(detail.contains("rerun to confirm"), "{detail}");
}

#[test]
fn a_new_session_drops_the_tree_verdict_with_the_checks() {
    let temp = git_repo();
    let root = temp.path().canonicalize().expect("root");
    let mut app = app_at(&root);
    shell_check(&mut app, 0, "ok");
    assert!(!app.checks_stale_against_tree());
    std::fs::write(root.join("external.txt"), "moved").expect("write");
    app.tree_now.as_mut().expect("probe").taken -= std::time::Duration::from_secs(2);
    app.poll_checks_tree();
    assert!(app.checks_stale_against_tree());

    // A new session clears the checks and the verdict together.
    app.new_session();
    assert!(app.checks().is_empty());
    assert_eq!(app.next_check_id, 0);
    assert_eq!(app.edit_serial(), 0);
    assert!(
        !app.checks_stale_against_tree(),
        "no check is left to invalidate"
    );
}

#[test]
fn debug_reports_where_the_turns_wall_time_went() {
    let mut app = app();
    type_text(&mut app, "run the tests");
    let _ = press(&mut app, KeyCode::Enter);
    app.apply(AgentEvent::Text("starting".to_owned()));
    let shell_outcome = CommandOutcome {
        command: "cargo test".to_owned(),
        cwd: PathBuf::from("/work"),
        exit_code: Some(0),
        duration_ms: 250,
        stdout_bytes: 12,
        stderr_bytes: 0,
        stdout_truncated: false,
        stderr_truncated: false,
    };
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "ok".to_owned(),
        is_error: false,
        execution: Some(shell_outcome.clone()),
    });
    let mut finished = outcome();
    finished.tool_calls = 1;
    let _ = app.finish(Ok(finished));

    app.slash("/debug");
    let notice = last_notice(&app);
    assert!(notice.contains("turn timings"), "{notice}");
    assert!(
        notice.contains("provider first output"),
        "the provider leg is named: {notice}"
    );
    assert!(notice.contains("250"), "the shell process total: {notice}");
    assert!(
        notice.contains("storage commit"),
        "the storage leg is named: {notice}"
    );
    assert!(
        notice.contains("queue depth: 0"),
        "the queue depth is counted: {notice}"
    );
    assert!(
        notice.contains("file loads in flight: 0"),
        "the file jobs are counted: {notice}"
    );
    // No conversation content leaks into the diagnostics.
    assert!(!notice.contains("run the tests"), "{notice}");
    assert!(!notice.contains("starting"), "{notice}");
}

#[test]
fn debug_says_no_reading_before_any_turn() {
    let mut app = app();
    app.slash("/debug");
    let notice = last_notice(&app);
    assert!(notice.contains("no reading"), "{notice}");
}

#[test]
fn resuming_a_turn_that_stopped_mid_call_says_the_outcome_is_unknown() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    let sessions = store(&temp);
    let session = sessions.create("/work").expect("session");
    sessions
        .append_event(&session, 1, "turn_start", None, None, "{}")
        .expect("start");
    sessions
        .append_event(&session, 1, "tool_start", Some("1.1"), Some("shell"), "{}")
        .expect("call");
    app.attach_sessions(sessions);

    type_text(&mut app, &format!("/resume {}", session.as_str()));
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(Vec::new()))
    );
    let rows = app.transcript.rows();
    assert!(
        rows.iter()
            .any(|row| row.text.contains("outcome is unknown") && row.text.contains("shell")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.text.contains("left after turn 1")),
        "{rows:?}"
    );
}

fn config_app(path: &std::path::Path) -> App {
    let mut app = app();
    app.set_config(
        Config::from_str("").expect("empty config"),
        path.to_path_buf(),
    );
    app
}

#[test]
fn a_setting_write_keeps_the_comment_and_the_next_write_uses_the_new_bytes() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"niki\" # my choice\n").expect("fixture");
    let mut app = config_app(&path);
    app.open_settings();
    // Enter on the theme row stages the next palette; nothing is written.
    press(&mut app, KeyCode::Enter);
    let staged = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.state().theme.clone(),
        other => panic!("settings open: {other:?}"),
    };
    let preview = std::fs::read_to_string(&path).expect("read");
    assert!(
        preview.contains("theme = \"niki\""),
        "preview writes nothing: {preview}"
    );
    press_ctrl(&mut app, 's');
    let first = std::fs::read_to_string(&path).expect("read");
    assert!(
        first.contains(&format!("theme = \"{staged}\" # my choice")),
        "{first}"
    );
    let (text, error) = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.status().expect("an inline save result"),
        other => panic!("settings open: {other:?}"),
    };
    assert!(!error, "the inline result reads as a success");
    assert!(text.contains("saved to"), "{text}");
    // The saved row is no longer staged; stage and save motion.
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    press_ctrl(&mut app, 's');
    let second = std::fs::read_to_string(&path).expect("read");
    assert!(
        second.contains(&format!("theme = \"{staged}\"")),
        "the first write survived"
    );
    assert!(second.contains("motion = \"reduced\""), "{second}");
}

#[test]
fn an_external_config_change_is_not_overwritten() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"niki\"\n").expect("fixture");
    let mut app = config_app(&path);
    app.open_settings();
    press(&mut app, KeyCode::Enter);
    std::fs::write(&path, "[ui]\ntheme = \"high-contrast\"\n").expect("external edit");
    press_ctrl(&mut app, 's');
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(
        text.contains("high-contrast"),
        "the other edit stands: {text}"
    );
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("changed on disk"), "{}", last.text);
    let (text, error) = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.status().expect("an inline save result"),
        other => panic!("settings open: {other:?}"),
    };
    assert!(error, "the inline result reads as a failure");
    assert!(text.contains("changed on disk"), "{text}");
}

#[test]
fn a_conflict_reloads_on_r_and_the_retry_keeps_the_external_edit() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"niki\" # mine\n").expect("fixture");
    let mut app = config_app(&path);
    app.open_settings();
    press(&mut app, KeyCode::Enter);
    let staged = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.state().theme.clone(),
        other => panic!("settings open: {other:?}"),
    };
    std::fs::write(
        &path,
        "[ui]\ntheme = \"niki\" # mine\nmotion = \"reduced\"\n",
    )
    .expect("external edit");
    press_ctrl(&mut app, 's');
    press(&mut app, KeyCode::Char('r'));
    let (text, error) = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.status().expect("reload result"),
        other => panic!("settings open: {other:?}"),
    };
    assert!(!error, "{text}");
    assert!(text.contains("reloaded"), "{text}");
    press_ctrl(&mut app, 's');
    let saved = std::fs::read_to_string(&path).expect("read");
    assert!(
        saved.contains(&format!("theme = \"{staged}\" # mine")),
        "{saved}"
    );
    assert!(saved.contains("motion = \"reduced\""), "{saved}");
}

#[test]
fn a_conflict_overwrites_on_o_and_preserves_unrelated_keys() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"niki\"\n").expect("fixture");
    let mut app = config_app(&path);
    app.open_settings();
    press(&mut app, KeyCode::Enter);
    let staged = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.state().theme.clone(),
        other => panic!("settings open: {other:?}"),
    };
    std::fs::write(&path, "[ui]\ntheme = \"niki\"\nprogress = false\n").expect("external edit");
    press_ctrl(&mut app, 's');
    press(&mut app, KeyCode::Char('o'));
    let saved = std::fs::read_to_string(&path).expect("read");
    assert!(saved.contains(&format!("theme = \"{staged}\"")), "{saved}");
    assert!(saved.contains("progress = false"), "{saved}");
}

#[test]
fn escape_dismisses_a_conflict_and_keeps_the_file() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"niki\"\n").expect("fixture");
    let mut app = config_app(&path);
    app.open_settings();
    press(&mut app, KeyCode::Enter);
    std::fs::write(&path, "[ui]\ntheme = \"high-contrast\"\n").expect("external edit");
    press_ctrl(&mut app, 's');
    press(&mut app, KeyCode::Esc);
    let modal = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal,
        other => panic!("settings stays open: {other:?}"),
    };
    assert!(!modal.conflict());
    assert!(modal.status().is_none());
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("high-contrast"), "{text}");
}

#[test]
fn the_settings_page_has_categories_and_a_keys_view() {
    let mut app = app();
    app.open_settings();
    press(&mut app, KeyCode::Tab);
    let effects = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.rows().len(),
        other => panic!("settings open: {other:?}"),
    };
    assert_eq!(effects, 4, "effects owns four rows");
    press(&mut app, KeyCode::Tab);
    let keys = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.key_rows(),
        other => panic!("settings open: {other:?}"),
    };
    assert!(
        keys.iter()
            .any(|(action, chord)| action == "workspace" && chord == "f5"),
        "{keys:?}"
    );
    type_text(&mut app, "pin");
    let filtered = match app.modal.as_ref() {
        Some(Modal::Settings(modal)) => modal.key_rows(),
        other => panic!("settings open: {other:?}"),
    };
    assert!(
        filtered.iter().all(|(action, _)| action == "pin"),
        "{filtered:?}"
    );
}

#[test]
fn a_discarded_preview_leaves_the_file_and_the_screen_alone() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"niki\"\n").expect("fixture");
    let mut app = config_app(&path);
    let before = app.palette.name;
    app.open_settings();
    press(&mut app, KeyCode::Enter);
    assert_ne!(app.palette.name, before, "the preview is visible");
    press_ctrl(&mut app, 'z');
    assert_eq!(app.palette.name, before, "Ctrl+Z restores the screen");
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("theme = \"niki\""), "nothing was written");
    // The list stays open with no staged rows.
    let Some(Modal::Settings(modal)) = app.modal.as_ref() else {
        panic!("the settings screen is still open");
    };
    assert!(!modal.is_dirty());
}

#[test]
fn the_settings_rows_name_the_source_of_each_value() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::write(&path, "[ui]\ntheme = \"mono\"\n[keys]\n").expect("fixture");
    let mut app = config_app(&path);
    app.open_settings();
    let Some(Modal::Settings(modal)) = app.modal.as_ref() else {
        panic!("settings opened");
    };
    assert_eq!(modal.source("theme"), "config");
    assert_eq!(modal.source("welcome"), "default");
    assert!(modal.timing("theme").contains("saved for the next launch"));
}

#[test]
fn an_unreadable_config_is_not_replaced() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("config.toml");
    std::fs::create_dir(&path).expect("a directory in the file's place");
    let mut app = config_app(&path);
    app.open_settings();
    press(&mut app, KeyCode::Enter);
    press_ctrl(&mut app, 's');
    assert!(path.is_dir(), "the unreadable path was left alone");
    let last = app.transcript.rows().last().expect("an error");
    assert!(last.text.contains("could not read"), "{}", last.text);
}

#[test]
fn a_preview_enters_the_draft_only_when_asked() {
    let mut app = app();
    app.previewed(Ok(niki_preview::Capture {
        protocol: niki_preview::PROTOCOL_VERSION,
        capture_id: "c1".to_owned(),
        title: "Example".to_owned(),
        url: "http://127.0.0.1:3000/".to_owned(),
        viewport: niki_preview::Viewport {
            width: 1280,
            height: 800,
        },
        captured_at_ms: 1,
        headings: vec!["Workspace preview".to_owned()],
        controls: vec![niki_preview::Control {
            tag: "button".to_owned(),
            role: "button".to_owned(),
            name: "Run the suite".to_owned(),
        }],
        text: "Workspace preview Run the suite".to_owned(),
        console_errors: vec!["boom".to_owned()],
        browser: "Chrome/1".to_owned(),
    }));
    assert!(
        app.composer.text().is_empty(),
        "a capture alone must not edit the draft"
    );
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("preview: Example"), "{}", last.text);

    app.attach_preview();
    let draft = app.composer.text();
    assert!(
        draft.contains("Page Example — http://127.0.0.1:3000/"),
        "{draft}"
    );
    assert!(draft.contains("button \"Run the suite\""), "{draft}");
    assert!(draft.contains("Console errors: 1"), "{draft}");
}

#[test]
fn a_preview_failure_is_one_error_row() {
    let mut app = app();
    app.previewed(Err("no browser".to_owned()));
    let last = app.transcript.rows().last().expect("an error");
    assert!(
        last.text.contains("preview failed: no browser"),
        "{}",
        last.text
    );
    assert_eq!(app.status.turn, TurnState::Idle);
}

/// A header-only PNG: enough for the size and magic checks, not a picture.
fn fake_png(width: u32, height: u32, marker: u8) -> Vec<u8> {
    let mut png = vec![0u8; 32];
    png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    png[12..16].copy_from_slice(b"IHDR");
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    png[24] = marker;
    png
}

fn fake_shot(id: &str, width: u32, height: u32, marker: u8) -> niki_preview::Screenshot {
    niki_preview::Screenshot {
        protocol: niki_preview::PROTOCOL_VERSION,
        capture_id: id.to_owned(),
        url: "http://127.0.0.1:3000/".to_owned(),
        viewport: niki_preview::Viewport {
            width: 1280,
            height: 800,
        },
        captured_at_ms: 1,
        width,
        height,
        area: niki_preview::Area::Viewport,
        browser: "Chrome/1".to_owned(),
        png: fake_png(width, height, marker),
    }
}

#[test]
fn a_screenshot_enters_the_draft_only_when_asked() {
    let mut app = app();
    app.previewed_screenshot(Ok(fake_shot("s1", 100, 40, 1)));
    assert!(
        app.composer.text().is_empty(),
        "a shot alone must not edit the draft"
    );
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("preview shot: 100x40"), "{}", last.text);

    app.attach_screenshot();
    let draft = app.composer.text();
    assert!(draft.contains("[image #1: preview-s1.png]"), "{draft}");
    assert_eq!(app.images.len(), 1);
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("endpoint decides"), "{}", last.text);
}

#[test]
fn a_stale_screenshot_is_labelled_when_attached() {
    let mut app = app();
    app.previewed_screenshot(Ok(fake_shot("s1", 100, 40, 1)));
    app.edit_serial = 7;
    app.attach_screenshot();
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("stale"), "{}", last.text);
    assert_eq!(app.images.len(), 1, "stale still attaches when asked");
}

#[test]
fn two_shots_compare_by_size_and_bytes_only() {
    let mut app = app();
    app.previewed_screenshot(Ok(fake_shot("s1", 100, 40, 1)));
    app.previewed_screenshot(Ok(fake_shot("s2", 100, 40, 1)));
    app.compare_screenshots();
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("identical"), "{}", last.text);

    app.previewed_screenshot(Ok(fake_shot("s3", 100, 40, 2)));
    app.compare_screenshots();
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("differ"), "{}", last.text);
    assert!(
        last.text.contains("cause is not identified"),
        "{}",
        last.text
    );

    app.previewed_screenshot(Ok(fake_shot("s4", 100, 60, 2)));
    app.compare_screenshots();
    let last = app.transcript.rows().last().expect("a notice");
    assert!(last.text.contains("unmatched"), "{}", last.text);
    assert!(last.text.contains("100x40"), "{}", last.text);
    assert!(last.text.contains("100x60"), "{}", last.text);

    assert!(
        app.composer.text().is_empty(),
        "comparing never edits the draft"
    );
    assert!(app.images.is_empty(), "comparing never attaches an image");
}

#[test]
fn the_preview_shot_command_parses_a_url_and_selector() {
    let mut app = app();
    assert_eq!(
        app.slash("/preview shot http://127.0.0.1:3000 --selector #box"),
        Some(Command::Screenshot {
            url: "http://127.0.0.1:3000".to_owned(),
            selector: Some("#box".to_owned()),
        })
    );
    assert_eq!(app.status.turn, TurnState::Working);
    assert_eq!(
        app.slash("/preview shot http://127.0.0.1:3000/"),
        Some(Command::Screenshot {
            url: "http://127.0.0.1:3000/".to_owned(),
            selector: None,
        })
    );
    assert_eq!(app.slash("/preview shot"), None);
}

#[test]
fn enter_runs_a_typed_alias_even_when_the_list_ranks_another_row_first() {
    let mut app = app();
    type_text(&mut app, "/q");
    assert!(app.completion.is_some(), "the list is open");
    assert_eq!(app.adopt_completion("/q"), "/q");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::Quit));
}

#[test]
fn enter_runs_a_typed_command_name_as_typed() {
    let mut app = app();
    type_text(&mut app, "/co");
    let first = app.completion.as_ref().expect("a list").selected().name;
    app.composer.clear();
    type_text(&mut app, "/copy");
    assert_eq!(app.adopt_completion("/copy"), "/copy");
    assert_ne!(first, "", "the list ranked something");
}

#[test]
fn enter_runs_the_row_the_person_arrowed_to() {
    let mut app = app();
    type_text(&mut app, "/context");
    stroke(&mut app, KeyCode::Down);
    let chosen = app.completion.as_ref().expect("a list").selected().name;
    assert_ne!(chosen, "/context", "the highlight moved off the typed name");
    assert_eq!(app.adopt_completion("/context"), chosen);
}

#[test]
fn typing_after_arrowing_gives_the_draft_back_its_say() {
    let mut app = app();
    type_text(&mut app, "/con");
    stroke(&mut app, KeyCode::Down);
    type_text(&mut app, "nect");
    assert!(!app.completion.as_ref().expect("a list").moved());
    assert_eq!(app.adopt_completion("/connect"), "/connect");
}

#[test]
fn a_fragment_still_runs_the_command_it_names() {
    let mut app = app();
    type_text(&mut app, "/con");
    assert_eq!(app.adopt_completion("/con"), "/connect");
}

fn app_with_models() -> App {
    let mut app = app();
    let config = niki_config::Config::from_str(
        "[models]\ndefault = \"groq:llama\"\n\n[providers.groq]\nmodels = [\"llama\", \"qwen\"]\n",
    )
    .expect("config");
    app.set_models(ModelPicker::from_config(&config));
    app
}

#[test]
fn a_model_argument_completes_with_tab() {
    let mut app = app_with_models();
    type_text(&mut app, "/model qw");
    let arguments = app.arguments().expect("an argument list");
    assert_eq!(arguments.selected().value, "groq:qwen");
    assert!(app.completion_height() >= 2);
    stroke(&mut app, KeyCode::Tab);
    assert_eq!(app.composer.text(), "/model groq:qwen");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SelectModel("groq:qwen".to_owned()))
    );
}

#[test]
fn enter_on_an_argument_list_sends_what_was_typed_unless_arrowed() {
    let mut app = app_with_models();
    type_text(&mut app, "/model groq:llama");
    assert!(app.arguments().is_some());
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SelectModel("groq:llama".to_owned()))
    );

    type_text(&mut app, "/model ");
    stroke(&mut app, KeyCode::Down);
    let chosen = app.arguments().expect("a list").selected().value.clone();
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SelectModel(chosen))
    );
}

#[test]
fn escape_closes_the_argument_list_and_keeps_the_draft() {
    let mut app = app();
    type_text(&mut app, "/theme ");
    assert!(app.arguments().is_some());
    stroke(&mut app, KeyCode::Esc);
    assert!(app.arguments().is_none());
    assert_eq!(app.composer.text(), "/theme ");
}

#[test]
fn a_pinned_mode_is_restored_with_its_session() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    type_text(&mut first, "/manual");
    assert_eq!(
        press(&mut first, KeyCode::Enter),
        Some(Command::Mode(Mode::Manual))
    );
    first.remember_workspace();

    let mut second = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    second.attach_sessions(store(&temp));
    type_text(&mut second, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut second, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(second.status.mode, Mode::Manual);
    assert_eq!(second.take_pending_mode(), Some(Mode::Manual));
    assert!(
        second
            .transcript
            .rows()
            .iter()
            .any(|row| row.text.contains("restored pinned approval mode: manual")),
        "the restore is reported"
    );
    assert_eq!(second.take_pending_mode(), None, "handed over once");
}

#[test]
fn a_restored_pin_is_capped_and_the_cap_refuses_elevation() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    type_text(&mut first, "/yolo");
    assert_eq!(
        press(&mut first, KeyCode::Enter),
        Some(Command::Mode(Mode::Yolo))
    );
    first.remember_workspace();

    let mut second = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    second.set_mode_cap(Some(Mode::Manual));
    second.attach_sessions(store(&temp));
    type_text(&mut second, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut second, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(second.status.mode, Mode::Manual);
    assert_eq!(second.take_pending_mode(), Some(Mode::Manual));
    assert!(
        second.transcript.rows().iter().any(|row| row
            .text
            .contains("policy caps the restored approval mode at manual")),
        "the cap is reported"
    );

    type_text(&mut second, "/yolo");
    assert_eq!(
        press(&mut second, KeyCode::Enter),
        Some(Command::Mode(Mode::Manual))
    );
    assert_eq!(second.status.mode, Mode::Manual);
    assert!(
        second.transcript.rows().iter().any(|row| row
            .text
            .contains("approval mode is capped at manual by policy")),
        "the refused elevation is reported"
    );
    assert_eq!(
        press(&mut second, KeyCode::BackTab),
        Some(Command::Mode(Mode::Manual)),
        "cycling also stays under the cap"
    );
}

#[test]
fn an_explicit_run_mode_keeps_the_saved_pin_out_of_the_way() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    type_text(&mut first, "/manual");
    assert_eq!(
        press(&mut first, KeyCode::Enter),
        Some(Command::Mode(Mode::Manual))
    );
    first.remember_workspace();

    let mut second = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    second.set_restore_mode_pin(false);
    second.attach_sessions(store(&temp));
    type_text(&mut second, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut second, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(second.status.mode, Mode::Auto);
    assert_eq!(second.take_pending_mode(), None);
}

#[test]
fn a_project_cap_tightened_while_disconnected_wins_on_resume_and_fork() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    type_text(&mut first, "/yolo");
    assert_eq!(
        press(&mut first, KeyCode::Enter),
        Some(Command::Mode(Mode::Yolo))
    );
    first.remember_workspace();

    std::fs::create_dir_all(root.join(".niki")).expect("mkdir");
    std::fs::write(root.join(".niki/permissions.toml"), "mode = \"manual\"\n")
        .expect("write project permissions");

    let mut second = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    second.set_writes(WriteAccess::Ask);
    second.attach_sessions(store(&temp));
    type_text(&mut second, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut second, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(
        second.status.mode,
        Mode::Manual,
        "the tightened project cap must win over the saved yolo pin"
    );
    assert!(
        second.transcript.rows().iter().any(|row| row
            .text
            .contains("policy caps the restored approval mode at manual")),
        "the restored cap is reported"
    );
    type_text(&mut second, "/yolo");
    assert_eq!(
        press(&mut second, KeyCode::Enter),
        Some(Command::Mode(Mode::Manual)),
        "elevation above the project cap is refused"
    );
    assert_eq!(second.status.mode, Mode::Manual);

    let mut third = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    third.set_writes(WriteAccess::Ask);
    third.attach_sessions(store(&temp));
    type_text(&mut third, &format!("/fork {id}"));
    assert!(
        matches!(
            press(&mut third, KeyCode::Enter),
            Some(Command::LoadHistory(_))
        ),
        "the fork opens"
    );
    assert_eq!(
        third.status.mode,
        Mode::Manual,
        "a fork in the same workspace keeps the tightened project cap"
    );
}

#[test]
fn a_project_read_only_file_tightened_while_disconnected_denies_writes_on_resume() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.set_writes(WriteAccess::Ask);
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();

    std::fs::create_dir_all(root.join(".niki")).expect("mkdir");
    std::fs::write(
        root.join(".niki/permissions.toml"),
        "mode = \"auto\"\nread_only = true\n",
    )
    .expect("write project permissions");

    let mut second = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    second.set_writes(WriteAccess::Ask);
    second.attach_sessions(store(&temp));
    assert_eq!(second.status.writes, WriteAccess::Ask);
    type_text(&mut second, &format!("/resume {id}"));
    assert!(matches!(
        press(&mut second, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(
        second.status.writes,
        WriteAccess::Deny,
        "the project read-only restriction applies to the resumed session"
    );
    assert!(
        second
            .transcript
            .rows()
            .iter()
            .any(|row| row.text.contains("project policy is read-only")),
        "the restriction is reported"
    );
    assert_eq!(second.take_pending_writes(), Some(WriteAccess::Deny));
}

#[test]
fn resume_refuses_another_workspace_root_and_restoring_drops_stale_queue() {
    let temp = tempfile::tempdir().expect("temp");
    let root_a = temp.path().join("a");
    let root_b = temp.path().join("b");
    std::fs::create_dir_all(&root_a).expect("a");
    std::fs::create_dir_all(&root_b).expect("b");
    let root_a = root_a.canonicalize().expect("canonical a");
    let root_b = root_b.canonicalize().expect("canonical b");
    let db = temp.path().join("sessions.db");
    let other = {
        let store = SessionStore::open(&db).expect("store");
        store.create(&root_a).expect("other-root session")
    };

    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: root_b.clone(),
    });
    app.attach_sessions(SessionStore::open(&db).expect("store"));
    let mine = app.session_id().expect("session").to_owned();

    // A failed turn in root B leaves queued text behind.
    app.status.turn = TurnState::Working;
    type_text(&mut app, "queued in b");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.queued().len(), 1);
    app.status.turn = TurnState::Failed;

    type_text(&mut app, &format!("/resume {}", other.as_str()));
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        None,
        "a session rooted elsewhere is refused instead of reloading here"
    );
    assert_eq!(app.session_id(), Some(mine.as_str()));
    assert!(
        app.transcript
            .rows()
            .iter()
            .any(|row| row.text.contains("rooted at") && row.text.contains("--root")),
        "the refusal names the other root"
    );

    // Resuming a same-root session replaces the view and drops the queue.
    let same = {
        let store = app.sessions.as_ref().expect("store");
        store.create(&root_b).expect("same-root session")
    };
    type_text(&mut app, &format!("/resume {}", same.as_str()));
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(Command::LoadHistory(_))
    ));
    assert_eq!(app.session_id(), Some(same.as_str()));
    assert!(
        app.queued().is_empty(),
        "stale queued intent from the previous view must not survive the restore"
    );
}

#[test]
fn g12_resume_recovers_interrupted_goal_and_keeps_paused_state_and_manual_mode() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    assert!(matches!(
        first.slash("/goal write handoff\nC1: handoff.txt exists"),
        Some(Command::Submit(_))
    ));
    let _ = first.slash("/duo sleep");
    let _ = first.slash("/manual");
    first.remember_for_exit();

    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    next.attach_sessions(store(&temp));
    type_text(&mut next, &format!("/resume {id}"));
    let command = press(&mut next, KeyCode::Enter);
    assert!(
        matches!(command, Some(Command::LoadHistory(_))),
        "resume loads history, it does not start paid work: {command:?}"
    );
    assert!(!next.goal.active(), "a recovered goal is not running");
    let recovered = next.goal.recovered().expect("recovered goal");
    assert_eq!(recovered.spec.criteria[0].id, "C1");
    assert!(
        next.goal.resume_command().is_none(),
        "a recovered goal never dispatches automatically"
    );
    assert_eq!(
        next.planner.sleep_reason(),
        Some(crate::duo::SleepReason::Manual),
        "manual pause survives restart"
    );
    assert_eq!(next.status.mode, Mode::Manual, "pinned Manual is retained");
    assert_eq!(next.pinned_mode, Some(Mode::Manual));
    let visible: String = next
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.contains("was interrupted and did not restart") && visible.contains("criteria: C1"),
        "the recovered criteria are visible: {visible}"
    );
    let store = store(&temp);
    let sid = SessionId::from_text(&id);
    assert!(
        store.active_goal(&sid).expect("query").is_none(),
        "recovery closes the stale running row"
    );
    let _ = next.slash("/goal");
    let recap = next.transcript.rows().last().expect("recap");
    assert!(
        recap.text.contains("recovered goal") && recap.text.contains("C1"),
        "the goal recap shows the recovered criteria: {}",
        recap.text
    );
}

#[test]
fn r03_legacy_database_keeps_goals_signals_uncertainty_and_pins_manual() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let db = temp.path().join("sessions.db");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(SessionStore::open(&db).expect("store"));
    let id = first.session_id().expect("session").to_owned();
    let _ = first.slash("/manual");
    first.remember_for_exit();
    drop(first);

    let spec = serde_json::to_string(&niki_goal::GoalSpec::parse(
        "old goal one\nC1: first criterion",
    ))
    .expect("spec json");
    let spec_two = serde_json::to_string(&niki_goal::GoalSpec::parse(
        "old goal two\nC1: second criterion",
    ))
    .expect("spec json");
    {
        let raw = rusqlite::Connection::open(&db).expect("raw db");
        raw.execute("ALTER TABLE goals DROP COLUMN legacy", [])
            .expect("drop legacy column like an older schema");
        raw.execute(
            "INSERT INTO goals (session_id, goal_id, rev, state, spec, updated_at)
             VALUES (?1, 'g1', 1, 'running', ?2, 1)",
            rusqlite::params![id, spec],
        )
        .expect("legacy goal one");
        raw.execute(
            "INSERT INTO goals (session_id, goal_id, rev, state, spec, updated_at)
             VALUES (?1, 'g2', 1, 'closed', ?2, 2)",
            rusqlite::params![id, spec_two],
        )
        .expect("legacy goal two");
        raw.execute(
            "INSERT INTO goal_events
                (session_id, goal_id, seq, event_id, rev, kind, payload, created_at)
             VALUES (?1, 'g1', 1, 'e1', 1, 'goal.start', '{\"outcome\":\"old\"}', 1)",
            rusqlite::params![id],
        )
        .expect("legacy event");
    }

    let reopened = SessionStore::open(&db).expect("reopen migrated store");
    let sid = SessionId::from_text(&id);
    assert!(reopened.has_legacy_goals(&sid).expect("legacy check"));
    assert!(
        reopened
            .active_goal(&sid)
            .expect("active")
            .is_some_and(|r| r.legacy)
    );
    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    next.attach_sessions(reopened);
    type_text(&mut next, &format!("/resume {id}"));
    let command = press(&mut next, KeyCode::Enter);
    assert!(
        matches!(command, Some(Command::LoadHistory(_))),
        "opening a legacy session never starts a paid turn: {command:?}"
    );
    assert_eq!(next.status.mode, Mode::Manual, "pinned Manual is retained");
    assert!(
        next.goal.recovered().is_some_and(|record| record.legacy),
        "the migrated running row is recovered and marked legacy"
    );
    let visible: String = next
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        visible.to_lowercase().contains("legacy") && visible.contains("uncertain"),
        "the ambiguous history is signalled: {visible}"
    );
    let store = store(&temp);
    assert_eq!(
        store.goal_events(&sid, "g1").expect("events").len(),
        2,
        "the original event stays and recovery records its close"
    );
    let after = rusqlite::Connection::open(&db).expect("readback");
    let goals: i64 = after
        .query_row(
            "SELECT COUNT(*) FROM goals WHERE session_id = ?1",
            [&id],
            |row| row.get(0),
        )
        .expect("goal count");
    assert_eq!(goals, 2, "both legacy goal rows are retained");
}

#[test]
fn d04_manual_sleep_persists_across_restart_and_wake_clears_it() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    assert!(matches!(
        first.slash("/duo keep sleeping\nC1: done"),
        Some(Command::Submit(_))
    ));
    let _ = first.slash("/duo sleep");
    assert_eq!(
        first.planner.sleep_reason(),
        Some(crate::duo::SleepReason::Manual)
    );
    first.remember_for_exit();

    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    next.attach_sessions(store(&temp));
    type_text(&mut next, &format!("/resume {id}"));
    let command = press(&mut next, KeyCode::Enter);
    assert!(
        matches!(command, Some(Command::LoadHistory(_))),
        "resume loads history without starting paid work: {command:?}"
    );
    assert!(!next.goal.active(), "a recovered goal is not running");
    assert_eq!(
        next.planner.sleep_reason(),
        Some(crate::duo::SleepReason::Manual),
        "manual sleep persists across restart"
    );
    let visible: String = next
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("recap while you were away:"), "{visible}");
    assert!(
        visible.contains("asleep (sleeping by request)"),
        "{visible}"
    );
    assert!(!visible.contains("planner awake"), "{visible}");

    let command = next.slash("/duo wake");
    assert!(
        command.is_none(),
        "no live planner exists to dispatch after restart: {command:?}"
    );
    assert_eq!(
        next.planner.sleep_reason(),
        None,
        "explicit wake clears sleep"
    );
    let visible: String = next
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("planner awake"), "{visible}");
}

#[test]
fn d10_saved_recap_restores_on_reopen_without_model_calls() {
    use niki_agent::RequestAdmission;
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().canonicalize().expect("root");
    let mut first = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root.clone(),
    });
    first.attach_sessions(store(&temp));
    let id = first.session_id().expect("session").to_owned();
    assert!(matches!(
        first.slash("/goal build timeline\nC1: order rows"),
        Some(Command::Submit(_))
    ));
    first.planner.record_decision(
        niki_goal::Decision::new(
            "d1",
            "which timezone?",
            niki_goal::DecisionClass::Meaningful,
            Some("group by UTC"),
            "group by UTC",
        ),
        Some(niki_goal::DecisionSource::AutoDefault),
    );
    first.planner.record_decision(
        niki_goal::Decision::new(
            "d2",
            "publish release?",
            niki_goal::DecisionClass::Authority,
            Some("hold release"),
            "publish release",
        ),
        None,
    );
    let budget = std::sync::Arc::new(crate::budget::DuoBudget::new(1_000, 400, 100));
    let coder = budget.admit("coder", 100, 20).expect("coder admit");
    budget.settle(
        coder,
        Some(Usage {
            input_tokens: 70,
            output_tokens: 30,
        }),
    );
    let planner = budget.admit("planner", 50, 10).expect("planner admit");
    budget.settle(planner, None);
    first.set_duo_budget(budget);
    first.remember_for_exit();

    let mut next = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Auto,
        cwd: root,
    });
    next.attach_sessions(store(&temp));
    type_text(&mut next, &format!("/resume {id}"));
    let command = press(&mut next, KeyCode::Enter);
    assert!(matches!(command, Some(Command::LoadHistory(_))));
    let visible: String = next
        .transcript
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("recap while you were away:"), "{visible}");
    assert!(
        visible.contains("decision d1 (meaningful): group by UTC — source: auto_default"),
        "{visible}"
    );
    assert!(
        visible.contains("decision d2 (authority): publish release — source: held — authority; waits for your answer"),
        "{visible}"
    );
    assert!(visible.contains("test state:"), "{visible}");
    assert!(
        visible.contains("spend: 160 tokens actually settled; planner 60; decision router 0; 0 in flight reserving 0; 1 missing-usage charge(s) held conservatively"),
        "{visible}"
    );
    assert!(
        visible.contains("recap source: local state only; no model calls"),
        "{visible}"
    );
    assert!(!next.planner.is_live());
    assert!(!next.goal.active());
}

#[test]
fn a_bang_local_check_in_auto_asks_until_the_workspace_is_trusted() {
    let mut app = app();
    app.status.mode = Mode::Auto;
    type_text(&mut app, "!cargo fmt --all -- --check");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let last = app.transcript.rows().last().cloned().expect("row");
    assert_eq!(last.kind, RowKind::Error);
    assert!(
        last.text.contains("not trusted for unattended checks"),
        "{}",
        last.text
    );

    let mut asked = self::app();
    asked.status.mode = Mode::Auto;
    asked.set_approver(true);
    type_text(&mut asked, "!cargo fmt --all -- --check");
    assert_eq!(press(&mut asked, KeyCode::Enter), None);
    let boundary = match &asked.modal {
        Some(Modal::Approval(modal)) => modal.boundary().expect("boundary").to_owned(),
        other => panic!("expected an approval modal, got {other:?}"),
    };
    assert!(
        boundary.contains("workspace not trusted"),
        "the dialog says why Auto asked: {boundary}"
    );
    assert_eq!(
        press(&mut asked, KeyCode::Char('y')),
        Some(Command::Shell("cargo fmt --all -- --check".to_owned()))
    );

    let mut trusted = self::app();
    trusted.status.mode = Mode::Auto;
    trusted.set_workspace_trust_query(|| true);
    type_text(&mut trusted, "!cargo fmt --all -- --check");
    assert_eq!(
        press(&mut trusted, KeyCode::Enter),
        Some(Command::Shell("cargo fmt --all -- --check".to_owned())),
        "a trusted workspace runs the guarded check without asking"
    );
}

#[test]
fn a_bang_local_check_follows_a_mid_session_trust_change() {
    let mut app = app();
    app.status.mode = Mode::Auto;
    let trusted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let query_state = Arc::clone(&trusted);
    app.set_workspace_trust_query(move || query_state.load(std::sync::atomic::Ordering::SeqCst));

    type_text(&mut app, "!cargo test");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(
        app.transcript.rows().last().map(|row| row.kind),
        Some(RowKind::Error)
    );

    trusted.store(true, std::sync::atomic::Ordering::SeqCst);
    type_text(&mut app, "!cargo test");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::Shell("cargo test".to_owned())),
        "the next gated line reads the new trust state"
    );
}

#[test]
fn a_command_approval_dialog_says_when_auto_asked_for_trust_reasons() {
    let mut app = app();
    app.status.mode = Mode::Auto;
    app.request_approval(ApprovalRequest::command(
        "cargo test --workspace --locked",
        Mode::Auto,
    ));
    let boundary = match &app.modal {
        Some(Modal::Approval(modal)) => modal.boundary().expect("boundary").to_owned(),
        other => panic!("expected an approval modal, got {other:?}"),
    };
    assert!(
        boundary.contains("workspace not trusted"),
        "the dialog says why Auto asked: {boundary}"
    );
}

#[test]
fn a_bang_local_check_asks_even_under_the_restricted_profile() {
    let mut app = app();
    app.status.mode = Mode::Auto;
    app.set_execution(niki_exec::Profile::Restricted);
    app.set_approver(true);
    type_text(&mut app, "!cargo test");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let boundary = match &app.modal {
        Some(Modal::Approval(modal)) => modal.boundary().expect("boundary").to_owned(),
        other => panic!("expected an approval modal, got {other:?}"),
    };
    assert!(boundary.contains("does not use the sandbox"), "{boundary}");
    assert!(boundary.contains("workspace not trusted"), "{boundary}");
}
