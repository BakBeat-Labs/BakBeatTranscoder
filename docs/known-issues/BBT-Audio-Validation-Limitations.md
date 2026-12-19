# Audio validation limitations

These are intentional boundaries of the current BBT audio preparation and
verification scope. They are not device policy; consuming applications decide
whether a given artifact is acceptable for a device.

## ATRAC verification is existence-only

ATRAC `.aea`/`.oma` artifacts are not probeable by BBT's current probers. Their
records use:

```json
"verification_scope": "existence_only"
```

Verification checks existence and nonzero size only. BBT does not claim that
ATRAC codec, sample rate, channels, or duration were verified.

## Bitrate is informational

Measured bitrate is recorded where available but is not compared during
verification. BBT does not enforce nominal encoder targets, whole-file size
estimates, or device delivery ceilings.

Device maximum-bitrate policy belongs to the consuming application.

## 32-bit FLAC and ALAC are unsupported

The bundled FFmpeg evidence supports:

- FLAC: 16 or 24-bit
- ALAC: 16 or 24-bit

Explicit 32-bit FLAC/ALAC requests are rejected. BBT does not silently clamp
32-bit requests to 24-bit output.

Integer PCM depths are tied to the explicitly selected PCM codec:

- `pcm_s16le`: 16
- `pcm_s24le`: 24
- `pcm_s32le`: 32
- `wav` alias: 16

## Dithering and precision

BBT does not add a new dithering policy. Existing FFmpeg/toolchain behavior is
preserved.

- Reducing bit depth is not mathematically lossless.
- Increasing encoded bit depth does not restore previously discarded precision.

## ASF/WMA artwork classification

Attached pictures are excluded from ordinary video streams when ffprobe marks
them with `disposition.attached_pic=1`.

Some ASF muxers store cover images as ordinary video streams with
`attached_pic=0`. Those streams are classified as video. Deeper ASF artwork
parsing is not implemented.

## Legacy manifests use legacy verification

Manifests without an explicit `verification_contract` marker retain the older,
weaker verification contract. Newly generated/resumed manifests use
`measured_v1`.

Legacy verification does not newly enforce codec, sample rate, channels,
detected container, or bit depth.

## Video verification

Measured video properties and their verification semantics are documented in
[BBT-Video-Inspection-and-Verification](../contracts/BBT-Video-Inspection-and-Verification.md).

Video audio properties are verified when an audio stream is present. Existing
video mappings use optional audio (`0:a:0?`), so a video with no audio stream is
not required to have one.

Video dimensions are checked when no video filter defines the output size.
When a frame rate is resolved, it is checked with a small tolerance. Pixel
format, video profile, and video level are verified when requested; level is a
maximum constraint within the same codec's level representation. Video bitrate
is measured but remains informational.

## bbt-only builds

A single-unit build (`scripts/build.sh --unit bbt`) stages no FFmpeg, ffprobe,
or atracdenc, so it does not run distribution-toolchain validation. Use the
full `scripts/build.sh` when companion-toolchain validation is required.

See also: [Bundled Vorbis encoder discrepancy](BBT-Vorbis-Bundled-Encoder.md).
