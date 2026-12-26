#!/usr/bin/env bash
# Regression tests for install/install.sh.
#
# Run from anywhere:
#   bash install/tests/install-sh.test.sh
#
# Every case runs against a disposable HOME, prefix, TMPDIR and PATH. A fake
# `curl` serves fixture release metadata and archives; a fake `uname` selects
# the target platform; archives and checksums are built in the case directory.
# Nothing reads or writes the real user configuration or network.

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
INSTALL_SH="${INSTALL_SH:-$ROOT/install.sh}"
REAL_UNAME="$(command -v uname)"
REAL_BASH="$(command -v bash)"
SHA256_TOOL=""
if command -v sha256sum >/dev/null 2>&1; then
  SHA256_TOOL="sha256sum"
elif command -v shasum >/dev/null 2>&1; then
  SHA256_TOOL="shasum"
else
  SHA256_TOOL="openssl"
fi

TMPROOT="$(mktemp -d "${TMPDIR:-/tmp}/niki-install-test.XXXXXX")"
trap 'rm -rf "$TMPROOT"' EXIT

PASS=0
FAIL=0
CASE=""
CASE_NAME=""
RC=0
OUT=""

say() { printf '%s\n' "$*"; }
ok() { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
bad() {
  FAIL=$((FAIL + 1))
  printf '  FAIL %s: %s\n' "$CASE_NAME" "$1" >&2
  if [ -f "$CASE/out.log" ]; then
    printf '  --- output ---\n' >&2
    sed 's/^/  | /' "$CASE/out.log" >&2
    printf '  --- end ---\n' >&2
  fi
}

assert_ok() { if [ "$RC" -eq 0 ]; then ok "$1"; else bad "$1 (exit $RC)"; fi; }
assert_fail() { if [ "$RC" -ne 0 ]; then ok "$1"; else bad "$1 (expected non-zero, got 0)"; fi; }
assert_contains() {
  if grep -qF -- "$2" "$CASE/out.log"; then ok "$1"; else bad "$1 (missing: $2)"; fi
}
assert_file_contains() {
  if grep -qF -- "$2" "$3"; then ok "$1"; else bad "$1 (missing: $2 in $3)"; fi
}
assert_not_contains() {
  if grep -qF -- "$2" "$CASE/out.log"; then bad "$1 (unexpected: $2)"; else ok "$1"; fi
}
assert_exists() { if [ -e "$2" ]; then ok "$1"; else bad "$1 (missing: $2)"; fi; }
assert_absent() { if [ ! -e "$2" ]; then ok "$1"; else bad "$1 (unexpected: $2)"; fi; }
assert_version() {
  local got
  if [ ! -x "$2" ]; then bad "$1 (not executable: $2)"; return; fi
  got="$("$2" --version 2>&1)"
  if [ "$got" = "niki $3" ]; then ok "$1"; else bad "$1 (got '$got', want 'niki $3')"; fi
}
assert_tmp_clean() {
  local left
  left="$(find "$CASE/tmp" -mindepth 1 2>/dev/null | head -5)"
  if [ -z "$left" ]; then ok "$1"; else bad "$1 (leftover in TMPDIR: $left)"; fi
}
assert_bindir_clean() {
  local left
  left="$(find "$CASE/prefix/bin" -maxdepth 1 -name '.niki-install.*' 2>/dev/null | head -5)"
  if [ -z "$left" ]; then ok "$1"; else bad "$1 (leftover staging file: $left)"; fi
}

start_case() {
  CASE_NAME="$1"
  CASE="$TMPROOT/$(printf '%s' "$1" | tr -c 'A-Za-z0-9' '_')"
  mkdir -p "$CASE/home" "$CASE/prefix" "$CASE/tmp" "$CASE/assets" "$CASE/local"
  CURL_MODE="ok"
  CURL_METADATA="$CASE/assets/meta.json"
  CURL_LOG="$CASE/curl.log"
  FAKE_UNAME_S=""
  FAKE_UNAME_M=""
  CURL_MODE="ok"
  : > "$CURL_LOG"
  printf '== %s\n' "$CASE_NAME"
}

# --- fixtures ---------------------------------------------------------------

write_fake_binary() {
  local path="$1" version="$2"
  cat > "$path" <<EOF
#!/usr/bin/env bash
if [ "\${1:-}" = "--version" ]; then printf 'niki %s\n' "$version"; exit 0; fi
printf 'fake niki %s\n' "$version"
EOF
  chmod 0755 "$path"
}

sha256_of() {
  case "$SHA256_TOOL" in
    sha256sum) sha256sum "$1" | awk '{print $1}' ;;
    shasum) shasum -a 256 "$1" | awk '{print $1}' ;;
    *) openssl dgst -sha256 "$1" | awk '{print $NF}' ;;
  esac
}

