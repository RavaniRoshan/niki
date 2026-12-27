# Install

Two routes: the release archive, which requires no toolchain, and a source
build, which is for developing Niki itself, trying unreleased source, or a
platform with no archive.

The newest stable release is **2.9.0**; the newest pre-release is
**2.11.0-beta.2**. The unpinned installer and download links resolve the newest
stable release (`2.9.0`); install the beta by pinning
`NIKI_VERSION=2.11.0-beta.2`.

## One-line installer

**Linux, WSL, and macOS**

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
```

**Windows**

```powershell
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

The installer resolves the newest published GitHub release, picks the archive
for your platform, verifies it against that release's `SHA256SUMS`, and installs
`niki` to `~/.local/niki/bin` (`%LOCALAPPDATA%\niki\bin` on Windows).

The shell installer cannot change the `PATH` of the shell that invoked it. It
prints the exact line to add:

```text
  installed to /home/you/.local/niki
  add to PATH:  export PATH="/home/you/.local/niki/bin:$PATH"
  then run:     niki --version
  re-run with NIKI_SHELL=1 to append that to ~/.bashrc and ~/.zshrc
```

Run that `export` line (or start a new login shell after passing
`NIKI_SHELL=1`). On Windows, the installer adds the directory to the current
PowerShell session's `PATH` and prints the permanent step for your user
environment.

Confirm the binary:

```bash
niki --version
# niki 2.9.0
```

To pin a release (the version has no leading `v`) — for example the current
beta pre-release:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh \
  | NIKI_VERSION=2.11.0-beta.2 bash
```

```powershell
$env:NIKI_VERSION = "2.11.0-beta.2"
irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex
```

`NIKI_PREFIX` chooses another install prefix on Unix (`-Prefix` on PowerShell);
the binary always lands in `$NIKI_PREFIX/bin`.

## From a release archive

Each release publishes archives named `niki-<version>-<platform>-<arch>.tar.gz`
(Windows: `.zip`) and a `SHA256SUMS` file that covers every archive. Download
the archive and `SHA256SUMS` for the same release, verify the checksum, then
put the binary on `PATH` yourself or run the installer bundled with the
archive (see the note on local verification below).

### Linux x86_64

```bash
VERSION=2.9.0
curl -fLO "https://github.com/RavaniRoshan/niki/releases/download/v${VERSION}/niki-${VERSION}-linux-x86_64.tar.gz"
curl -fLO "https://github.com/RavaniRoshan/niki/releases/download/v${VERSION}/SHA256SUMS"
grep "niki-${VERSION}-linux-x86_64.tar.gz" SHA256SUMS | sha256sum -c -
tar -xzf "niki-${VERSION}-linux-x86_64.tar.gz"
```

A missing entry or a mismatch is fatal: do not install an unverified archive.
With the GitHub CLI you can also check provenance for releases built by the
current release workflow:

```bash
gh attestation verify "niki-${VERSION}-linux-x86_64.tar.gz" -R RavaniRoshan/niki
```

`SHA256SUMS` proves the archive bytes match the release; it comes from the same
release and is not independent publisher identity. `v2.9.0` was published
before attestation was added, so the verify command reports no attestation for
it; `v2.11.0-beta.2` and later releases built by the current workflow carry one.

Then put the binary on `PATH` yourself:

```bash
install -m 755 "niki-${VERSION}-linux-x86_64/niki" "$HOME/.local/bin/niki"
```

The installer in this source tree (`bash install/install.sh`) can also do it.
A local archive or extracted binary is verified only when a `SHA256SUMS` file
sits beside it; without one the installer refuses unless you explicitly pass
`NIKI_ALLOW_UNVERIFIED_LOCAL=1` (or `-AllowUnverifiedLocal` on PowerShell).
Since you already verified the archive above, either copy `SHA256SUMS` into the
unpacked directory and run `bash "niki-${VERSION}-linux-x86_64/install.sh"`, or
place the binary directly with the `install` command. The installer in this
source tree version-checks the candidate and replaces the binary with one
atomic rename, so an interruption leaves the previous binary in place.

### Windows x86_64

The release publishes a `.zip` archive. The release workflow installs it and
runs one headless smoke turn from the installed binary against a loopback
provider, so start-up and a full tool turn are exercised in CI; a first turn
against a live provider still depends on feedback. Verify it against
`SHA256SUMS`, then unpack it and put `niki.exe` on `PATH`:

```powershell
$Version = "2.9.0"
Invoke-WebRequest "https://github.com/RavaniRoshan/niki/releases/download/v$Version/niki-$Version-windows-x86_64.zip" -OutFile "niki-$Version-windows-x86_64.zip"
Invoke-WebRequest "https://github.com/RavaniRoshan/niki/releases/download/v$Version/SHA256SUMS" -OutFile "SHA256SUMS"
Get-FileHash "niki-$Version-windows-x86_64.zip" -Algorithm SHA256   # compare with SHA256SUMS
Expand-Archive "niki-$Version-windows-x86_64.zip"
```

`Get-FileHash` prints uppercase hex; compare it case-insensitively with the
matching line in `SHA256SUMS`.

### macOS (arm64 and x86_64)

The release publishes `niki-<version>-macos-aarch64.tar.gz` and
`niki-<version>-macos-x86_64.tar.gz`. The installer picks the one that matches
`uname -m`:

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
```

