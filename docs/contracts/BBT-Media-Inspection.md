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
`audio_streams`, `artwork`, `chapters`, and `embedded_lyrics`. Its arrays also appear inside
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
| Embedded lyrics | Independent text and synchronized entries with source identity and native timing where available. |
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

## Embedded lyrics

Both inspection commands emit an `embedded_lyrics` array. In `probe --json`
it is a root property. In `inspect-audio` it appears in the version 1 envelope
and in `summary`. An empty array means inspection found no supported lyrics
entries. The legacy `tags.lyrics` field and format-specific legacy keys such
as `tags["lyrics-eng"]` retain their existing backend behavior.

Each entry has a `source.mechanism` and `source.field` identifying the tag key
or frame. Depending on the source, it can also have `source.namespace`,
`source.name` for a user-defined item, `source.locale` for a raw MP4 locale or
QuickTime language code, or `source.stream_index` for a demuxer stream tag.
For Ogg comments, `source.ogg_serial` and `source.ogg_stream_offset` identify
the logical stream by its serial number and the byte offset of its first page.
ID3 USLT and SYLT entries also carry the original `language` and
`description`, including an empty descriptor when stored.

- `kind: "text"` carries `text` as decoded from the embedded field, preserving
  Unicode, line endings, and any inline LRC timestamps or directives.
- `kind: "synchronized"` carries the original ID3 `content_type` byte and
  `cues`, each with a `text` fragment and its integer `timestamp`.
  `timing.format_code` retains the original timestamp format byte.
  Format 1 uses `unit: "mpeg_frames"` and format 2 uses
  `unit: "milliseconds"`. Both use `reference: "file_start"`, which denotes
  an absolute position from the start of the file's audio timeline. Reserved
  format codes retain their raw timestamps with `unit` and `reference` set
  to `"unknown"`.

BBT preserves cue order and independent entries, including conflicting
frames with the same language and descriptor, repeated fields and identical
values. Array order conveys no preference. Frame counts remain on their
source clock. Text containing LRC remains verbatim, including its timing
syntax. The structured inventory does not create sidecars or associate
lyrics with a catalog.

| Mechanism | Supported source fields |
| --- | --- |
| `id3v2` | ID3v2.2 `ULT` and `SLT`, ID3v2.3/v2.4 `USLT` and `SYLT`, and lyric-named user-defined text (`TXX` or `TXXX`). Includes leading tags on elementary audio, appended v2.4 tags with discoverable footers, DSF's metadata-pointer tag, WAVE and AIFF ID3 chunks, DSDIFF root and sound-property ID3 chunks, and OMA/EA3 tags. |
| `vorbis_comment` | Lyric-named fields in native FLAC and Ogg comment headers. Ogg scanning covers Vorbis, Opus, FLAC, Speex and Theora logical streams, including chained streams. |
| `mp4` | ISO BMFF/QuickTime `©lyr` text values, lyric-named `----` freeform items, lyric keys in `mdta`, and UTF-8 `udta/©lyr` strings. |
| `ape` | Text items in APE tags, including separate values within a NUL-delimited APEv2 text item. Recognizes ordinary leading headers and trailing footers, including tags before ID3v1. |
| `demuxer_tag` | Best-effort lyrics text where inspection has only the backend's container or stream tag dictionaries, including ASF's `WM/Lyrics` when exposed. |

For free-form text fields, lyric names are matched case-insensitively against
`LYRICS`, `LYRIC`, `UNSYNCEDLYRICS`, `UNSYNCED LYRICS`, `SYNCEDLYRICS`, and
`SYNCED LYRICS`. MP4 also recognizes the `com.apple.quicktime.lyrics` key.
See the [embedded lyrics investigation](../investigations/embedded-lyrics-inspection.md)
for verification and remaining coverage limits.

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
