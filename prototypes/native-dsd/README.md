# Standalone native DSD prototype

This executable is built separately from BBT. Use the repository checkout for
the build because the prototype imports BBT's existing DFF metadata reader.
The production crate, toolchain lock, capability listings and launchers have
no dependency on it.

Build with Rust 1.100.1 and the host's normal linker. The local Cargo lock pins
the encoder Git commit, `dsd2pcm` 0.3.1, and the remaining build dependencies.
The encoder and container libraries are MIT OR Apache-2.0. The prototype is
MPL-2.0 and launches the existing GPL Deckard executable in a child process.

```text
cargo build --locked --release --manifest-path prototypes/native-dsd/Cargo.toml
cargo test --locked --manifest-path prototypes/native-dsd/Cargo.toml
```

The debug and release binaries are under `prototypes/native-dsd/target`.
Supply an absolute `--ffmpeg` path or set `BBT_FFMPEG_PATH` to the existing
Deckard 9.1-deckard-p10 binary. Example:

```text
bbt-native-dsd-prototype SOURCE.dsf DESTINATION.dff --max-rate 64 --ffmpeg PATH
```

`--max-rate` sets the ceiling for the 44.1 kHz DSD family. A source at or
below that ceiling reports `passthrough` and creates no output. A source
above it is decoded one way through the multibit pipe, re-modulated at
the ceiling and written as raw DSD in the specified container. The source
is read-only and existing destinations are refused. The output directory
must already exist. Output is staged on that filesystem and independently
reopened for rate, count and channel verification before publication.

Both containers support known mono, stereo, 5.0 and 5.1 source layouts.
The prototype accepts uncompressed DFF. DSF writes the floor of the exact
bit-rate ratio. DFF stores a whole byte per channel and fills any trailing
bits with the DSD idle pattern, adding up to seven bits. A DSF ID3 tag is
validated and copied verbatim, including to DFF. For DFF sources the
prototype serializes BBT's resolved text, its selected cover and chapters
into ID3. Native DFF editing/mastering chunks and arbitrary DFF ID3 frames
are outside that mapping.

The first streaming pass measures the peak after the same FIR interpolation
used by the encoder. The second streaming pass applies one gain to the
entire track, capped at original recording level and reduced only as needed
to stay below the configured modulator bound. Both passes use bounded blocks,
with no intermediate PCM file. Their decoded PCM hashes must match.
`--gain-db` provides an optional lower ceiling on the encoder dial.
+6.020599913279624 dB on that dial corresponds to unity at the recording
reference. There is no album-wide adjustment.

Successful conversions emit JSON with DSP settings, recording-relative
gain, peak and pass timings, logical and stored sample counts, and
per-channel overload counters. Limiting, a state clip, or a reset
discards the staged output. The separate `screen_modulator_bounds`
example can probe stronger inputs and discards all generated bits.
Use `--help` for the filter, dither and modulator options.
The prototype uses read-only access, a destination-local temporary file,
no-overwrite publication and a length/mtime check. Keep the source path
stable during the conversion.

The [investigation report](../../docs/DSD-Downconversion-Investigation.md)
contains the experiment commands, settings comparison, and platform and
player-verification status.
