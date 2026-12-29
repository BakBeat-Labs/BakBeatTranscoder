# Development and distribution test toolchains

BBT integration tests can run against any FFmpeg installation, but evidence used
to validate a release must come from the same media toolchain that ships with
BBT. These are separate modes.

## Shared test helper

`tests/common/mod.rs` is the only integration-test toolchain resolver. It
reuses the production environment contract instead of introducing another
production resolver:

| Tool | Override |
| --- | --- |
| FFmpeg | `BBT_FFMPEG_PATH` |
| ffprobe | `BBT_FFPROBE_PATH` |
| atracdenc | `BBT_ATRACDENC_PATH` |
| atracdenc-aal | `BBT_ATRACDENC_AAL_PATH` |

The helper uses one absolute path per tool, and every BBT child process receives
those exact paths. Fixture generation, direct ffprobe inspection, and BBT
execution therefore cannot pick different installations.

Test code must use:

- `Toolchain::media()` to opt into media tools.
- `tools.ffmpeg()`, `tools.ffprobe()`, and `tools.bbt()` to spawn tools.
- `env!("CARGO_BIN_EXE_bbt")` indirectly through `tools.bbt()`, never an
  installed application's `bbt`.

Do not hardcode host-specific BakBeat or application paths in
`tests/common/mod.rs`. The paths below are examples for documentation and
invocations only.

## Ordinary development mode

```bash
cargo test --locked
```

Resolution:

1. If an override is set, it must point to an executable. An invalid override
   is an error; it does not silently fall through to `PATH`.
2. If only one of `BBT_FFMPEG_PATH` / `BBT_FFPROBE_PATH` is set, the helper
   looks for the companion tool beside the selected binary. If it is absent,
   the helper fails rather than mixing in a tool from `PATH`.
3. Tools not explicitly overridden are resolved from `PATH`.
4. If required tools are absent, media tests skip in ordinary mode.

Ordinary results are development evidence only. They are not distribution
validation.

## Distribution validation mode

```bash
BBT_DISTRIBUTION_VALIDATION=1 \
BBT_FFMPEG_PATH=/absolute/path/ffmpeg \
BBT_FFPROBE_PATH=/absolute/path/ffprobe \
BBT_ATRACDENC_PATH=/absolute/path/atracdenc \
BBT_ATRACDENC_AAL_PATH=/absolute/path/atracdenc-aal \
cargo test --locked -- --nocapture
```

Strict mode requirements:

- All four overrides must be set explicitly.
- Each path must be a valid executable.
- Missing or invalid required tools fail validation immediately.
- No override falls back to `PATH`.
- Media tests do not silently skip.
- Fixture generation and BBT execution use the same selected binaries.

`--nocapture` is required to see the evidence report. The report is also
available on test failure without it.

### Current macOS EmbeddedTools invocation

For the EmbeddedTools bundle used by the macOS application build (it must also
contain `atracdenc-aal`, which bundles predating AAL support do not):

```bash
EMBEDDED_TOOLS="/Users/mbecker/Builder/Boulders/BakBeatMac/BakBeat/Boulders/EmbeddedTools"
PATH="$EMBEDDED_TOOLS:$PATH" \
BBT_FFMPEG_PATH="$EMBEDDED_TOOLS/ffmpeg" \
BBT_FFPROBE_PATH="$EMBEDDED_TOOLS/ffprobe" \
BBT_ATRACDENC_PATH="$EMBEDDED_TOOLS/atracdenc" \
BBT_ATRACDENC_AAL_PATH="$EMBEDDED_TOOLS/atracdenc-aal" \
BBT_DISTRIBUTION_VALIDATION=1 \
cargo test --locked -- --nocapture
```

The installed application bundle is also a valid distribution source:

```bash
DIST="/Applications/BakBeat.app/Contents/Resources"
PATH="$DIST:$PATH" \
BBT_FFMPEG_PATH="$DIST/ffmpeg" \
BBT_FFPROBE_PATH="$DIST/ffprobe" \
BBT_ATRACDENC_PATH="$DIST/atracdenc" \
BBT_ATRACDENC_AAL_PATH="$DIST/atracdenc-aal" \
BBT_DISTRIBUTION_VALIDATION=1 \
cargo test --locked -- --nocapture
```

The `PATH` prefix matters for older test bodies that invoke bare tool names.
New test code should use the shared helper's command builders.

## Evidence report

At the beginning of strict validation the helper prints:

- host platform and architecture
- BBT source revision, git describe value, and clean/dirty state
- the `CARGO_BIN_EXE_bbt` path, version, and SHA-256
- selected FFmpeg, ffprobe, atracdenc, and atracdenc-aal paths and SHA-256 values
- the atracdenc-aal version
- FFmpeg and ffprobe version and build configuration

