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
# matches the locked toolchain inputs.
#
# On macOS/Linux, FFmpeg first tries to download the published pinned binaries
# (toolchain release assets); it only compiles from source when they are not
# published for the current pin.
#
# On Windows, FFmpeg is reused from the Deckard MSVC build output (shared DLL
# layout) without rebuilding FFmpeg. Set BBT_DECKARD_FFMPEG_OUT to override the
# default sibling location ../deckard-ffmpeg/build-win64/out. The assembled
# distribution bundles the FFmpeg DLLs and the required MSVC runtime DLLs.
#
# Distribution validation uses the strict contract from docs/testing/toolchain.md
# (BBT_DISTRIBUTION_VALIDATION=1 with all four BBT_*_PATH overrides).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

# Rust installed with rustup is not always on the default Git Bash PATH.
if [[ -d "$HOME/.cargo/bin" ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi

# Stock macOS has python3; Windows Git Bash may expose a non-working python3
# app-execution alias while a real `python` is installed.
if command -v python3 >/dev/null 2>&1 && python3 -c 'import sys' >/dev/null 2>&1; then
  py() { python3 "$@"; }
elif command -v python >/dev/null 2>&1 && python -c 'import sys' >/dev/null 2>&1; then
  py() { python "$@"; }
else
  echo "error: Python 3 is required" >&2
  exit 1
fi

lock() {
  py -c 'import functools,json,sys; print(functools.reduce(lambda d,k: d[k], sys.argv[2].split("."), json.load(open(sys.argv[1]))))' \
    "$root/toolchain/toolchain.lock.json" "$1"
}

# Portable hashing: stock macOS has no sha256sum, Windows has no bash at all.
# Git Bash tools emit POSIX paths (/c/...) that native Windows Python cannot
# open directly, so normalize them before opening.
hashfile() { # sha256 of one file
  py -c '
import hashlib, os, re, sys
p = sys.argv[1]
if os.name == "nt":
    m = re.match(r"^/([A-Za-z])/(.*)$", p)
    if m:
        p = f"{m.group(1).upper()}:/{m.group(2)}"
print(hashlib.sha256(open(p, "rb").read()).hexdigest())' "$1"
}
hashfiles() { # combined sha256 of null-terminated file names on stdin
  py -c '
import hashlib, os, re, sys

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

def native(raw):
    if os.name == "nt":
        text = raw.decode()
        m = re.match(r"^/([A-Za-z])/(.*)$", text)
        if m:
            return f"{m.group(1).upper()}:/{m.group(2)}"
    return raw

h = hashlib.sha256()
for n in read0():
    h.update(n)
    h.update(b"\0")
    h.update(open(native(n), "rb").read())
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

native_path() {
  if [[ "$host_os" == "windows" ]]; then
    cygpath -w "$1"
  else
    printf '%s\n' "$1"
  fi
}

to_posix_path() {
  local p="$1"
  if [[ "$host_os" == "windows" && "$p" =~ ^[A-Za-z]:[\\/] ]]; then
    cygpath -u "$p"
  else
    printf '%s\n' "$p"
  fi
}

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
    -h|--help) sed -n '2,40p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

# ── Windows FFmpeg / MSVC runtime helpers ─────────────────────────────────────
deckard_ffmpeg_out() {
  local candidate="${BBT_DECKARD_FFMPEG_OUT:-}"
  if [[ -z "$candidate" ]]; then
    candidate="$root/../deckard-ffmpeg/build-win64/out"
  fi
  candidate="$(to_posix_path "$candidate")"
  if [[ -d "$candidate" ]]; then
    (cd "$candidate" && pwd)
  fi
}

ffmpeg_shared_libs() {
  py - "$platform" <<'PY'
import json, sys
d = json.load(open("toolchain/toolchain.lock.json"))
p = d["platforms"][sys.argv[1]]
ff = dict(d["ffmpeg"])
ff.update(p.get("ffmpeg_override", {}))
for name in ff.get("shared_libraries", []):
    print(name)
PY
}

msvc_runtime_libs() {
  py - "$platform" <<'PY'
import json, sys
d = json.load(open("toolchain/toolchain.lock.json"))
p = d["platforms"][sys.argv[1]]
for name in p.get("msvc_runtime", {}).get("libraries", []):
    print(name)
PY
}

msvc_crt_dir() {
  if [[ -n "${BBT_MSVC_RUNTIME_DIR:-}" ]]; then
    local d
    d="$(to_posix_path "$BBT_MSVC_RUNTIME_DIR")"
    printf '%s\n' "$d"
    return 0
  fi
  local out
  out="$(pwsh -NoProfile -Command '$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"; if (-not (Test-Path $vswhere)) { exit 1 }; $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath; if (-not $vs) { exit 1 }; foreach ($redist in (Get-ChildItem (Join-Path $vs "VC\Redist\MSVC") -Directory | Sort-Object Name -Descending)) { $x64 = Join-Path $redist.FullName "x64"; if (Test-Path $x64) { $crt = Get-ChildItem $x64 -Directory -Filter "Microsoft.VC*.CRT" | Select-Object -First 1; if ($crt) { Write-Output $crt.FullName; exit 0 } } }; exit 1' | tr -d '\r')"
  if [[ -z "$out" ]]; then
    return 1
  fi
  to_posix_path "$out"
}

msvc_redist_txt() {
  if [[ -n "${BBT_MSVC_REDIST_TXT:-}" ]]; then
    local f
    f="$(to_posix_path "$BBT_MSVC_REDIST_TXT")"
    printf '%s\n' "$f"
    return 0
  fi
  local out
  out="$(pwsh -NoProfile -Command '$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"; if (-not (Test-Path $vswhere)) { exit 1 }; $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath; if (-not $vs) { exit 1 }; $p = Join-Path $vs "Licenses\1033\Redist.txt"; if (Test-Path $p) { Write-Output $p }' | tr -d '\r')"
  if [[ -z "$out" ]]; then
    return 1
  fi
  to_posix_path "$out"
}

stage_msvc_runtime() {
  local crt
  crt="$(msvc_crt_dir)" || {
    echo "error: cannot locate the MSVC x64 CRT redistributable directory; set BBT_MSVC_RUNTIME_DIR" >&2
    exit 1
  }
  local dll
  while IFS= read -r dll; do
    [[ -z "$dll" ]] && continue
    if [[ ! -f "$crt/$dll" ]]; then
      echo "error: MSVC runtime DLL not found: $crt/$dll" >&2
      exit 1
    fi
    cp "$crt/$dll" dist/
  done < <(msvc_runtime_libs | tr -d '\r')
}

stage_msvc_license() {
  local redist
  redist="$(msvc_redist_txt)" || {
    echo "error: cannot locate Visual Studio Redist.txt; set BBT_MSVC_REDIST_TXT" >&2
    exit 1
  }
  mkdir -p dist/licenses/msvc
  cp "$redist" dist/licenses/msvc/Redist.txt
}

stage_ffmpeg_licenses() {
  if [[ -d ffmpeg-dist/licenses || -f ffmpeg-dist/THIRD-PARTY-LICENSES || -f ffmpeg-dist/BUILD_INFO.txt ]]; then
    mkdir -p dist/licenses/ffmpeg
    if [[ -d ffmpeg-dist/licenses ]]; then
      cp -R ffmpeg-dist/licenses/. dist/licenses/ffmpeg/
    fi
    local f
    for f in THIRD-PARTY-LICENSES BUILD_INFO.txt LICENSE.txt; do
      [[ -f "ffmpeg-dist/$f" ]] && cp "ffmpeg-dist/$f" dist/licenses/ffmpeg/
    done
    for f in ffmpeg-dist/COPYING.*; do
      [[ -f "$f" ]] && cp "$f" dist/licenses/ffmpeg/
    done
  fi
}

configure_msvc_linker() {
  if [[ "$host_os" != "windows" ]]; then
    return 0
  fi
  if command -v cl >/dev/null 2>&1; then
    local msvc_bin
    msvc_bin="$(dirname "$(command -v cl)")"
    export PATH="$msvc_bin:$PATH"
    if [[ -z "${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER:-}" && -x "$msvc_bin/link.exe" ]]; then
      if command -v cygpath >/dev/null 2>&1; then
        export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$(cygpath -w "$msvc_bin/link.exe")"
      else
        export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$msvc_bin/link.exe"
      fi
    fi
    return 0
  fi
  if [[ -z "${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER:-}" ]] && command -v pwsh >/dev/null 2>&1; then
    local link_path link_posix
    link_path="$(pwsh -NoProfile -Command '$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"; if (-not (Test-Path $vswhere)) { exit 1 }; $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath; if (-not $vs) { exit 1 }; $msvc = Get-ChildItem (Join-Path $vs "VC\Tools\MSVC") -Directory | Sort-Object Name -Descending | Select-Object -First 1; $link = Join-Path $msvc.FullName "bin\Hostx64\x64\link.exe"; if (Test-Path $link) { Write-Output $link }' | tr -d '\r')"
    if [[ -n "$link_path" ]]; then
      link_posix="$(to_posix_path "$link_path")"
      export PATH="$(dirname "$link_posix"):$PATH"
      export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$link_path"
    fi
  fi
}

# ── Cache keys ────────────────────────────────────────────────────────────────
# Mirrors the per-unit keys the old GitHub Actions used: a unit is rebuilt only
# when its locked inputs (or its build script/patches/source) change.
#
# Build recipe hashing is platform-scoped via scripts/toolchain/recipe_digest.py:
# only the portion of the shared per-unit build script that is effective for the
# current platform is hashed, so a change to another platform's branch (e.g. a
# Windows-only tweak) does not invalidate this platform's cache, while a change
# to this platform's own recipe still does.
cache_key() {
  local name="$1"
  case "$name" in
    ffmpeg)
      py - "$platform" <<'PY'
import hashlib, json, sys
from pathlib import Path
d = json.load(open("toolchain/toolchain.lock.json"))
p = d["platforms"][sys.argv[1]]
ff = dict(d["ffmpeg"])
ff.update(p.get("ffmpeg_override", {}))
deps = p.get("ffmpeg_dependencies", d["ffmpeg_dependencies"])
sub = {"ffmpeg": ff, "ffmpeg_dependencies": deps, "platform": p, "audio_profile": d["audio_profile"]}
if sys.argv[1] == "windows-x86_64":
    sub["patches_sha256"] = {
        patch: hashlib.sha256(Path(patch).read_bytes()).hexdigest()
        for patch in p["patches"]
    }
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      find patches -name 'ffmpeg*.patch' -type f -print0 | sort -z | hashfiles
      py scripts/toolchain/recipe_digest.py ffmpeg "$platform" scripts/toolchain/build_ffmpeg.sh
      hashfile toolchain/audio-profile.json
      hashfile scripts/toolchain/audio_configure.py
      hashfile patches/deckard-disable-protected-oma.patch
      if [[ "$host_os" == "macos" ]]; then
        hashfile patches/deckard-macos-use-bbt-audio-profile.patch
      fi
      if [[ "$host_os" == "windows" ]]; then
        local deckard
        deckard="$(deckard_ffmpeg_out)"
        if [[ -n "$deckard" && -f "$deckard/BUILD_INFO.txt" ]]; then
          find "$deckard/bin" -maxdepth 1 -type f \( -name '*.exe' -o -name '*.dll' \) -print0 | sort -z | hashfiles
          hashfile "$deckard/BUILD_INFO.txt"
        fi
      fi
      ;;
    atracdenc)
      py <<'PY'
import hashlib, json
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"atracdenc": d["tools"]["atracdenc"], "libsndfile": d["tools"]["libsndfile"]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      py scripts/toolchain/recipe_digest.py atracdenc "$platform" scripts/toolchain/build_atracdenc.sh
      ;;
    aal)
      py <<'PY'
