<!--
  Mirrored from CHANGELOG.md by docs-site/scripts/sync-docs.mjs.
  Do not edit this copy: edit the source file and run `npm run sync`.
  source-sha256: da4c3b957ce2a6d7b2b72c4c2684fbd64f6be377df18133a69e0a348f88958f6
-->
# Changelog

All notable changes to Niki Agent are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions use
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

The product is a single Rust binary, distributed as one archive per platform.

## [2.11.0-beta.2] - 2026-12-27

### Added

- Reasoning effort is a first-class setting. `[models].effort` sets a default,
  `--effort` overrides it for one run, and `/effort [low|medium|high|default]`
  changes the running session (no argument reports the level). The level
  travels on `AgentConfig` to every main, delegated, planner and ACP turn;
  OpenAI-compatible requests carry `"reasoning_effort"` and Anthropic requests
  carry `"output_config": {"effort": …}` only when set, so default requests
  keep their exact wire shape. The footer shows `effort high` after the mode
  when set, the `/status` card carries an `effort` row, and `/effort` completes
  its levels in the composer.
- The busy row narrates the running turn. A mirrored 10-frame star glyph
  (`. : + x X * X x + :` in ASCII) sits beside a short live phrase: `Thinking`
  grows to `Thinking harder` after 12 seconds and `Taking longer` after 30,
  while tool and stream events replace it with the concrete action
  (`Reading app.rs`, `Running tests`, `Writing response`, `Retrying request`).
  Reduced motion and the `progress` effect hold a static star; phrases never
  echo tool arguments. The `[status_line]` JSON also carries `effort` when a
  level is set.
- Goal checks report evidence. `/goal` and `/duo` goals now accept only a
  strict final `unmet:` report for the current revision: a bare marker,
  unknown or duplicate criterion ids, quoted earlier markers and stale replies
  cannot close a goal. A fresh local check after the last edit can verify the
  goal; a failed or stale check overrides `unmet: none` and stays visible in
  the turn recap. `/goal` shows whether the current state is verified by a
  check, reported by the model only, or resting on failed or stale evidence,
  and the settled goal event records the evidence. Repeated non-progress stops
  after two turns, failures stop after two consecutive turns, an incomplete
  turn gets one retry, and every goal stops at twelve turns.
- Goals keep identity and recover visibly. Each goal gets a unique id and
  revision; requests, events and settlements are tied to both, so a late
  reply from an earlier goal cannot change the next one. Before every paid
  goal turn the store reserves tokens and records the request atomically; if
  the reservation cannot be saved, the dispatch is refused with a visible
  notice and no request is sent. Reopening a session recovers an interrupted
  goal without restarting paid work, keeps manual planner sleep and a pinned
  Manual mode, and marks legacy mixed history as uncertain instead of
  guessing.
- The composer shows its active recipient. `Alt+X`, the `target` palette
  action and `/duo target coder|planner` switch between the coder and planner
  drafts without losing text or cursor position; an `@planner` or `@coder`
  prefix is parsed once at send time and inline email addresses stay plain
  text. Sending to the unavailable planner lane keeps the draft and answers
  with a notice.
- Unknown delivery is surfaced instead of replayed. When the provider fails
  or drops after a local tool effect, the turn records one `UnknownDelivery`
  event with the step and tool-call counts, reports it in the transcript and
  session journal, and never repeats the effect blindly. Provider streams that
  end without a finish reason, or return an empty body, are errors rather than
  empty completed turns.
- Credentials are redacted from failures and exports: registered provider
  secret values are replaced with `[redacted]` in error messages, reviews,
  diagnostics, terminal output and session exports. Single-writer fairness is
  preserved across roots: cancelled queued writers settle instead of staying
  stuck, and a different-root worker can advance while one root serializes
  its writers.
- The live Duo planner worker. With `[duo].enabled = true`, `/duo <outcome>`
  starts a separate, read-only planner worker beside the coder, with its own
  model, history and evidence-only tool registry; every other tool is refused
  by name at dispatch. Planner findings and proposals travel as typed peer
  events delivered once per event id, decisions publish before the step that
  depends on them, authority decisions wait for an answer, the planner sleeps
  after two empty turns and wakes once on fresh evidence, and a manual sleep
  persists across restarts. `/duo pause`, `/duo resume`, `/duo recap` and
  `/duo answer <id>` work on the live pair; `@planner` messages route to the
  worker or keep their draft with a notice, never to the coder.
- One shared token admission ledger for Duo. Coder, planner, retries and
  router calls reserve estimated input plus maximum output before every
  provider request and settle reported usage afterwards; requests stop at the
  total or planner ceiling, the verification reserve is reachable only by a
  verification role, missing usage keeps its full reservation as conservative
  spend, and the recap shows the uncertainty.
- The optional `[duo.decision]` router is called from the turn loop. Disabled
  by default it makes zero helper calls; enabled with a validated model it
  routes bounded low-risk judgments such as deduplicating planner findings
  through the stateless, validated, cached router, charges the call once
  against the shared allowance, and falls back on refusal, invalid output,
  timeout or repeated failure without changing permissions.
- Provider streams bound inactivity and parse every tool-call chunk. A
  response stream that stops sending chunks fails at the inactivity deadline
  instead of hanging, and one frame carrying several `tool_calls` entries
  reconstructs every call once.
- Slow MCP startup no longer holds local work: servers connect in the
  background per server with their configured timeout, local tools and turns
  start immediately, a broken server becomes a warning, and cancelling a slow
  MCP call returns promptly.
- `/steer <text>` is the documented keyboard fallback for steering a running
  turn when the terminal consumes `Alt+Enter` or `Ctrl+Enter`; `/steer
  @planner <text>` steers the planner lane when it is awake. The composer
  edits, deletes and places its cursor by grapheme and terminal-cell width, so
  wide and combining input keeps its cursor aligned.

### Fixed

- Project policy is reconciled when a session is resumed, forked or loaded
  over ACP: a project cap or `read_only` restriction tightened while
  disconnected wins over a saved pin, and elevation above it is refused.
  Restoring a session rooted elsewhere is refused, and stale queued intent
  from the previous view is dropped.
- Pending steering, session restrictions and the single-effect guarantee
  survive a mid-turn context compaction.
- `/duo` status only reports work from real telemetry: before a goal it says
  the planner is unavailable, and with a goal but no worker it says the live
  worker is off rather than claiming activity. `/duo pause` and `/duo resume`
  act on the live planner when `[duo].enabled = true` and explain otherwise.
  README, keymap, UI and Duo documentation describe the guarded-Auto default,
  recipient switching, goal evidence, and the opt-in live planner worker and
  bounded decision router.

- The restricted profile now fails closed everywhere: a missing `bwrap`, and
  any non-Linux host, refuses the command with a message naming the missing
  capability instead of building a host command. The containment test checks
  real confinement under bubblewrap (outside write, host loopback listener,
  secret environment variables, fake-home credential files, spawned
  descendant) and fails rather than skips when `NIKI_REQUIRE_SANDBOX=1` is set.
  A dedicated Linux CI job installs bubblewrap, verifies the capability before
  any test runs, and runs that test with the requirement set plus the preview
  browser tests with Chromium's own sandbox; the release verify gate does the
  same.
- An SSE stream that sends `[DONE]` without ever reporting a finish reason is
  now a stream error with the partial text preserved, matching the documented
  rule that a stream ending without a finish reason is not a completed turn.
