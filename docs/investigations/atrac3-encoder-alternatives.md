# ATRAC3 encoder alternatives — December 28, 2026

## Finding

Keep BBT's current encoder selection. Kai Howells' native C encoder passed upstream conformance and is a viable LP2/LP4 candidate for further interoperability testing. On this host its CLI encoded the five-minute synthetic mix about 6.2× faster at LP2 and 27× faster at LP4. Its streaming API matched the CLI payload in every case at roughly 1.6 MiB peak RSS. Its RIFF decoded to the exact input length with Sony-style trimming. The pinned atracdenc showed 69 samples of residual delay under that trim and lost up to 1,162 samples of tail in this matrix. Objective distortion varied by signal and mode.

### Candidates and evidence

| Candidate | What it offers | Evidence and limits |
| --- | --- | --- |
| [kai-h/atrac-encoder](https://github.com/kai-h/atrac-encoder) | MIT C99 encoder/decoder; 44.1 kHz signed 16-bit PCM; stereo 132/105/66 kbps, mono 66/52 kbps; native executable, streaming C API, WASM | [Public API](https://github.com/kai-h/atrac-encoder/blob/main/src/atrac3.h), [test harness](https://github.com/kai-h/atrac-encoder/blob/main/tests/run_tests.py), [build](https://github.com/kai-h/atrac-encoder/blob/main/CMakeLists.txt). Tests compare generated vectors against frozen hashes previously checked against reference models and Sony's at3tool 3.0.0.0. Author reports byte equivalence, not exhaustive proof. The CLI emits RIFF/AT3 (80-byte header); streaming API emits complete raw frames. The decoder restores sample alignment and uses the WAV fact sample count. The build disables FMA contraction and fast-math reassociation (MSVC uses /fp:precise). Release builds are available, but a source-pinned build would be required here. |
| [kai-h/atrac-cleanroom](https://github.com/kai-h/atrac-cleanroom) | MIT Rust, dependency-free native encoder core; 132/105/66 kbps stereo; raw-frame CLI and streaming library | [Validation](https://github.com/kai-h/atrac-cleanroom/blob/main/docs/validation.md): 24 LP2/LP4 reference payloads across native and WASM, mock-device upload. No independent 105 kbps golden payloads, physical gapless playback pending, two unimplemented LP4 specification branches, no production performance qualification or decoder. Track markers estimated 49.6–72.8 ms early in the current host integration. Not equivalent to the C encoder's wider mode support. |
| [liangchunn/atracdenc-rs](https://github.com/liangchunn/atracdenc-rs) | LGPL Rust port of atracdenc, including ATRAC1/3/3plus; separate opt-in Sony delay alignment mode | [Timing investigation](https://github.com/liangchunn/atracdenc-rs/blob/main/docs/sony-delay-alignment.md) reports 69-sample offset (~1.56 ms at 44.1 kHz), incorrect RIFF fact length and tail truncation when decoding C++ and Rust atracdenc output using Sony's decoder. It is a result worth reproducing against BBT's exact pinned release and output container; not an established BBT bug. A single reported SNR comparison is not a perceptual quality ranking. |
| [Platinum-MD 2.0](https://github.com/gavinbenda/platinum-md) | Uses its Platinum-ATRAC Rust/WASM backend as default, Kai's C/WASM encoder as a selectable alternative; supports Hi-SP and Hi-LP with its ATRAC3plus worker | [Bundling notes](https://github.com/gavinbenda/platinum-md/blob/master/resources/atrac-encoder/README.md) identify Kai's v0.1.0 source commit 1d52d4420cc1896049ba3c1e889435813b28345c and WASM archive hash. The separate Platinum-ATRAC source checkout is referenced but not located/verified in this review. Do not adopt that binary based on application claims or assume it is Kai's Rust implementation. |

The C project's [README](https://github.com/kai-h/atrac-encoder) says its spec/reference implementation was developed by analyzing Sony's binary; the [Python prototype provenance](https://github.com/kai-h/atrac-encoder/blob/main/cleanroom/README.md) explicitly records prior source exposure and does not claim separation by an unexposed team. The [Rust source boundary](https://github.com/kai-h/atrac-cleanroom/blob/main/docs/implementation-contract.md) excludes the earlier reference implementation but uses the specification, tables and Python prototype. MIT notices are present; before redistribution, review the source/table/vector provenance and applicable obligations independently. This note makes no legal clearance claim.

### Existing BBT implementation (inspected default-branch source)

- [Toolchain lock](../../toolchain/toolchain.lock.json): atracdenc 0.2.3+cb170709, revision cb170709f836cb43dc0312455188c791159d81dc; matches the latest upstream default-branch commit observed during research. AAL is independently pinned to AtracDEnc-AAL 0.5.0.
- [ATRAC adapter](../../src/adapters/atrac.rs): prepares PCM WAV using FFmpeg, then invokes atracdenc. LP2 defaults to 132 kbps; nominal LP4 66 kbps is mapped to atracdenc's 64 token. Its existing output modes include SP/ATRAC1 and ATRAC3plus, which neither Kai implementation replaces.
- [Resolver](../../src/resolver.rs): routes ATRAC1/3/3plus only through the ATRAC adapter, and AAL through its own adapter. [Executor](../../src/executor.rs) reconstructs AAL input through the native AAL decoder before any target adapter runs; a candidate can retain this behavior.
- [Verifier](../../src/verifier.rs): recognized AEA/OMA combinations have full verification scope; other ATRAC containers use existence-only verification. A new RIFF or raw-frame output must not silently claim full verification or be published as OMA by renaming the file.
- Existing media policy and device registration stay outside the encoder. NetMD framing, TOC, OpenMG wrapping/registration and Hi-MD behavior are not solved by this codec.

## Native build and conformance

The upstream default branch was at [58c1b62f1b2e685eedea0377b611a3cd7a0f264e](https://github.com/kai-h/atrac-encoder/commit/58c1b62f1b2e685eedea0377b611a3cd7a0f264e) on December 28, 2026. The October 14 commits after the [v0.1.0 tag at 1d52d442](https://github.com/kai-h/atrac-encoder/tree/v0.1.0) added a specification handoff, a gapless test kit, and the specification-driven Python prototype and its documentation. The tag-to-HEAD diff is empty for `CMakeLists.txt`, `src/`, `cli/`, and `tests/`. This evaluation used the default-branch revision, which reports CLI version 0.1.0.

The candidate is C99 with a static codec library used by the CLI and WASM front end. Source inspection covered [CMake](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/CMakeLists.txt), the [CLI](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/cli/atrac3.c), the [encoder and RIFF writer](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/src/encoder.c), the [whole-file decoder](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/src/files.c), and the [public API](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/src/atrac3.h).

Build host was macOS 27.3 (26C62), arm64, with CMake 4.5.2, Apple Clang 21.0.0 (clang-2100.5.3.3), Python 3.12.0 and NumPy 2.4.2. The observed codec compile flags included `-O3 -DNDEBUG -std=gnu99 -arch arm64 -ffp-contract=off -fno-fast-math`. Upstream requires separate operation rounding. Its CMake uses precise FP on MSVC and SSE2 rather than x87 on 32-bit x86. This binary is Mach-O arm64 and dynamically imports only `libSystem.B.dylib`. Its SHA-256 was `1dd781e2428c366a0b9a6cd2a13c12556dc67d17e3758e91ff63e46f067a0c26`.

The [upstream native harness](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/tests/run_tests.py) reported **124/124 output hashes matched** and **RIFF chunk-size checks passed**, covering all five supported channel/bitrate combinations across its generated vectors. The hashes are upstream's frozen encode/decode expectations. This run used those hashes as published, without running Sony's proprietary executable or claiming coverage outside those vectors.

## Pinned BBT comparison toolchain

BBT source was `4f230cfbd6af1b8b9469779a54d222e55a96ef70`. The local macOS distribution staging copy under `/Volumes/Data/Github/BakBeatTranscoder/dist` provided all four binaries. `dist/toolchain-verification.json`, `dist/checksums.sha256`, and the staged SBOM agreed with the selected artifacts. The live [toolchain verifier](../../scripts/toolchain/verify_toolchain.py) passed for `macos-arm64` against the current lock, including FFmpeg license/configuration, codecs, architecture and linkage. The older local `bbt-macos-arm64.tar.gz` has different binary bytes and belongs to BBT 1.7.3. The selected staging metadata identifies BBT 1.8.2. This record identifies the staged comparison toolchain by its hashes.

| Tool (relative to staging path above) | Version and source pin | SHA-256 |
| --- | --- | --- |
| `ffmpeg` | 9.1-deckard-p9.2, `1bf97861edf752a3b5a7b9332e4c0ae1f1bccd93` | `06a45f65bf8939d55653e3956dca1936fb218237ce6106f78a859c764c935567` |
| `ffprobe` | 9.1-deckard-p9.2, same source, Apple Clang 21 for both | `cdc120b62655b5ac054df6d8bf2eeaeb3242ef8dc900a2d45e2c9e6dc7d813ab` |
| `atracdenc` | 0.2.3+cb170709 per lock and staged SBOM, `cb170709f836cb43dc0312455188c791159d81dc` | `a5cb76e08f5103ccd043b6f4d7e93119a49fd0a1f331c3f0bc3541a2c4aae157` |
| `atracdenc-aal` | 0.5.0, upstream `b5d09e7cf7a797e645c6ed5135536da240277450`; verified and used only by BBT baseline tests | `d8c484d669fe35961c363e3a96d20987384f8993cc0b1b2f0c74bc32e6692b88` |

The matching atracdenc source checkout was clean at the pinned commit. BBT's strict baseline suite ran with the four explicit overrides through [the shared helper](../../tests/common/mod.rs) using Cargo's `CARGO_BIN_EXE_bbt` (BBT 1.9.0 from the checked-out source). **173 passed, zero ignored.** This baseline exercises BBT with its existing toolchain. The encoder comparison then invokes the same pinned binaries directly to isolate the codec and container stages.

## Measurements

The [measurement script](atrac3/measure.py) generates 26 stereo S16LE WAV fixtures at 44.1 kHz, yielding 52 comparisons. Each pair reads the same WAV bytes. The set includes stereo tones, a rising sweep, synthetic dense and speech-like program surrogates, seeded band-limited aperiodic markers, silence, impulses, and very short or misaligned lengths. The full per-case JSON records source PCM hashes, latency, overlap, edge windows, observed peaks, durations, probe output and benchmark trials.

### Encoding time and memory

Wall-clock median of five serial runs per combination, interleaved across encoders. RSS is the highest child `wait4` peak across the five runs. Both CLIs read the same file and write RIFF. The [streaming harness](atrac3/stream.c) reads the same PCM without a WAV header, in uneven sample chunks, and writes raw output to a discard sink in the benchmark. Its payload was separately verified against the CLI. Time includes process startup and I/O, with warm local files. The mix was repeated 15 or 75 times and throughput is input duration divided by elapsed wall time.

| Input duration | Mode | Kai CLI seconds / × real time / peak MiB | Pinned CLI seconds / × real time / peak MiB | Kai stream seconds / × real time / peak MiB |
| --- | --- | --- | --- | --- |
| 60.047 s | LP2 | 0.161 / 372 / 13.69 | 0.990 / 61 / 3.28 | 0.160 / 375 / 1.64 |
| 60.047 s | LP4 | 0.053 / 1,143 / 13.69 | 1.330 / 45 / 3.44 | 0.054 / 1,114 / 1.63 |
| 300.233 s | LP2 | 0.788 / 381 / 58.88 | 4.921 / 61 / 3.36 | 0.779 / 385 / 1.64 |
| 300.233 s | LP4 | 0.248 / 1,213 / 56.48 | 6.674 / 45 / 3.52 | 0.245 / 1,224 / 1.61 |

The CLI reads the complete input and builds the output in memory. Direct use of the streaming API avoided that growth over these durations. These timings cover one host and one repeated workload.

### Payloads, containers and alignment

Both encoders produced **384-byte LP2** and **192-byte LP4** frames, each representing 1,024 samples per channel. The payload rates are **132,300** and **66,150 bps**. The exact payload rate follows from the frame geometry. FFprobe reported 132,304/66,152 bps for candidate RIFF and 132,296/66,144 for pinned RIFF because their integer average-byte-rate fields round differently. OMA displayed the exact payload rates. WAV demux packets can group several codec frames, so frame counts use data length divided by block size.

| Output | Header and sample accounting |
| --- | --- |
| Kai RIFF/AT3 | 80 bytes; RIFF format tag `0x0270`; `fact` contains `[input samples, 1024, 1024]`. |
| Pinned RIFF/AT3 | 76 bytes; same format tag; `fact` contains `[emitted frames × 1024, 1024]`. |
| Pinned unprotected OMA | 96 bytes in this test. The codec mode and frame geometry are present. OMA has no RIFF `fact` field carrying the source count. |
| Raw ATRAC3 | Zero header bytes. A consumer needs the mode, frame size, channels, sample rate, and any desired trim out of band. The pinned FFmpeg could not open bare raw as ATRAC3 in the tested invocation. |

Pinned RIFF, OMA and raw payloads were byte-identical in every case. FFmpeg decoded both pinned containers to identical float PCM. Candidate streaming output matched the RIFF `data` chunk byte-for-byte for all 52 runs, with one encoder instance per input and one final flush. On the 16,999-sample edge fixture, `ffmpeg -i candidate.at3 -c:a copy -f oma candidate.oma` preserved the candidate payload and FFmpeg PCM at both rates. OMA retained 18 frames / 18,432 decoded samples (0.417959 s). The RIFF probe reported 16,999 samples' worth of duration (0.385465 s) using `fact`, while FFmpeg decoded all 18 frames in both wrappers. The pinned OMA emitted 19 frames / 19,456 samples (0.441179 s) for the same input.

To find lag, the script cross-correlates the source and decode across both channels. The bundled FFmpeg returned inverted PCM polarity relative to the input and Kai's decoder for both encoders. Applying a common sign inversion before correlation gave **+1,093 samples for Kai** and **+1,162 for pinned atracdenc** on the sweep, dense mix, aperiodic markers, and impulses at both rates. These are raw decoded lags of 24.785 and 26.349 ms. The candidate's RIFF decoder models the documented Sony-style trim of `1024 + 69` samples and uses the `fact` count, capped by the frames available. Running it on both RIFFs gave **0** for Kai and **+69** (1.565 ms) for pinned atracdenc. The relative difference survived the decoder and container checks. The test establishes the behavior of the pinned payload under this trim, with independent FFmpeg confirmation of the raw offset.

All counts below are **per channel**. Multiply a sample count by `1/44100` to obtain seconds. The two modes had the same counts in these rows, except for the first Kai row where LP2/LP4 differ.

| Input samples | Frames Kai / pinned | FFmpeg samples Kai / pinned | Sony-style samples Kai / pinned | Pinned source tail missing after alignment |
| --- | ---: | ---: | ---: | ---: |
| 1 | 2 or 3 / 3 | 2,048 or 3,072 / 3,072 | 1 / 1,979 | 0 |
| 1,024 | 3 / 3 | 3,072 / 3,072 | 1,024 / 1,979 | 0 |
| 2,048 | 4 / 3 | 4,096 / 3,072 | 2,048 / 1,979 | 138 |
| 6,145 | 8 / 7 | 8,192 / 7,168 | 6,145 / 6,075 | 139 |
| 16,384 | 18 / 16 | 18,432 / 16,384 | 16,384 / 15,291 | 1,162 |
| 16,999 | 18 / 19 | 18,432 / 19,456 | 16,999 / 18,363 | 0 |
| 19,455 | 21 / 19 | 21,504 / 19,456 | 19,455 / 18,363 | 1,161 |
| 44,715 (impulses) | 45 / 44 | 46,080 / 45,056 | 44,715 / 43,963 | 821 |
| 176,537 (sweep/mixes) | 174 / 175 | 178,176 / 179,200 | 176,537 / 178,107 | 0 |

At 44,715 samples the input was 1.013946 s. FFmpeg yielded 1.044898/1.021678 s and the Sony-style decoder yielded 1.013946/0.996893 s (Kai/pinned). Kai returned the exact source count on all 52 Sony-style decodes. Its LP4 1-sample case had a decoded value of zero at the source position despite emitting three frames. Frame count alone does not guarantee preservation.

The pinned RIFF writer backfills its sample count from frames actually emitted. Its WAV reader pads a partial 4,096-sample read, and the main loop checks processed count between batches. The encoder has a frame of look-ahead, which the PCM engine can drain on a subsequent EOF read. Stopping once the processed count reaches the input length can leave insufficient emitted frames to cover the codec latency, while other input lengths get enough batch padding. The measured 16,384 versus 16,999 cases illustrate both outcomes. The maximum observed truncation was 26.349 ms, calculated from the aligned endpoint, and is a property of the pinned payload. Editing the `fact` count or remuxing alone cannot restore missing samples.

### Aligned quality and track edges

SNR is `20 log10(RMS(source) / RMS(source − decode))` over both channels on the same source-index interval for each pair. FFmpeg supplied float PCM, with the common polarity correction and measured integer shifts above. Scores use neither gain normalization nor clipping. The separate Sony-style C decode provides an alignment and edge check, with 16-bit output. Errors of this kind include band limiting, gain changes and transient smearing.

| Fixture | LP2 SNR dB Kai / pinned | LP4 SNR dB Kai / pinned |
| --- | ---: | ---: |
| Stereo tones, including a 13.3 kHz component | 40.70 / 32.85 | 28.25 / 29.08 |
| Rising sweep | 26.22 / 27.41 | 7.68 / 22.76 |
| Dense mix | 17.83 / 17.34 | 14.86 / 15.58 |
| Speech-like mix | 14.33 / 14.05 | 14.02 / 13.12 |
| Impulses, common 43,894 samples | 4.43 / 4.88 | 0.77 / 3.80 |

The dense mix's RMS level difference from the source was −0.05/−0.04 dB at LP2 and −0.14/−0.08 dB at LP4. Both encoders decoded the 44,101-sample silence probe to digital zero at both rates. The pinned sweep's full float decode had 35 LP2 and 459 LP4 channel values at or above unit magnitude. Only one LP2 value and zero LP4 values were inside the aligned source interval. The candidate had zero in both intervals and modes. The aperiodic 16,999-sample probe scored 17.56/20.59 dB at LP2 and 4.66/8.03 dB at LP4 (Kai/pinned); two source channel values reached the S16 rail, so the probe also stresses high levels. No audible ranking follows from these metrics. The LP4 sweep and impulse differences are reasons to include those signals in future playback tests.

In the 44,715-sample impulse fixture, the first and last input samples had a left-channel impulse of +0.75 full scale. Kai's Sony-style decode reproduced samples at both positions, with left values **+0.493/+0.455** at LP2 and **+0.143/+0.133** at LP4. The aligned pinned decode gave **+0.467** and **+0.369** at the head. Its two late impulses (96 and 1 samples from EOF) fell outside the decodable source range. For an interior impulse, the 64 samples preceding the impulse had decoded stereo RMS 0.0236/0.0297 (Kai/pinned LP2) and 0.0169/0.0322 (LP4), on a zero input background. The candidate spent less pre-impulse energy on this probe and also produced a smaller LP4 impulse peak. The report tracks head/tail RMS separately from missing sample counts.

## Workflow fit and licensing

- **MiniDisc LP2/LP4.** The measured geometry and native raw output make the streaming API an option for the NetMD host path. It accepts arbitrary interleaved PCM chunk lengths, emits whole frames, preserves state across writes and flushes at end of input. A continuous album encode can keep one state across tracks. The [upstream Web MiniDisc Pro notes](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/README.md) estimate naive marks land 50–73 ms early because of look-ahead and report mock-device tests. Correct track markers, transport packaging and physical playback remain separate from codec conformance.
- **Walkman.** The byte-preserving RIFF-to-OMA remux is a software proof for unprotected OMA. The wrapper loses RIFF's source-count/trim information, so a workflow that requires exact playable edges needs a documented trim convention and device evidence. OpenMG wrapping, registration, metadata, transfer, and device compatibility are outside this experiment.
- **Formats outside this comparison.** The candidate covers ATRAC3. BBT's ATRAC1/SP, ATRAC3plus, and AAL routes remain necessary. 105 kbps, mono and WASM results from upstream do not establish those modes for BBT's device workflows.
- **Provenance.** The [MIT license](https://github.com/kai-h/atrac-encoder/blob/58c1b62f1b2e685eedea0377b611a3cd7a0f264e/LICENSE) is copyright 2026 Kai Howells and requires retaining its notice. Upstream documents analysis of Sony's at3tool 3.0.0.0 and extraction of numeric tables, coefficients and tuning constants. Native code mirrors the earlier Python reference and embeds tables generated from it. The later standalone prototype documents prior exposure to reference code and is separate from the native C implementation. Before redistribution, review table, source and vector provenance and applicable obligations independently. This investigation establishes build and codec behavior on generated signals. It grants no licensing clearance.

## Reproduce

Run from the BBT root on arm64 macOS. The candidate, NumPy environment, generated WAVs, raw files, encodes and logs live outside the BBT toolchain directories. The experiment needs no Sony software, recordings, proprietary media, or connected devices.

```bash
bbt_root="$PWD"
eval_dir="$HOME/Documents/ChatGPT/BBT/atrac3-eval"
mkdir -p "$eval_dir"
git clone https://github.com/kai-h/atrac-encoder "$eval_dir/upstream"
git -C "$eval_dir/upstream" checkout --detach 58c1b62f1b2e685eedea0377b611a3cd7a0f264e

cmake -S "$eval_dir/upstream" -B "$eval_dir/build-release" \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_OSX_ARCHITECTURES=arm64 \
  -DCMAKE_EXPORT_COMPILE_COMMANDS=ON
cmake --build "$eval_dir/build-release" --parallel
python3 "$eval_dir/upstream/tests/run_tests.py" --bin "$eval_dir/build-release/atrac3"
cc -std=c99 -Wall -Wextra -Werror -O3 -arch arm64 -I "$eval_dir/upstream/src" \
  docs/investigations/atrac3/stream.c "$eval_dir/build-release/libatrac3.a" -o "$eval_dir/stream"

export BBT_FFMPEG_PATH="$bbt_root/dist/ffmpeg"
export BBT_FFPROBE_PATH="$bbt_root/dist/ffprobe"
export BBT_ATRACDENC_PATH="$bbt_root/dist/atracdenc"
export BBT_ATRACDENC_AAL_PATH="$bbt_root/dist/atracdenc-aal"
python3 scripts/toolchain/verify_toolchain.py --platform macos-arm64 \
  --ffmpeg "$BBT_FFMPEG_PATH" --ffprobe "$BBT_FFPROBE_PATH" \
  --atracdenc "$BBT_ATRACDENC_PATH" --atracdenc-aal "$BBT_ATRACDENC_AAL_PATH" \
  --dist-dir "$bbt_root/dist" --json-out "$eval_dir/toolchain-verification.json"
PATH="$bbt_root/dist:$PATH" BBT_DISTRIBUTION_VALIDATION=1 cargo test --locked -- --nocapture \
  > "$eval_dir/bbt-strict.log" 2>&1

python3 -m venv "$eval_dir/.venv"
"$eval_dir/.venv/bin/python" -m pip install 'numpy==2.4.2'
"$eval_dir/.venv/bin/python" docs/investigations/atrac3/measure.py \
  --candidate "$eval_dir/build-release/atrac3" --stream "$eval_dir/stream" \
  --out "$eval_dir/run-01"
```

The comparison uses `atrac3 -e -br 132|66 in.wav out.at3` for Kai, and `atracdenc -e atrac3 -i in.wav -o out.oma` for BBT's LP2 OMA invocation. Add `--bitrate 64` for pinned LP4, or `--container riff` / `--container raw` for the framing checks. It probes the outputs with `ffprobe -count_packets -show_streams -show_format` and decodes with `ffmpeg -v error -xerror -i FILE -map 0:a:0 -c:a pcm_f32le -f f32le -`. It runs `atrac3 -d ...` separately for Sony-style decoding. `results.json` and fixture WAVs are written to the new output directory.

Local candidate executable is `/Users/mainframe79/Documents/ChatGPT/BBT/atrac3-eval/build-release/atrac3`. The full per-case data are in `verified-pcm/results.json` and the timed trials are in `measurements/results.json` under the same evaluation directory. No connected hardware, controlled listening, cross-platform runtime performance, or direct proprietary decoder result was part of this evaluation.
