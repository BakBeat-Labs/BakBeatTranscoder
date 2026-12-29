# BBT audio processing

BBT exposes the same audio commands and capability schema on macOS and Windows.
The [shared audio profile](../../toolchain/audio-profile.json) records the
pinned FFmpeg inventory and default encoder/container pairs. Both build
recipes consume it, and the release gate checks component presence in the
actual binaries. `bbt capabilities` reports what the installation can use.

| Operation | Public interface | Coverage |
| --- | --- | --- |
| Identify files and inspect audio streams | `probe --json`, `inspect-audio` | Container identity, codec and profile, sample rate and format, channels and layout, bit depth, duration, bitrates, tags, chapters, and artwork where present |
| Standalone authenticity evidence | `analyze-audio` | Independent lossy, padding, and bandwidth findings. See the [authenticity contract](BBT-Audio-Authenticity.md) |
| Decode to PCM | `decode` | One audio stream to WAV in signed 16-, 24-, or 32-bit PCM or 32- or 64-bit floating-point PCM. Optional sample rate and channel conversion |
| Encode and transcode | `transcode`, `plan`, `execute`, `verify`, `resume` | MP3, MP2, AAC, Vorbis, Opus, AC-3, E-AC-3, DTS, WMA, SBC, aptX, aptX HD, selected ADPCM and speech codecs, FLAC, ALAC, WavPack, TTA, MLP, TrueHD, PCM, and ATRAC |
| Demux and mux | `remux` | Stream copy into a compatible registered muxer. Examples include WAV, AIFF, FLAC, Ogg, Matroska, MP4/M4A, ASF, OMA, and raw PCM |
| Read and write metadata and artwork | `inspect-audio`, `extract-artwork`, `remux --tag`, `remux --artwork` | Inspect tags and attached pictures, extract the original picture bytes, and set or remove selected metadata in a new file |
| DSD | `inspect-audio`, `probe`, `decode`, `transcode` | DSF and DSDIFF inspection, uncompressed DSD and supported DST decoding to PCM, and conversion to supported targets |
| ATRAC | `inspect-audio`, `probe`, `decode`, `transcode` | ATRAC1 in AEA, ATRAC3 and ATRAC3plus in unprotected OMA and supported alternate containers. Separate ATRAC Advanced Lossless inspection and exact decoding |

The wider decoder inventory includes Monkey’s Audio, Musepack, TAK, Shorten,
MPEG-4 ALS, WMA Pro and Lossless, AMR, RealAudio, legacy QuickTime codecs,
ATRAC9, and many PCM and ADPCM representations. The JSON profile lists the
individual components. The installed capability report uses BBT codec IDs
such as `atrac3p`, `dts`, and `aalp`.

## Capability schema v1

`bbt capabilities` emits one JSON object on stdout. No options or file
arguments are required. A partial installation reports its available subset
and includes diagnostics in `issues`.

- `codecs.decode_to_pcm` lists codec IDs with a decoder and a PCM WAV path.
- `codecs.encode` maps BBT codec IDs to a recommended `container` and
  `extension`. Pass those values to `transcode --codec … --container …
  --extension …` to select the reported pairing. ATRAC and AAL entries can
  include fixed PCM requirements. AAL entries include installed `profiles`.
- `containers.inspect`, `demux`, and `mux` are independent lists. A muxer
  can accept a subset of codecs, and the extension does not identify the
  encoded stream. For example, raw MP2 is written by `mp2` and read by the
  MPEG audio demuxer reported as `mp3`. OMA can carry ATRAC and AAL, and
  Matroska is readable for some ATRAC variants that its muxer cannot write.
- `containers.write_tags` and `write_artwork` list supported output
  containers. Tag keys and picture limits still depend on the container.
- `operations` reports installation-level availability and includes DSD and
  AAL operations. A specific file can still be damaged, use an unsupported
  profile, or require parameters absent from its header.

These lists describe the BBT audio contract. FFmpeg may include additional
components for video or platform integration. `bbt check` retains its
existing backend and path diagnostics.

## Commands

