# Embedded lyrics inspection

BakBeatMac found that the bundled BBT preserved Unicode, line breaks and
LRC in ordinary MP3 lyrics, omitted synchronized ID3 lyrics, and surfaced
only one of several conflicting entries. The loss occurs before JSON
serialization. BBT builds the legacy `tags` property as a
`BTreeMap<String, String>`. The native probe inserts the first value for each
normalized tag key. The ffprobe route begins with tag dictionaries that
already have one value per key. Both behaviors remain available for existing
consumers.

| Reader examined | Finding and inspection change |
| --- | --- |
| Symphonia ID3v2 and pinned `id3` 1.14.0 | Symphonia maps USLT to a standard lyrics key and has no SYLT projection. The `id3` crate decodes USLT and SYLT, but inserts frames by matching language and descriptor, replacing conflicts. Its SYLT decoder also rejects UTF-8, UTF-16BE and ID3v2.4 content codes 7 and 8. The lyrics reader walks the stored frames and uses the existing crate per frame, including its handling of frame compression and unsynchronization. It reads SYLT's decoded payload directly to retain all encoding forms and raw timing and content codes. |
| DSF, DSDIFF, WAVE, AIFF and OMA | DSF's file header points to the ID3 tag outside the audio payload. DSDIFF already has bounded root and sound-property chunk readers, which now expose the lyrics in each ID3 chunk during inspection. WAVE and AIFF carry ID3 in chunks, and OMA uses the same framing with an EA3 signature. Legacy text, artwork, and chapter paths continue to use their existing readers. |
| FLAC and Ogg | Symphonia's native FLAC metadata revision preserves individual Vorbis comments and their key spelling. Its Ogg initial metadata queue loses logical stream identity and can omit metadata in a later link. The Ogg lyrics reader assembles comment packets by serial across page boundaries and visits chained headers. It seeks past audio payload once a stream's headers have been inspected. |
| ISO BMFF and QuickTime | Symphonia recognizes `©lyr` and freeform values, but the legacy map flattens repeats and the tag projection drops the stored locale. The lyrics reader walks movie and track metadata, preserving item keys, namespaces, locales, and repeated data values. |
| APE | The pinned Rust readers used by BBT lack an APE tag inventory. ffprobe may expose the lyrics value through a dictionary. The inspection reader collects stored text items and their separate NUL-delimited values, including an APE tag alongside ID3. |
| Other demuxers | The generic inspection route can carry recognized plain-text lyrics keys in ffprobe's container and stream tags. When a source-specific reader supplies lyrics, BBT uses those records instead of repeating flattened backend projections. |

The SYLT timestamps are unsigned 32-bit positions. ID3 format codes 1 and 2
use MPEG frames and milliseconds, respectively, measured from the start of
the file. The reader preserves a frame count even in a file where BBT lacks
an applicable MPEG clock. LRC remains the original text, including offset
directives, repeated time stamps and line endings. [ID3v2.4 frame specification](https://github.com/id3/ID3v2.4/blob/master/id3v2.4.0-frames.txt).
[APEv2 tag specification](https://wiki.hydrogenaudio.org/index.php?title=APEv2_specification).

## Verification

The disposable integration fixtures exercise both `bbt probe --json` and
`bbt inspect-audio` via the shared toolchain helper and Cargo-built
`CARGO_BIN_EXE_bbt`. The tests compare the entire source byte sequence after
each inspection command.

| Fixture | Verified public output |
| --- | --- |
| MP3 ID3v2.4 | The legacy LRC value remains available. Separate entries preserve same-language, same-descriptor USLT conflicts, French and Japanese descriptors, Unicode, CRLF and LF, LRC directives, TXXX text, and APE values alongside ID3 before ID3v1. |
| MP3 ID3v2.2/v2.3 | Legacy ULT and SLT IDs and their v2.3 equivalents, Latin-1 text, UTF-16 synchronized text, and original MPEG frame counts. |
| ID3 synchronized cues | Millisecond positions including zero, MPEG frame counts including the maximum unsigned value, original cue order and line breaks, and raw content codes including lyrics, chords and image URLs. |
| DSF and WAVE | Pointer-based DSF ID3 and RIFF ID3 chunks deliver identical text and synchronized entries. Untagged WAVE returns an empty array. |
| Native FLAC and Ogg Opus | Repeated fields, original key spelling, and original LRC. Chained Ogg streams retain independent identities and a comment packet spanning pages. |
| AAC in MP4 | Ordinary `©lyr`, multiple localized `data` values, freeform text, and a keyed QuickTime lyrics item coexist. |

Strict-mode fixtures used the staged macOS arm64 distribution tools under
`/Volumes/Data/Github/BakBeatTranscoder/dist`. Both
`/Volumes/Data/Github/BakBeatTranscoder/dist/ffmpeg` and
`/Volumes/Data/Github/BakBeatTranscoder/dist/ffprobe` report
`9.1-deckard-p10`. The strict helper was also given
`/Volumes/Data/Github/BakBeatTranscoder/dist/atracdenc` and
`/Volumes/Data/Github/BakBeatTranscoder/dist/atracdenc-aal`. AtracDEnc-AAL
reported `0.5.0`. The lyrics fixtures use FFmpeg and ffprobe.

```bash
dist="$PWD/dist"
BBT_DISTRIBUTION_VALIDATION=1 \
BBT_FFMPEG_PATH="$dist/ffmpeg" BBT_FFPROBE_PATH="$dist/ffprobe" \
BBT_ATRACDENC_PATH="$dist/atracdenc" BBT_ATRACDENC_AAL_PATH="$dist/atracdenc-aal" \
cargo test --locked --test embedded_lyrics -- --nocapture
```

## Remaining limits

- The inventory covers recognized embedded tag and frame mechanisms. It
  does not parse Lyrics3, proprietary or binary lyrics tags, ASF synchronized
  lyrics objects, or timed-text tracks and subtitle packets as lyrics.
  Backend-only dictionaries can still lose duplicates and language or
  namespace details.
- Malformed text and truncated frames may be unreadable. Encrypted or
  grouped ID3 frames remain unsupported by the pinned parser. Appended ID3
  discovery covers a footer at the end of the audio file or before ID3v1.
  RF64/BW64 discovery uses the standard `ds64` data size.
- MP4 support covers text values and retains numeric locale codes. Legacy
  `udta/©lyr` strings in encodings other than UTF-8 remain unsupported.
  The inspection does not interpret timed MP4 metadata tracks.
- This fixture matrix verifies the deployed macOS toolchain's inspection
  routes for the listed files. AIFF, DSDIFF and OMA use the documented ID3
  paths but were not part of the dedicated lyrics fixtures. Windows and
  Linux toolchains were not run for this investigation.
