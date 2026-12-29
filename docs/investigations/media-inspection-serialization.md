# Media inspection serialization audit

The BakBeatMac investigation identified the original regression. BBT 1.9.0
obtained the DSF layout during probing, but Serde skipped the field. The audio
result had no root layout or stream list. The audio-specific CLI separately
assembled streams from ffprobe JSON, with a different AAL response and
repeated DSD probe and ID3 reads. [BakBeatMac investigation ba8930ee](https://github.com/BakBeat-Labs/BakBeatMac/blob/ba8930ee/Docs/investigations/Current/bbt-dsd-channel-layout-inspection.md).

## Findings by inspection path

| Path reviewed | Information lost or inconsistent | Correction |
| --- | --- | --- |
| Symphonia audio and ISO BMFF codec boxes | The native summary only represented the primary track. Layout, additional tracks and stream tags, indexes, artwork records, and chapter details had no representation. AAC edit-list priming was available only from selected native or audiobook-specific paths. | Keep the native summary and supplement it with the same stream inventory used by ffprobe audio. Attach AAC priming to the stream and retain the legacy root value. Native-only results retain recognized native audio tracks and explicitly mark the inventory incomplete. |
| ffprobe audio fallback, ASF/WMA, lossy ATRAC/OMA and AEA, raw and hinted demuxers | The primary track was the only one represented in `probe`. Stream layout, sample format, tags and disposition, bitrate and timing details were inaccessible or available only in `inspect-audio`. | Use the common typed audio stream and metadata projection. Raw PCM with count-only input parameters has an unresolved layout. |
| ATRAC Advanced Lossless and OMA tags | AAL header facts supplied a root summary, while the alternate CLI hand-built a smaller stream shape. The EA3 tag reader was available to remuxing only. | Project the AAL header onto the common stream structure, preserving lossless geometry, profile and bitrate provenance. Stereo is part of the supported AAL profile definition. Reuse the EA3 tag reader for standalone inspection. |
| DSF and DSDIFF | DSF layout was read and discarded by Serde. DSDIFF layout could come from FFmpeg's CHNL pattern match or from LSCO even if LSCO overrode the channel count. DSDIFF native tags replaced the demuxer tags entirely. DSDIFF chapters and fallback duration did not consistently reach the audio stream and file JSON. | Expose the DSF Channel Type and the DSDIFF ordered CHNL IDs and optional LSCO. Resolve the layout from consistent declarations. Keep native DSDIFF tag precedence in the legacy root map and expose source container tags separately. Share the header-only probe and the native DSD facts. |
| ffprobe video including ASF video and extension-routed video | Stream indexes, tags, dispositions, stream timing, exact frame-rate ratios, color fields, and display rotation were discarded. Chapter, picture and auxiliary stream inventory was missing. A media file with a misleading audio extension could lose its video track. | Extend the standardized model and use real video streams for public classification. Keep attached pictures distinct from video tracks. |
| `inspect-audio` and `probe --json` | Hand-built stream and inventory JSON diverged across commands and formats. Unknown values were omitted or mapped inconsistently, and a missing stream list could not be told apart from an empty inventory. | Use the same model for both commands, preserve the version 1 envelope and legacy measurements, and document null, omitted, and incomplete values. |

These routes cover the format-specific inspection implementation. The supported
codec and demuxer inventory is toolchain-dependent, so the fixture matrix is
representative across routes. The dedicated `audiobook-probe` response remains the narrowly scoped
copy/prepare decision record. For general inspection, the public schema is documented in the
[media inspection contract](../contracts/BBT-Media-Inspection.md).

## DSD header checks

DSF uses the Channel Type validated by the locked DSF demuxer. Independent
reads of the Genesis files checked the little-endian fields at byte offsets
48, 52, and 56. Header-only ffprobe, Cargo-built `bbt probe --json`, and
`bbt inspect-audio` agreed on all 18 files. The old omission was at the
JSON boundary. [Sony DSF 1.01](https://dsd-guide.com/sites/default/files/white-papers/DSFFileFormatSpec_E.pdf#page=4),
[locked DSF demuxer](https://github.com/timsoret/deckard-ffmpeg/blob/0b1db714fc2f9ac0d2ee1a1db7097adb68eaa91b/libavformat/dsfdec.c).

| Genesis extraction | Tracks | Channel Type | Channels | Native rate | Public layout |
| --- | --- | --- | --- | --- | --- |
| Stereo | 9 | 2 | 2 | 2,822,400 Hz | `stereo` |
| Multichannel | 9 | 7 | 6 | 2,822,400 Hz | `5.1` |

The three public layout locations agree in every file. Generic PCM rate and
integer depth remain null. A synthetic DSF control with two channels and an
unresolved Channel Type also leaves all three layouts null.

DSDIFF header fixtures covered raw DSD and DST with an explicit stereo CHNL,
a six-channel CHNL with side surrounds, reordered surround IDs with the same
count, and an LSCO that contradicted the two-channel CHNL. The valid headers
yielded `stereo` and `5.1(side)`. The reordered and contradictory headers
preserved the original IDs with a null layout. The contradictory LSCO did
not replace the two-channel count or change the duration derived from the raw
payload. The specification defines channel IDs in sample order and the LSCO
speaker configuration independently. [Philips DSDIFF 1.5, §§3.2.2 and 3.2.5](https://sonicstudio.com/pdf/dsd/DSDIFF_1.5_Spec.pdf#page=15),
[locked IFF demuxer](https://github.com/timsoret/deckard-ffmpeg/blob/0b1db714fc2f9ac0d2ee1a1db7097adb68eaa91b/libavformat/iff.c).

## macOS validation

Used the existing distributed BakBeatSyncMac EmbeddedTools
bundle at `/Volumes/Data/Github/BakBeatSyncMac/BakBeatSync/Boulders/EmbeddedTools`.
The paths listed in the command below are the exact four tools used.
Both FFmpeg and ffprobe report `9.1-deckard-p10`. The AAL tool reports
`AtracDEnc-AAL 0.5.0`. The bundle passed the macOS arm64 lock verifier.
All BBT invocations in the tests used `CARGO_BIN_EXE_bbt`.

```sh
bundle=/Volumes/Data/Github/BakBeatSyncMac/BakBeatSync/Boulders/EmbeddedTools
export BBT_DISTRIBUTION_VALIDATION=1
export BBT_FFMPEG_PATH="$bundle/ffmpeg" BBT_FFPROBE_PATH="$bundle/ffprobe"
export BBT_ATRACDENC_PATH="$bundle/atracdenc" BBT_ATRACDENC_AAL_PATH="$bundle/atracdenc-aal"
cargo test --locked -- --nocapture

BBT_GENESIS_DSF_ROOT=/Volumes/Data/LosslessExtract/Genesis/Genesis \
  cargo test --locked --test dsd_transcode \
  genesis_dsf_extractions_match_container_channel_types -- --ignored --nocapture
```

The strict suite passed 174 tests. The separately invoked local Genesis
regression passed for all 18 tracks. Fixtures exercised PCM WAV, AIFF, FLAC,
ALAC, MP3, AAC/MP4, Ogg, ASF/WMA,
lossy ATRAC and AAL, raw audio, DSF, raw DSDIFF and DST, and video including
MP4, Matroska, ASF, and AMV. Public JSON checks cover common stream fields,
multi-track audio, chapters and artwork, side-stream tags, absent layout
on a count-only input, and color data. The Genesis files stayed in the
local library. Windows and Linux binaries were outside this run.

## Remaining gaps

- Binary or repeated tag values, complete artwork details for native-only
  artwork, track/program/edition relationships, and codec-private or
  frame/packet metadata may be missing from standardized inspection.
- DSDIFF noncanonical and context-specific channel IDs are exposed in file
  order without a standardized layout. DSDIFF absolute start time, native
  markers, edit/history metadata beyond recognized tags, and authoritative
  compressed DST payload bitrate remain unavailable.
- ISO BMFF priming depends on the supported edit-list parser and a mapped
  track index. Files with other gapless mechanisms can still report null.
- Stream side data is only partially mapped. Static and dynamic HDR
  metadata, other than standardized color descriptors, and ancillary
  stream technical details remain outside this schema. Per-stream duration
  or profile may be unknown when the demuxer cannot establish them.
- Installed-tool capabilities and native fallback affect which facts are
  available. A native-only audio result can have a partial stream inventory.
  The legacy channel count type is bounded at 255, and the backend and the
  schema do not preserve all channel positions for arbitrary formats.