# make_archive <version> <platform> <arch> [binary-version]
# Writes the archive into $CASE/assets and appends its digest to
# $CASE/assets/SHA256SUMS.
make_archive() {
  local version="$1" platform="$2" arch="$3" binver="${4:-$1}" dest="${5:-$CASE/assets}"
  local dirname="niki-${version}-${platform}-${arch}"
  local file="${dirname}.tar.gz"
  mkdir -p "$dest/$dirname"
  write_fake_binary "$dest/$dirname/niki" "$binver"
  printf 'readme\n' > "$dest/$dirname/README.md"
  tar -czf "$dest/$file" -C "$dest" "$dirname"
  rm -rf "$dest/$dirname"
  printf '%s  %s\n' "$(sha256_of "$dest/$file")" "$file" >> "$dest/SHA256SUMS"
}

# write_metadata <version> <platform> <arch> [sums|no-sums]
write_metadata() {
  local version="$1" platform="$2" arch="$3" sums="${4:-sums}"
  local asset="niki-${version}-${platform}-${arch}.tar.gz"
  local base="https://github.com/RavaniRoshan/niki/releases/download/v${version}"
  {
    printf '{\n  "tag_name": "v%s",\n  "assets": [\n' "$version"
    printf '    {"name": "%s", "browser_download_url": "%s/%s"}' "$asset" "$base" "$asset"
    if [ "$sums" = "sums" ]; then
      printf ',\n    {"name": "SHA256SUMS", "browser_download_url": "%s/SHA256SUMS"}\n' "$base"
    else
      printf '\n'
    fi
    printf '  ]\n}\n'
  } > "$CURL_METADATA"
}

install_tools() {
  local dest="$1" include_curl="${2:-yes}" cmd path
  mkdir -p "$dest"
  for cmd in bash env dirname basename ls head awk mktemp mkdir cp chmod mv rm tar gzip find tr grep cut sed wc install cat printf; do
    path="$(command -v "$cmd" 2>/dev/null || true)"
    [ -n "$path" ] && ln -sf "$path" "$dest/$cmd"
  done
  rm -f "$dest/uname"
  if [ "$SHA256_TOOL" = "sha256sum" ]; then ln -sf "$(command -v sha256sum)" "$dest/sha256sum"; fi
  if [ "$SHA256_TOOL" = "shasum" ]; then ln -sf "$(command -v shasum)" "$dest/shasum"; fi
  ln -sf "$(command -v openssl)" "$dest/openssl"

  cat > "$dest/uname" <<EOF
#!/usr/bin/env bash
if [ "\${1:-}" = "-s" ] && [ -n "\${FAKE_UNAME_S:-}" ]; then printf '%s\n' "\$FAKE_UNAME_S"; exit 0; fi
if [ "\${1:-}" = "-m" ] && [ -n "\${FAKE_UNAME_M:-}" ]; then printf '%s\n' "\$FAKE_UNAME_M"; exit 0; fi
exec "$REAL_UNAME" "\$@"
EOF
  chmod 0755 "$dest/uname"

  if [ "$include_curl" = "yes" ]; then
    cat > "$dest/curl" <<'EOF'
#!/usr/bin/env bash
set -u
out=""
url=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -*) shift ;;
    *) url="$1"; shift ;;
  esac
