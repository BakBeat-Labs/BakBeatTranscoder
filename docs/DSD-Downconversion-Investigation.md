# Native DSD downconversion investigation

December 28, 2026 · BBT baseline `6fc6ee8` · Windows x86-64 development evidence

## Decision

All six requested rate reductions are feasible as genuine 1-bit output. BBT's existing Deckard decoder and a separately built Rust encoder produced both DSF and DFF from both raw input formats at every requested rate. A streaming trial used BBT's existing decoder and the Rust C API to produce DSF from a full DSD512 track with bounded working memory and no PCM file.

For a follow-up prototype, keep Deckard as the decoder and test a separate, pinned encoder helper with a streaming multibit input and seekable DSF and DFF output. This keeps FFmpeg outside the BBT process and lets the encoder use its own Rust toolchain. Start with DSF for device testing. The DFF container path is also technically viable and needs its own metadata and compatibility tests. Require a quality comparison before selecting a modulator or shipping a preset. Results at DSD64 and some DSD128 settings varied substantially with source, gain, and dither. The companion FFmpeg integration works in a scratch Windows build, but needs a Deckard port, supports DSF output only, and lacks a route for attached pictures.

This change contains research documentation and standalone experiment scripts. Production code, dependencies, toolchain pins, releases, BakBeat, and BakBeat Sync were outside the experiment.

## BBT today

