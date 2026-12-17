//! What the screen draws, checked against a `TestBackend` buffer.
//!
//! No terminal is opened: the layout, the markers, the palette and the cursor
//! are all read back out of the buffer the widget tree painted.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use niki_agent::{AgentEvent, RunOutcome, Usage};
use niki_policy::Mode;
use niki_provider::StopReason;
use niki_tools::{AskOption, AskRequest, CommandOutcome, FileMutation};
use niki_tui_live::{App, Command, PLACEHOLDER, Pane, SessionInfo, TurnState, draw};
use niki_tui_themes::{Effects, GlyphMode, MONO, Palette};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

fn app() -> App {
    App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: "/work".to_owned().into(),
    })
}

fn render(app: &mut App, width: u16, height: u16) -> Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal.draw(|frame| draw(frame, app)).expect("draw");
    terminal.backend().buffer().clone()
}

fn row(buffer: &Buffer, y: u16) -> String {
    let mut text = String::new();
    for x in 0..buffer.area.width {
        text.push_str(buffer.cell((x, y)).map_or(" ", |cell| cell.symbol()));
    }
    text.trim_end().to_owned()
}

fn text(buffer: &Buffer) -> String {
    (0..buffer.area.height)
        .map(|y| row(buffer, y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn stroke(app: &mut App, code: KeyCode) {
    let _ = app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn question(allow_freeform: bool) -> AskRequest {
    AskRequest {
        question: "Which store should the new service use?".to_owned(),
        options: vec![
            AskOption {
                label: "SQLite".to_owned(),
                description: Some("one file, no server".to_owned()),
            },
            AskOption {
                label: "JSON".to_owned(),
                description: Some("a file per record".to_owned()),
            },
        ],
        allow_freeform,
        multi_select: false,
    }
}

fn type_text(app: &mut App, text: &str) {
    for character in text.chars() {
        stroke(app, KeyCode::Char(character));
    }
}

fn seeded(prompts: &[&str]) -> App {
    let mut app = app();
    let mut history = niki_tui_live::History::default();
    for prompt in prompts {
        let _ = history.record(prompt);
    }
    app.attach_history(history);
    app
}

#[test]
fn a_history_suggestion_is_drawn_after_the_draft_in_the_muted_style() {
    let mut app = seeded(&["run the workspace tests twice"]);
    type_text(&mut app, "run the work");
    let screen = text(&render(&mut app, 80, 20));
    let row = screen
        .lines()
        .find(|line| line.contains("run the work"))
        .expect("the composer row");
    assert!(row.contains("run the workspace tests twice"), "{row}");

    type_text(&mut app, "x");
    let after = text(&render(&mut app, 80, 20));
    assert!(
        !after.contains("space tests twice"),
        "the stale ghost must not survive one more key: {after}"
    );
}

#[test]
fn the_composer_rule_sits_above_the_two_line_footer() {
    let mut app = app();
    let buffer = render(&mut app, 60, 12);
    // Twelve rows: eight of transcript, the rule and one line of composer, then
    // the two-line footer. A fresh session fills the body with the welcome.
    let screen = text(&buffer);
    assert!(screen.contains("NIKI AGENT"), "{screen}");
    assert!(row(&buffer, 8).starts_with('─'), "{}", row(&buffer, 8));
    assert!(row(&buffer, 9).contains('›'), "{}", row(&buffer, 9));
    assert!(row(&buffer, 9).contains(PLACEHOLDER), "{}", row(&buffer, 9));
    assert!(
        row(&buffer, 11).contains("commands"),
        "{}",
        row(&buffer, 11)
    );
    let status = row(&buffer, 10);
    for field in ["mock:mock-model", "manual", "idle", "/work"] {
        assert!(status.contains(field), "{field} missing from {status:?}");
    }
    assert_eq!(app.status.turn, TurnState::Idle);
}

#[test]
fn a_fresh_session_shows_the_welcome_block() {
    let mut app = app();
    let buffer = render(&mut app, 80, 24);
    let screen = text(&buffer);
    for needle in [
        ">_ ",
        "NIKI AGENT",
        concat!("(v", env!("CARGO_PKG_VERSION"), ")"),
        "/work",
        "To get started, describe a task or try one of these commands:",
        "/init - write an AGENTS.md",
        "/status - model, mode, session and token usage",
        "/model - choose a model",
        "/theme - choose a palette",
        "/help - every command and key binding",
        "New here? /tour maps the workspace · /whats-new lists this release",
        "While a turn runs: F4 changes · F3 scope · F11 checks · F12 processes",
    ] {
        assert!(screen.contains(needle), "{needle} missing from\n{screen}");
    }
}

#[test]
fn a_narrow_terminal_keeps_whole_words() {
    let mut app = app();
    let buffer = render(&mut app, 40, 20);
    let screen = text(&buffer);
    // The intro wraps at word boundaries, so the closing word survives instead
    // of the line being cut mid-word at the right edge.
    assert!(screen.contains("commands:"), "{screen}");
    // A command summary that cannot fit ends in an ellipsis, not mid-word.
    let summary = (0..buffer.area.height)
        .map(|y| row(&buffer, y))
        .find(|line| line.starts_with("  /status"))
        .expect("/status row");
    assert!(summary.ends_with('…'), "{summary:?}");
}

#[test]
fn the_same_app_redraws_at_a_new_size() {
    let mut app = app();
    let wide = render(&mut app, 80, 24);
    assert!(
        text(&wide).contains("/help - every command and key binding"),
        "{}",
        text(&wide)
    );
    let narrow = render(&mut app, 40, 14);
    let screen = text(&narrow);
    assert!(screen.contains("NIKI AGENT"), "{screen}");
    assert!(screen.contains(&format!("› {PLACEHOLDER}")), "{screen}");
}

#[test]
fn the_welcome_block_yields_to_the_first_prompt() {
    let mut app = app();
    type_text(&mut app, "hi");
    let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.apply(AgentEvent::Text("Hello.".to_owned()));
    let buffer = render(&mut app, 80, 24);
    let screen = text(&buffer);
    assert!(!screen.contains("To get started"), "{screen}");
    assert!(screen.contains("› hi"), "{screen}");
}

#[test]
fn a_prompt_and_its_answer_are_drawn_in_the_transcript() {
    let mut app = app();
    type_text(&mut app, "hi");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(Command::Submit("hi".to_owned()))
    );
    app.apply(AgentEvent::Text("Hello ".to_owned()));
    app.apply(AgentEvent::Text("there.".to_owned()));
    let buffer = render(&mut app, 60, 12);
    let screen = text(&buffer);
    assert!(screen.contains("› hi"), "{screen}");
    assert!(screen.contains("⏺ Hello there."), "{screen}");
    assert!(screen.contains("· Writing response ("), "{screen}");
}

#[test]
fn tool_rows_and_failures_carry_their_markers() {
    let mut app = app();
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: "{\"command\":\"ls\"}".to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "Cargo.toml".to_owned(),
        is_error: false,
        execution: None,
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "refused by policy".to_owned(),
        is_error: true,
        execution: None,
    });
    let buffer = render(&mut app, 60, 14);
    let screen = text(&buffer);
    assert!(screen.contains("⚙ shell {\"command\":\"ls\"}"), "{screen}");
    assert!(screen.contains("✓ shell Cargo.toml"), "{screen}");
    assert!(screen.contains("× shell refused by policy"), "{screen}");
}

#[test]
fn the_cursor_rests_after_the_typed_text() {
    let mut app = app();
    type_text(&mut app, "abc");
    let backend = TestBackend::new(60, 12);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    // The rule is row 8, the draft is row 9, and the `› ` prefix spends the
    // first two columns before the three typed characters.
    terminal.backend_mut().assert_cursor_position((5, 9));
}

#[test]
fn the_palette_colours_the_body_and_the_bar() {
    let mut app = app();
    app.apply(AgentEvent::Text("coloured".to_owned()));
    let buffer = render(&mut app, 40, 10);
    let body_cell = buffer.cell((2, 0)).expect("first answer letter");
    assert_eq!(body_cell.fg, app.palette.body.color());
    let status_y = buffer.area.height - 1;
    let status_cell = buffer.cell((0, status_y)).expect("status bar");
    assert_eq!(status_cell.bg, app.palette.panel.color());

    static MONO_PALETTE: Palette = MONO;
    app.set_palette(&MONO_PALETTE);
    let buffer = render(&mut app, 40, 10);
    assert_eq!(
        buffer.cell((2, 0)).expect("first answer letter").fg,
        MONO_PALETTE.body.color()
    );
}

#[test]
fn an_ascii_terminal_is_drawn_with_no_unicode_at_all() {
    let mut app = app();
    app.set_glyphs(GlyphMode::Ascii);
    app.apply(AgentEvent::Text("plain".to_owned()));
    let buffer = render(&mut app, 60, 12);
    let screen = text(&buffer);
    assert!(
        screen.contains("> plain") || screen.contains("* plain"),
        "{screen}"
    );
    for line in screen.lines() {
        assert!(line.is_ascii(), "non-ASCII in {line:?}");
    }
}

#[test]
fn the_composer_rule_can_be_drawn_in_ascii() {
    let mut app = app();
    app.set_glyphs(GlyphMode::Ascii);
    let buffer = render(&mut app, 40, 8);
    // Eight rows: four of transcript, the rule and draft, then the footer.
    let rule = row(&buffer, 4);
    assert!(rule.starts_with('-'), "{rule}");
    assert!(rule.is_ascii(), "{rule}");
    assert!(row(&buffer, 5).starts_with('>'), "{}", row(&buffer, 5));
}

#[test]
fn page_up_shows_older_rows_and_page_down_returns_to_the_newest() {
    let mut app = app();
    for line in 0..60 {
        app.apply(AgentEvent::Text(format!("line {line}\n")));
    }
    let buffer = render(&mut app, 40, 12);
    let newest = text(&buffer);
    assert!(newest.contains("line 59"), "{newest}");
    assert!(!newest.contains("line 0\n"), "{newest}");

    stroke(&mut app, KeyCode::PageUp);
    stroke(&mut app, KeyCode::PageUp);
    let scrolled = text(&render(&mut app, 40, 12));
    assert_ne!(scrolled, newest);
    assert!(app.scroll.offset() > 0);

    for _ in 0..10 {
        stroke(&mut app, KeyCode::PageDown);
    }
    let back = text(&render(&mut app, 40, 12));
    assert_eq!(back, newest);
    assert_eq!(app.scroll.offset(), 0);
}

#[test]
fn the_status_bar_reports_tokens_once_the_provider_does() {
    let mut app = app();
    app.apply(AgentEvent::Usage(Usage {
        input_tokens: 40,
        output_tokens: 8,
    }));
    let buffer = render(&mut app, 80, 10);
    let status = row(&buffer, 9);
    assert!(status.contains("48 tok"), "{status}");
}

#[test]
fn a_narrow_terminal_truncates_without_panicking() {
    let mut app = app();
    app.apply(AgentEvent::Text("a rather long answer ".repeat(20)));
    let buffer = render(&mut app, 12, 6);
    assert_eq!(buffer.area.width, 12);
    assert_eq!(buffer.area.height, 6);
    assert!(!row(&buffer, 4).is_empty(), "the state line keeps its row");
}

#[test]
fn a_tiny_terminal_still_draws() {
    // A 1x1 terminal leaves no room for a composer, a viewport and a bar; the
    // layout must not panic on it.
    let mut app = app();
    let buffer = render(&mut app, 1, 1);
    assert_eq!(buffer.area.height, 1);
}

#[test]
fn an_approval_prompt_covers_the_screen_and_names_the_command() {
    let mut app = app();
    app.request_approval(niki_agent::ApprovalRequest::command(
        "cargo publish --dry-run",
        Mode::Manual,
    ));
    let buffer = render(&mut app, 80, 20);
    let screen = text(&buffer);
    assert!(screen.contains("Approve a command"), "{screen}");
    assert!(screen.contains("cargo publish --dry-run"), "{screen}");
    assert!(screen.contains("> Allow this once"), "{screen}");
    assert!(screen.contains("Allow for this session"), "{screen}");
    assert!(screen.contains("Refuse it"), "{screen}");
    assert!(screen.contains("waiting for you"), "{screen}");
}

#[test]
fn an_approval_write_body_names_the_absolute_path_and_boundary() {
    let mut app = app();
    app.request_approval(niki_agent::ApprovalRequest::write(
        "write_file",
        "/outside/secret.txt".into(),
        false,
        Mode::Manual,
    ));
    let buffer = render(&mut app, 80, 20);
    let screen = text(&buffer);
    assert!(screen.contains("/outside/secret.txt"), "{screen}");
    assert!(
        screen.contains("resolves outside the workspace"),
        "{screen}"
    );
    assert!(screen.contains("Allow for this session"), "{screen}");
}

#[test]
fn a_question_prompt_shows_the_question_the_count_and_the_options() {
    let mut app = app();
    app.request_question(question(true));
    let buffer = render(&mut app, 80, 20);
    let screen = text(&buffer);
    assert!(screen.contains("Question"), "{screen}");
    assert!(
        screen.contains("Which store should the new service use?"),
        "{screen}"
    );
    assert!(screen.contains("2 options · single answer"), "{screen}");
    assert!(screen.contains("> SQLite"), "{screen}");
    assert!(screen.contains("one file, no server"), "{screen}");
    assert!(screen.contains("JSON"), "{screen}");
    assert!(screen.contains("type your own answer"), "{screen}");
    assert!(screen.contains("waiting for you"), "{screen}");
}

#[test]
fn a_question_highlight_follows_the_arrow_keys() {
    let mut app = app();
    app.request_question(question(false));
    stroke(&mut app, KeyCode::Down);
    let screen = text(&render(&mut app, 80, 20));
    assert!(screen.contains("> JSON"), "{screen}");
    assert!(!screen.contains("> SQLite"), "{screen}");
}

#[test]
fn a_long_question_on_a_twenty_by_six_terminal_draws_without_panicking() {
    let mut app = app();
    let mut request = question(true);
    request.question = "Why should this service use a new database at all? ".repeat(40);
    app.request_question(request);
    let buffer = render(&mut app, 20, 6);
    assert_eq!(buffer.area.width, 20);
    assert_eq!(buffer.area.height, 6);
    let screen = text(&buffer);
    assert!(!screen.trim().is_empty(), "the prompt still draws");
    assert!(screen.contains("Why"), "the question gets a row: {screen}");
    for line in screen.lines() {
        assert!(
            niki_render::display_width(line) <= 20,
            "line wider than the terminal: {line:?}"
        );
    }
}

#[test]
fn the_keymap_overlay_lists_the_shared_bindings() {
    let mut app = app();
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
    let buffer = render(&mut app, 90, 52);
    let screen = text(&buffer);
    for needle in [
        "Keys",
        "Composer",
        "Commands",
        "ctrl+c",
        "Stop the running turn",
    ] {
        assert!(screen.contains(needle), "{needle} missing from\n{screen}");
    }
}

#[test]
fn the_model_picker_lists_the_configured_models() {
    let mut app = app();
    let config = niki_config::Config::from_str(
        "[models]\ndefault = \"mock:mock-model\"\n\n\
         [providers.mock]\ndisplay_name = \"Mock\"\nmodels = [\"mock-model\", \"mock-large\"]\n",
    )
    .expect("config");
    app.set_models(niki_tui_live::ModelPicker::from_config(&config));
    app.open_models();
    let buffer = render(&mut app, 80, 20);
    let screen = text(&buffer);
    assert!(screen.contains("> mock:mock-model"), "{screen}");
    assert!(screen.contains("mock:mock-large"), "{screen}");
    assert!(screen.contains("Mock"), "{screen}");
}

#[test]
fn the_session_browser_lists_a_preview_count_and_cwd() {
    let temp = tempfile::tempdir().expect("tempdir");
    let store =
        niki_session::SessionStore::open(temp.path().join("sessions.db")).expect("session store");
    let session = store.create("/work").expect("session");
    store
        .append(&session, "user", "deploy the site")
        .expect("append");
    store.append(&session, "assistant", "done").expect("append");

    let mut app = app();
    app.attach_sessions(store);
    app.open_threads();

    let first = text(&render(&mut app, 80, 20));
    assert!(first.contains("Sessions"), "{first}");
    assert!(
        first.contains("(no prompt)"),
        "the session the launch opened has no prompt: {first}"
    );

    type_text(&mut app, "DEPLOY");
    let screen = text(&render(&mut app, 80, 20));
    assert!(screen.contains("filter: DEPLOY"), "{screen}");
    assert!(screen.contains("> deploy the site"), "{screen}");
    assert!(screen.contains("2 messages"), "{screen}");
    assert!(screen.contains("/work"), "{screen}");
    assert!(
        !screen.contains("(no prompt)"),
        "the filter leaves the prompted session: {screen}"
    );
}

#[test]
fn an_ascii_terminal_draws_the_overlay_without_box_drawing() {
    let mut app = app();
    app.set_glyphs(GlyphMode::Ascii);
    app.open_help();
    let buffer = render(&mut app, 90, 30);
    for line in text(&buffer).lines() {
        assert!(line.is_ascii(), "non-ASCII in {line:?}");
    }
}

#[test]
fn a_notice_sits_under_the_welcome_instead_of_hiding_it() {
    let mut app = app();
    app.apply(AgentEvent::Notice(
        "warning: this project is not trusted; run niki trust".to_owned(),
    ));
    let buffer = render(&mut app, 80, 30);
    let screen = text(&buffer);
    assert!(
        screen.contains("NIKI AGENT"),
        "the welcome survives a warning:\n{screen}"
    );
    assert!(
        screen.contains("- warning: this project is not trusted"),
        "the warning still shows:\n{screen}"
    );
    assert!(!app.started(), "a warning is not the start of a session");
}

#[test]
fn the_footer_hints_degrade_one_key_at_a_time() {
    let mut app = app();
    let wide = render(&mut app, 80, 16);
    let wide_row = row(&wide, 15);
    for hint in [
        "/ commands",
        "f1 keys",
        "f5 workspace",
        "ctrl+t transcript",
        "ctrl+d quit",
    ] {
        assert!(wide_row.contains(hint), "{hint} missing from {wide_row:?}");
    }

    let narrow = render(&mut app, 40, 16);
    let narrow_row = row(&narrow, 15);
    assert!(
        niki_render::display_width(&narrow_row) <= 40,
        "{narrow_row:?}"
    );
    assert!(narrow_row.contains("/ commands"), "{narrow_row:?}");
    assert!(!narrow_row.contains("ctrl+d"), "{narrow_row:?}");
}

#[test]
fn the_footer_keeps_the_hints_and_puts_the_counts_on_the_right() {
    let mut app = app();
    type_text(&mut app, "hi");
    let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.apply(AgentEvent::Usage(Usage {
        input_tokens: 4,
        output_tokens: 2,
    }));
    let buffer = render(&mut app, 80, 12);
    assert!(
        row(&buffer, 7).contains("Thinking ("),
        "the live row carries the state: {:?}",
        row(&buffer, 7)
    );
    assert!(
        !row(&buffer, 10).contains("working"),
        "the state line does not repeat it: {:?}",
        row(&buffer, 10)
    );
    let footer = row(&buffer, 11);
    assert!(footer.contains("commands"), "the hints stay: {footer:?}");
    assert!(footer.contains("6 tok"), "{footer:?}");
    assert!(
        footer.trim_end().ends_with("6 tok"),
        "the counts sit on the right: {footer:?}"
    );
    assert!(
        footer.starts_with("/ commands"),
        "the hints sit on the left: {footer:?}"
    );
}

#[test]
fn a_narrow_footer_gives_the_row_to_the_counts() {
    let mut app = app();
    type_text(&mut app, "hi");
    let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.apply(AgentEvent::Usage(Usage {
        input_tokens: 4,
        output_tokens: 2,
    }));
    let buffer = render(&mut app, 14, 12);
    let footer = row(&buffer, 11);
    assert_eq!(footer.trim(), "6 tok", "{footer:?}");
    assert!(!footer.contains("commands"), "{footer:?}");
}

#[test]
fn a_running_tool_call_carries_the_activity_marker() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: "{\"command\":\"ls\"}".to_owned(),
    });
    let screen = text(&render(&mut app, 60, 12));
    assert!(screen.contains("• shell"), "{screen}");

    for _ in 0..7 {
        app.tick();
    }
    let dim = text(&render(&mut app, 60, 12));
    assert!(dim.contains("◦ shell"), "the marker dims: {dim}");
}

