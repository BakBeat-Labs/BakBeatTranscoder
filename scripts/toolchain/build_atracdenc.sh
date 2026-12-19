#!/usr/bin/env bash
# Build the pinned atracdenc (and its statically-linked libsndfile) for the
# host platform, producing the atracdenc executable and an LGPL relink kit.
#
#   build_atracdenc.sh <work-dir> <output-dir>
#
# Runs on macOS (arm64), Linux, or Windows (git-bash). The binary is staged as
# <output>/atracdenc (or atracdenc.exe) and the relink kit as
# <output>/relink/atracdenc-relink-kit.tar.gz (or .zip).
set -euo pipefail

work="${1:?usage: build_atracdenc.sh <work-dir> <output-dir>}"
# Absolute output path: the build runs `cd "$work"`, so a relative output
# directory would resolve inside the work dir and the staged binary, relink kit,
# and everything written to $out later would land (or fail) in the wrong place.
out="$(cd "${2:?usage: build_atracdenc.sh <work-dir> <output-dir>}" && pwd)"
mkdir -p "$out/relink"
root="$(cd "$(dirname "$0")/../.." && pwd)"

os="$(uname -s)"
case "$os" in
  Darwin) is_mac=1 ;;
  MINGW*|MSYS*|CYGWIN*) is_win=1 ;;
  *) is_linux=1 ;;
esac

LOCK="$root/toolchain/toolchain.lock.json"
_py() { command -v python3 >/dev/null 2>&1 && echo python3 || echo python; }
lock() {
  "$(_py)" -c 'import functools,json,sys; print(functools.reduce(lambda d,k: d[k], sys.argv[2].split("."), json.load(open(sys.argv[1]))))' "$LOCK" "$1"
}

libsndfile_repo="$(lock 'tools.libsndfile.source')"
libsndfile_rev="$(lock 'tools.libsndfile.revision')"
atracdenc_repo="$(lock 'tools.atracdenc.source')"
atracdenc_rev="$(lock 'tools.atracdenc.revision')"

exe=""; [ "${is_win:-}" ] && exe=".exe"

rm -rf "$work"; mkdir -p "$work"
cd "$work"
# Absolute prefix: CMAKE_PREFIX_PATH entries that are relative are not resolved
# against the build script's cwd, so a relative prefix silently fell back to a
# host-installed libsndfile (e.g. Homebrew). An absolute path keeps find_package
# pinned to the locked static build on every host.
sndfile_prefix="$(pwd)/libsndfile-install"

# ── libsndfile (static) ──────────────────────────────────────────────────────
git clone --quiet --depth 1 --branch 1.2.2 "$libsndfile_repo" libsndfile-src
test "$(git -C libsndfile-src rev-parse HEAD)" = "$libsndfile_rev"

# atracdenc only needs libsndfile's PCM/WAV I/O. Disable the MPEG codec (which
# pulls in mpg123 when it happens to be installed on the runner) and the helper
# programs so the build is deterministic and independent of the host packages.
cmake_args=(
  -S libsndfile-src -B libsndfile-build
  -DCMAKE_BUILD_TYPE=Release
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5
  -DBUILD_SHARED_LIBS=OFF
  -DENABLE_EXTERNAL_LIBS=OFF
  -DENABLE_MPEG=OFF
  -DBUILD_PROGRAMS=OFF
  -DCMAKE_INSTALL_PREFIX="$sndfile_prefix"
)
if [ "${is_mac:-}" ]; then
  # atracdenc still emits a Universal binary internally, so libsndfile must
  # provide both slices. The packaged atracdenc is thinned to arm64 below.
  cmake_args+=(-DCMAKE_OSX_ARCHITECTURES="arm64;x86_64" -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0)
fi
cmake "${cmake_args[@]}"
cmake --build libsndfile-build
cmake --install libsndfile-build

# ── atracdenc ────────────────────────────────────────────────────────────────
git clone --quiet --filter=blob:none --no-checkout "$atracdenc_repo" atracdenc-src
git -C atracdenc-src fetch --quiet --depth 1 origin "$atracdenc_rev"
git -C atracdenc-src checkout --quiet --detach FETCH_HEAD
git -C atracdenc-src submodule update --init --recursive --depth 1
test "$(git -C atracdenc-src rev-parse HEAD)" = "$atracdenc_rev"

