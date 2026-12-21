#!/usr/bin/env bash
# Build the pinned deckard FFmpeg for the current host and publish ffmpeg/ffprobe
# as release assets on the toolchain release (tagged by the pinned FFmpeg ref).
#
# Run this once per FFmpeg pin bump. Afterward scripts/build.sh downloads these
# assets instead of compiling FFmpeg from source (which is the hours-long path).
#
#   scripts/publish-toolchain.sh            build + publish for this host
#   scripts/publish-toolchain.sh --build-only   build without publishing
#   scripts/publish-toolchain.sh --use-pkg      publish the already-verified
#                                               pkg/ffmpeg-<platform>.tar.gz
#                                               without rebuilding anything
#
# Requires the GitHub CLI (gh) and push access. The assets are keyed by the
# pinned ref (e.g. deckard-9.1-p9.2), so an existing release is updated in place.
#
# The published release carries, in addition to the binary archive and
# SHA256SUMS, the applicable licensing materials (GPL-3.0.txt,
# THIRD-PARTY-LICENSES, SOURCE-OFFER.md) and, when present, the
# corresponding-source archive from source-dist/ so the GPL offer is complete
# at the toolchain release itself.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

py() { python3 "$@"; }
lock() {
  py -c 'import functools,json,sys; print(functools.reduce(lambda d,k: d[k], sys.argv[2].split("."), json.load(open(sys.argv[1]))))' \
    "$root/toolchain/toolchain.lock.json" "$1"
}

publish=1
use_pkg=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --build-only) publish=0 ;;
    --use-pkg) use_pkg=1 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

os="$(uname -s)"
case "$os" in
  Darwin) host_os=macos ;;
  MINGW*|MSYS*|CYGWIN*) host_os=windows ;;
  Linux) host_os=linux ;;
  *) echo "unsupported host OS: $os" >&2; exit 2 ;;
esac

case "$host_os-$(uname -m)" in
  macos-arm64)   platform=macos-arm64  target=macos-arm64 ;;
  linux-x86_64)  platform=linux-x86_64 target=linux64 ;;
  windows-x86_64) platform=windows-x86_64 target=win64 ;;
  *) echo "unsupported platform" >&2; exit 2 ;;
esac

exe=""; [ "$host_os" = "windows" ] && exe=".exe"
ref="$(lock ffmpeg.ref)"
echo "publishing pinned FFmpeg $ref for $platform"

if [[ "$use_pkg" -eq 1 ]]; then
  if [[ ! -f "pkg/ffmpeg-$platform.tar.gz" ]]; then
    echo "error: --use-pkg requires pkg/ffmpeg-$platform.tar.gz" >&2
    exit 1
  fi
  echo "reusing verified pkg/ffmpeg-$platform.tar.gz (no rebuild)"
  rm -rf ffmpeg-build && mkdir -p ffmpeg-build
  tar -xzf "pkg/ffmpeg-$platform.tar.gz" -C ffmpeg-build