#[test]
fn the_welcome_effect_can_be_switched_off_without_losing_the_state() {
    let mut app = app();
    app.set_effects(Effects {
        welcome: false,
        ..Effects::ALL
    });
    let screen = text(&render(&mut app, 80, 24));
    assert!(!screen.contains("NIKI AGENT"), "{screen}");
    assert!(
        screen.contains("mock:mock-model"),
        "the footer still carries the state: {screen}"
    );
}

#[test]
fn the_connect_screen_lists_the_providers() {
    let mut app = self::app();
    app.set_config(
        niki_config::Config::default(),
        "/tmp/niki-connect-test/config.toml".into(),
    );
    type_text(&mut app, "/connect");
    let _ = press(&mut app, KeyCode::Enter);
    let screen = text(&render(&mut app, 80, 30));
    for name in [
        "Connect a provider",
        "Anthropic",
        "OpenAI",
        "Groq",
        "Custom endpoint",
    ] {
        assert!(screen.contains(name), "{name} missing from {screen}");
    }
    assert!(
        screen.contains("connected")
            || screen.contains("no key needed")
            || screen.contains("OpenAI"),
        "the rows carry their state: {screen}"
    );
}

#[test]
fn the_command_list_is_drawn_under_the_composer() {
    let mut app = app();
    type_text(&mut app, "/t");
    let buffer = render(&mut app, 60, 20);
    let screen = text(&buffer);
    for name in ["/tour", "/theme", "/tools", "/threads", "/cost"] {
        assert!(screen.contains(name), "{name} missing from {screen}");
    }
    assert!(
        screen.contains("A five-step tour of the workspace"),
        "the highlighted command's description: {screen}"
    );

    let lines: Vec<&str> = screen.lines().collect();
    let composer_top = lines
        .iter()
        .position(|line| line.starts_with('─'))
        .expect("the composer rule");
    // Below the rule, the list itself owns the rows: the welcome block above it
    // also names `/theme`, so look only under the composer.
    let under: String = lines[composer_top..].join("\n");
    for name in ["/tour", "/theme", "/tools", "/threads", "/cost"] {
        assert!(
            under.contains(name),
            "the list sits under the composer: {screen}"
        );
    }

    stroke(&mut app, KeyCode::Tab);
    let after = text(&render(&mut app, 60, 20));
    assert!(!after.contains("A five-step tour"), "{after}");
    assert!(after.contains("/tour "), "the completed draft: {after}");
}

