# Your first turn

## Configure a model

The full-screen app opens without one: you can read the help, change settings and
connect a provider first. It asks for a model when you send a prompt that needs
the model. A built-in provider needs only its endpoint (already known) and a key
in the environment; name the default model in `~/.niki/config.toml`, or run
`/connect` in the app:

```toml
[models]
default = "anthropic:my-model"
```

```bash
export ANTHROPIC_API_KEY=sk-ant-...
```

Replace the model ID with one your provider serves. The built-in providers and
their key variables are listed in [Providers](/providers/); any
OpenAI-compatible gateway is a `[providers.<name>]` block.

Without a default model and without `--model`, a headless run (`-n`) has nobody
to ask, so it exits with:

```text
niki: no model selected: set [models].default in ~/.niki/config.toml or pass --model provider:model
```

## Start a session

Open a terminal in the repository you want to work on and run:

```bash
niki
```

The session starts in the current directory, or in `--root <PATH>`. Type a
request and press <kbd>Enter</kbd>. Niki reads the repository and proposes tool
calls. New sessions start in guarded Auto: workspace file edits and — in a
trusted workspace or under the restricted sandbox — simple classified local
`cargo` checks run, while anything else — a shell command that is not on the
allow-list, a write outside the workspace, a network fetch, or a local check
in an untrusted host workspace — asks first. Pass `--mode manual` to ask before every gated action, or see
[Permissions](/permissions) for the exact gate and the policy caps.

While a turn runs, the busy row above the composer carries a phased star, a
short live phrase and a clock — `✻ Running tests (12s · esc to interrupt)` —
and a running tool call pulses its `•`/`◦` marker. `Thinking` grows to
`Thinking harder` after 12 seconds and `Taking longer` after 30. The footer
names the model, approval mode, `effort` level when set, branch, turn state and
directory; set the level with `[models].effort`, `--effort` or `/effort`.

`niki` with no `-n` opens the full-screen app and must have a terminal. When
stdout is not a terminal, use `-n`:

```text
niki: the full-screen app needs a terminal; pass -n <PROMPT> to run one prompt headlessly
```

## Flags

The turn options:

| Flag | What it does |
| --- | --- |
| `-n`, `--prompt <TEXT>` | Run one prompt headlessly and exit. Without it, the app opens. |
| `--acp` | Serve an editor over stdin/stdout. Cannot be combined with `-n`. |
| `--model <PROVIDER:MODEL>` | Select the model. Defaults to `[models].default`. |
| `--config <PATH>` | Config file. Defaults to `$NIKI_HOME/config.toml`, else `~/.niki/config.toml`. |
| `--root <PATH>` | Workspace root. Defaults to the current directory. |
| `--mode <MODE>` | `manual`, `auto`, or `yolo`. Default `auto` (guarded). |
| `--effort <LEVEL>` | `low`, `medium`, `high` or `default`. Overrides `[models].effort` for this run. |
| `--allow <SPEC>` | Comma-separated shell allow-list, e.g. `"cargo test --workspace --locked"`. |
| `--read-only` | Refuse the file tools' writes in every mode. Shell still follows `--mode` and `--allow`. |
| `--max-steps <N>` | Model turns allowed. Default 40. |
| `--system <TEXT>` | Replace the system prompt. |
| `--image <PATH>` | Attach an image to the headless prompt. Repeatable. |
| `--quiet` | Do not report tool calls or the summary on stderr. |
| `--output-format <text\|json\|jsonl>` | `text` streams the answer; `json` prints one object; `jsonl` streams one event per line. |
| `--resume <ID\|last>` | Continue a saved session by id, or the newest one. |
| `--continue` | Continue the newest session for this workspace. |
| `--ephemeral` | Save no session for this run. Cannot be combined with `--resume` or `--continue`. |
| `--system-file <PATH>` | Replace the system prompt with a file's text. |
| `--version`, `-V` | Print the version line and exit. |
| `--help`, `-h` | Print the option list and exit. |

`-q` is accepted as an alias for `--quiet`. An unknown option, a missing value,
or a positional argument is an error; the prompt is always passed with `-n`.
An unknown `--mode` is an error: the run does not start, so a typo cannot
silently change your approval mode.

## Exit status

| Code | Meaning |
| --- | --- |
| `0` | The turn finished. A refused tool is a result, not a failure. |
| `1` | A configuration, provider, or workspace failure. |
| `2` | A usage error: `--acp` combined with `-n`. |
| `124` | The step budget ran out before the model stopped calling tools. |
| `130` | Cancelled with <kbd>Ctrl</kbd>+<kbd>C</kbd>. |

## Slash commands

Type these in the composer. This is a short list; `/help` and the
[keyboard reference](/keyboard) have every command.

