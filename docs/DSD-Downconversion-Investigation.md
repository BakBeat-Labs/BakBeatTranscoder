# Native DSD downconversion investigation

December 28, 2026 · BBT baseline `6fc6ee8` · Windows x86-64 development evidence

## Follow-up prototype

The [standalone Rust prototype](../prototypes/native-dsd/README.md) uses its own Cargo workspace and lock. It spawns BBT's local Deckard p10 binary and reads interleaved f64le from its stdout in 4,096-frame blocks. The pinned `dsd-upsample` Rust streaming API receives planar doubles. The pinned `dsd2pcm` writers pack native one-bit DSF and DFF into a seekable, destination-local temporary file. The helper checks Deckard's reported version, keeps stdout backpressured, verifies the full decoded frame count and the staged artifact, and publishes without replacing an existing path. The existing BBT conversion and distribution paths have no dependency on the helper.

The standalone CLI treats a supported source rate as pass-through and exits before launching the decoder. For a higher rate it selects the caller's ceiling in the 44.1 kHz family. It uses the source container's integer bit count to determine the output length, rather than trusting the decoder's rounded presentation duration. DSF stores the exact floored count. DFF rounds up to the next complete byte per channel and fills surplus bits with the idle pattern. The 45,158,459-bit DSF edge fixture yields 5,644,807 logical DSD64 bits. DSF stores that exact count, and DFF stores 5,644,808 bits. Failed/truncated input, an existing hard-link destination and modulator state failures leave the destination unpublished. The first development matrix exposed a repeated-block defect when the streaming library appended to reused buffers. The helper now clears their lengths between pushes. A Rust test compares the complete result against one encoder push, and the matrix checks tone levels and placement as well as geometry.

DSF input tags are validated and copied byte for byte to both outputs. DFF input uses BBT's shared reader and precedence rules, then serializes resolved text, selected artwork and chapters as ID3. This preserves ordinary metadata and the original cover bytes but does not retain arbitrary frames or native DFF mastering chunks. The prototype accepts raw DFF and DSF with recognized mono, stereo, 5.0 and 5.1 channel order. DST decode, uncommon/unknown layouts, other rate families, physical-player playback and signed package compatibility remain outside this validation. Process failure cleanup uses Rust drops. Abrupt termination can leave a scratch file, and the source length and mtime check is not a file-identity lock.

### DSD64 tuning

The sources were generated as a seven-second DSD512 fixture with silence, an approximately −86 dBFS tone, a steady 1 kHz tone, a near-full SACD-level tone, isolated impulses, frequency markers, and a high-crest-factor 1+19 kHz signal. The source was encoded once with the pinned Rust CLI. The sweep exercised 44 distinct SWR/modulator combinations, including 88.2, 176.4 and 352.8 kHz float intermediates, 24.5–32 kHz cutoffs, CRFB orders 5–8, the H∞ 1.44 variant, optional TPDF dither, gain and interpolator settings. FFT metrics use coherent half-second windows with the same unit mean-square reference as the original investigation.

The selected **evaluation presets** use a 176.4 kHz double PCM intermediate, 28 kHz cutoff, SWR filter size 192, linear interpolation, +3 dB encoder gain, and order seven. DSD128 enables TPDF dither. DSD64 and DSD256 leave it off. The gain nominally leaves the output 3.02 dB below the decoded source and gives more room for peaks than the +6.02 dB unity-matching option. The helper refuses input limiting by default and reports it only when explicitly admitted for an experiment. The presets are provisional choices for the verification files.

| DSD64 candidate | Mid-tone SINAD | Hot-tone SINAD | Quiet noise | Silence noise | 50–100 kHz, mid tone |
| --- | ---: | ---: | ---: | ---: | ---: |
| 352.8 kHz, 30 kHz/192, order 5, 0 dB | 50.95 | 103.78 | −112.08 | −119.46 | −34.05 |
| 88.2 kHz, 28 kHz/192, order 7, +3 dB | 89.13 | 88.83 | −73.98 | −73.95 | −29.56 |
| 176.4 kHz, 28 kHz/128, order 6, +6.02 dB, TPDF | 97.04 | 103.91 | −99.13 | −100.35 | −30.81 |
| **176.4 kHz, 28 kHz/192, order 7, +3 dB** | **89.82** | **92.28** | **−120.08** | **−120.17** | **−29.57** |
| 176.4 kHz, 28 kHz/192, order 6, +6.02 dB, TPDF | 92.50 | 99.09 | −105.62 | −115.25 | −30.88 |

