# Audio inspection

`bbt --json probe <file>` can return an optional `audio_bitrates` object on
audio results and on individual audio streams in both audio and video results. Each rate is
an object with a positive integer `bps` in bits per second and a `source`.
Absent fields indicate unknown or inapplicable facts. An empty object is omitted.

```json
{
  "audio_bitrates": {
    "encoded_audio": {"bps": 3072000, "source": "sample_geometry"},
    "whole_file_average": {"bps": 3072400, "source": "file_size_and_duration"},
    "uncompressed_audio": {"bps": 2304000, "source": "sample_geometry"},
    "mode": "constant"
  }
}
```

This example represents stereo 48 kHz integer PCM with 24 valid bits stored in
32-bit samples. For integer PCM, `uncompressed_audio` uses valid bits and
`encoded_audio` uses stored width. For linear floating-point PCM the sample
width determines throughput. For lossless codecs with known integer geometry,
the uncompressed rate uses decoded precision. For DSD, it uses native one-bit
samples per channel per second. Raw DSF and DSDIFF also use that exact rate for
the encoded payload. DST currently exposes decoded throughput only, plus a
whole-file average when available.

| Field | Source | Meaning |
| --- | --- | --- |
| `encoded_audio` | `sample_geometry` | Exact stored PCM or raw DSD payload throughput, excluding container bytes and padding outside samples. |
| `encoded_audio` | `payload_size_and_duration` | AAL average derived from measured packet payload bytes and header timing. OMA tags, headers and packet framing are excluded. |
| `encoded_audio` | `codec_declared_average` | Average declared by the selected AAC or ALAC track's codec configuration. |
| `encoded_audio` | `ffprobe_stream` | Positive stream-level rate reported by ffprobe. The demuxer may report a nominal or average rate. The field alone establishes neither measurement method nor bitrate mode. |
| `whole_file_average` | `file_size_and_duration` | Estimate from all file bytes × 8 ÷ duration, rounded to the nearest bps. Includes tags, artwork, padding and any other streams in the file. Only emitted on audio file results. |
| `uncompressed_audio` | `sample_geometry` | Rate derived from sample rate × channels × bits per sample. |
| `nominal_core` | `nominal_core_profile` | Nominal AAL lossy-core profile rate, separate from the complete encoded stream. |

`mode` is present as `constant` for fixed-width PCM and raw DSD when their
payload throughput is known. Other modes are currently unavailable. A declared
or average rate alone supplies no evidence of CBR, VBR, or peak bitrate.
A whole-file estimate and nominal core rate should be used only in policies
that explicitly call for those quantities.

Native inspection uses existing container timing. For ISO BMFF audio, BBT
uses the selected track's media timebase for duration and expresses
`n_frames` in audio sample frames when the sample clock is known. DSD duration
uses container timing or raw DSDIFF payload geometry. Native audio inspection
can supplement the primary measurements with ffprobe stream rates when available.
DST does not supply a trustworthy compressed stream rate through the header-only
probe. BBT does not scan DSD packets or decode DSD audio to fill in this gap.

`bitrate_kbps` remains the legacy projection in decimal kilobits per second,
truncated to a whole kbps. On Symphonia and AAL paths it uses whole-file bytes
and duration. On ffprobe audio paths it prefers the reported stream rate and
can fall back to the reported format rate. For video stream entries it uses
the reported stream rate. Existing codec, container, detected container,
geometry, metadata and encoder options retain their roles. See the [common JSON contract](BBT-Media-Inspection.md),
[native DSD inspection](BBT-DSD-Inspection.md) and
[video inspection](BBT-Video-Inspection-and-Verification.md).