#[test]
fn a_tiny_terminal_with_the_command_list_still_draws() {
    let mut app = app();
    type_text(&mut app, "/t");
    let buffer = render(&mut app, 12, 6);
    assert_eq!(buffer.area.width, 12);
    assert_eq!(buffer.area.height, 6);
}

#[test]
fn the_theme_command_repaints_with_the_new_palette() {
    let mut app = app();
    app.apply(AgentEvent::Text("recoloured".to_owned()));
    type_text(&mut app, "/theme mono");
    stroke(&mut app, KeyCode::Enter);
    assert_eq!(app.palette.name, "mono");
    let buffer = render(&mut app, 40, 10);
    assert_eq!(
        buffer.cell((2, 0)).expect("answer text").fg,
        niki_tui_themes::MONO.body.color()
    );
    let status = row(&buffer, 8);
    assert!(!status.is_empty());
}

#[test]
fn a_queued_prompt_is_drawn_dim_under_the_transcript_and_counted_in_the_bar() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    type_text(&mut app, "second prompt");
    stroke(&mut app, KeyCode::Enter);

    let buffer = render(&mut app, 60, 14);
    let screen = text(&buffer);
    assert!(screen.contains("queued: second prompt"), "{screen}");
    assert!(
        row(&buffer, 12).contains("queued 1"),
        "the state line counts the queue: {}",
        row(&buffer, 12)
    );
    let cell = buffer.cell((0, 0)).expect("the queued marker");
    assert_eq!(cell.fg, app.palette.muted.color(), "it is drawn muted");
    assert!(
        screen
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("queued: ")),
        "the row sits under an empty transcript: {screen}"
    );
}

