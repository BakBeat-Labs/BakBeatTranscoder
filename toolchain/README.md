# BakBeat centralized toolchain

`toolchain.lock.json` is the authoritative source of truth for every external
tool and source input in the BakBeat ecosystem.

Rules:

- Every git input is pinned to a 40-character commit SHA.
- Every archive input is pinned to a SHA-256 checksum.
- Mutable refs such as `latest`, `main`, `master`, `stable`, and `trunk` are not
  accepted without an immutable revision/checksum.
- Every platform names an explicit full/GPL profile and required encoders.
- FFmpeg must be built with the recorded configure line and without
  `--enable-nonfree`.
- The binary must report the expected license, architecture, encoders, and
  decoders before distribution validation runs.

Commands:

```bash
python3 scripts/toolchain/verify_toolchain.py --manifest toolchain/toolchain.lock.json --manifest-only
python3 scripts/toolchain/verify_toolchain.py --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 --ffmpeg dist/ffmpeg --ffprobe dist/ffprobe --atracdenc dist/atracdenc \
  --atracdenc-aal dist/atracdenc-aal
python3 scripts/toolchain/generate_compliance.py --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 --output dist --bin-dir dist
python3 scripts/toolchain/fetch_sources.py --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 --output dist-source
```

Per-unit build scripts (each reads its pins from `toolchain/toolchain.lock.json`):

```bash
bash scripts/toolchain/build_ffmpeg.sh linux64|win64|macos-arm64 <output-dir>   # deckard FFmpeg + ffprobe
bash scripts/toolchain/build_atracdenc.sh <work-dir> <output-dir>              # atracdenc + libsndfile + relink kit
python3 scripts/toolchain/build_aal.py --output dist  # add --osx-arch arm64 on macOS (atracdenc-aal)
bash scripts/toolchain/build_bbt.sh macos-arm64|linux-x86_64|windows-x86_64 <output-dir>
```

Each embedded tool is built, cached, and versioned independently by its own
workflow so a single tool can be updated without rebuilding the others. The
per-unit workflows are triggered manually (`workflow_dispatch`) — pushing to
`main` does not build anything:

- `.github/workflows/ffmpeg.yml` — deckard FFmpeg (GPL-3.0-or-later, a fork of
  FFmpeg 9.1 whose own modifications are LGPL-2.1-or-later, combined under GPL)
- `.github/workflows/atracdenc.yml` — atracdenc (LGPL-2.1) + libsndfile
- `.github/workflows/atracdenc-aal.yml` — atracdenc-aal (LGPL-2.1-or-later)
- `.github/workflows/bbt.yml` — the Rust binary (MPL-2.0)
- `.github/workflows/netmd.yml` — Windows NetMD driver helper (LGPL-3.0-or-later)

To test or rebuild one tool, run its workflow manually (e.g. `bbt.yml`); it
rebuilds only that unit, verifies it, and updates that unit's cache. Test each
tool on its own before assembling. `assemble.yml` (unsigned) and `release.yml`
(signed) then assemble the per-unit caches into a full release candidate,
rebuilding only the units whose inputs changed (or that were never built).
`release.yml` is the only workflow that runs on push, and only for `v*.*.*`
release tags.

`.github/workflows/publish-ffmpeg.yml` builds the pinned deckard FFmpeg once per
pin and publishes `ffmpeg`/`ffprobe` as release assets in this repository; the
FFmpeg unit then downloads those instead of compiling from source (a source
build is only the fallback for a pin that has not been published yet). Run
`publish-ffmpeg.yml` only when you bump the FFmpeg pin.

Reusable build logic lives in the top-level `.github/workflows/build-*.yml`
workflows (GitHub requires reusable workflows directly under `.github/workflows/`,
not in a subdirectory); `assemble.yml`
(unsigned) and `release.yml` (signed) assemble the per-unit artifacts and
run strict distribution validation, compliance generation, and packaging.
`windows-build.yml` assembles an unsigned Windows archive on demand.

The Windows, macOS, Linux, and downstream packaging jobs must fail closed on any
manifest or binary mismatch. A successful compilation alone is not a passing
toolchain validation.