done
printf '%s\n' "$url" >> "${CURL_LOG:-/dev/null}"
mode="${CURL_MODE:-ok}"
send() {
  if [ -n "$out" ]; then cp "$1" "$out"; else cat "$1"; fi
}
case "$url" in
  */releases/download/*)
    name="${url##*/}"
    if [ "$mode" = "partial" ]; then
      if [ -n "$out" ]; then printf 'partial' > "$out"; fi
      printf 'curl: (56) Recv failure\n' >&2
      exit 56
    fi
    if [ "$mode" = "fail_download" ]; then
      printf 'curl: (22) The requested URL returned error: 404\n' >&2
      exit 22
    fi
    src="${CURL_ASSET_DIR:-}/$name"
    if [ ! -f "$src" ]; then
      printf 'curl: (22) no such fixture asset: %s\n' "$name" >&2
      exit 22
    fi
    send "$src"
    ;;
  *)
    if [ "$mode" = "fail_metadata" ]; then
      printf 'curl: (22) The requested URL returned error: 404\n' >&2
      exit 22
    fi
    if [ -z "${CURL_METADATA:-}" ] || [ ! -f "$CURL_METADATA" ]; then
      printf 'curl: (22) no metadata fixture\n' >&2
      exit 22
    fi
    send "$CURL_METADATA"
    ;;
esac
EOF
    chmod 0755 "$dest/curl"
  fi
}

run_install() {
  local cpath="$CASE/bin"
  if [ "${NO_CURL:-0}" = "1" ]; then cpath="$CASE/bin-nocurl"; fi
  set +e
  env -i \
    PATH="$cpath" \
    HOME="$CASE/home" \
    TMPDIR="$CASE/tmp" \
    NIKI_PREFIX="${NIKI_PREFIX:-$CASE/prefix}" \
    NIKI_VERSION="${NIKI_VERSION:-}" \
    NIKI_ARCHIVE="${NIKI_ARCHIVE:-}" \
    NIKI_ALLOW_UNVERIFIED_LOCAL="${NIKI_ALLOW_UNVERIFIED_LOCAL:-}" \
    NIKI_SHELL="${NIKI_SHELL:-}" \
    FAKE_UNAME_S="${FAKE_UNAME_S:-}" \
    FAKE_UNAME_M="${FAKE_UNAME_M:-}" \
    CURL_MODE="${CURL_MODE:-ok}" \
    CURL_METADATA="${CURL_METADATA:-}" \
    CURL_ASSET_DIR="$CASE/assets" \
    CURL_LOG="$CURL_LOG" \
    "$REAL_BASH" "$INSTALL_SH" "$@" > "$CASE/out.log" 2>&1
  RC=$?
  set -e
  OUT="$CASE/out.log"
}

# --- malicious archive builders --------------------------------------------

make_tar_with_entry() {
  # make_tar_with_entry <out> <kind: traversal|absolute|symlink|empty>
  python3 - "$1" "$2" <<'PY'
import io, sys, tarfile
out, kind = sys.argv[1], sys.argv[2]
with tarfile.open(out, "w:gz") as tf:
    if kind in ("traversal", "absolute", "symlink"):
        data = b'#!/usr/bin/env bash\necho "niki 2.11.0-beta.1"\n'
        ti = tarfile.TarInfo("niki-2.11.0-beta.1-linux-x86_64/niki")
        ti.size = len(data)
        ti.mode = 0o755
        tf.addfile(ti, io.BytesIO(data))
    if kind == "traversal":
        data = b"escaped\n"
        ti = tarfile.TarInfo("../escape.txt")
        ti.size = len(data)
        ti.mode = 0o644
        tf.addfile(ti, io.BytesIO(data))
    elif kind == "absolute":
        data = b"absolute\n"
        ti = tarfile.TarInfo("/tmp/niki-absolute-escape")
        ti.size = len(data)
        ti.mode = 0o644
        tf.addfile(ti, io.BytesIO(data))
    elif kind == "symlink":
        ti = tarfile.TarInfo("niki-2.11.0-beta.1-linux-x86_64/link")
        ti.type = tarfile.SYMTYPE
        ti.linkname = "/etc/passwd"
        tf.addfile(ti)
PY
}