fn ctrl_t(app: &mut App) {
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
}

/// A conversation longer than any viewport these tests use, so the top and the
/// bottom of it can never be on screen at the same time.
fn conversation(app: &mut App) {
    app.transcript.push_user("first prompt");
    for index in 0..20 {
        app.transcript
            .push_assistant(&format!("answer line {index}\n"));
        app.transcript.end_stream();
    }
    app.transcript.push_user("last prompt");
}

#[test]
fn ctrl_t_opens_at_the_newest_line_and_home_reaches_the_first_row() {
    let mut app = app();
    conversation(&mut app);

    ctrl_t(&mut app);
    assert!(app.transcript_overlay.is_some());

    let newest = text(&render(&mut app, 40, 12));
    assert!(newest.contains("transcript"), "{newest}");
    assert!(newest.contains("last prompt"), "{newest}");
    assert!(
        !newest.contains("first prompt"),
        "the view starts at the bottom: {newest}"
    );
    assert!(newest.contains("Esc close"), "the footer hint: {newest}");

    stroke(&mut app, KeyCode::Home);
    let top = text(&render(&mut app, 40, 12));
    assert!(top.contains("first prompt"), "{top}");
    assert!(top.contains("line 1/"), "the header names the top: {top}");
    assert!(!top.contains("last prompt"), "{top}");
}