elif [[ -x "ffmpeg-dist/ffmpeg$exe" && -x "ffmpeg-dist/ffprobe$exe" ]] \
   && [[ -f "ffmpeg-dist/.bbt-build-key" ]]; then
  echo "reusing ffmpeg-dist/ (cached unit build)"
  rm -rf ffmpeg-build && mkdir -p ffmpeg-build
  if [[ "$host_os" == "windows" ]]; then
    cp ffmpeg-dist/ffmpeg.exe ffmpeg-dist/ffprobe.exe ffmpeg-dist/*.dll ffmpeg-build/
    for f in licenses THIRD-PARTY-LICENSES BUILD_INFO.txt LICENSE.txt; do
      [[ -e "ffmpeg-dist/$f" ]] && cp -R "ffmpeg-dist/$f" ffmpeg-build/
    done
    for f in ffmpeg-dist/COPYING.*; do
      [[ -f "$f" ]] && cp "$f" ffmpeg-build/
    done
  else
    cp "ffmpeg-dist/ffmpeg$exe" "ffmpeg-dist/ffprobe$exe" ffmpeg-build/
  fi
else
  if [[ "$host_os" == "windows" ]]; then
    echo "error: no cached Windows FFmpeg build in ffmpeg-dist/." >&2
    echo "       Run scripts/build.sh --unit ffmpeg first (reuses the Deckard MSVC output)." >&2
    exit 1
  fi
  echo "no cached FFmpeg build; compiling from source (one-time, per pin)"
  rm -rf ffmpeg-build && mkdir -p ffmpeg-build
  bash scripts/toolchain/build_ffmpeg.sh "$target" ffmpeg-build
fi

if [[ "$host_os" != "windows" ]]; then
  ffmpeg-build/ffmpeg -version | head -1
  ffmpeg-build/ffmpeg -hide_banner -encoders | grep -qw libx264
  ffmpeg-build/ffmpeg -hide_banner -encoders | grep -qw libx265
  ffmpeg-build/ffmpeg -hide_banner -encoders | grep -qw libxvid
  ffmpeg-build/ffmpeg -hide_banner -encoders | grep -qw libaom-av1
else
  test -f ffmpeg-build/ffmpeg.exe
  test -f ffmpeg-build/ffprobe.exe
  test -f ffmpeg-build/avcodec-63.dll
  test -f ffmpeg-build/avformat-63.dll
  test -f ffmpeg-build/avutil-61.dll
  test -f ffmpeg-build/avfilter-12.dll
  test -f ffmpeg-build/swscale-10.dll
  test -f ffmpeg-build/swresample-7.dll
  test -f ffmpeg-build/THIRD-PARTY-LICENSES
  test -d ffmpeg-build/licenses
fi
if [[ "$host_os" == "macos" ]]; then
  lipo -archs ffmpeg-build/ffmpeg | grep -qw arm64
  ! otool -L ffmpeg-build/ffmpeg | grep -q libxvidcore
fi

mkdir -p pkg
if [[ "$use_pkg" -eq 0 ]]; then
  tar -czf "pkg/ffmpeg-$platform.tar.gz" -C ffmpeg-build .
fi
echo "release artifact: pkg/ffmpeg-$platform.tar.gz"

if [[ "$publish" -eq 0 ]]; then
  echo "not publishing (--build-only)"
  exit 0
fi

command -v gh >/dev/null 2>&1 || { echo "error: GitHub CLI (gh) is required" >&2; exit 1; }
repo="$(git remote get-url origin | sed -E 's#^.*github\.com[:/]##; s#\.git$##')"

cd pkg

# Stage the applicable licensing and corresponding-source materials at the
# toolchain release itself, so the GPL offer does not depend on a later BBT
# version release.
if [[ "$host_os" != "windows" ]]; then
  for src in "$root/licenses/GPL-3.0.txt" "$root/THIRD-PARTY-LICENSES" "$root/SOURCE-OFFER.md"; do
    [[ -f "$src" ]] && cp "$src" .
  done
  # Corresponding source generated from the same lock manifest.
  for src in "$root"/source-dist/*-SOURCE.tar.gz; do
    [[ -f "$src" ]] && cp "$src" .
  done
elif [[ -d ffmpeg-build/licenses ]]; then
  cp -R ffmpeg-build/licenses ./licenses
  for f in THIRD-PARTY-LICENSES LICENSE.txt; do
    [[ -f "ffmpeg-build/$f" ]] && cp "ffmpeg-build/$f" .
  done
fi

rm -f SHA256SUMS
files=()
for f in ./*; do
  [[ "$f" == "./SHA256SUMS" ]] && continue
  files+=("$f")
done
py -c '
import hashlib, os, sys
for name in sorted(sys.argv[1:]):
    print(hashlib.sha256(open(name, "rb").read()).hexdigest() + "  " + os.path.basename(name))
' "${files[@]}" > SHA256SUMS
cat SHA256SUMS

if gh release view "$ref" --repo "$repo" >/dev/null 2>&1; then
  gh release upload "$ref" ./* --repo "$repo" --clobber
else
  gh release create "$ref" ./* --repo "$repo" \
    --title "Toolchain FFmpeg $ref" \
    --notes "Prebuilt GPL deckard FFmpeg/ffprobe for BakBeat Transcoder. Consumed by scripts/build.sh instead of compiling from source. Pinned in toolchain/toolchain.lock.json. \
Licensing: GPL-3.0.txt, THIRD-PARTY-LICENSES. Corresponding source: source-dist/*-SOURCE.tar.gz attached."
fi
echo ""
echo "=== published: https://github.com/$repo/releases/tag/$ref ==="