import hashlib, json
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"atracdenc-aal": d["tools"]["atracdenc-aal"]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      py scripts/toolchain/recipe_digest.py aal "$platform" scripts/toolchain/build_aal.py
      ;;
    lossprint)
      py - "$platform" <<'PY_LOCK'
import hashlib, json, sys
manifest = json.load(open("toolchain/toolchain.lock.json"))
entry = manifest["audio_authenticity"]["lossprint"]["platforms"][sys.argv[1]]
print(hashlib.sha256(json.dumps(entry, sort_keys=True).encode()).hexdigest())
PY_LOCK
      hashfile scripts/toolchain/stage_lossprint.py
      ;;
    bbt)
      hashfile Cargo.lock
      hashfile Cargo.toml
      hashfile toolchain/audio-profile.json
      py -c 'import hashlib, json; d = json.load(open("toolchain/toolchain.lock.json")); print(hashlib.sha256(json.dumps(d["audio_authenticity"], sort_keys=True).encode()).hexdigest())'
      find src -type f -print0 | sort -z | hashfiles
      py scripts/toolchain/recipe_digest.py bbt "$platform" scripts/toolchain/build_bbt.sh
      ;;
    netmd)
      py <<'PY'
import hashlib, json
d = json.load(open("toolchain/toolchain.lock.json"))
sub = {"libwdi": d["tools"]["libwdi"]}
print(hashlib.sha256(json.dumps(sub, sort_keys=True).encode()).hexdigest())
PY
      hashfile scripts/toolchain/build-netmd-driver.ps1
      hashfile tools/netmd-driver-installer/bakbeat-netmd-driver.c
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
    ffmpeg)
      [[ -x "ffmpeg-dist/ffmpeg$exe" && -x "ffmpeg-dist/ffprobe$exe" ]] || return 1
      if [[ "$host_os" == "windows" ]]; then
        local dll
        while IFS= read -r dll; do
          [[ -z "$dll" ]] && continue
          [[ -f "ffmpeg-dist/$dll" ]] || return 1
        done < <(ffmpeg_shared_libs | tr -d '\r')
      fi
      return 0
      ;;
    atracdenc) [[ -x "atracdenc-dist/atracdenc$exe" && -d "atracdenc-dist/relink" ]] ;;
    aal)       [[ -x "aal-dist/atracdenc-aal$exe" ]] ;;
    bbt)       [[ -x "bbt-dist/bbt$exe" ]] ;;
    lossprint) [[ -x "lossprint-dist/lossprint$exe" && -f "lossprint-dist/notices/lossprint/LICENSE" ]] ;;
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
        mkdir "$tmp/unpacked"
        tar -xzf "$tmp/ffmpeg.tar.gz" -C "$tmp/unpacked"
        if [[ "$host_os" != "macos" ]] || py scripts/toolchain/audio_configure.py --check \
            "$tmp/unpacked/ffmpeg" "$tmp/unpacked/ffprobe"; then
          rm -rf ffmpeg-dist
          mv "$tmp/unpacked" ffmpeg-dist
          echo "downloaded published FFmpeg binaries for $ref"
          rc=0
        fi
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

