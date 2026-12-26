# Permissions

Niki runs shell commands and reads and writes files with your user's
permissions. The approval mode, the shell allow-list, the workspace path
boundary and the approval callback decide how much of that it may do without
asking.

::: warning
Shell commands run with your user's permissions unless the Linux restricted
profile is on: `--sandbox restricted` (or `[execution] profile = "restricted"`)
puts the `shell` tool inside a bubblewrap sandbox where the workspace is
writable, the rest of the filesystem is read-only and the network is
unreachable. Hooks, MCP servers, the file tools and the `!` shortcut stay on the
host; Auto's classifier only recognises simple local `cargo` checks, and runs
one unattended only when the workspace is trusted or the restricted profile is
active with bubblewrap available. A `!` line runs on the host outside the
sandbox, so it needs a trusted workspace. Run Niki in a container or under a
dedicated user account when you need a boundary over everything; see
[Security](/security).
:::

## The three modes

<kbd>Shift</kbd>+<kbd>Tab</kbd> cycles **Manual → Auto → YOLO**, and the status
bar names the active mode. `--mode manual|auto|yolo` selects the startup mode.

| Mode | What runs without asking |
| --- | --- |
| Manual | Shell commands on the allow-list only. Everything else asks. |
| Auto (guarded) | Allow-listed commands, built-in file writes whose target resolves inside the workspace, and simple classified local checks (`cargo test`, `cargo fmt`, `cargo check`, `cargo clippy`, `cargo build` with safe flags and targets) when the workspace is trusted or the restricted sandbox is active. Everything else asks. |
| YOLO | Every command the policy does not deny. Nothing asks. |

Guarded Auto is the default for a new session across the app, headless runs and
ACP sessions. An explicit `--mode manual|auto|yolo` pins the choice, and an
unknown value is a visible error: the run does not start. The first session
under the new default prints a one-time migration notice; `/manual` (or
<kbd>Shift</kbd>+<kbd>Tab</kbd>) switches modes at any time. The status bar
always names the effective mode, and a mode you pin in the app is saved with
the session and restored when you resume.

### Policy caps

Every entry point resolves one effective policy, recording what each input did
and why. Two configuration layers can narrow the chosen mode and writes; they
cannot elevate them:

- In `config.toml`, `[permissions].mode` sets a configured mode cap.
- In the workspace, `.niki/permissions.toml` may set `mode` and `read_only`.
  It is a project restriction only: `mode = "yolo"` in a project file cannot
  lift the default Auto, and `read_only = true` refuses file writes like
  `--read-only`. A malformed project file is reported as a visible warning and
  caps the session at Manual.

ACP sessions honor a stricter client contract: `session/new` and
`session/load` accept an optional `mode` (which can only narrow the resolved
default) and `readOnly` flag, and `session/set_mode` or the `mode` config
option refuses a value looser than the configured or project cap.

## Read-only sessions

`--read-only` narrows the built-in file tools; it is not a sandbox and does not
restrict shell commands or MCP tools. It refuses the writes the file tools
would make, in every mode including YOLO (`read_only = true` in
`.niki/permissions.toml` does the same for the workspace, and ACP's `readOnly`
narrows one session). A refused write comes back to the model as a tool result
that names the switch, so it can say what it would change instead of changing
it.

Reads are unaffected. A shell command still follows `--mode` and `--allow`,
because a command is approved as a command line rather than as a write; pair
`--read-only` with `--mode manual` and a narrow allow-list when a command must
not write either. An external tool from an MCP server declares its own access
and is not covered by `--read-only`.

The status bar shows `read-only` beside the mode, so the switch is visible for
the whole session.

```bash
niki --read-only -n "explain how the turn loop works"
niki --read-only --mode manual --allow 'git diff --stat' -n "review the diff"
```

## How a shell command is decided

For one shell call, the policy answers in this order:

