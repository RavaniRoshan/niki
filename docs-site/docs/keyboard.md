<!--
  Mirrored from docs/niki/KEYMAP.md by docs-site/scripts/sync-docs.mjs.
  Do not edit this copy: edit the source file and run `npm run sync`.
  source-sha256: c63262e29f65e169cf1ea03233b092997563311e3a78dfa360407dfd9d39ec1e
-->
# Niki Agent -- Keymap

These are the keys the shipped full-screen app acts on. The table is maintained
by hand from the key handler in `rust/crates/niki-tui-live/src/app.rs`; a key
that appears in the help overlay but does nothing in the app is listed at the
end rather than described as working.

## App keys

These apply when no dialog is open.

| Key | Action |
| --- | --- |
| `Enter` | Send the prompt. While a turn runs, queue it for when that turn ends. With the workspace inspector focused and an empty composer, open the actions for the selected row, hunk or check. With a command or argument list open, Enter sends what you typed: a full command name or alias runs as typed even when the list ranks another row first. It runs the highlighted row only after you move the highlight with `Up`/`Down`, or when the typed word is a fragment such as `/con` that names no command. |
| `Alt+Enter` | Insert a newline. While a turn runs, steer that turn with the draft instead (`/steer` is the slash-command fallback). |
| `Ctrl+Enter` | Steer the running turn, when the terminal reports the chord (`/steer` is the slash-command fallback). |
| `Shift+Enter` | Insert a newline instead of sending. |
| `Tab` | Put the highlighted slash command in the draft, when the command list is open. On an argument list (`/model `, `/theme `, `/effort `, `/takes `, `/stop `), put the highlighted value in the draft. |
| `Esc` | First cancel a pane resize in flight, putting its starting sizes back. With the workspace open, close its top layer: a maximized inspector first, then a focused activity dock, then the inspector, then a focused pane. Otherwise close the command list first, then clear a non-empty draft; with an empty draft, stop the running turn. A second `Esc` within two seconds of the first restores the last prompt. |
| `Ctrl+C` | Close an open dialog and stop the running turn. It does not leave the app. |
| `Ctrl+D` | Leave the app. |
| `Ctrl+E` | Show every tool row in the transcript, or fold each run of more than three back to its newest three. Nothing is lost either way: the rows stay in the conversation and `Ctrl+T` opens all of it. |
| `Ctrl+G` | Open the draft in `$VISUAL`, then `$EDITOR`, then `vi` (`notepad` on Windows). What you save replaces the draft. |
| `Ctrl+N` | Start a fresh session in place: clears the transcript and the queue, and asks for approvals again. |
| `Ctrl+P` | Open the command palette: every slash command and workspace action, ranked exact name first, with the chord in force and the reason a row cannot run. `Enter` runs the highlight. |
| `Ctrl+R` | Open the session browser, the same list `/threads` draws. |
| `Ctrl+T` | Open the whole conversation in a scrollable overlay: `Up`/`Down`, `PageUp`/`PageDown`, `Home`/`End`, `Esc` closes. |
| `Ctrl+V` | Attach the image on the clipboard to the next prompt. |
| `Ctrl+Y` | Copy the newest answer to the terminal clipboard (OSC 52). `NIKI_NO_CLIPBOARD=1` turns it off. |
| `F1` | Open the key list. `?` does the same from an empty composer. |
| `F2` / `Alt+R` | Resize a workspace pane boundary with the keyboard. Arrows move the boundary beside the focused pane, `Tab`/`Shift+Tab` choose another boundary, `Enter` keeps the new sizes and `Esc` restores the sizes the mode started from. |
| `F3` / `Alt+S` | In the change view, switch scope between `changed this turn`, `working tree` and `all files`. |
| `F4` / `Alt+C` | Open the change view: the files the current turn wrote, the owner of each hunk and its lines. |
| `F5` / `Alt+W` | Open or close the workspace layout. |
| `F6` / `Alt+N` | Move focus to the next workspace pane the width can show. |
| `Ctrl+Tab` / `Alt+Right` | Show the next inspector tab, while the inspector has focus. `Ctrl+BackTab` / `Alt+Left` show the previous one. |
| `Ctrl+W` | Close the showing document tab, while the inspector has focus. A closed document reopens with the `tab-reopen` palette action. |
| `F7` / `Alt+I` | Open the inspector on the selected row, expand the selected `all files` entry, or collect the change view's current scope again. |
| `F8` / `Alt+P` | Pin the inspected row or hunk so new output cannot move it. |
| `F9` / `Alt+A` | Put the inspected row or hunk in the draft, at the caret. |
| `F10` / `Alt+M` | Let the inspector fill the body, or give it back. |
| `F11` / `Alt+T` | Show the checks pane: what each shell call did, its exit, bounded output and whether a later edit made it stale. |
| `F12` / `Alt+J` | Show the processes pane: background shell work, its id, state and bounded stdout/stderr tails. |
| `Ctrl+X` | Stop the process selected in the processes pane. No other process is touched. |
| `Alt+X` | Switch the composer recipient between `@coder` and `@planner` (the `target` action). Each lane keeps its own draft and cursor; the composer rule names the active recipient. |
| `Ctrl+Z` | Undo the last run of edits in the draft. A word typed in one go, or a run of backspaces, comes back in one press. |
| `Ctrl+Shift+Z` / `Alt+Z` | Redo the last undone run. `Alt+Z` is there for terminals that do not report the shift bit with `Ctrl`. |
| `Shift+Tab` | Cycle Manual, Auto and YOLO. |
| `?` | Open the key list, when the composer is empty. |
| `PageUp` / `PageDown` | Scroll the transcript one page, or the selected check or process detail, or the open file, when its pane has focus. |
| `Up` / `Down` | Move the command-list highlight while it is open; with the workspace open and an empty composer, move the selected row or rail entry; take a queued prompt back into an empty composer while a turn runs; recall older prompts in an empty composer; otherwise move the cursor between lines. |
| `Home` / `End` | Move the cursor to the start or end of its line. |
| `Backspace` / `Delete` | Delete the character before or after the cursor. |
| Mouse wheel | Scroll the transcript, or the open file while the pointer is over the file inspector. |
| Drag a pane boundary | Resize the rail, inspector or activity dock. The drag follows the pointer outside the boundary's own cell and ends where the button comes up; `Esc` mid-drag restores the starting sizes. |
| Click a pane or tab | Focus that pane; clicking an activity tab in the dock's title or a label in the inspector's tab strip selects it, and the `×` at a document tab's end closes it. |
| Click a path | Open the file a transcript line names (`src/a.rs`, `src/a.rs:42`, `src/a.rs:42:7`, `src/a.rs#L42`) in the file inspector beside the chat, at that line. Only a file inside the workspace opens; a click anywhere else does nothing. Hold `Shift` to select text instead, as with any mouse-aware terminal app. |

