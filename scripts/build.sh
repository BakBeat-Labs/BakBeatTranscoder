#!/usr/bin/env bash
# Build BakBeat Transcoder (bbt) and its bundled media tools natively on the
# current host, reusing previously compiled dependencies, then assemble, verify
# and package a release archive. No GitHub Actions involved.
#
# Usage:
#   scripts/build.sh                     build every unit, assemble dist/,
#                                        run distribution validation, package
#   scripts/build.sh --unit ffmpeg       build/refresh one unit only
#   scripts/build.sh --unit atracdenc
#   scripts/build.sh --unit aal
#   scripts/build.sh --unit bbt
#   scripts/build.sh --unit netmd        (Windows only)
#
# Options:
#   --force        rebuild every unit even when the cached build matches
#   --no-validate  skip strict distribution validation + compliance + smoke
#   --out DIR      write the packaged archive to DIR (default: repo root)
#
# Host platform is detected automatically and mapped to the lock manifest:
#   macOS arm64 -> macos-arm64      Linux x86_64 -> linux-x86_64
#   Windows x86_64 -> windows-x86_64
#
# Each unit builds into its own cache directory (ffmpeg-dist/, atracdenc-dist/,
# aal-dist/, bbt-dist/, netmd-dist/) and is skipped when the cached build still
# matches the locked toolchain inputs. FFmpeg first tries to download the
# published pinned binaries (toolchain release assets); it only compiles from
# source when they are not published for the current pin.
#
# Distribution validation uses the strict contract from docs/testing/toolchain.md
# (BBT_DISTRIBUTION_VALIDATION=1 with all four BBT_*_PATH overrides).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

py() { python3 "$@"; }
lock() {
  py -c 'import functools,json,sys; print(functools.reduce(lambda d,k: d[k], sys.argv[2].split("."), json.load(open(sys.argv[1]))))' \
    "$root/toolchain/toolchain.lock.json" "$1"
}

# Portable hashing: stock macOS has no sha256sum, Windows has no bash at all.
hashfile() { # sha256 of one file
  py -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$1"
}
hashfiles() { # combined sha256 of null-terminated file names on stdin
  py -c '
import hashlib, sys

def read0():
    buf = b""
    while True:
        ch = sys.stdin.buffer.read(1)
        if not ch:
            if buf:
                yield buf
            return
        if ch == b"\0":
            yield buf
            buf = b""
        else:
            buf += ch

h = hashlib.sha256()
for n in read0():
    h.update(n)
    h.update(b"\0")
    h.update(open(n, "rb").read())
print(h.hexdigest())'
}

# ── Host platform detection ───────────────────────────────────────────────────
os="$(uname -s)"
case "$os" in
  Darwin) host_os=macos ;;
  MINGW*|MSYS*|CYGWIN*) host_os=windows ;;
  Linux) host_os=linux ;;
  *) echo "unsupported host OS: $os" >&2; exit 2 ;;
esac

host_arch="$(uname -m)"
case "$host_arch" in
  arm64|aarch64) host_arch=arm64 ;;
  x86_64|amd64) host_arch=x86_64 ;;
  *) echo "unsupported host architecture: $host_arch" >&2; exit 2 ;;
esac

case "$host_os-$host_arch" in
  macos-arm64)   platform=macos-arm64     ffmpeg_target=macos-arm64 ;;
  macos-x86_64)  echo "macOS x86_64 is not a locked release platform" >&2; exit 2 ;;
  linux-x86_64)  platform=linux-x86_64    ffmpeg_target=linux64 ;;
  windows-x86_64) platform=windows-x86_64 ffmpeg_target=win64 ;;
  *) echo "unsupported platform: $host_os-$host_arch" >&2; exit 2 ;;
esac

exe=""; [ "$host_os" = "windows" ] && exe=".exe"
archive="$(lock "platforms.$platform.archive")"
repo_owner_repo="$(git remote get-url origin | sed -E 's#^.*github\.com[:/]##; s#\.git$##')"

