<!--
  Mirrored from docs/niki/UI.md by docs-site/scripts/sync-docs.mjs.
  Do not edit this copy: edit the source file and run `npm run sync`.
  source-sha256: 8ec2a14e9ec72202ad14bb07b792af3ba5defeb793c0e5175228cf4abb08d797
-->
# Niki Agent — the interface

The full-screen app is a Rust `ratatui` program in `niki-tui-live`. This page is
the contract for what it draws: the regions, the markers, the motion schedule,
and the settings that change them. The state layer is terminal-free, so every
claim here is covered by a `TestBackend` buffer test in
`rust/crates/niki-tui-live/tests/screen.rs`.

## The screen

```text
  >_ NIKI AGENT (v2.11.0-beta.1)
     ~/project

  To get started, describe a task or try one of these commands:

  /init - write an AGENTS.md for this repository
  /status - model, mode, session and token usage
  /model - choose a model
  /theme - choose a palette
  /help - every command and key binding

──────────────────────────────────────────────────────────────────────────
› Ask Niki to do anything
ollama:test-model · auto · idle · ~/project
/ commands · f1 keys · f5 workspace · ctrl+t transcript · ctrl+d quit
```

While a turn runs, one row joins the screen and the state line drops the turn
state because that row already names it:

```text
  ✻ Running tests (12s · esc to interrupt)
──────────────────────────────────────────────────────────────────────────
› Ask Niki to do anything
groq:openai/gpt-oss-120b · manual · effort high · main · ~/project
/ commands · f1 keys · f5 workspace · ctrl+t transcript · ctrl+d quit  ctx 12% · 1,200 tok
```

Six regions, top to bottom; the busy row and the attachment row each cost a row
only when they have something to say:

- **Transcript.** Answer text, tool calls and results, diffs, notices, and the
  prompt queue. It scrolls with `PageUp`/`PageDown` and the wheel. An answer
  is drawn from its Markdown: headings, lists, quotes, inline code, links,
  pipe tables with aligned columns (a table wider than the screen becomes one
  `header: value` line per cell), and fenced code coloured by keyword, string,
  comment and number for the language the fence names.
- **Busy row.** One line, drawn only while a turn runs; see below.
- **Attachment row.** One line, drawn only when the next prompt carries images;
  it names each one's size and type. See below.
- **Composer.** One hairline rule, then the draft. The rule ends with the
  active recipient marker (`@coder` or `@planner`) so a switched composer is
  never mistaken for the other lane; switching keeps each lane's draft and
  cursor. The `›` marks where input begins; the cursor sits after it. While the draft is the start of a prompt
  sent earlier, the rest of that prompt is drawn muted after the cursor and
  `Tab` inserts it. Nothing is inserted until then, so `Enter` sends exactly
  what was typed; a multi-line draft, a prompt recalled with `Up`, or a cursor
  before the end of the line shows no suggestion.
- **Command list.** When the draft starts with `/`, the matching commands and
  the highlighted one's description sit under the composer. After `/model `,
  `/theme `, `/effort `, `/takes ` or `/stop ` the list offers that command's
  values instead: configured models, palettes, effort levels, the `/takes`
  verbs and running background processes. `Tab` takes the highlighted entry;
  `Enter` sends what was typed unless the highlight was moved.
- **Footer.** Two lines: the state contract, then hints and counts.

On the first screen — before any prompt has been sent — the transcript region
holds the welcome block. A notice such as a trust warning is drawn *beneath* the
welcome rather than replacing it, so the first thing a new person sees is never
a warning and blank space.

The welcome block is brand mark, location, one sentence and five commands. It is
not a README: the tagline belongs to the site, and prose here pushes the command
list off a 24-row terminal. The directory is shown relative to `$HOME` so a deep
checkout still fits on one line.

A narrow terminal gets the same block, not a cropped one: the sentence wraps at
word boundaries, a command summary with no room left ends in `…`, and a state
line wider than the footer is ellipsized the same way. A footer hint that does
not fit is dropped whole, never cut mid-word.

## After you quit

The full-screen view uses the terminal's alternate screen, which takes its
contents with it when the app closes. So on the way out Niki prints a plain
copy of the conversation into the terminal's own scrollback: each prompt and
answer in full, each tool call, result, failure and closing line on one line,
notices left out, at most 400 lines with the newest last. A saved session ends
with the `/resume` line that reopens it. `NIKI_EXIT_TRANSCRIPT=0` turns this
off.

## The footer

Line one is the state contract and never carries counts:

```text
model · approval mode · effort (when set) · branch · turn state · working directory
```

The branch field appears only inside a repository, and never for a detached
HEAD. The effort field (`effort high`) appears only when a level is set, and the
same level is shown on the `/status` card. While a turn waits for an answer the state field carries the phased star; a
working turn does not, because the busy row already says so, one line up. When
prompts are queued the count is appended (`queued 2`).