- The full-screen transcript no longer leaves off the last character of a
  streamed answer when the final text delta and a new row (such as the closing
  summary) arrive in the same frame; the transcript cache refreshes the
  previously streaming row, including its wrapped line count, before counting
  appended rows.

### Security

- Guarded Auto no longer runs classified local `cargo` checks unattended from
  command syntax alone. A build or test executes the workspace's own code, so
  Auto now asks unless the workspace is trusted (`niki trust`) or the shell
  runs inside the Linux restricted sandbox with bubblewrap available. Manual
  keeps asking regardless of the gate, YOLO is unchanged, an explicit
  allow-list entry still permits the exact command, headless refuses with a
  `blocked_actions` entry naming the reason, and the TUI approval prompt says
  why Auto asked. A `!` line runs on the host outside the sandbox, so only
  trust opens the gate for it.
- `credentials.toml` is now replaced atomically by a freshly created owner-only
  file: mode `0600` on Unix (including when a pre-existing file was
  group- or world-readable) and an owner-only ACL for the current user on
  Windows. A symbolic link or reparse point in its place is refused on load and
  write, concurrent `/connect` saves serialize on a lock file so no provider
  key is lost, and stale temporary files are cleaned up. A key stored by
  `/connect` during a session is registered for redaction immediately. The
  `git` and browser-probe children that previously inherited the full
  environment now strip credential-shaped variables like every other child.
- Child processes strip a wider set of credential-shaped environment names:
  in addition to `*_API_KEY`, `*_TOKEN` and `*_SECRET`, names ending in
  `*_KEY`, `*_KEY_ID`, `*_PASSWORD`, `*_PASSWD`, `*_CREDENTIAL` or
  `*_CREDENTIALS` are removed (ASCII case-insensitive), so variables such as
  `AWS_SECRET_ACCESS_KEY`, `AWS_ACCESS_KEY_ID` and `DB_PASSWORD` no longer
  reach shells, hooks, MCP servers or other children. The same names are
  registered for output redaction. `[execution].env_keep` still forwards an
  exact name on purpose.
- Headless `-n` text output strips control characters and invisible
  direction/tag characters from model answers before writing them to stdout,
  matching the full-screen renderer, so model output cannot send terminal
  escape sequences to the user's terminal. JSON and JSONL output keep escaping
  them as JSON.

## [2.11.0-beta.1] - 2026-12-16

### Added

- Guarded Auto is now the default approval mode across the headless run, the
  full-screen app and ACP. Auto allows workspace file edits and simple
  classified local `cargo` checks (`test`, `fmt`, `check`, `clippy`, `build`
  with safe flags — never shell operators, quotes, manifest overrides or
  environment assignments) and asks for everything else; an unknown `--mode`
  is now a visible error. One effective-policy resolver with provenance
  combines the built-in default, explicit user pins, configured
  `[permissions].mode`, workspace `.niki/permissions.toml` (`mode`,
  `read_only`) and `--read-only`/restricted execution. Configured and project
  layers are caps that can only narrow, a malformed project file warns and
  caps the session at Manual, and model assessments can only narrow behavior or
  request review. New sessions show a one-time migration notice, the status bar
  keeps the effective mode visible, `/manual` overrides at any time, and a
  pinned mode is saved with the session view and restored on resume under any
  cap. ACP sessions start from the resolved default, accept narrowing `mode`
  and `readOnly` fields, and reject elevation past a configured or project cap.
  Headless runs report consent that cannot be collected as structured data:
  `blocked_actions` in `--output-format json`, `blocked_action` events in
  `jsonl`, and `mode` in the JSON object. Read-only and restricted-execution
  restrictions are retained.
- Optional decision models: `[duo.decision]` configures a small,
  stateless, tool-free model that either peer can ask for a bounded routine
  judgment (deduplicating suggestions, ranking evidence, classifying a
  question or routing a finding). The router sends only sanitized
  candidate, label and evidence ids, validates every structured reply
  against the request — rejecting unknown ids, ungrounded evidence, extra
  instructions, stale revisions and oversized output — caches by task,
  input digest, model and policy revision, charges calls to the initiating
  role inside its own allowance, never routes authorization decisions, and
  returns control to the peer on abstention, invalid output, timeout or two
  consecutive failures. It is disabled by default; with routing off both
  agents work with the ordinary configured model alone. The app validates this
  block at startup; the turn-loop call site arrives with the second worker.
- The Duo terminal: `@planner` and `@coder` address either lane from the
  composer, each target keeps its own draft and cursor across switches and
  resizes, and a handoff line records the newest update. `/duo <outcome>`
  starts a goal with the planner lane enabled behind an explicit experimental
  warning naming the allowance and that online research stays off; `/duo` shows
  status, `/duo sleep`, `/duo wake`, `/duo stop` and `/duo solo` control the
  planner lane, whose decision history survives sleep and resume. Sending to the
  planner while it is not running answers with a notice instead of steering the
  Coder. The live second worker that runs planner turns is the next step; this
  beta ships the control surface and planning state machine.
- The Duo planning half: a decision policy, a restricted planner role and
  typed peer messages. Decisions are classified (routine, meaningful,
  architecture, authority) and carry an authorized default; on silence a
  reversible class applies its default and records the choice as
  `auto_default`, while an authority class never executes without a real
  answer — a notice with rationale and change window publishes before the
  first affected commitment. The planner role is read-only by
  construction: its registry is the evidence tools only, every mutating,
  shell, delegation and web tool is refused by name at dispatch, and the
  role cannot be widened by model output or session state. Peer messages
  travel as typed, attributed envelopes (work proposals, asks, replies,
  decision notices, evidence deltas) delivered once per event id and
  rendered at the recipient's next request boundary as a marked block —
  never as a user turn. The planner sleeps when nothing useful is left
  (two idle turns stop a line), a manual sleep persists until an explicit
  wake, and a sleeping lane makes zero model calls. All of it is exercised
  without a provider against scripted fixtures.
- `/goal <outcome>` runs a bounded goal inside the session. Lines shaped
  `C1: what must be true` under the outcome are its criteria; the turn
  report ends each turn with an `unmet:` line, and the session keeps
  working through the criteria on its own — the next turn starts itself
  from a fresh continuation prompt until every criterion holds with
  evidence, two failed turns in a row stop the loop, and a cancel stops
  the goal for good. `/goal` alone shows the criteria and what is still
  unmet; `/goal stop` closes the goal. The record persists in the session
  store alongside the transcript, so a restart can read the active goal
  and its event log back. This is the Solo half of the Duo plan's goal
  record; the second lane arrives later.
- Resizable workspace panes and an activity dock. The rail, inspector and
  dock boundaries drag with the pointer and resize from the keyboard
  (`F2`/`Alt+R`, arrows to move, `Enter` to keep, `Esc` to put the starting
  sizes back); the sizes are preferences a narrow terminal clamps without
  forgetting, and they are saved with the session view. The palette's `dock`
  action opens a bottom dock with Checks, Processes and Activity tabs over
  the same records the inspector panes use, and its `rail` action folds the
  sessions rail. Clicking a pane focuses it and clicking a dock tab selects
  it.
