# Native DSD inspection

BakBeat and BakBeat Sync can use `bbt --json probe <file>` for DSF and DSDIFF (`.dff`). BBT identifies these containers by their signatures and uses header-only ffprobe for stream facts. DSDIFF speaker declarations are read from its sound properties. BBT also reads DSDIFF ID3 metadata directly for probe, artwork extraction, and conversion through one ID3 decoder.

```json
{
  "media_type": "audio",
  "container": "dff",
  "detected_container": "dsdiff",
  "codec": "dst",
  "sample_rate_hz": null,
  "channels": 2,
  "channel_layout": "stereo",
  "channel_layout_status": "known",
  "bits_per_sample": null,
  "duration_secs": 1.25,
  "has_artwork": true,
  "dsd": {
    "sample_rate_hz": 2822400,
    "compression": "dst",
    "channel_layout": "stereo",
    "channel_ids": ["SLFT", "SRGT"]
  },
  "audio_bitrates": {
    "uncompressed_audio": {"bps": 5644800, "source": "sample_geometry"}
  },
  "tags": { "title": "Example" }
}
```

- `dsd.sample_rate_hz` is the native number of one-bit samples per channel per second. DSD64 is 2,822,400 Hz. `dsd.compression` is `raw` for uncompressed DSF or DSDIFF and `dst` for DST-compressed DSDIFF. `codec` remains FFmpeg’s codec name.
- DSF layout comes from the validated `fmt ` Channel Type, preserved as
  `dsd.channel_type`. Type 2 declares stereo and type 7 declares 5.1 with
  back surrounds. An unsupported channel type leaves the layout null even
  when the channel count is available.
- DSDIFF exposes the ordered four-byte `CHNL` IDs (including spaces) as
  `dsd.channel_ids` and the optional `LSCO` code as
  `dsd.loudspeaker_config`. BBT resolves the declared stereo or ITU
  5.0/5.1 side-surround order when `LSCO` agrees, is absent, or is expressly
  unspecified. Unsupported orders and contradictory declarations produce
  a null layout and retain the header declarations.
- The root, `dsd.channel_layout`, and the primary `audio_streams[]` entry
  carry the same layout. The stream also carries the `dsd` object. The
  [common inspection contract](BBT-Media-Inspection.md) defines layout status.
- `detected_container` is `dsf` or `dsdiff`. The legacy `container` field still reflects the filename extension. Other formats omit `dsd`. Native DSD leaves the generic `sample_rate_hz` and integer `bits_per_sample` null.
- `duration_secs` uses the declared DSF stream duration, the DSDIFF raw payload geometry, or the DST frame timing, with stream timing as fallback. `tags` contains lowercased container and audio-stream tags, with container tags taking precedence. For DSDIFF, the native reader controls the normalized `tags` map. Demuxer metadata, including any differing aliases, is available in `container_tags` or on the stream. For both raw and DST-compressed DSDIFF, ID3 in the top-level form takes precedence over ID3 inside the sound properties, and both take precedence over native DIIN title and artist on matching fields. Fields absent from ID3 can still come from DIIN. Track and disc totals use `number/total`, and `TCMP` is exposed as `compilation`. Unqualified comments and lyrics use the English or undefined-language, undescribed frame. Other comments and lyrics have language-qualified keys. `has_chapters` includes DSDIFF ID3 chapter frames. Malformed optional ID3 produces a warning without hiding valid stream facts.
- `has_artwork` reports a recognized attached picture. For DSDIFF, `bbt extract-artwork` reads embedded artwork from either ID3 placement, preferring a front cover. It returns the original encoded image bytes.

Probe seekable local files for header-based inspection. The DSD path disables ffprobe’s stream analysis and skips the audio payload by seeking. Headers, tags and embedded artwork are read, and ordinary I/O buffering can include some audio bytes. The operation does not validate the full audio stream. The DSD contract describes inspection only.

See the [audio inspection contract](BBT-Audio-Inspection.md) for bitrate scope and provenance, and the [DSD conversion contract](BBT-DSD-Conversion.md) for conversion settings and bundle requirements.