- [Cargo.toml](../Cargo.toml) declares MPL-2.0 and Rust 1.75. Symphonia handles ordinary audio inspection, and BBT has an `id3` dependency. DSD inspection is a special path. [probe.rs](../src/probe.rs) recognizes DSF and DSDIFF by file signature and obtains the stream geometry through ffprobe. It converts FFmpeg's packed-byte rate to bits per second. Raw DSDIFF payload geometry and DST frame timing can refine duration. The reported DSD bit rates are 2,822,400, 5,644,800, 11,289,600, and 22,579,200 Hz for DSD64 through DSD512.
- [planner.rs](../src/planner.rs) accepts DSD sources for FLAC, ALAC, WAV, MP3, and supported AAC containers. The DSD branch explicitly enumerates its output pairs. There is no native DSD target in that list. [audio_capabilities.rs](../src/audio_capabilities.rs) advertises DSD inspection and decode based on installed demuxers and decoders.
- [adapters/ffmpeg.rs](../src/adapters/ffmpeg.rs) explicitly selects the input DSD decoder and treats decode errors as fatal. The current PCM route uses the decoder's float output, an SWR filter with a 128-tap setting and transition capped at 24 kHz, layout-aware rematrixing, and triangular dither for integer output. Native DSD would need its own encode settings, lifetime management, and verification. FFmpeg has decoders for both planar DSF bit orders, raw MSB-first DFF, and supported DST modes in DFF. The current DST decoder is limited to six channels. Its decode support is distinct from DST encoding.
- [dsdiff.rs](../src/dsdiff.rs) resolves native `DIIN` text, `PROP/SND` and root ID3, cover images, and chapters. ID3 overrides native fields and root ID3 overrides property ID3 per field. [audio_io.rs](../src/audio_io.rs) uses this authority for DFF artwork extraction. For DSF the existing inspection and PCM route obtain recognized tags and image streams through FFmpeg. [BBT's inspection contract](contracts/BBT-DSD-Inspection.md) and [conversion contract](contracts/BBT-DSD-Conversion.md) describe the existing behavior.
- [executor.rs](../src/executor.rs) stages on the destination filesystem and verifies the artifact before rename. Reuse this mechanism. Add DSD header and payload validation and explicit file identity checks for hard links, symlinks, and same-path outputs before planning and publishing.
- [toolchain.lock.json](../toolchain/toolchain.lock.json) covers macOS arm64, Linux x86-64, and Windows x86-64. It pins Deckard p10 to `0b1db714fc2f9ac0d2ee1a1db7097adb68eaa91b`. The full bundle is GPL-3.0-or-later and ships FFmpeg/ffprobe as separate executables. The published toolchain must pass the locked component, architecture, linkage, capability, and license checks and ship lock-derived notices and corresponding source. BBT also uses published pinned binaries where the platform recipe allows it. A DSD feature must preserve these distribution properties across all three platforms. [Toolchain verification](../scripts/toolchain/verify_toolchain.py), [source offer](../SOURCE-OFFER.md), and [build instructions](../README.md)

## Candidates examined

| Candidate | Verified behavior | Build and distribution implications |
| --- | --- | --- |
| **Pinned BBT Deckard p10** | DSF and raw DFF at every tested source rate decoded. The four existing BBT DSD tests passed, including their synthetic DST fixture and multichannel and metadata cases. The selected binary exposes DSF and IFF demuxers, four DSD decoders, and DST. Its encoder and muxer lists lack a PCM-to-DSD modulator and DSF/DFF muxers. | Already bundled. Preserve the existing feature set and binary resolution. |
| **`dsd-upsample-rs`** | Built the CLI and C API from `4a11f18ec509ea4e3303bd225ddbbcada47b81c8` (0.4.2 development revision). Direct DSD256 → DSD128 succeeded in all four raw container combinations. The direct input path refuses DSD512 and requires PCM input for DSD64 output. PCM at 352.8 kHz supplied through WAV produced all three desired targets in both containers. The C API accepted planar doubles and delivered packed DSD in streaming callbacks. | MIT OR Apache-2.0. Core manifest declares Rust 1.83. The investigated lock's CLI/Clap declares 1.85, and the actual build used 1.100.1. The source includes CI for Linux x86-64 and arm64, macOS arm64, and Windows x64. Only MSVC x64 was built here. Packaging the encoder separately avoids raising the declared BBT MSRV. Pin the candidate, its resolved dependencies and build tooling before any release. |
| **`ffmpeg-dsf` companion** | Built all three patches from `ebdc93562c506777378c0de68bc69cfd530d12b9` on upstream FFmpeg `05c674c9132eb13e65e3fb6e9b4cf1cad1219fd5`, with the exact 0.1.0 library commit from its CI, `aa033c70097b67e4f09dbe30de66dbc6a4b26620`. The encoder takes eight PCM input rates in the 44.1/48 kHz families, planar doubles, and up to six channels. It outputs DSD64/128/256. The independent DSF muxer accepts the four packed DSD codecs and writes seekable LSB-first DSF. Twelve raw input-rate/format combinations ran through its DSF output. There is no DFF muxer in the patch set. | Patches are LGPL-2.1-or-later, encoder library MIT OR Apache-2.0, and project prose CC BY 4.0. Linux CI uses a C compiler, GNU make, pkg-config and Cargo. Its supplied `.pc` file is Linux/static-specific. The Windows proof used MSVC, Git Bash, GNU make, pkgconf and the Rust DLL plus MSVC import library. The patches fail a clean apply against Deckard p10. The muxer conflicts in the changelog, libavformat Makefile and version header. The encoder patch also conflicts in configure and codec registration, among other files. A Windows build against upstream does not validate a Deckard release on any platform. |
| **SoX lineage** | Måns Rullgård's `mansr/sox` source at `0be259eaa9ce3f3fa587a3ef0cf2c0b9c73167a2` contains both DSF and raw DFF readers and writers, the `rate` resampler and `sdm` modulator with single-path and trellis settings. The maintained SoX_ng source at `48b7eee22192aec68ba22fd489e0176801d7bfd4` also has both handlers and `sdm`. Its Windows CLI read DSD512 and wrote DSF and DFF at the three target rates. The DFF reader handles uncompressed DSD. | The SoX_ng CLI is distributed under GPLv2 per its COPYING file. The modulator source carries LGPL-2.1-or-later. Use the CLI as a separate benchmarking tool and review the exact component licenses before considering distribution. SoX_ng documents Autotools and CMake ≥4 with a C toolchain. Built here with CMake 4.4.4, Ninja and MSVC without optional codec libraries. |

The older FFmpeg `dsd_msbf` encoder in the companion's upstream base wraps already modulated bytes. Changing packet timestamps, reinterpreting a sample-rate header, taking every second/eighth bit, stream copying, and DoP cannot perform sample-rate conversion. FFmpeg upstream also exposes `AV_SAMPLE_FMT_DSD` in the experimental base. With `-request_sample_fmt dsd`, SWR decoded the raw DSD before the PCM encoder input, and the resulting DSD512 → DSD64 DSF was byte-identical to the default decoder path on one fixture. Future FFmpeg upgrades should track this interface because that upstream build emitted a deprecation warning for DSD-to-PCM inside the decoder.

Sources for the candidate claims are the [pinned Rust implementation](https://github.com/dsd-toolbox/dsd-upsample-rs/tree/4a11f18ec509ea4e3303bd225ddbbcada47b81c8), [pinned companion patch set and CI](https://github.com/dsd-toolbox/ffmpeg-dsf/tree/ebdc93562c506777378c0de68bc69cfd530d12b9), [SoX source](https://github.com/mansr/sox/tree/0be259eaa9ce3f3fa587a3ef0cf2c0b9c73167a2), and [SoX_ng source](https://codeberg.org/sox_ng/sox_ng/src/commit/48b7eee22192aec68ba22fd489e0176801d7bfd4).

## Rate, container, duration, and channel results

The fixtures were original signals at 352,800 Hz, stored as doubles in a WAV of 705,601 frames. The left channel used 1 kHz plus a 60 kHz probe and the right used 17 kHz. The first 0.75 s contain those signals, followed by silence to 1.25 s and a louder 1 kHz burst on the left. The candidate encoded the source fixtures at −6 dB. Each fixture received an ID3 title and a one-pixel APIC. The bridge decoded through BBT's p10 FFmpeg, applied the filter below, then fed the Rust CLI at nominal 0 dB gain without dither. The patched FFmpeg comparison used the same explicit filter and nominal gain.

| Reduction | Direct Rust CLI, DSF and DFF | Deckard → filtered WAV → Rust CLI, all four container pairs | Patched FFmpeg, either input → DSF | SoX_ng, all four pairs |
| --- | --- | --- | --- | --- |
| 128 → 64 | Rejected. PCM required for DSD64 | Pass | Pass | Pass with tail loss |
| 256 → 64 | Rejected. PCM required for DSD64 | Pass | Pass | Pass with tail loss |
| 256 → 128 | Pass | Pass | Pass | Pass with tail loss |
| 512 → 64 | Rejected. DSD512 input unsupported | Pass | Pass | Pass with tail loss |
| 512 → 128 | Rejected. DSD512 input unsupported | Pass | Pass | Pass with tail loss |
| 512 → 256 | Rejected. DSD512 input unsupported | Pass | Pass | Pass with tail loss |

The 24 bridge outputs passed packed-format checks. DSF had LSB-first DSD in padded 4,096-byte channel blocks. DFF had an uncompressed `DSD ` payload with MSB-first byte-interleaved channels. ffprobe independently reported `dsd_lsbf_planar` or `dsd_msbf`, with the correct byte rate and stereo channel count. All 24 had a header sample count equal to the source count times target/source for these divisible lengths. The 12 patched outputs also had zero count error for these fixtures. Independent stereo markers stayed in their expected channels.

SoX_ng wrote valid packed DSF and DFF for the same 24 combinations. The chosen 88.2 kHz intermediate stage lost the extra fraction of one intermediate frame at the tail in the synthetic run. The output count was short by 8, 16, or 32 bits per channel at DSD64, DSD128, or DSD256 respectively (2.83 µs in each case). The full-length music test, whose duration maps exactly to the intermediate frame grid, had zero sample-count error.

Three 0.2-second DFF DST predictor fixtures, declared at DSD128, DSD256 and DSD512, also decoded through p10 and returned exactly 564,480 bits per channel as DSD64 DSF. They exercise the alternating-bit fixture's specific compressed-frame mode and timing. General DST input requires representative compressed material and separate validation.

The patched FFmpeg 5.1 fixture came through DSD256 → DSD128 as DSF channel type 7. All six independently marked channels were in order, including 61 Hz in LFE. The smallest assigned-to-unassigned marker separation was about 41 dB with half-second windows and off-bin markers. This experiment checks channel identity. The stereo matrix does not establish every DSF/DFF multichannel mapping. In particular, the companion corrects DSF channel type 5 to 3.1. A future helper must preserve known speaker IDs and reject ambiguous sources instead of inferring an unsupported layout from channel count.

Changing the DSD512 DSF's sample count to 45,158,459 yielded 5,644,808 bits at DSD64 in the patched route, one bit over the floor of the exact ratio. FFmpeg's DSF demuxer discards partial input bytes and the companion muxer derives the output count from bytes. A DFF raw audio chunk also describes whole bytes per channel. The Rust streaming API can report exact logical output bits and mark a partial final byte, but the bridge also needs the original count and explicit rate rounding when FFmpeg is the reader. Carry the exact DSF count into planning and verification. Decide whether DFF pads or truncates up to seven bits and verify the chosen rule independently of chunk-alignment padding. Use integer counts, not the rounded duration displayed by ffprobe. [Sony DSF specification](https://dsd-guide.com/sites/default/files/white-papers/DSFFileFormatSpec_E.pdf), [Philips DSDIFF specification](https://www.sonicstudio.com/pdf/dsd/DSDIFF_1.5_Spec.pdf)

## Filtering, noise, and stability

The one-bit source was decoded/decimated to a multibit signal, low-pass filtered, and reconstructed on the target bit clock with sigma-delta feedback. The filter suppresses source ultrasonic content before it can alias or drive the lower-rate modulator. The remodulation generates new shaped noise above the audio band. A decoder's native float stage limits precision even when downstream processing and transport use 64-bit doubles. The observed p10 and patched paths both produced about −32.94 dBFS at 1 kHz and −31.19 dBFS at 17 kHz, a 6.02 dB drop from the fixture. The Rust PCM front end scales full-scale PCM to 50% DSD modulation before applying the gain option. The direct DSD256 → DSD128 path with gain 0 preserved the measured source level. Calibrate level and reserve true-peak margin before choosing a gain.

On one DSD512 fixture, the 60 kHz line fell from −32.02 dBFS at the source to −155.98 dBFS in the filtered floating intermediate. Its reappearance in the DSD64 band comes from the remodulation stage on this fixture. A separate DSD512 test signal with a 351.8 kHz tone measured the 1 kHz alias after decimation to 352.8 kHz. A one-tap SWR control allowed a −14.63 dBFS line, and the experiment's 192-tap configuration put that bin at −138.53 dBFS. This measures rejection for one tone and alias frequency.

The table uses the left DSF-to-DSF bridge channel, 0.125–0.625 s, with rectangular FFT bins. SINAD is the 1 kHz bin power divided by remaining power from 20 Hz to 20 kHz in the same window. Band values are integrated dBFS referenced to unit mean-square in the unpacked ±1 bitstream. The 50–100 kHz column includes tonal energy within that band. Silence is 0.8–1.0 s in the 20 Hz–20 kHz band. Values characterize these signals and settings.

| Conversion | 1 kHz SINAD, dB | 20–50 kHz, dBFS | 50–100 kHz, dBFS | Silence, dBFS |
| --- | ---: | ---: | ---: | ---: |
| 128 → 64 | 69.66 | −55.84 | −34.73 | −93.73 |
| 256 → 64 | 71.11 | −55.56 | −33.50 | −91.55 |
| 256 → 128 | 44.02 | −77.96 | −53.99 | −75.98 |
| 512 → 64 | 65.82 | −55.76 | −34.42 | −68.92 |
| 512 → 128 | 96.19 | −96.37 | −54.08 | −115.50 |
| 512 → 256 | 115.73 | −134.33 | −94.80 | −135.61 |
| 256 → 128, direct Rust | 82.11 | −94.83 | −54.16 | −116.43 |

Patched FFmpeg with Rust 0.1.0 ranged from 37.82 to 64.07 dB SINAD on the three DSF → DSD64 fixtures, with about −34 dBFS in the 50–100 kHz band. It varied at DSD128 as well. The newer Rust build's default CRFB is order six with audio-band noise-shaping zeros and nominal 0.51 input bound. With +6.02 dB gain compensation, the DSD128 source reached 84.07 dB without dither and the DSD512 source reached 78.35 dB with TPDF dither. Dither at gain 0 produced about 38 dB in two DSD64 trials. These results show why modulator and operating-level choices need to be tested together. Published isolated-tone SINAD figures do not predict the downconversion of already modulated input.

On the DSD512 → DSD64 fixture at +6.02 dB without dither, CRFB orders five through eight measured 90.67, 76.62, 44.00, and 75.45 dB SINAD. The optional DSD64-only order-seven H∞ 1.44 variant measured 92.49 dB with −29.14 dBFS in the 50–100 kHz band, versus −35.10 dBFS for order five. A higher SINAD alone can trade off against ultrasonic energy. The variant was tested on the ordinary fixture and was not qualified under overload.

SoX_ng, using a very-high-quality 88.2 kHz multibit stage and `sdm-6`, scored 66.54, 70.54, and 69.20 dB SINAD on DSF → DSF at DSD64 from the three source rates. Its DSD512 → DSD128 result was 85.87 dB SINAD, with −68.42 dBFS in the 50–100 kHz band. This is a useful independent baseline for the instability across source/target combinations in the Rust results. The SoX_ng filter and modulator are different, so the comparison does not isolate either component.

In a separate four-second stereo stress test, a ±2.4 PCM sine for one second was followed by a second of silence and two seconds of a quiet tone. At gain 0, the default hard clip at the modulator input limited 4,068,000 samples across both channels (18.02% of the entire file). The hold-style `hard` setting limited 4,397,516 (19.48%), and `soft` limited 4,068,000 (18.02%). All three returned zero internal state clips and resets. During the driven segment, nonfundamental 20 Hz–20 kHz power measured −18.44 dBFS for `clip`, −19.05 dBFS for `hard`, and −110.38 dBFS for `soft` in a steady-state window. At −8 dB gain the default bounded path had zero limited samples and −108.65 dBFS of nonfundamental energy in that window. Zero state clips and resets therefore cannot substitute for monitoring the separate input limiting counter. The whole music route at −6 dB reported zero for all counters in six runs. These tests do not establish stability over all material, transparency, or compatibility with a DAC's analog low-pass filter.

Before selecting defaults, measure on independent long sources and reference encoders, grade passband and stopband over frequency, and test sweeps, impulses, near-full-scale multitone, intersample peaks, DC, long silence, pathological idle patterns, burst recovery, and channel isolation. Measure audio-band harmonics and noise, ultrasonic RMS and peaks, and latency/time alignment. Compare level-matched decoded outputs and listen on target hardware after selecting suitable noise limits. [AES paper on DSD signal processing](https://aes.org/publications/elibrary/elibrary-page/?id=9902)

## Real-track and streaming results

Source material was track 02 from the supplied local NativeDSD Music Starter Pack (NDSD017), in stereo DSD128, DSD256 and DSD512. The pack had 28 DSFs at DSD64 through DSD512 and no DFF. The three source editions have different exact durations. Every full run used the same-rate edition as its own duration reference. The source files were read in place and hashes matched before and after. No source or derivative audio is included here.

| Source | Source duration | Decode to f64 WAV | Encode to DSD64 | Encode to DSD128 | Encode to DSD256 |
| --- | ---: | ---: | ---: | ---: | ---: |
| DSD128 | 77.720 s | 2.216 s | 1.559 s | — | — |
| DSD256 | 77.840 s | 4.105 s | 1.552 s | 3.081 s | — |
| DSD512 | 77.840 s | 16.461 s | 1.659 s | 3.727 s | 6.530 s |

These are elapsed times on a Ryzen 9 9900X with the source on a mapped drive and scratch files on local disk. Each selected output was native DSF stereo, and all six sample counts matched the exact ratio. The WAV bridge used approximately 419 MiB of temporary multibit audio per track at 352.8 kHz stereo. It establishes a baseline for quality and compatibility. Use a pipe or an in-process FFmpeg filter graph for a bounded production pipeline.

The separate-process proof took raw f64le over a backpressured pipe in 4,096-frame chunks. The helper deinterleaved each chunk, called the 0.4.2 C API, packed one-bit frames into DSF blocks, and finalized its seekable output. Five seconds of DSD512 → DSD64 took 1.14 s (4.39× real time), with 12.2 MiB peak working set for p10 and 52.6 MiB for the Python/NumPy/DLL process. The full 77.84-second run took 16.366 s (4.76×), with 12.3 MiB and 67.7 MiB respectively. It wrote exactly 219,695,616 bits per channel, retained the 220,947-byte ID3 block, and reported zero limiting, state clips, and resets on both channels. No intermediate WAV was created. These process peaks include framework and probe overhead and are measured evidence on one host. They do not predict the memory of a compiled helper or concurrency limits on small devices.

For a waveform check, the source and streamed DSD64 output were independently decoded by p10 to 88.2 kHz f64 with a nominal 20 kHz cutoff. On seconds 1–7, after fitting a fractional delay and one linear gain per channel, the RMS difference relative to the reference was −84.61 dB left and −84.95 dB right. The fit needed +12.02 dB of gain and −1.266 intermediate frames of shift (about 14.35 µs) on both channels. The gain reflects the encoder's 0.5 PCM scale and the chosen −6 dB setting. The decoded residual measures one reference and audio-band filter. It does not address ultrasonic energy or volume preservation in a player.

The companion FFmpeg build also streamed to a seekable DSF with no intermediate storage. Synthetic runs used 12–18 MiB peak working set and took 0.96–4.01 seconds for the two-second fixtures. The five-second and full DSD512 → DSD64 runs took 8.795 s and 136.697 s, respectively, at roughly 0.57× real time and 11.9 and 13.6 MiB peak working set. Both sample counts matched the expected duration. This small build disabled x86 assembly and differs from p10 in configure and code revision. Timings are development measurements and do not isolate the cost of the patch or predict a distributed build. Nonseekable DSF output needs header sizes in advance or a managed finalization step. A seekable staging file avoids that limitation.

SoX_ng streamed the full DSD512 → DSD64 track in 152.241 s (0.51× real time) at 180.4 MiB peak working set in the minimal MSVC build. It serves as an independent encoder reference. The measured separate p10/Rust pipe was faster and provided modulation telemetry and a path to preserve artwork.

## Metadata and artwork

| Path | Observed result |
| --- | --- |
| Current BBT DFF inspection and conversion to PCM | Existing tests resolve root and property ID3, native tags, APIC extraction, and conversion through the same metadata authority. |
| Direct Rust 256 → 128 | DSF → DSF preserved the synthetic ID3 tag byte for byte, including APIC. The tagged DFF → DSF and either DFF output omitted the tag. The CLI `--tag` option writes a new DSF text tag and replaces the source tag. |
| Float WAV + Rust CLI | All 24 outputs lacked the synthetic ID3 tag. All six music outputs lacked the source tags/artwork. The float bridge is an audio transport and needs a separate metadata path. |
| SoX_ng | The minimal build omitted the synthetic ID3 blocks and wrote the full track without a DSF metadata block. Optional ID3 support was outside this build. |
| Patched FFmpeg → DSF | The audio-only map preserved the synthetic DSF title, without APIC. The DFF ID3 fixture did not supply a title to the output. The patch's muxer requires exactly one stream and writes global ID3 text and chapters. Mapping the real sample's attached JPEG with `-c:v copy` failed at the muxer, which explicitly rejected the video stream. |
| Deckard pipe → Rust C API → staged DSF | Reattaching the original DSF tag retained all 220,947 bytes verbatim. The p10 ffprobe saw the resulting 1620×1620 JPEG as an attached picture. The helper sets the DSF metadata pointer and file size after audio block finalization. BBT needs an explicit preservation policy and post-write verification for this step. |

Use BBT's existing metadata policies and DFF reader. For DSF → DSF, copy a validated, bounded original ID3 block when policy calls for complete preservation and no fields need editing. Where the policy filters metadata or the output container changes, construct a validated ID3 tag with the selected text, chapters and original cover bytes. DFF requires an explicit ID3 chunk writer and reader/player interoperability fixtures. Preserve standard native text where required, regenerate size/offset fields, and translate understood markers by presentation time. Never transplant original offset tables, compressed-frame indexes, audio data chunks, or blindly rewrite unknown chunks. Verify the final artwork bytes and representative complex ID3 fields after muxing. The proof covered an APIC block and tag length. It did not establish full round-tripping of all DFF native metadata or markers.

## Proposed next phase, pending approval

1. Model the destination's explicit supported DSD rates, sample-rate family, file container and permitted speaker layout. For a source the destination supports, return a pass-through decision before graph construction or any encoder invocation. For an unsupported high rate choose the highest explicitly supported lower rate in the same family. If there is no valid lower rate, return an unsupported result. Treat a container-only mismatch as a separate policy decision. Never silently substitute PCM, DoP, upsampling, or a downmix.
2. Prototype a bounded, supervised pipe from the currently locked FFmpeg to an isolated helper, with explicit layout/channel order and a fixed 64-bit floating transport. Keep gain and low-pass choices visible and benchmark 88.2, 176.4 and 352.8 kHz intermediate rates and per-target filter choices. For output writers evaluate the already available Rust DSF and DFF implementations. Expose per-channel limiting, clip/reset counts and exact output bits. Cap buffering, cancellation time, and error reporting. Propagate failures from either process and discard incomplete output. Use no-overwrite, verified distinct file identity, and destination-local staging.
3. Make platform packaging an acceptance criterion. Build and test Windows x86-64, Linux x86-64, and macOS arm64 from locked sources. Include helper version, architecture, new dependencies, licenses and complete source in the existing release audit. Repeat BBT's distribution suite using all four explicit tools and verify binary loading and packaging on clean systems. Define numeric quality and duration limits with fixture cases for each target, byte order, odd tails, padding, truncation, long tracks, DST modes when claimed, and 1–6-channel geometry. Confirm playback and artwork behavior for each supported target device. Keep the older FFmpeg patch path as a comparator until it meets the same gates.

## Reproduce

Tools used on this host:

- `C:\GitHub\BakBeatTranscoder\ffmpeg-dist\ffmpeg.exe` and sibling `ffprobe.exe`, both 9.1-deckard-p10, from the local Windows bundle output. SHA-256 was `CAAA18E3F04DE8BE69E1BD2C088D795DC90A0B608D2413DF2C39414F58FEE5AF` and `0749853E5A66A46430842389513A12E9494DB203C584DABF301EB72052AEC7F1`, respectively. The targeted BBT test ran through its normal Cargo-built test helper in development mode. ATRAC tools were unused.
- `target/native-dsd-research/dsd-upsample-rs/target/release/dsd-upsample.exe` and `dsd_upsample.dll` from the Rust 0.4.2 revision above. Rust `1.100.1`, `x86_64-pc-windows-msvc`.
- `target/native-dsd-research/ffmpeg/ffmpeg.exe` and sibling `ffprobe.exe`, versions `git-2026-11-23-05c674c`, built from the patched upstream tree with MSVC `19.52.37032`. These are scratch binaries.
- `target/native-dsd-research/sox-ng-ninja/sox_ng.exe`, reported version 14.9.0, from the pinned SoX_ng tree. In the scratch checkout, set the optional `LCONF_lib*Directory` entries in `cmake-buildsetup/LocalSettings.cmake` to empty as documented. Under MSVC's developer environment, run `cmake -S sox-ng/cmake-buildsetup -B sox-ng-ninja -G Ninja -DCMAKE_BUILD_TYPE=Release -Ddisable_symlinks=ON` followed by `cmake --build sox-ng-ninja --parallel 12 --target SoX`.
- Python 3.10 with NumPy 2.2.6 and SciPy 1.15.3 for fixtures, verification and measurements. No Python packages are BBT dependencies.

From the BBT repository, install the Python packages into a separate environment and check out the pinned candidate revisions in a scratch directory. Build the Rust workspace with `cargo build --locked --release --workspace`. The [companion's CI workflow](https://github.com/dsd-toolbox/ffmpeg-dsf/blob/ebdc93562c506777378c0de68bc69cfd530d12b9/.github/workflows/ci.yml) is the Linux build recipe for the three patches and exact Rust pin. The Windows experiment used the two crates `dsd-upsample-capi` and `dsd-upsample-cli` at that same pin and this equivalent minimal FFmpeg configure invocation under MSVC's developer environment:

```bash
./configure --toolchain=msvc --target-os=win64 --arch=x86_64 \
  --disable-everything --disable-doc --disable-x86asm --disable-network \
  --enable-libdsdupsample --enable-ffmpeg --enable-ffprobe \
  --enable-encoder=libdsdupsample,dsd_msbf,pcm_f64le,mjpeg \
  --enable-decoder=dsd_msbf,dsd_lsbf,dsd_msbf_planar,dsd_lsbf_planar,dst,pcm_f64le,pcm_s16le,mjpeg,png \
  --enable-muxer=dsf,wav,null --enable-demuxer=dsf,iff,wav \
  --enable-protocol=file,pipe --enable-filter=aresample,aformat,anull,atrim
make -j12 ffmpeg.exe ffprobe.exe
```

For that build, set `PKG_CONFIG_PATH` to a scratch `dsd_upsample.pc` with `Version: 0.1.0`, `Cflags: -I<absolute path to pinned crates/dsd-upsample-capi/include>`, and `Libs: <absolute path to dsd_upsample.dll.lib>`. The lab copied the import library to `import-dsd.lib` and specified that path. Use forward slashes for MSVC paths in the `.pc` file. Put the corresponding DLL beside the FFmpeg binaries. The minimal configure did not have the dependency for the PNG decoder. DSF text/artwork behavior was evaluated using the input attachment flag, raw ID3 bytes, and the muxer's single-stream source check.

Run the [research scripts](experiments/native-dsd) with absolute executable paths and a fresh ignored output path for each suite. The pack argument is optional for the patched synthetic run and required for the real-track run.

```powershell
$S = 'docs/experiments/native-dsd'
$W = (New-Item -Force -ItemType Directory target/dsd-repro).FullName
$env:PYTHONDONTWRITEBYTECODE = '1'
$Ffmpeg = (Resolve-Path ffmpeg-dist/ffmpeg.exe).Path
$Ffprobe = (Resolve-Path ffmpeg-dist/ffprobe.exe).Path
$env:BBT_FFMPEG_PATH = $Ffmpeg
$env:BBT_FFPROBE_PATH = $Ffprobe
cargo test --locked --offline --test dsd_transcode -- --nocapture

# Set these to the absolute paths of the scratch builds and the local pack.
# $Cli, $Dll, $PatchedFfmpeg, $PatchedFfprobe, $Sox, $Pack
python "$S/measure.py" $Cli $Ffmpeg $Ffprobe "$W/fixtures"
python "$S/stress.py" $Cli "$W/fixtures" "$W/stress" $Ffmpeg
python "$S/patched.py" $PatchedFfmpeg $PatchedFfprobe "$W/fixtures" "$W/patched" $Pack
python "$S/sox_check.py" $Sox "$W/fixtures" "$W/sox" $Pack
python "$S/real.py" $Cli $Ffmpeg $Ffprobe "$W/music" $Pack
$Track = (Get-ChildItem -LiteralPath (Join-Path $Pack 'DSD 512 - 2ch') -Filter '02*.dsf').FullName
python "$S/stream.py" $Ffmpeg $Dll $Track "$W/short/out.dsf" 64 -6 5
python "$S/stream.py" $Ffmpeg $Dll $Track "$W/full/out.dsf" 64 -6
```

The common decode filter in the scripts is `aresample=352800:osf=dbl:filter_size=192:cutoff=0.170068`. The fraction sets a nominal cutoff of about 30 kHz referenced to the 176.4 kHz output Nyquist. To inspect a result independently, run `ffprobe -v error -select_streams a:0 -show_streams -of json OUT` and parse its container's bit order, layout and count. FFmpeg reports DSD's byte rate, so multiply it by eight to get the one-bit sample clock. The scripts also inspect the packed data and use the output durations from the file headers, without relying on FFmpeg's presentation rounding.
