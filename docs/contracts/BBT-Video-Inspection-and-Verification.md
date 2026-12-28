# Video inspection and measured output verification

This contract extends BBT's existing `measured_v1` verification owner. It does
not define device compatibility policy. BBT reports measured media facts and
rejects artifacts that do not match the caller's requested technical shape.
Consumers remain responsible for deciding whether a given artifact is suitable
for a particular device.

## Stream-preserving video encodes

BBT 1.9.0 adds `--preserve-streams` to the existing `transcode` and `plan`
commands. It encodes the primary picture and stream-copies the other supported
streams into Matroska. Without the flag, the existing device-oriented stream
mapping and encoder settings apply.

For a video that needs a 720p landscape ceiling:

```sh
bbt --json transcode source.mkv --media video --preserve-streams \
  --container matroska --video-codec av1 --width 1280 --height 720 \
  --video-filter "scale=w='min(iw,1280)':h='min(ih,720)':force_original_aspect_ratio=decrease:force_divisible_by=2" \
  --output-file staging/video.mkv --manifest staging/video.json --stop-on-error
```

Use 1920×1080 for the corresponding 1080p ceiling. A caller may choose its
own bounding box and resize filter. Width and height without a filter request
exact output dimensions. With a filter, the verifier checks the supplied
bounds and measures the result. The caller owns the decision to transcode:
ordinary import of an original, including a source already within the chosen
ceiling, is a file copy outside BBT.

- Use `--container matroska` (or `mkv`) and an `.mkv` output. Omit
  `--codec` or use `--codec copy`. Audio is copied in its existing codec,
  sample rate and channel layout. Supported subtitles and Matroska-compatible
  attachments are copied. Track language, title and disposition are retained,
  along with chapter timestamps and tags.
- Omit audio encode controls, `--audio-only`, `--frame-rate`, `--poster-artwork`
  and `--movflags`. The picture encoder must support the source pixel format.
  Omit `--pixel-format` to use the source format, or specify that same format.
  The existing video settings, such as `--video-bitrate`, still apply.
- For supported static HDR, use AV1 with the source pixel format. BBT keeps
  PQ or HLG signaling and verifies the retained color and available static
  mastering and content-light metadata. It does not tone-map. Encodes with
  Dolby Vision, dynamic HDR, in-band captions, rotated or interlaced picture
  information, alternate picture tracks, or attached picture video streams
  are rejected when those facts are detected. Encoder-private H.26x
  unregistered SEI can be omitted. BBT warns when it encounters it.
- The bundled muxer checks side-stream compatibility before the encode.
  Unsupported tracks, such as MP4 `mov_text` subtitles, cause an error with a
  diagnostic. BBT does not translate those subtitles or drop them to
  complete an encode.
- Inspection decodes the picture to check in-band metadata, including
  metadata that first appears later in the file. Keep the existing NDJSON
  phase and encode-progress handlers. A preservation refusal during
  inspection emits `operation_failed` with phase `probe`. A completed
  encode must also pass stream, chapter, frame-count, aspect-ratio, and
  color verification before promotion. `bbt verify` rechecks those
  expectations using the manifest even if the source has moved.
- Use a caller-owned staging directory. A process-group cancellation stops
  BBT and its encoder but abrupt termination can leave staging files.
  Remove the caller-owned directory after cancellation. BBT uses the
  existing size and modification-time source checks and does not hash media
  payloads for this verification.

## Probe JSON contract

`bbt probe` / `bbt --json probe` exposes measured video stream facts. Unknown
values remain `null`/absent; BBT does not invent codec defaults.

```json
{
  "media_type": "video",
  "container": "mov",
  "detected_container": "mp4",
  "duration_secs": 1.0,
  "video_streams": [
    {
      "codec": "h264",
      "profile": "High",
      "level": "30",
      "width": 320,
      "height": 240,
      "frame_rate": 25.0,
      "bitrate_kbps": 76,
      "pixel_format": "yuv420p",
      "bit_depth": 8,
      "sample_aspect_ratio": "1:1",
      "display_aspect_ratio": "4:3"
    }
  ],
  "audio_streams": [
    {
      "codec": "aac",
      "profile": "LC",
      "sample_rate_hz": 44100,
      "channels": 2,
      "bitrate_kbps": 61
    }
  ]
}
```

Existing audio facts, `detected_container`, legacy container compatibility, and
attached-artwork handling are preserved. Streams marked by ffprobe with
`disposition.attached_pic=1` are excluded from `video_streams`.

### Codec-specific profile and level representations

Profile and level strings are codec-specific and must not be compared across
codecs.

| Codec | Profile representation | Level representation |
| --- | --- | --- |
| H.264 / AVC | ffprobe names such as `Baseline`, `Constrained Baseline`, `Main`, `High` | Tenths of a level: `30` = 3.0, `13` = 1.3. `1b` is surfaced as `11` by the bundled toolchain. |
| MPEG-4 Part 2 | `Simple Profile`, etc. | Small integers: `1` = Level 1. These are **not** H.264 levels. |
| Other codecs | ffprobe profile string, when present | ffprobe level string, when present. No cross-codec numeric interpretation. |

A zero or negative ffprobe level (for example `0` or `-99`) means "not
signaled/unknown" and is exposed as absent.

AAC audio profiles are reported as ffprobe names (`LC`, `HE-AAC`, ...). BBT's
MP4 inspection maps AAC Audio Object Types to `LC`, `HE-AAC`, `HE-AACv2`,
`MAIN`, `LTP`, or `AOT-<n>`.

### Measurement provenance

- **Bit depth**: taken from `bits_per_raw_sample`, then `bits_per_sample`, when
  the value is a positive integer. Lossy/video codecs that do not expose an
  encoded depth remain unknown. BBT does not infer a depth for every pixel
  format.