The BBT executable under test is always the Cargo-built test executable
(`CARGO_BIN_EXE_bbt`), not an installed application binary.

## Validating rejection behavior

These invocations must fail before media tests run:

```bash
# Missing explicit atracdenc path
BBT_DISTRIBUTION_VALIDATION=1 \
BBT_FFMPEG_PATH="$EMBEDDED_TOOLS/ffmpeg" \
BBT_FFPROBE_PATH="$EMBEDDED_TOOLS/ffprobe" \
cargo test --locked --test alac_transcode -- --nocapture

# Invalid FFmpeg override; must not use Homebrew
BBT_DISTRIBUTION_VALIDATION=1 \
BBT_FFMPEG_PATH=/nonexistent/ffmpeg \
BBT_FFPROBE_PATH="$EMBEDDED_TOOLS/ffprobe" \
BBT_ATRACDENC_PATH="$EMBEDDED_TOOLS/atracdenc" \
cargo test --locked --test alac_transcode -- --nocapture
```

## Local distribution builds

There is no GitHub Actions pipeline. `scripts/build.sh` builds every unit
natively on the current host, reuses previously compiled units, stages them
into `dist/`, and runs the strict suite before packaging:

- each unit builds into its own cache directory and is reused when the locked
  inputs are unchanged;
- the strict suite uses `dist/ffmpeg`, `dist/ffprobe`, `dist/atracdenc`, and
  `dist/atracdenc-aal` through `BBT_*_PATH`;
- fixture generation and BBT subprocesses use those same staged binaries;
- `BBT_DISTRIBUTION_VALIDATION=1` makes missing tools or silent skips fatal;
- the test helper prints paths, versions, hashes, source revision, and host;
- a failing validation step aborts the build before packaging.

The source-built BBT used by Cargo tests is `CARGO_BIN_EXE_bbt`, not an
installed application binary.

### Per-unit cache keys are platform-scoped

Each unit cache key (`<unit>-dist/.bbt-build-key`) is a SHA-256 over:

- `ffmpeg`: the locked `ffmpeg` section merged with the platform
  `ffmpeg_override`, the platform `ffmpeg_dependencies`, and the platform block
  of `toolchain/toolchain.lock.json`; the contents of `patches/ffmpeg*.patch`;
  and the platform-effective portion of `scripts/toolchain/build_ffmpeg.sh`.
  On Windows the Deckard build output binaries and `BUILD_INFO.txt` are also
  hashed.
- `atracdenc`: the locked `tools.atracdenc` and `tools.libsndfile` entries, plus
  the platform-effective portion of `scripts/toolchain/build_atracdenc.sh`.
- `aal`: the locked `tools.atracdenc-aal` entry, plus the platform-effective
  portion of `scripts/toolchain/build_aal.py`.
- `bbt`: `Cargo.lock`, `Cargo.toml`, the combined contents of `src/**`, and the
  platform-effective portion of `scripts/toolchain/build_bbt.sh`.
- `lossprint`: the host platform's pinned upstream executable/archive hashes
  and `scripts/toolchain/stage_lossprint.py`. Full builds install the offline
  engine and embedded model next to BBT.
- `netmd` (Windows only): the locked `tools.libwdi` entry, the NetMD build
  script, and the driver helper source.

Build-recipe hashing is deliberately platform-scoped: `recipe_digest.py` hashes
only the branches/blocks of each shared build script that actually execute on
the requested platform (case branches and platform guards), with comments and
blank lines excluded. The outcome:

- A change confined to another platform's branch (for example a Windows-only
  tweak to `build_ffmpeg.sh`) does not invalidate the macOS cache, and vice
  versa.
- A change to the platform's own branch — or to shared code that executes on it
  (pins, patches, cmake flags, cargo recipe) — still invalidates the cache as
  before.
- Whole-script content is never dropped from the key; recipe hashing is not
  bypassed.

`scripts/build.sh --unit bbt` is the supported independent-rebuild workflow: it
rebuilds and re-stages only the `bbt` unit (its key covers only `Cargo.*`,
`src/**`, and the bbt build recipe) and leaves the compiled FFmpeg, atracdenc,
and atracdenc-aal caches untouched. A later full `scripts/build.sh` run then
assembles `dist/` from those previously compiled dependencies and runs the
strict distribution validation before packaging.

### Windows Deckard shared FFmpeg layout

