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
cargo test --locked -- --nocapture
```

Strict mode requirements:

- All three overrides must be set explicitly.
- Each path must be a valid executable.
- Missing or invalid required tools fail validation immediately.
- No override falls back to `PATH`.
- Media tests do not silently skip.
- Fixture generation and BBT execution use the same selected binaries.

`--nocapture` is required to see the evidence report. The report is also
available on test failure without it.

### Current macOS EmbeddedTools invocation

Verified against the EmbeddedTools bundle used by the macOS application build:

```bash
EMBEDDED_TOOLS="/Users/mbecker/Builder/Boulders/BakBeatMac/BakBeat/Boulders/EmbeddedTools"
PATH="$EMBEDDED_TOOLS:$PATH" \
BBT_FFMPEG_PATH="$EMBEDDED_TOOLS/ffmpeg" \
BBT_FFPROBE_PATH="$EMBEDDED_TOOLS/ffprobe" \
BBT_ATRACDENC_PATH="$EMBEDDED_TOOLS/atracdenc" \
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
- selected FFmpeg, ffprobe, and atracdenc paths and SHA-256 values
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

## CI

CI integration is intentionally deferred. Until the distribution-validation
workflow binds these environment variables and runs `cargo test`, a green build
workflow is not evidence that the distributed media toolchain passed the test
suite.
