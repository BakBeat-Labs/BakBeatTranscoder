// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod flaccompagnon;
mod lossprint;
mod pcm;
mod process;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use clap::Args;
use serde::Serialize;
use serde_json::{json, Value};

use crate::{audio_io, binaries, probe};

const MAX_INPUT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_PCM_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CHANNELS: usize = 8;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const PCM_TIMEOUT: Duration = Duration::from_secs(90);
const CONTAINERS: &str = "flac,wav,aiff,mov,matroska,webm";

#[derive(Args, Debug)]
pub struct AnalyzeArgs {
    /// Local audio file.
    input: PathBuf,

    /// Zero-based audio stream ordinal.
    #[arg(long, default_value_t = 0)]
    audio_stream: usize,
}

#[derive(Serialize)]
struct Finding {
    status: &'static str,
    reason: Option<&'static str>,
    evidence: Value,
}

impl Finding {
    fn measured(detected: bool) -> Self {
        Self {
            status: if detected {
                "evidence_detected"
            } else {
                "no_evidence_detected"
            },
            reason: None,
            evidence: Value::Null,
        }
    }

    fn unavailable(reason: &'static str) -> Self {
        Self {
            status: "unavailable",
            reason: Some(reason),
            evidence: Value::Null,
        }
    }

    fn inconclusive(reason: &'static str) -> Self {
        Self {
            status: "inconclusive",
            reason: Some(reason),
            evidence: Value::Null,
        }
    }

    fn failed(reason: &'static str, error: anyhow::Error) -> Self {
        tracing::debug!(reason, error = %format!("{error:#}"), "audio authenticity step failed");
        Self::unavailable(reason)
    }
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    source: Value,
    pcm: Value,
    engines: Value,
    coverage: Value,
    prior_lossy_encoding: Finding,
    expanded_pcm_bit_depth: Finding,
    restricted_bandwidth: Finding,
}

impl Report {
    fn unavailable(&mut self, reason: &'static str) {
        self.prior_lossy_encoding = Finding::unavailable(reason);
        self.expanded_pcm_bit_depth = Finding::unavailable(reason);
        self.restricted_bandwidth = Finding::unavailable(reason);
    }
}

pub fn run(args: &AnalyzeArgs) -> Result<()> {
    let path = audio_io::local_file(&args.input)?;
    let ffmpeg = binaries::find_ffmpeg();
    let ffprobe = binaries::find_ffprobe();
    let bundled_lossprint = binaries::bundled_lossprint();
    let pin = lossprint::pin();
    let rate_pin = &lock()["flaccompagnon_pcm"];
    let mut report = Report {
        schema_version: 1,
        source: json!({"path": path.to_string_lossy(), "audio_stream": args.audio_stream}),
        pcm: Value::Null,
        engines: json!({
            "bbt_version": env!("CARGO_PKG_VERSION"),
            "ffmpeg": { "version": version(ffmpeg.as_deref(), "ffmpeg") },
            "ffprobe": { "version": version(ffprobe.as_deref(), "ffprobe") },
            "lossprint": {
                "pinned_version": pin["version"], "model_version": pin["model"]["version"],
                "source_revision": pin["revision"], "model_sha256": pin["model"]["sha256"],
                "pinned_executable_sha256": lossprint::platform_pin(&pin)["executable_sha256"],
                "installation": if bundled_lossprint.is_some() { "bundled" } else { "missing" },
            },
            "flaccompagnon_pcm": { "source_revision": rate_pin["revision"], "rustfft": rate_pin["rustfft"] },
        }),
        coverage: json!({
            "input_demuxers": CONTAINERS.split(',').collect::<Vec<_>>(),
            "max_input_bytes": MAX_INPUT_BYTES, "max_decoded_wav_bytes_exclusive": MAX_PCM_BYTES,
            "max_channels": MAX_CHANNELS, "max_sample_rate_hz": lossprint::MAX_RATE,
            "prior_lossy_encoding": {
                "input": "integer_lossless_pcm", "min_seconds": lossprint::MIN_SECONDS,
                "channels": [1, 2], "accepted_sample_rate_hz": [lossprint::MIN_RATE, lossprint::MAX_RATE],
                "model_card_validated_sample_rate_hz": [44100, 192000],
                "model_card_validated_integer_bits": [16, 24], "max_windows": 6, "window_seconds": 14.5,
            },
            "expanded_pcm_bit_depth": {
                "input": "integer_lossless_pcm_with_known_depth", "max_bits": 32,
                "measurement": "ffmpeg_astats_and_exact_zero_low_bit_check", "whole_stream": true,
            },
            "restricted_bandwidth": {
                "input": "lossless_pcm", "min_sample_rate_hz_exclusive": flaccompagnon::HIRES_RATE,
                "max_windows_per_channel": flaccompagnon::MAX_WINDOWS,
            },
        }),
        prior_lossy_encoding: Finding::unavailable("analysis_not_run"),
        expanded_pcm_bit_depth: Finding::unavailable("analysis_not_run"),
        restricted_bandwidth: Finding::unavailable("analysis_not_run"),
    };
    if path.metadata()?.len() > MAX_INPUT_BYTES {
        report.unavailable("input_size_limit");
    } else if let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg, ffprobe) {
        analyze(
            args,
            bundled_lossprint.as_deref(),
            &path,
            &ffmpeg,
            &ffprobe,
            &mut report,
        );
    } else {
        report.unavailable("ffmpeg_or_ffprobe_missing");
    }
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}