The approval-mode field always shows the effective mode. New sessions start in
guarded Auto and print a one-time migration notice; `/manual` (or Shift+Tab)
overrides it at any time. A mode you pin is stored with the session view and
restored when the session is resumed, narrowed to any configured or project cap
in force, and a cap refuses an attempt to elevate it with a notice.

The reasoning-effort field comes from `[models].effort`, `--effort` or
`/effort`; `/effort` with no argument reports the current level, and
`/effort default` restores the provider's own. Higher levels ask providers
that support the setting to reason longer; a provider that does not know it
answers as before.

Line two carries both halves of what is left:

```text
/ commands · f1 keys · f5 workspace · ctrl+t transcript · ctrl+d quit            ctx 13% · 1,234 tok
```

The hints follow the live keymap, so a `[keys]` override changes the footer
with the help overlay and the palette. They stay for the life of the session —
a person who has run a hundred turns still forgets a chord — and are ordered
most useful first. They drop a
whole key at a time as the terminal narrows. The counts are right-aligned and
are the last thing to go: below twelve columns of room the counts take the row
alone, because at that width `ctx 13%` is the more useful half.

Keeping counts off line one means a long session cannot push the working
directory off the screen.

## First ten minutes

The welcome screen lists five starter commands and two hints: `/tour` maps the
workspace review loop in five steps, and `/whats-new` summarises the release in
one screen. Both print notice rows; they add nothing to the conversation and
are safe to run while a turn is working.

`/tour` covers the composer and `/` completion, `F5` for the workspace and `F6`
for focus, `/park` and `/drafts` for text that has to wait, `F4` and `F3` for the change view and its scope, `F8` and `F9` for
pinning and attaching a hunk, `Alt+Enter` to steer the running turn (`/steer`
when the chord is unavailable), and `F11`,
`F12` and `Ctrl+X` for checks, processes and stopping one. `/whats-new` names
the workspace, live hunk review, honest checks, `/review`, `/preview` and the
draft shelf, and points at `CHANGELOG.md` for the full record.

## Workspace mode

`F5` or `/workspace` opens an optional body that replaces the transcript region
with up to three panes, and closes again on the next `F5`. The classic screen
stays the default and the composer is untouched by the change.

| Body width | Layout |
| --- | --- |
| 144 columns or more | `Sessions` rail, conversation, `Inspector` side by side. The focused pane's border and title carry the accent; an unfocused selection keeps the quieter `·` marker (`o` in ASCII mode). |
| 100 to 143 | Conversation and inspector; the rail folds into the pane only while `F6` focuses it. |
| Below 100 | One pane at a time. `F7` or `F8` replaces the conversation with the inspector, and one `Esc` gives the conversation back. |

`F6` moves focus through the panes the width can show, `Up`/`Down` move the
selected transcript row (or rail entry) while the composer is empty, `F7` opens
the inspector on that row, `F8` pins it, `F9` writes its reference into the
draft at the caret, and `F10` lets the inspector fill the body. A pinned
inspector stays on its row while new output arrives, so a review is never
pulled away by the next event; nothing in the workspace writes to the
composer except `F9`, and a resize changes only the panes, never the draft.

Pane boundaries drag with the pointer and resize from the keyboard: `F2` or
`Alt+R` captures the boundary beside the focused pane, the arrows move it
live, `Tab` chooses another boundary, `Enter` keeps the sizes and `Esc` puts
the starting ones back. The sizes are preferences — the rail defaults to 26
cells (18–40), the inspector to 34% of the body (30–90 cells), and a narrow
terminal clamps what it draws without forgetting the preference, so widening
restores it. The command palette's `rail` action folds and unfolds the sessions
rail; clicking a rail row selects it.

The palette's `dock` action opens an activity dock under the body with
`Checks`, `Processes` and `Activity` tabs: real shell exits with their
freshness, background processes with their state and elapsed time, and the
tool and error rows from the transcript. `dock-next` and `dock-previous` walk
the tabs, `F6` focuses the dock while it is open, its left and right arrows
choose the tab, and clicking a tab label selects it. `F11` and `F12` still open
the checks and processes panes in the inspector; the dock reuses the same
records and cursors, and `Ctrl+X` stops only the selected process either way.
Below eighteen rows the dock folds away rather than squeeze the conversation.

The inspector opens with a tab strip. `Evidence`, `Changes`, `Checks`,
`Processes` and `Review` are always there; opening a file adds a document tab
for it, and a `/preview` capture adds `Preview`. The Review tab draws the
same summary `/review` writes — collected changes, real check exits, the
pinned hunk's state and any waiting decision, never conversation text —
scrollable with the arrows and `PageUp`/`PageDown`, read-only. Tabs switch by click, by `Ctrl+Tab` /
`Alt+arrows` while the inspector is focused, or by the palette's `tab-next`
and `tab-previous`; a document tab closes by its `×`, by `Ctrl+W`, or by
`tab-close`, and `tab-reopen` brings the last closed document back with its
scroll and search. At most twenty-four tabs are kept, the four fixed views
included; opening more evicts the oldest document. Switching tabs never
disturbs another tab's cursor, scroll or search, and a stream arriving
elsewhere never pulls the showing tab away.

