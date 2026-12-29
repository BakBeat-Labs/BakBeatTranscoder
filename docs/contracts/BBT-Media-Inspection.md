# Media inspection JSON

`bbt probe --json <file>` returns a media object with `media_type` (`audio`
or `video`), the requested path, legacy `container`, content-derived
`detected_container` when known, file duration in seconds when known, and
file tags. Audio results retain their root codec, rate, channels, bit depth,
bitrate, artwork/chapter flags, and AAC priming fields for existing consumers.
The root audio fields describe the primary audio track except for the
documented file-level properties. The native root bit depth preserves its
existing precision semantics. The stream can also carry a backend-reported
sample width, such as 32-bit floating-point PCM. Video results retain `video_streams` and
both result types expose `audio_streams`.

`bbt inspect-audio <file>` retains the version 1 envelope with `summary`,
`audio_streams`, `artwork`, and `chapters`. Its arrays also appear inside
`summary` and use the same stream and metadata types as `probe`.
`inspect-audio` honors explicit raw input parameters. The native reader can
supply different measurements for `probe`, especially the legacy file duration,
bit depth, and bitrate. Use the stream array for track-specific properties.

## Common properties

| Where | Properties |
| --- | --- |
| Audio stream | Container stream index when known, codec, profile when known, sample format when reported, sample rate in Hz, channel count and layout, bit depth when known, duration in seconds, and stream bitrates. |
| Video stream | Stream index, codec, profile and level when known, geometry, pixel format, bit depth, aspect ratios, duration, bitrate, exact reported average and nominal frame-rate ratios, color descriptors, field order, and display rotation in degrees when reported. The legacy floating-point `frame_rate` remains the nominal-rate projection. |
| File metadata | Normalized `tags` and separate `container_tags` with source key spelling where the backend supplies them. |
| Audio and video streams | Stream tags retain backend key spelling. Disposition flags are booleans keyed by name. Stream indices refer to container stream indices exposed by the demuxer. Array positions can differ when the file interleaves other stream types. |
| Artwork | Attached pictures with stream index, codec, and dimensions where known. A presence-only record has a null index. |
| Chapters | Start and end times in seconds, title, and chapter tags where available. |
| Other streams | Index, kind, codec, duration, disposition, and tags for auxiliary tracks such as subtitles, data, and attachments. |

`channel_layout` is a speaker layout name, for example `stereo`, `5.1`
(back surrounds), or `5.1(side)`. BBT uses the container or codec information
from the selected backend. It never turns a count alone into speaker
identities. A null layout with `channel_layout_status: "unknown"` means the
inspected data did not establish a layout. With `"unavailable"`, there was
no backend speaker-layout measurement for that native result. `"known"` accompanies a
resolved string. An explicit count supplied for headerless PCM yields a count
with unknown speaker layout.

Common nullable fields use JSON null for an unavailable measurement or an
unresolved value. A zero duration or AAC priming of zero is a value where
the source reports it. Omitted conditional properties mean that the
property is inapplicable, unestablished, or unavailable from the backend.
In particular, omitted legacy optional fields such as `profile`, `level`,
and `n_frames` remain valid. An empty inventory array means there were no
recognized entries in that category. `stream_inventory_complete: false`
means only the native audio track inventory was available. A true value
indicates that BBT has the stream inventory from the selected backend. It
does not certify complete metadata or valid media payloads.

## Format-specific properties

- DSF and DSDIFF add `dsd` to the audio summary and its stream. Native one-bit
  rate, compression, and header layout declarations are described in the
  [DSD contract](BBT-DSD-Inspection.md).
- ISO BMFF AAC exposes `priming_samples` per stream when the edit list
  supplies it. The legacy root field remains nullable. The native summary
  and its primary stream may also provide `n_frames` on the audio sample clock. Codec profile
  and ALAC precision continue to use the parsed codec configuration where
  supported.
- ATRAC Advanced Lossless uses BBT's header reader for its lossless stream.
  The constrained stereo profiles supply layout, rate, and precision,
  and the bitrate object carries the nominal lossy-core rate separately
  from the complete encoded audio rate. OMA inspection uses the existing EA3
  tag reader for text, chapters, and recognized cover art presence.
- Raw and unusual inputs are subject to the installed demuxer and parser
  support and can require an explicit input container or parameters.
  See the [audio bitrate contract](BBT-Audio-Inspection.md) for scope and
  provenance and the [video contract](BBT-Video-Inspection-and-Verification.md)
  for measurements used by verification.

## Limits

BBT projects backend facts into a typed schema. Backend-specific side data
beyond the mapped rotation, program and edition relationships, coded channel
orders outside recognized layouts, arbitrary container chunks, codec private
data, and packet/frame payloads have no general public representation. Metadata
maps can collapse duplicate entries and do not preserve binary tags or every
original tag namespace. Native artwork may expose only its presence, and some
chapter mechanisms may expose only the legacy flag. HDR mastering/content
light data and dynamic HDR metadata are outside common inspection. A file
duration is not substituted for a missing per-track duration except when a
single-track format or the native track reader establishes the measurement.
Display rotation and other stream values depend on what the installed
backend reports. Inspection is not payload verification.