cmake_args=(
  -S atracdenc-src -B atracdenc-build
  -DCMAKE_BUILD_TYPE=Release
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5
  -DCMAKE_PREFIX_PATH="$sndfile_prefix"
)
if [ "${is_mac:-}" ]; then
  cmake_args+=(-DCMAKE_OSX_ARCHITECTURES="arm64")
fi
cmake "${cmake_args[@]}"
cmake --build atracdenc-build --config Release

BIN=$(find atracdenc-build -name "atracdenc$exe" -not -name "*.cmake" -type f | head -1)
test -n "$BIN"
if [ "${is_mac:-}" ] && [ "$(lipo -archs "$BIN")" != "arm64" ]; then
  lipo "$BIN" -thin arm64 -output "$out/atracdenc"
else
  cp "$BIN" "$out/atracdenc$exe"
fi
chmod +x "$out/atracdenc$exe"
if [ "${is_mac:-}" ]; then
  test "$(lipo -archs "$out/atracdenc")" = "arm64"
fi

# ── LGPL relink kit ──────────────────────────────────────────────────────────
# Keep only the recorded production link inputs; drop compiler probes, test
# executables, libsndfile utilities, CMake scratch/log files, and the redundant
# re-linked binary copy.
KIT="$work/kit"
rm -rf "$KIT"; mkdir -p "$KIT"
cp -R atracdenc-build libsndfile-install "$KIT"/
find "$KIT" -type d -name 'CompilerId*' -prune -exec rm -rf {} +
rm -f "$KIT"/atracdenc-build/CMakeFiles/*/CMakeDetermineCompiler*.bin
rm -rf "$KIT"/atracdenc-build/CMakeFiles/CMakeTmp* "$KIT"/atracdenc-build/CMakeFiles/CMakeScratch*
rm -f "$KIT"/atracdenc-build/CMakeFiles/CMakeOutput.log \
      "$KIT"/atracdenc-build/CMakeFiles/CMakeError.log \
      "$KIT"/atracdenc-build/CMakeFiles/CMakeConfigureLog.yaml*
rm -f "$KIT"/atracdenc-build/src/atracdenc"$exe"
rm -f "$KIT"/atracdenc-build/src/lib/libgha/dtmf"$exe" \
      "$KIT"/atracdenc-build/src/lib/libgha/main"$exe" \
      "$KIT"/atracdenc-build/src/lib/libgha/ut"$exe"
rm -rf "$KIT"/atracdenc-build/src/lib/libgha/CMakeFiles/dtmf.dir \
       "$KIT"/atracdenc-build/src/lib/libgha/CMakeFiles/main.dir \
       "$KIT"/atracdenc-build/src/lib/libgha/CMakeFiles/ut.dir
rm -rf "$KIT"/libsndfile-install/bin "$KIT"/libsndfile-install/share

# Every recorded production link input must be present.
for asset in \
  atracdenc-build/src/CMakeFiles/atracdenc.dir/link.txt \
  atracdenc-build/src/CMakeFiles/atracdenc.dir/main.cpp.o \
  atracdenc-build/src/CMakeFiles/atracdenc.dir/help.cpp.o \
  atracdenc-build/src/libatracdenc_impl.a \
  atracdenc-build/src/libpcm_io.a \
  atracdenc-build/src/liboma.a \
  atracdenc-build/src/libbitstream.a \
  atracdenc-build/src/libfft_impl.a \
  atracdenc-build/src/lib/libgha/libgha.a \
  libsndfile-install/lib/libsndfile.a; do
  test -f "$KIT/$asset" || { echo "missing relink asset: $asset" >&2; exit 1; }
done

printf 'atracdenc LGPL-2.1 relink kit\n\nObject files, static libsndfile, CMake link metadata, and build configuration are included.\nRe-run the recorded CMake target after replacing libsndfile to relink atracdenc.\n' \
  > "$KIT/RELINK.md"
cp "$KIT/RELINK.md" "$out/relink/RELINK.md"

if [ "${is_win:-}" ]; then
  (cd "$KIT" && "$(_py)" -c 'import shutil; shutil.make_archive(r"'"$out"'/relink/atracdenc-relink-kit", "zip", ".")')
else
  tar -czf "$out/relink/atracdenc-relink-kit.tar.gz" -C "$KIT" atracdenc-build libsndfile-install RELINK.md
fi

echo "built atracdenc -> $out/atracdenc$exe (relink kit: $out/relink/atracdenc-relink-kit.*)"