A document tab loads in the background when it opens — the tab shows
`loading…` by its path until the first read lands, and a second open of the
same path supersedes the first read rather than racing it — inside the
workspace boundary, capped at 2 MiB. The screen stat-checks the showing
document about once a second (a metadata poll, never a re-read): an external
edit, a deletion or a
symlink swap earns the stale line without touching the text under the reader,
and `refresh-file` reloads it through the same boundary check, keeping the
scroll, the named line and the search. `file-search` searches inside the
document: typing edits the query, the arrows and `Enter` walk matches, and
`Shift+Tab` toggles case; the current match carries the line marker and the
rest a quieter one. A document whose bytes moved since its read says so until
it is refreshed.

The `Preview` tab shows the last capture's title, route, headings, controls
and console errors, and a screenshot's size, byte count and freshness. No
image protocol is negotiated: the PNG reaches the draft only through the
explicit `/preview attach-image`, and the outline only through
`/preview attach` or `F9` on the tab.

In a ninety-cell inspector the change view pairs each removal with the
addition that replaces it across one divider; narrower, it stays unified. The
hunk cursor, pin fingerprint and attach text name the same hunk in both
forms. The rail switches to `Files` with `rail-files`: a collapsible directory tree
over the workspace index (ignore rules applied, symlinks not followed, capped
at five hundred files), directories expanding on `Enter` or click and files
opening the same way. Sessions group under a heading per project root.
`rail-filter` narrows whichever list the rail shows by id, title, path or
root — a flat match list in Files — and the cursor only ever walks visible
rows.

Layout starting points live in `[ui.workspace]` in `config.toml`: `mode`,
`left_width`, `right_width_percent`, `bottom_height`,
`max_conversation_width`, `restore_layout`, `watch_documents`,
`max_live_sessions` and `image_protocol`. Values outside the solver's ranges
fail startup naming the field. `mode = "workspace"` opens the workspace at
launch instead of the classic screen, and `restore_layout = false` keeps
these sizes over a saved session view's; otherwise the saved view wins, as it
always has.

`Enter` with an empty composer while the inspector is focused opens a short
action sheet for what is under the cursor: attach the row, hunk or check, pin
it, maximize the pane, switch to another inspector, or go `Back`. The rows
carry the same effective chords and the same disabled reasons as the command
palette, so the sheet can be searched by ordinary vocabulary. Opening or
closing it writes nothing; only choosing the attach action reaches the draft.

On the `Sessions` rail, `Enter` opens the selected session when it shares this
process's root and restores its draft, selection, pin, scroll and inspected
pane; a row under another root names that root and the `niki --root <path>`
command instead of pretending to switch. The rail's second line says only what
the evidence shows: `working`, `needs input: <command>`, `failed`,
`cancelled`, `unfinished: <call>` from the journal, or nothing for a stored
session. `Ctrl+X` folds an attention marker while leaving the request pending;
the row then reads `attention hidden` until a different request arrives.

A restart reopens the same view. Leaving a session saves its selection, pin,
scroll, inspected pane and tabs, focused pane, rail fold and mode, pane sizes,
dock state and whether the workspace layout was open beside it, so `/resume`
puts those back without a replay; document tabs are re-read from disk through
the boundary check, never restored from stored lines. The resume adds one factual line per stored fact: `left after turn N ·
finished|cancelled|failed` from the journal, `last check: <command> · <exit
word>` when a check was recorded, and `the tree changed since you left` /
`the tree is unchanged since you left` when the workspace is a Git repository.
A check recorded before the restart says `recorded before this restart; re-run
to confirm`, or `stale: the tree changed since that check` when the saved
revision and the re-collected one differ; it never shows a fresh badge until a
new result exists. A pending approval cannot survive a restart because the turn
that asked is gone, so the resume reports nothing to answer rather than
offering one.

Several sessions can be live at once. `/side` opens an independent session —
its own view, draft, history and worker — seeded empty, from the selected
evidence, or as a snapshot of this conversation, and the parent turn keeps
running while you work in it. `/resume` and the rail then switch views rather
than reloading: inactive output keeps applying to its own view, an approval
or question waits in the view that asked (the active view names it once), and
answering happens only in that view, exactly once. At most
`max_live_sessions` sessions run at once (two by default, four at most).
Two write-capable sessions rooted at the same directory never run turns at
the same time: the second submit waits, visibly, until the first finishes;
a read-only session (`--read-only`) is exempt from the wait because its file
tools cannot write — its shell commands still follow `--mode` and
`--allow`, so a read-only session that also wants no shell writes needs
`--mode manual` with a narrow allow-list. Quitting stops and saves every
live view. A session under another root is still opened with
`niki --root <path>`, never by silently changing roots under a live worker.