reuse_local_deckard_ffmpeg() {
  local src
  src="$(deckard_ffmpeg_out)"
  if [[ -z "$src" || ! -f "$src/bin/ffmpeg.exe" || ! -f "$src/bin/ffprobe.exe" ]]; then
    return 1
  fi
  if [[ ! -f "$src/BUILD_INFO.txt" || ! -f "$src/THIRD-PARTY-LICENSES" || ! -d "$src/licenses" ]]; then
    echo "error: Deckard FFmpeg output is incomplete: $src" >&2
    return 1
  fi
  local version revision
  version="$(lock ffmpeg.version)"
  revision="$(lock ffmpeg.revision)"
  if ! grep -Fqx "version=$version" "$src/BUILD_INFO.txt" \
     || ! grep -Fqx "license=GPL-3.0-or-later" "$src/BUILD_INFO.txt" \
     || ! grep -Fqx "profile=BakBeat" "$src/BUILD_INFO.txt" \
     || ! grep -Fqx "deckard-ffmpeg=${revision:0:10}" "$src/BUILD_INFO.txt"; then
    echo "error: Deckard FFmpeg BUILD_INFO.txt does not match the locked Windows build: $src" >&2
    return 1
  fi
  local first_line
  first_line="$("$src/bin/ffmpeg.exe" -hide_banner -version 2>/dev/null | head -1 || true)"
  if [[ "$first_line" != "ffmpeg version $version "* ]]; then
    echo "error: Deckard ffmpeg.exe does not report the locked version $version: $first_line" >&2
    return 1
  fi
  if ! py scripts/toolchain/audio_configure.py --check \
      "$(native_path "$src/bin/ffmpeg.exe")" "$(native_path "$src/bin/ffprobe.exe")"; then
    return 1
  fi
  rm -rf ffmpeg-dist && mkdir -p ffmpeg-dist
  cp "$src/bin/ffmpeg.exe" "$src/bin/ffprobe.exe" ffmpeg-dist/
  cp "$src"/bin/*.dll ffmpeg-dist/
  cp -R "$src/licenses" ffmpeg-dist/licenses
  cp "$src/THIRD-PARTY-LICENSES" "$src/BUILD_INFO.txt" ffmpeg-dist/
  local f
  for f in "$src"/COPYING.* "$src"/LICENSE.txt; do
    [[ -f "$f" ]] && cp "$f" ffmpeg-dist/
  done
  echo "reused Deckard FFmpeg distribution from $src"
  return 0
}

reuse_netmd_driver() {
  local reuse
  reuse="$(to_posix_path "${BBT_NETMD_REUSE_DIR:-}")"
  if [[ -z "$reuse" ]]; then
    return 1
  fi
  if [[ ! -f "$reuse/bakbeat-netmd-driver.exe" \
     || ! -f "$reuse/bakbeat-netmd-driver-corresponding-source.zip" \
     || ! -f "$reuse/LICENSE-bakbeat-netmd-driver-LGPL-3.0.txt" ]]; then
    echo "error: BBT_NETMD_REUSE_DIR does not contain the NetMD driver helper files: $reuse" >&2
    exit 1
  fi
  py - "$reuse/bakbeat-netmd-driver-corresponding-source.zip" <<'PY'
import json, sys, zipfile
from pathlib import Path

zpath = Path(sys.argv[1])
lock = json.loads(Path("toolchain/toolchain.lock.json").read_text())
expected_rev = lock["tools"]["libwdi"]["revision"].strip()
current_helper = Path("tools/netmd-driver-installer/bakbeat-netmd-driver.c").read_bytes().replace(b"\r\n", b"\n")
current_script = Path("scripts/toolchain/build-netmd-driver.ps1").read_bytes().replace(b"\r\n", b"\n")
with zipfile.ZipFile(zpath) as z:
    names = set(z.namelist())
    for required in ("PINNED-LIBWDI-REVISION.txt", "bakbeat-netmd-driver.c", "build-netmd-driver.ps1"):
        if required not in names:
            raise SystemExit(f"reused NetMD source zip is missing {required}")
    rev = z.read("PINNED-LIBWDI-REVISION.txt").decode().strip()
    if rev != expected_rev:
        raise SystemExit(f"reused NetMD source zip pins libwdi {rev}, expected {expected_rev}")
    if z.read("bakbeat-netmd-driver.c").replace(b"\r\n", b"\n") != current_helper:
        raise SystemExit("reused NetMD source zip helper differs from the repository helper")
    if z.read("build-netmd-driver.ps1").replace(b"\r\n", b"\n") != current_script:
        raise SystemExit("reused NetMD source zip build script differs from the repository script")
PY
  rm -rf netmd-dist && mkdir -p netmd-dist
  cp "$reuse/bakbeat-netmd-driver.exe" \
     "$reuse/bakbeat-netmd-driver-corresponding-source.zip" \
     "$reuse/LICENSE-bakbeat-netmd-driver-LGPL-3.0.txt" netmd-dist/
  echo "reused NetMD driver helper from $reuse"
  return 0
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
      if [[ "$host_os" == "windows" ]]; then
        if reuse_local_deckard_ffmpeg; then
          mark_built ffmpeg
          return 0
        fi
        echo "error: Windows FFmpeg must be reused from the Deckard MSVC build output." >&2
        echo "       Set BBT_DECKARD_FFMPEG_OUT or place it at ../deckard-ffmpeg/build-win64/out." >&2
        exit 1
      fi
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
    lossprint)
      py scripts/toolchain/stage_lossprint.py --platform "$platform" --output lossprint-dist
      ;;
    bbt)
      bash scripts/toolchain/build_bbt.sh "$platform" bbt-dist
      ;;
    netmd)
      if [[ "$host_os" != "windows" ]]; then
        echo "netmd is a Windows-only unit" >&2
        exit 2
      fi
      if [[ -n "${BBT_NETMD_REUSE_DIR:-}" ]]; then
        reuse_netmd_driver
        mark_built netmd
        return 0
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
configure_msvc_linker
if [[ -n "$unit" ]]; then
  case "$unit" in
    ffmpeg|atracdenc|aal|bbt|lossprint|netmd) ;;
    *) echo "unknown unit: $unit (expected ffmpeg, atracdenc, aal, bbt, lossprint, netmd)" >&2; exit 2 ;;
  esac
  build_unit "$unit"
  echo ""
  echo "=== $unit ready: ${unit}-dist/ ==="
  exit 0
fi

echo "host: $host_os-$host_arch  platform: $platform  archive: $archive"
echo "repo: $repo_owner_repo"

if [[ "$validate" -eq 1 ]]; then
  if ! git diff --quiet HEAD --; then
    echo "error: commit tracked source changes before the validated build so the source archive and binaries agree" >&2
    exit 1
  fi
  bbt_version="$(cargo metadata --locked --no-deps --format-version 1 | py -c '
import json, sys
print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "bakbeat-transcoder"))
')"
fi

build_unit ffmpeg
build_unit atracdenc
build_unit aal
build_unit bbt
build_unit lossprint
if [[ "$host_os" == "windows" ]]; then
  build_unit netmd
fi

# ── Assemble dist/ ────────────────────────────────────────────────────────────
echo ""
echo "=== assembling dist/ ==="
rm -rf dist && mkdir -p dist
cp "ffmpeg-dist/ffmpeg$exe" "ffmpeg-dist/ffprobe$exe" dist/
if [[ "$host_os" == "windows" ]]; then
  cp ffmpeg-dist/*.dll dist/
  stage_msvc_runtime
  stage_msvc_license
fi
stage_ffmpeg_licenses
cp atracdenc-dist/atracdenc* dist/
cp -R atracdenc-dist/relink dist/relink
cp aal-dist/atracdenc-aal* dist/
cp -R aal-dist/notices dist/notices
cp bbt-dist/bbt* dist/
cp "lossprint-dist/lossprint$exe" dist/
cp -R lossprint-dist/notices/lossprint dist/notices/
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
    --dist-dir dist \
    --ffmpeg "dist/ffmpeg$exe" \
    --ffprobe "dist/ffprobe$exe" \
    --atracdenc "dist/atracdenc$exe" \
    --atracdenc-aal "dist/atracdenc-aal$exe" \
    --bbt "dist/bbt$exe" \
    --bbt-version "$bbt_version" \
    --json-out dist/toolchain-verification.json

  echo ""
  echo "=== strict distribution validation ==="
  export BBT_DISTRIBUTION_VALIDATION=1
  export BBT_FFMPEG_PATH="$(native_path "$PWD/dist/ffmpeg$exe")"
  export BBT_FFPROBE_PATH="$(native_path "$PWD/dist/ffprobe$exe")"
  export BBT_ATRACDENC_PATH="$(native_path "$PWD/dist/atracdenc$exe")"
  export BBT_ATRACDENC_AAL_PATH="$(native_path "$PWD/dist/atracdenc-aal$exe")"
  export PATH="$PWD/dist:$PATH"
  configure_msvc_linker
  cargo test --locked -- --nocapture

  echo ""
  echo "=== generating corresponding source ==="
  fetch_args=(--manifest toolchain/toolchain.lock.json --platform "$platform" --output source-dist)
  if [[ -d dist/licenses ]]; then
    fetch_args+=(--extra-license-dir dist/licenses)
  fi
  if [[ -d ffmpeg-dist && ( -d ffmpeg-dist/licenses || -f ffmpeg-dist/THIRD-PARTY-LICENSES ) ]]; then
    fetch_args+=(--ffmpeg-dist ffmpeg-dist)
  fi
  py scripts/toolchain/fetch_sources.py "${fetch_args[@]}"
  if [[ "$host_os" == "windows" ]]; then
    mkdir -p dist/SOURCE
    cp "source-dist/bbt-toolchain-$(lock profile)-$platform-SOURCE.tar.gz" dist/SOURCE/
  fi

  echo ""
  echo "=== generating compliance materials ==="
  compliance_args=(
    --manifest toolchain/toolchain.lock.json
    --platform "$platform"
    --output dist
    --bin-dir dist
  )
  if [[ -d ffmpeg-dist ]]; then
    compliance_args+=(--ffmpeg-dist ffmpeg-dist)
  fi
  py scripts/toolchain/generate_compliance.py "${compliance_args[@]}"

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