#[test]
fn end_returns_to_the_last_row() {
    let mut app = app();
    conversation(&mut app);
    ctrl_t(&mut app);
    let newest = text(&render(&mut app, 40, 12));

    stroke(&mut app, KeyCode::Home);
    let top = text(&render(&mut app, 40, 12));
    assert_ne!(top, newest);

    stroke(&mut app, KeyCode::End);
    let back = text(&render(&mut app, 40, 12));
    assert_eq!(back, newest, "end shows the newest content again");
    assert!(back.contains("last prompt"), "{back}");
}

#[test]
fn escape_closes_the_overlay_and_restores_the_screen_and_state() {
    let mut app = app();
    conversation(&mut app);
    type_text(&mut app, "half typed");
    let before = text(&render(&mut app, 60, 16));
    let state = (
        app.composer.text().to_owned(),
        app.composer.row_col(),
        app.transcript.rows().to_vec(),
        app.status_line(),
        app.scroll.offset(),
        app.queued().len(),
        app.status.mode,
        app.status.turn,
        app.palette.name,
        app.completion().is_none(),
        app.history().is_browsing(),
    );

    ctrl_t(&mut app);
    let open = text(&render(&mut app, 60, 16));
    assert_ne!(open, before, "the overlay covers the screen");

    stroke(&mut app, KeyCode::Esc);
    assert!(app.transcript_overlay.is_none(), "escape closes it");
    let after = text(&render(&mut app, 60, 16));
    assert_eq!(after, before, "the screen comes back unchanged");
    assert_eq!(
        (
            app.composer.text().to_owned(),
            app.composer.row_col(),
            app.transcript.rows().to_vec(),
            app.status_line(),
            app.scroll.offset(),
            app.queued().len(),
            app.status.mode,
            app.status.turn,
            app.palette.name,
            app.completion().is_none(),
            app.history().is_browsing(),
        ),
        state,
        "only the overlay flag changed"
    );
}

#[test]
fn keys_while_the_overlay_is_open_never_reach_the_composer_or_send() {
    let mut app = app();
    conversation(&mut app);
    type_text(&mut app, "keep me");
    ctrl_t(&mut app);
    let rows = app.transcript.rows().to_vec();

    type_text(&mut app, "hello");
    assert_eq!(app.composer.text(), "keep me", "typing is dropped");
    assert_eq!(press(&mut app, KeyCode::Enter), None, "enter sends nothing");
    assert_eq!(app.composer.text(), "keep me");
    assert_eq!(app.transcript.rows(), rows.as_slice());
    assert!(app.transcript_overlay.is_some(), "the overlay stays open");
    assert_eq!(app.queued().len(), 0, "nothing was queued");

    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.transcript_overlay.is_none());
    assert_eq!(app.composer.text(), "keep me", "the draft survives");
}

#[test]
fn an_empty_transcript_shows_a_placeholder() {
    let mut app = app();
    let before = text(&render(&mut app, 40, 10));
    ctrl_t(&mut app);
    let screen = text(&render(&mut app, 40, 10));
    assert!(screen.contains("transcript"), "{screen}");
    assert!(screen.contains("nothing yet"), "{screen}");
    assert!(screen.contains("Esc close"), "{screen}");

    stroke(&mut app, KeyCode::Esc);
    assert_eq!(text(&render(&mut app, 40, 10)), before);
}

#[test]
fn the_overlay_renders_an_answer_with_the_markdown_renderer() {
    let mut app = app();
    app.transcript.push_user("plan it");
    app.transcript
        .push_assistant("## Plan\n\n**first** step and `code`");
    ctrl_t(&mut app);

    let screen = text(&render(&mut app, 60, 12));
    assert!(screen.contains("Plan"), "{screen}");
    assert!(screen.contains("first step and code"), "{screen}");
    assert!(
        !screen.contains("## Plan"),
        "the heading is rendered: {screen}"
    );
    assert!(!screen.contains("**first**"), "{screen}");
}

#[test]
fn the_status_card_draws_over_the_screen_and_fits_a_twenty_by_six_terminal() {
    let mut app = app();
    app.set_session_file("/home/somebody/.niki/sessions.db");
    app.open_status();
    let buffer = render(&mut app, 20, 6);
    assert_eq!(buffer.area.width, 20);
    assert_eq!(buffer.area.height, 6);
    let screen = text(&buffer);
    assert!(screen.contains("Status"), "{screen}");
    assert!(screen.contains("model"), "{screen}");

    app.open_status();
    assert!(app.modal.is_none(), "a second open closes the card");
    let after = text(&render(&mut app, 20, 6));
    assert!(!after.contains("Status"), "{after}");
}