# --- cases ------------------------------------------------------------------

start_case "remote latest verifies and installs atomically"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
run_install
assert_ok "installer exits 0"
assert_version "installed binary reports its version" "$CASE/prefix/bin/niki" "2.11.0-beta.1"
assert_contains "checksum verified" "verified niki-2.11.0-beta.1-linux-x86_64.tar.gz"
assert_contains "prints PATH guidance" "add to PATH:"
assert_tmp_clean "download temp dir removed"
assert_bindir_clean "no staging leftover"

start_case "pinned version requests the tag endpoint"
install_tools "$CASE/bin"
make_archive "2.10.0" linux x86_64
write_metadata "2.10.0" linux x86_64
NIKI_VERSION="2.10.0" run_install
assert_ok "pinned install exits 0"
assert_version "pinned version installed" "$CASE/prefix/bin/niki" "2.10.0"
if grep -q "/releases/tags/v2.10.0" "$CURL_LOG"; then ok "tag URL requested"; else bad "tag URL not requested (log: $(cat "$CURL_LOG"))"; fi

start_case "NIKI_VERSION mismatch with archive name is refused"
install_tools "$CASE/bin"
make_archive "2.10.0" linux x86_64
write_metadata "2.10.0" linux x86_64
NIKI_VERSION="2.11.0-beta.1" run_install
assert_fail "mismatched version refused"
assert_absent "binary not installed" "$CASE/prefix/bin/niki"
assert_tmp_clean "temp cleaned after metdata/version failure"

start_case "invalid NIKI_VERSION is refused"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
NIKI_VERSION="2.11;rm -rf /" run_install
assert_fail "invalid version refused"
assert_contains "explains invalid version" "NIKI_VERSION is not a valid version"

start_case "checksum mismatch refuses and keeps existing binary"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
printf '%064d  niki-2.11.0-beta.1-linux-x86_64.tar.gz\n' 0 > "$CASE/assets/SHA256SUMS"
run_install
assert_fail "checksum mismatch refused"
assert_contains "mentions checksum mismatch" "checksum mismatch"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"
assert_tmp_clean "temp cleaned after mismatch"
assert_bindir_clean "no staging leftover after mismatch"

start_case "malformed checksum digest is refused"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
printf 'nothex  niki-2.11.0-beta.1-linux-x86_64.tar.gz\n' > "$CASE/assets/SHA256SUMS"
run_install
assert_fail "malformed digest refused"
assert_contains "mentions malformed digest" "malformed digest"
assert_absent "nothing installed" "$CASE/prefix/bin/niki"

start_case "missing SHA256SUMS entry is refused"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.tar.gz\n' > "$CASE/assets/SHA256SUMS"
run_install
assert_fail "missing sum entry refused"
assert_contains "says no entry" "has no entry"

start_case "release without SHA256SUMS asset is refused"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64 "no-sums"
run_install
assert_fail "release without sums refused"
assert_contains "explains refusal" "publishes no SHA256SUMS"
assert_absent "nothing installed" "$CASE/prefix/bin/niki"

start_case "release without platform archive is refused"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" macos aarch64
write_metadata "2.11.0-beta.1" macos aarch64
run_install
assert_fail "missing linux artifact refused"
assert_contains "names missing artifact" "publishes no linux-x86_64 artifact"
assert_tmp_clean "no temp leaked"

start_case "macos arm64 selects macos-aarch64 archive"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" macos aarch64
write_metadata "2.11.0-beta.1" macos aarch64
FAKE_UNAME_S="Darwin" FAKE_UNAME_M="arm64" run_install
assert_ok "macos arm64 install exits 0"
assert_version "installed macos archive binary" "$CASE/prefix/bin/niki" "2.11.0-beta.1"

