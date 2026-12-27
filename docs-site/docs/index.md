---
layout: home
title: Niki Agent
titleTemplate: false

hero:
  name: Niki Agent
  text: A Rust terminal coding agent in one binary
  tagline: You say what you want; it reads your repository, edits files, runs commands, and shows you each step. It uses the model you already pay for, keeps its sessions on your own disk, and asks before it runs a shell command.
  actions:
    - theme: brand
      text: Download
      link: https://niki-site.vercel.app/download
    - theme: alt
      text: Install guide
      link: /getting-started/install
    - theme: alt
      text: Your first turn
      link: /getting-started/first-turn
    - theme: alt
      text: Providers
      link: /providers/

features:
  - title: One binary, no runtime
    details: The turn loop, tool registry, approval policy, provider adapters, MCP client, hooks, skills, session store and terminal UI are Rust crates linked into one niki executable. There is no interpreter or package manager beside it.
  - title: Your model
    details: Eleven providers have a built-in endpoint and key variable, including Anthropic, OpenAI, Google Gemini and Ollama. Any OpenAI-compatible gateway is a `[providers.<name>]` block in `config.toml`.
  - title: Your files, your machine
    details: Configuration, skills, hooks and the SQLite session store live under ~/.niki. NIKI_HOME moves the whole tree. No account, no cloud sync, and no telemetry.
  - title: A real approval gate
    details: Manual, Auto and YOLO modes, a shell allow-list, a workspace path boundary that refuses a path outside the root, and guarded Auto as the default — workspace edits and, in a trusted workspace or under the restricted sandbox, simple classified local `cargo` checks run, everything else asks.
  - title: Niki Duo (beta)
    details: A goal that finishes itself with `/goal`, plus the experimental `/duo` pair — a read-only planner lane, classified decisions and an optional tool-free decision model — behind a visible token allowance.
  - title: Headless or editor-driven
    details: niki -n runs one prompt, writes the answer to stdout and tool activity to stderr, and exits 0, 1, 2, 124 or 130. niki --acp serves the Agent Client Protocol on stdin/stdout so an editor can drive the same agent.
  - title: Accessible by construction
    details: Four palettes with WCAG contrast measured in the test suite, an ASCII glyph mode, and a reduced-motion setting that holds the phased star still.
  - title: A live terminal interface
    details: A phased-star busy row names what the turn is doing in two or three words with a live clock (`Thinking`, `Reading app.rs`, `Running tests`). Reasoning effort sits in the footer beside the mode, `/effort` switches it live, and a running call pulses its marker every 600 ms.
---

<img src="/demo.gif" width="780" style="display:block;margin:0 auto" alt="A Niki Agent turn in the terminal: the phased-star busy row names each step beside a live clock while tool calls, a failing test, an edit and a passing run leave one-line rows; the footer shows the branch and effort high.">

<p align="center"><sub>A scripted turn in the real interface: phased-star busy row with a short live activity label, the failing test and fix, and a footer carrying the model, approval mode, branch and reasoning effort.</sub></p>

## Install

Linux x86_64, macOS (Apple silicon and Intel), and Windows x86_64 have prebuilt
release archives. The [download page](https://niki-site.vercel.app/download)
detects your platform, gives the one-line installer, and lists every archive and
its checksum. To verify an archive by hand:

```bash
VERSION=2.9.0
curl -fLO "https://github.com/RavaniRoshan/niki/releases/download/v${VERSION}/niki-${VERSION}-linux-x86_64.tar.gz"
curl -fLO "https://github.com/RavaniRoshan/niki/releases/download/v${VERSION}/SHA256SUMS"
grep "niki-${VERSION}-linux-x86_64.tar.gz" SHA256SUMS | sha256sum -c -
tar -xzf "niki-${VERSION}-linux-x86_64.tar.gz"
install -m 755 "niki-${VERSION}-linux-x86_64/niki" "$HOME/.local/bin/niki"
```

`SHA256SUMS` covers every archive in the release and proves the bytes match
that release. `2.11.0-beta.2` is published as a GitHub pre-release; the newest
stable release is `2.9.0`, so unpinned installs still resolve the stable
release. Install the beta with `NIKI_VERSION=2.11.0-beta.2` (see
[Beta builds](/beta)).

macOS publishes `niki-<version>-macos-aarch64.tar.gz` and
`niki-<version>-macos-x86_64.tar.gz`; the installer chooses by `uname -m`.
Windows has a `.zip` archive. The release workflow installs every archive and
runs one headless smoke turn from the installed binary against a loopback
provider before publishing.

Then name a model in `~/.niki/config.toml` and export its key:

```toml
[models]
default = "anthropic:my-model"
```

```bash
export ANTHROPIC_API_KEY=sk-ant-...
niki
```

[Install in detail](/getting-started/install) ·
[Your first turn](/getting-started/first-turn) ·
[Every key binding](/keyboard) · [Provider setup](/providers/) ·
[Beta builds](/beta) · [Changelog](/changelog)

## Honest gaps

There is no OS sandbox by default and no general model classifier. Approval
modes decide what asks: Manual asks for every gated action, Auto runs what the
allow-list matches, writes inside the workspace and — when the workspace is
trusted or the restricted sandbox is active — simple classified local `cargo`
checks, and YOLO runs everything the policy allows. `--sandbox
restricted` puts the `shell` tool inside a Linux bubblewrap sandbox. Run Niki in
a container or under a dedicated user account when you need a hard boundary.
[Permissions](/permissions) and [Security](/security) describe the exact gate,
and [Beta builds](/beta) lists the known gaps.

The Duo control surface, the read-only planner worker and the optional decision
router are in `2.11.0-beta.2`, published as a GitHub pre-release.
The live planner is opt-in via `[duo].enabled = true`; without it `/duo` runs
the goal in the coder lane alone. [Niki Duo](/duo) lists exactly what is wired
today.

## Documentation

| | |
| --- | --- |
| [Install](/getting-started/install) | Linux, macOS and Windows release archives, plus a source build. |
| [Your first turn](/getting-started/first-turn) | Flags, exit codes, keys, themes, and headless mode. |
| [Providers](/providers/) | Eleven built-ins and any OpenAI-compatible endpoint. |
| [Permissions](/permissions) | Manual, Auto, YOLO, the allow-list, MCP approval, and hooks. |
| [Niki Duo (beta)](/duo) | `/goal`, the `/duo` control surface, decision policy, and `[duo]` settings. |
| [Keyboard reference](/keyboard) | Every binding the app acts on. |
| [Extensions](/extensions/) | Skills, hooks, and MCP servers. |
| [Architecture](/architecture) | The crates and the turn loop. |
| [Independence](/independence) | Binary, state, and environment guarantees. |
| [Security](/security) | Trust boundaries, known gaps, and hardening. |
| [Troubleshooting](/troubleshooting) | What each failure message means. |

The marketing site is at [niki-site.vercel.app](https://niki-site.vercel.app),
and the repository is
[github.com/RavaniRoshan/niki](https://github.com/RavaniRoshan/niki).