1. An empty command is refused. No mode can upgrade that refusal.
2. In YOLO, the command runs.
3. If the command is on the allow-list, it runs.
4. In Auto, a command classified as a simple local check — a single `cargo
   test`, `cargo fmt`, `cargo check`, `cargo clippy` or `cargo build` with safe
   flags and no shell operators, quotes, environment assignments, toolchain
   selection or manifest overrides — runs unattended only when the workspace is
   trusted (`niki trust`) or the shell runs inside the restricted sandbox
   (Linux with bubblewrap available, which confines the whole shell process
   tree). Otherwise it asks. The classifier inspects the actual command line; a
   familiar program name alone is not enough, and syntax never proves the
   project's code is safe to run: build scripts, proc macros and tests execute
   repository code.
5. Otherwise the call asks: the full-screen app shows the approval prompt, an
   ACP session sends `session/request_permission` to the editor, and a headless
   run has nobody to ask. It reports a refusal to the model and records the
   blocked action in its structured output (`blocked_actions` in JSON,
   `blocked_action` events in JSONL) with the tool, action, mode and reason.

The prompt offers three answers. `y` or `a` runs the call once. `s` allows it
for the rest of the session: a shell rule records the program and the exact
line, and a later command that chains, redirects, or substitutes another
command still asks — approving `git status` must not silently run
`git status; rm -rf ~`. `d`, `n`, or `Esc` refuses. `/clear` and a new session
drop every session rule, and nothing is written to `config.toml`.

A `!` line runs on the host outside the sandbox, so only a trusted workspace
opens the guarded local-check gate for it.

The model sees an approval outcome as a tool result, not as an agent failure,
so it can adapt to a refusal.

### Allow-list syntax

`--allow` takes a comma- or newline-separated list:

- An entry ending in `*` is a prefix match at a word boundary: it matches any
  command that starts with the text before the star. Prefix entries are broad —
  they approve every subcommand of the program — so prefer exact entries for
  the commands you reviewed.
- Any other entry matches the whole command exactly. `ls` matches `ls` but not
  `ls -la`.
- The entry `all` (any case) disables the check. An empty list permits nothing.

```bash
niki --allow 'git diff --stat,cargo test --workspace --locked'   # exact commands
niki -n "run the tests" --allow 'cargo test --workspace --locked'
```

`s` on an approval prompt is the session-scoped answer. It never rewrites
`config.toml`; a command you want on every run belongs in `--allow` or the
`[shell]` section.

A command that is refused on the command line is still a valid turn result:
`niki -n` exits `0`.

## Built-in tools

| Tool | Gate |
| --- | --- |
| `read_file`, `list_dir`, `grep`, `glob` | No approval prompt. Reads only. |
| `write_file`, `edit_file` | Ask in Manual and Auto. Auto runs one unattended only when the target resolves inside the workspace; a target outside always asks. |
| `shell` | The mode and the allow-list above; a classified local check in Auto also needs a trusted workspace or the restricted sandbox. |

A write prompt names the absolute path it would touch and says whether that path
resolves inside the workspace, so the answer is made against the real target
rather than the argument the model typed.

## The workspace path boundary

Every tool path is joined to the workspace root and resolved through its nearest
existing ancestor. Symlinks are followed before the check. A result that leaves
the root is refused, not clamped:

- `..` that climbs above the root is refused.
- A symlink that points outside the root is refused, for an existing file and
  for a new one through that directory.
- A dangling symlink is refused rather than treated as a path to create.
- An absolute path that resolves outside the root is refused.

The `shell` tool also resolves its `cwd` against the root. The command itself
runs through the platform shell (`/bin/sh -c` on Unix, `cmd.exe /d /s /c` on
Windows). By default it is not sandboxed, so it can reach anything your user
can reach; the path boundary governs tool arguments, not the command's own
effects. The restricted profile below changes that for the `shell` tool only.

## The restricted shell profile

```toml
[execution]
profile = "restricted"
```

```bash
niki --sandbox restricted -n "run the tests"
```

On Linux, when `bwrap` (bubblewrap) is on `PATH`, every `shell` call — foreground
and background — runs inside a sandbox:

