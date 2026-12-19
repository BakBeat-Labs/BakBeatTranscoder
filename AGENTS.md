# Agent instructions for BakBeatTranscoder

## Media evidence and test toolchains

Before running media experiments or presenting media results, identify the
toolchain:

- FFmpeg and ffprobe paths
- FFmpeg and ffprobe versions
- atracdenc and atracdenc-aal paths, if used
- whether the tools are the distributed bundle or system-installed binaries

Use the shared integration-test helper in `tests/common/mod.rs`. Do not add
another production executable resolver.

Reuse BBT's existing override contract:

- `BBT_FFMPEG_PATH`
- `BBT_FFPROBE_PATH`
- `BBT_ATRACDENC_PATH`
- `BBT_ATRACDENC_AAL_PATH`

Fixture generation, direct ffprobe inspection, and BBT subprocesses in tests
must use the same selected toolchain.

## Development versus distribution evidence

Ordinary `cargo test` may use system tools from `PATH`. Its results are
development evidence only and must not be described as distribution validation.

Use strict distribution validation for release evidence:

```bash
BBT_DISTRIBUTION_VALIDATION=1 \
BBT_FFMPEG_PATH=/absolute/path/ffmpeg \
BBT_FFPROBE_PATH=/absolute/path/ffprobe \
BBT_ATRACDENC_PATH=/absolute/path/atracdenc \
BBT_ATRACDENC_AAL_PATH=/absolute/path/atracdenc-aal \
cargo test --locked -- --nocapture
```

Strict mode requires all four explicit paths. Missing or invalid tools must
fail, never fall through to `PATH`, and media tests must not silently skip.

Use `CARGO_BIN_EXE_bbt` through the shared helper. Never validate an installed
application's `bbt` by accident.

## Existing constraints

- Do not modify production executable resolution.
- Do not hardcode the owner's local BakBeat or application paths into shared
  test infrastructure. Such paths may appear in documentation as verified
  invocations.
- Do not upgrade dependencies or FFmpeg builds without an explicit task.
- Do not modify BakBeat or access connected hardware from this repository.

See `docs/testing/toolchain.md` for the full workflow and evidence contract.

## Toolchain licensing and distribution gates

- `toolchain/toolchain.lock.json` is authoritative. Do not add a mutable branch,
  unverified archive, or unpinned package-manager input.
- External tools are separate executables; do not link FFmpeg/Libav, x264, x265,
  or Xvid into `bbt` or the applications.
- A release is blocked unless `scripts/toolchain/verify_toolchain.py` passes
  against the staged binaries, including license output, configure flags,
  encoders, decoders, architecture, and linkage.
- A release is blocked unless compliance materials and a corresponding-source
  archive are generated from the same lock manifest.
- `THIRD-PARTY-LICENSES` must be generated from actual locked components. It
  must not claim LGPL for a GPL build or omit statically linked dependencies.
- Windows must not fall back to an LGPL FFmpeg when the advertised codec set
  requires GPL-only encoders.
- A failed compliance gate cannot be bypassed to obtain a successful build.
- Known release-blocking findings cannot be marked N/A or deferred without an
  explicit owner decision recorded in the remediation record.