- Inspector tabs, document refresh and search, a preview tab, split diffs
  and a files rail. The inspector strip holds Evidence, Changes, Checks and
  Processes beside every open document (up to twenty-four tabs) and a page
  capture's Preview tab; switching keeps each tab's cursor, scroll and
  search, and a closed document reopens where it was. Documents reload
  through the workspace boundary with `refresh-file` and search in place
  with `file-search`. A ninety-cell inspector pairs old and new diff lines
  side by side, falling back to unified below that. `rail-files` lists the
  workspace index in the rail and `rail-filter` narrows it or the sessions.
  `[ui.workspace]` sets the starting layout in `config.toml`.
- Concurrent sessions. `/side` opens an independent session beside the
  current one (empty, from the selected evidence, or as a snapshot) with its
  own view, draft, history and worker; `/resume` switches between live
  sessions without stopping any turn, inactive output applies to its own
  view, and approvals wait in the session that asked to be answered there
  exactly once. At most `max_live_sessions` run at once, and two
  write-capable sessions on the same root take turns instead of writing at
  the same time.
- Document tabs load asynchronously: opening or refreshing a file runs on a
  background thread behind the tab's `loading…` placeholder, a newer open
  of the same path supersedes the older read, and the showing document is
  stat-checked about once a second for external edits.
- Clicking a path in the transcript (`src/a.rs`, `src/a.rs:42`,
  `src/a.rs:42:7`, `src/a.rs#L42`) opens that workspace file in a file
  inspector beside the chat, scrolled to the line and with it marked.
  `/open <path[:line]>` opens the same pane from the keyboard. On a body 100
  columns wide or more the file takes half of it; below that it replaces the
  conversation until `Esc`. The arrows, `PageUp`/`PageDown` and the wheel over
  the pane scroll it. Files outside the workspace, binary files and directories
  show why instead of contents.
- `recall`. Messages a compaction folds and tool output the shrink clears are
  kept in an in-memory archive for the session instead of being dropped. Once
  anything is archived the model gets a read-only `recall` tool that searches
  the archive by words or reopens one entry in full, and a cleared tool result
  names the id that brings it back. The archive survives a model switch and
  holds up to 8 MiB.
- `niki mcp add`, `niki mcp list` and `niki mcp remove` manage
  `[mcp_servers.<name>]` from the command line. `add --url` writes a
  streamable HTTP server with `--header`s; `add -- <command> [args]` writes a
  stdio server with `--env` and `--cwd`. The edit keeps the file's comments and
  order, is checked to parse before it is written, refuses an existing name
  without `--force`, and warns when a header value is a literal secret rather
  than `${VAR}`. `list` never prints header or environment values.
- Skills are also read from `<workspace>/.agents/skills` (after `.niki/skills`,
  under the same trust gate) and from `~/.agents/skills` (after
  `~/.niki/skills`, unless `NIKI_HOME` selects a profile).
- Typing an argument after `/model`, `/theme`, `/takes` or `/stop` lists the
  values it takes: configured models, palettes, the `/takes` verbs and running
  background processes. `Tab` takes the highlighted value.
- Hooks can tell a delegated child agent from the session's own. A call a
  `task` or `tasks` child makes carries `agent_id` (`task-<call id>`, or
  `tasks-<call id>-<n>`) and `parent_tool_use_id`, the id of the call that
  started the child.

### Changed

- `Enter` with the command list open runs what you typed. A full command name
  or alias, such as `/q`, runs as typed even when the list ranks another row
  first; the highlighted row runs only after you move the highlight with
  `Up`/`Down`, or when the typed word is a fragment like `/con` that names no
  command. Typing after moving the highlight gives the draft its say again.
- Compaction writes handoff notes under fixed headings (Goal, Done, Decisions,
  Files, Open, Next) and keeps exact paths, commands and errors. A later
  compaction carries the notes forward instead of summarising a summary, and
  the notes end by pointing at `recall`.
- A provider's refusal of a request as too long now teaches the session the
  window that provider enforces: the number its message states, or the refused
  prompt's size when it states none. The window only goes down, is named in a
  `context:` notice, and later requests are shrunk against it before they are
  sent, so a cap below the published figure costs one refusal instead of one
  per long turn.
- Dependencies are reviewed on a schedule, not only in pull requests.
  Dependabot now watches the Rust workspace weekly (grouped compatible
  updates, `dependencies` label) beside the npm ecosystems, and a new
  `Dependency review` workflow re-runs the `cargo deny` advisory check every
  Monday morning: a fetch failure or a found advisory fails the run
  (`db-unreachable-or-advisories-found` in the summary), so a green scheduled
  run always means the check passed against a fetched database. A note in
  `rust/deny.toml` records the disposition process — every advisory row gets
  an owner and a review date, is fixed or granted a time-limited exception,
  and an unresolved advisory blocks a release. Both sites record their
  expected package manager (`packageManager`) so a checkout uses the same
  toolchain the gates do.
- The release signal matches the shipped platforms. The CI `platforms` job
  (macOS and Windows clippy + tests) is required in the aggregate instead of
  advisory, every released archive now proves one real headless turn from the
  installed binary (Windows and macOS x86_64 included, start-up-only before),
  and CI plus the release `verify` job check the declared minimum toolchain
  (1.89, read from `rust/Cargo.toml`) against the lockfile beside stable.
  Workflow helper tests pin the required behavior and the publish job's
  fail-on-failed-platform.
- Permissions have one tested meaning across entry points. A capability
  matrix in the policy crate states, per action class (reads, edits,
  commands, network, integrations, questions), what each approval mode and
  `--read-only` grant; the turn loop derives both tool discovery and the
  invocation gate from it, so a tool the policy refuses (`--read-only`'s
  file mutators) is not advertised to the model and cannot run. The
  full-screen status card shows the row, and `niki -n --output-format json`
  reports a `capabilities` object; restrictions survive model switches,
  forks and resume because every rebuild re-applies the same session parts.

### Fixed

- Child processes no longer inherit provider credentials. Every program Niki
  starts — the shell tool, hooks, the `!` shell, the status line, the editor,
  clipboard readers, MCP stdio servers, `/preview`'s browser and take
  children — is stripped of provider key variables and credential-shaped
  names (`*_API_KEY`, `*_TOKEN`, `*_SECRET`), on the host profile and inside
  the restricted sandbox alike. `[execution].env_keep` in `config.toml`
  forwards a named variable on purpose, and `niki doctor` still prints only
  credential names, never values.
- A worker thread that exits without finishing its turn is no longer a silent
  void. Submitting a prompt to a dead worker now reports "the worker stopped;
  this prompt was not sent" instead of dropping or queueing it, and a session
  whose worker died mid-turn is freed on the next drain with its turn closed
  as failed, instead of staying busy forever and holding the workspace's
  writer permit.
- Queued same-root writers no longer stall each other. A submission made
  while another session in the same workspace was writing was marked busy
  before it was held, so two waiting sessions each saw the other as the
  running writer and neither ever started. Queued work now waits in a FIFO
  queue without holding the writer permit, the permit moves to the next
  submission when the running turn ends, and a session with a running
  background process holds the workspace for the process's lifetime.
- Cancelling a session retracts its queued submissions. A held prompt used to
  dispatch anyway once the writer it waited for finished, running work the
  person had already given up on.
- A turn save is now all-or-nothing. The session store commits a turn's
  transcript rows and the resume snapshot in one transaction
  (`SessionStore::append_turn`): a save that fails midway leaves no rows, so a
  partial transcript can no longer look like a complete turn on reopen, and a
  retry after the fault is cleared writes the record once instead of
  duplicating it. The turn stays marked unsaved on screen, with the draft and
  transcript untouched.
