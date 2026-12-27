---
title: Beta
---

# Beta builds

Niki is usable today and still moving. A beta build is published as a tagged
GitHub pre-release: it passes the same Rust test gate as a stable release, but
a behaviour may change again before the next stable tag. Betas are for people
who want the newest fixes and are willing to report what breaks.

## Current versions

| What | Version | Where it lives |
| --- | --- | --- |
| Newest stable release | `2.9.0` | GitHub release `v2.9.0` and the unpinned one-line installer |
| Newest beta pre-release | `2.11.0-beta.2` | GitHub pre-release `v2.11.0-beta.2`; install with `NIKI_VERSION=2.11.0-beta.2` |
| Source tree | `2.11.0-beta.2` | `rust/Cargo.toml` on `niki-agent` |

`2.10.0` has no tagged GitHub release. The `2.11.0-beta.2` pre-release carries
Niki Duo (`/goal` and the experimental `/duo` control surface with its live
planner worker), guarded Auto as the default approval mode, reasoning effort,
and the workspace review upgrades. The unpinned installer still resolves the
newest stable release (`2.9.0`); to install the beta, pin it:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh \
  | NIKI_VERSION=2.11.0-beta.2 bash
```

To build it from source:

```bash
git clone https://github.com/RavaniRoshan/niki.git
cd niki/rust
cargo build --release -p niki --bin niki
./target/release/niki --version   # niki 2.11.0-beta.2
```

Requires Rust 1.89 or newer. See [Install](/getting-started/install) for the
stable one-line installer and for placing a source build on `PATH`.

## Supported platforms

The published `2.9.0` stable release and `2.11.0-beta.2` pre-release ship four
archives; the source build works on the same platforms with a Rust toolchain.

| Platform | Artifact | How it is checked |
| --- | --- | --- |
| Linux x86_64 | `niki-<version>-linux-x86_64.tar.gz` | Built in CI, installed, one headless smoke turn from the installed binary against a loopback provider, `--version` |
| WSL | The Linux archive | Same archive; not exercised on WSL in CI |
| macOS Apple silicon | `niki-<version>-macos-aarch64.tar.gz` | Built in CI, installed, one headless smoke turn from the installed binary against a loopback provider, `--version` |
| macOS Intel | `niki-<version>-macos-x86_64.tar.gz` | Built in CI, installed, one headless smoke turn from the installed binary against a loopback provider, `--version` |
| Windows x86_64 | `niki-<version>-windows-x86_64.zip` | Built in CI, installed, one headless smoke turn from the installed binary against a loopback provider, `--version` |

The macOS binaries are not notarized. A file fetched with `curl` carries no
quarantine attribute; a browser download may need the Gatekeeper prompt or
`xattr -d com.apple.quarantine`.

## Installing a beta

Pin the exact pre-release version with `NIKI_VERSION` (no leading `v`).
Pinning matters: without it the installer resolves the newest stable release,
never a pre-release.

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh \
  | NIKI_VERSION=2.11.0-beta.2 bash
```

On Windows, pass the same value to the PowerShell installer:

```powershell
$env:NIKI_VERSION = "2.11.0-beta.2"
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

The installer verifies the archive against that release's `SHA256SUMS` before
placing it under `~/.local/niki` (`%LOCALAPPDATA%\niki` on Windows). Your
configuration, sessions, and skills in `~/.niki` are untouched.

To go back to the newest stable release, install without `NIKI_VERSION`:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
```

A downgrade keeps `~/.niki`, so a session written by a newer build remains on
disk. Keep a copy of `~/.niki` if you move between builds often.

## What to try

- Install `2.9.0` (stable) or `2.11.0-beta.2` (pre-release), run `niki`, and
  complete one turn with your own provider key.
- Ask it to edit two files and run a command; answer the approval card with
  `y` (once), `s` (session), and `d` (refuse) at different moments.
- Run `niki doctor` and `niki --version`; both should agree with what you
  installed.
- Resume a session with `/resume`, fork it with `niki sessions fork <id>`, and
  archive it with `niki sessions archive <id>`.
- Try a headless turn: `niki -n "summarize this repo" --output-format jsonl`.
- On a repository with `.niki/hooks.json` or `.niki/skills/`, confirm that the
  content loads only after the startup question is answered with "Trust this
  workspace", or after `niki trust`.
- Ask for a long-running command and let the turn start it in the background;
  `/ps` should list it and `/stop <id>` should end it.
- Run an exploration session with `--read-only` and confirm a write is refused
  even in YOLO mode.
- Add a `[status_line]` program to `config.toml` and watch the footer take its
  first line; see the [status line](/status-line) page.
- In the beta, start a goal with `/goal <outcome>` and criteria lines
  (`C1: …`); each turn should end with an `unmet:` line and continue until the
  criteria hold.
- In the beta, try `/duo <outcome>` with criteria to see the
  experimental warning and the planner lane state machine; set
  `[duo].enabled = true` in `config.toml` to start the live read-only planner
  worker. See [Niki Duo](/duo) for what is wired.
- Leave the approval mode on its default for a session and confirm Auto runs
  workspace edits and simple local `cargo` checks while anything else asks.

## Known gaps

These are understood and not yet fixed in a release:

- There is no OS sandbox by default. Approval modes decide what asks; they do
  not constrain what an approved command can do, so run Niki in a container or
  under a dedicated user when you need a hard boundary. `--sandbox restricted`
  puts the `shell` tool inside a Linux bubblewrap sandbox; hooks, MCP servers,
  file tools and `!` stay on the host. Auto's classifier recognises only simple
  local `cargo` checks, not arbitrary commands, and runs one unattended only in
  a trusted workspace or under the restricted sandbox; `!` lines open that gate
  only through trust because they run on the host.
- `--read-only` refuses the file tools' writes. A shell command still follows
  the mode and the allow-list, so a read-only session that must not run a
  writing command needs `--mode manual` with a narrow allow-list. An MCP tool
  declares its own access and is not covered.
- Release archives are installed and proved with one headless loopback-provider
  smoke turn on every platform; the first live-provider turn on macOS Intel and
  Windows still depends on field reports.
- Niki Duo's live planner is opt-in: set `[duo].enabled = true` in
  `config.toml` to start the read-only planner worker beside the coder under
  the shared token ledger. Without it, `/duo` runs the goal in the coder lane
  alone and the warning says so. The optional `[duo.decision]` router is off
  by default and needs a validated model reference. See [Niki Duo](/duo).

The public [roadmap issue](https://github.com/RavaniRoshan/niki/issues/114)
tracks the same list and moves items to "Shipped" as they land.

## Report a problem

Use the [beta feedback form](https://github.com/RavaniRoshan/niki/issues/new?template=beta-feedback.yml).
Include the version (`niki --version`), your platform, the approval mode you
were in, and the smallest sequence that reproduces the problem. For anything
with a security impact, use the
[private advisory form](https://github.com/RavaniRoshan/niki/security/advisories/new)
instead.

Niki sends no telemetry and makes no automatic update check. Network requests
come from the provider and MCP servers you configure, from web tools you invoke,
and from an explicit `/update` or `niki update`.