| Command | What it does |
| --- | --- |
| `/clear` | Start a fresh session and empty the view. |
| `/compact` | Fold older rows out of the view; the session store keeps them. |
| `/help` | The key and command list. |
| `/model` | Choose a model, or name one with `/model provider:model`. |
| `/quit` | Leave the app. |
| `/resume` | List saved sessions, or resume one by id or index. |
| `/park` | Keep the composer on the draft shelf under a name. |
| `/drafts` | Recall or remove a parked draft. |
| `/receipt` | List what the draft will send, item by item, and remove one attachment. |
| `/recipe` | Save the draft as a workspace exercise with a printed verification command; recall or delete one. |
| `/goal` | Start a bounded goal with criteria lines (`C1: …`), show its criteria, or `/goal stop` to close it. See [Niki Duo](/duo). |
| `/duo` | Experimental pair control surface: start a goal with the planner lane, show status, or `sleep`/`wake`/`pause`/`resume`/`stop`/`recap`. The live planner worker runs when `[duo].enabled = true`. See [Niki Duo](/duo). |
| `/effort` | Set the reasoning effort for the running session: `low`, `medium`, `high` or `default`. With no argument, show the current level; the footer and `/status` card show it when set. |
| `/steer <text>` | Steer the running turn when `Alt+Enter` or `Ctrl+Enter` is unavailable; `/steer @planner <text>` steers the live planner lane. |
| `/skills` | List project and user skills. |
| `/theme` | Choose a palette, or cycle to the next one. |
| `/tools` | List the registered tools. |
| `/tour` | A five-step tour of the workspace layout and the review keys. |
| `/takes <prompt>` | Try the prompt twice in separate worktrees, then `/takes keep <n>` the one you want. |
| `/undo` | Put back the files the newest turn with edits changed. A file changed since that turn is left alone and named; a file the turn created is removed. The next prompt tells the model. |
| `/version` | Show the version. |
| `/whats-new` | Show what this release added, in one screen. |

`/exit` is an alias for `/quit`, and `/keys` is an alias for `/help`.
`/compact` asks the model to summarise older turns and folds the replaced rows
out of the view; the session store keeps every message.

## Keys worth knowing

| Key | Action |
| --- | --- |
| <kbd>Enter</kbd> | Send the prompt. |
| <kbd>Alt</kbd>+<kbd>Enter</kbd>, <kbd>Shift</kbd>+<kbd>Enter</kbd> | Insert a newline. |
| <kbd>Shift</kbd>+<kbd>Tab</kbd> | Cycle manual, auto and yolo. |
| <kbd>Esc</kbd> | Clear the draft; with an empty draft, stop the running turn. |
| <kbd>?</kbd> | Open the key list when the composer is empty. |
| <kbd>y</kbd> / <kbd>n</kbd> / <kbd>a</kbd> | In the approval prompt: allow once, refuse, always allow. |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> | Close a dialog and stop the running turn. It does not leave the app. |
| <kbd>Ctrl</kbd>+<kbd>D</kbd> | Leave the app. |
| <kbd>PageUp</kbd> / <kbd>PageDown</kbd> | Scroll the transcript one page. |

Every binding is in the [keyboard reference](/keyboard).

## Review and steer while Niki works

The workspace opens when a turn needs review, and it is usable while the turn is
still running.

| Key | Action |
| --- | --- |
| <kbd>F4</kbd> | Open the change view for the current turn. |
| <kbd>F3</kbd> | Cycle the scope: this turn, the working tree, all files. |
| <kbd>F7</kbd> | Expand the selected file in the all-files scope. |
| <kbd>F8</kbd> | Pin the selected hunk; the pin is anchored to a content fingerprint and range. |
| <kbd>F9</kbd> | Attach the pinned hunk or check to the draft. |
| <kbd>Alt</kbd>+<kbd>Enter</kbd> | Steer the correction into the running turn. Plain <kbd>Enter</kbd> queues it for the next turn. |
| <kbd>F11</kbd> | Checks: every shell call with its real exit and bounded output. |
| <kbd>F12</kbd> | Processes: background work that is still running. |
| <kbd>Ctrl</kbd>+<kbd>X</kbd> | Stop the process selected in the process pane. |
| <kbd>Esc</kbd> | Close the inspector and keep the draft. |

Each hunk says who touched it — `agent`, `pre-existing`, or `mixed/unknown` when
the evidence cannot prove authorship. A check reads its process outcome, never
the tool's success: exit 0 is `exited 0`, a nonzero exit is `failed <code>`, and
an edit made after the run appends `stale`. This build has no test-result
parser, so assertion counts are not shown, and only edits made by this process
mark a result stale. A completed command is not a passed test.

The pin follows the content, not the line number: if the code moves, the review
shows the original context and offers relocation instead of silently applying
the correction to a different line.