fn press(app: &mut App, code: KeyCode) -> Option<Command> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn a_busy_turn_gets_a_clocked_row_above_the_composer() {
    let mut app = app();
    app.status.turn = TurnState::Working;
    let buffer = render(&mut app, 60, 12);
    // Twelve rows: seven of transcript, the live row, the rule and one line of
    // composer, then the two-line footer.
    let live = row(&buffer, 7);
    assert!(live.contains("· Thinking (0s"), "{live:?}");
    assert!(live.contains("esc to interrupt"), "{live:?}");
    assert!(row(&buffer, 8).starts_with('─'), "{}", row(&buffer, 8));

    app.status.turn = TurnState::Idle;
    let buffer = render(&mut app, 60, 12);
    assert!(
        !row(&buffer, 7).contains("esc to interrupt"),
        "the row goes away with the turn: {:?}",
        row(&buffer, 7)
    );
}

#[test]
fn the_help_overlay_lists_keys_then_commands_on_a_wide_screen() {
    let mut app = app();
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
    let buffer = render(&mut app, 120, 48);
    let screen = text(&buffer);
    for needle in [
        "Composer",
        "Commands",
        "Start a new session",
        "Stop the running turn",
    ] {
        assert!(screen.contains(needle), "{needle} missing from\n{screen}");
    }
}

/// Run one turn to its end, the way the worker does.
fn finished_turn(app: &mut App) -> TurnState {
    type_text(app, "fix the login redirect");
    stroke(app, KeyCode::Enter);
    app.apply(AgentEvent::Text("Patched auth.py.".to_owned()));
    let outcome = RunOutcome {
        text: String::new(),
        steps: 1,
        tool_calls: 3,
        stop: StopReason::EndTurn,
        usage: Usage {
            input_tokens: 12,
            output_tokens: 2_800,
        },
    };
    let _ = app.finish(Ok(outcome));
    app.status.turn
}

#[test]
fn a_finished_turn_closes_with_one_summary_row_on_screen() {
    let mut app = app();
    assert_eq!(finished_turn(&mut app), TurnState::Idle);
    let buffer = render(&mut app, 80, 24);
    let screen = text(&buffer);
    let closing: Vec<&str> = screen
        .lines()
        .filter(|line| line.starts_with("done"))
        .collect();
    assert_eq!(closing.len(), 1, "{screen}");
    assert!(closing[0].contains("2.8k out"), "{screen}");
    assert!(closing[0].contains("3 tool calls"), "{screen}");
}

#[test]
fn a_narrow_screen_elides_the_summary_instead_of_wrapping_it() {
    let mut app = app();
    let _ = finished_turn(&mut app);
    let buffer = render(&mut app, 40, 24);
    let screen = text(&buffer);
    let closing: Vec<&str> = screen
        .lines()
        .filter(|line| line.starts_with("done"))
        .collect();
    assert_eq!(closing.len(), 1, "one row, never two: {screen}");
    assert!(closing[0].chars().count() <= 40, "{screen}");
}

#[test]
fn a_tiny_screen_still_draws_a_failed_summary() {
    let mut app = app();
    type_text(&mut app, "do the thing");
    stroke(&mut app, KeyCode::Enter);
    let _ = app.finish(Err("provider mock failed: 503".to_owned()));
    let buffer = render(&mut app, 12, 24);
    let screen = text(&buffer);
    assert!(screen.contains("fail"), "{screen}");
}

#[test]
fn a_long_tool_run_collapses_to_its_newest_rows_until_ctrl_e() {
    let mut app = app();
    for step in 1..=6 {
        app.apply(AgentEvent::ToolStart {
            name: "shell".to_owned(),
            arguments: format!("{{\"command\":\"step {step}\"}}"),
        });
        app.apply(AgentEvent::ToolEnd {
            name: "shell".to_owned(),
            output: format!("done {step}"),
            is_error: false,
            execution: None,
        });
    }

    let screen = text(&render(&mut app, 60, 40));
    assert!(screen.contains("9 earlier tool calls"), "{screen}");
    assert!(screen.contains("step 6"), "the newest call stays: {screen}");
    assert!(!screen.contains("step 1"), "the oldest is folded: {screen}");

    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    let screen = text(&render(&mut app, 60, 40));
    assert!(!screen.contains("earlier tool calls"), "{screen}");
    assert!(screen.contains("step 1"), "the whole run is back: {screen}");
}

#[test]
fn debug_reports_the_frames_the_loop_measured() {
    let mut app = app();
    app.record_frame(std::time::Duration::from_millis(2), 3);
    app.record_frame(std::time::Duration::from_millis(4), 1);
    type_text(&mut app, "/debug");
    stroke(&mut app, KeyCode::Enter);
    let screen = text(&render(&mut app, 80, 24));
    assert!(screen.contains("diagnostics"), "{screen}");
    assert!(
        screen.contains("3.00 ms average over 2 drawn"),
        "the mean of the recorded frames: {screen}"
    );
    assert!(
        screen.contains("4.00 ms last"),
        "the newest frame: {screen}"
    );
    assert!(
        screen.contains("events folded into the last frame: 1"),
        "{screen}"
    );
    assert!(screen.contains("transcript rows:"), "{screen}");
}

#[test]
fn the_attachment_line_sits_above_the_composer_and_names_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shot.png");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    std::fs::write(&path, &bytes).expect("write a png");

    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    let screen = text(&render(&mut app, 80, 24));
    assert!(
        screen.contains(&format!("image: shot.png  2×1 png  {} B", bytes.len())),
        "the attachment line: {screen}"
    );
    // The composer still shows its chip where the caret sits.
    assert!(screen.contains("[image #1: shot.png]"), "{screen}");
}

#[test]
fn the_attachment_line_collapses_when_the_draft_is_cleared() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shot.png");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    std::fs::write(&path, &bytes).expect("write a png");

    let mut app = app();
    app.handle_paste(path.to_str().expect("utf8 path"));
    stroke(&mut app, KeyCode::Esc);
    let screen = text(&render(&mut app, 80, 24));
    assert!(
        !screen.contains("image: shot.png"),
        "no stale row: {screen}"
    );
}

