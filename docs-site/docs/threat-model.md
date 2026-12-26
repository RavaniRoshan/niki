<!--
  Mirrored from THREAT_MODEL.md by docs-site/scripts/sync-docs.mjs.
  Do not edit this copy: edit the source file and run `npm run sync`.
  source-sha256: 328563e96d783a501b28e1a295e636955cbcf917170a0e3eec4cf9968820753f
-->
# Threat model

This is the product threat model for Niki Agent. It lists what the product
protects, who or what can attack it, where the trust boundaries sit, and which
mechanism answers each threat. [`SECURITY.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/SECURITY.md)
remains the reporting channel and the summary of known gaps; this page is the
map behind it.

## Scope and security objectives

Niki is a terminal coding agent that reads a repository, talks to a model
provider you choose, and runs tools — file reads and writes, shell commands,
network fetches, MCP tools, hooks and subagents — on your machine with your
user's permissions. Its objectives are:

1. A gated action reaches the host only through the approval policy, in every
   entry point (full-screen app, headless `-n`, ACP, Duo lanes, subagents).
2. Untrusted repository content — instructions, hooks, skills, build scripts,
   tests — cannot grant itself permissions or widen the session policy.
3. Built-in file tools stay inside the workspace root unless configuration
   widens it.
4. Provider credentials and other secret values stay out of child processes,
   logs, diagnostics, session exports and model-visible tool output.
5. Release archives and installers deliver the bytes the release published, and
   the release pipeline cannot be bypassed by a tag, a dispatch or a direct
   push.
6. Where a kernel boundary is advertised — the Linux `restricted` profile — it
   fails closed instead of silently falling back to the host.

## Assets

| Asset | Why it matters |
| --- | --- |
| Workspace and user files | Niki can edit files; a bug or bypass can destroy or leak them. |
| Provider keys and configuration | `config.toml`, `credentials.toml`, environment variables; a leaked key is direct cost and access. |
| Session history | `sessions.db` holds prompts, answers and tool output, which may include source code or secrets. |
| Host account and network | Shell, hooks, MCP servers and preview run with your user's privileges. |
| Release and update channel | Installer, release archives, `SHA256SUMS`, attestations, tags. |
| Repository and CI | Branch rules, required checks, workflows and dependency policy. |

## Trust boundaries and attacker model

| Boundary | What is untrusted |
| --- | --- |
| Repository content | A cloned repository's code, `README`, `AGENTS.md`, `.niki/hooks.json`, `.niki/skills/`, build scripts, tests, tool output, images. An attacker can craft any of it. |
| Model output | A prompt injection in repository content, tool output, a web page, an MCP tool description or a subagent result can steer the model's next action. |
| MCP servers | Configured by the user, but their tool annotations and returned content are claims, not verified facts. |
| Network | Web pages fetched by `web_fetch`, provider responses, redirects, DNS answers, release downloads. |
| Dependencies | Crates in `Cargo.lock`, GitHub Actions used by workflows, the Rust toolchain. |
| Local environment | Other processes running as the same user are outside the boundary; the focus is a user running Niki on untrusted repositories. |

Assumptions:

- The operating system enforces file ownership and process permissions for
  your account. A compromised account, kernel or hypervisor is out of scope.
- The maintainer controls the repository, tags and release workflow; the
  branch and tag rulesets, SHA-pinned actions and required checks protect that
  control from a careless or malicious pull request.
- An MCP server, hook or skill you deliberately install is trusted software
  running as you unless stated otherwise.
- The model provider is a service you chose; TLS and its host security are
  assumed sound.
- No automatic update check, telemetry or remote configuration fetch exists in
  this build, so none of those is an attack surface.

## Threats and mitigations

| Area | Threat | Mitigation | Where it lives |
| --- | --- | --- | --- |
| Policy resolution | A project or config layer widens the mode or writes. | One effective-policy resolver with provenance. Config and `.niki/permissions.toml` are caps only; a malformed project file warns and caps at Manual. ACP refuses loosening a session beyond the cap. | `rust/crates/niki-policy/src/effective.rs`, `rust/crates/niki-config/src/lib.rs` |
| Approval modes | A model action runs without the user's decision. | Manual asks apart from allow-listed commands; guarded Auto allows listed commands, workspace writes and classified checks only through the trust-or-sandbox gate and asks otherwise; YOLO runs what the policy does not refuse. Headless has no approver, so gated calls are refused and reported (`blocked_actions`); ACP asks through `session/request_permission`. Approval prompts name the exact command or absolute path, and an Auto prompt for a local check in an untrusted workspace says why it is asking. | `rust/crates/niki-policy`, `rust/crates/niki-agent`, `rust/crates/niki-acp` |
| Classified local checks | A build or test runs repository-controlled code without approval. | Guarded Auto classifies simple local `cargo` commands (`test`, `fmt`, `check`, `clippy`, `build`) from syntax, then opens the unattended gate only when the workspace is trusted or the restricted profile is active with bubblewrap available (confining the whole shell process tree). Otherwise it asks; Manual and YOLO keep their meanings. Headless refuses with `blocked_actions`, the TUI says why Auto asked, and `!` lines open the gate only through trust because they run on the host. Residual risk: trust is a workspace-wide decision, and a trusted or approved check still runs on the host outside the restricted profile with your privileges. | `rust/crates/niki-policy/src/effective.rs`, `rust/crates/niki-agent/src/turn.rs`, `rust/crates/niki/src/bin/niki.rs`, `rust/crates/niki-tui-live/src/app.rs` |
| Shell allow-list | A chained, quoted or rewritten command rides an allow-listed entry. | An entry without `*` matches the whole command exactly; a trailing `*` is a prefix match at a word boundary. A chained command is not matched by a prefix rule. `all` disables the check and is documented as a throwaway-container-only option. The allow-list is not a shell parser or sandbox. | `rust/crates/niki-policy/src/effective.rs` |
| Workspace path boundary | Path traversal, symlink, junction or dangling link escapes the root. | Tool paths resolve against the workspace root through the nearest existing ancestor; results outside the root, including through symlinks, are refused rather than clamped. Auto's unattended writes only run when the target resolves inside the workspace. | `rust/crates/niki-workspace`, `rust/crates/niki-tools` |
| Workspace trust | Project hooks, skills or instructions execute or steer before review. | Project hooks, project skills and project instruction files load only after `niki trust` or the app's trust question. The question starts on "Not now"; the grant is keyed by canonical path and does not inherit to subdirectories. | `rust/crates/niki-config/src/trust.rs` |
| Read-only | `--read-only` is mistaken for a sandbox. | The switch refuses the writes `write_file` and `edit_file` would make in every mode, including YOLO. Shell commands still follow the mode and allow-list, and MCP tools declare their own access. The status bar shows `read-only`, and help text states the scope. | `rust/crates/niki-policy`, `rust/crates/niki/src/bin/niki.rs` |
| MCP tools | A server mutates state without approval or hides behind its annotations. | A tool without a coherent `readOnlyHint` meets the approval callback; a headless run refuses it. **Trust shortcut:** `readOnlyHint = true` is trusted as declared, so a malicious or mistaken server can bypass the prompt by labelling a mutating tool read-only. Configure only trusted servers. | `rust/crates/niki-mcp`, `rust/crates/niki-agent` |
| Restricted profile | A command escapes the workspace or reach the network. | On Linux, `bwrap` gives the `shell` tool a private mount namespace (workspace writable, rest read-only), private `/tmp` and `HOME`, no network interfaces and a cleared environment that drops credential variables and hides credential files. A missing `bwrap`, or any non-Linux host, refuses the call instead of running on the host. A dedicated Linux CI job installs `bwrap`, verifies the capability before tests, and runs the containment test with `NIKI_REQUIRE_SANDBOX=1` (fail closed) asserting outside-write denial, host loopback denial, secret-environment stripping, fake-home credential masking and descendant cleanup. The profile covers the `shell` tool only: hooks, MCP servers, file tools and `!` lines stay on the host. macOS and Windows have no restricted profile. | `rust/crates/niki-exec`, `rust/crates/niki-tools`, `.github/workflows/ci.yml` |
| Duo planner | A second agent widens its role. | The planner registry contains only `read_file`, `list_dir`, `grep` and `glob`; every other tool is refused by name at dispatch, and its mode cannot be widened by model output or session state. Duo is experimental and opt-in. | `rust/crates/niki-agent/src/planner.rs`, `rust/crates/niki-agent/src/turn.rs` |
| Web fetch | SSRF to loopback, private networks or cloud metadata. | `web_fetch` accepts public addresses only; loopback, private, link-local and unique-local addresses are refused whether in the URL, a redirect or a DNS answer. Output is bounded. | `rust/crates/niki-tools/src/tools/web.rs` |
| Credentials | Keys leak into child processes, logs, diagnostics or files. | Provider keys are read from the environment or `credentials.toml`; keys are never written into `config.toml`. Every spawned process — shell, hooks, `!`, status line, editor, MCP, preview, git and browser probes — has credential-shaped variables (`*_API_KEY`, `*_KEY`, `*_KEY_ID`, `*_TOKEN`, `*_SECRET`, `*_PASSWORD`, `*_PASSWD`, `*_CREDENTIAL`, `*_CREDENTIALS`, ASCII case-insensitive) stripped unless `[execution].env_keep` names one exactly. Diagnostics print variable names, never values. `credentials.toml` is replaced atomically by a freshly created owner-only file (`0600` on Unix, an owner-only ACL for the current user set on the new file on Windows), so a pre-existing permissive file is tightened by the next write; a symbolic link or reparse point in its place is refused, and concurrent writers serialize on a lock file beside it. A key stored by `/connect` mid-session is registered for redaction like one read at start-up. | `rust/crates/niki-config/src/credentials.rs`, `rust/crates/niki-exec` |
| Session data | Transcripts leak locally. | Sessions live in SQLite under `~/.niki` (or `NIKI_HOME`), protected by ordinary user file permissions; they are not encrypted. Treat the directory like a shell history or transcript. | `rust/crates/niki-session` |
| Prompt injection | Untrusted text makes the model grant itself actions or expose secrets. | Gated actions always meet the policy gate and show exact commands or paths; untrusted content cannot widen the mode, the allow-list or the path boundary. Invisible characters pasted into the composer are stripped before sending. Injection that only causes actions your policy already permits is outside the gate, as stated in `SECURITY.md`. | `rust/crates/niki-policy`, `rust/crates/niki-tui`, `SECURITY.md` |
| Hooks | Hook scripts run arbitrary shell code. | Hooks are shell code and run as you. Project hooks require workspace trust; user-level hooks are user-installed. Hook output is data returned to the model, not an authority grant. | `rust/crates/niki-hooks`, `rust/crates/niki-config/src/trust.rs` |
| Installer and releases | A tampered archive, partial download or interrupted install replaces a working binary. | Installers resolve the canonical repository slug over HTTPS, verify the archive against the release's `SHA256SUMS`, extract safely (no traversal or symlink escape), and replace the binary atomically only after verification. Local archives verify their sidecar checksum unless an explicit opt-in bypass is used. Checksums prove integrity of one release, not independent publisher identity; current releases carry a GitHub build-provenance attestation verifiable with the pinned repository, workflow and source digest. `v2.9.0` predates attestation. | `install/install.sh`, `install/install.ps1`, `.github/workflows/niki-release.yml` |
| Update | A network attacker swaps the binary during `niki update`. | `niki update` discovers the release, verifies the archive digest against the release's `SHA256SUMS` before writing, and replaces the executable with a single rename. | `rust/crates/niki-update` |
| Repository and CI | A pull request bypasses checks, a tag skips gates, or a compromised action runs in CI. | `niki-agent` is protected by a ruleset (required checks, conversation resolution, squash-only, no direct push, no force push or deletion, no bypass actors); `v*` tags cannot be deleted, moved or force-pushed. Every workflow action is pinned to a full commit SHA and SHA pinning is required. Release promotion requires Linux and native macOS/Windows gates, `cargo deny`, docs and site builds, a verified draft candidate and post-publish checks. Private vulnerability reporting is enabled. | `.github/workflows`, `AGENTS.md` |
| Dependencies | A vulnerable or mislicensed crate ships. | `Cargo.lock` is committed and builds use `--locked`; `cargo deny` checks advisories, bans, licences and sources, blocking releases and failing closed if the advisory database is unreachable. Pull-request advisory findings stay visible without blocking ordinary PRs. | `rust/deny.toml`, `.github/workflows/ci.yml` |

## Out of scope

- Actions you approve in Manual mode, or that a policy you configured allows.
- A compromised OS account, kernel, hypervisor or physical attacker.
- A malicious model provider, MCP server, hook or skill you installed
  deliberately.
- Prompt injection that only produces actions your policy already permits;
  report the policy gap instead.
- Formal verification, a third-party audit, or a claim of zero
  vulnerabilities. No such claim is made.

## Known limitations

These match the gaps listed in `SECURITY.md`; report a policy gap through the
private advisory channel.

- Outside the Linux `restricted` profile there is no kernel boundary. Approval
  decides what asks, not what an approved command can do. Host-mode approval is
  not containment.
- The `restricted` profile is Linux-only and covers the `shell` tool only;
  hooks, MCP servers, built-in file tools and `!` lines stay on the host.
- Guarded Auto's classified `cargo` checks run unattended only for a trusted
  workspace or inside the Linux restricted sandbox; an approved or trusted
  check still executes workspace code with your privileges on the host.
- MCP `readOnlyHint` is a trust hint a server can misstate; a mislabelled
  mutating tool runs without an approval prompt.
- `--read-only` refuses built-in file writes only; it does not restrict shell
  commands or MCP tools.
- Session history is stored unencrypted under `~/.niki`.
- `v2.9.0` was published before build-provenance attestations were added.

## Reporting and verification

Report suspected vulnerabilities privately through
[GitHub security advisories](https://github.com/RavaniRoshan/niki/security/advisories/new).
The disclosure policy and response targets are in `SECURITY.md`. Mitigations
above are exercised by the repository's unit, integration and workflow tests
and by the release pipeline; passing tests and green CI describe the tested
checks, not a proof that no vulnerability exists.

---

Source: [`THREAT_MODEL.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/THREAT_MODEL.md) in the Niki Agent repository.