- A turn stopped by its step or output limit now closes as `incomplete`
  everywhere: the terminal's closing line and title, the session journal
  (`step_limit`/`max_tokens` instead of `end_turn`), the rail, and the
  headless exit codes already used. A turn that ran out of steps or tokens
  keeps its queued prompts instead of starting the next one, and the composer
  draft stays for you to send. One shared stop classification
  (`StopReason::kind`, `StopKind`) now feeds the terminal, the journal, the
  JSON/JSONL output, the notify hook, delegated agents and editors, so every
  surface names the same reason the loop reported.
- A `task` or `tasks` child's hooks now receive the session's `session_id`;
  they were sent without one.
- Resuming a saved session now rebuilds it through one restore operation
  (`App::restore_stored`), the way `/resume` and a seeded side session both
  use. The full reset list applies — unfinished-turn warning, workspace view
  restore and resume notice included — so a session opened as a side view or
  from the palette reads the same warnings and carries the same replay report
  (`rows applied`, `images the store could not find`) as a resume from the
  rail, instead of a shorter path that silently skipped them.
- A document load that lands while the event loop idles now wakes the loop
  within two seconds instead of waiting for a keypress. The idle wait
  decision (`busy`, pending diff, loading document, status script) lives in
  one tested function, and a load in flight polls on its own 100 ms clock.
- A check's evidence now binds to the tree it ran against. Every shell check
  records a digest of `git HEAD` and `git status` beside the edit serial, so
  an external edit or a branch switch — which no edit serial sees — marks the
  check stale in the checks pane (a red header asks for a rerun before the
  result is trusted), in the detail line, and in the review summary's count.
  A check whose working directory is outside a repository records no digest
  and reads `unverified`: nothing can compare its inputs, so a bare exit is
  never claimed as proof. The digest is probed when a check records and
  refreshed by the run loop at most once a second; a frame never runs `git`.
- `/debug` now shows where a turn's wall time went: total, provider first
  output, shell process time over the turn's calls, and the session-store
  commit — every number a clock the loop or the worker already kept, with
  queue depth, document loads in flight and peak resident memory (Linux
  `VmHWM`; "unknown" elsewhere). No conversation content is recorded; the
  counters live in the screen's memory and print only when you run
  `/debug`.

## [2.10.0] - 2026-12-02

### Added

- Quitting the app leaves a plain copy of the conversation in the terminal's
  scrollback: prompts and answers in full, one line per tool call and result,
  and the `/resume` line for a saved session. `NIKI_EXIT_TRANSCRIPT=0` turns
  it off.
- Takes. `/takes <prompt>` (or `/takes 3 <prompt>`) runs the prompt two or
  three times as separate headless runs, each in its own git worktree started
  from the current working tree, uncommitted and untracked files included.
  Each finished take reports its result, files and lines changed, steps and
  tool calls; `/takes diff <n>` shows one, `/takes keep <n>` applies it only
  while the working tree still matches the snapshot, and `/takes drop` removes
  them. The person's tree is never touched before a keep.
- `niki -n --ephemeral` saves no session, and `--system-file <PATH>` reads the
  system prompt from a file.
- Answers in the transcript are drawn from their Markdown, as the `Ctrl+T`
  overlay already was. Pipe tables get aligned columns, and a table too wide
  for the screen becomes one `header: value` line per cell. Fenced code that
  names its language (Rust, Python, JavaScript and TypeScript, Go, C-family
  and Java, shell, SQL, Ruby, JSON, TOML and YAML) is coloured by keyword,
  string, comment and number.
- Every workspace review key has an `Alt` chord beside its function key:
  `Alt+W` workspace, `Alt+C` changes, `Alt+S` scope, `Alt+N` next pane,
  `Alt+I` inspect, `Alt+P` pin, `Alt+A` attach, `Alt+M` maximize, `Alt+T`
  checks, `Alt+J` processes. The review loop no longer needs `F3`–`F12`.
- `/undo` puts back every file the newest turn with edits changed, and removes
  a file that turn created. A file that changed after the turn wrote it is
  left alone and named, so an undo never overwrites later work. The next
  prompt tells the model which files went back.
- Saved exercises. `/recipe` from the palette keeps the draft, under its first
  line, with the newest check's command as a per-workspace exercise; with an
  empty composer it lists them. A named recall fills an empty composer and
  prints the verification command without running it, and its delete form
  removes one. A recall never replaces a draft.
- Resume point. Leaving a session saves its selection, pin, inspected pane,
  scroll and whether the workspace layout was open beside it, and `/resume`
  reopens them after a restart instead of starting from the top. The resume names the last journaled turn and its stop,
  the newest check recorded before the restart (`re-run to confirm`, or stale
  when the tree moved), and whether the working tree changed since the last
  visit. No approval is offered for a turn that is gone.
- Prompt receipt. `/receipt` lists what the draft will send — each tracked
  reference, each image with its size and format, the pinned revision and a
  rough local token estimate. `d` removes the selected item; an edited
  reference is refused rather than half-deleted, and provider-managed context
  is named as not shown.
- Context actions. `Enter` on a focused workspace inspector with an empty
  composer opens a short action sheet for the selected row, hunk or check:
  attach it to the draft, pin it, maximize the pane, switch inspectors or go
  back. The rows carry the live chords and the reason an action cannot run;
  opening or closing the sheet leaves the draft and the selection untouched.
- Draft shelf. `/park` files the composer under a name and `/drafts` lists the
  drafts parked for this workspace. A recalled draft keeps its caret and
  images, `Ctrl+R` renames a row, `Delete` removes it, and the shelf survives a
  restart without leaking into another workspace.
- Settings page. `/settings` now has appearance, effects and a read-only keys
  category, laid out as a rail on wide terminals and a header row on narrow
  ones. The keys category lists every action with its effective chord and
  filters by name. A save names its result beside the rows; when the file
  changed on disk, `r` reloads it, `o` overwrites it with the staged rows only,
  and `Esc` keeps the file. `Tab`/`BackTab` walk the categories, and `Esc`
  steps back one before it closes.
- Guided start. `/tour` prints a five-step map of the workspace review loop —
  the composer, `F5`/`F6`, `F4`/`F3`, `F8`/`F9`, `Alt`+`Enter`, and
  `F11`/`F12`/`Ctrl`+`X` — and `/whats-new` summarises this release in one
  screen. The welcome screen hints at both, so the first turn does not need the
  full keymap.
- Restricted shell profile. `--sandbox restricted` (or
  `[execution] profile = "restricted"`) runs every `shell` call — including
  background work and subagent shells — inside a Linux bubblewrap sandbox: the
  workspace is writable, the rest of the filesystem is read-only, `/tmp` and
  `HOME` are private, and the network is unreachable. If `bwrap` is missing the
  tool refuses and names it; there is no silent host fallback. `niki doctor` and
  the `/status` card report the boundary, and the approval prompt says which
  boundary the command will run in. Hooks, MCP servers, file tools and `!` lines
  stay on the host, and the docs say so.
