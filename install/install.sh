#!/usr/bin/env bash
# Niki Agent installer for Linux and macOS.
#
# Installs a prebuilt, self-contained `niki` binary. There is no language runtime,
# no virtual environment, and no package resolution at install time:
# the release archive holds one executable, and the release's SHA256SUMS proves
# it before anything is written to the prefix.
#
# The release publishes one archive per platform-architecture pair; the matching
# one is chosen from `uname -s` and `uname -m`:
#   linux-x86_64, macos-aarch64 (Apple silicon), macos-x86_64 (Intel).
#
#   curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh | bash
#
# Environment:
#   NIKI_PREFIX   install destination (default ~/.local/niki)
#   NIKI_VERSION  release to install, without the leading v (default: latest)
#   NIKI_ARCHIVE  install from this local archive instead of downloading
#   NIKI_SHELL=1  append the bin directory to ~/.bashrc and ~/.zshrc
#   NIKI_ALLOW_UNVERIFIED_LOCAL=1
#                 allow a local archive or an extracted sibling binary without a
#                 SHA256SUMS file beside it (explicit opt-in; never the default)
#
# A downloaded or local archive is verified against a SHA256SUMS file before it
# is unpacked, and the unpacked binary is checked with `--version` before the
# existing executable is replaced. The replacement is one rename in the prefix,
# so a failure or interruption leaves the previous binary in place.

set -euo pipefail

PREFIX="${NIKI_PREFIX:-$HOME/.local/niki}"
BINDIR="$PREFIX/bin"
ARCHIVE="${NIKI_ARCHIVE:-}"
VERSION="${NIKI_VERSION:-}"
ALLOW_UNVERIFIED="${NIKI_ALLOW_UNVERIFIED_LOCAL:-0}"
REPO="RavaniRoshan/niki"

log() { printf '  %s\n' "$*" >&2; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

# Temporary files are removed on every exit path, including `die` and signals.
TMP_DIR=""
STAGE_DIR=""
STAGING=""
cleanup() {
  if [ -n "${STAGING:-}" ]; then rm -f "$STAGING" 2>/dev/null || true; fi
  if [ -n "${STAGE_DIR:-}" ]; then rm -rf "$STAGE_DIR" 2>/dev/null || true; fi
  if [ -n "${TMP_DIR:-}" ]; then rm -rf "$TMP_DIR" 2>/dev/null || true; fi
  return 0
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# --- integrity --------------------------------------------------------------
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$1" | awk '{print $NF}'
  else
    die "no sha256sum, shasum, or openssl available to verify the download"
  fi
}

verify_sha256() {
  local file="$1" sums="$2" name="$3" expected actual
  [ -f "$sums" ] || die "checksum file not found: $sums"
  expected="$(awk -v n="$name" '($2 == n || $2 == "*" n) {print tolower($1); exit}' "$sums")"
  [ -n "$expected" ] || die "SHA256SUMS has no entry for $name"
  case "$expected" in
    *[!0-9a-f]*|'') die "SHA256SUMS has a malformed digest for $name" ;;
  esac
  [ "${#expected}" -eq 64 ] || die "SHA256SUMS has a malformed digest for $name"
  actual="$(sha256_of "$file" | tr 'A-F' 'a-f')"
  [ "$actual" = "$expected" ] \
    || die "checksum mismatch for $name (expected $expected, got $actual)"
  log "verified $name"
}

# A local archive or an extracted sibling binary skips the release download.
# Installing one without a checksum is a trust bypass, so it needs the explicit
# opt-in; a SHA256SUMS file beside the file is verified when present.
verify_or_refuse_local() {
  local file="$1" sums="$2" name="$3"
  if [ -f "$sums" ]; then
    verify_sha256 "$file" "$sums" "$name"
    return 0
  fi
  if [ "$ALLOW_UNVERIFIED" = "1" ]; then
    warn "installing $name without a checksum (NIKI_ALLOW_UNVERIFIED_LOCAL=1)"
    return 0
  fi
  die "no SHA256SUMS beside $name; refusing to install an unverified local file. Place the release's SHA256SUMS beside it, or set NIKI_ALLOW_UNVERIFIED_LOCAL=1 to accept it as-is."
}

# --- platform ---------------------------------------------------------------
detect_platform() {
  case "$(uname -s)" in
    Linux)  printf 'linux' ;;
    Darwin) printf 'macos' ;;
    *) die "unsupported platform: $(uname -s)" ;;
  esac
}

detect_arch() {
  case "$(uname -m)" in
    x86_64 | amd64) printf 'x86_64' ;;
    aarch64 | arm64) printf 'aarch64' ;;
    *) die "unsupported architecture: $(uname -m)" ;;
  esac
}