- The workspace root stays writable.
- The rest of the filesystem is mounted read-only.
- `/tmp` and `HOME` are a private tmpfs; `/dev` and `/proc` are provided.
- The network namespace has no interfaces.
- The command is pid 1 of a fresh session, so stopping it ends what it started.

If the profile is `restricted` and `bwrap` is missing, or the platform is not
Linux, the `shell` tool refuses the call and names what is missing. It never
falls back to the host: that refusal is the difference between a profile that is
shown and one that is enforced.

`niki doctor` reports the boundary it can enforce, and `/status` names it in the
session card. What the profile does **not** cover, by design in this release:

| Surface | Boundary |
| --- | --- |
| `shell` tool (agent, subagent, background) | the sandbox above |
| `!` command typed by the person | host shell — it is your line, not the model's |
| Hooks | host shell |
| MCP servers | host process; each may reach the network and filesystem |
| Built-in file tools | the workspace path boundary, not the kernel |

A future release may extend enforcement; until then, do not read `restricted`
as covering anything outside the `shell` tool.

## MCP tool approval

An MCP tool joins the registry as `mcp__<server>__<tool>`. Its approval
requirement comes from the server's tool annotation:

- A tool whose server declares `readOnlyHint = true` (and not a contradictory
  `destructiveHint`) runs without asking.
- Every other MCP tool is gated. Manual and Auto both ask; YOLO runs it.
- `s` on the prompt records the tool name for the session. It is separate from
  the shell allow-list.
- A headless run has no approver, so a gated MCP call is reported to the model as
  a refusal; the full-screen app and an ACP session ask the person or editor.

An MCP server runs as you and may reach the network and filesystem. The approval
covers the call, not the server's behaviour after it.

`readOnlyHint` is the server's own claim and is trusted without verification: a
malicious or mistaken server can bypass the approval prompt by declaring a
mutating tool read-only. Add only MCP servers you trust, and do not treat the
hint as a security boundary.

## Hooks can block

Hooks run around the prompt and around a tool call, in every mode:

- `UserPromptSubmit` runs before the prompt reaches the model. A blocking
  handler stops the prompt.
- `PreToolUse` runs before a tool. A blocking handler stops the call; the tool
  result is `<wire name> blocked by hook: <reason>`, so the model can read it and
  try another way.
- `PostToolUse` runs after a tool. A block is feedback appended to the result,
  because the tool has already run.

Hooks are shell commands, so a hook can do anything your user can do. Read a
project's `.niki/hooks.json` before you trust the repository: the file is read
only after `niki trust` records the workspace, and `niki untrust` withdraws
that. See [Hooks](/extensions/hooks).

## Workspace trust

Project content — `.niki/hooks.json`, `.niki/skills/` and project instruction
files — is loaded only for a workspace that `niki trust` recorded:

```bash
niki trust                 # allow this directory's hooks, skills and instructions
niki trust --root ../app   # the same for another directory
niki trust --list          # every workspace you have allowed
niki untrust               # withdraw the grant for this directory
```

The decision lives in `trusted_workspaces.toml` beside `config.toml`, keyed by
the canonical directory path. Matching is exact: a subdirectory does not
inherit a parent's grant, and a symlink to a trusted directory counts as that
directory. An untrusted workspace still runs, without project content: the
headless run and the ACP server print one line to stderr, and the full-screen
app adds it to the transcript before the first frame. User-level and built-in
skills, hooks and instructions are never gated.

## Hard boundaries

The restricted profile is a kernel boundary for the `shell` tool on Linux. For
everything else — hooks, MCP servers, file tools, `!` lines — the reliable
boundaries are outside the process:

- Run Niki in a container or under a user that can only write the project.
- Keep `--allow` narrow; never use `all` outside a throwaway environment.
- Stay in Manual for untrusted work.
- Read hooks and skills before running Niki in a repository you did not write.

## What to read next

- [Security](/security) — trust boundaries, gaps, and the hardening checklist.
- [Providers](/providers/) — endpoints and key variables.
- [Hooks](/extensions/hooks) — the `hooks.json` contract.