- Page preview. `/preview <url>` reads a local page in a headless browser and
  reports its title, headings, visible controls and console errors; `niki
  preview <url>` prints the same capture, and `--json` returns the versioned
  object. Nothing starts until the command runs, the browser uses a temporary
  isolated profile with no cookies, and `/preview attach` is the only action
  that puts the outline in the draft. A missing browser is one error row that
  names `NIKI_CHROMIUM`; the rest of the app keeps working. `/preview shot <url>
  [--selector <css>]` takes a PNG of the viewport or one element;
  `/preview attach-image` is the explicit action that adds it to the draft, and
  `/preview compare` reports two shots as `identical`, `differ` or `unmatched`
  without claiming a cause. The CLI mirrors this with `--screenshot`,
  `--selector` and `--compare`, and `--json` reports the image's size and path
  but never inlines the bytes.
- Review summary. `/review` previews a local Markdown summary of the selected
  change, each check with its real exit and freshness, and the approval still
  waiting; `/review review.md` writes it inside the workspace without replacing
  an existing file. It carries no conversation text, and the home path and
  credential-looking values are redacted.
- Workspace mode. `F4` opens the change view beside the conversation, `F3`
  cycles this turn / the working tree / all files, `F7` expands a file, and
  `F6`/`F10` move focus and maximize. At 100–143 columns the rail becomes a
  drawer; below 100 the inspector replaces the conversation and `Esc` restores
  the draft, caret, turn and selection. The classic layout stays selectable.
- The session rail. `Enter` opens the selected session when it shares this
  process's root and restores that session's draft, selection, pin, scroll and
  inspected pane; a session under another root is named with the
  `niki --root <path>` command rather than silently switching. The rail reports
  only what it can prove — `working`, `needs input: <command>`, `failed`,
  `unfinished: <call>` — and `Ctrl`+`X` folds an attention marker without
  answering the request.
- Review and line-specific steering. Each hunk is attributed `agent`,
  `pre-existing`, or `mixed/unknown` from before/after digests observed at the
  tool boundary, not from `git status`. `F8` pins a file and range with a
  content fingerprint, `F9` attaches it to the draft, and `Alt`+`Enter` steers
  a correction into the running turn; `Enter` queues it for the next one. A pin
  whose code moved shows its original context instead of retargeting.
- Checks and processes. `F11` records every shell call's real process outcome
  (`exited 0`, `failed <code>`, `stopped`, `error`), its working directory,
  duration, byte counts, call id, edit serial and a bounded output tail, and
  marks a result `stale` after a later edit. `F12` lists background work with
  its captured log and `Ctrl`+`X` stops the selected process. A nonzero exit can
  no longer be painted as a passing test; with no test parser, assertion counts
  stay `not counted`.
- A durable event journal. Every turn, tool start/end, mutation, approval and
  attachment carries a turn, sequence and call id (provider-native ids kept
  apart); bounded payloads are written before a mutation and after its result,
  so a restart can tell `pending` from `unknown` and never replays a write.
  Eligible file edits record before/after digests and restore only while the
  file still matches.
- Session identity. `/resume`, `/fork` and `/clear` restore or drop the model's
  context, not just the visible rows, and temporary grants stay inside their
  session. Forks copy image references transactionally.
- The palette searches commands and workspace actions, ranks exact before
  prefix before fuzzy, and explains why a disabled action is unavailable.
- `niki-exec` selects a native shell per platform (`/bin/sh -c` on Unix,
  `cmd.exe /d /s /c` on Windows); the shell tool, background shell and hooks
  share it.
- `/settings` is searchable and stages changes: `Enter` previews, `Ctrl`+`S`
  saves, `Ctrl`+`Z` or `Esc` restores. Each row names whether its value came
  from the file, the environment or a default. Saves are atomic, keep comments,
  unknown tables and the file's mode, and refuse to overwrite a file changed by
  another writer; an unreadable file is reported instead of replaced.

### Changed

- The agent's instructions are rewritten: read before changing, make the
  smallest complete change, run the project's checks, never run destructive
  commands unasked, and report what was verified. The system prompt now ends
  with the workspace root, the platform and shell, the date, and the git branch
  with the count of changed tracked files.
- A long turn shrinks its own conversation before the next request would pass
  about four fifths of the model's context window: older tool output first,
  then a summary of earlier turns, with a `context:` notice. A request the
  provider refuses as too long is shrunk and sent once more. The window comes
  from the model's published figure, and the status bar now shows the context
  as a percentage for known models.
- Consecutive `read_file`, `list_dir`, `grep` and `glob` calls in one answer
  run at the same time.
- Anthropic requests mark the system prompt, the tools and the newest message
  for prompt caching, and cached input counts toward the context figure.
- A provider stream that broke after it began, or answered overloaded, before
  showing anything is sent again up to twice. The client now makes four
  attempts with backoff up to 8 seconds and honours a `Retry-After` up to 20
  seconds; 529 is retried.
- `read_file` numbers its lines (`<number><TAB><text>`), cuts a line longer
  than 2,000 bytes with a note, and ends a partial page with the next
  `offset` to use and the file's line count.
- `edit_file` finds text that differs only in line endings, trailing spaces or
  indentation, as long as the match is unique, and says which rule matched. It
  also strips line numbers copied from `read_file`. A miss names the closest
  lines in the file, an ambiguous match names the lines it occurs on, and
  `edits` applies several changes to one file as a unit: all of them or none.
- `grep` and `glob` honour `.gitignore` as git does, including nested files,
  `!` negation and `.git/info/exclude`. `grep` adds `case_insensitive`,
  `context`, and `output_mode` (`content`, `files_with_matches`, `count`),
  searches files in parallel, cuts long lines, and says when it found nothing
  or stopped at the output cap. `glob` adds `path` and `sort=modified`. A bare
  `glob` filter in `grep` such as `*.rs` now matches at any depth.

### Fixed

- `/connect` suggested `nvidia/llama-3.3-nemotron-super-49b-v1` for NVIDIA,
  which NVIDIA retired on 2026-08-26, and an error answered in NVIDIA's
  problem format was shown as raw JSON. It now suggests
  `nvidia/nemotron-3-ultra-550b-a55b`, the site's examples match, and a
  retired model's error reads "The model … has reached its end of life …".
- A rate limit that names no wait ended the turn within four seconds. NVIDIA's
  free endpoints refuse a quick burst to one model with a bare 429 and accept
  again about five seconds later, which the retries (0.3, 0.9 and 2.7 seconds
  apart) never reached. After a 429 the client now waits 2, 6 and 18 seconds.
- A spent daily token budget made a turn wait a minute and then print the
  provider's raw JSON. Groq answers it with a `Retry-After` of several minutes,
  which the client cut to 20 seconds and waited out three times, failing each
  time. A wait longer than 20 seconds now ends the turn at once, and an error
  shows the server's own sentence, which says when to try again, instead of
  its JSON.
- Tool schemas no longer set numeric bounds. Groq checks each tool call
  against its schema and refuses the whole turn when one is broken, so a model
  that asked `read_file` for offset 0 lost its turn although the tool reads
  that as line 1. The tools still clamp every number, and the schemas give the
  range in words.
- A turn could end at once with no answer and no error. Groq, and gateways
  that do the same, end a stream with an `error` frame, for example when the
  model writes a tool call that does not match the tool's schema or output
  Groq cannot parse; the frame was skipped, so the empty stream read as a
  finished answer. The error is now reported, and a refused tool call, refused
  output or a transient failure is sent again (up to twice, with a notice)
  before the turn fails.
- `/connect` suggested `llama-3.3-70b-versatile` for Groq, which Groq no longer
  serves to free and developer accounts; a new key got "model does not exist"
  on its first prompt. It now suggests `openai/gpt-oss-120b`, and the examples
  in the README, the provider guide and the site use it too.