# ── Options ───────────────────────────────────────────────────────────────────
unit=""
force=0
validate=1
out_dir="."
while [[ $# -gt 0 ]]; do
  case "$1" in
    --unit) unit="${2:?--unit needs a name}"; shift 2 ;;
    --force) force=1; shift ;;
    --no-validate) validate=0; shift ;;
    --out) out_dir="${2:?--out needs a directory}"; mkdir -p "$out_dir"; shift 2 ;;
    -h|--help) sed -n '2,28p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

# ── Cache keys ────────────────────────────────────────────────────────────────
# Mirrors the per-unit keys the old GitHub Actions used: a unit is rebuilt only
# when its locked inputs (or its build script/patches/source) change.
cache_key() {
  local name="$1"
  case "$name" in
    ffmpeg)
      py - "$platform" <<'PY'
import hashlib, json, sys
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"ffmpeg": d["ffmpeg"], "ffmpeg_dependencies": d["ffmpeg_dependencies"], "platform": d["platforms"][sys.argv[1]]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      find patches -name 'ffmpeg*.patch' -type f -print0 | sort -z | hashfiles
      hashfile scripts/toolchain/build_ffmpeg.sh
      ;;
    atracdenc)
      py <<'PY'
import hashlib, json
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"atracdenc": d["tools"]["atracdenc"], "libsndfile": d["tools"]["libsndfile"]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      hashfile scripts/toolchain/build_atracdenc.sh
      ;;
    aal)
      py <<'PY'
import hashlib, json
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"atracdenc-aal": d["tools"]["atracdenc-aal"]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      hashfile scripts/toolchain/build_aal.py
      ;;
    bbt)
      hashfile Cargo.lock
      hashfile Cargo.toml
      find src -type f -print0 | sort -z | hashfiles
      hashfile scripts/toolchain/build_bbt.sh
      ;;
    netmd)
      py <<'PY'
import hashlib, json
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"libwdi": d["tools"]["libwdi"]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      hashfile scripts/toolchain/build-netmd-driver.ps1
      ;;
  esac
}

unit_key() {
  cache_key "$1" | py -c 'import hashlib,sys; print(hashlib.sha256(sys.stdin.read().encode()).hexdigest())'
}

cached_key() {
  local name="$1"
  local marker="${name}-dist/.bbt-build-key"
  [[ -f "$marker" ]] && cat "$marker" || true
}

mark_built() {
  local name="$1"
  printf '%s\n' "$(unit_key "$name")" > "${name}-dist/.bbt-build-key"
}

unit_binaries_present() {
  local name="$1"
  case "$name" in
    ffmpeg)    [[ -x "ffmpeg-dist/ffmpeg$exe" && -x "ffmpeg-dist/ffprobe$exe" ]] ;;
    atracdenc) [[ -x "atracdenc-dist/atracdenc$exe" && -d "atracdenc-dist/relink" ]] ;;
    aal)       [[ -x "aal-dist/atracdenc-aal$exe" ]] ;;
    bbt)       [[ -x "bbt-dist/bbt$exe" ]] ;;
    netmd)     [[ -f "netmd-dist/bakbeat-netmd-driver.exe" ]] ;;
  esac
}

