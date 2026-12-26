# Niki Agent installers

`install.sh` (Linux, WSL and macOS) and `install.ps1` (Windows) place one
release binary under a prefix. They do not build anything and they do not need
a language runtime: they download the archive for the host platform from the
newest GitHub release, verify it against the release's `SHA256SUMS`, unpack
`niki`, and print its `--version`.

```bash
curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki-agent/niki-agent/install/install.sh | bash
```

```powershell
irm https://raw.githubusercontent.com/RavaniRoshan/niki-agent/niki-agent/install/install.ps1 | iex
```

From a checkout the same script runs locally:

```bash
bash install/install.sh
```

```powershell
.\install.ps1
```

## Environment

| Variable | Effect |
| --- | --- |
| `NIKI_PREFIX` | Install destination (default `~/.local/niki`). The binary lands in `$NIKI_PREFIX/bin`. |
| `NIKI_VERSION` | Release to install, without the leading `v` (default: the newest release). |
| `NIKI_ARCHIVE` | Install from this local archive instead of downloading. Needs `SHA256SUMS` beside it unless `NIKI_ALLOW_UNVERIFIED_LOCAL=1`. |
| `NIKI_SHELL=1` | Append the bin directory to `~/.bashrc` and `~/.zshrc`. Without it the script only prints the `PATH` line. |
| `NIKI_ALLOW_UNVERIFIED_LOCAL=1` | Explicit opt-in to install a local archive or an extracted sibling `niki` binary that has no `SHA256SUMS` beside it. |

`install.ps1` takes `-Prefix`, `-Version`, `-Archive` and `-AllowUnverifiedLocal`
(the switch is the same opt-in as `NIKI_ALLOW_UNVERIFIED_LOCAL=1`), and reads
`NIKI_VERSION` and `NIKI_PREFIX` when the parameters are omitted.

## What a release contains

| Platform | Archive |
| --- | --- |
| Linux x86_64 (also WSL) | `niki-<version>-linux-x86_64.tar.gz` |
| macOS arm64 | `niki-<version>-macos-aarch64.tar.gz` |
| macOS x86_64 | `niki-<version>-macos-x86_64.tar.gz` |
| Windows x86_64 | `niki-<version>-windows-x86_64.zip` |

Every archive unpacks to a directory holding `niki`, `README.md`, `LICENSE`,
`NOTICE` and both installers. `SHA256SUMS` covers all four archives; the
installer refuses an archive whose checksum does not match, its name is
malformed, or the archive contains an absolute path, a `..` path, a link or a
special file.

## What the installer verifies

- **Downloaded archive:** verified against the `SHA256SUMS` asset from the same
  release before anything is unpacked.
- **Local archive (`NIKI_ARCHIVE`/`-Archive`) or archive found beside the
  script:** verified against the `SHA256SUMS` file in the same directory when
  one is present. Without one it refuses, unless
  `NIKI_ALLOW_UNVERIFIED_LOCAL=1` (or `-AllowUnverifiedLocal`) explicitly opts
  into an unverified local file; that prints a warning.
- **Extracted archive (`install.sh`/`install.ps1` beside `niki`):** the binary
  is used directly after the same sidecar check, so an extracted release needs
  `SHA256SUMS` beside the binary or the opt-in. When you downloaded and
  verified the archive itself, keep the release `SHA256SUMS` beside the
  extracted binary or pass the opt-in knowingly.
- **Before replacement:** the candidate must run `--version` and report the
  version named by the archive/requested version. It is staged beside the
  destination, then installed with one rename; a failure or interruption
  leaves the previous executable in place. Temporary download and extraction
  directories are removed on every exit path.

## Proving the installed binary runs a turn

`niki --version` only prints a version line, so the release workflow runs
`niki-smoke` — a workspace binary built from `rust/crates/niki-smoke` — against
the installed binary. It starts a loopback model server — no API key, no
external network — runs one headless turn, and asserts that the file-writing
tool ran and that the model saw the tool result:

```bash
cargo run -q -p niki-smoke -- --niki "$HOME/.local/niki/bin/niki"
```

It prints the binary's version, the number of model requests, the file it read
back, and one `PASS` or `FAIL` line. On failure it also prints the child's
stdout and stderr.

- `--timeout SECONDS` — wall-clock limit for the child (default 180).
- `--keep-temp` — keep the throwaway profile and workspace and print the path.

## Building from source instead

macOS on another architecture, or a platform with no archive, builds with two
commands:

```bash
cargo build --release -p niki --bin niki   # from rust/
install -m 0755 target/release/niki ~/.local/niki/bin/niki
```