start_case "unsupported platform is refused"
install_tools "$CASE/bin"
FAKE_UNAME_S="Plan9" run_install
assert_fail "unsupported platform refused"
assert_contains "names unsupported platform" "unsupported platform: Plan9"

start_case "unsupported architecture is refused"
install_tools "$CASE/bin"
FAKE_UNAME_M="riscv64" run_install
assert_fail "unsupported architecture refused"
assert_contains "names unsupported architecture" "unsupported architecture: riscv64"

start_case "missing curl is refused with actionable message"
install_tools "$CASE/bin"
install_tools "$CASE/bin-nocurl" "no"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
NO_CURL=1 run_install
assert_fail "no-curl remote install refused"
assert_contains "says curl is required" "curl is required to download a release"

start_case "failed metadata request is refused"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
CURL_MODE="fail_metadata" run_install
assert_fail "metadata failure refused"
assert_contains "names metadata URL" "could not read release metadata"

start_case "partial asset download is refused and leaves old binary"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
CURL_MODE="partial" run_install
assert_fail "partial download refused"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"
assert_tmp_clean "partial download temp cleaned"

start_case "local archive with SHA256SUMS verifies without curl"
install_tools "$CASE/bin"
install_tools "$CASE/bin-nocurl" "no"
make_archive "2.11.0-beta.1" linux x86_64
cp "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64.tar.gz" "$CASE/local/"
cp "$CASE/assets/SHA256SUMS" "$CASE/local/"
NIKI_ARCHIVE="$CASE/local/niki-2.11.0-beta.1-linux-x86_64.tar.gz" NO_CURL=1 run_install
assert_ok "verified local archive installs"
assert_version "installed local archive binary" "$CASE/prefix/bin/niki" "2.11.0-beta.1"

start_case "local archive without SHA256SUMS is refused by default"
install_tools "$CASE/bin"
install_tools "$CASE/bin-nocurl" "no"
make_archive "2.11.0-beta.1" linux x86_64
cp "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64.tar.gz" "$CASE/local/"
NIKI_ARCHIVE="$CASE/local/niki-2.11.0-beta.1-linux-x86_64.tar.gz" NO_CURL=1 run_install
assert_fail "unverified local archive refused"
assert_contains "explains opt-in" "NIKI_ALLOW_UNVERIFIED_LOCAL=1"

start_case "local archive without SHA256SUMS installs with explicit opt-in"
install_tools "$CASE/bin"
install_tools "$CASE/bin-nocurl" "no"
make_archive "2.11.0-beta.1" linux x86_64
cp "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64.tar.gz" "$CASE/local/"
NIKI_ARCHIVE="$CASE/local/niki-2.11.0-beta.1-linux-x86_64.tar.gz" \
  NIKI_ALLOW_UNVERIFIED_LOCAL=1 NO_CURL=1 run_install
assert_ok "opt-in local archive installs"
assert_contains "warns about unverified install" "without a checksum"
assert_version "installed opted-in binary" "$CASE/prefix/bin/niki" "2.11.0-beta.1"

start_case "local archive checksum mismatch is refused"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
make_archive "2.11.0-beta.1" linux x86_64
cp "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64.tar.gz" "$CASE/local/"
printf '%064d  niki-2.11.0-beta.1-linux-x86_64.tar.gz\n' 0 > "$CASE/local/SHA256SUMS"
NIKI_ARCHIVE="$CASE/local/niki-2.11.0-beta.1-linux-x86_64.tar.gz" run_install
assert_fail "local checksum mismatch refused"
assert_contains "mentions checksum mismatch" "checksum mismatch"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"

start_case "nonexistent NIKI_ARCHIVE is refused"
install_tools "$CASE/bin"
NIKI_ARCHIVE="$CASE/local/missing.tar.gz" run_install
assert_fail "missing archive refused"
assert_contains "names missing archive" "NIKI_ARCHIVE does not exist"

