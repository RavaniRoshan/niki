# Releasing Niki Agent

Niki Agent ships as a self-contained Rust binary in a platform archive. There is
one product and four prebuilt artifacts: `linux-x86_64`, `macos-aarch64`,
`macos-x86_64`, and `windows-x86_64`. Every host with an archive installs with
one command; any other host builds from source.

## Version source

The version lives in `rust/Cargo.toml` under `[workspace.package] version`. Every
crate inherits it, and `niki --version` prints it. The release tag must match:
tag `v2.0.0` publishes archives named `niki-2.0.0-…`. The release workflow
refuses to build when the tag (or manual dispatch input) does not match the
workspace version or when an existing `v<version>` tag points at another commit.

## Cutting a release

1. Bump the version in one commit, `release(rust): X.Y.Z`, together with the
   files listed in [`AGENTS.md`](../AGENTS.md): `rust/Cargo.toml`,
   `rust/Cargo.lock`, `CHANGELOG.md`, `.github/RELEASE_NOTES_niki.md`,
   `README.md`, `site/src/shared/version.ts`, `docs/niki/UI.md`, both docs-site
   version examples, and both generated changelog copies.
2. Run the gates in `rust/`:

   ```bash
   cargo fmt --all -- --check
   cargo clippy -j 2 --workspace --all-targets --locked -- -D warnings
   cargo test -j 2 --workspace --locked --no-fail-fast
   cargo deny --config deny.toml check
   cargo +1.89 check --workspace --locked
   ```

3. Merge to `niki-agent` through a pull request; the branch ruleset requires the
   checks listed in `AGENTS.md`.
4. With maintainer approval, tag the merge commit and push the tag:

   ```bash
   git tag v2.0.0
   git push origin v2.0.0
   ```

   Or, also with maintainer approval, dispatch **Niki Release** from
   `niki-agent` with the version (no leading `v`). A manual dispatch from any
   other branch fails in `verify`.

   A tag whose version contains a hyphen (`v2.2.0-beta.1`) publishes a GitHub
   pre-release; `latest` keeps pointing at the newest stable tag.

Do not announce a release until the `post-publish` job has passed and you have
run the public checks below yourself.

## What the workflow does

Every job must pass; there is no advisory leg and no `continue-on-error`.

- **verify** (Ubuntu): checks tag, workspace version and commit agreement;
  runs `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test
  --no-fail-fast`, the declared `rust-version` (1.89) build, the helper script
  tests and `install/tests/install-sh.test.sh`.
- **deny** (Ubuntu): `cargo deny check` over advisories, bans, licences and
  sources through the pinned `cargo-deny-action`, fail-closed: there is no
  `continue-on-error`, and cargo-deny exits non-zero when the advisory database
  cannot be fetched.
- **docs-site** and **site** (Ubuntu): the same brand/build/version/typecheck
  gates the pull-request workflows run.
- **platform-gates** (native macOS arm64 on `macos-26`, macOS x86_64 on
  `macos-26-intel`, Windows on `windows-latest`): the full Rust gate with
  `--no-fail-fast` and MSRV check, the macOS architecture assertion, and the
  Windows installer tests under Windows PowerShell 5.1 and PowerShell 7.
- **build** (one leg per platform): builds
  `cargo build --release --locked -p niki --bin niki`, stages the binary with
  both installers, `NOTICE`, `LICENSE`, `README.md` and `CHANGELOG.md`, then
  extracts the archive and runs the bundled installer with a checksum sidecar
  written for the extracted binary, asserts the installed binary prints
  `niki <version>`, and runs `niki-smoke` against the installed binary: one
  headless turn against a loopback mock provider, asserting that a
  `write_file` tool call wrote the file and the tool result reached the model.
  Every platform the release ships runs that turn.
- **stage** (Ubuntu): checks the four archives are the exact set, writes a flat
  `SHA256SUMS`, signs a build-provenance attestation for every archive and
  `SHA256SUMS`, and creates a **draft** GitHub Release pinned to `github.sha`
  (`target_commitish`). Nothing is public yet.
- **verify-candidate** (one leg per platform): downloads the hosted draft
  assets with the workflow token, verifies the asset set and checksum file
  cover exactly the four archives, verifies every checksum and the Sigstore
  attestation (pinned to repository `RavaniRoshan/niki`, signer workflow
  `.github/workflows/niki-release.yml`, source digest and source ref, and
  refusing self-hosted runners), then extracts the verified archive, installs
  through the bundled installer, asserts `--version`, and checks the installed
  binary's SHA-256 equals the archive's binary.
