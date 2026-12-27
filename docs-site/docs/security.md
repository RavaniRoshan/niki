<!--
  Mirrored from SECURITY.md by docs-site/scripts/sync-docs.mjs.
  Do not edit this copy: edit the source file and run `npm run sync`.
  source-sha256: 43981c66e765f4eaa3568e97996a01df245727888ce066cf5bce64bcefcead80
-->
# Security policy

Niki Agent runs commands and edits files on your machine, so its security
boundary is worth stating plainly. This page describes what the Niki Agent
binary actually does, including the gaps. The assets, attacker model, and
mitigation map are in [`THREAT_MODEL.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/THREAT_MODEL.md).

## Report a vulnerability

Do not open a public issue. GitHub private vulnerability reporting is enabled
on this repository; use it:

**https://github.com/RavaniRoshan/niki/security/advisories/new**

Include the version (`niki --version`), your platform, the smallest reproduction
you have, and what an attacker gains. If you cannot use GitHub, open a minimal
issue that asks for a private channel and contains no details.

What to expect:

| Stage | Target |
| --- | --- |
| Acknowledgement | 3 business days |
| Triage and severity | 10 business days |
| Fix for high or critical | 30 days |
| Public advisory | after a fixed release ships |

Findings stay private between you and the maintainer until a fixed release
ships; timing of the public advisory is coordinated with you first. Reporters
are credited in the advisory unless they ask not to be.

## Supported versions

| Version | Supported |
| --- | --- |
| 2.11.x (newest published pre-release: 2.11.0-beta.2) | Yes (beta) |
| 2.9.x (newest stable release: 2.9.0) | Yes |
| 2.10.x | No release published; unsupported builds |
| < 2.9 | No |

The source tree is on `2.11.0-beta.2`, published as a GitHub pre-release.
Security fixes target the published releases above; the newest stable release
remains `2.9.0`.

## What the agent can do

Niki runs shell commands and reads and writes files with your user's
permissions. On Linux, the restricted profile adds a kernel boundary around
shell commands; everywhere else, and in the default profile, the boundary is
the approval policy below.

- **Manual** asks before every gated action that is not on the shell
  allow-list: a shell command, a write, an edit, a delete, or a mutating MCP
  tool.
- **Auto** runs shell commands that match the allow-list and writes whose path
  resolves inside the workspace; a classified local `cargo` check runs
  unattended only when the workspace is trusted or the restricted sandbox is
  active, and everything else asks.
- **YOLO** runs every action the policy does not refuse, without asking.
- **Classified local checks need trust or the restricted sandbox.** Building or
  testing runs the workspace's own build scripts, proc macros and tests, so
  Auto runs a classified `cargo` check unattended only when `niki trust` has
  recorded the workspace or the shell runs inside the Linux restricted sandbox
  with bubblewrap available (which confines the whole shell process tree).
  Otherwise it asks, an explicit allow-list entry still permits it, and a
  headless run refuses it with `blocked_actions`. A `!` line runs on the host
  outside the sandbox, so only trust opens the gate for it.
- **Built-in writes are gated.** `write_file` and `edit_file` go through the
  same approval callback as a shell command; an approved write rule re-checks
  the workspace boundary on every call.
- **Mutating MCP tools are gated, with one trust shortcut.** A tool whose server
  does not declare a coherent `readOnlyHint` goes through the same approval
  callback a shell command uses. A tool the server marks read-only
  (`readOnlyHint = true`) runs without asking because that annotation is trusted
  as declared: a malicious or mistaken server can bypass the prompt by labelling
  a mutating tool read-only. Add only MCP servers you trust; the hint is the
  server's claim, not a security boundary.
- **The path boundary is enforced.** Every tool path is resolved against the
  workspace root; `..`, symlinks or an absolute path that leaves the root are
  refused, not clamped.
- **A headless run has nobody to ask.** `niki -n` installs no approval callback,
  so a gated action is reported to the model as a refusal and recorded in the
  structured output (`blocked_actions` in JSON, a `blocked_action` event in
  JSONL). An ACP session asks the editor through `session/request_permission`,
  and that answer feeds the same gate.
- **One effective-policy resolver.** Every entry point resolves the same
  guarded Auto default through one resolver with provenance. Explicit user
  pins, `[permissions].mode` in `config.toml` and `.niki/permissions.toml` in
  the workspace combine there: the configuration and project layers are caps
  and can only narrow the mode, never elevate it, and a malformed project file
  warns visibly and caps the session at Manual. Model assessments can only
  narrow behavior or request review; nothing in model output can overturn a
  deterministic denial.

- **The restricted profile** (`--sandbox restricted`, or `profile =
  "restricted"` under `[execution]`) runs every shell command inside
  bubblewrap on Linux: the workspace is writable, the rest of the filesystem is
  read-only, `/tmp` and `HOME` are private, there is no network, and the
  command starts with a cleared environment that keeps only locale, terminal
  and toolchain variables, so API keys and tokens do not reach it. Credential
  files under your home directory (`.ssh`, `.gnupg`, `.aws`, `.netrc`,
  `.git-credentials`, the `gh` and Niki configuration and others) are hidden.
  When bubblewrap is missing, or on any other operating system, the command is
  refused with a message naming the missing capability, never run on the host.
  A dedicated Linux CI job installs bubblewrap, lifts the user-namespace
  restriction for that job, proves the capability before any test runs, and
  runs the containment test with `NIKI_REQUIRE_SANDBOX=1` so it fails rather
  than skips: the test checks that an outside write and a host loopback
  listener are unreachable, that secret environment variables and fake-home
  credential files are hidden, and that a spawned descendant does not outlive
  the sandbox. The same job runs the preview browser tests with Chromium's own
  sandbox enabled.
- **`web_fetch` reaches public addresses only.** Loopback, private,
  link-local (including cloud metadata) and unique-local addresses are refused,
  whether named in the URL, reached through a redirect, or returned by DNS.

For a hard boundary on macOS or Windows, run Niki inside a container or a
dedicated user account, keep the shell allow-list narrow, and stay in Manual
mode.

## Trust boundaries

| Boundary | What crosses it |
| --- | --- |
| Built-in reads | `read_file`, `list_dir`, `grep` and `glob` run inside the workspace root in every approval mode; they change nothing. |
| File edits | `write_file` and `edit_file` ask in Manual and Auto (Auto runs a workspace write unattended), run in YOLO, and are refused in every mode under `--read-only`. A read-only session is not offered the write tools at all. |
| Shell commands | A command the model generated is approved as a line: Manual asks unless the allow-list names it; Auto allows a listed command, or a classified simple local `cargo` check (`test`, `fmt`, `check`, `clippy`, `build` with safe flags) only when the workspace is trusted or the restricted sandbox is active, and asks otherwise; YOLO runs what the policy does not refuse. A `!` line you type runs as you, on the host, whatever the configured profile is; its classified local check runs unattended only in a trusted workspace. |
| Network research | `web_fetch` and `web_search` go through the approval callback in Manual and Auto and run in YOLO. |
| Integrations | An MCP tool the server did not declare read-only meets the same approval callback; a read-only one does not. A server's `readOnlyHint` is trusted as declared, so a mislabelled mutating tool runs without asking. |
| Model provider | Your prompt, the context Niki assembles, and tool results. |
| MCP servers you configure | They run as you, with your filesystem and network access. |
| Hooks | `hooks.json` commands are shell code and run as you. A project file is read only after `niki trust` records the workspace; review it before granting that. |
| Skills | Instruction files the model reads. A skill cannot execute code by itself, but it can direct the model to call a tool, and those calls meet the same policy gate. |
| Release artifacts | `SHA256SUMS` covers every archive and the installer verifies it before installing. That checksum is integrity evidence from the same release, not independent publisher identity. Releases built by the current release workflow also carry a signed build-provenance attestation: `gh attestation verify <archive> -R RavaniRoshan/niki` proves it was built by this repository's release workflow from the tagged commit, after that commit passed the Rust gate. `v2.9.0` was published before attestation was added and has none. |
| Configuration and keys | Niki reads `config.toml`. `/connect` can store a provider key in `credentials.toml` beside it: the file is replaced atomically by a freshly created owner-only file (`0600` on Unix, an owner-only ACL for the current user on Windows), a pre-existing permissive file is tightened on the next write, a symbolic link or reparse point in its place is refused, and concurrent writers serialize on a lock file beside it; `/settings` writes the `[ui]` block back and `niki trust` writes `trusted_workspaces.toml`. A key is never written into `config.toml`. Provider keys stay out of child environments: every process Niki starts — shell tool, hooks, the `!` shell, the status line, the editor, MCP servers, the preview browser, and the git and browser probes Niki runs — is stripped of credential-shaped variables (`*_API_KEY`, `*_KEY`, `*_KEY_ID`, `*_TOKEN`, `*_SECRET`, `*_PASSWORD`, `*_PASSWD`, `*_CREDENTIAL`, `*_CREDENTIALS`, matched ASCII case-insensitively) unless `[execution].env_keep` names one exactly. A key stored by `/connect` mid-session is registered for redaction immediately. Diagnostics print the names of credential variables, never their values. |
| Network | Outbound requests go to the provider endpoint and the MCP endpoints you configure; to the page a `web_fetch` or `web_search` call names, after you approve it; to GitHub's release API when you run `niki update` or `/update`; and to the local page `/preview` opens. This build makes no automatic update check, telemetry request, pricing refresh, or remote-configuration fetch. |
| Session data | `sessions.db` holds prompts, answers and tool output under `~/.niki` (or `NIKI_HOME`). Protect that directory like any other transcript. |
| The composer | A draft is cleaned of invisible characters — the tag block, bidi overrides, zero-width spaces, joiners' non-printing neighbours — before it is sent. The cleaned text goes back into the composer with a notice, and the next Enter sends it, so an instruction hidden in a paste is never sent unseen. |

## Out of scope

- Actions you approve in Manual mode, or that a policy you configured allows.
- Vulnerabilities in a model provider's service.
- A malicious MCP server, hook or skill that you installed deliberately.
- Prompt injection that only produces actions your policy already permits;
  report the policy gap instead.

## Known gaps in this build

- Outside the Linux restricted profile there is no kernel boundary: approval
  decides what asks, not what an approved command can do. The restricted
  profile is not implemented for macOS or Windows yet.
- `--read-only` narrows the built-in file tools; it is not a sandbox and does
  not restrict shell commands or MCP tools. `--read-only` (and
  `read_only = true` in `.niki/permissions.toml` or ACP's `readOnly`) refuses
  the writes the file tools (`write_file`, `edit_file`) would make, in every
  mode including YOLO. A shell command is a run decision, not a write decision:
  it follows `--mode` and `--allow` as before, so a read-only session that
  also wants no shell writes needs `--mode manual` with a narrow allow-list.
  An external tool (MCP) declares its own access and is not covered by
  `--read-only`.
- MCP `readOnlyHint` is a trust hint, not an enforced boundary. A server that
  declares a mutating tool read-only bypasses the approval prompt for it in
  every mode, and the tool then runs with your user's permissions like the
  server itself.
- The workspace trust decision is asked once, in the app, when the workspace
  holds project content: "Trust this workspace" writes the same grant `niki
  trust` records, and declining writes nothing so the next launch asks again.
  The question starts on "Not now", so Enter alone never grants. Project hooks
  are loaded at startup, so they begin on the next launch; skills and
  instruction files are recomposed for the next turn. The decision is per
  directory and does not inherit to subdirectories.
- MCP `permissionDecision` values other than `deny` are not implemented; the
  hook runner reports them as warnings.

## Hardening checklist

```bash
niki --version                       # confirm the version you run
niki --mode manual                   # ask before every non-allow-listed command
niki --allow 'cargo test --workspace --locked'   # approve one exact reviewed command
```

`--allow` takes a comma-separated list. An entry without `*` matches that exact
command only. An entry ending in `*` is a prefix match at a word boundary: it
approves every command that starts with that text, which is broad and easy to
widen by accident. Prefer exact entries for the commands you actually reviewed.

The default is guarded Auto. Keep `[permissions].mode = "manual"` in
`config.toml` (or a workspace `.niki/permissions.toml`) when every session on
the machine or in a repository should stay stricter.

- Do not set the shell allow-list to `all` outside a throwaway container.
- Review `.niki/hooks.json` and every `.niki/skills/` directory in a repository
  before you run `niki trust` there or answer the app's question. Project hooks,
  project skills and project instruction files are not loaded until that grant
  exists; `niki trust --list` shows what you have allowed and `niki untrust`
  withdraws it.
- Keep provider keys in the environment, not in a file Niki reads.
- Run Niki as a user that cannot write outside the project when you need a hard
  boundary.

---

Source: [`SECURITY.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/SECURITY.md) in the Niki Agent repository.