Each review key has an `Alt` chord beside its function key, for keyboards that
send `F3`–`F12` only with `Fn` held and terminals that keep them. On macOS,
turn on "Use Option as Meta key" (Terminal) or set Option to send `Esc+`
(iTerm2) for the `Alt` chords to reach Niki. Any chord can be added under
`[keys]` in `config.toml`.

A modal is answered before the app keys: while a dialog is open, every key goes
to it except `Ctrl+C` (close it and cancel the turn) and `Ctrl+D` (leave the
app).

## Remapping keys

A `[keys]` table in `config.toml` adds a chord to an action. The action's own
chord keeps working, so an override is another way in, not a replacement.

```toml
[keys]
"alt+q" = "sessions"
"ctrl+q" = "transcript"
```

The action names are `cancel`, `quit`, `new`, `sessions`, `transcript`,
`copy`, `image`, `tools`, `editor`, `help`, `mode`, `workspace`, `rail`,
`rail-files`, `rail-filter`, `dock`, `dock-next`, `dock-previous`, `resize`,
`tab-next`, `tab-previous`, `tab-close`, `tab-reopen`, `refresh-file`,
`file-search`, `review`, `focus`,
`changes`, `scope`, `inspect`, `pin`, `attach`, `maximize`, `checks`,
`processes`, `stop-process`, `target` and `back`. A chord is written the way the
help overlay spells it: `f1` to `f12`, a single character, or a combination of
`ctrl`, `shift` and `alt` joined by `+`. Quote a chord that contains `+`: TOML
reads an unquoted `ctrl+r` as a syntax error. The command palette has no action
name; its chord is fixed at `Ctrl+P`.

