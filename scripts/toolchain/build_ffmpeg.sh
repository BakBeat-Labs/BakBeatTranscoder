#!/usr/bin/env bash
# Build the pinned FFmpeg (deckard-ffmpeg) for a target platform.
#
#   build_ffmpeg.sh linux64|macos-arm64 <output-dir>
#
# Linux is built from source with the pinned FFmpeg-Builds scripts (Docker,
# x86_64 Linux host). macOS builds from source with the pinned
# FFmpeg-arm-silicon scripts (Apple Silicon) using the deckard source patch.
# Windows is not built here: scripts/build.sh reuses the local Deckard MSVC
# shared-library build output (see toolchain/toolchain.lock.json).
set -euo pipefail

target="${1:?usage: build_ffmpeg.sh linux64|macos-arm64 <output-dir>}"
mkdir -p "${2:?usage: build_ffmpeg.sh linux64|macos-arm64 <output-dir>}"
out="$(cd "$2" && pwd)"
root="$(cd "$(dirname "$0")/../.." && pwd)"

lock() {
  python3 -c 'import functools,json,sys; print(functools.reduce(lambda d,k: d[k], sys.argv[2].split("."), json.load(open(sys.argv[1]))))' \
    "$root/toolchain/toolchain.lock.json" "$1"
}

case "$target" in
  macos-arm64)
    # ── macOS (Apple Silicon) ────────────────────────────────────────────────
    # Reuses the existing FFmpeg-arm-silicon build scripts; the deckard patch
    # swaps the FFmpeg source it fetches. The GPX MT861B target requires
    # libxvid, so the prebuilt upstream release cannot be used.
    brew install cmake meson ninja autoconf automake libtool pkg-config

    fork_src="$(lock 'platforms.macos-arm64.fork.source')"
    fork_commit="$(lock 'platforms.macos-arm64.fork.commit')"
    fork_ref="$(lock 'platforms.macos-arm64.fork.ref')"
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT

    git clone --quiet --depth 1 --branch "$fork_ref" "$fork_src" "$work/fork"
    test "$(git -C "$work/fork" rev-parse HEAD)" = "$fork_commit"
    for patch in "$root"/patches/ffmpeg-arm-silicon-*.patch; do
      git -C "$work/fork" apply "$patch"
    done

    # The arm-silicon scripts keep the Xvid shared library in local-static and
    # verify the suite is statically linked. Delete it before static
    # verification so the check does not pass because of a stray dylib, and
    # suppress the shared-library install argument while keeping the static
    # archive.
    VERIFY_CALLS=$(grep -RIl "verify-static-suite" "$work/fork/scripts")
    test -n "$VERIFY_CALLS"
    perl -0pi -e 's@(\n[^\n]*verify-static-suite[^\n]*\n)@\nBBT_SCRIPT_DIR="\$(cd "\$(dirname "\${BASH_SOURCE[0]}")" && pwd)"\necho "[bbt] deleting Xvid shared libraries before static verification" >&2\nfind "\$BBT_SCRIPT_DIR/../local-static" -name "libxvidcore*.dylib" -print -delete\n$1@' $VERIFY_CALLS
    grep -R "deleting Xvid shared libraries" -n "$work/fork/scripts"

    mkdir -p "$work/ci-bin"
    cat > "$work/ci-bin/install" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
filtered=()
skipped_shared=false
kept_xvid_static=false
for arg in "$@"; do
  case "$arg" in
    *libxvidcore*.dylib)
      echo "[bbt] suppressing Xvid shared-library install argument: $arg" >&2
      skipped_shared=true
      ;;
    *libxvidcore*.a)
      filtered+=("$arg")
      kept_xvid_static=true
      ;;
    *) filtered+=("$arg") ;;
  esac
done
if [ "$skipped_shared" = true ] && [ "$kept_xvid_static" = false ]; then
  exit 0
fi
exec /usr/bin/install "${filtered[@]}"
EOF
    chmod +x "$work/ci-bin/install"

    export BBT_FFMPEG_AUDIO_CONFIGURE
    BBT_FFMPEG_AUDIO_CONFIGURE="$(python3 "$root/scripts/toolchain/audio_configure.py") --enable-libvorbis"
    export BBT_FFMPEG_OMA_PATCH="$root/patches/deckard-disable-protected-oma.patch"
    export BBT_FFMPEG_AUDIO_PATCH="$root/patches/deckard-macos-use-bbt-audio-profile.patch"
    (cd "$work/fork" && PATH="$work/ci-bin:$PATH" bash scripts/build-all-static.sh)

    cp "$work/fork/local-static/bin/ffmpeg" "$out/ffmpeg"
    cp "$work/fork/local-static/bin/ffprobe" "$out/ffprobe"
    chmod +x "$out/ffmpeg" "$out/ffprobe"
    lipo -archs "$out/ffmpeg" | grep -qw arm64
    lipo -archs "$out/ffprobe" | grep -qw arm64
    "$out/ffmpeg" -hide_banner -encoders | grep -qw libxvid
    "$out/ffmpeg" -hide_banner -encoders | grep -qw libx265
    ! otool -L "$out/ffmpeg" | grep -q libxvidcore
    ;;

  linux64) platform=linux-x86_64 exe="" ;;
  win64)
    echo "Windows FFmpeg is reused from the local Deckard MSVC build output." >&2
    echo "Run scripts/build.sh --unit ffmpeg (or set BBT_DECKARD_FFMPEG_OUT)." >&2
    exit 2
    ;;
  *) echo "unsupported target: $target" >&2; exit 2 ;;
esac

# ── Linux (FFmpeg-Builds, Docker) ────────────────────────────────────────────
if [[ "$target" == "linux64" ]]; then
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  git clone --quiet "$(lock "platforms.$platform.source_correspondence.build_repo")" "$work/builds"
  git -C "$work/builds" checkout --quiet --detach "$(lock "platforms.$platform.source_correspondence.build_revision")"
  git -C "$work/builds" apply "$root/patches/ffmpeg-builds-use-deckard-ffmpeg.patch"

  cd "$work/builds"
  ./makeimage.sh "$target" gpl 9.1
  FFMPEG_REPO_OVERRIDE="$(lock ffmpeg.source)" GIT_BRANCH_OVERRIDE="$(lock ffmpeg.ref)" \
    ./build.sh "$target" gpl 9.1

  mkdir "$work/unpacked"
  tar -xJf artifacts/ffmpeg-*.tar.xz -C "$work/unpacked"
  cp "$work"/unpacked/*/bin/ffmpeg"$exe" "$work"/unpacked/*/bin/ffprobe"$exe" "$out/"
fi

echo "built ffmpeg/ffprobe for $target -> $out"