- Token counts were doubled for Groq, and for any OpenAI-compatible server that
  sends a request's totals more than once. Groq repeats them on the finish chunk
  and again on the usage chunk, and both were added to the footer, `/cost`, the
  turn's closing line and the JSONL `end` event. Each request is now counted
  once, from the last totals it sent.
- A local model server that silently drops most of a request, as Ollama does past
  its default 4,096-token context, is now reported once per session with the
  setting that fixes it, instead of the model answering without its
  instructions.
- Resuming a session gives the model back its tool calls and their results,
  and the summary `/compact` left, instead of only prompts and answers. The
  full-screen app, `niki -n --resume` and an editor's `session/load` save the
  model's conversation beside the rows after each turn; a session saved before
  this release resumes as it did.
- The app no longer assumes 24-bit colour. A terminal that does not report it
  gets the nearest of 256 colours, `NO_COLOR` or `TERM=dumb` turns colour off
  with highlights in reverse video, and `NIKI_COLOR` overrides the guess.
- `niki` with no config and no model now opens the app; it asks for a model only
  when a prompt needs inference. `/connect` and `[models].default` work without a
  restart, and headless runs keep their no-model error.
- A shell command that exits nonzero is reported as a failed outcome in text,
  JSON and JSONL, not only inside the output string.
- The UI guide's headings render, `/img` is registered, and saved `[ui].glyphs`
  is honoured at startup instead of being read only from `NIKI_ASCII`.
- Cancelling a turn while a tool runs no longer leaves a tool call without a
  result in the history, which made the next request fail; a history that has
  one is repaired before it is sent.
- Hooks receive `edit_file`, `write_file` and `read_file` arguments when a
  model sends the long names (`file_path`, `old_string`, `new_string`); they
  were dropped before.

### Security

- Every release archive carries a signed build-provenance attestation;
  `gh attestation verify <archive> -R RavaniRoshan/niki` checks it. The
  release workflow runs the Rust gate at the tagged commit before it builds,
  and pins every action it uses to a commit.
- CI checks dependency licences, sources and bans with `cargo deny`, reports
  RustSec advisories, and runs the test suite on macOS and Windows beside
  Linux.
- `web_fetch` reaches public addresses only. Loopback, private, link-local
  (including cloud metadata), carrier-grade NAT and unique-local addresses are
  refused, whether named literally, reached through a redirect, or returned by
  DNS for a public name. Network errors now include their cause.
- On Windows, a session or allow-list rule no longer covers a command that
  `cmd.exe` would chain or expand: an unquoted `&`, `|`, `<`, `>`, `(`, `)` or
  `^`, any `%` or `!`, or a quote closed after a backslash.
- The restricted sandbox starts commands with a cleared environment that keeps
  only locale, terminal and toolchain variables, so API keys and tokens do not
  reach them, and it hides credential files under the home directory (`.ssh`,
  `.gnupg`, `.aws`, `.netrc`, `.git-credentials`, the `gh` and `niki` config
  and others).
## [2.9.0] - 2026-11-29

### Added

- A prompt can carry images. `Ctrl+V` reads the clipboard, a paste of one or
  more image paths attaches them (a dragged file arrives this way on most
  terminals), `/image <path>` attaches by name, and `niki -n "…" --image a.png`
  does it headlessly; `--image` repeats. The composer shows a chip where each
  image sits and a reserved row above it names the type and size, and `Esc`
  drops both with the draft. PNG, JPEG, GIF and WebP are accepted, up to 20 per
  prompt and 5 MB each, with the type read from the bytes rather than the file
  name.

- The tools can hand an image back. `read_file` on one of the four types returns
  the bytes with a one-line summary instead of decoding it as text, so a vision
  model can look at a screenshot or a rendered chart it just produced. Editor
  clients over ACP can send image blocks in a prompt.

- A finished image turn is stored beside the session: the bytes are written once
  under the session's `media` directory and the row keeps their digest, so
  `/resume` draws the images again and a media file that has since been deleted
  shows as a named gap rather than breaking the replay.

- An OpenAI-compatible tool result carries image parts, and a text-only model's
  refusal becomes one sentence naming the model and the fix
  (`… does not accept image input; remove the attachment or switch models`)
  instead of the vendor's JSON, with the rest of the turn intact.

## [2.8.0] - 2026-11-29

### Added

- `niki update` installs the newest release over the running binary, and
  `/update` does the same from inside the app. The archive is checked against
  the release's `SHA256SUMS` before anything is written, the binary is replaced
  in one rename, and the notice says to restart. `--check` reports what is
  available without installing, and `NIKI_UPDATE_API` points both at a mirror
  instead of GitHub.

## [2.7.0] - 2026-11-29

### Added

- `tasks` runs up to eight labelled jobs with `depends_on` edges: independent
  jobs run together, at most three at once, dependents wait, a failure skips
  only its dependents, and the report gives every label a status and its answer.
  A cancelled child is marked as such, and answers are capped so the parent's
  context stays bounded.

- A word from a command's description finds that command. `/totals` lists
  `/cost`, and the row still completes to the name. Name and alias matches
  always rank above description matches, queries shorter than three characters
  keep their current meaning, and the words every description shares ("show",
  "the", "list") are ignored rather than matching everything.

- The composer finishes what an earlier prompt started: while the draft is a
  prefix of a prompt you sent before, the rest is drawn muted after the cursor
  and `Tab` inserts it. `Enter` still sends exactly what you typed, a draft with
  a newline or a prompt recalled with `Up` shows no suggestion, and a suggestion
  over 160 characters is not offered.

- `[keys]` in `config.toml` adds a chord to an action, so a key the terminal
  does not send can be moved somewhere it does. The action's default chord
  keeps working, `Ctrl+C` and `Ctrl+D` stay fixed, and the help overlay drawn
  by `F1` or `?` lists the chords actually in force. A bad entry stops
  start-up and shows up as a failed `config` check in `niki doctor`.

## [2.6.0] - 2026-11-29

### Added

- `/debug` prints the screen's own counters — mean and last frame draw time,
  the events folded into the last frame, transcript rows, turn state and the
  context estimate. Every line is a number the loop measured; nothing is
  estimated.

- A run of tool calls folds to its newest three rows with one muted line naming
  how many are folded and the key that opens the whole conversation. A turn
  that runs a dozen commands no longer buries its own answer; `Ctrl+E` shows
  every row again, and nothing is removed either way.

- The command list learns. Every command you run is counted under its canonical
  name (an alias counts for the command it reaches), and among matches of the
  same quality the ones you actually use come first. The bonus is capped below
  the gap between two match tiers, so `/doc` still puts `/docs` above
  `/context-doctor` however often you run the second. Counts live in
  `~/.niki/usage.json`, capped at 128 names, and an unreadable file costs the
  stored counts only.
- The spinner waits 150 ms before its first frame, so an answer that arrives
  quickly does not flash a glyph. The busy row and its state word still appear
  on the first frame; only the animation is held back.

### Changed

- A fast answer paints once per frame instead of once per token. Text deltas
  are merged between repaints, and the worker's event channel is bounded, so a
  burst of output waits for the screen rather than growing memory without
  limit. Ordering is unchanged: the merge only joins text that arrived
  back to back.

## [2.5.0] - 2026-11-28

### Added