The pinned hunk is the return point: `restore_workspace` matches its
fingerprint against the freshly collected bytes, so a hunk that moved shows
`moved` in its old context and one that changed shows `stale` instead of
silently pointing at a different line. If the tree no longer has the hunk, the
inspector says so; the saved pin is not applied elsewhere.

The inspector shows the row's label, the pinned note when it is pinned, and at
most 200 lines of its text. With no row selected it says `Nothing selected.`
and names the keys. Pane titles use the separator in force, so ASCII mode
(`NIKI_ASCII=1`) draws `row 1 | answer` and `Inspector | pinned`.

## Changes and review

`F4` opens the change view in the inspector, replacing the row view with the
files the current turn wrote. Each file line names its owner and counts
(`a.rs  agent +2 -2`); each hunk keeps the range from its `@@` header and names
the owner of its changed lines; the body numbers the new side. `F3` cycles
through the three scopes:

| Scope | What it holds | What it proves |
| --- | --- | --- |
| `changed this turn` | The files the running turn wrote, diffed from the bytes they held before the write. | Authorship. A file whose current bytes still hash to the digest its own write recorded is exactly what Niki left. |
| `working tree` | Every uncommitted change against `HEAD`. | Ownership per hunk: `agent`, `pre-existing` (no record in this turn), `mixed` (changed after the write) or `unknown` (could not be read). |
| `all files` | Every path git tracks or would track under the root, `.gitignore` respected. | Nothing until a file is read. The list names paths only, so it makes no ownership claim. |

The `all files` list starts unread: one path per line, the cursor on the
selected one, and no owner or counts. `F7` expands the selected path into its
unstaged diff, then its staged diff, then its text if git does not track it
yet; the expanded entry follows the same rule as the working tree, so its hunks
are labelled `agent`, `pre-existing`, `mixed` or `unknown`. A file with no
changes says `no changes in this file`. Up and down walk the expanded file's
hunks and then move to the next file in the list. The list stops at 500 paths
and reports the rest as withheld; expanding a path the cap left out still
reads that file.

Collection runs on its own thread, so `F4`, `F3` and `F7` answer while a turn
is still running; a newer request replaces the older one and a stale answer is
dropped rather than painted. `F7` asks for the current scope again, and in
`all files` that same request is the expansion.

`F8` pins the selected hunk by path, range and a fingerprint of its own text;
the notice reads `pinned a.rs:13-19` and the marker stays on that hunk while
new output arrives. When the file changes under the pin the note says `moved`,
`stale` or `gone`: `moved` names both ranges and the attach keeps the old one
visible, `stale` refuses to attach, and `gone` reports the path. A review
comment is never silently retargeted. `F9` writes the hunk into the draft as
`[path:start-end  owner]` followed by its `-`/`+` lines, so a correction typed
after it reaches the model with the exact evidence it names. `Enter` queues the
draft for the next turn; `Alt+Enter` steers the turn that is already running,
and `/steer <text>` does the same when the terminal consumes the chord.

## File inspector

Clicking a path in the transcript (in an answer, a tool call or a tool
result) opens that file in the inspector at the line the reference names, and
`/open <path[:line]>` does the same from the keyboard. The workspace layout
opens if it was closed. The pane is titled `File · <path>:<line>`, draws a line
number gutter, and marks the referenced line with `›` (`>` in ASCII mode),
placed a third of the way down.

On a body 100 columns wide or more the file takes half the body, beside the
conversation, so code is readable while the answer that cited it stays in view.
Below 100 columns it replaces the conversation, and `Esc` gives the
conversation back. `Up`/`Down` scroll it by a line, `PageUp`/`PageDown` by a
page, and the wheel scrolls it while the pointer is over it. `F9` (or `Enter`
and the action sheet) puts `path:line` in the draft.

The file is read once, when the pane opens, and never during a draw. Only files
inside the workspace open. A missing file, a directory, a binary file or a path
outside the workspace shows its reason instead of contents, and a file larger
than 2 MiB shows its beginning and says so. A resumed session starts from the
row view rather than a file that may have changed since.

## Checks and processes

`F11` opens the checks pane in the inspector. A row is recorded for each
`shell` call that returned a process outcome: the badge is `exited 0`,
`failed <code>`, `stopped` for a signal, or `error` when the call failed before
a process outcome existed. The badge reads the recorded exit, never the text.
This build has no test-result parser, so a zero exit is drawn as a successful
command and the detail says `assertions: not counted`; it never calls a run a
passed test.