`Ctrl+C` and `Ctrl+D` are fixed. Neither the app nor a `[keys]` entry moves
them, and both keep working while a dialog is open.

A bad entry stops start-up with a line naming the problem, and `niki doctor`
reports the same problem as a failed `config` check:

```text
keys: "alt+q": unknown action `teleport`
```

## Composer

| Key | What it does |
| --- | --- |
| `Enter` | Send the prompt. While a turn runs, queue it for when that turn ends. With the workspace inspector focused and the composer empty, open the actions for the selected row, hunk or check. |
| `Alt+Enter` | Insert a newline. While a turn runs, steer that turn with the draft instead (`/steer` is the slash-command fallback). |
| `Ctrl+Enter` | Steer the running turn, when the terminal reports the chord (`/steer` is the slash-command fallback). |
| `Shift+Enter` | Insert a newline. |
| `Left` / `Right` | Move the cursor one character. |
| `Up` / `Down` | Move the cursor between lines, or recall an earlier prompt when the composer is empty. |
| `Home` / `End` | Move the cursor to the start or end of its line. |
| `Backspace` / `Delete` | Delete before or after the cursor. |
| `Esc` | Close the command list if it is open; otherwise clear the draft first; a further press stops the running turn. A second `Esc` within two seconds of the first, with an empty composer, restores the last prompt. |
| `Ctrl+Y` | Copy the newest answer. |
| `Ctrl+V` | Attach the image on the clipboard. The chip `[image #1: shot.png]` joins the draft; `Backspace` over it drops it. |
| `Ctrl+Z` / `Ctrl+Shift+Z` | Undo or redo the draft. Sending or clearing the draft ends the undo history. |

An unsent draft belongs to the session it was typed in: `/new`, `/resume`
and `/fork` file it away and bring back whatever you had typed in the session
they open, and a session with nothing typed starts with an empty composer.
Drafts are kept for the run of the app, not across launches.

Bracketed paste is enabled, so a multi-line paste arrives as one paste and is
inserted literally. A paste never sends the prompt. A line that starts with `/`
is a slash command; it is submitted with `Enter` like any other line.

While a turn runs, `Enter` does not send: it queues the prompt. Each queued
prompt is drawn under the transcript in a dim `queued:` row, the status bar
counts them (`queued 2`), and the first one is sent when the turn ends. A
cancelled turn (`Esc`, `Ctrl+C`) and `/clear` or `/quit` discard the queue.

`Alt+Enter` while a turn runs hands the draft to that turn instead of queueing
it: the model reads it on its next request, inside the same turn, so no second
turn starts. The line is shown in the transcript as a prompt.

`Esc` `Esc` on an empty composer restores the last prompt to the composer and
drops it, with the answer it got, from the view and from the model's history.
The saved session is left alone, so `/resume` still shows that turn.

A line that starts with `!` runs locally and never reaches the model. The
command goes through the same policy a `shell` tool call does: YOLO runs it,
Auto runs it when the shell allow-list permits, and Manual asks first. A line
with nothing after the `!` does nothing.

Accepted prompts are appended to `$NIKI_HOME/history.jsonl` (falling back to
`$HOME/.niki`), one JSON string per line; slash commands and blank prompts are
not recorded, and a line that no longer parses is skipped. `Up` in an empty
composer walks the file backwards, `Down` returns toward the draft.

An image reaches the prompt three ways: `Ctrl+V` reads the clipboard, a paste
whose whole text is one or more image paths (a dragged file arrives this way on
most terminals) attaches the file, and `/image <path>` attaches it by name. The
composer shows `[image #1: shot.png]` where the image sits in the text and the
row above the composer spells out the type and size. `Backspace` over a chip
drops it, and `Esc` forgetting the draft forgets its images too. A prompt with
images is not queued behind a running turn, because the images belong to that
one send.

## Approval prompt

The prompt appears when the policy asks about a shell command, a file write,
or a gated MCP tool. The body names the exact command, or the absolute path a
write would land on and whether it resolves inside the workspace.