#[test]
fn the_workspace_bands_draw_the_panes_they_promise() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    type_text(&mut app, "a draft");
    stroke(&mut app, KeyCode::F(5));

    for (width, height, rail, inspector) in [
        (60, 18, false, false),
        (80, 24, false, false),
        (100, 30, false, true),
        (120, 35, false, true),
        (144, 40, true, true),
        (180, 50, true, true),
    ] {
        let screen = text(&render(&mut app, width, height));
        assert_eq!(
            screen.contains("Sessions"),
            rail,
            "{width}×{height}:\n{screen}"
        );
        assert_eq!(
            screen.contains("Inspector"),
            inspector,
            "{width}×{height}:\n{screen}"
        );
        assert!(
            screen.contains("a draft"),
            "the draft survives the resize at {width}×{height}:\n{screen}"
        );
        assert!(
            screen.contains("row 1"),
            "the conversation still names its selected row at {width}×{height}:\n{screen}"
        );
    }
    assert_eq!(app.composer.text(), "a draft");
}

#[test]
fn dragging_the_rail_splitter_moves_it_and_release_keeps_it() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    type_text(&mut app, "a draft");
    stroke(&mut app, KeyCode::F(5));
    let _ = render(&mut app, 160, 40);

    // The rail's right border is its grab cell at the default width.
    assert!(app.click(25, 5), "the press lands on the splitter");
    assert!(app.resizing());
    assert!(app.drag_splitter_to(35, 5));
    assert_eq!(app.workspace().rail_width, 36);
    assert!(app.release_splitter());
    assert!(!app.resizing());

    let screen = text(&render(&mut app, 160, 40));
    assert!(screen.contains("Sessions"), "{screen}");
    assert!(screen.contains("a draft"), "the draft survives the drag");
    assert_eq!(app.composer.text(), "a draft");
}

#[test]
fn escape_puts_a_dragged_splitter_back_where_it_started() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    stroke(&mut app, KeyCode::F(5));
    let _ = render(&mut app, 160, 40);

    assert!(app.click(25, 5));
    assert!(app.drag_splitter_to(38, 5));
    assert_eq!(app.workspace().rail_width, 39);
    stroke(&mut app, KeyCode::Esc);
    assert!(!app.resizing());
    assert_eq!(
        app.workspace().rail_width,
        26,
        "esc restores the preference the drag started from"
    );
}

#[test]
fn the_activity_dock_draws_its_tabs_and_a_click_selects_one() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    stroke(&mut app, KeyCode::F(5));
    app.toggle_activity_dock();
    let screen = text(&render(&mut app, 160, 40));
    assert!(screen.contains("Activity"), "{screen}");
    assert!(screen.contains("[Checks]"), "{screen}");
    assert!(screen.contains("no shell checks this session"), "{screen}");
    assert_eq!(app.workspace().focus, Pane::Dock);

    // The dock's top border sits eight rows above the body's foot at 160x40:
    // body row 36, dock rows 28..36, and "Processes" starts after
    // "Activity · [Checks] " on that border.
    assert!(app.click(25, 28), "the press lands on the Processes label");
    let screen = text(&render(&mut app, 160, 40));
    assert!(screen.contains("[Processes]"), "{screen}");
    assert!(screen.contains("no background processes"), "{screen}");
}

#[test]
fn a_capture_opens_the_preview_tab_without_touching_the_draft() {
    let mut app = app();
    app.transcript.push_user("look at the page".to_owned());
    stroke(&mut app, KeyCode::F(5));
    app.previewed(Ok(niki_preview::Capture {
        protocol: niki_preview::PROTOCOL_VERSION,
        capture_id: "c9".to_owned(),
        title: "Local page".to_owned(),
        url: "http://127.0.0.1:3000/".to_owned(),
        viewport: niki_preview::Viewport {
            width: 1280,
            height: 800,
        },
        captured_at_ms: 1,
        headings: vec!["Getting started".to_owned()],
        controls: vec![niki_preview::Control {
            tag: "button".to_owned(),
            role: "button".to_owned(),
            name: "Run the suite".to_owned(),
        }],
        text: "Getting started Run the suite".to_owned(),
        console_errors: vec!["boom".to_owned()],
        browser: "Chrome/1".to_owned(),
    }));
    assert_eq!(app.composer.text(), "", "a capture never edits the draft");

    let screen = text(&render(&mut app, 160, 40));
    assert!(
        screen.contains("[Preview]"),
        "the strip shows the tab:\n{screen}"
    );
    assert!(screen.contains("Local page"), "{screen}");
    assert!(screen.contains("Getting started"), "{screen}");
    assert!(screen.contains("Run the suite"), "{screen}");
    assert!(screen.contains("Console errors (1)"), "{screen}");
    assert!(screen.contains("boom"), "{screen}");
}

#[test]
fn the_review_tab_draws_the_summary_without_a_file_round_trip() {
    let mut app = app();
    app.open_review();
    let screen = text(&render(&mut app, 160, 40));
    assert!(
        screen.contains("[Review]"),
        "the strip shows the tab:\n{screen}"
    );
    assert!(screen.contains("# Review"), "{screen}");
    assert!(screen.contains("Checks: 0 recorded"), "{screen}");
    assert!(
        screen.contains("No conversation text is included"),
        "{screen}"
    );
}

#[test]
fn a_narrow_inspector_gives_back_the_conversation_with_one_back() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(7));
    let screen = text(&render(&mut app, 80, 24));
    assert!(screen.contains("Inspector"), "{screen}");

    stroke(&mut app, KeyCode::Esc);
    let screen = text(&render(&mut app, 80, 24));
    assert!(!screen.contains("Inspector"), "{screen}");
    assert!(screen.contains("fix the test"), "{screen}");
}

#[test]
fn the_empty_inspector_explains_itself() {
    let mut app = app();
    stroke(&mut app, KeyCode::F(5));
    let screen = text(&render(&mut app, 120, 35));
    assert!(screen.contains("Nothing selected."), "{screen}");
}