- Every list that answers a partial word now goes through one ranked matcher:
  slash commands, `/threads`, and the file mentions that share the same engine.
  An exact name comes first, a prefix next, then a word boundary, a substring,
  a compact subsequence (`/pln` finds `/plan`), and finally a single typo
  (`/hlep` finds `/help`). The characters that matched are highlighted in the
  row, and the highlight stays on the row you moved to as the list narrows.
  A one-character query only matches names that start with it, so `/t` lists
  `/theme` rather than every command containing a `t`.
- `Ctrl+Z` undoes the draft and `Ctrl+Shift+Z` (or `Alt+Z`, where the terminal
  does not report the shift bit) redoes it. A word typed in one go undoes in
  one press, and so does a run of backspaces; a paste and a completion each
  undo as their own step. The history is bounded, and sending or clearing the
  draft ends it.
- An unsent draft belongs to the session it was typed in. `/new`, `/resume`
  and `/fork` file it away and bring back whatever was typed in the session
  they open, so switching away no longer loses a half-written prompt or
  carries it into someone else's conversation.

## [2.4.0] - 2026-11-28

### Added

- Every turn now ends with one quiet line: how it ended, how long it took, how
  many tokens it spent, how many files it changed and how many tools it ran.
  A failed turn says so in the error colour, keeps the full message above it,
  and names the next step. A fact the provider did not report is left out
  rather than shown as a zero, and the line is never written to the session, so
  a resumed conversation does not repeat it.
- The app asks once before it loads a project's `AGENTS.md` or `.niki/`
  directory: `Not now` or `Trust this workspace`, remembered across launches.
  `y`/`t` grants, `n`/`Esc` declines, and the highlight starts on `Not now` so a
  stray Enter cannot trust a directory. A headless run keeps printing the
  notice instead of asking, and `niki trust` still grants from the shell.
- `/fork [id]` opens a copy of a session with its own id, and `/archive [id]`
  hides one from the session list; archiving the current session starts a fresh
  one. Both take the current session when no id is given.
- `/recap` asks the model to summarise the conversation so far in one short
  message, without tools and without touching the history, for the moment a
  cold resume leaves you unsure what was happening.
- A question from `request_user_input` can offer several answers: set
  `multi_select` and the prompt takes `Space` to mark options and returns every
  marked label in one answer.
- A turn can start a shell command in the background (`background: true` on the
  `shell` tool) and keep working. `/ps` lists what the session started, with
  its state and elapsed time, and `/stop <id>` ends one. Both work while the
  turn is waiting on the model, because the registry is shared with the screen
  instead of sent through the turn. A background command's output is
  discarded, and the process ends when the app closes.
- `--read-only` is the second axis of the policy: it refuses the writes
  `write_file` and `edit_file` would make, in every mode including YOLO, so an
  exploration session cannot edit the tree even where a mode would allow it.
  The model is told why, the status bar names the switch, reads still work, and
  a shell command still follows the mode and the allow-list.
- A `[status_line]` program draws the footer. It reads one JSON object on stdin
  describing the session (model, mode, write switch, turn, queue, context,
  branch, directory, version) and prints one or two lines, which replace the
  state line and the key hints. It runs on each state change in a thread of its
  own, so a slow script never stalls a frame; a superseded or two-second run is
  killed, output is drawn as plain text with escapes removed, and an empty
  answer leaves the built-in footer.

## [2.3.0] - 2026-11-28

### Added

- `/connect` opens a provider catalog in the app: pick a shipped provider or a
  custom endpoint, paste a key, name a model. The key is written to
  `credentials.toml` beside the configuration with owner-only permissions, the
  model becomes `[models].default`, and the session switches over without a
  restart. A stored key outranks its environment variable.
- `web_search` and `web_fetch` are built-in tools. Both ask before the first
  call, like a gated shell command, and `Always` covers the rest of the session.
- `/new` and `Ctrl+N` start a fresh session, the same reset `/clear` performs
  under the name people reach for. `Ctrl+R` opens the session browser without
  typing `/threads`.
- The command list matches loosely: prefix, then substring, then letters in
  order, so `/cmpct` reaches `/compact`.
- `/copy`, `/editor` and `/cost` are commands as well as chords: the newest
  answer to the clipboard, the draft in `$EDITOR`, and the session's token
  totals. `/cost` prints tokens only — a built-in price table would be wrong
  the day a provider changed it.
- `/context-doctor` splits what the next request would inject: the system
  prompt, the tool schemas and the conversation, with the tool count.
- `/docs`, `/feedback` and `/update` print the documentation URL, the issue
  tracker and the installer line. `/auth` and `/tokens` now reach `/connect`
  and `/cost` instead of being refused.
- `/mcp` lists every configured MCP server with its transport and what became
  of it: the tool count it advertised, or the error that stopped it.
- `/settings` lists the `[ui]` keys — theme, motion, welcome, progress, shimmer
  and title — and changes them from the app. Each row applies live and is
  written back to `config.toml`.

- A second footer line: key hints before the first turn, then context and token
  accounting once a turn has started. The state line no longer carries counts,
  so a long session cannot push the working directory off the screen.
- A terminal window title, `project — state`, with a marker that blinks while a
  turn waits for an answer. It is cleared when the app leaves.
- `[ui].motion` and the named switches `[ui].welcome`, `.progress`, `.shimmer`
  and `.title`, so animation is a setting rather than a mood.