```sh
bbt capabilities
bbt inspect-audio "input.oma"
bbt decode "input.oma" "decoded.wav" --codec pcm_s24le
bbt transcode "input.oma" --codec flac --container flac --extension flac --no-skip
bbt remux "input.mka" "output.m4a" --container ipod --stream 0 --tag "title=New title"
bbt remux "input.flac" "tagged.flac" --container flac --tag "artist=Example" --artwork cover.png
bbt extract-artwork "tagged.flac" "cover.png"
```

`inspect-audio` emits JSON with `schema_version`, a primary `summary`,
`audio_streams`, `artwork`, and `chapters`. Audio stream order is the
order used by `--stream` on `decode` and `remux`. The `index` field
retains the index across all source stream types. Unknown measurements are
null. Existing `probe --json` fields retain their meanings.

`remux` copies all audio streams by default. Supply `--stream N` to keep
one audio stream. A destination that cannot carry the selected streams returns
a mux error. Use `transcode` to change their codec. To remove a tag, pass
`--tag KEY=`. Use `--remove-artwork` to remove the cover. JPEG and PNG
are accepted for artwork. BBT identifies standalone JPEG and PNG files from
their headers and uses single-file readers. BBT checks explicit tag and
artwork changes before publishing the output. AIFF writes covers in an ID3
chunk. For an AAC file with a cover, use MP4 or M4A as the destination.
`decode` and `remux` require a
new destination and emit `{"output":"…"}` with `--json`. Failures exit nonzero
with diagnostics on stderr.

An unchanged, single-stream ADX or RealAudio 14.4 file can be copied into a
new file of the same format. BBT preserves the ADX header and RealAudio
timestamps by copying the complete file in that case.

Transcoding Ogg audio into a container with file-level tags carries over
the primary audio stream's tags. Zero-priming AAC preserves source tags
and keeps supported chapters and artwork unless `--audio-only` is set.

Headerless PCM requires `--input-container`, `--input-sample-rate`, and
`--input-channels` on `inspect-audio`, `decode`, and `remux`. Headerless
aptX defaults to 48 kHz and G.726 to 8 kHz and 4-bit codes. Provide explicit
input hints for other rates or G.726 code sizes. BBT uses the transport defaults
when encoding those raw outputs. Codec-dependent sample rates, channel
layouts, and bitrates still apply. Native DTS, MLP, and TrueHD encoding uses
the bundled experimental encoders.

## Intentional limits

- Protected OMA input is rejected by BBT and the macOS and Windows bundles.
  BBT supports unprotected local media.
- ATRAC1, ATRAC3 and ATRAC3plus encoding uses 44.1 kHz PCM. ATRAC3plus
  encoding uses OMA and the pinned encoder’s output bitrate. ATRAC9 and
  ordinary FFmpeg ATRAC lossless variants are decode-only. BBT uses its
  dedicated AAL decoder for exact lossless reconstruction of AAL3/AALP in OMA.
  AAL encoding uses 44.1 kHz, 16-bit stereo PCM and a supported AAL profile.
  AAL packet remuxing and AAL tag/artwork editing are unavailable.
- DSD encoding and DSF/DSDIFF writing are unavailable. BBT decodes DSD to
  low-pass-filtered PCM. See [DSD inspection](BBT-DSD-Inspection.md)
  and [DSD conversion](BBT-DSD-Conversion.md) for the channel and DST limits.
- Audio-only covers and common container tags are supported. Container-specific
  attachments, arbitrary private tag blocks, playlist formats, devices,
  network streams, and image/video encoding are outside this audio contract.
- Symphonia and ID3 provide native inspection where applicable. The pinned
  libsndfile build supplies WAV I/O inside the ATRAC encoder.

## Verification

The Windows x86-64 build uses the shared Deckard pin with BBT's MSVC profile for FFmpeg and
ffprobe, atracdenc at `cb170709`, and AtracDEnc-AAL 0.5.0.
`tests/audio_processing.rs` uses generated local fixtures and exercises
ATRAC1, ATRAC3 and ATRAC3plus encode/decode, OMA remux, AAL sample equality,
multiple additional encoders, raw PCM equality, cover-byte equality, and
metadata changes. `tests/dsd_transcode.rs` validates DSD conversion.
The macOS recipe consumes the same profile and runs the same release gate.
Compilation and runtime verification for macOS require its native build host.