## Keep work across a turn and a restart

These surfaces are local. None of them calls the model or runs a command.

| Action | What it does |
| --- | --- |
| `/park` from <kbd>Ctrl</kbd>+<kbd>P</kbd> | Keep the composer on the draft shelf under its first line; nothing is sent. |
| `/drafts` | Recall a parked draft with its caret and images, rename it, or delete it. |
| `/receipt` from <kbd>Ctrl</kbd>+<kbd>P</kbd> | List what the draft will send — tracked references, images, the pinned revision and a rough token estimate — and remove one item. |
| `/recipe` from <kbd>Ctrl</kbd>+<kbd>P</kbd> | Save the draft, per workspace, with the newest check's command. `/recipe` with an empty composer lists them; a recall by name fills the composer and prints the command without running it. |
| `/resume` | Reopen a saved session. After a restart it restores the selection, pin, inspected pane and scroll, and says whether the working tree changed while Niki was closed. |

`/tour` walks the workspace and these keys in one screen, and `/whats-new`
lists what the current release added. Taken together they are the in-app
first-run guide; the full command list stays under `/help`.

## Themes and terminal settings

Four palettes are built in: `niki`, `high-contrast`, `colorblind`, and `mono`.
`/theme` cycles them, `/theme <name>` selects one, and `[ui].theme` sets the
startup palette.

```bash
NIKI_ASCII=1 niki          # draw the app with ASCII characters only
NIKI_REDUCED_MOTION=1 niki # hold the phased star still without changing the layout
NO_COLOR=1 niki            # no colour; highlights in reverse video
NIKI_COLOR=256 niki        # 256 colours where 24-bit colour is not shown
```

`/settings` opens the same values as a searchable list: type to filter, `Enter`
previews a value on the running screen, `Ctrl`+`S` saves it, and `Ctrl`+`Z` or
`Esc` restores what was there. Each row says whether the effective value came
from the file, the environment (`NIKI_ASCII`, `NIKI_REDUCED_MOTION`) or a
built-in default, and a save keeps every other table and comment in
`config.toml`.

## Headless mode

`-n/--prompt` runs one prompt and exits. The answer goes to stdout and tool
activity goes to stderr, so a pipe captures the answer and nothing else:

```bash
niki -n "summarize this repository"
niki -n "list the TODO markers" --quiet > todos.txt
niki -n "fix the failing test" --root ../other-repo --max-steps 60
```

A headless run has nobody to ask, so a shell command that the policy would ask
about is reported to the model as a refusal. Put the command on `--allow`, or
run the same prompt in the app, when you want it to proceed.

`--output-format json` prints one object instead of the streamed text, so a
script does not have to parse prose:

```bash
niki -n "list the TODO markers" --output-format json | jq -r '.answer'
```

The object carries `answer`, `steps`, `tool_calls`, `usage`, `stop`, and
`session`. `session` is the id that `--resume` takes.

A headless run saves its turn to `sessions.db` like the app does, so a later
invocation can pick the conversation up:

```bash
niki -n "now group those by file" --continue
niki -n "and only the first ten" --resume last
```

`--continue` is the newest session for the current workspace; `--resume` takes
a session id or `last`. Both apply to `-n` only — the full-screen app has its
own `/resume` command instead. A `--resume` naming an unknown session fails
with exit 1 rather than starting a new one. In the app, `/resume` lists the
saved sessions and redraws one on screen without restarting.

## Editor protocol

`--acp` serves the Agent Client Protocol on stdin/stdout, so an editor can drive
the same agent, provider and workspace. The editor answers a gated action through
`session/request_permission`. Only protocol frames may reach stdout while this
runs; warnings go to stderr. `--acp` cannot be combined with `-n`:

```text
niki: --acp and -n cannot be combined; --acp serves an editor on stdin/stdout and -n runs one prompt
```

This build emits text and tool-call updates but no reasoning chunks, accepts text
and image prompt blocks (audio is refused), ignores `mcpServers` and
`additionalDirectories` in the protocol, and `session/load` now restores the
model's context as well as redrawing the transcript. Tools still come from
`config.toml` at startup. The workspace comes from the editor's session `cwd`,
not from `--root`.

## Where your session lives

```text
~/.niki/
  config.toml            # providers, default model, theme, MCP servers
  hooks.json             # user lifecycle hooks
  skills/                # user skills
  sessions.db            # SQLite transcript store
```

`NIKI_HOME` moves the whole tree. The full-screen app opens `sessions.db` and
writes every completed turn; `/resume` lists the sessions it holds. A project
can also carry `.niki/hooks.json` and `.niki/skills/`.

Next: [Permissions](/permissions) explains what the three approval modes let
through.