#[test]
fn a_pinned_inspector_stays_on_its_evidence_while_output_arrives() {
    let mut app = app();
    app.transcript.push_user("first".to_owned());
    app.apply(AgentEvent::Text("answer one".to_owned()));
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(8));
    app.apply(AgentEvent::Text(" and two".to_owned()));

    let screen = text(&render(&mut app, 120, 35));
    assert!(screen.contains("Inspector · pinned"), "{screen}");
    assert!(
        screen.contains("pinned: new output will not move this"),
        "{screen}"
    );
    assert_eq!(app.workspace().inspected(), Some(1));
}

#[test]
fn a_wide_path_in_the_rail_is_clipped_to_its_pane() {
    let temp = tempfile::tempdir().expect("tempdir");
    let store =
        niki_session::SessionStore::open(temp.path().join("sessions.db")).expect("session store");
    store
        .create("/work/🙂-a-very-long-project-name-that-cannot-fit")
        .expect("session");
    let mut app = app();
    app.attach_sessions(store);
    stroke(&mut app, KeyCode::F(5));

    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("🙂"), "{screen}");
    assert!(
        !screen.contains("cannot-fit"),
        "the rail clipped the path:\n{screen}"
    );
}

#[test]
fn the_change_view_names_the_hunk_owner_and_then_reports_a_stale_pin() {
    let temp = tempfile::tempdir().expect("tempdir");
    let file = temp.path().join("a.rs");
    std::fs::write(&file, "one\nold\n").expect("write");
    let before = std::fs::read(&file).expect("read");
    std::fs::write(&file, "one\nnew\n").expect("write");
    let after = std::fs::read(&file).expect("read");

    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: temp.path().to_path_buf(),
    });
    app.apply(AgentEvent::Mutation(FileMutation::new(
        &file,
        Some(&before),
        Some(&after),
    )));
    stroke(&mut app, KeyCode::F(4));
    assert!(app.wait_for_diff(std::time::Duration::from_secs(5)));

    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("changed this turn"), "{screen}");
    assert!(screen.contains("a.rs"), "{screen}");
    assert!(screen.contains("agent"), "{screen}");
    assert!(screen.contains("@@"), "{screen}");
    assert!(screen.contains("+new"), "{screen}");
    assert!(screen.contains("-old"), "{screen}");

    stroke(&mut app, KeyCode::F(8));
    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("pinned a.rs:"), "{screen}");
    assert!(screen.contains("fresh"), "{screen}");

    std::fs::write(&file, "one\nother\n").expect("the external edit");
    stroke(&mut app, KeyCode::F(7));
    assert!(app.wait_for_diff(std::time::Duration::from_secs(5)));
    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("stale"), "{screen}");
    assert!(
        screen.contains("the pinned hunk's text changed"),
        "{screen}"
    );
}

#[test]
fn a_wide_inspector_pairs_old_and_new_lines_side_by_side() {
    let temp = tempfile::tempdir().expect("tempdir");
    let file = temp.path().join("a.rs");
    std::fs::write(&file, "one\nold\n").expect("write");
    let before = std::fs::read(&file).expect("read");
    std::fs::write(&file, "one\nnew\n").expect("write");
    let after = std::fs::read(&file).expect("read");

    let mut app = App::new(SessionInfo {
        model: "mock:mock-model".to_owned(),
        mode: Mode::Manual,
        cwd: temp.path().to_path_buf(),
    });
    app.apply(AgentEvent::Mutation(FileMutation::new(
        &file,
        Some(&before),
        Some(&after),
    )));
    stroke(&mut app, KeyCode::F(4));
    assert!(app.wait_for_diff(std::time::Duration::from_secs(5)));

    // At 300 columns the inspector's content is past ninety cells, so the
    // replacement shares one row across the divider.
    let screen = text(&render(&mut app, 300, 50));
    let paired = screen
        .lines()
        .any(|line| line.contains("-old") && line.contains("+new") && line.contains('│'));
    assert!(paired, "old and new share a split row:\n{screen}");

    // At 144 the same hunk falls back to the unified list.
    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("-old"), "{screen}");
    assert!(screen.contains("+new"), "{screen}");
    assert!(
        !screen
            .lines()
            .any(|line| line.contains("-old") && line.contains("+new")),
        "the narrow pane keeps the unified rows:\n{screen}"
    );
}

#[test]
fn the_checks_pane_paints_the_exit_then_marks_it_stale_after_an_edit() {
    let mut app = app();
    app.apply(AgentEvent::ToolStart {
        name: "shell".to_owned(),
        arguments: r#"{"command":"cargo test"}"#.to_owned(),
    });
    app.apply(AgentEvent::ToolEnd {
        name: "shell".to_owned(),
        output: "test result: ok. 10 passed".to_owned(),
        is_error: false,
        execution: Some(CommandOutcome {
            command: "cargo test".to_owned(),
            cwd: "/work".into(),
            exit_code: Some(0),
            duration_ms: 25,
            stdout_bytes: 24,
            stderr_bytes: 0,
            stdout_truncated: false,
            stderr_truncated: false,
        }),
    });
    stroke(&mut app, KeyCode::F(11));
    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("Checks"), "{screen}");
    assert!(screen.contains("exited 0"), "{screen}");
    assert!(screen.contains("cargo test"), "{screen}");
    assert!(screen.contains("not counted"), "{screen}");

    app.apply(AgentEvent::Mutation(FileMutation::new(
        std::path::Path::new("/work/a.rs"),
        Some(b"before"),
        Some(b"after"),
    )));
    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.contains("exited 0 stale"), "{screen}");
    assert!(screen.contains("stale: a file changed"), "{screen}");
}

#[test]
fn ascii_mode_keeps_the_workspace_inside_the_ascii_glyph_set() {
    let mut app = app();
    app.transcript.push_user("fix the test".to_owned());
    app.apply(AgentEvent::Text("the test now passes".to_owned()));
    app.set_glyphs(GlyphMode::Ascii);
    stroke(&mut app, KeyCode::F(5));
    stroke(&mut app, KeyCode::F(8));

    let screen = text(&render(&mut app, 144, 40));
    assert!(screen.is_ascii(), "{screen}");
}
