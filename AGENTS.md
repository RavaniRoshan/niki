# Niki Agent repository guide

Niki Agent is a terminal coding agent. The product is one native executable
built from `rust/`: the turn loop, the built-in providers, the tools, the
policy, sessions, the MCP client, the ACP server, and the full-screen UI all
live in that workspace. Installing the release archive gives you `niki`; nothing
needs a language runtime.

This file is the maintenance map. It says where every deliverable lives, what
must be updated alongside it, and the command that proves the change. Read it
before editing; update it whenever a path, pipeline, or gate here changes.

Read next:

- [`docs/niki/INDEPENDENCE.md`](docs/niki/INDEPENDENCE.md) — what "independent"
  means and the public-voice rules.
- [`docs/niki/ARCHITECTURE.md`](docs/niki/ARCHITECTURE.md) — the crates and the
  turn loop.
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — the contributor loop.
- [`SECURITY.md`](SECURITY.md) — reporting, supported versions, trust
  boundaries.
- [`THREAT_MODEL.md`](THREAT_MODEL.md) — assets, attacker model, boundaries,
  and the mitigation map.

## Layout — what lives where

| Path | What it holds | Notes |
| --- | --- | --- |
| `rust/` | The product: workspace, crates, tests, `Cargo.lock` | Authoritative. Never edit `Cargo.lock` by hand; let cargo refresh it. |
| `docs/niki/` | Source-of-truth documents: `ARCHITECTURE`, `INDEPENDENCE`, `KEYMAP`, `PROVIDERS`, `UI` | Edit these, then mirror them (below). |
| `docs-site/` | VitePress documentation site, deployed as its own Vercel project | `docs/` also holds pages written for the site only (`beta`, `sessions`, `permissions`, `troubleshooting`, …). |
| `site/` | Marketing site (Vite + React + Tailwind, Bun toolchain), deployed as its own Vercel project | `src/pages/changelog/changelog.generated.ts` is generated. |
| `launch/` | Product Hunt copy, gallery images, the scripts in `gallery/capture/` that rebuild them from a real binary, and the MCP launch scripts | Nothing here ships in the binary. |
| `install/` | `install.sh` and `install.ps1` | They unpack a release archive; they build nothing. |
| `.github/workflows/` | CI: Rust gate, helper tests, site builds, release, PR hygiene | Adding a job means adding it to the branch-protection expectations. |
| `.github/scripts/` | Labeling, scope/branch/format checks, stale-PR cleanup | Tested by `helper-tests.yml`. |
| `.github/ISSUE_TEMPLATE/`, `.github/images/` | Issue forms and repository images | — |
| `SECURITY.md` | Reporting and trust boundaries | Mirrored into `docs-site/docs/security.md`. |
| `THREAT_MODEL.md` | Assets, attacker model, boundaries, and mitigation map | Mirrored into `docs-site/docs/threat-model.md`. |
| `CHANGELOG.md` | What readers see per release | Feeds both sites; see the pipeline below. |
| `README.md` | The front page: pitch, install, feature map | The version badge and `NIKI_VERSION` example move with a release. |
| `NOTICE`, `LICENSE` | Attribution and licence | The only place another product may be credited. |

### The Rust workspace

| Group | Crates | Responsibility |
| --- | --- | --- |
| Entry points | `niki` | Binaries: `niki` (TUI), `niki -n` (headless), `niki --acp`, `niki doctor`, `niki sessions`, `niki update`, `niki preview`. `niki-engine-client` builds as `niki-engine` for editor integrations and is not packaged. |
| Maintenance | `niki-update` | Release discovery, digest verification and in-place replacement behind `niki update` and `/update`. |
| Agent core | `niki-agent`, `niki-provider`, `niki-policy`, `niki-tools`, `niki-exec`, `niki-subagents`, `niki-skills`, `niki-hooks`, `niki-mcp`, `niki-session`, `niki-workspace`, `niki-config` | Turn loop and events; provider adapters; approval policy and path boundary; built-in tools; the platform shell builder; `task`/`tasks` delegation; skills; hooks; MCP; SQLite sessions; root/ignore/file index; `config.toml`. |
| Interfaces | `niki-acp`, `niki-engine-client`, `niki-proto` | Editor protocols and the versioned wire types. |
| UI | `niki-tui`, `niki-tui-live`, `niki-tui-modals`, `niki-render`, `niki-tui-themes`, `niki-commands`, `niki-fuzzy`, `niki-preview` | Screen, live worker bridge, overlays, rendering and palette, themes, command registry, ranked matcher, and the on-demand headless page inspector and screenshotter behind `/preview` and `niki preview`. |
| Test-only | `niki-smoke` | Runs one turn against a loopback provider; used by CI and the release workflow. |