The selected check shows the command, its working directory, duration, stdout
and stderr byte counts, whether either stream was cut at the tool cap, the
journal call id, and the edit serial it finished at. The newest 120 lines or
16 KiB of output are kept, with `[... earlier output omitted]` when more was
produced. A file mutation after the check makes the badge read `stale` and the
detail says which edit serial it belongs to; the record stays visible instead
of being deleted or presented as current evidence. The check also records a
digest of `git HEAD` and `git status` for its working directory. Edits this
process observed move the edit serial; an external edit or a branch switch
moves the digest instead, and a pane header then says the tree changed since a
check ran and asks for a rerun before the result is trusted. A check whose
working directory is outside a repository records no digest and reads
`unverified` — nothing can compare its inputs, so a bare exit is never claimed
as proof.

`F9` writes the selected check into the draft as
`[check exited 0: cargo test in /work]` followed by the bounded output, so a
question to the model names the evidence it is about. `Up`/`Down` move the
checks cursor, `PageUp`/`PageDown` scroll the selected detail, and `Ctrl+X`
does nothing outside the processes pane.

`F12` opens the processes pane. Each background process shows its id, state
(`running`, `exited`, `failed <code>`, `stopped`), elapsed time and command;
the detail shows the pid, working directory, and bounded stdout and stderr
tails with the registry's own truncation marker. `Ctrl+X` stops only the
selected process; `F9` does not attach a process. A background start is a
process, not a check: it never adds a row to the checks pane.

## Review summary

`/review` builds a Markdown summary a second person can read without the
conversation. It names the session, the workspace (the home path becomes `~`),
the model, the approval mode and the version; it lists the collected change
set with each file's owner, revision and hunks — or only the pinned hunk and
how it relates to the current view; it lists every check with the process
outcome, duration and whether it is `current` or `stale`, keeping a bounded
tail for a failed or stale one; and it names the approval that is still
waiting. It contains no conversation text, and values that look like
credentials are redacted before the text is written.

With no argument the summary is printed as a bounded preview and nothing is
written. `/review review.md` writes it inside the workspace, refuses a path
that leaves it, and never replaces an existing file: a second write of the same
name lands beside the first as `review-2.md`.

## Page preview

`/preview <url>` opens a local page in a headless browser and turns what a
terminal can show into rows: the title, the URL that settled after redirects,
the visible `h1`–`h3` headings, the visible controls with their accessible
names, and the console errors and uncaught exceptions, each bounded. The
capture carries a viewport of 1280 by 800 CSS pixels, a capture id and the
browser's product string, so two captures can be told apart and compared under
the same conditions.

The command is the only thing that starts a browser. An ordinary launch, the
settings screen and a turn never spawn one. The browser runs with a temporary
profile under the system temp directory, never the person's browser profile:
no cookies, extensions or saved credentials are read. The profile and the
process group are removed when the capture ends, including when it fails.

The browser's own sandbox stays on. On a host that disables unprivileged user
namespaces — Ubuntu 23.10 and later with AppArmor, and most containers — Chromium
exits with "No usable sandbox", and that message is reported verbatim instead of
a bare protocol error. `NIKI_PREVIEW_NO_SANDBOX=1` starts it with
`--no-sandbox`; the temporary profile and process-group cleanup still apply, but
the browser's process sandbox does not. Use that only where the trade-off is
acceptable, such as CI or a disposable container. The repository runs the
preview tests once with the sandbox enabled in its dedicated Linux sandbox job
and once with the opt-out in ordinary CI.

Nothing from the page enters the draft on its own. The notice row reports the
counts and the capture id; `/preview attach` is the explicit second action that
writes the outline — URL, headings and control names — into the draft at the
caret. With no argument, `/preview` reports the last capture, or the usage
line. Page text is untrusted data: it is displayed as text and never treated
as an instruction, and only names and routes are copied.

`niki preview <url>` prints the same capture without the app; `--json` prints
the versioned object. A missing browser exits 1 and names `NIKI_CHROMIUM`; a
refused scheme, an unreachable port and a browser that closes its pipe each
produce one error row, and the transcript, composer and inspector keep working.

`/preview shot <url> [--selector <css>]` takes a PNG instead: the whole
1280×800 viewport, or exactly the box of the first element the selector
matches. The notice reports the header size, the byte count and the capture id,
and the draft is untouched. `/preview attach-image` is the explicit second
action that adds the PNG as an image chip; `/preview compare` reads the newest
two shots and reports `identical` (same size, same bytes), `differ` (same size,
different bytes) or `unmatched` (different sizes, or not a PNG). A difference is
observed, never explained: this build has no pixel-level diff and does not
claim a cause. A shot taken before the working tree changed is labelled
`stale` when attached, and attaching never happens on its own. Whether the
endpoint accepts an image is the endpoint's decision, so the notice says that
rather than promising the model will see it. On a terminal that cannot draw
images the chip is still text and `/preview attach` still carries the semantic
outline.

The same actions exist on the command line:

```bash
niki preview <url> --screenshot page.png
niki preview <url> --screenshot box.png --selector "#box"
niki preview --compare before.png after.png
```

`--screenshot` writes the file and prints its size and path; with `--json` it
prints the versioned object with `bytes` and `path` but no inline image. A
selector that matches nothing exits 1 and names the selector. `--compare`
prints the same three states and both sizes.

Under WSL or SSH, `localhost` inside the capture is the machine running Niki,
not the machine with the browser window. Either start the dev server on this
host, forward the port from the other side, or run `niki preview` where the
server runs. There is no browser handoff yet: this inspector reads structure
and takes screenshots, it does not accept clicks or open a window.

## The busy row

While a turn runs, one line sits directly above the composer — or above the
attachment row when images are attached:

```text
✻ Running tests (12s · esc to interrupt)
```

The heading names what the turn is doing now, in two or three words. A plain
model wait reads `Thinking`, then `Thinking harder` after 12 seconds of
silence and `Taking longer` after 30; the provider reports no reasoning events,
so the later stages come from elapsed time. Concrete events replace the wait
phrase as they happen: `Writing response` while text streams, `Reading app.rs`
or `Editing lib.rs` for file tools, `Running tests` or `Linting code` for a
recognised shell command, and `Retrying request` or `Shrinking context` for
provider recovery notices. A phrase never echoes tool arguments.

The leading glyph is the phased star (see Motion); the clock is seconds, then
`1m 05s`, then `1h 00m 05s`. The clock starts on the first frame that sees a
working turn and is cleared when the turn stops, so it survives steering,
approval and cancellation without any of those paths having to remember it.
A wait for an approval clears the heading and starts a fresh `Thinking` stage
when work resumes, so time spent on the approval card is not counted as model
thinking.

The row is the answer to "what is it doing, and is it stuck?". Without it,
second two and second two hundred look identical. It never appears while the
app waits for an approval: the approval card is the thing to read then.

## The attachment row

Images attached to the next prompt take one reserved row between the busy row
and the composer:

```text
image: shot.png  842×640 png  61 kB  ·  chart.webp  1200×800 webp  4 kB
```

The `image:` label is in the accent colour; the rest is the same muted tone as
the footer. The row's height is reserved whether or not anything is attached,
so sending a prompt does not move the composer down; with nothing attached it
is zero rows. A chip in the draft — `[image #1: shot.png]` — is where that image
sits in the text, and `Backspace` over the chip drops it from both.

## Effective capabilities

The status card carries a `capabilities` row, derived from the same policy the
gate enforces — the approval mode, the shell allow-list and `--read-only` — so
what it shows is what a call meets:

```text
capabilities: reads allowed · edits asks · commands asks · network asks ·
              integrations asks · questions allowed
```

`--read-only` shows `edits denied` and the write tools are also absent from
the requests the model receives: a tool the policy refuses is never offered
for discovery. A headless run reports the same map in the `capabilities` key
of `--output-format json`. The classes are the trust documentation's: reads
(`read_file`, `list_dir`, `grep`, `glob`), edits (`write_file`, `edit_file`),
commands (the shell, user-issued `!` lines follow the same allow-list),
network (`web_fetch`, `web_search`), integrations (MCP tools) and questions
(`request_user_input`). A shell command the allow-list names runs without
asking; the row always reports the per-class default.

## The key overlay

`?` opens the key map in one column. It lists the chords in force from the live
keymap, in registry order, then a `Composer` section for the chords the composer
owns outside that registry (`/`, `tab`, `enter`, the line keys), then every
slash command with its summary. A `[keys]` override appears here with the
chord it adds, so the overlay and the footer cannot disagree. The list scrolls
with `PageUp`/`PageDown`, and the last row is always `? or escape closes; page
up and page down scroll`, even when the body is taller than the terminal.

`Ctrl+P` opens the command palette, a second way in: the same slash commands
plus the workspace actions, ranked exact name first and then fuzzily, with the
chord in force beside each action and the reason a row cannot run today. A
disabled row stays visible and explains itself instead of disappearing; `Enter`
on it does nothing.

## Glyphs

| Glyph | Where | Meaning |
| --- | --- | --- |
| `›` | composer, prompts | input starts here; `>` in ASCII mode |
| `· ✢ ✳ ✶ ✻ ✽ ✻ ✶ ✳ ✢` | busy row, state field while busy | the turn is alive, one mirrored frame per 100 ms |
| `✻` | busy row, state field | reduced motion or `progress` off: alive, not moving; `*` in ASCII mode |
| `•` / `◦` | a running call | the step is alive; dims every 600 ms |
| `⏺` | answer rows | the model's text |
| `⚙` | tool rows | the call the model made |
| `✓` | result rows | the call ran; `+` in ASCII mode |
| `×` | error rows | the call failed or was refused; `x` in ASCII mode |
| `-` | notice rows | a note from the app |