download_published_ffmpeg() {
  local ref
  ref="$(lock ffmpeg.ref)"
  local base="https://github.com/$repo_owner_repo/releases/download/$ref"
  local asset="ffmpeg-$platform.tar.gz"
  local tmp
  tmp="$(mktemp -d)"
  local rc=1
  if curl -fsSL -o "$tmp/ffmpeg.tar.gz" "$base/$asset" \
     && curl -fsSL -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"; then
    local expected actual
    expected="$(awk -v a="$asset" '$2 == a {print $1}' "$tmp/SHA256SUMS")"
    if [[ -n "$expected" ]]; then
      actual="$(hashfile "$tmp/ffmpeg.tar.gz")"
      if [[ "$expected" == "$actual" ]]; then
        rm -rf ffmpeg-dist && mkdir -p ffmpeg-dist
        tar -xzf "$tmp/ffmpeg.tar.gz" -C ffmpeg-dist
        echo "downloaded published FFmpeg binaries for $ref"
        rc=0
      else
        echo "published FFmpeg checksum mismatch for $asset" >&2
      fi
    else
      echo "published FFmpeg SHA256SUMS missing $asset" >&2
    fi
  fi
  rm -rf "$tmp"
  return "$rc"
}

build_unit() {
  local name="$1"
  echo ""
  echo "=== unit: $name ($platform) ==="

  if [[ "$force" -ne 1 ]] && [[ "$(cached_key "$name")" == "$(unit_key "$name")" ]] \
     && unit_binaries_present "$name"; then
    echo "reusing cached build in ${name}-dist/ (inputs unchanged)"
    return 0
  fi

  case "$name" in
    ffmpeg)
      # Prefer the pinned binaries published to the toolchain release; fall
      # back to a source build only when they are not published for this pin.
      if download_published_ffmpeg; then
        mark_built ffmpeg
        return 0
      fi
      echo "published FFmpeg binaries not available for $(lock ffmpeg.ref); building from source" >&2
      if [[ "$host_os" != "macos" ]] && ! command -v docker >/dev/null 2>&1; then
        echo "error: building FFmpeg for $platform needs Docker (FFmpeg-Builds scripts)." >&2
        echo "       Install Docker, or publish the pinned binaries once with scripts/publish-toolchain.sh." >&2
        exit 1
      fi
      bash scripts/toolchain/build_ffmpeg.sh "$ffmpeg_target" ffmpeg-dist
      ;;
    atracdenc)
      bash scripts/toolchain/build_atracdenc.sh atracdenc-work atracdenc-dist
      ;;
    aal)
      local aal_args=("--output" "aal-dist")
      if [[ "$host_os" == "macos" ]]; then
        aal_args+=("--osx-arch" "arm64")
        aal_args+=("--osx-deployment-target" "${BBT_AAL_OSX_DEPLOYMENT_TARGET:-26.0}")
      fi
      py scripts/toolchain/build_aal.py "${aal_args[@]}"
      ;;
    bbt)
      bash scripts/toolchain/build_bbt.sh "$platform" bbt-dist
      ;;
    netmd)
      if [[ "$host_os" != "windows" ]]; then
        echo "netmd is a Windows-only unit" >&2
        exit 2
      fi
      if ! command -v pwsh >/dev/null 2>&1; then
        echo "error: pwsh is required to build the NetMD driver helper" >&2
        exit 1
      fi
      local wdk=()
      [[ -n "${BBT_WDK_DIRECTORY:-}" ]] && wdk=(-WdkDirectory "$BBT_WDK_DIRECTORY")
      pwsh -NoProfile -File scripts/toolchain/build-netmd-driver.ps1 \
        -DistDirectory netmd-dist -WorkDirectory netmd-work "${wdk[@]}"
      ;;
  esac

  unit_binaries_present "$name" || { echo "error: $name build did not produce its binaries" >&2; exit 1; }
  mark_built "$name"
  echo "unit $name built -> ${name}-dist/"
}

# ── Build units ───────────────────────────────────────────────────────────────
if [[ -n "$unit" ]]; then
  case "$unit" in
    ffmpeg|atracdenc|aal|bbt|netmd) ;;
    *) echo "unknown unit: $unit (expected ffmpeg, atracdenc, aal, bbt, netmd)" >&2; exit 2 ;;
  esac
  build_unit "$unit"
  echo ""
  echo "=== $unit ready: ${unit}-dist/ ==="
  exit 0
fi