| Key | Answer |
| --- | --- |
| `y` / `a` | Allow this once. |
| `s` | Allow for this session. A shell rule records the program and the exact line; a later command that chains, redirects or substitutes another command still asks. A write rule covers the tool but re-checks the workspace boundary on every call. `/clear` and a new session drop every session rule. |
| `d` / `n` | Refuse. |
| `Esc` | Refuse. There is no way to leave the prompt unanswered. |
| `Up` / `Left` / `Shift+Tab` | Move the highlight up. |
| `Down` / `Right` / `Tab` | Move the highlight down. |
| `Enter` | Take the highlighted choice. The first is "Allow this once". |

Closing the prompt without an answer counts as a refusal, so the turn never
waits on a question nobody answered.

## Read-only sessions

`niki --read-only` refuses the writes `write_file` and `edit_file` would make,
in every mode including YOLO, so no write prompt is even opened for them; the
model gets a tool result that names the switch. The status bar draws
`read-only` beside the mode for the whole session. Reads are unaffected, and a
shell command still follows the mode and the allow-list, because a command is
approved as a command line rather than as a write.

## Question prompt

The model opens this with `request_user_input`. The body shows the question,
how many choices there are and whether one answer or any number is expected. A
question whose arguments set `multi_select` lets you mark several options; one
whose arguments set `allow_freeform` adds a row you can type into.

| Key | What it does |
| --- | --- |
| `Up` / `Down` | Move the highlight through the options and the free-text row. `Left`/`Right` and `Tab`/`Shift+Tab` work too. |
| `Space` | Mark or unmark the highlighted option when the question allows several answers. |
| `Enter` | Return the marked options, the highlighted option, or the text typed on the free-text row. |
| Printable characters | Type an answer on the free-text row, when the question allows one. `q` is text, never a close key. |
| `Backspace` | Delete a typed character. |
| `PageUp` / `PageDown` | Scroll a long question; the options stay on screen. |
| `Esc` | Cancel. The model is told the question was cancelled and the turn continues. |

## Help overlay

Opened with `?` on an empty composer, or with `/help`. The top of the box is a
key map in three columns -- Compose, Session and Transcript -- followed by the
slash commands with a one-line summary each.

The map folds to two columns when three stop fitting, and to one column in a
narrow terminal, so whole chords stay readable down to a phone over ssh. The
closing hint is pinned to the last row of the box, so it stays visible when the
body scrolls past the bottom of the terminal.

| Key | What it does |
| --- | --- |
| `Esc`, `?`, `q` | Close the overlay. |
| `Up` / `Down` | Scroll one line. |
| `PageUp` / `PageDown` | Scroll ten lines. |

## Model picker

Opened with `/model`.

| Key | What it does |
| --- | --- |
| `Up`, `k` | Move the highlight up. |
| `Down`, `j` | Move the highlight down. |
| `Home` / `End` | Jump to the first or last model. |
| `Enter` | Switch to the highlighted model. |
| `Esc` | Close without changing the model. |

## Session browser

Opened with `/threads`.

| Key | What it does |
| --- | --- |
| `Up`, `k` | Move the highlight up. |
| `Down`, `j` | Move the highlight down. |
| `Home` / `End` | Jump to the first or last session. |
| `Backspace` | Remove the last filter character. |
| `Enter` | Resume the highlighted session, as `/resume <id>` does. |
| `Esc` | Close without changing anything. |

Typing filters the list case-insensitively by preview, cwd or id. Because `j`
and `k` move the highlight, type `J` or `K` to filter for those letters. A
session with no prompt previews as `(no prompt)`.

## The workspace layout

`F5` opens a second body: a sessions rail on the left, the conversation in the
middle and an inspector on the right. The width decides how much of that
survives — at 144 columns and wider all three panes sit side by side, from 100
to 143 the inspector shares the body and the rail folds away, and below 100 one
pane is shown at a time. `F6` cycles focus through the panes the width can
show; `Up`/`Down` move the selected row; `F7` opens the inspector, `F8` pins it,
`F9` puts the row in the draft, and `F10` lets the inspector fill the body.
`Esc` gives back one layer at a time.