start_case "archive discovered beside script verifies against sidecar"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
cp "$INSTALL_SH" "$CASE/local/install.sh"
cp "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64.tar.gz" "$CASE/local/"
cp "$CASE/assets/SHA256SUMS" "$CASE/local/"
set +e
env -i PATH="$CASE/bin" HOME="$CASE/home" TMPDIR="$CASE/tmp" NIKI_PREFIX="$CASE/prefix" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" "$REAL_BASH" "$CASE/local/install.sh" > "$CASE/out.log" 2>&1
RC=$?
set -e
assert_ok "discovered archive with sidecar installs"
assert_version "installed discovered archive binary" "$CASE/prefix/bin/niki" "2.11.0-beta.1"

start_case "extracted sibling binary without SHA256SUMS is refused"
install_tools "$CASE/bin"
mkdir -p "$CASE/local/niki-2.11.0-beta.1-linux-x86_64"
cp "$INSTALL_SH" "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/install.sh"
write_fake_binary "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/niki" "2.11.0-beta.1"
set +e
env -i PATH="$CASE/bin" HOME="$CASE/home" TMPDIR="$CASE/tmp" NIKI_PREFIX="$CASE/prefix" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" "$REAL_BASH" "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/install.sh" > "$CASE/out.log" 2>&1
RC=$?
set -e
assert_fail "unverified sibling binary refused"
assert_contains "explains opt-in" "NIKI_ALLOW_UNVERIFIED_LOCAL=1"

start_case "extracted sibling binary installs with sidecar checksum"
install_tools "$CASE/bin"
mkdir -p "$CASE/local/niki-2.11.0-beta.1-linux-x86_64"
cp "$INSTALL_SH" "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/install.sh"
write_fake_binary "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/niki" "2.11.0-beta.1"
printf '%s  niki\n' "$(sha256_of "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/niki")" > "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/SHA256SUMS"
set +e
env -i PATH="$CASE/bin" HOME="$CASE/home" TMPDIR="$CASE/tmp" NIKI_PREFIX="$CASE/prefix" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" "$REAL_BASH" "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/install.sh" > "$CASE/out.log" 2>&1
RC=$?
set -e
assert_ok "verified sibling binary installs"
assert_version "installed sibling binary" "$CASE/prefix/bin/niki" "2.11.0-beta.1"

start_case "extracted sibling binary version mismatch is refused"
install_tools "$CASE/bin"
mkdir -p "$CASE/local/niki-2.11.0-beta.1-linux-x86_64"
cp "$INSTALL_SH" "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/install.sh"
write_fake_binary "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/niki" "9.9.9"
printf '%s  niki\n' "$(sha256_of "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/niki")" > "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/SHA256SUMS"
set +e
env -i PATH="$CASE/bin" HOME="$CASE/home" TMPDIR="$CASE/tmp" NIKI_PREFIX="$CASE/prefix" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" "$REAL_BASH" "$CASE/local/niki-2.11.0-beta.1-linux-x86_64/install.sh" > "$CASE/out.log" 2>&1
RC=$?
set -e
assert_fail "version mismatch refused"
assert_contains "reports version mismatch" "reports version '9.9.9', expected '2.11.0-beta.1'"
assert_absent "nothing installed" "$CASE/prefix/bin/niki"

start_case "archive with parent traversal is refused before extraction"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
make_tar_with_entry "$CASE/local/evil.tar.gz" traversal
printf '%s  evil.tar.gz\n' "$(sha256_of "$CASE/local/evil.tar.gz")" > "$CASE/local/SHA256SUMS"
NIKI_ARCHIVE="$CASE/local/evil.tar.gz" run_install
assert_fail "traversal archive refused"
assert_contains "names parent path problem" "archive contains a parent path"
assert_absent "escape file was not written" "$CASE/tmp/escape.txt"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"
assert_tmp_clean "temp cleaned after rejected archive"

start_case "archive with absolute path is refused"
install_tools "$CASE/bin"
make_tar_with_entry "$CASE/local/evil.tar.gz" absolute
printf '%s  evil.tar.gz\n' "$(sha256_of "$CASE/local/evil.tar.gz")" > "$CASE/local/SHA256SUMS"
NIKI_ARCHIVE="$CASE/local/evil.tar.gz" run_install
assert_fail "absolute-path archive refused"
assert_contains "names absolute path problem" "archive contains an absolute path"
assert_absent "absolute escape not written" "/tmp/niki-absolute-escape"