SINAD is in dB. Integrated noise is in dBFS. The chosen setting improves silence and low-level noise on this fixture and leaves headroom, with more ultrasonic energy than order five. Small changes in operating point still caused large changes in noise and distortion. For example, the 88.2 kHz case with the same modulator order and gain showed a much higher audible-band floor. In the selected SWR intermediate the measured tone response rounded to 0.00 dB relative to 1 kHz from 32 Hz to 25 kHz, and was −99.27 dB at 30 kHz and −114.53 dB at 40 kHz. The 24.5 kHz filter measured −36.51 dB at 25 kHz and −125.54 dB at 40 kHz. These are discrete tone measurements. The raw DSD output has newly generated ultrasonic noise even when the intermediate strongly rejects those frequencies.

The higher-rate follow-up compared 14 order/dither pairs under the same PCM filter and gain. DSD128 order seven with dither improved quiet noise from −116.89 to −141.30 dBFS and hot-tone SINAD from 67.83 to 128.73 dB versus order six without dither. The 50–100 kHz mid-tone band rose from −54.96 to −49.56 dBFS. DSD256 order seven without dither improved mid-tone SINAD from 65.99 to 115.69 dB and reduced the mid-tone 50–100 kHz band from −81.69 to −95.13 dBFS. Compared with order six without dither, it raised the quiet floor by about 6 dB and reduced hot-tone SINAD by about 6 dB. The choice balances those measurements on this fixture. It needs confirmation on independent low-level and high-crest signals.

On the isolated impulse, all three selected outputs peaked 1.77 µs after the source peak with the same 20 kHz reconstruction window. Peak level was −28.30 dBFS versus −25.28 dBFS in the source. Hot-tone harmonic distortion (orders 2–20, relative to the fundamental) was −118.83, −155.22 and −140.85 dB at DSD64, DSD128 and DSD256. Mid-tone 100–200 kHz energy was −24.88, −28.69 and −48.92 dBFS respectively. All three completed the silence, low-level, near-full and transient suite without limit events, clips or resets. Driving DSD64 at +12 dB instead reached 6,152,013 limited samples across both channels with either bound mode, and refused publication until the explicit measurement flag was set. With that flag the hot-tone SINAD was 12.98 dB for the clipping bound and 95.51 dB for the soft bound, with zero internal state clips or resets. Soft limiting changed the waveform level and is not enabled in the evaluation presets.

### Streaming and music checks

The prototype ran the complete stereo matrix of six reductions and four raw DSF/DFF pairings. Each set of four yielded identical canonical one-bit audio, the expected codec and byte rate in p10 ffprobe, and the exact expected length on divisible fixtures. Twelve additional mono, 5.0 and 5.1 marker tests established channel layout and order across all four pairings. The smallest assigned-to-unassigned marker separation in the multichannel cases was 87.93 dB. The DFF metadata fixture combined native artist text with ID3 title and artwork, survived DFF → DSF, and confirmed the cover payload.

On sampler track 02, the 77.84-second DSD512 → DSD64 DSF run took 17.87 seconds (4.36× real time) and produced exactly 219,695,616 bits per channel. It retained the entire ID3 block verbatim. The sampled combined working set was 19.83 MiB with no PCM file. The original Python proof reached 4.76× on this track with different filtering, gain and modulator settings. The 88.2 kHz alternatives ran faster on synthetic input but had substantially higher audible-band floors in some windows. After 20 kHz low-pass decoding and fitting offset and linear gain, seconds 1–7 of the new output had RMS residuals of −93.79 dB left and −99.99 dB right relative to the source. The fit needed +3.02 dB gain and about −1.27 frames at 88.2 kHz on both channels. That measures one comparison in the audible band. Neither that residual nor the throughput result substitutes for hardware playback.