`F11` opens the checks pane and `F12` the processes pane in the same inspector.
`Up`/`Down` move their own cursors, `PageUp`/`PageDown` scroll the selected
detail, `F9` puts the selected check in the draft, and `Ctrl+X` stops only the
selected background process.

Pane sizes are preferences, not measurements: the rail, inspector and
activity dock keep the sizes you drag or arrow them to, clamped to what the
current body can show, and widening the terminal restores the preference. The
palette actions `rail`, `dock`, `dock-next` and `dock-previous` fold and unfold
the rail and dock and walk the dock's tabs; clicking a pane, a dock tab or a
rail row focuses and selects it, and `F6` cycles focus to the dock while it is
open.

The inspector is a tab strip: `Evidence`, `Changes`, `Checks`, `Processes`
and `Review` always sit there, each document you open adds its own tab (up
to twenty-four), and a page capture adds `Preview`. The `review` palette
action opens the summary tab; `/review <path>` still writes it to a file. Switching tabs keeps every view's cursor,
scroll and search where you left it; closing a document tab keeps it
reopenable. `tab-next`, `tab-previous`, `tab-close` and `tab-reopen` are the
palette actions, and `Ctrl+Tab`, `Alt+Left`/`Alt+Right` and `Ctrl+W` are their
inspector-focused chords. Documents load in the background (a superseded
load for the same path is dropped, never painted), and the showing document
is stat-checked about once a second — an external edit earns its stale line
without swapping your text — while `refresh-file` reloads the bytes from
disk in the background (an atomic replacement or a
symlink swap is judged against the workspace again). `file-search` types a
query inside the document:
printable keys edit it, `Enter` and the arrows walk its matches, `Shift+Tab`
toggles case, and `Esc` leaves the search marked.

The rail switches between `Sessions` and `Files` with `rail-files`: Sessions
groups by project root under a heading per root, and Files is a directory
tree over the workspace index (ignore rules applied, symlinks not followed)
that opens with `Enter` or a click and folds the same way. `rail-filter`
types a filter over whichever list is showing — a flat match list in Files —
and `Enter` or `Esc` finishes it. In a ninety-cell inspector the
change view pairs old and new lines side by side; narrower it stays unified,
with the same cursor, pin and attach either way.

Starting sizes live in `[ui.workspace]` (`left_width`,
`right_width_percent`, `bottom_height`, `max_conversation_width`, `mode`,
`restore_layout`, `watch_documents`, `max_live_sessions`, `image_protocol`).
Out-of-range values name their field at startup. `mode = "workspace"` opens
the workspace at launch; `restore_layout = false` keeps these sizes over a
saved session view's. A session view still wins when the setting is absent.

The classic layout is the default: the workspace changes nothing until `F5` or
`/workspace` asks for it, and the composer, its chords and `Ctrl+E` keep their
meaning in both layouts.

## Connect a provider

Opened with `/connect`. The list holds every provider the product ships, then
`Custom endpoint` for anything OpenAI-compatible the list does not name.

| Key | What it does |
| --- | --- |
| `Up`, `k` | Move the highlight up. |
| `Down`, `j` | Move the highlight down. |
| `Home` / `End` | Jump to the first or last row. |
| `Enter` | Take the highlighted row and move to the next step. |
| `Esc` | Step back one stage; on the list, close. |

The walk is endpoint (custom rows only), key, model. A shipped provider that
needs no credential skips the key step. On the key step `Enter` with an empty
field means "use the environment variable"; on a custom endpoint it means the
endpoint is keyless. The key is written to `credentials.toml` beside the
configuration with owner-only permissions, and never to `config.toml`. The
model becomes `[models].default` and the session switches to it immediately.

## Slash commands

Type these in the composer. `/help` lists the same set. The list under the
composer matches loosely: a prefix first, then a name that contains the letters,
then a name whose letters appear in order, so `/cmpct` reaches `/compact`.