# `niki-<version>-<platform>-<arch>[.tar.gz]` carries the release version in its
# name. Return an empty string for names that do not follow the release shape.
version_from_name() {
  local base="$1" platform="$2" arch="$3" suffix version
  for suffix in "-${platform}-${arch}.tar.gz" "-${platform}-${arch}"; do
    case "$base" in
      niki-*"$suffix")
        version="${base#niki-}"
        printf '%s' "${version%"$suffix"}"
        return 0
        ;;
    esac
  done
  printf ''
}

# --- locate the archive -----------------------------------------------------
# Prefer an archive next to this script (release tarball or a hand-downloaded
# release); otherwise download the matching asset from the named release.
# Sets the global LOCATED_ARCHIVE and LOCATED_VERSION (may be empty).
find_archive() {
  local platform arch dir candidate sums
  platform="$(detect_platform)"
  arch="$(detect_arch)"

  if [ -n "$ARCHIVE" ]; then
    [ -f "$ARCHIVE" ] || die "NIKI_ARCHIVE does not exist: $ARCHIVE"
    sums="$(dirname "$ARCHIVE")/SHA256SUMS"
    verify_or_refuse_local "$ARCHIVE" "$sums" "$(basename "$ARCHIVE")"
    LOCATED_ARCHIVE="$ARCHIVE"
    LOCATED_VERSION="$(version_from_name "$(basename "$ARCHIVE")" "$platform" "$arch")"
    return 0
  fi

  local source="${BASH_SOURCE[0]:-}"
  # `curl ... | bash` leaves `BASH_SOURCE[0]` empty or set to the interpreter
  # name, so there is no script directory to look in.
  if [ -n "$source" ] && [ "$source" != "bash" ] && [ "$source" != "main" ]; then
    dir="$(cd "$(dirname "$source")" && pwd)"
    candidate="$(ls -1 "$dir"/niki-*-"$platform"-"$arch".tar.gz 2>/dev/null | head -1 || true)"
    if [ -n "$candidate" ]; then
      sums="$dir/SHA256SUMS"
      verify_or_refuse_local "$candidate" "$sums" "$(basename "$candidate")"
      LOCATED_ARCHIVE="$candidate"
      LOCATED_VERSION="$(version_from_name "$(basename "$candidate")" "$platform" "$arch")"
      return 0
    fi
  fi

  command -v curl >/dev/null 2>&1 || die "curl is required to download a release"
  log "downloading the $platform-$arch release"
  local url json asset sums_asset tmp name asset_version
  if [ -n "$VERSION" ]; then
    url="https://api.github.com/repos/$REPO/releases/tags/v${VERSION#v}"
  else
    url="https://api.github.com/repos/$REPO/releases/latest"
  fi
  json="$(curl -fsSL "$url")" || die "could not read release metadata from $url"
  if [ -n "$VERSION" ]; then
    log "release: v${VERSION#v}"
  fi

  asset="$(printf '%s' "$json" \
    | grep -o '"browser_download_url": *"[^"]*/niki-[^"/]*-'"$platform"'-'"$arch"'\.tar\.gz"' \
    | head -1 | cut -d'"' -f4)" || true

  if [ -z "$asset" ]; then
    if [ "$platform" = "macos" ]; then
      cat >&2 <<EOF
error: this release publishes no niki-$platform-$arch archive.
macOS archives are named macos-aarch64 (Apple silicon) and macos-x86_64
(Intel). Releases published before the macOS archives existed carry neither;
otherwise this host's archive was not built for this release.
Build it from source instead:
  git clone https://github.com/$REPO
  cd niki/rust
  cargo build --release -p niki --bin niki
  install -m 0755 target/release/niki "\$HOME/.local/niki/bin/niki"
EOF
      exit 1
    fi
    die "this release publishes no $platform-$arch artifact"
  fi

  sums_asset="$(printf '%s' "$json" \
    | grep -o '"browser_download_url": *"[^"]*SHA256SUMS"' \
    | head -1 | cut -d'"' -f4)" || true
  [ -n "$sums_asset" ] \
    || die "this release publishes no SHA256SUMS; refusing to install an unverified archive"

  tmp="$(mktemp -d)" || die "could not create a temporary directory"
  TMP_DIR="$tmp"
  name="$(basename "$asset")"
  curl -fsSL "$sums_asset" -o "$tmp/SHA256SUMS" || die "could not download SHA256SUMS"
  curl -fsSL "$asset" -o "$tmp/$name" || die "could not download $name"
  verify_sha256 "$tmp/$name" "$tmp/SHA256SUMS" "$name"

  asset_version="$(version_from_name "$name" "$platform" "$arch")"
  [ -n "$asset_version" ] || asset_version="${VERSION#v}"
  LOCATED_ARCHIVE="$tmp/$name"
  LOCATED_VERSION="$asset_version"
}

# Reject absolute paths, parent traversal and links before tar writes anything.
validate_archive() {
  local archive="$1" entry verbose
  verbose="$(tar -tvzf "$archive")" || die "could not inspect $(basename "$archive")"
  [ -n "$verbose" ] || die "archive is empty: $(basename "$archive")"
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    case "$entry" in
      d*|-*) ;;
      *) die "archive contains a link or special file: $entry" ;;
    esac
  done <<EOF
