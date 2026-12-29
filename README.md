# BakBeat Transcoder

`bbt` is BakBeat's structured media transcoder. It is public for licensing and
third-party-tool boundary reasons, but it is designed as a BakBeat runtime
component, not as a general end-user transcoding product.

BakBeat owns device policy. `bbt` owns execution:

```text
BakBeat decides device, policy, format, destination, and user intent.
bbt receives a concrete requested artifact spec.
bbt selects the required adapter, runs it, and reports structured phases/errors.
```

## Contract

`bbt` should answer one question:

> Given this input and this exact requested output shape, can you produce it?

It should not decide which device profile applies, which optimization policy is
appropriate, where device files belong, or whether a user wanted a conversion.
Those decisions belong in BakBeat.

## Basic Usage

Audio:

```bash
bbt transcode "track.flac" \
  --codec mp3 \
  --container mp3 \
  --extension mp3 \
  --bitrate 128 \
  --sample-rate 44100 \
  --channels 2 \
  --output ./out \
  --json
```

Video:

```bash
bbt transcode "movie.mov" \
  --media video \
  --codec aac \
  --bitrate 128 \
  --video-codec h264 \
  --video-bitrate 768 \
  --width 480 \
  --height 272 \
  --container mp4 \
  --extension m4v \
  --output ./out \
  --json
```

Audio-only output, with cover art and side streams stripped by `bbt` instead of
by a caller-side `ffmpeg` remux:

```bash
bbt transcode "track.m4a" \
  --codec aac \
  --container m4a \
  --extension m4a \
  --audio-only \
  --output ./out \
  --json
```

Shuffle 1st-generation audiobook (AAC-LC `.m4b`, 44100 Hz stereo, 0 priming):

```bash
bbt transcode "book.m4b" \
  --codec aac \
  --container ipod \
  --extension m4b \
  --bitrate 128 \
  --sample-rate 44100 \
  --channels 2 \
  --cbr \
  --audio-only \
  --movflags +faststart \
  --no-skip \
  --output ./out \
  --json
```

`bbt audiobook-probe --json` reports `codec`, `profile`, `sample_rate_hz`,
`channels`, `bitrate_kbps`, and `priming_samples` so BakBeat can choose copy vs
create. Native `ffmpeg -c:a aac` straight to `.m4b` is not this path: it leaves
1024-sample encoder priming, which 1G Shuffle rejects.

Library import from a folder of chapter files (MP3 or M4A) is a different job:
merge into one chaptered `.m4b`, then BakBeat catalogs that file. Device
targets (including Shuffle zero-priming) stay on `bbt transcode`.

```bash
bbt audiobook-merge "/path/to/Killing Lincoln" \
  --title "Killing Lincoln" \
  --artist "Bill O'Reilly" \
  --bitrate 64 \
  --output-file "/path/to/Killing Lincoln.m4b" \
  --json
```

## Commands

Run `bbt capabilities` for the installed audio codec and container inventory.
`bbt inspect-audio` reports all audio streams and embedded metadata, `bbt
decode` writes PCM WAV, and `bbt remux` copies audio while optionally editing
tags or artwork. See the [audio processing contract](docs/contracts/BBT-Audio-Processing.md).

### `bbt transcode`

Runs the full execution path:

```text
probe -> plan -> resolve -> encode -> complete
```

The plan step is internal plumbing: it resolves caller-supplied specs against
source facts, such as preserving source sample rate/channels when the caller did
not supply them. It is not device-profile selection.

Useful flags:

| Flag | Meaning |
| --- | --- |
| `--media audio\|video` | Requested media kind. Defaults to `audio`. |
| `--codec <codec>` | Requested audio codec. |
| `--container <container>` | Requested output container. ALAC defaults to M4A, Vorbis to Ogg, and explicit PCM codecs to WAV or AIFF. |
| `--extension <extension>` | Requested file extension. Defaults to the codec's extension when using its default container, or to the requested container. |
| `--bitrate <kbps>` | Requested audio bitrate. |
| `--sample-rate <hz>` | Requested audio sample rate. Omit to preserve the source rate. MP3 requires a supported rate of 48 kHz or lower. |
| `--channels <count>` | Requested channel count. Omit to preserve source when available. |
| `--bit-depth <bits>` | Requested integer output depth. Omit to preserve existing source/toolchain behavior. FLAC/ALAC: 16 or 24. Integer PCM: must match the explicitly selected codec. |
| `--video-codec <codec>` | Requested video codec. Required with `--media video`. |
| `--video-bitrate <kbps>` | Requested video bitrate. |
| `--width <px>` / `--height <px>` | Requested video dimensions. Omit to preserve source when available. |
| `--frame-rate <fps>` | Requested frame rate. Omit to preserve source when available. |
| `--pixel-format <fmt>` | Adapter pixel format, such as `yuv420p`. |
| `--audio-only` | Keep the primary audio stream and tags. Discard artwork, chapters, and other streams. |
| `--preserve-streams` | Opt in to stream-preserving video encoding to Matroska. See the [video preservation contract](docs/contracts/BBT-Video-Inspection-and-Verification.md#stream-preserving-video-encodes). |
| `--aac-priming 0` | Force zero-priming AAC-LC (inferred for `--container ipod --extension m4b`). |
| `--no-skip` | Force an encode even if the source already matches the requested spec. |
| `--json` | Emit NDJSON progress events on stdout. |

### Explicit audio bit depth

`--bit-depth` is an exact requested output property, not a lossy encoder input
hint. When omitted, no extra encoder arguments are added and existing behavior
is unchanged.

Supported explicit combinations against the bundled FFmpeg toolchain:

| Codec | Supported depths |
| --- | --- |
| FLAC | 16, 24 |
| ALAC | 16, 24 |
| `pcm_s16le` | 16 |
| `pcm_s24le` | 24 |
| `pcm_s32le` | 32 |
| `wav` (pcm_s16le alias) | 16 |

Explicit bit depth is rejected for MP3, AAC, Vorbis, Opus, WMA, ATRAC, ADPCM,
floating-point PCM, and 32-bit FLAC/ALAC. Contradictory PCM requests such as
`--codec pcm_s16le --bit-depth 24` are rejected rather than silently changing
the codec.

The requested depth participates in skip eligibility and graph identity and is
verified against the measured artifact before publication and during standalone
verification/resume.

Reducing bit depth is not mathematically lossless. Increasing encoded bit
depth does not restore precision that was previously discarded. BBT does not
introduce a new dithering policy in this version; existing FFmpeg/toolchain
behavior is preserved.

### ATRAC Advanced Lossless (AAL)

AAL is a two-layer format: a lossy ATRAC core plus a lossless enhancement
layer. `bbt` encodes and decodes it with `atracdenc-aal`
([AtracDEnc-AAL](https://github.com/Solari0225/AtracDEnc-AAL) 0.5.0,
LGPL-2.1-or-later, developed on top of
[AtracDEnc](https://github.com/dcherednik/atracdenc)).

```bash
bbt transcode track.flac --codec aalp --output out            # aalp-352
bbt transcode track.flac --codec aalp --bitrate 128 --output out
bbt transcode track.flac --codec aal3 --output out            # aal3-132
bbt transcode out/track.oma --codec flac --output restored    # exact PCM
```

| Codec | Core | `--audio-profile` / `--bitrate` |
| --- | --- | --- |
| `aal3` | ATRAC3 | `aal3-132` (132) |
| `aalp` | ATRAC3plus | `aalp-48`, `-64`, `-96`, `-128`, `-160`, `-192`, `-256`, `-320`, `-352` (default) |

- The bitrate names the lossy core only. The lossless file is typically much
  larger, and the choice of core does not change the decoded audio.
- The container is OMA (`.oma`, or `--extension aa3`). `--container` defaults
  to `oma` for these two codecs.
- AAL holds 44.1 kHz, 16-bit, stereo. `bbt` refuses other sources unless the
  conversion is requested explicitly (`--sample-rate 44100`, `--channels 2`,
  `--bit-depth 16`); such a conversion is not lossless against the source.
- AAL sources are identified by content and always reconstructed by the native
  decoder. Do not decode them with FFmpeg: it plays the lossy core and does not
  reproduce the original PCM.
- Source tags, artwork and chapters are **not** written to AAL files, and tags
  in an existing AAL file are not carried into decoded output.
- An interrupted or failed encode publishes nothing. The upstream JSON sidecar
  is not kept.
- Playback of `bbt`-produced files on physical Sony hardware has not been
  tested.

### `bbt probe`

Inspects media and prints source facts. BBT uses Symphonia for most audio
formats and the bundled `ffprobe` for video, ASF/WMA and native DSD.

```bash
bbt probe "track.flac" --json
bbt probe "movie.mp4" --json
```

Audio probe output includes `detected_container`, measured from file content
rather than the filename. The existing `container` field keeps its
extension-derived meaning for consumer compatibility. ASF/WMA files are
inspected through the existing ffprobe subprocess boundary; audio-only ASF is
reported as audio, while ASF with real video streams is reported as video.
DSF and DSDIFF support includes raw DSD and DST-compressed DSDIFF. See the
[native DSD JSON contract](docs/contracts/BBT-DSD-Inspection.md) for rates,
compression, metadata and artwork fields.

Artifact records in `manifest.json` may additionally include measured
`detected_container`, `sample_rate_hz`, `channels`, `bits_per_sample`, and
`bitrate_kbps` values. These are measurements of the produced artifact, not
copies of requested encoder parameters. Existing manifest fields and the schema
version are unchanged; the new fields are optional.

New manifests declare `verification_contract: "measured_v1"`. Verification
compares measured container, codec, sample rate, and channel count against the
resolved output parameters, plus existing duration and zero-priming
requirements. Explicit bit depth is also verified. Bitrate remains informational. ATRAC uses an explicit
`verification_scope: "existence_only"` because its output format is not
probeable; that scope checks existence and nonzero size without claiming
technical properties were verified.

Manifests without a `verification_contract` marker are legacy manifests and
retain the previous, weaker verification behavior. Legacy status is never
inferred from a missing measured field. `verified_at` is set only after the
applicable contract validates successfully. Valid carried-forward artifacts are
revalidated and count as successful `bbt verify` results.

### `bbt analyze-audio`

Analyze one local lossless PCM audio stream and return independent JSON
findings for prior lossy coding, exact integer padding, and restricted
bandwidth. The first audio stream is selected by default.

```bash
bbt analyze-audio --audio-stream 0 recording.flac
```

BBT ships the pinned lossprint executable and its embedded model.
The command runs offline and requires no separate setup. See the
[standalone authenticity contract](docs/contracts/BBT-Audio-Authenticity.md).

### `bbt audiobook-merge`

Takes a folder of `.mp3` / `.m4a` chapter files (recursive), concatenates them
in natural filename order, and writes one AAC `.m4b` with named chapter
markers. Chapter titles come from each source file stem.

BakBeat owns title/artist, destination, and whether the user asked to import
an audiobook. `bbt` only produces the file.

```bash
bbt audiobook-merge "chapters/" --title "Dune" --artist "Frank Herbert" --output-file "Dune.m4b"
```

### `bbt check`

Reports which execution adapters and external tools are available.

```bash
bbt check --json
```

`plan`, `execute`, `verify`, and `resume` remain available as low-level internal
tooling around the execution graph/manifest machinery. They are not intended to
be BakBeat's device-policy interface.

## Structured Output

With `--json`, stdout is newline-delimited JSON, one event per line:

```json
{"type":"phase_start","phase":"probe","total":1}
{"type":"file_complete","phase":"probe","current":1,"total":1,"file":"track.flac","elapsed_ms":12}
{"type":"phase_complete","phase":"plan","jobs":1,"skipped":0}
{"type":"phase_start","phase":"resolve"}
{"type":"phase_start","phase":"encode","total":1}
{"type":"encode_start","current":1,"total":1,"file":"track.flac","output":"out/track.mp3"}
{"type":"file_complete","phase":"encode","current":1,"total":1,"file":"track.flac","output":"out/track.mp3","elapsed_ms":860}
{"type":"complete","success":1,"failed":0,"total_elapsed_ms":900,"manifest":"out/manifest.json"}
```

Video encodes additionally emit `encode_progress` between `encode_start` and
`file_complete`:

```json
{"type":"encode_start","current":1,"total":1,"file":"movie.mkv","output":"out/movie.mp4"}
{"type":"encode_progress","current":1,"total":1,"file":"movie.mkv","processed_ms":1640,"source_duration_ms":5000,"percent":32.8,"speed":3.22}
{"type":"encode_progress","current":1,"total":1,"file":"movie.mkv","processed_ms":4920,"source_duration_ms":5000,"percent":98.4,"speed":7.08}
{"type":"file_complete","phase":"encode","current":1,"total":1,"file":"movie.mkv","output":"out/movie.mp4","elapsed_ms":787}
```

`encode_progress` is informational:

- `processed_ms` and `source_duration_ms` are milliseconds.
- `percent` is an estimated encoding percentage derived from the encoder's
  media timestamp and the plan-time source duration.
- `speed` is the encoding speed multiplier (for example, `3.22` means 3.22×
  realtime).
- Unknown optional values are omitted.
- Progress is currently video-only and emitted only in `--json` mode.
- `file_complete` remains the authoritative successful completion event.

## Development Toolchain and Distribution Validation

Integration tests select FFmpeg, ffprobe, atracdenc, and atracdenc-aal through the shared
helper in `tests/common/mod.rs`. It reuses BBT's existing override contract:

- `BBT_FFMPEG_PATH`
- `BBT_FFPROBE_PATH`
- `BBT_ATRACDENC_PATH`
- `BBT_ATRACDENC_AAL_PATH`

Build `atracdenc-aal` from the locked, checksum-verified source (needs CMake
and a C++17 compiler; add `--archive <zip>` to use a local copy):

```bash
python3 scripts/toolchain/build_aal.py --output dist
```

The selected paths are passed to every BBT subprocess, so fixture generation,
direct inspection, and BBT execution use the same binaries.

### Building release archives locally

There is no CI/CD and no GitHub Actions dependency. Everything builds natively
on the host you run it on:

```bash
scripts/build.sh                     # build all bundled tools, assemble dist/,
                                     # validate, and package bbt-<platform>.tar.gz
scripts/build.sh --unit bbt          # build/refresh one tool only
scripts/sign.sh bbt-macos-arm64.tar.gz   # codesign+notarize / GPG / signtool
scripts/publish.sh 1.2.3             # create the tag + GitHub Release when ready
```

Units are cached per tool (`ffmpeg-dist/`, `atracdenc-dist/`, `aal-dist/`,
`bbt-dist/`, `netmd-dist/`) and reused when the locked inputs are unchanged.
On macOS/Linux, FFmpeg downloads the pinned published binaries when available;
compile-from-source is only the fallback for a pin that has not been published
yet (see `scripts/publish-toolchain.sh`). On Windows, FFmpeg is reused from the
completed Deckard MSVC build output (default sibling
`../deckard-ffmpeg/build-win64/out`, override with `BBT_DECKARD_FFMPEG_OUT`),
and the distribution bundles the FFmpeg DLLs and required MSVC runtime DLLs.
See `toolchain/README.md` and `docs/testing/toolchain.md` for details.

Ordinary `cargo test` is development testing. It may use tools from `PATH`, and
its results must not be described as distribution validation.

This command runs the full suite against an explicitly selected distribution.

```bash
BBT_DISTRIBUTION_VALIDATION=1 \
BBT_FFMPEG_PATH=/absolute/path/ffmpeg \
BBT_FFPROBE_PATH=/absolute/path/ffprobe \
BBT_ATRACDENC_PATH=/absolute/path/atracdenc \
BBT_ATRACDENC_AAL_PATH=/absolute/path/atracdenc-aal \
cargo test --locked -- --nocapture
```

In that mode all four overrides are required. Missing tools, invalid paths, and
missing companions fail validation; they do not fall through to `PATH`. Media
tests do not silently skip. The helper prints resolved paths, FFmpeg/ffprobe
versions and build configuration, binary hashes, BBT source revision, host
platform, and the source-built BBT executable under test.

On Windows, `scripts/build.sh` runs the strict Deckard release checks and
packaged smoke test. See the [toolchain testing guide](docs/testing/toolchain.md).

For the current macOS EmbeddedTools bundle, the invocation is (the bundle must
also receive `atracdenc-aal` before strict validation can pass):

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

See `docs/testing/toolchain.md` for the full workflow and packaged-artifact
smoke validation. Known audio validation limitations are recorded in
`docs/known-issues/BBT-Audio-Validation-Limitations.md`. Media-related
investigations must identify the toolchain and versions before presenting
results.

## Tool Boundary

`bbt` calls external encoders such as FFmpeg, ffprobe, atracdenc, and
atracdenc-aal as subprocesses. BakBeat should call `bbt`, not those tools directly, for
transcoding/remuxing work that needs structured progress and error reporting.

The public repository carries the MPL-2.0 source and third-party notices so the
tool boundary stays clear for BakBeat's proprietary app.

## Windows NetMD driver helper

The Windows bundle also carries `bakbeat-netmd-driver.exe`, a Windows-only,
LGPL-3.0-or-later helper built against a pinned libwdi revision. It is separate
from the portable Rust `bbt` binary and is not included in macOS or Linux
archives.

BakBeat owns the supported-device allowlist and invokes the helper only after
matching a physically connected recorder to an authoritative NetMD profile.
The helper installs WinUSB only when the exact Windows device-instance ID and
VID/PID agree, then returns one structured JSON result. Exact instance matching
prevents one recorder from being substituted for another when identical models
are attached. It does not expose Zadig's general arbitrary-device user
interface.

Windows archives include
`bakbeat-netmd-driver-corresponding-source.zip`, containing this project's
helper source and the exact libwdi source used to build it.

## Bundled toolchain licensing

The full macOS, Windows, and Linux release profiles bundle a **GPL-3.0-or-later**
FFmpeg/ffprobe build. The build enables `--enable-gpl`, `--enable-version3`,
`--enable-libx264`, `--enable-libx265`, and `--enable-libxvid`; it does **not**
enable `--enable-nonfree`.

FFmpeg, ffprobe, atracdenc, atracdenc-aal (LGPL-2.1-or-later), and the Windows
NetMD helper are separate
executables. They are not linked into `bbt` or the BakBeat applications. On
Windows, FFmpeg uses the Deckard shared-library layout; the distribution bundles
the FFmpeg DLLs and the Microsoft Visual C++ runtime DLLs required by the
MSVC-built binaries.

The exact pinned sources, revisions, archive checksums, patches, configure
lines, build scripts, binary manifests, SBOM, and license texts are recorded in:

- `toolchain/toolchain.lock.json`
- `THIRD-PARTY-LICENSES`
- `SOURCE-OFFER.md`
- `licenses/`

Each full-platform release publishes a corresponding-source archive generated
from the lock manifest. The source archive is the authoritative mechanism for
obtaining, modifying, and rebuilding the covered tools. See
`docs/testing/toolchain.md` for the validation gates.