echo "host: $host_os-$host_arch  platform: $platform  archive: $archive"
echo "repo: $repo_owner_repo"

build_unit ffmpeg
build_unit atracdenc
build_unit aal
build_unit bbt
if [[ "$host_os" == "windows" ]]; then
  build_unit netmd
fi

# ── Assemble dist/ ────────────────────────────────────────────────────────────
echo ""
echo "=== assembling dist/ ==="
rm -rf dist && mkdir -p dist
cp "ffmpeg-dist/ffmpeg$exe" "ffmpeg-dist/ffprobe$exe" dist/
cp atracdenc-dist/atracdenc* dist/
cp -R atracdenc-dist/relink dist/relink
cp aal-dist/atracdenc-aal* dist/
cp -R aal-dist/notices dist/notices
cp bbt-dist/bbt* dist/
if [[ "$host_os" == "windows" ]]; then
  cp netmd-dist/* dist/
fi
cp LICENSE dist/LICENSE
chmod +x dist/* 2>/dev/null || true
ls -lh dist/

# ── Distribution validation (strict) ──────────────────────────────────────────
if [[ "$validate" -eq 1 ]]; then
  echo ""
  echo "=== validating locked toolchain ==="
  py scripts/toolchain/verify_toolchain.py \
    --manifest toolchain/toolchain.lock.json \
    --platform "$platform" \
    --ffmpeg "dist/ffmpeg$exe" \
    --ffprobe "dist/ffprobe$exe" \
    --atracdenc "dist/atracdenc$exe" \
    --atracdenc-aal "dist/atracdenc-aal$exe" \
    --bbt "dist/bbt$exe" \
    --json-out dist/toolchain-verification.json

  echo ""
  echo "=== strict distribution validation ==="
  export BBT_DISTRIBUTION_VALIDATION=1
  export BBT_FFMPEG_PATH="$PWD/dist/ffmpeg$exe"
  export BBT_FFPROBE_PATH="$PWD/dist/ffprobe$exe"
  export BBT_ATRACDENC_PATH="$PWD/dist/atracdenc$exe"
  export BBT_ATRACDENC_AAL_PATH="$PWD/dist/atracdenc-aal$exe"
  export PATH="$PWD/dist:$PATH"
  cargo test --locked -- --nocapture

  echo ""
  echo "=== generating compliance materials ==="
  py scripts/toolchain/generate_compliance.py \
    --manifest toolchain/toolchain.lock.json \
    --platform "$platform" \
    --output dist \
    --bin-dir dist

  echo ""
  echo "=== packaged distribution smoke test ==="
  if [[ "$host_os" == "windows" ]]; then
    pwsh -NoProfile -File scripts/validate-distribution.ps1 -Dist dist
  else
    bash scripts/validate-distribution.sh dist
  fi
else
  echo ""
  echo "=== validation skipped (--no-validate) ==="
fi

# ── Corresponding source ──────────────────────────────────────────────────────
echo ""
echo "=== generating corresponding source ==="
py scripts/toolchain/fetch_sources.py \
  --manifest toolchain/toolchain.lock.json \
  --platform "$platform" \
  --output source-dist

# ── Package ───────────────────────────────────────────────────────────────────
echo ""
echo "=== packaging $archive ==="
if [[ "$host_os" == "windows" ]]; then
  pwsh -NoProfile -Command "Get-ChildItem dist | Format-Table Name, Length; Compress-Archive -Path dist\* -DestinationPath \"$out_dir/$archive\" -Force"
else
  tar -czf "$out_dir/$archive" -C dist .
fi
ls -lh "$out_dir/$archive"
echo ""
echo "=== build complete ==="
echo "archive:      $out_dir/$archive"
echo "source:       source-dist/*.tar.gz"
echo "next steps:   scripts/sign.sh \"$out_dir/$archive\"   (optional local signing)"
echo "              scripts/publish.sh <version>            (publish to GitHub when you choose)"