$verbose
EOF

  local listing
  listing="$(tar -tzf "$archive")" || die "could not list $(basename "$archive")"
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    case "$entry" in
      /*) die "archive contains an absolute path: $entry" ;;
    esac
    case "$entry" in
      ..|../*|*/..|*/../*) die "archive contains a parent path: $entry" ;;
    esac
  done <<EOF
$listing
EOF
}

install_binary() {
  local binary="$1" expected="$2" version_output actual
  mkdir -p "$BINDIR" || die "could not create $BINDIR"

  # Stage beside the destination so the final replacement is one rename.
  STAGING="$(mktemp "$BINDIR/.niki-install.XXXXXX")" \
    || die "could not create a temporary file in $BINDIR"
  cp "$binary" "$STAGING" || die "could not copy niki into $BINDIR"
  chmod 0755 "$STAGING" || die "could not make the staged niki executable"

  version_output="$("$STAGING" --version 2>&1)" \
    || die "the candidate binary failed to run: $version_output"
  if [ -n "$expected" ]; then
    actual="$(printf '%s\n' "$version_output" | awk '{print $2}')"
    [ "$actual" = "$expected" ] \
      || die "the candidate binary reports version '$actual', expected '$expected'"
  fi

  mv -f "$STAGING" "$BINDIR/niki" || die "could not replace $BINDIR/niki"
  STAGING=""

  # A shell-mode flag would be overwritten on every install; only offer it when
  # the user asked for it.
  if [ "${NIKI_SHELL:-0}" = "1" ]; then
    line="export PATH=\"$BINDIR:\$PATH\""
    for rc in "$HOME/.bashrc" "$HOME/.zshrc"; do
      [ -f "$rc" ] || continue
      grep -qF "$line" "$rc" || printf '\n# Niki Agent\n%s\n' "$line" >> "$rc"
    done
  fi

  printf '%s\n' "$version_output"
  log ""
  log "installed to $PREFIX"
  log "add to PATH:  export PATH=\"$BINDIR:\$PATH\""
  log "then run:     niki --version"
  log "re-run with NIKI_SHELL=1 to append that to ~/.bashrc and ~/.zshrc"
}

main() {
  local archive binary source="${BASH_SOURCE[0]:-}" sibling="" expected="" platform arch
  LOCATED_ARCHIVE=""
  LOCATED_VERSION=""

  if [ -n "$VERSION" ]; then
    expected="${VERSION#v}"
    case "$expected" in
      ''|*[!0-9A-Za-z._-]*) die "NIKI_VERSION is not a valid version: $VERSION" ;;
    esac
  fi

  # An extracted release archive holds the installer beside the binary; that
  # binary is already the one the archive shipped. It still needs a checksum
  # beside it unless the caller explicitly opted into an unverified local file.
  if [ -n "$source" ] && [ "$source" != "bash" ] && [ "$source" != "main" ]; then
    local dir
    dir="$(cd "$(dirname "$source")" && pwd)"
    [ -x "$dir/niki" ] && sibling="$dir/niki"
    if [ -n "$sibling" ] && [ -z "$ARCHIVE" ]; then
      platform="$(detect_platform)"
      arch="$(detect_arch)"
      verify_or_refuse_local "$sibling" "$dir/SHA256SUMS" "niki"
      local name_version
      name_version="$(version_from_name "$(basename "$dir")" "$platform" "$arch")"
      if [ -n "$expected" ] && [ -n "$name_version" ] && [ "$expected" != "$name_version" ]; then
        die "NIKI_VERSION=$expected does not match $(basename "$dir")"
      fi
      [ -n "$expected" ] || expected="$name_version"
      log "installing $(basename "$dir")/niki"
      install_binary "$sibling" "$expected"
      return 0
    fi
  fi

  find_archive
  archive="$LOCATED_ARCHIVE"
  if [ -n "$expected" ] && [ -n "$LOCATED_VERSION" ] && [ "$expected" != "$LOCATED_VERSION" ]; then
    die "NIKI_VERSION=$expected does not match $(basename "$archive")"
  fi
  [ -n "$expected" ] || expected="$LOCATED_VERSION"
  log "installing $(basename "$archive")"

  validate_archive "$archive"
  STAGE_DIR="$(mktemp -d)" || die "could not create a staging directory"
  tar -xzf "$archive" -C "$STAGE_DIR" || die "could not unpack $(basename "$archive")"
  binary="$(find "$STAGE_DIR" -type f -name niki | head -1)"
  [ -n "$binary" ] || die "archive contained no niki binary"

  install_binary "$binary" "$expected"
}

main "$@"