A result with nothing to show still gets a row: `✓ shell (no output)`. An empty
row would read as a lost event.

ASCII mode (`NIKI_ASCII=1`) replaces every marker with an ASCII one: `>` for the
prompt, `. : + x X * X x + :` for the loading pulse, `*`/`o` for the running-call
marker, and `#`, `+`, `x`, `-` for the result, error and notice rows.

## Motion

Every time-varying glyph lives in `rust/crates/niki-tui-live/src/motion.rs`:

| Effect | Schedule | Reduced motion |
| --- | --- | --- |
| Loading pulse (busy row) | one frame per 100 ms, ten mirrored star frames | static `✻` (`*` in ASCII) |
| Loading spinner (state field) | first frame after 150 ms, then the same ten frame pulse | static `✻` (`*` in ASCII) |
| Activity marker | `•`⇄`◦` every 600 ms | static `•` |
| Window title blink | 500 ms while waiting for an answer | static marker |

The loading pulse grows from a dot to a full star and settles back, so it reads
as a slow breath rather than a spinning wheel. Every frame is one cell wide,
so the heading beside it never shifts. A turn that finishes inside 150 ms never
shows a frame in the state field, so a fast answer does not flash one; the busy
row itself is drawn at once, so the acknowledgement is never delayed.

The event loop wakes once per 100 ms **only while a turn runs**. An idle session
draws no frames and writes no title.

`NIKI_REDUCED_MOTION=1` is the master switch. It never hides the information
that something is happening; it replaces movement with a still glyph. It also
wins over the configuration file so a recording or a CI run is deterministic.

## The terminal title

The window title is `project — state`, for example `niki-agent — working`.
States are `idle`, `working`, `needs you`, `cancelled` and `failed`. While the
turn waits for an answer the title leads with a `●`/`○` marker that blinks every
half second, so an unfocused terminal still says it needs you. ASCII mode uses
` - ` and `*`/`o`. Control characters are stripped from the project name, so a
path cannot inject a terminal escape. The title is cleared when the app leaves.

## The draft shelf

A draft that is nearly ready should survive the interruption that replaces it
with something else. `/park` files the composer under a name — the first line
when none is given — and `/drafts` lists what this workspace has filed.

Run both from the command palette (`Ctrl+P`) while the composer holds the text;
typing `/park` into a non-empty composer appends it to the prompt instead. The
shelf is per workspace: another project's drafts do not appear, and the rows
survive a restart. A row shows the name, the first line and how many images it
carries. `Enter` puts the draft back with its caret where it was parked and
re-attaches its images, `Ctrl+R` renames the highlighted row, `Delete` removes
it, and typing filters. Recall is a composer change, not a send: nothing reaches
the model until the person presses Enter themselves.

## The prompt receipt

Before sending, `/receipt` shows what the next request will carry. Run it from
the palette (`Ctrl+P`) while the draft is in the composer; typing `/receipt`
into a non-empty composer appends it to the prompt instead. The page lists each
reference still present in the draft, each image with its size and format, the
pinned revision and one pinned check or hunk, followed by a rough local estimate
of the prompt (`N lines · N chars · about N tokens`). `Up`/`Down` move, the
right pane previews the selected item, `PageUp`/`PageDown` scroll the preview,
and `d` removes it from the draft — an item that was edited in the composer is
refused with a notice rather than half-deleted. `Esc` closes.

The receipt describes the draft, not the provider: context the provider manages
itself is named as not shown, and the token count is an estimate from character
count, not the model's own accounting. The list of references comes from what
was attached during this session; after a restart the draft text and its images
survive but the per-reference labels do not, so only images appear until they
are attached again.

## Saved exercises

A comparison that worked once should not have to be retyped. `/recipe` keeps an
instruction and the command that checked it, per workspace. Run it from the
palette (`Ctrl+P`) while the draft is in the composer: the draft is saved under
its first line, together with the newest check's command, and stays in place.
With an empty composer `/recipe` lists this workspace's exercises, each with its
first line and saved command. `/recipe <name>` fills an empty composer with the
instruction and prints the verification command; `/recipe save <name>` names
the exercise explicitly; `/recipe delete <name>` removes one. Recall refuses to
replace a draft: park or clear it first.

The saved command is a preview, not an execution. Nothing runs until the
recalled instruction is sent and a shell call is approved in the usual way, and
an exercise saved before any check ran says it has no verification command.
Exercises are local rows in the session store: no model call and no comparison
state are involved.

## Takes

`/takes <prompt>` tries one prompt twice (or `/takes 3 <prompt>` three times)
without touching your working tree. Each take is a separate headless run of
Niki in its own git worktree, started from a snapshot of the tree as it is now:
uncommitted edits and untracked files are included, ignored files are not. The
takes use the session's model, instructions, allow-list and sandbox, and run in
Auto mode when the session is in Manual, because a background run has nobody
to ask; a shell command that is not allow-listed is refused, not run. Each take
spends its own tokens, so two takes cost about twice one turn.