- **release** (Ubuntu): re-checks draft state, prerelease flag, asset set and
  tag commit, then promotes the draft with `--draft=false` and verifies the
  published release and tag again.
- **post-publish** (one leg per platform): runs the literal README install
  command (`curl … install.sh | NIKI_VERSION=… bash` on Linux/macOS;
  `irm … install.ps1 | iex` on Windows), asserts the installed version, then
  downloads the public archive and `SHA256SUMS` from
  `https://github.com/RavaniRoshan/niki/releases/download/v<version>/`,
  verifies the checksum, the attestation and that the installed binary's hash
  matches the archive's binary.

Every action the workflow uses is pinned to a full commit SHA, and the
repository requires SHA pinning.

A version print alone cannot catch a binary that fails on its first turn, so the
smoke turn is the gate, not `--version`.

The macOS binaries are not notarized. The documented installer downloads with
`curl`, which does not set the quarantine attribute, so the binary runs; a
browser download can trip Gatekeeper, so the one-liner is the supported path.

## Installing a release

Linux, macOS, WSL, and Windows:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
```

```powershell
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

The installer downloads the archive for the host (`linux-x86_64`,
`macos-aarch64`, `macos-x86_64`, or `windows-x86_64`), verifies it against
`SHA256SUMS`, and installs one executable under `~/.local/niki/bin`
(`%LOCALAPPDATA%\niki\bin` on Windows). It prints the exact `PATH` line to add;
`NIKI_SHELL=1` appends it to `~/.bashrc`/`~/.zshrc`. Pin a release with
`NIKI_VERSION=X.Y.Z` (or `$env:NIKI_VERSION = "X.Y.Z"` on Windows).

To check where an archive came from, with the GitHub CLI:

```bash
gh attestation verify niki-X.Y.Z-linux-x86_64.tar.gz -R RavaniRoshan/niki \
  --signer-workflow RavaniRoshan/niki/.github/workflows/niki-release.yml
```

It succeeds only for an archive this repository's release workflow built. A
checksum is integrity evidence from the same release; the attestation binds the
archive to the signed workflow identity. Releases published before this
workflow change (including `v2.9.0`) have no attestation; treat that as a known
limitation of older tags, not a verification failure of the workflow.

The local archive and extracted-sibling installer paths verify a sidecar
`SHA256SUMS` when present and otherwise refuse unless the explicit
`NIKI_ALLOW_UNVERIFIED_LOCAL=1` / `-AllowUnverifiedLocal` opt-in is passed.

## What a release must include

- One archive per platform-architecture pair (`linux-x86_64`, `macos-aarch64`,
  `macos-x86_64`, `windows-x86_64`), each holding `niki`, both installers,
  `NOTICE`, `LICENSE`, `README.md` and `CHANGELOG.md`.
- `SHA256SUMS` covering every archive, and a build-provenance attestation for
  every archive and for `SHA256SUMS`.
- Release notes written for the person installing it, not a changelog of merged
  pull requests.
- Nothing else: there is no package registry, no wheel, and no second artifact
  line.

## Governance

- `niki-agent` is protected by a repository ruleset: pull requests only,
  conversation resolution required, required status checks (the CI aggregate,
  docs site, marketing site, helper scripts, Linux and Windows installer tests,
  PR title/trailer/scope lint), no direct pushes, no force pushes, no deletion.
  A solo maintainer merges without a second approval; raise the required
  approval count when a second maintainer joins. There are no bypass actors.
- `v*` tags are protected from deletion and non-fast-forward moves.
- GitHub blocks `pull_request_target` on public repositories by default. A
  repository Actions policy allowlists that event only for the six reviewed
  hygiene workflows that never execute PR code. Adding another
  `pull_request_target` workflow requires updating the policy deliberately.
- Actions must be pinned to full commit SHAs (`sha_pinning_required=true`).
- Private vulnerability reporting is enabled.

## Rolling back

GitHub Releases are immutable enough for this project: with maintainer
approval, delete the release and the tag, then re-tag from the previous commit
and let the workflow rebuild and re-verify. The tag ruleset blocks force-moving
an existing tag; delete it first instead of rewriting it. There is no fan-out
to other packages, so no version-line coordination is needed.