start_case "archive with symlink entry is refused"
install_tools "$CASE/bin"
make_tar_with_entry "$CASE/local/evil.tar.gz" symlink
printf '%s  evil.tar.gz\n' "$(sha256_of "$CASE/local/evil.tar.gz")" > "$CASE/local/SHA256SUMS"
NIKI_ARCHIVE="$CASE/local/evil.tar.gz" run_install
assert_fail "symlink archive refused"
assert_contains "names link problem" "archive contains a link or special file"

start_case "corrupt archive keeps previous binary"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
printf 'not a tarball\n' > "$CASE/local/broken.tar.gz"
printf '%s  broken.tar.gz\n' "$(sha256_of "$CASE/local/broken.tar.gz")" > "$CASE/local/SHA256SUMS"
NIKI_ARCHIVE="$CASE/local/broken.tar.gz" run_install
assert_fail "corrupt archive refused"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"
assert_tmp_clean "temp cleaned after corrupt archive"

start_case "archive without niki binary is refused"
install_tools "$CASE/bin"
mkdir -p "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64"
printf 'readme\n' > "$CASE/assets/niki-2.11.0-beta.1-linux-x86_64/README.md"
tar -czf "$CASE/local/empty.tar.gz" -C "$CASE/assets" "niki-2.11.0-beta.1-linux-x86_64"
printf '%s  empty.tar.gz\n' "$(sha256_of "$CASE/local/empty.tar.gz")" > "$CASE/local/SHA256SUMS"
NIKI_ARCHIVE="$CASE/local/empty.tar.gz" run_install
assert_fail "archive without binary refused"
assert_contains "says archive had no niki" "archive contained no niki binary"
assert_tmp_clean "temp cleaned after empty archive"

start_case "candidate binary with wrong version is not installed"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
make_archive "2.11.0-beta.1" linux x86_64 "9.9.9"
write_metadata "2.11.0-beta.1" linux x86_64
run_install
assert_fail "wrong binary version refused"
assert_contains "reports expected version" "expected '2.11.0-beta.1'"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"
assert_bindir_clean "no staging leftover"
assert_tmp_clean "temp cleaned"

start_case "read-only prefix fails cleanly and keeps existing binary"
install_tools "$CASE/bin"
mkdir -p "$CASE/prefix/bin"
write_fake_binary "$CASE/prefix/bin/niki" "2.9.0"
chmod 0555 "$CASE/prefix/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
run_install
chmod 0755 "$CASE/prefix/bin"
assert_fail "read-only prefix refused"
assert_version "previous binary untouched" "$CASE/prefix/bin/niki" "2.9.0"
assert_tmp_clean "temp cleaned after permission failure"

start_case "home with spaces and non-ASCII installs and quotes PATH"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
mkdir -p "$CASE/home dir ü"
printf '# bashrc\n' > "$CASE/home dir ü/.bashrc"
set +e
env -i PATH="$CASE/bin" HOME="$CASE/home dir ü" TMPDIR="$CASE/tmp" \
  NIKI_PREFIX="" NIKI_VERSION="" NIKI_ARCHIVE="" NIKI_ALLOW_UNVERIFIED_LOCAL="" NIKI_SHELL="1" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" CURL_MODE="ok" CURL_METADATA="$CURL_METADATA" \
  CURL_ASSET_DIR="$CASE/assets" CURL_LOG="$CURL_LOG" \
  "$REAL_BASH" "$INSTALL_SH" > "$CASE/out.log" 2>&1