A finished take reports one line: how it ended, the files and lines it changed,
its steps and tool calls, and the end of its answer. `/takes` lists them again,
`/takes diff <n>` draws one take's change in the transcript, `/takes keep <n>`
applies it, and `/takes drop` stops and removes them all.

`keep` applies a take only while the working tree still matches the snapshot
exactly. If anything changed since the takes started, it refuses and applies
nothing, so a keep never overwrites work done in the meantime; the take stays
for `/takes diff`. After a keep every take is removed, and the next prompt
tells the model that files changed under it.

The worktrees live under the repository's git directory (`.git/niki-takes/`),
so they never appear as untracked files. They are removed on keep, on drop,
when a new set starts, and when the app exits. If the app is killed instead,
`git worktree list` shows what was left, and
`git worktree remove --force <path>` clears it. Takes need a git repository.

## Settings

All of it is configuration, in `$NIKI_HOME/config.toml` (or `~/.niki/config.toml`):

```toml
[ui]
theme = "niki"          # niki, high-contrast, colorblind, mono
motion = "full"         # full or reduced
glyphs = "unicode"      # unicode or ascii
welcome = true          # the first-screen block
progress = true         # the phased star beside the turn state
shimmer = true          # the running-tool marker
title = true            # the terminal window title
```

Every effect defaults to on. Turning one off removes that feature, never the
information behind it: with `progress = false` the state word still says
`working`; with `welcome = false` the footer still carries the model, mode and
directory.

`/settings` opens a page with three categories: **appearance** (theme, motion,
glyphs), **effects** (welcome, progress, shimmer, title) and **keys** (the
effective chords, read-only). `Tab`/`BackTab` move between categories; a wide
terminal puts them in a rail at the left, a narrow one turns them into a header
row. Typing filters the rows through the same fuzzy matcher the command palette
uses; `Up`/`Down` move, `Enter` or space previews the next value, and `Esc`
clears the search first, steps back one category, and closes from the first
one. A preview changes the running screen but writes nothing: the row grows a
`*` and the detail line says `preview only`. `Ctrl+S` saves every staged row to
this file; `Ctrl+Z` restores them, and closing with `Esc` restores them too. The
row's source is named beside its value — `config`, `environment` or `default` —
and `NIKI_ASCII` still wins over the file for the glyph row, so a recording or a
CI run is deterministic. A session started without a configuration file still
previews and applies the change, but has nowhere to write it.

The **keys** category lists every action with the chord that currently reaches
it, including a chord added under `[keys]`; typing narrows the list by action
name, and a `[keys]` pair that no longer validates is reported above the rows.

A save keeps every other table, every comment and the file's permissions. It
lands in a temporary file beside `config.toml` and is renamed over it, so a
reader never sees a half-written file. The result is named beside the rows:
`saved to <path>`, `kept for this session; the file was not saved` or
`not saved: …`. If the file changed after the settings screen opened — another
editor, a sync tool, a second Niki — the save is refused, the staged rows stay
staged and the screen says so. `r` reloads the changed file and `Ctrl+S` retries
with the new contents; `o` overwrites the file with the staged rows only,
leaving unrelated tables and comments alone; `Esc` keeps the file and returns to
the staged rows. A file that cannot be read is reported and left untouched
rather than replaced with an empty one.

## Accessibility

- **Contrast.** Every palette is gated on WCAG AA by a test that computes the
  real ratio for body text, muted text, accents, errors, confirmation, and panel
  boundaries. `mono` carries meaning by weight and marker rather than hue.
- **Colour-blind safe.** The `colorblind` palette uses Okabe–Ito hues.
- **Reduced motion.** One switch stops every animation and leaves a static
  marker in its place.
- **ASCII.** One switch removes every non-ASCII character from the screen,
  including the composer rule and the title separator.
- **No animation before the first frame.** Nothing is drawn on a schedule an
  idle session cannot see.

## Deliberately not done

Effects that look lively but cost legibility are left out on purpose. Each was
considered and declined, not forgotten:

- **A per-cell composer animation** (a drifting starfield or travelling
  highlight in the input area). It redraws the region the person is typing in,
  which is the one place in the app where motion actively costs legibility, and
  it defeats the reduced-motion switch because the effect *is* the content.
- **Collapsible activity sections.** The transcript is append-only by design
  (a cancelled turn keeps its output); collapsing needs a height model and a
  key, and is planned with the task list rather than before it.
- **A live task checklist.** It needs a model-callable plan tool, which the
  tool registry does not have yet.

The rule behind all of them: motion may show that work is happening, and may
orient someone in the window. It may not decorate the thing they are reading.

---

Source: [`docs/niki/UI.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/docs/niki/UI.md) in the Niki Agent repository.