fn analyze(
    args: &AnalyzeArgs,
    lossprint_tool: Option<&Path>,
    path: &Path,
    ffmpeg: &Path,
    ffprobe: &Path,
    report: &mut Report,
) {
    let stream = match inspect(ffprobe, path, args.audio_stream) {
        Ok(stream) => stream,
        Err(error) => {
            report.unavailable("audio_stream_probe_failed");
            tracing::debug!(%error, "audio authenticity stream probe failed");
            return;
        }
    };
    let bits = stream.integer_bits;
    report.source["stream_index"] = json!(stream.index);
    report.source["codec"] = json!(stream.codec);
    report.source["sample_rate_hz"] = json!(stream.rate);
    report.source["channels"] = json!(stream.channels);
    report.source["integer_bits"] = json!(bits);

    if !(1..=MAX_CHANNELS).contains(&stream.channels)
        || !(1..=lossprint::MAX_RATE).contains(&stream.rate)
    {
        report.unavailable("unsupported_pcm_geometry");
        return;
    }
    let Some(encoding) = stream.encoding() else {
        report.unavailable("unsupported_codec_or_precision");
        return;
    };
    let work = match tempfile::tempdir() {
        Ok(work) => work,
        Err(error) => {
            report.unavailable("temporary_directory_failed");
            tracing::debug!(%error, "audio authenticity temp directory failed");
            return;
        }
    };
    let wav = work.path().join("audio.wav");
    if let Err(error) = decode(ffmpeg, path, &stream, encoding, &wav) {
        report.unavailable("pcm_decode_failed");
        tracing::debug!(%error, "audio authenticity decode failed");
        return;
    }
    let mut meter = (stream.rate > flaccompagnon::HIRES_RATE)
        .then(|| flaccompagnon::UpsamplingMeter::new(stream.channels));
    let pcm = match pcm::measure(&wav, encoding, stream.rate, stream.channels, meter.as_mut()) {
        Ok(pcm) => pcm,
        Err(error) => {
            report.unavailable(if wav.metadata().is_ok_and(|m| m.len() >= MAX_PCM_BYTES) {
                "decoded_pcm_size_limit"
            } else {
                "invalid_decoded_pcm"
            });
            tracing::debug!(%error, "audio authenticity PCM read failed");
            return;
        }
    };
    report.pcm = json!({
        "codec": encoding.codec(), "frames": pcm.frames, "sample_rate_hz": stream.rate,
        "channels": stream.channels, "duration_seconds": pcm.frames as f64 / f64::from(stream.rate),
    });
    report.prior_lossy_encoding = match lossprint_tool {
        None => Finding::unavailable("lossprint_missing_from_installation"),
        Some(_) if bits.is_none() => Finding::unavailable("lossprint_requires_integer_pcm"),
        Some(_) if stream.channels > 2 || stream.rate < lossprint::MIN_RATE => {
            Finding::unavailable("lossprint_unsupported_geometry")
        }
        Some(_) if pcm.frames < u64::from(stream.rate) * lossprint::MIN_SECONDS => {
            Finding::unavailable("lossprint_input_too_short")
        }
        Some(_) if !pcm.varies => Finding::inconclusive("constant_or_silent_pcm"),
        Some(tool) => lossprint::analyze(tool, work.path()),
    };
    report.expanded_pcm_bit_depth = match bits {
        None => Finding::unavailable("integer_precision_unavailable"),
        Some(_) if !pcm.varies => Finding::inconclusive("constant_or_silent_pcm"),
        Some(bits) => depth(ffmpeg, &wav, bits, &pcm),
    };
    report.restricted_bandwidth = match meter {
        Some(meter) if pcm.varies => flaccompagnon::finish(meter, stream.rate),
        Some(_) => Finding::inconclusive("constant_or_silent_pcm"),
        None => Finding::unavailable("sample_rate_outside_qualified_bandwidth_check"),
    };
}