## Documentation: one source, mirrored copies

Repository Markdown is the single source of truth. The docs site publishes
verbatim copies with a provenance header. **Edit the source, then run the sync;
never edit a generated copy.**

| Source | Generated copy |
| --- | --- |
| `docs/niki/PROVIDERS.md` | `docs-site/docs/providers/index.md` |
| `docs/niki/KEYMAP.md` | `docs-site/docs/keyboard.md` |
| `docs/niki/UI.md` | `docs-site/docs/ui.md` |
| `docs/niki/ARCHITECTURE.md` | `docs-site/docs/architecture.md` |
| `docs/niki/INDEPENDENCE.md` | `docs-site/docs/independence.md` |
| `SECURITY.md` | `docs-site/docs/security.md` |
| `THREAT_MODEL.md` | `docs-site/docs/threat-model.md` |
| `CHANGELOG.md` | `docs-site/docs/changelog.md` |

```bash
npm --prefix docs-site run sync          # write the copies
npm --prefix docs-site run check:brand   # fails if a copy is stale or a banned name appears
```

The mapping lives in `docs-site/scripts/sync-docs.mjs`; a new published page
needs a new pair there.

## Changelog, release notes, and the sites

Three destinations, three refresh commands:

| Destination | Source | Refresh |
| --- | --- | --- |
| `CHANGELOG.md` | You, under `## [Unreleased]`, newest entry first | Edit directly. |
| `docs-site/docs/changelog.md` | The changelog | `npm --prefix docs-site run sync` |
| `site/src/pages/changelog/changelog.generated.ts` | The changelog | `cd site && node scripts/sync-changelog.mjs` |

After editing `CHANGELOG.md`, run **both** or CI fails the changelog check.

`.github/RELEASE_NOTES_niki.md` is the body of every GitHub Release and carries
one `## What changed in X.Y.Z` section per release, newest first. Add a section
for the release being cut; keep the copy product-facing and free of internal
history.

## Version and release

The version lives in `rust/Cargo.toml` under `[workspace.package] version`;
every crate inherits it and `niki --version` prints it. Tag `v<version>` must
match. Full procedure: [`.github/RELEASING.md`](.github/RELEASING.md).

A bump commit (`chore(rust): X.Y.Z`) moves all of these together:

- `rust/Cargo.toml` (version) and `rust/Cargo.lock` (let cargo refresh it)
- `CHANGELOG.md`: `## [Unreleased]` → `## [X.Y.Z] - YYYY-MM-DD`, plus the link
  block at the bottom
- `.github/RELEASE_NOTES_niki.md`: a new `## What changed in X.Y.Z` section
- `README.md`: the release badge and the `NIKI_VERSION` example
- `site/src/shared/version.ts`: `VERSION` — the download page's fallback and
  the prerendered head; `bun --cwd site run check:version` proves it
- `docs/niki/UI.md`: the `NIKI AGENT (vX.Y.Z)` line in the mock screen
- `docs-site/docs/getting-started/install.md` and `docs-site/docs/index.md`:
  the `VERSION=` examples
- both generated changelog copies (sync commands above)

Then merge, tag the merge commit, and push the tag:

```bash
git tag vX.Y.Z && git push origin vX.Y.Z
```