- [`docs/niki/UI.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/docs/niki/UI.md),
  the interface contract: regions, glyphs, the motion schedule, and the
  settings.

### Changed

- A notice no longer hides the welcome block. A trust warning is drawn beneath
  the first screen instead of replacing it.
- The composer is one hairline rule with a `›` glyph, not a four-row frame.
- The spinner runs at 100 ms per frame instead of 80 ms, and reduced motion
  shows a static `◌` instead of nothing.
- A tool call that is still running carries a `•`/`◦` activity marker, so a long
  step reads as alive.
- A busy row above the composer while a turn runs, with an elapsed clock and the
  interrupt key: `• Working (12s · esc to interrupt)`.
- The checked-out branch on the state line, read once at start-up from the
  workspace.
- `✓` and `×` result markers, and `(no output)` for a call that printed nothing,
  so a finished step is visibly finished.
- The key overlay opens in up to three columns (`Compose`, `Session`,
  `Transcript`) that fold to two and then one by measured width.
- The first screen is the brand mark, the home-relative directory, one sentence
  and five `  /cmd - description` rows. The tagline moved to the site; the
  command list no longer sits below two lines of prose.
- The composer hint is `Ask Niki to do anything`. The key list lives on the
  footer's hint row, where it survives every width.
- Hints stay on the footer for the whole session and the token and context
  counts are right-aligned beside them. Below twelve columns of room the counts
  take the row alone.
- While a turn works, the state word and spinner move to the busy row, so the
  screen no longer says `working` twice, one line apart.
- The key overlay's way out is pinned to its last row, so it stays readable when
  the command list is taller than the terminal.

### Fixed

- A narrow terminal wrapped nothing: the welcome sentence, a command summary and
  the state line were cut mid-word at the right edge. The sentence now wraps at
  word boundaries and the other two end in `…` when they do not fit; the help
  overlay's closing hint falls back to `? or escape closes` instead of being
  cut. The key map keeps its three-column, two-column and one-column shapes.
- `--root .` showed up as a literal `.` on the first screen and the state line.
  The workspace root is canonicalised at start-up, so the directory reads as the
  path it is.

## [2.2.0] - 2026-11-27

### Added

- A welcome block on a fresh session: the product name and version, what the
  agent is for, the model, the approval mode, and the working folder, plus the
  four commands worth knowing first. It yields to the transcript as soon as the
  first prompt is sent.
- A download page: it detects the platform, offers the one-line installer, and
  lists every archive with its size, its SHA-256, and the command that verifies
  it in each shell.
- A changelog page on the marketing site, generated from this file so the page
  and the repository copy cannot drift.

### Changed

- The README opens with the approval gate and carries a recording of this build:
  a read, the gate, a write, `cargo test`, and the answer.
- The documentation site links to the download page and mirrors this changelog
  instead of keeping a hand-written copy.

### Fixed

- A notify program written seconds earlier could fail to start with `ETXTBSY`
  and be dropped with a warning. Niki now retries for up to a second, so a
  hook script that was just saved still runs.

## [2.1.4] - 2026-11-27

### Added

- A changelog, both in the repository and on the documentation site.
- A beta page and a beta feedback issue form; Discussions is enabled for
  questions.
- Pre-release tags: a version containing `-` is published as a GitHub
  pre-release, so `latest` keeps pointing at the newest stable tag.

### Changed

- The README was rebuilt around install, proof, and the approval gate, and its
  demo recording was replaced with a session recorded from the shipped binary.
  The archive now also carries `CHANGELOG.md`.
- `SECURITY.md` now describes the shipped gate: writes and edits are
  approval-gated, and Auto differs from Manual. The supported versions are
  2.1.x, with security fixes for 2.0.x.
- The binary behaves as it did in 2.1.3; the only change is the version string.

## [2.1.3] - 2026-11-27

### Added

- Workspace trust: project hooks, project skills, and project instruction files
  load only after `niki trust` records the canonical workspace path.
  `niki untrust` withdraws the grant and `niki trust --list` shows it.
- `niki sessions fork <id>` copies a session's messages under a new id, and
  `niki sessions archive <id>` hides one from the default lists (`--undo`
  restores it).
- `request_user_input`: the model can ask a question with two to four options
  and an optional free-text answer, answered inside the app.
- MCP configuration expands `${VAR}` from the environment, treats `$$` as a
  literal `$`, and accepts a per-server `timeout` in whole seconds.

### Fixed

- The `Ctrl+T` help entry now describes the transcript overlay it actually
  opens.

## [2.1.2] - 2026-11-27

### Added

- `niki doctor`: nine checks covering version, config, resolved model, provider
  credential (presence, never the value), session store, instruction files,
  skills, MCP servers, and hooks; exits non-zero when a turn cannot run.
- Native macOS archives for Apple silicon and Intel, with the installer
  choosing by `uname -m`.
- `/status`: a read-only card with the model, approval mode, session, workspace,
  context size, loaded skills and MCP tools, and client version.
- `niki sessions list [--json] [--all] [--root <dir>]`.
- `Ctrl+G` hands the composer to `$VISUAL`, `$EDITOR`, or `vi`.

### Changed

- A prompt offers three answers: allow once (`y`/`a`), allow for the session
  (`s`), or refuse (`d`/`n`/`Esc`). A session shell rule never covers a command
  that chains, redirects, or substitutes another command.

### Fixed

- Shell output keeps its first 64 KiB instead of growing without bound; `grep`
  skips files above 32 MiB and `edit_file` refuses them, naming the limit.

## [2.1.1] - 2026-11-27

### Added

- `Ctrl+T` opens the transcript overlay: every prompt, answer, tool call, and
  result, scrollable and closed with `Esc`.

### Fixed

- A rate-limited, 5xx, or dropped provider request is retried twice with
  exponential backoff and jitter, honouring a small `Retry-After`. A stream that
  has produced its first token is never retried, so text cannot duplicate.
  Authentication and validation errors are not retried.

## [2.1.0] - 2026-11-27

### Added

- The composer queues a message sent during a turn (Enter), steers the running
  turn (Alt+Enter or Ctrl+Enter), and takes the last turn back out of the view
  and history (Esc-Esc on an empty composer).
- `!` runs a shell line locally through the same allow-list, costs no tokens,
  and is not written to the session.
- `/diff [staged|unstaged|untracked]` renders the working tree in the transcript,
  capped at 20 files and 400 lines with the withheld amount reported.
- `/threads`, `/rename`, `/export`, `/context`, and a `/compact` that rewrites
  the running history.
- `[notify] program` runs one detached executable per finished turn with a JSON
  payload on stdin.
- `AGENTS.md` and `.niki/AGENTS.md` are read from the repository root down to the
  working directory, under a 32 KiB line-aware budget; `/init` writes a starter
  file when one is missing.
- `--output-format jsonl` streams `start`, `text`, `tool_call`, `tool_result`,
  `usage`, and exactly one `end` event per turn.

### Changed

- `write_file` and `edit_file` are gated like a shell command.
- `/manual`, `/auto`, and `/yolo` switch approval modes mid-session.
- A chained shell command is no longer allowed by a prefix match.

## [2.0.0] - 2026-11-27

### Changed

- The product is the Rust workspace under `rust/`: turn loop, provider clients,
  tools, policy, session store, MCP client, ACP server, and terminal UI compile
  into one `niki` executable.
- Installation is one archive and one executable; the installer verifies
  `SHA256SUMS` before placing it under `~/.local/niki`.

### Removed

- Install-time dependencies beyond the binary itself. Existing `~/.niki`
  configuration, sessions, and skills are kept.

[2.11.0-beta.2]: https://github.com/RavaniRoshan/niki/compare/v2.11.0-beta.1...v2.11.0-beta.2
[2.11.0-beta.1]: https://github.com/RavaniRoshan/niki/compare/v2.10.0...v2.11.0-beta.1
[2.10.0]: https://github.com/RavaniRoshan/niki/compare/v2.9.0...v2.10.0
[2.9.0]: https://github.com/RavaniRoshan/niki/compare/v2.8.0...v2.9.0
[2.8.0]: https://github.com/RavaniRoshan/niki/compare/v2.7.0...v2.8.0
[2.7.0]: https://github.com/RavaniRoshan/niki/compare/v2.6.0...v2.7.0
[2.6.0]: https://github.com/RavaniRoshan/niki/compare/v2.5.0...v2.6.0
[2.5.0]: https://github.com/RavaniRoshan/niki/compare/v2.4.0...v2.5.0
[2.4.0]: https://github.com/RavaniRoshan/niki/compare/v2.3.0...v2.4.0
[2.3.0]: https://github.com/RavaniRoshan/niki/compare/v2.2.0...v2.3.0
[2.2.0]: https://github.com/RavaniRoshan/niki/compare/v2.1.4...v2.2.0
[2.1.4]: https://github.com/RavaniRoshan/niki/compare/v2.1.3...v2.1.4
[2.1.3]: https://github.com/RavaniRoshan/niki/compare/v2.1.2...v2.1.3
[2.1.2]: https://github.com/RavaniRoshan/niki/compare/v2.1.1...v2.1.2
[2.1.1]: https://github.com/RavaniRoshan/niki/compare/v2.1.0...v2.1.1
[2.1.0]: https://github.com/RavaniRoshan/niki/compare/v2.0.0...v2.1.0
[2.0.0]: https://github.com/RavaniRoshan/niki/releases/tag/v2.0.0

---

Source: [`CHANGELOG.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/CHANGELOG.md) in the Niki Agent repository.
