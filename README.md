<div align="center">

# niki

**A coding agent you can review and steer, in your terminal.**

See every change it makes, hunk by hunk, while it works.
Point at a line and redirect it mid-turn. Undo a turn in one command.
One native binary, eleven providers, sessions on your disk.

[![Release](https://img.shields.io/badge/release-v2.11.0-beta.2-8ec7ff?style=flat-square)](https://github.com/RavaniRoshan/niki/releases)
[![Rust](https://img.shields.io/badge/rust-2024-b7410e?style=flat-square)](rust/)
[![License: MIT](https://img.shields.io/badge/license-MIT-silver?style=flat-square)](LICENSE)

[Install](#install) · [Download](https://niki-site.vercel.app/download) · [Documentation](https://niki-docs.vercel.app) · [Changelog](https://niki-site.vercel.app/changelog) · [Beta](#beta)

</div>

<div align="center">
  <img src="intro.gif" width="1000" alt="A Niki Agent turn in the terminal: asked to add rate-limit headers and tests to the API client, Niki reads and searches the client, headers, and retry code while the phased-star busy row pulses beside a short activity label and clock, hits a failing Bash test for a missing Retry-After header, edits the source, reruns the tests (3 passed, then 14 passed), checks formatting, and closes with a settled ledger — done, 14 tests passed, 3 files changed, 0 failed. The footer shows the branch and effort high.">
</div>

<p align="center"><sub>The whole turn, played back: read and search before edit, the failing test, the fix, the passing run, one closing line. A scripted look at Niki's Guarded Auto terminal interface: the phased-star busy row names what it is doing in two or three words with a live clock, the title bar carries the step counter, and the footer shows the branch and reasoning-effort level.</sub></p>

## What it is

Niki runs in your terminal. You describe a change; it reads the repository,
proposes an edit or a command, and asks before anything the active policy does
not allow. Guarded Auto is the default: workspace edits, allow-listed commands
and simple classified local `cargo` checks in a trusted workspace or under the
restricted sandbox run without asking, and everything else waits for your
answer. Approve once, allow it for the session, or refuse —
and the model is told what you decided, so the turn continues instead of dying.

Press `F4` and the change view opens beside the conversation: every file the
turn touched, each hunk marked as the agent's, already there, or mixed, and every shell
check with its real exit code. Pin a hunk, attach it to your next line, and
`Alt+Enter` steers the correction into the turn that is still running. `/undo`
puts back the files the last turn changed, and leaves alone any file you edited
since.

While a turn runs, the busy row answers "what is it doing, and is it stuck?":
a mirrored 10-frame phased star, a phrase of two or three words — `Thinking`,
`Thinking harder` after 12 seconds, `Taking longer` after 30, `Reading
client.rs`, `Running tests` — and a live clock with the interrupt key. Reasoning
effort is one setting (`[models].effort`, `--effort`, `/effort`) and the footer
carries `effort high` beside the approval mode, branch and directory.

It is one native executable built from [`rust/`](rust/): the turn loop, the
providers, the tools, the policy, the sessions, the MCP client, and the
full-screen UI. There is no interpreter to install, no virtual environment to
create, and nothing to resolve on first run.

No account, no telemetry, no subscription. You bring a key for the model you
already pay for, or point Niki at a local daemon.

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
niki
```

No key is needed to look around: the first launch lands on a working composer
with the current folder, model, and approval mode already named. Add a key when
you want it to work, or `/connect` inside the app to pick a provider and paste
one:

```bash
export ANTHROPIC_API_KEY=sk-ant-...
```

To try it for free, run a local model with [Ollama](https://ollama.com) (no
key, no account), or use a free-tier key from Groq or NVIDIA:

```bash
ollama pull qwen2.5-coder:7b
OLLAMA_CONTEXT_LENGTH=32768 ollama serve   # Ollama's default window is small
niki --model ollama:qwen2.5-coder:7b
```

## What's new in the 2.11 beta

`2.11.0-beta.2` is published as a GitHub pre-release. The newest stable
release is still `2.9.0`, so the unpinned installer keeps installing the
stable release; install the beta with `NIKI_VERSION=2.11.0-beta.2`. See
[Beta](#beta).

- **Niki Duo (beta).** `/duo <outcome>` switches on the experimental planning
  lane after a visible token warning. The planner is a separate, read-only
  worker — evidence tools only — that runs beside the coder under one shared
  token ledger; decisions are classified from routine to authority with
  authorized defaults, and `@planner` / `@coder` address either lane with its
  own draft. `Alt+X` and `/duo target coder|planner` switch the active
  recipient without losing either draft. Set `[duo].enabled = true` in
  `config.toml` to run the live planner worker; without it `/duo` runs the goal
  in the coder lane alone and says so. `/duo` shows lane status, `/duo sleep`,
  `/duo wake`, `/duo pause` and `/duo resume` control the planner, `/duo recap`
  gives a local return summary, and `/duo stop` / `/duo solo` close the pair.
  See [Niki Duo](https://niki-docs.vercel.app/duo).
- **Goals that finish themselves.** `/goal <outcome>` accepts criteria lines
  shaped `C1: what must be true`, and the session keeps working through them
  until every criterion holds with evidence. A turn ends with an `unmet:` line;
  invalid or stale reports cannot close a goal, a failed or stale check
  overrides a self-reported success, and finite brakes stop repeated failure,
  incomplete turns and non-progress. The goal survives a restart.
- **Guarded Auto is the default.** Workspace edits, allow-listed commands and
  simple classified local `cargo` checks (in a trusted workspace or under the
  restricted sandbox) run without asking; everything else asks. Configured and
  project policy layers can only narrow the mode.
- **A workspace you can see.** Resizable panes and an activity dock, inspector
  tabs with split diffs and in-place search, concurrent sessions via `/side`,
  clickable transcript paths, in-memory `recall`, `niki mcp` CLI management and
  more.
- **Optional decision models.** `[duo.decision]` configures an optional small,
  stateless, tool-free model for bounded routine judgments, off by default. When
  enabled with a validated model, the turn loop routes low-risk tasks such as
  deduplicating planner findings through the validated, cached router inside the
  shared Duo allowance, with bounded fallback and no permission changes.

## Why this one

A generic agent gives you a chat box and a lot of motion. Niki is built around
what a long session actually costs you: attention, trust, and startup time.

| | |
| --- | --- |
| **See what changed, as it changes** | `F4` puts the turn's files and hunks beside the conversation. Ownership comes from digests taken at the moment of each write, not from `git status`, so a hunk that was already there is never labelled as the agent's. |
| **Steer mid-turn** | `F8` pins a hunk, `F9` attaches it to the draft, and `Alt+Enter` sends the correction into the turn that is running; `Enter` queues it for the next one. |
| **Try it twice, keep one** | `/takes <prompt>` runs the prompt two or three times in separate git worktrees. Compare the takes, `/takes keep <n>` the best one; it lands only if your tree has not changed since. |
| **Undo a turn** | `/undo` restores every file the last editing turn changed and removes the ones it created, unless you changed them since, and tells the model what went back. |
| **Long sessions keep working** | Before a request would overflow the model's context, Niki clears older tool output and summarises earlier turns on its own, and says so. |
| **The gate is the product** | Every gated action arrives as a card that names the command or the absolute path, says whether it resolves inside the workspace, offers *allow once / allow for this session / refuse*, and keeps the conversation on screen behind it. |
| **One binary, no runtime** | The turn loop, providers, tools, policy, sessions, MCP, and UI compile into a single executable. The release archive is about 5 MiB and needs nothing else installed. |
| **Open providers, no proxy** | Eleven providers are built in — Anthropic, OpenAI, Gemini, Groq, OpenRouter, Together, DeepSeek, NVIDIA, Mistral, xAI, Ollama — plus any OpenAI-compatible endpoint by config. `/connect` picks one, stores the key, and switches the session without leaving the terminal. You pay your provider directly; there is no billing layer in between. |
| **Local by conviction** | Sessions, skills, credentials, and the trust store live in `~/.niki`. No account, no cloud sync, no automatic update check, no remote config. |
| **Starts in milliseconds** | `niki --version` returns in 1.8 ms on a Ryzen 7 4800H (mean of 20 runs after 5 warm-ups); there is no interpreter to boot and no import graph to warm. |
| **Quiet by default** | An idle session draws a welcome block and one composer rule, not a box. Tool output collapses to a row you can open. |
| **Delegation with a budget** | The `task` tool gives one child agent a fresh history, a fixed step budget, and no way to spawn further children. |
| **Reaches the web, with consent** | `web_search` and `web_fetch` are built-in; the first call goes through the same approval card as a shell command, so nothing leaves the machine unasked. |
| **Takes images, not just text** | `Ctrl+V` takes a clipboard screenshot, a pasted path or a dragged file attaches it, `/image` names one, and `niki -n "…" --image shot.png` does it headlessly. PNG, JPEG, GIF and WebP go to the model as its native image block; `read_file` on an image hands it back the same way, so the model can look at what it just rendered. |
| **Scriptable when you need it** | `niki -n` answers once on stdout; `--output-format jsonl` streams a turn as events for your own tooling. |

## Install

**Linux, WSL, and macOS**

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
```

**Windows**

```powershell
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

The installer resolves the newest published GitHub release, picks the archive
for your platform, verifies it against the release's `SHA256SUMS`, and installs
`niki` to `~/.local/niki/bin` (`%LOCALAPPDATA%\niki\bin` on Windows). It prints
the exact `export PATH=...` line to add to your shell profile; pass
`NIKI_SHELL=1` on Linux or macOS to append it to `~/.bashrc` and `~/.zshrc`.
On Windows the installer adds the directory to the current PowerShell
session's `PATH` and prints the permanent step. The unpinned installer
resolves the newest stable release (`2.9.0`). To pin a release — for example
the current beta pre-release `2.11.0-beta.2` — pass its version without a
leading `v`:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh \
  | NIKI_VERSION=2.11.0-beta.2 bash
```

```powershell
$env:NIKI_VERSION = "2.11.0-beta.2"
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

After installing, `niki --version` prints `niki 2.9.0` for the stable default
or `niki 2.11.0-beta.2` for that pin, when `~/.local/niki/bin` is on `PATH`.
To remove Niki, delete `~/.local/niki` and `~/.niki`
(`%LOCALAPPDATA%\niki` and `%USERPROFILE%\.niki` on Windows), remove any
`~/.local/bin/niki` you placed by hand, and delete the added `PATH` line from
your shell profile or Windows user environment.

Every archive, its size, its checksum, and the one-line verification command are
on the [download page](https://niki-site.vercel.app/download). The release
workflow installs every archive and runs one headless turn from the installed
binary on Linux, macOS (Apple silicon and Intel) and Windows. The
[beta page](https://niki-docs.vercel.app/beta) tracks platform support.

Requires a 64-bit Linux, macOS (Apple silicon or Intel), or Windows machine.
Building from source needs Rust 1.89 or newer:

```bash
git clone https://github.com/RavaniRoshan/niki.git
cd niki/rust
cargo build --release -p niki --bin niki
```

## First five minutes

```bash
niki                             # interactive session in the current directory
niki -n "summarize this repo"    # one answer on stdout, no full-screen UI
niki --help                      # every flag
```

Type a request and press Enter. `Shift+Tab` cycles approval modes, `/model`
picks a provider and model, `/effort` sets the reasoning level, `/theme` changes the palette, `/resume` restores a
saved session, `/threads` browses them, `/context` shows what the conversation
costs, `/diff` renders the working tree, and `/help` lists every command.

`AGENTS.md` and `.niki/AGENTS.md` are read from the repository root down to the
working directory, under a 32 KiB budget that truncates by line and says so.
`/init` writes a starter file only when one is missing.

The footer can be yours: `[status_line]` names a program that receives the
session as one JSON object on stdin and prints the footer lines back. It runs on
each state change, never blocks a frame, and prints as plain text. See
[Status line](https://niki-docs.vercel.app/status-line).

Project hooks, skills, and instruction files run as you, so they load only after
the workspace is trusted — `niki trust` records that from the shell, and a
workspace holding project content is asked once in the app, starting on "Not
now". `niki untrust` withdraws the grant and `niki trust --list` shows what you
allowed.

## The approval gate

`Shift+Tab` cycles **Manual → Auto → YOLO**; the status bar names the active
mode.

| Mode | What runs without asking first |
| --- | --- |
| Manual | Every gated action asks, except shell commands on the allow-list. |
| Auto (default) | Allow-listed shell commands, writes inside the workspace, and simple classified local `cargo` checks in a trusted workspace or under the restricted sandbox run; everything else asks. |
| YOLO | Everything the policy allows runs unsupervised. |

Guarded Auto is the default across the app, headless runs and ACP sessions.
Building or testing executes the workspace's own code, so an untrusted host
workspace asks before a classified local check and a headless run refuses it;
`niki trust` or the Linux restricted sandbox opens that gate. Explicit
`--mode`, `[permissions].mode` in config and `.niki/permissions.toml`
in the workspace combine through one resolver: the configured and project
layers are caps that can only narrow the mode, never elevate it, and a
malformed project file warns and stays at Manual.

None of the modes is a sandbox: Niki runs with your user's permissions. The
workspace path boundary keeps file tools inside the project unless the
configuration widens it. A headless run has nobody to ask, so a gated action is
reported back to the model as a refusal and listed in its structured output;
pass `--allow`, `--mode yolo` or a compatible mode when that is what you want.

`--read-only` is the second axis: it refuses the writes `write_file` and
`edit_file` would make, in every mode including YOLO, so an exploration session
cannot edit the tree even if a mode would otherwise allow it. Reads still work,
and a shell command still follows `--mode` and `--allow` — pair a read-only
session with `--mode manual` and a narrow allow-list when a command must not
write either.

## Providers

Eleven providers are built in. Name the model and set the provider's key
variable:

```toml
[models]
default = "groq:openai/gpt-oss-120b"
```

Anything else with an OpenAI-compatible API is configuration, not code:

```toml
[models]
default = "moonshot:kimi-k3"

[providers.moonshot]
display_name = "Moonshot"
base_url = "https://api.moonshot.ai/v1"
api_key_env = "MOONSHOT_API_KEY"
models = ["kimi-k3", "kimi-k2.7-code"]
```

MCP servers live in the same file, with `${VAR}` expanded from the environment:

```toml
[mcp_servers.docs]
command = "npx"
args = ["-y", "@example/docs-server"]
timeout = 30
```

Setup details, gateway examples, and the full config key list are in
[`docs/niki/PROVIDERS.md`](docs/niki/PROVIDERS.md).

## Beta

Niki is usable today and still moving. A beta build is published as a tagged
GitHub pre-release: it passes the same Rust test gate as a stable release but
may change behaviour between builds.

The current beta is **`2.11.0-beta.2`**, published as a GitHub pre-release on
2026-12-27. The newest stable release remains `2.9.0`, and the unpinned
installer resolves the stable release. Install the beta by pinning its version
(no leading `v`) so a stable release is never picked up by accident:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh \
  | NIKI_VERSION=2.11.0-beta.2 bash
```

```powershell
$env:NIKI_VERSION = "2.11.0-beta.2"
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

To build the source tree instead:

```bash
git clone https://github.com/RavaniRoshan/niki.git
cd niki/rust
cargo build --release -p niki --bin niki
./target/release/niki --version   # niki 2.11.0-beta.2
```

Known gaps, the support matrix, and how to report a problem are on the
[beta page](https://niki-docs.vercel.app/beta). Feedback belongs in the
[beta feedback issue form](https://github.com/RavaniRoshan/niki/issues/new?template=beta-feedback.yml);
the [roadmap issue](https://github.com/RavaniRoshan/niki/issues/114) lists
what is shipped and what is next. Every release is written up on the
[changelog page](https://niki-site.vercel.app/changelog) and in
[`CHANGELOG.md`](CHANGELOG.md).

## Docs

| | |
| --- | --- |
| [Documentation site](https://niki-docs.vercel.app) | Install, first turn, providers, keymap, permissions, status line, security. |
| [Niki Duo](https://niki-docs.vercel.app/duo) | The opt-in planner lane, `/goal`, decision policy and `[duo]` settings. |
| [`docs/niki/KEYMAP.md`](docs/niki/KEYMAP.md) | Every key binding. |
| [`docs/niki/UI.md`](docs/niki/UI.md) | The screen, the glyphs, the motion schedule, and the `[ui]` settings. |
| [`docs/niki/ARCHITECTURE.md`](docs/niki/ARCHITECTURE.md) | How the agent, the UI, and the tools fit together. |
| [`docs/niki/INDEPENDENCE.md`](docs/niki/INDEPENDENCE.md) | Package, state, and environment guarantees. |
| [`SECURITY.md`](SECURITY.md) | How to report a vulnerability, and what is in scope. |
| [`THREAT_MODEL.md`](THREAT_MODEL.md) | Assets, attacker model, boundaries, and the mitigation map. |

## Development

```bash
cd rust
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets -- -D warnings
cargo test -j 2 --workspace
```

The workspace is split by responsibility: `niki-agent` owns the turn loop,
`niki-provider` the wire clients, `niki-tools` the filesystem and shell tools,
`niki-policy` the approval decisions, `niki-session` the SQLite history,
`niki-mcp` the MCP clients, and `niki-tui*` the full-screen app.
[`docs/niki/ARCHITECTURE.md`](docs/niki/ARCHITECTURE.md) maps the crates and the
turn loop.

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for setup, the checks CI runs, and
commit conventions. Release steps are in [`.github/RELEASING.md`](.github/RELEASING.md).

## Security

Niki runs commands and edits files with your permissions. Report
vulnerabilities privately — see [`SECURITY.md`](SECURITY.md). The assets,
attacker model, and mitigation map are in [`THREAT_MODEL.md`](THREAT_MODEL.md).
Release archives are covered by `SHA256SUMS`, and both installers verify it
before installing.
`SHA256SUMS` proves the archive bytes match the release; it is not independent
publisher proof. Releases built by the current release workflow also carry a
GitHub artifact attestation (`gh attestation verify <archive> -R
RavaniRoshan/niki`); `v2.9.0` predates that attestation.

## License

MIT. Third-party copyright notices are retained in [`NOTICE`](NOTICE).