| Command | What it does |
| --- | --- |
| `/archive` | Hide a saved session from the lists — this one by default — and, when it was this one, start fresh. Nothing is deleted; `niki sessions archive --undo` restores it. |
| `/auto` | Switch to Auto approval mode without restarting. |
| `/clear` | Start a fresh session and empty the view. |
| `/compact` | Fold older rows out of the view; the session store keeps them. |
| `/connect` | Add a provider: pick one, paste its key, name a model. The key lands in `credentials.toml`, the model in `config.toml`. `/auth` is an alias. |
| `/context` | Show the conversation's size and the session's token total. |
| `/context-doctor` | Split the next request's tokens into system, tools and messages. |
| `/copy` | Copy the latest answer to the terminal clipboard. |
| `/cost` | Show the session's token totals. `/tokens` is an alias. |
| `/debug` | Show the screen's draw timings and event counts. |
| `/diff` | Show the working tree's staged, unstaged and untracked changes; `/diff staged`, `/diff unstaged`, `/diff untracked` narrow it. |
| `/docs` | Print where the documentation lives. |
| `/duo` | Show both lanes' state and the active goal, or run `/duo <outcome>` with criteria to start a goal with the planner lane enabled after the experimental warning. With `[duo].enabled = true` the live read-only planner worker runs beside the coder under one shared token ledger; `/duo sleep`, `/duo wake`, `/duo pause`, `/duo resume`, `/duo stop` and `/duo solo` control it, `/duo recap` gives a local return summary, `/duo answer <id>` answers a decision, and `/duo target coder\|planner` switches the composer recipient without losing either draft. |
| `/editor` | Compose the prompt in `$VISUAL`, then `$EDITOR`. |
| `/effort` | Set the reasoning effort for the running session: `low`, `medium`, `high` or `default`. With no argument, show the current level; the footer and `/status` card show it when set. |
| `/export` | Write the session to `niki-<id>.md` in the workspace, or to a path you give. |
| `/review` | Preview a local review summary — selected change, each check's real outcome and freshness, and the approval still waiting — or write it with `/review review.md`. It carries no conversation text, redacts the home path and credential-looking values, stays inside the workspace and never replaces a file. |
| `/feedback` | Print where to file an issue. |
| `/fork` | Copy a saved session — this one by default — and open the copy, so an experiment does not write over the conversation it came from. |
| `/goal` | Set the session's goal with `C<N>:` criteria lines; without an argument show each criterion and whether the last turn reported or freshly checked it. `/goal stop` closes the active goal. A valid final `unmet:` line advances the goal; failed or stale checks override a self-reported finish. |
| `/help` | This list. `/keys` is an alias. |
| `/init` | Write a starter `AGENTS.md` when the workspace has none. |
| `/image` | Attach an image by path; with no argument, list the images already attached. `/img` is an alias. |
| `/manual` | Switch to Manual approval mode without restarting. |
| `/mcp` | List the configured MCP servers and their state. |
| `/model` | Choose a model, or name one with `/model provider:model`. |
| `/new` | Start a fresh session; the same reset `/clear` performs, under the name people reach for. |
| `/open` | Show a workspace file in the file inspector: `/open src/lib.rs:42`. The same pane a click on a path opens. |
| `/park` | Keep the composer on the draft shelf under a name, or the first line when no name is given. Run it from `Ctrl+P` so the composer text is what gets parked. Nothing is sent. |
| `/drafts` | List the drafts parked for this workspace; `Enter` recalls one with its caret and images, `Ctrl+R` renames it, `Delete` removes it. |
| `/preview` | Read a local page's structure — title, headings, controls and console errors — in a headless browser. `/preview shot <url> [--selector <css>]` takes a PNG; `/preview attach` puts the outline in the draft, `/preview attach-image` adds the PNG, and `/preview compare` reads the newest two shots as identical, differ or unmatched. With no argument, report the last result. Nothing starts until this command runs. |
| `/ps` | List the background shell commands this session started: id, state, how long it has run and the command line. |
| `/quit` | Leave the app. `/exit` is an alias. |
| `/recap` | Summarise the conversation so far in a few sentences, written by the model. It is one notice row; nothing is added to the conversation. |
| `/receipt` | Show what the draft will send, item by item: each reference it still contains, each image, the pinned revision and a rough estimate of the prompt. `d` removes the selected item; run it from `Ctrl+P` so the draft stays in the composer. |
| `/recipe` | Keep the composer as a per-workspace exercise. Run it from `Ctrl+P` with the draft in the composer: it saves the draft under its first line with the newest check's command and leaves the draft in place. With an empty composer it lists this workspace's exercises; `/recipe <name>` fills an empty composer and prints the saved command without running it, and `/recipe delete <name>` removes one. `/recipe save <name>` names the exercise explicitly. |
| `/rename` | Name the current session; with no argument, report the current name. |
| `/resume` | List saved sessions, or resume one by id or one-based index. A restart puts back the saved selection, pin, inspected pane and scroll, and the resume names the last journaled turn, the newest check and whether the tree changed while Niki was closed. With several sessions live, `/resume` switches views instead: nothing stops, drafts and scrolls stay per session, and an approval waiting in another session is named so it can be answered in its own view. |
| `/settings` | Change the `[ui]` settings: theme, motion, glyphs and the effects. |
| `/side` | Open a side session beside this one and switch to it: empty by default, `/side evidence` shares the selected row, hunk, check or file line, and `/side snapshot` copies this conversation. The parent turn keeps running. |
| `/skills` | List the skills discovery found. |
| `/status` | Show the running session's model, mode, paths and counts. |
| `/steer <text>` | Steer the running turn with text, or `/steer @planner <text>` to give the live planner lane a note; the keyboard fallback when `Alt+Enter` or `Ctrl+Enter` is consumed by the terminal. With no turn in flight it explains instead of sending. |
| `/stop` | Ask one background process to end: `/stop 2` for the id `/ps` printed. A process that already finished says so. |
| `/theme` | Choose a palette, or cycle to the next one. |
| `/threads` | Browse saved sessions and resume the one you choose. |
| `/tools` | List the registered tools. |
| `/tour` | Walk through the workspace layout and the review keys in five steps. |
| `/takes [2\|3] <prompt>` | Try the prompt two or three times in separate git worktrees. `/takes` lists the takes, `/takes diff <n>` shows one, `/takes keep <n>` applies it if the working tree has not changed since, `/takes drop` removes them. |
| `/undo` | Put back the files the newest turn with edits changed. A file changed since that turn is left alone and named; a file the turn created is removed. The next prompt tells the model. |
| `/update` | Install the newest release over this binary. |
| `/version` | Show the version. |
| `/whats-new` | Show what this release added, in one screen. |
| `/workspace` | Open or close the workspace layout: sessions, conversation and inspector. |
| `/yolo` | Switch to YOLO approval mode without restarting. |

