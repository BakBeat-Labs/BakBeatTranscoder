# Standalone audio authenticity evidence

`bbt analyze-audio [--audio-stream N] INPUT` reads one
local audio stream and emits one JSON object with `schema_version: 1`.
The audio stream ordinal is zero-based and defaults to zero. The object
also reports the container stream index. A valid invocation with unavailable findings
exits successfully and leaves those findings explicit in the report.
Invalid local paths and protected audiobook/OMA inputs are command errors.

## Findings

| JSON field | Engine | Evidence |
| --- | --- | --- |
| `prior_lossy_encoding` | Pinned lossprint 1.1.0, ONNX model 1.0 | Model transcode probability and the upstream 0.5 threshold. When flagged, the report includes grouped encoder family, upstream label, and estimated bitrate. `ffmpeg_aac` is grouped as AAC. |
| `expanded_pcm_bit_depth` | Bundled FFmpeg `astats` on signed 32-bit PCM, with an exact integer check | Declared depth, effective depth per channel and across channels, unused low bits, frame count, and FFmpeg's four per-channel bit-depth fields. BBT checks for zero low bits because FFmpeg's varying-bit field also ignores low bits that are always one. |
| `restricted_bandwidth` | FlacCompagnon PCM analysis pinned to `712e4ade41abb015571518daa4e99d0c9b9dc494` | Edge frequency, residual power relative to the passband, minimum persistence across active channels, sampled-window counts, and whether the accepted edge used 2:1 image handling. The edge can result from bandwidth restriction in native-rate material. The report does not infer an original sample rate from a shelf. |

Each finding has `status`, `reason`, and `evidence`. Status values are
`evidence_detected`, `no_evidence_detected`, `inconclusive`, and
`unavailable`. Constant or silent decoded PCM cannot establish provenance.
An active channel with too few useful windows makes the bandwidth measurement
inconclusive. There is no combined provenance verdict or removal decision.

## Coverage and execution

- Lossless FLAC, ALAC, and recognized integer and floating PCM streams are
  accepted in the listed FLAC, WAV, AIFF, MOV, and Matroska/WebM demuxers when
  the selected FFmpeg can decode them. DSD, DST, ATRAC, headerless PCM, unknown
  bit depths, and other codecs are outside this command's coverage.
- BBT probes the selected audio stream, decodes it once to a private PCM WAV
  without resampling, downmixing, or changing gain, and checks the actual WAV
  geometry. Signed integer storage is sized to keep all valid source bits
  up to 32. Float32 and float64 remain floating point with the original
  width. Only the spectral meter receives a normalized float32 view.
- The command accepts at most eight channels, 384 kHz, a 2 GiB input file,
  and a decoded WAV smaller than 512 MiB. Reaching the output limit discards
  the partial analysis. Subprocesses have closed stdin, bounded diagnostics,
  and time budgets. FFmpeg and ffprobe are restricted to the local file
  protocol and the command's demuxer allowlist.
- Lossprint runs with one worker and its own native-rate analysis windows.
  It accepts mono or stereo integer PCM from 8 to 384 kHz, at least two
  seconds. The upstream model card describes validation on 44.1–192 kHz,
  16/24-bit audio. Local edits outside the sampled windows, encoders outside
  the training distribution, and postprocessing may affect its score.
- Exact padding requires a known valid integer depth and a compatible
  `astats` filter. Dither, gain, and other processing can fill unused bits.
  The reported lattice cannot identify why the low bits are zero.
- The adopted FlacCompagnon meter applies above 48 kHz and analyzes up to
  240 positions per channel. The cutoff and persistence criteria are
  upstream's. Filtered full-rate content can meet the same criteria as SRC.
  The adapted files include the PCM meter, FFT/MDCT and image/coherence
  measurements. They do not depend on the upstream decoders or DST module.

The `engines` and `coverage` fields expose tool versions, engine pins, and
limits. BBT uses the lossprint executable beside BBT and checks its version.
The release gate verifies its exact upstream digest before platform signing.
The model is embedded in that image, and analysis runs entirely offline.
The Linux x86-64 upstream image requires glibc 2.35 or later. See the
[lossprint distribution record](../legal/lossprint-distribution.md).