Repeating the full-track conversion with the reproducible build took 17.61 seconds (4.42×), at 6.96 MiB and 12.82 MiB sampled RSS for the encoder and decoder. The final Release verification took 18.42 seconds (4.23×) and produced the same DSF SHA-256 as the player file. The longest test processed sampler track 03 (169.960 s) in 39.62 s with 19.78 MiB combined sampled RSS. Track 04 (136.360 s) took 32.17 s with 19.79 MiB. Track 02 runs covered both containers at every valid reduction, at 19.28–21.97 MiB combined sampled RSS. These measurements used 20 ms process samples and local output storage. All 14 player files matched their source edition's duration, kept its full ID3 block including artwork, and had zero limiting, state clips and resets. The three source editions and two additional tracks were hash-checked before and after. The files, index and SHA-256 manifest were generated in the ignored `target/native-dsd-player-verification` directory.

The DSD128 preset still had about −80 dBFS of residual energy in the 20 Hz–20 kHz band after removing the two driven bins from the near-full 1+19 kHz signal. The same measure was −104.69 dBFS for DSD64 and −140.47 dBFS for DSD256. Stability counters alone do not capture this behavior. Before integrating with BBT, review the audible-band and ultrasonic limits against independent fixtures, confirm player behavior and artwork support, and repeat the matrix on macOS arm64 and Linux x86-64. Test longer quiet and overload sequences, DST and other channel layouts before expanding the claimed input scope.

### Sony Music Center listening check

The listener confirmed playback in Sony Music Center for PC on an M-Audio speaker setup. The four stereo DSFs used the same 77.84-second Shostakovich *Allegretto* excerpt from NativeDSD sampler track 02. The original DSD512 and the three prototype conversions were distinguishable by their track-title suffixes. All four played without perceptible distortion or playback issues. Metadata and cover artwork were retained. The listener reported no obvious audible degradation and a slight but noticeable reduction in level during direct comparison with the downconverted versions. This is a listening observation on that setup. Physical FiiO playback and the output mode of the software playback chain remain unverified.

### Why the downconverted tracks play quieter