struct Stream {
    index: u32,
    codec: String,
    channels: usize,
    rate: u32,
    integer_bits: Option<u32>,
}

impl Stream {
    fn encoding(&self) -> Option<pcm::Encoding> {
        match self.codec.as_str() {
            "pcm_f32le" | "pcm_f32be" => Some(pcm::Encoding::F32),
            "pcm_f64le" | "pcm_f64be" => Some(pcm::Encoding::F64),
            _ => self.integer_bits.and_then(pcm::Encoding::integer),
        }
    }
}

fn inspect(ffprobe: &Path, source: &Path, ordinal: usize) -> Result<Stream> {
    let output = process::checked(process::capture(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-max_alloc",
                "67108864",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                CONTAINERS,
                "-select_streams",
                &format!("a:{ordinal}"),
                "-show_entries",
                "stream=index,codec_name,channels,sample_rate,bits_per_sample,bits_per_raw_sample",
                "-of",
                "json",
                "-i",
            ])
            .arg(source),
        PROBE_TIMEOUT,
    )?)?;
    let value: Value = serde_json::from_slice(&output.stdout)?;
    let entries = value["streams"]
        .as_array()
        .context("missing stream details")?;
    let [entry] = entries.as_slice() else {
        anyhow::bail!("audio stream ordinal {ordinal} did not select one stream");
    };
    let codec = entry["codec_name"].as_str().unwrap_or("unknown");
    let integer = matches!(
        codec,
        "flac"
            | "alac"
            | "pcm_u8"
            | "pcm_s8"
            | "pcm_s16le"
            | "pcm_s16be"
            | "pcm_s24le"
            | "pcm_s24be"
            | "pcm_s32le"
            | "pcm_s32be"
    );
    Ok(Stream {
        index: u32::try_from(entry["index"].as_u64().context("missing stream index")?)?,
        codec: codec.to_owned(),
        channels: usize::try_from(entry["channels"].as_u64().unwrap_or(0))?,
        rate: entry["sample_rate"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        integer_bits: integer
            .then(|| probe::ffprobe_integer_bits(entry))
            .flatten(),
    })
}

fn ffmpeg_input(tool: &Path, level: &str, demuxers: &str, input: &Path) -> Command {
    let mut command = Command::new(tool);
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            level,
            "-nostats",
            "-xerror",
            "-max_alloc",
            "67108864",
            "-filter_threads",
            "1",
            "-threads",
            "1",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            demuxers,
            "-i",
        ])
        .arg(input);
    command
}