On Windows, the FFmpeg unit reuses the completed Deckard MSVC build output
instead of rebuilding FFmpeg or downloading the FFmpeg-Builds archive. The
default location is the sibling checkout `../deckard-ffmpeg/build-win64/out`;
set `BBT_DECKARD_FFMPEG_OUT` to point elsewhere. The build copies `ffmpeg.exe`,
`ffprobe.exe`, the six FFmpeg DLLs (`avcodec-63.dll`, `avformat-63.dll`,
`avutil-61.dll`, `avfilter-12.dll`, `swscale-10.dll`, `swresample-7.dll`), the
Deckard license/attribution files, and the required MSVC runtime DLLs
(`vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll`) into `dist/`. The
MSVC runtime directory can be overridden with `BBT_MSVC_RUNTIME_DIR`; the
Visual Studio `Redist.txt` pointer can be overridden with
`BBT_MSVC_REDIST_TXT`.

`verify_toolchain.py` validates the Windows platform override in
`toolchain/toolchain.lock.json` (Deckard fork commit, upstream revision,
compiler, shared linkage, configure flags, encoders/decoders, and license) and
inspects every PE image in `dist/` for x64 architecture, allowed FFmpeg DLL
imports, bundled MSVC runtime DLLs, and unresolved or forbidden codec imports.

The full test suite and packaged distribution smoke test run against the
bundled Windows executables and DLLs. Tests generate PCM WAV and raw video
fixtures directly so Deckard can run them without the `lavfi` input device.

The Windows NetMD driver helper can be reused from a previously built
distribution with `BBT_NETMD_REUSE_DIR` when the WDK 8.0 redistributable
components needed by libwdi are not installed locally. The reuse path checks
the helper source, build script, and pinned libwdi revision against the
corresponding-source archive.

```bash
scripts/build.sh                        # full build + validation + package
scripts/build.sh --unit bbt             # build/refresh a single unit only
scripts/build.sh --no-validate          # dev only: skip the strict suite
```

A `--unit` build stages only that binary and no companion media tools, so it
does not run distribution-toolchain validation. A full `scripts/build.sh` run
is required when companion binaries change or when distribution-toolchain
validation is required.

## Packaged artifact smoke validation

After the strict suite, the full build runs the staged distribution
executable itself:

```bash
bash scripts/validate-distribution.sh dist
```

Windows:

```powershell
pwsh -NoProfile -File scripts/validate-distribution.ps1 -Dist dist
```

The smoke check clears BBT environment overrides and validates:

- required executables, FFmpeg DLLs, and MSVC runtime DLLs are present;
- `checksums.sha256` covers every file in the distribution and matches;
- executable-relative discovery through `bbt check`;
- runtime dependency resolution with `PATH` restricted to the distribution and
  Windows system directories;
- functional x264/x265/Xvid/AV1 encoding and ffprobe inspection;
- native audio probing;
- ASF/WMA probing;
- 24-bit to 16-bit FLAC preparation;
- ATRAC3plus encoding through `bbt` and the bundled `atracdenc` (OMA output);
- H.264/AAC MP4 video transcoding through `bbt`;
- standalone exact padding evidence and bundled lossprint inference on a 16-bit fixture stored in 24-bit FLAC;
- a bit-exact AAL encode/decode round trip;
- measured manifest properties;
- standalone artifact verification.

This is a small smoke check, not a second comprehensive test suite. It uses the
release-built staged `bbt`; Cargo integration tests use the source-built test
executable. The two are related but are not claimed to be byte-identical.

## Locked toolchain and compliance gates

`toolchain/toolchain.lock.json` is the authoritative dependency lock. It pins
every FFmpeg dependency, atracdenc, atracdenc-aal, libsndfile, and the NetMD helper to an
immutable commit or checksum-verified archive. The full distribution profile is
GPL-3.0-or-later FFmpeg with `--enable-gpl`, `--enable-version3`,
`--enable-libx264`, `--enable-libx265`, and `--enable-libxvid`, without
`--enable-nonfree`. The `windows-x86_64` platform carries an `ffmpeg_override`
and platform-specific `ffmpeg_dependencies` recording the Deckard MSVC shared
build without changing the macOS/Linux FFmpeg configuration.

`scripts/build.sh` runs these gates before the strict test suite:

```bash
python3 scripts/toolchain/verify_toolchain.py \
  --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 \
  --ffmpeg dist/ffmpeg \
  --ffprobe dist/ffprobe \
  --atracdenc dist/atracdenc \
  --atracdenc-aal dist/atracdenc-aal
```

The gate fails on mutable source pins, missing or forbidden configure flags,
wrong license output, missing encoders or decoders, forbidden dynamic Libav
linkage, and, when supplied, binary hash mismatches.

Compliance materials are generated from the same lock manifest:

```bash
python3 scripts/toolchain/generate_compliance.py \
  --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 \
  --output dist \
  --bin-dir dist
```

Corresponding source is generated from the same pins:

```bash
python3 scripts/toolchain/fetch_sources.py \
  --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 \
  --output dist-source
```

The full-platform release attaches the corresponding-source archive as a
separate asset. A successful `cargo build` or a passing test suite without these
gates is not distribution validation.