The archives are not notarized. A file downloaded by `curl` carries no
quarantine attribute, so it runs directly; a browser download may need
`xattr -d com.apple.quarantine` or the Gatekeeper prompt.

## From source (including unreleased source)

The source tree is on `2.11.0-beta.2`, which is also published as a
pre-release. Building it needs Rust 1.89 or newer; `target/release/niki` is the
whole product, and nothing else has to be installed beside it:

```bash
git clone https://github.com/RavaniRoshan/niki.git
cd niki/rust
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets -- -D warnings
cargo test -j 2 --workspace
cargo build --release -p niki --bin niki
mkdir -p "$HOME/.local/niki/bin"
install -m 755 target/release/niki "$HOME/.local/niki/bin/niki"
./target/release/niki --version   # niki 2.11.0-beta.2
```

See the [beta page](/beta) for what is in `2.11.0-beta.2` and its known gaps.

## Confirm the binary

```bash
niki --version
```

`niki --version` prints the version line and exits before a provider is built,
so it proves the binary runs, not that a turn succeeds.

## `NIKI_HOME`

Configuration, skills, hooks and the session store live under `~/.niki` by
default. Set `NIKI_HOME` to move the whole tree:

```bash
export NIKI_HOME="$HOME/.config/niki"
```

`--config <PATH>` selects a single configuration file without moving the rest of
the tree.

## Upgrade

Re-run the installer (pin `NIKI_VERSION` for an exact version) or replace the
binary with a verified new archive. The installer verifies the candidate and
replaces the binary with one atomic rename, so the previous executable stays in
place if verification, download, extraction or a version check fails. Your
`NIKI_HOME` tree — configuration, skills, hooks, and `sessions.db` — is left
untouched. An older `config.toml` keeps loading: unknown keys are ignored and
both `[providers.<name>]` and `[models.providers.<name>]` are read.

## Uninstall

Linux and macOS:

```bash
rm -rf "${NIKI_PREFIX:-$HOME/.local/niki}"   # installer prefix (binary in bin/)
rm -f "$HOME/.local/bin/niki"                # a binary placed by hand
rm -rf "${NIKI_HOME:-$HOME/.niki}"           # configuration, skills, hooks, sessions
```

Then remove the `export PATH=.../.local/niki/bin:$PATH` line that the installer
printed from `~/.bashrc`, `~/.zshrc`, or your shell profile.

Windows:

```powershell
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\niki"
Remove-Item -Recurse -Force "$env:USERPROFILE\.niki"
```

Also remove the `%LOCALAPPDATA%\niki\bin` entry from your user `PATH` in
System Properties → Environment Variables. If you set `NIKI_PREFIX` or
`NIKI_HOME`, remove those paths instead.

## From source for development

Requires Rust 1.89 or newer. All commands run from `rust/`:

```bash
git clone https://github.com/RavaniRoshan/niki.git
cd niki/rust
cargo build --release -p niki --bin niki
cargo test --workspace
```

The workspace gates are:

```bash
cd rust
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo test --workspace` runs the unit tests and the headless gate that binds a
mock provider on loopback and runs the binary as a child process. See the
repository's `AGENTS.md` files for contributor conventions.