fn decode(
    tool: &Path,
    source: &Path,
    stream: &Stream,
    encoding: pcm::Encoding,
    wav: &Path,
) -> Result<()> {
    process::checked(process::capture(
        ffmpeg_input(tool, "error", CONTAINERS, source)
            .args([
                "-map",
                &format!("0:{}", stream.index),
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-bitexact",
                "-c:a",
                encoding.codec(),
                "-f",
                "wav",
                "-fs",
                &MAX_PCM_BYTES.to_string(),
                "-n",
            ])
            .arg(wav),
        PCM_TIMEOUT,
    )?)?;
    Ok(())
}

fn depth(tool: &Path, wav: &Path, bits: u32, pcm: &pcm::Measurements) -> Finding {
    match astats(tool, wav, &pcm.exact_bits_by_channel) {
        Ok(stats) => {
            let max = pcm.exact_bits_by_channel.iter().copied().max().unwrap_or(0);
            if max > bits {
                let mut finding =
                    Finding::inconclusive("declared_precision_disagrees_with_samples");
                finding.evidence = depth_evidence(bits, pcm, stats, max);
                return finding;
            }
            let mut finding = Finding::measured(max < bits);
            finding.evidence = depth_evidence(bits, pcm, stats, max);
            finding
        }
        Err(error) => Finding::failed("ffmpeg_astats_unavailable_or_failed", error),
    }
}

fn depth_evidence(bits: u32, pcm: &pcm::Measurements, stats: Vec<Vec<u32>>, max: u32) -> Value {
    json!({
        "declared_integer_bits": bits, "exact_effective_bits": max,
        "exact_effective_bits_by_channel": pcm.exact_bits_by_channel,
        "zero_low_bits_within_declared_depth": bits.checked_sub(max),
        "astats_bit_depth_fields_by_channel": stats, "frames": pcm.frames,
    })
}

fn astats(tool: &Path, wav: &Path, exact: &[u32]) -> Result<Vec<Vec<u32>>> {
    let output = process::checked(process::capture(
        ffmpeg_input(tool, "info", "wav", wav).args([
            "-map",
            "0:a:0",
            "-af",
            "aformat=sample_fmts=s32,astats=measure_perchannel=Bit_depth:measure_overall=none",
            "-f",
            "null",
            "-",
        ]),
        PCM_TIMEOUT,
    )?)?;
    let log = String::from_utf8_lossy(&output.stderr);
    let fields = log
        .lines()
        .filter(|line| line.starts_with("[Parsed_astats_"))
        .filter_map(|line| line.split_once("] Bit depth: ").map(|(_, fields)| fields))
        .map(|fields| {
            fields
                .split('/')
                .map(str::parse)
                .collect::<std::result::Result<Vec<u32>, _>>()
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // FFmpeg's third field counts down to the lowest *varying* bit. An
    // always-one LSB can therefore look unused. The integer OR mask checks
    // that the low bits really are zero, without changing the input samples.
    ensure!(
        fields.len() == exact.len()
            && fields
                .iter()
                .zip(exact)
                .all(|(f, &bits)| { f.len() == 4 && f.iter().all(|&n| n <= 32) && f[2] <= bits }),
        "missing or inconsistent FFmpeg astats bit-depth evidence"
    );
    Ok(fields)
}

fn version(path: Option<&Path>, kind: &str) -> Option<String> {
    let path = path?;
    let output =
        process::checked(process::capture(Command::new(path).arg("-version"), PROBE_TIMEOUT).ok()?)
            .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .next()?
        .strip_prefix(&format!("{kind} version "))?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

fn lock() -> &'static Value {
    static LOCK: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| {
        let manifest: Value =
            serde_json::from_str(include_str!("../../toolchain/toolchain.lock.json"))
                .expect("valid toolchain lock JSON");
        manifest["audio_authenticity"].clone()
    })
}
