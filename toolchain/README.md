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

## Building locally (no GitHub Actions)

Everything builds natively on the host you run it on. Per-unit build scripts
(each reads its pins from `toolchain/toolchain.lock.json`):

```bash
bash scripts/toolchain/build_ffmpeg.sh linux64|macos-arm64 <output-dir>       # deckard FFmpeg + ffprobe (Windows reuses Deckard MSVC output)
bash scripts/toolchain/build_atracdenc.sh <work-dir> <output-dir>              # atracdenc + libsndfile + relink kit
python3 scripts/toolchain/build_aal.py --output dist  # add --osx-arch arm64 on macOS (atracdenc-aal)
bash scripts/toolchain/build_bbt.sh macos-arm64|linux-x86_64|windows-x86_64 <output-dir>
```

The orchestration is a single script, `scripts/build.sh`:

```bash
scripts/build.sh                      # build all units for the host, assemble
                                      # dist/, validate, package the archive
scripts/build.sh --unit bbt           # build/refresh one unit only
scripts/build.sh --force              # ignore the caches and rebuild
scripts/build.sh --no-validate        # dev only: skip strict validation
```

- Units are `ffmpeg` (deckard FFmpeg, GPL-3.0-or-later, a fork of FFmpeg 9.1
  whose own modifications are LGPL-2.1-or-later, combined under GPL),
  `atracdenc` (LGPL-2.1) + libsndfile, `aal` (atracdenc-aal, LGPL-2.1-or-later),
  `bbt` (the Rust binary, MPL-2.0), `lossprint` (MIT executable and embedded
  MIT model), and `netmd` (Windows NetMD driver helper,
  LGPL-3.0-or-later).
- Each unit builds into its own cache directory (`ffmpeg-dist/`,
  `atracdenc-dist/`, `aal-dist/`, `bbt-dist/`, `lossprint-dist/`, `netmd-dist/`) and is reused when
  the locked inputs are unchanged, so a single tool can be updated without
  rebuilding the others. Cache keys are platform-scoped: build-recipe hashing
  covers only the branches of each shared build script that execute on the
  host platform (see `docs/testing/toolchain.md`), so Windows-only recipe
  changes do not invalidate macOS caches and vice versa.
- FFmpeg first downloads the pinned binaries published on the toolchain release
  (tagged by the FFmpeg ref, e.g. `deckard-9.1-p9.2`); a source build is only
  the fallback when the current build has not been published. macOS checks the
  shared audio profile before accepting a published binary. Publish them once per
  pin with `scripts/publish-toolchain.sh` so later builds are seconds, not
  hours. The toolchain release carries the binary archive, `SHA256SUMS`, the
  licensing materials (`GPL-3.0.txt`, `THIRD-PARTY-LICENSES`,
  `SOURCE-OFFER.md`), and the corresponding-source archive from `source-dist/`.
  `scripts/publish-toolchain.sh --use-pkg` republishes an already-verified
  `pkg/ffmpeg-<platform>.tar.gz` without rebuilding FFmpeg.
- On Windows, FFmpeg is reused from the completed Deckard MSVC build output
  (default sibling `../deckard-ffmpeg/build-win64/out`; override with
  `BBT_DECKARD_FFMPEG_OUT`). The Windows build uses the Deckard shared-library
  layout and bundles the FFmpeg DLLs plus the required MSVC runtime DLLs
  (`vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll`). The Windows
  platform override describes the build profile, compiler, and DLL layout.
  Windows uses the same Deckard source revision as macOS and Linux. Apply the
  patches in `platforms.windows-x86_64.patches` from the toolchain lock, in order,
  to that revision. From the BBT root in PowerShell, set
  `$env:BBT_FFMPEG_AUDIO_CONFIGURE = python scripts/toolchain/audio_configure.py`.
  Run the patched Deckard `scripts/build_win64_msvc.ps1 -CodecProfile BakBeat`
  on the Windows build host. The BBT patch enables `astats` and the
  `pcm_f64le` encoder for standalone PCM analysis. Rebuild the Windows
  FFmpeg distribution when adopting the updated patch. Then run BBT's `scripts/build.sh` in Git Bash
  with `BBT_DECKARD_FFMPEG_OUT` set to that build's output directory if needed.
- The macOS recipe injects the same [audio profile](audio-profile.json) into
  the pinned static suite and enables its existing libvorbis dependency.
  Both OMA demuxers reject protected input. The release gate validates
  encoders, decoders, demuxers and muxers in the assembled binaries. See the
  [audio processing contract](../docs/contracts/BBT-Audio-Processing.md).
- The Windows NetMD helper can be reused from a previously built distribution
  with `BBT_NETMD_REUSE_DIR` when the WDK 8.0 redistributable components needed
  by libwdi are unavailable locally.
- The full run assembles `dist/`, runs strict distribution validation, generates
  the corresponding-source archive, generates compliance materials, runs the
  packaged smoke test, and packages `bbt-<platform>.tar.gz` (or `.zip` on
  Windows).

Standalone audio authenticity uses the staged FFmpeg and the PCM-only
FlacCompagnon source included in BBT. The release gate checks FFmpeg's
`astats` filter and native-precision WAV encoders. The compliance generator
adds FlacCompagnon, FFT, lossprint, and model/dependency notices and SBOM
entries. The release gate checks the separately bundled lossprint executable
against its version and image digest before platform signing. The ONNX
model is embedded in that executable. See the
[lossprint licensing record](../docs/legal/lossprint-distribution.md).

Signing and publishing are separate, local, and only when you choose:

```bash
scripts/sign.sh bbt-macos-arm64.tar.gz     # macOS: Developer ID codesign of every
                                           # binary + notarization via the
                                           # `bakbeat-notary` keychain profile
                                           # + stapling, reusing BakBeatMac's
                                           # release workflow; Linux GPG,
                                           # Windows signtool
scripts/publish.sh 1.2.3                   # create tag + GitHub Release
```

The macOS signing flow mirrors the BakBeat local release contract
(`BakBeatMac/Scripts/release`): the same single Developer ID Application
identity selection, hardened-runtime codesign of every bundled executable, a
notarytool submission through the shared `bakbeat-notary` keychain profile, and
ticket stapling where the artifact type supports it (a bare `.tar.gz` is
notarized but cannot hold a staple; BakBeat's DMG packaging staples in the
downstream app). In-archive `checksums.sha256` are regenerated after signing so
the shipped archive stays internally consistent.

The Windows, macOS, Linux, and downstream packaging steps fail closed on any
manifest or binary mismatch. A successful compilation alone is not a passing
toolchain validation.