`/compact` asks the model to fold older turns into a summary, then keeps the
newest rows in the view. The session store keeps the original rows, so a
`/resume` shows the uncompressed record.

`/resume` redraws the selected session and gives the model back the
conversation it last had: prompts, answers, tool calls with their results, and
any summary `/compact` left, so the next turn continues where the last one
stopped. A session saved before this was recorded gets its prompts and answers
only; its tool rows stay in the store, because a row carries no tool-call id to
pair a result with.

A turn can start a shell command with `background: true` on the `shell` tool.
The turn returns at once with the process id, and the command keeps running
while the conversation continues; `/ps` and `/stop` work while a turn is
waiting on the model. Output goes nowhere because no turn is waiting for it,
and the process ends when the app closes.

## Themes

`/theme` cycles the four palettes; `/theme <name>` selects one. The names are
`niki`, `high-contrast`, `colorblind`, and `mono`; the aliases `dark`,
`default`, `light`, `colour-blind`, `monochrome`, `grey` and `gray` resolve to
the same palettes. `[ui].theme` sets the startup palette.

`NIKI_ASCII=1` draws the app with ASCII characters only.
`NIKI_REDUCED_MOTION=1` holds the phased star still without changing the layout.

Colour follows the terminal. `COLORTERM=truecolor` and terminals known to show
24-bit colour get the palette as written; any other terminal gets the nearest
of 256 colours. `NO_COLOR` (any value) or `TERM=dumb` turns colour off and
draws highlights in reverse video. `NIKI_COLOR=truecolor`, `256` or `none`
overrides the guess.

---

Source: [`docs/niki/KEYMAP.md`](https://github.com/RavaniRoshan/niki-agent/blob/niki-agent/docs/niki/KEYMAP.md) in the Niki Agent repository.