At the pinned encoder revision, the streaming PCM entry point scales the samples by `0.5 × 10^(gain_db / 20)` before modulation. A gain setting of 0 dB therefore corresponds to −6.0206 dB relative to the decoded waveform. The prototype's +3 dB setting yields a net factor of 0.70627, or −3.0206 dB. This convention puts nominal full-scale PCM at 50% DSD modulation at gain 0. The prototype deliberately restores just 3 dB of that scale to preserve margin against the encoder's 0.51 modulator input bound. The bound is separate from the scale and is measured by the per-channel limiting counters. The pinned implementation applies the scale in its PCM front-end construction. [Encoder source](https://github.com/dsd-toolbox/dsd-upsample-rs/blob/4a11f18ec509ea4e3303bd225ddbbcada47b81c8/crates/dsd-upsample/src/convert.rs)

To isolate the file-level difference, the four listening copies were decoded with the local BBT Deckard 9.1-deckard-p10 bundle at 88.2 kHz with a nominal 20 kHz cutoff. Seconds 1–7 were compared after fitting fractional delay and per-channel linear gain using `compare_window` in the [real-track experiment](experiments/native-dsd/real.py). The gain needed to match the DSD512 reference was +3.02061 dB on both channels at each of DSD256, DSD128 and DSD64. The match to the scale above identifies the source of the measured level change in the files. This measurement is independent of Music Center's output settings.

Two full-track DSD512 → DSD64 controls used the same preset with only `--gain-db` changed. At +4 dB, the result was 2.02061 dB below the reference, with zero limiting, state clips or resets on both channels. At the unity-reference setting of +6.0206 dB, the modulator limited 1,100 samples across the two channels, so the prototype refused to publish the output. The filtered PCM peak was 0.60709. Before accounting for interpolation, that estimates a modulator peak of 0.42877 at +3 dB, about 1.51 dB below the 0.51 bound, and 0.60709 at unity, about 1.51 dB above it. The same excerpt therefore demonstrates both the predictable reference-level difference and a practical reason to keep some headroom. These test settings apply to this excerpt and do not establish a production gain ceiling.

A mixed-rate album can retain its original track-to-track level differences only if the transcoded tracks preserve the same reference gain as the passed-through tracks, or the playback chain applies appropriate compensation. A constant −3.02 dB on just the converted tracks shifts those relationships. Before choosing production settings, evaluate unity-reference gain with peak analysis after filtering and interpolation and a defined margin below the modulator bound. Validate against measured limiter, state-clip and reset counts. Preserve relative album dynamics by avoiding per-track loudness normalization. When a track exceeds the validated limit at unity gain, an explicit headroom policy or user-visible failure can handle it. Playback gain tags would require verification on the target player and are a separate policy choice. A software level match can aid the listening check without changing the DSD audio files.

### Prototype reproduction

This subsection records the fixed-gain evaluation at `c3adf6c`. The adaptive follow-up below supersedes its gain selection and counter policy.

Use the same Deckard paths and versions listed in the original investigation below. The prototype pins `dsd-upsample-rs` to the original investigated commit and pins the container library `dsd2pcm` to 0.3.1. The encoder library's version string remains 0.4.2. The Windows build used Rust 1.100.1 (MSVC x86-64) and `cargo build --locked --release --manifest-path prototypes/native-dsd/Cargo.toml`. In two independent target directories, offline Release rebuilds produced the same executable SHA-256, `FEBB0196BF618D0C8A03827C2E8F2B88C85704D7D3F83B00BC8EAAC7FBE2978C`. The prototype's MSVC linker flags enable reproducible PE metadata and a relative PDB name. The standalone Rust regression, Clippy with warnings denied, and four existing BBT DSD integration tests passed. macOS arm64 and Linux x86-64 execution need hosts with the corresponding pinned BBT bundle. This session had Windows only and no WSL distribution or container runtime.

To repeat the binary check after the initial build caches the locked dependencies, build twice with the same command plus `--offline --target-dir "$W/build-a"` and `--offline --target-dir "$W/build-b"`, then compare the hashes of the two `release/bbt-native-dsd-prototype.exe` files. The observed match covers independent build directories on the same host and toolchain.

Generate the raw DSF/DFF test fixtures with the original `measure.py` command below. Use the previously pinned research CLI for `$Cli`. The analysis environment used Python 3.10, NumPy 2.2.6, SciPy 1.15.3 and, for process RSS, psutil 7.2.1. Run the following with absolute paths for the tools and fresh output directories. All music outputs belong in local scratch and outside the repository history.

```powershell
$Lab = 'prototypes/native-dsd/lab.py'
$Exe = (Resolve-Path 'prototypes/native-dsd/target/release/bbt-native-dsd-prototype.exe').Path
$Common = @('--encoder', $Exe, '--ffmpeg', $Ffmpeg, '--ffprobe', $Ffprobe, '--fixture-encoder', $Cli)
python $Lab matrix "$W/prototype-matrix" @Common --fixtures "$W/fixtures"
python $Lab tune "$W/prototype-tune" @Common
python $Lab higher "$W/prototype-higher" @Common --signal-source "$W/prototype-tune/signals-512.dsf"
python $Lab selected "$W/prototype-selected" @Common --signal-source "$W/prototype-tune/signals-512.dsf"
python $Lab music "$W/player-verification" @Common --pack $Pack
```

On macOS and Linux, use the same arguments with the extensionless executable and appropriate shell syntax. The matrix checks packed bits, channel markers, metadata, exact counts, clipping counters, pass-through and the pre-existing hard-link guard. The music suite samples the helper and decoder working sets separately and checks source hashes independently of the prototype.

### Adaptive gain follow-up before physical playback

The isolated prototype now targets unity by default. Its first pass streams Deckard output through the pinned Rust encoder's same PCM interpolation tables and measures the absolute peak across all channels, including filter history and tail. Deckard's default DSD decoder converts the unpacked bits through its SWR DSD FIR to planar float at the byte rate. The symmetric FIR coefficients sum to 0.99999696. A second SWR stage low-passes to the configured cutoff and delivers f64le at 176.4 kHz by default, with no gain filter. The Rust interpolation doubles from the intermediate rate to the output clock before modulation. The earlier −3.02 dB came from its 0.5 PCM convention combined with the old +3 dB dial. [Pinned Deckard decoder and filter](https://github.com/timsoret/deckard-ffmpeg/tree/0b1db714fc2f9ac0d2ee1a1db7097adb68eaa91b)

For interpolated peak `P`, the new recording-relative linear gain is `min(1, (0.51 - d - epsilon) / P)`, with unity for silence. Here `d` is the maximum 24-bit-LSB TPDF excursion when enabled and `epsilon` is a 1e−10 numerical guard. An explicitly lower dial ceiling remains available. The second pass applies that constant on every channel and SHA-256 checks the decoded PCM against the first pass before publishing. It publishes only when the engine reports zero input limiting, state clips and resets. The same chunk limits and on-disk DSD staging apply, and neither pass writes an intermediate PCM file. The decoder is run twice for each conversion. Compatible DSD rates pass through before either pass. A moderate track can therefore retain unity while a higher-peak track may remain quieter than untouched neighbors. There is no across-album or per-track loudness normalization.

#### Input envelope and unity candidates

The configured cap for every selectable preset remains **0.51** of full DSD modulation, with the dither and roundoff allowances above. This cap applies to the filtered PCM route and is paired with an actual counter check on every track. It is not an unconditional stability guarantee. The following short screen exercised the pinned DSP directly with 262,144 samples per waveform at each of 25 tested levels. The eight waveforms were 1, 20 and 100 kHz sines, an audio two-tone, sign steps at periods of 8, 64 and 4,096 samples, and deterministic random steps. Each cell gives the last clean grid point before the first failure, followed by that failure. The full screen includes unfiltered edges the decoder's audio low-pass normally removes. The smaller subset retains the 1 and 20 kHz sines, two-tone and 4,096-sample step. These are empirical transition brackets for this corpus, not global maxima.

| Modulator | DSD64 full / subset | DSD128 full / subset | DSD256 full / subset |
| --- | --- | --- | --- |
| CRFB 5 | .53–.54 / .65–.70 | .51–.52 / .65–.70 | .51–.52 / .65–.70 |
| CRFB 6 | .50–.51 / .65–.70 | .49–.50 / .65–.70 | .49–.50 / .65–.70 |
| CRFB 7 | .48–.49 / .6075–.61 | .48–.49 / .63–.65 | .45–.48 / .63–.65 |
| CRFB 8 | .49–.50 / .65–.70 | unsupported | .45–.48 / .63–.65 |
| CRFB DSD64 H∞ 1.44 | .35–.40 / .57–.59 | unsupported | unsupported |
| Second order | .52–.53 / .75–.80 | .52–.53 / .75–.80 | .52–.53 / .75–.80 |

An offline experiment raised the upstream encoder's bound to .62 at unity. Orders 5–7 and second order at all three rates passed the Shostakovich track with zero overload counters. DSD64 H∞ 1.44 passed that recording but clipped 3,160 states and reset 10 times in the separate .61-peak synthetic test. Passing the recording alone did not qualify the raised bound. At DSD64 the .62-bound order-seven candidate measured 58.76 dB mid-tone SINAD on the hot fixture versus 100.89 dB for the .51-bound attenuated control. Order six reached 94.82 dB but the quiet noise was −73.73 dBFS versus −129.75 dBFS for the control. At DSD128, order five offered −60.52 dBFS in the 50–100 kHz mid-tone band and 108.80 dB mid-tone SINAD at unity, but its raw-step failures began below .62. At DSD256, order five at unity measured 124.94 dB mid-tone SINAD and −93.80 dBFS in the same ultrasonic band, with the same .52 raw-step first failure. Second order improved the amplitude margin in the smaller subset but reduced mid-tone SINAD to 58.30, 64.73 and 70.82 dB at the three rates. No raised-bound candidate earned a higher limit across the corpus. The listening set keeps the prior filters, order seven and output-rate dither choices and uses the guarded adaptive gain.

#### Corrected Shostakovich comparison and cost

The revised set is in the ignored `target/native-dsd-listening-adaptive-gain` directory. The earlier `target/native-dsd-listening-comparison` set remains available. The original DSD512 file is byte-identical in both sets. All four are 77.84-second stereo DSFs with their rate in the track title and matching artwork and other metadata. The source peaks before and after interpolation were about 0.60709 and 0.60740. Under the qualified bound, analysis selected about **−1.518 dB** instead of **−3.021 dB**. The independently decoded, fitted gain on both channels matched this value within 0.00002 dB. All three encoded outputs had zero limiting, state clips and resets. A separate upstream-CLI check on the same filtered music at 0.01 dB above each selected encoder gain counted 32, 16 and 8 limited samples at DSD256, DSD128 and DSD64, respectively. Those candidate files were discarded. This checks how close the selected levels are to the configured bound on the actual listening excerpt.

| Target | Measured attenuation | Analyze | Encode and verify | Wall time | Sampled combined RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| DSD256 | 1.51817 dB | 17.30 s | 17.45 s | 34.85 s | 22.23 MiB |
| DSD128 | 1.51816 dB | 17.44 s | 17.38 s | 34.88 s | 20.94 MiB |
| DSD64 | 1.51810 dB | 17.33 s | 17.29 s | 34.66 s | 19.87 MiB |

The two passes yielded about 2.23–2.25× real time, versus roughly 4.2–4.5× with the single-pass preset on this host. Memory stayed near the original 20–22 MiB combined sampled working set. The regenerated files preserved their exact logical counts. Level-aligned audible-band residuals on the six-second comparison were −93.04 dB or lower across all six output channels.

The rerun passed all 24 stereo rate/container combinations at unity on the quieter matrix fixture, all 12 additional layout cases, the partial-byte rules, metadata and artwork checks, the source hash checks and the native pass-through guard. The independent transient/low-level/multitone suite also used unity without overload at all three rates. Unity altered noise behavior at some operating points. DSD64 silence and quiet-window energy measured −73.95 and −73.99 dBFS versus −120.17 and −120.08 dBFS on the previous +3 dB dial. DSD128 silence measured −79.96 dBFS versus −119.79 dBFS. DSD256 silence measured −123.99 dBFS versus −121.68 dBFS. The mid-tone 50–100 kHz band changed by at most 0.22 dB across the three. These fixture-specific idle and low-level results remain a quality review item.

#### Second listening test and candidate decision

The listener reviewed the revised Shostakovich set and reported a barely perceptible volume difference between the original DSD512 recording and the downconverted versions. They considered the result a success. The measured attenuation for this excerpt was about 1.518 dB, down from 3.021 dB in the first set.

Retain the adaptive gain implementation from `8863279` as the production candidate for native DSD downconversion. It remains in the isolated prototype pending physical-player and cross-platform validation. The listening result supports the level-handling decision for this excerpt. The documented low-level noise and stability findings still apply to release review.

Rebuild the standalone prototype with `--locked` and rerun `matrix` and `selected` as above. Use `cargo run --locked --release --manifest-path prototypes/native-dsd/Cargo.toml --example screen_modulator_bounds` for the counter-only screen. Use `lab.py unity-probe` with the same tools and optionally `--signal-source` pointing to the original listening DSF to reproduce the .62 research comparison. That probe uses the upstream research CLI and discards each candidate DSF after checking its counters. For the listening output, convert the same original DSF with `--max-rate 256`, `128` and `64` into fresh destinations, then replace only the DSF ID3 title suffix with the corresponding output rate.

On Windows x86-64 the three standalone unit tests and four baseline BBT DSD integration tests passed. Two locked Release builds in independent target directories matched at SHA-256 `294BE6735C42344795E823FB1FDEFA15BAD942AFB12E98957B7B6C997F48424B`. The platform and physical-device limits from the earlier evaluation still apply.

## Original investigation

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