- **Frame rate**: ffprobe `r_frame_rate`.
- **Sample/display aspect ratio**: the raw ffprobe ratios (`1:1`, `4:3`).
  `N/A` and degenerate ratios are exposed as unknown.
- **Video bitrate**: ffprobe stream `bit_rate`, converted to kbps. This is an
  observed stream/container average, not an encoder target and not a
  whole-file delivery ceiling.
- **Audio bitrate** uses the legacy `bitrate_kbps` projection. The optional
  `audio_bitrates` object carries scoped rates in bits per second with their
  provenance. See the [audio inspection contract](BBT-Audio-Inspection.md).

## Manifest contract

Measured video facts are recorded in each artifact record under
`verification_contract = "measured_v1"`:

```json
{
  "container": "mov",
  "detected_container": "mp4",
  "video_codec": "h264",
  "video_profile": "Constrained Baseline",
  "video_level": "30",
  "audio_codec": "aac",
  "audio_profile": "LC",
  "width": 320,
  "height": 240,
  "video_pixel_format": "yuv420p",
  "video_bit_depth": 8,
  "video_frame_rate": 25.0,
  "video_sample_aspect_ratio": "1:1",
  "video_display_aspect_ratio": "4:3",
  "video_bitrate_kbps": 76,
  "sample_rate_hz": 44100,
  "channels": 2,
  "bitrate_kbps": 61
}
```

The manifest records the actual measured artifact, not merely requested
encoder settings. Fields are optional for compatibility with older manifests.

`video_bitrate_kbps` and `bitrate_kbps` are informational measurements. A
requested nominal bitrate is **not** an exact measured-bitrate requirement.

## Verification semantics

`measured_v1` checks the following requested properties against measurements
from the staged artifact before publication:

| Requested property | Semantics |
| --- | --- |
| Container / extension | Exact normalized container family comparison. |
| Video codec | Exact codec identity with existing explicit aliases. |
| Video profile | Exact profile after explicit codec-specific alias normalization. |
| Video level | **Maximum constraint**: the measured level may be lower than or equal to the requested level, but not higher. Compared only within the same codec's level representation. |
| Dimensions | Exact when width/height are resolved and no custom video filter defines the output size. |
| Pixel format | Exact. |
| Frame rate | Exact within a small tolerance when a frame rate is resolved. |
| Audio codec | Exact identity with existing explicit aliases. |
| Audio profile | Exact when explicitly requested. AAC `aac_low`/`AAC-LC` normalizes to measured `LC`. |
| Audio sample rate | Exact. |
| Audio channels | Exact. |
| Audio bit depth | Exact when explicitly requested, under the existing integer-PCM rules. |
| Duration | Existing tolerance-based sanity check. |
| Priming | Existing zero-priming AAC-LC audiobook rule. |

If a requested fact cannot be measured, verification fails with a required
measurement error. Unknown facts never silently pass an explicit requirement.

### Profile aliases

- H.264 `baseline` and `constrained_baseline` are equivalent to measured
  `Constrained Baseline`. libx264 emits Constrained Baseline for the baseline
  profile.
- MPEG-4 Part 2 `simple`, `simple_profile`, `mpeg4_simple_profile`, and numeric
  `0` are equivalent to measured `Simple Profile`.
- Other profile names compare after case/separator normalization. There are no
  broad substring fallbacks.

### Standards compliance

Profile and level signaling is not a conformance proof. BBT verifies that the
measured output matches the requested technical shape; it does not claim that
the bitstream satisfies every requirement of a codec standard or a device
profile.

### Preservation guarantees

These existing guarantees are unchanged:

- verification happens on the staged output before publication;
- incompatible output is rejected;
- an existing destination is preserved when verification fails;
- `resume` validates carried-forward artifacts with the same contract as a
  fresh run;
- standalone `bbt verify <manifest>` uses the contract recorded in the
  manifest;
- audio `measured_v1` behavior is unchanged.

## Encoder argument translation

Callers request human-readable profiles. BBT translates them to the active
encoder's accepted arguments; downstream consumers do not need FFmpeg-specific
numeric mappings.

| Caller request | Codec | FFmpeg argument |
| --- | --- | --- |
| `baseline` / `constrained_baseline` | H.264 | `-profile:v:0 baseline` |
| `main`, `high`, `high10`, `high422`, `high444` | H.264 | corresponding profile name |
| `simple` / `simple_profile` / `simple profile` | MPEG-4 Part 2 | `-profile:v:0 0` |
| numeric MPEG-4 profile | MPEG-4 Part 2 | the numeric value |
| `aac_low` / `LC` / `AAC-LC` | AAC | `-profile:a aac_low` |
| `1.0` | MPEG-4 Part 2 level | `-level:v:0 1` |
| `3.0`, `30`, `3` | H.264 level | passed through; FFmpeg accepts these forms |

The bundled native MPEG-4 Part 2 encoder rejects the string `simple`; numeric
profile `0` produces Simple Profile. Existing hardware findings for H.264
Baseline/Main and WMV9 are not reopened by this contract.

## Limitations

- Bitrate is measured but not enforced exactly.
- Frame-rate verification uses ffprobe's nominal `r_frame_rate`; it is a sanity
  check, not a variable-frame-rate conformance analysis.
- Bit depth is only reported when the stream exposes it; absence is not an
  inferred value.
- Audio profile is exposed where the container/decoder metadata carries it
  (MP4 AAC, ffprobe-probed audio/video streams). Raw ADTS `.aac` has no
  container-level profile field in the current Symphonia path, so its profile
  remains unknown rather than being guessed.
- ASF artwork stored as ordinary `attached_pic=0` video remains classified as
  video, as documented in the audio validation limitations.
- Device compatibility policy is intentionally out of scope.