RC=$?
set -e
assert_ok "install into spaced/non-ASCII home"
assert_version "installed binary in spaced home" "$CASE/home dir ü/.local/niki/bin/niki" "2.11.0-beta.1"
assert_file_contains "PATH line written to bashrc" "export PATH=\"$CASE/home dir ü/.local/niki/bin:\$PATH\"" "$CASE/home dir ü/.bashrc"
if grep -qF "add to PATH:  export PATH=\"$CASE/home dir ü/.local/niki/bin:\$PATH\"" "$CASE/out.log"; then ok "printed PATH line keeps quoting"; else bad "printed PATH line lost quoting"; fi

start_case "NIKI_SHELL=1 appends once and only when asked"
install_tools "$CASE/bin"
make_archive "2.11.0-beta.1" linux x86_64
write_metadata "2.11.0-beta.1" linux x86_64
printf '# bashrc\n' > "$CASE/home/.bashrc"
NIKI_SHELL="1" run_install
assert_ok "install with NIKI_SHELL=1"
if [ "$(grep -cF "export PATH=\"$CASE/prefix/bin:\$PATH\"" "$CASE/home/.bashrc")" = "1" ]; then ok "rc line appended once"; else bad "rc line count wrong"; fi
NIKI_SHELL="" run_install
assert_ok "reinstall without NIKI_SHELL"
if [ "$(grep -cF "export PATH=\"$CASE/prefix/bin:\$PATH\"" "$CASE/home/.bashrc")" = "1" ]; then ok "rc untouched without NIKI_SHELL"; else bad "rc changed unexpectedly"; fi

start_case "concurrent installs leave one complete executable"
install_tools "$CASE/bin"
mkdir -p "$CASE/assets-a" "$CASE/assets-b"
make_archive "2.10.0" linux x86_64 "2.10.0" "$CASE/assets-a"
make_archive "2.11.0-beta.1" linux x86_64 "2.11.0-beta.1" "$CASE/assets-b"
CURL_METADATA="$CASE/assets-a/meta.json" write_metadata "2.10.0" linux x86_64
CURL_METADATA="$CASE/assets-b/meta.json" write_metadata "2.11.0-beta.1" linux x86_64
env -i PATH="$CASE/bin" HOME="$CASE/home" TMPDIR="$CASE/tmp" NIKI_PREFIX="$CASE/prefix" \
  NIKI_VERSION="2.10.0" NIKI_ARCHIVE="" NIKI_ALLOW_UNVERIFIED_LOCAL="" NIKI_SHELL="" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" CURL_MODE="ok" CURL_METADATA="$CASE/assets-a/meta.json" \
  CURL_ASSET_DIR="$CASE/assets-a" CURL_LOG="$CURL_LOG" \
  "$REAL_BASH" "$INSTALL_SH" > "$CASE/out-a.log" 2>&1 &
pid_a=$!
env -i PATH="$CASE/bin" HOME="$CASE/home" TMPDIR="$CASE/tmp" NIKI_PREFIX="$CASE/prefix" \
  NIKI_VERSION="2.11.0-beta.1" NIKI_ARCHIVE="" NIKI_ALLOW_UNVERIFIED_LOCAL="" NIKI_SHELL="" \
  FAKE_UNAME_S="" FAKE_UNAME_M="" CURL_MODE="ok" CURL_METADATA="$CASE/assets-b/meta.json" \
  CURL_ASSET_DIR="$CASE/assets-b" CURL_LOG="$CURL_LOG" \
  "$REAL_BASH" "$INSTALL_SH" > "$CASE/out-b.log" 2>&1 &
pid_b=$!
wait "$pid_a"; rc_a=$?
wait "$pid_b"; rc_b=$?
if [ "$rc_a" -eq 0 ] && [ "$rc_b" -eq 0 ]; then ok "both concurrent installs exited 0"; else bad "concurrent installs exited $rc_a/$rc_b"; fi
got="$("$CASE/prefix/bin/niki" --version 2>&1)"
case "$got" in
  "niki 2.10.0"|"niki 2.11.0-beta.1") ok "final binary is complete ($got)" ;;
  *) bad "final binary corrupted: '$got'" ;;
esac
assert_bindir_clean "no staging leftovers after concurrent installs"
assert_tmp_clean "temp cleaned after concurrent installs"

say ""
say "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
