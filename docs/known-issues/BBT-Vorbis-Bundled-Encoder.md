# Bundled Vorbis encoder discrepancy

**Status:** resolved in the 2026-12 toolchain remediation by runtime encoder
selection: BBT prefers `libvorbis` and falls back to FFmpeg's native `vorbis`
when the bundled build lacks `libvorbis`.

## Summary

BBT advertises Vorbis output, but the distributed macOS FFmpeg build does not
contain the `libvorbis` encoder. BBT maps the caller codec `vorbis` to FFmpeg
codec `vorbis`, and the bundled build fails with `Encoder not found`. A
Homebrew FFmpeg 8.0.1 installation with `libvorbis` succeeds.

This is separate from Slice 0 (test toolchain discipline) and Slice 1
(bit-depth conversion). No codec support or FFmpeg build configuration was
changed.

## Evidence

### BBT advertises Vorbis

`src/adapters/ffmpeg.rs` includes `vorbis` in
`supported_output_codecs()`, and `codec_to_ffmpeg()` maps it to `vorbis`.
`bbt check` therefore reports Vorbis as available because codec availability is
a static membership check (except for the runtime Xvid check).

### Toolchains differ

| Toolchain | Version | Vorbis encoder |
| --- | --- | --- |
| Homebrew | 8.0.1 | `libvorbis` present |
| macOS EmbeddedTools | 8.1 | no `libvorbis`; only experimental native `vorbis` |
| Installed BakBeat app | 8.1 | same as EmbeddedTools |

The bundled FFmpeg/ffprobe encoder, decoder, demuxer, and muxer lists are
otherwise identical between EmbeddedTools and the installed application bundle.

### Reproduction

Synthetic fixture only:

```bash
WORK="$(mktemp -d)"
ffmpeg -v error -y -f lavfi \
  -i "sine=frequency=440:sample_rate=44100:duration=1" \
  -ac 2 -c:a flac "$WORK/source.flac"

EMBEDDED_TOOLS="/Users/mbecker/Builder/Boulders/BakBeatMac/BakBeat/Boulders/EmbeddedTools"
BBT_FFMPEG_PATH="$EMBEDDED_TOOLS/ffmpeg" \
BBT_FFPROBE_PATH="$EMBEDDED_TOOLS/ffprobe" \
bbt --json transcode "$WORK/source.flac" \
  --no-skip --codec vorbis --container ogg --extension ogg \
  --output "$WORK/out" --output-file "$WORK/out/vorbis.ogg"
```

Observed result with EmbeddedTools:

```text
Error opening output file .../vorbis.ogg.
Error opening output files: Encoder not found
```

With Homebrew FFmpeg 8.0.1, the same BBT invocation succeeds and writes the Ogg
Vorbis artifact.

## Impact

- A caller requesting Vorbis can receive a capability check that says Vorbis is
  available, followed by an encode failure on the distributed toolchain.
- The existing integration suite has no Vorbis test, so this discrepancy is not
  detected by ordinary `cargo test`.
- Distribution validation currently validates the selected FFmpeg binary's
  identity, not every advertised codec mapping.

## Not addressed

- Do not add a new Vorbis implementation.
- Do not change the bundled FFmpeg configure line.
- Do not change BBT's advertised codec list without deciding the product
  contract.
- Do not treat Homebrew Vorbis success as distribution evidence.