`Niki Release` passes the full tag-time gate first: `verify` runs the Linux
Rust gate (fmt, clippy at deny-warnings, the workspace test suite with
`--no-fail-fast`, the declared MSRV check and `NIKI_REQUIRE_SANDBOX=1` so the
restricted-profile containment test cannot skip), the preview browser tests
with Chromium's own sandbox enabled, the helper and Linux installer
tests and the tag/version/commit agreement check; `deny` runs `cargo deny`
over advisories, bans, licences and sources with no `continue-on-error` (an
unreachable advisory database makes `cargo deny` exit non-zero);
`docs-site` and `site` build and brand-check both sites; `platform-gates` runs
the same Rust gate plus the Windows installer tests on native macOS (arm64 and
x86_64) and Windows. The `build` matrix then builds one archive per platform,
installs it through the bundled installer with a verified checksum sidecar,
asserts the exact `--version`, and runs one headless `niki-smoke` turn against a
loopback provider. `stage` writes `SHA256SUMS`, signs a build-provenance
attestation for every archive and the checksum file, and creates a **draft**
GitHub Release pinned to `github.sha`. `verify-candidate` downloads the hosted
draft assets on every platform, verifies the four-archive checksum set and the
attestation against the pinned repository, workflow, source digest and ref,
installs from the verified archive, and checks version and bytes. Only then
does `release` promote the draft (`--draft=false`), re-checking assets,
prerelease state and the tag commit. Finally `post-publish` runs the literal
README install command on every platform and verifies the public archive
checksum, attestation and installed binary hash. Every `uses:` across the
workflow tree is pinned to a full commit SHA and the repository requires SHA
pinning.

## Gates

Run the gate for the area you touched. All four must be green before a merge.

```bash
# Rust — the product
cd rust
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets --locked -- -D warnings
cargo test -j 2 --workspace --locked --no-fail-fast
cargo deny --config deny.toml check     # when cargo-deny is installed
# Restricted-profile containment proof: fails instead of skipping without bwrap
NIKI_REQUIRE_SANDBOX=1 cargo test -j 2 -p niki-exec --locked

# Helper scripts (no npm install needed)
node --test \
  .github/scripts/tests/checks/*.test.js \
  .github/scripts/tests/labeling/*.test.js \
  .github/scripts/tests/labeling/*.test.mjs \
  .github/scripts/tests/workflows/*.test.js

# Installers (Linux/macOS bash here; Windows PowerShell 5.1 and 7 in CI)
bash install/tests/install-sh.test.sh

# Documentation site
cd docs-site
npm run sync && npm run check:brand && npm run build

# Marketing site
cd site
bun run check:brand && bun run check:version && bun run typecheck && bun run build
```

The machine may have as little as 8 GB of RAM: keep cargo at `-j 2` or lower.

To exercise the shipped binary end to end:

```bash
cd rust
cargo build --release --locked -p niki --bin niki
cargo run -q -p niki-smoke -- --niki rust/target/release/niki
```

## CI — what a pull request must pass

`niki-agent` is protected by a repository ruleset: changes land through a pull
request (required conversation resolution; a solo maintainer merges without a
second approval, so raise the required approval count when a second maintainer
joins), direct pushes, force pushes and deletion are blocked, and the required
checks are:

- `✅ CI Success`, `📚 docs site`, `🏗️ marketing site`, `🧪 helper scripts`
- `🧪 installer tests (linux)`, `🧪 installer tests (windows, powershell)`,
  `🧪 installer tests (windows, pwsh)`
- `validate format`, `validate PR has no banned trailers`,
  `validate title scope covers package dirs`
- `🔒 restricted sandbox (linux)` (part of the ✅ CI Success aggregate and
  also listed on its own)

`v*` tags are protected from deletion and non-fast-forward moves; publishing a
release is a maintainer decision made by pushing the tag (or dispatching
`Niki Release` from `niki-agent`), and the workflow stages a draft and verifies
the hosted candidate before promotion.

`ci.yml` runs the Rust gate and `cargo deny` (licences, bans and sources
block; RustSec advisories are reported without blocking a PR) and exposes the
aggregate **✅ CI Success**. A required `platforms` job runs clippy, the tests
and the declared-minimum-toolchain check on macOS and Windows. A dedicated
Linux `sandbox` job (`🔒 restricted sandbox (linux)`) installs bubblewrap,
lifts the unprivileged user-namespace restriction for that job only, checks
the capability before any test runs, runs the `niki-exec` containment test
with `NIKI_REQUIRE_SANDBOX=1` so a missing sandbox fails instead of skipping,
and runs the `niki-preview` tests with Chromium's own sandbox enabled (ordinary
CI keeps `NIKI_PREVIEW_NO_SANDBOX=1` as the documented test-only workaround).
Both join the aggregate.
`site.yml` and `docs-site.yml` typecheck, brand-check, and build each site.
`helper-tests.yml` tests `.github/scripts` and runs `install/tests/install-sh.test.sh`
on Linux plus `install/tests/install-ps1.test.ps1` on Windows under Windows
PowerShell 5.1 and PowerShell 7. PR hygiene jobs enforce the branch
name (`<user>/<scope>/<short-description>`), the Conventional Commit title and
scope (`ci`, `deps`, `docs`, `examples`, `infra`, `repo`, `rust`, `site`), the
issue link, Markdown links, and no banned trailers. `niki-release.yml` runs on a
`v*` tag or manual dispatch from `niki-agent`: it runs the full Linux and native
platform gates, blocks on `cargo deny` (advisories included, fail-closed),
stages a draft release with provenance attestations, verifies the hosted draft
assets on every platform, promotes the release, and verifies the published
release through the literal README install commands.

Repository settings that back the gates:

- Actions workflow execution policy `Allow reviewed pull_request_target hygiene
  workflows` (repo Actions policy id 41457) allowlists `pull_request_target`,
  `issues` and `workflow_dispatch` only for the six reviewed hygiene workflows
  (`block_fork_main_prs.yml`, `clear_pending_deletion.yml`,
  `markdown_file_check.yml`, `pr_labeler.yml`, `require_issue_link.yml`,
  `sync_priority_labels.yml`). GitHub blocks `pull_request_target` on public
  repositories by default; these workflows are reviewed to checkout only the
  base branch and never execute PR code.
- SHA pinning of actions is required (`sha_pinning_required=true`).
- Private vulnerability reporting is enabled (see `SECURITY.md`).

## Independence and public voice

- The repository is independent. No code, document, test, workflow, site page,
  or release note names another coding agent, its company, or a framework as an
  ancestor. Attribution, where a licence requires it, belongs only in `NOTICE`.
- `docs/niki/INDEPENDENCE.md` is the public statement; do not restate its
  history in new copy.
- Public surfaces (README, `docs-site/`, `site/`, release notes, issue text)
  speak to users: what the product does now, how to install it, how to verify
  it. Development notes, experiments, and session scratch belong in code
  comments or `docs/niki/`, not on the front page.
- Both brand checks enforce a banned-name list. If you add a page or a product
  name, run `check:brand` and extend the rules only when the name is legitimate
  (a supported provider or model).

## Branches, commits, pull requests

- Branch: `<github-username>/<scope>/<short-description>`.
- Conventional Commits with an allowed scope; text after the colon starts
  lowercase unless it is a proper noun or a code identifier, and identifiers go
  in backticks.
- The default branch is `niki-agent`. Never create `main` and never commit
  directly on `niki-agent`: branch, open a PR, let the required checks pass,
  squash-merge with `--delete-branch`, then update `niki-agent` with
  `git pull --ff-only`. The branch ruleset enforces this; see **CI** for the
  required check list.
- When a feature ships, add it to the **Shipped** list of the roadmap issue
  [#114](https://github.com/RavaniRoshan/niki/issues/114) and to
  `CHANGELOG.md` under `## [Unreleased]`.
- Keep the pull request focused. Fix what the task asks for; mention unrelated
  problems instead of fixing them in the same PR.

## Artifacts and cleanup

Ignored by git and never committed: `rust/target/`, `node_modules/`, `dist/`,
logs, credentials, keys, and local environments. The root `.gitignore` is
authoritative.

- Build output and `node_modules` are regenerable; delete them when a session
  ends and disk pressure matters.
- Session ledgers under `.superpowers/sdd/` are small and useful for resuming
  work; keep them.
- Execution plans may live outside the repository (for example
  `/home/shiva/projects/plans/`); they are working documents, not deliverables.
- Never delete a backup, a history archive, a release asset, or anything you did
  not create without asking its owner.
- Before finishing: `git status` must be clean, and temporary files created by
  the session must be removed or reported.

## Keeping this file current

- Added or removed a crate, document, site page, workflow, or script? Update its
  row and, if it publishes, the mirror table.
- Changed a gate or a CI job? Update **Gates** and **CI** with the exact
  command.
- Changed the release or changelog flow? Update **Version and release** and
  `.github/RELEASING.md` together.
