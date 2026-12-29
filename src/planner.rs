// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Projection planner — takes (inputs, requested spec) and produces a TranscodePlan.
//!
//! The planner is a pure function over the filesystem state at plan time.
//! It probes each input file and resolves all "inherit from source"
//! fields (None sample_rate, None channels, None width/height) into explicit values.
//! No encoding happens here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::aal;
use crate::gapless;
use crate::graph::{
    EncodeParams, ExecutionGraph, ExecutionNode, GaplessTrim, MediaType, SourceFingerprint,
};
use crate::probe::{probe_media_with_dsd, AudioInfo, MediaInfo};
use crate::spec::TranscodeSpec;

/// A planned job before adapter assignment. Holds resolved params but no adapter yet.
#[derive(Debug, Clone)]
pub struct PlannedJob {
    pub source_path: PathBuf,
    pub output_path: PathBuf,
    pub params: EncodeParams,
    pub assigned_adapter: Option<String>,
    /// Cheap staleness signal captured from the same probe pass — see `SourceFingerprint`.
    pub fingerprint: SourceFingerprint,
}

pub struct TranscodePlan {
    pub jobs: Vec<PlannedJob>,
    /// Files probed but skipped because they already match the requested format.
    pub skipped_count: usize,
}

/// Plan a transcoding batch.
///
/// `force` disables the "already in target format" skip check — every input
/// becomes a job regardless of whether it appears to already match the
/// spec. Callers that have already decided an encode is required (e.g.
/// BakBeat re-rating an MP3 to a lower bitrate, where source and target codec
/// match but bitrate does not) must pass `force = true`; `already_matches_spec`
/// only compares codec + container and would otherwise wrongly skip the file.
///
/// `on_probed` is called after each file: `(current_1_based, total, path, elapsed_ms)`.
pub fn build_plan(
    inputs: &[PathBuf],
    spec: &TranscodeSpec,
    output_dir: &Path,
    output_file: Option<&Path>,
    source_root: Option<&Path>,
    force: bool,
    mut on_probed: impl FnMut(usize, usize, &Path, u64),
) -> Result<TranscodePlan> {
    if output_file.is_some() && inputs.len() != 1 {
        anyhow::bail!("--output-file requires exactly one input after expansion");
    }

    let total = inputs.len();
    let mut jobs = Vec::new();
    let mut skipped_count = 0usize;

    for (idx, input_path) in inputs.iter().enumerate() {
        let probe_start = std::time::Instant::now();
        let source_info = probe_media_with_dsd(input_path, true)?;
        if !spec.preserve_streams {
            on_probed(
                idx + 1,
                total,
                input_path,
                probe_start.elapsed().as_millis() as u64,
            );
        }

        if !force
            && !spec.preserve_streams
            && source_info.already_matches_spec(spec)
            && (spec.media_type != crate::graph::MediaType::Audio
                || spec.preserve_artwork
                || crate::probe::has_only_primary_audio(input_path))
        {
            tracing::debug!(path = ?input_path, "skipping: already in target format");
            skipped_count += 1;
            continue;
        }

        let output_path = output_file.map(Path::to_path_buf).unwrap_or_else(|| {
            resolve_output_path(input_path, source_root, output_dir, &spec.extension)
        });
        if let Ok(existing) = output_path.canonicalize() {
            if existing == input_path.canonicalize()? {
                anyhow::bail!(
                    "transcode output would replace its source: {}",
                    output_path.display()
                );
            }
        }

        let mut params = resolve_params(&source_info, spec)
            .with_context(|| format!("planning {}", input_path.display()))?;
        let fingerprint = fingerprint_source(input_path, &source_info)?;
        if spec.preserve_streams {
            anyhow::ensure!(
                output_path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv")),
                "--preserve-streams requires an .mkv output path"
            );
            let preservation =
                crate::video_preservation::VideoPreservation::prepare(input_path, &params)
                    .with_context(|| {
                        format!("cannot preserve video content in {}", input_path.display())
                    })?;
            params.pixel_format = Some(preservation.pixel_format().to_owned());
            params.frame_rate = None;
            params.video_preservation = Some(preservation);
            anyhow::ensure!(
                fingerprint.still_matches(input_path),
                "source changed while checking stream preservation: {}",
                input_path.display()
            );
            on_probed(
                idx + 1,
                total,
                input_path,
                probe_start.elapsed().as_millis() as u64,
            );
        }
        jobs.push(PlannedJob {
            source_path: input_path.clone(),
            output_path,
            params,
            assigned_adapter: None,
            fingerprint,
        });
    }

    Ok(TranscodePlan {
        jobs,
        skipped_count,
    })
}

/// Convert a `TranscodePlan` (with assigned adapters) into a serializable `ExecutionGraph`.
pub fn plan_to_graph(plan: &TranscodePlan) -> Result<ExecutionGraph> {
    let mut nodes = Vec::new();

    for (seq, job) in plan.jobs.iter().enumerate() {
        let adapter = job
            .assigned_adapter
            .clone()
            .expect("adapters must be assigned before building graph");

        nodes.push(ExecutionNode {
            id: Uuid::new_v4(),
            sequence: seq as u32,
            input_path: job.source_path.clone(),
            input: job.fingerprint.clone(),
            output_path: job.output_path.clone(),
            adapter,
            params: job.params.clone(),
        });
    }

    Ok(ExecutionGraph::new(nodes))
}

/// Build a cheap staleness fingerprint from filesystem metadata plus the
/// probe result already computed for this input — no extra file read.
fn fingerprint_source(path: &Path, source_info: &MediaInfo) -> Result<SourceFingerprint> {
    let meta = std::fs::metadata(path)?;
    let modified_at = meta
        .modified()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now());
    Ok(SourceFingerprint {
        size_bytes: meta.len(),
        modified_at,
        duration_secs: source_info.duration_secs(),
        codec_summary: source_info.codec_summary(),
    })
}

fn resolve_output_path(
    input: &Path,
    source_root: Option<&Path>,
    output_dir: &Path,
    extension: &str,
) -> PathBuf {
    let relative = if let Some(root) = source_root {
        input.strip_prefix(root).unwrap_or(input)
    } else {
        Path::new(input.file_name().unwrap_or(input.as_os_str()))
    };
    let mut output = output_dir.join(relative);
    output.set_extension(extension);
    output
}

/// Resolve spec `Option` fields against probed source info.
/// Every field in `EncodeParams` is explicit after this — no Nones where a
/// concrete value is needed for deterministic encoding.
fn resolve_params(source: &MediaInfo, spec: &TranscodeSpec) -> Result<EncodeParams> {
    let dsd_conversion = match source {
        MediaInfo::Audio(audio) if audio.dsd.is_some() => Some(resolve_dsd(audio, spec)?),
        _ => None,
    };
    // Pull source audio params
    let (src_sample_rate, src_channels, has_audio) = match source {
        MediaInfo::Audio(a) => (a.sample_rate_hz, a.channels, true),
        MediaInfo::Video(v) => {
            let a = v.audio_streams.first();
            (
                a.and_then(|s| s.sample_rate_hz),
                a.and_then(|s| s.channels),
                a.is_some(),
            )
        }
    };

    if spec.sample_rate_hz == Some(0) {
        anyhow::bail!("--sample-rate must be greater than zero");
    }
    // Raw aptX and G.726 do not store their sample rate. Use the rate the
    // corresponding demuxer assumes so these artifacts are self-consistent.
    let output = crate::audio_capabilities::output(&spec.audio_codec);
    if output.and_then(|target| target.video_required) == Some(true)
        && spec.media_type == MediaType::Audio
    {
        anyhow::bail!("codec '{}' requires a video output", spec.audio_codec);
    }
    let transport = output.filter(|target| target.container == spec.container);
    let transport_rate = transport.and_then(|target| target.sample_rate_hz);
    if let (Some(requested), Some(required)) = (spec.sample_rate_hz, transport_rate) {
        if requested != required {
            anyhow::bail!(
                "{} output uses {required} Hz; remove --sample-rate or pass {required}",
                spec.audio_codec
            );
        }
    }
    let transport_bitrate = transport.and_then(|target| target.bitrate_kbps);
    if let (Some(requested), Some(required)) = (spec.audio_bitrate_kbps, transport_bitrate) {
        if requested != required {
            anyhow::bail!("{} output uses {required} kbps", spec.audio_codec);
        }
    }
    let transport_channels = transport.and_then(|target| target.channels);
    if let (Some(requested), Some(required)) = (spec.channels, transport_channels) {
        if requested != required {
            anyhow::bail!("{} output requires {required} channels", spec.audio_codec);
        }
    }
    let sample_rate_hz = match spec
        .sample_rate_hz
        .or(transport_rate)
        .or_else(|| (spec.audio_codec == "opus").then_some(48_000))
        .or(src_sample_rate.filter(|&rate| rate > 0))
        .or_else(|| {
            dsd_conversion
                .as_ref()
                .map(|_| match spec.audio_codec.as_str() {
                    "aac" | "mp3" => 44_100,
                    _ => 88_200,
                })
        }) {
        Some(rate) => rate,
        None if has_audio
            && (matches!(spec.audio_codec.as_str(), "flac" | "alac" | "wav")
                || aal::is_aal_codec(&spec.audio_codec)
                || spec.audio_codec.starts_with("pcm_")) =>
        {
            anyhow::bail!(
                "source sample rate is unknown; specify --sample-rate for lossless output"
            );
        }
        None => 44100,
    };
    if spec.audio_codec == "mp3" && !crate::graph::mp3_sample_rate_supported(sample_rate_hz) {
        anyhow::bail!(
            "{}",
            crate::graph::unsupported_mp3_sample_rate(sample_rate_hz)
        );
    }

    if dsd_conversion.is_some()
        && spec.audio_codec == "aac"
        && !matches!(
            sample_rate_hz,
            7350 | 8000
                | 11025
                | 12000
                | 16000
                | 22050
                | 24000
                | 32000
                | 44100
                | 48000
                | 64000
                | 88200
                | 96000
        )
    {
        anyhow::bail!("AAC cannot encode at {sample_rate_hz} Hz");
    }

    let audio_bit_depth = spec.audio_bit_depth.or_else(|| {
        dsd_conversion.as_ref()?;
        match spec.audio_codec.as_str() {
            "flac" | "alac" | "pcm_s24le" => Some(24),
            "wav" | "pcm_s16le" => Some(16),
            "pcm_s32le" => Some(32),
            _ => None,
        }
    });
    if let Some(bits) = audio_bit_depth {
        crate::graph::sample_format_for_audio_bit_depth(&spec.audio_codec, bits)
            .map_err(|reason| anyhow::anyhow!(reason))?;
    }

    // Pull source video params (for "preserve source" semantics when the spec leaves them None)
    let (src_width, src_height, src_frame_rate) = match source {
        MediaInfo::Audio(_) => (None, None, None),
        MediaInfo::Video(v) => {
            let vs = v.video_streams.first();
            (
                vs.and_then(|s| s.width),
                vs.and_then(|s| s.height),
                vs.and_then(|s| s.frame_rate),
            )
        }
    };

    let gapless_trim = compute_gapless_trim(source);
    if let Some(ref trim) = gapless_trim {
        tracing::debug!(
            encoder_delay = trim.encoder_delay,
            trailing_padding = trim.trailing_padding,
            output_frames = trim.output_frames,
            "iTunSMPB gapless trim applied"
        );
    }

    let channels = spec
        .channels
        .or(transport_channels)
        .or(src_channels)
        .unwrap_or(2);
    if matches!(spec.audio_codec.as_str(), "atrac1" | "atrac3") && sample_rate_hz != 44_100 {
        anyhow::bail!(
            "codec '{}' encodes 44100 Hz only but the output would be {sample_rate_hz} Hz; \
             pass --sample-rate 44100 to resample",
            spec.audio_codec
        );
    }
    if spec.audio_codec == "atrac3p" {
        check_atrac3plus(spec, sample_rate_hz, channels)?;
    }
    let (audio_bitrate_kbps, audio_profile) = if aal::is_aal_codec(&spec.audio_codec) {
        let profile = resolve_aal(source, spec, sample_rate_hz, channels)?;
        (Some(profile.core_kbps), Some(profile.id.to_string()))
    } else {
        (spec.audio_bitrate_kbps, spec.audio_profile.clone())
    };

    Ok(EncodeParams {
        media_type: spec.media_type.clone(),
        container: spec.container.clone(),
        extension: spec.extension.clone(),
        cbr: spec.cbr,
        audio_codec: spec.audio_codec.clone(),
        audio_bitrate_kbps,
        audio_profile,
        sample_rate_hz,
        channels,
        audio_bit_depth,
        dsd_conversion,
        video_codec: spec.video_codec.clone(),
        video_bitrate_kbps: spec.video_bitrate_kbps,
        width: spec.width.or(src_width),
        height: spec.height.or(src_height),
        frame_rate: spec.frame_rate.or(src_frame_rate),
        pixel_format: spec.pixel_format.clone(),
        video_filter: spec.video_filter.clone(),
        video_profile: spec.video_profile.clone(),
        video_level: spec.video_level.clone(),
        poster_artwork_path: spec.poster_artwork_path.clone(),
        hwaccel: spec.hwaccel.clone(),
        movflags: spec.movflags.clone(),
        audio_block_size: spec.audio_block_size,
        preserve_artwork: spec.preserve_artwork,
        video_preservation: None,
        gapless_trim,
        aac_priming: spec.aac_priming,
        extra: BTreeMap::new(),
    })
}

fn resolve_dsd(audio: &AudioInfo, spec: &TranscodeSpec) -> Result<crate::graph::DsdConversion> {
    let supported_target = matches!(
        (spec.audio_codec.as_str(), spec.container.as_str()),
        ("flac", "flac")
            | ("alac", "m4a" | "mp4" | "mov" | "ipod")
            | (
                "wav" | "pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_f32le" | "pcm_f64le",
                "wav"
            )
            | ("mp3", "mp3")
            | ("aac", "m4a" | "mp4" | "mov" | "ipod" | "aac" | "adts")
    );
    if spec.media_type != crate::graph::MediaType::Audio
        || !supported_target
        || spec.aac_priming.is_some()
        || spec.extension.eq_ignore_ascii_case("m4b")
    {
        anyhow::bail!(
            "DSD conversion supports FLAC, ALAC, WAV, MP3 and standard AAC audio outputs"
        );
    }

    let source_channels = audio
        .channels
        .filter(|&channels| channels > 0)
        .ok_or_else(|| anyhow::anyhow!("DSD input has no valid channel count"))?;
    if audio.codec == "dst" && source_channels > 6 {
        anyhow::bail!("the DST decoder supports at most six source channels");
    }
    let declared_layout = audio
        .dsd
        .as_ref()
        .and_then(|dsd| dsd.channel_layout.as_deref());
    let source_layout = match source_channels {
        1 => "mono",
        2 => "stereo",
        _ => declared_layout.ok_or_else(|| {
            anyhow::anyhow!("DSD multichannel input has no recognized speaker layout")
        })?,
    };
    let channels = spec.channels.unwrap_or(source_channels);
    if spec.audio_codec == "mp3" && channels > 2 {
        anyhow::bail!("MP3 supports mono or stereo only; specify --channels 2 to downmix");
    }
    let output_layout = match channels {
        count if count == source_channels => source_layout,
        1 if source_channels > 1 => "mono",
        2 if source_channels > 2 => "stereo",
        _ => anyhow::bail!(
            "DSD conversion can preserve the source layout or downmix to mono or stereo"
        ),
    };
    Ok(crate::graph::DsdConversion {
        decoder: audio.codec.clone(),
        output_layout: output_layout.to_owned(),
        native_dsdiff_metadata: audio.detected_container.as_deref() == Some("dsdiff"),
    })
}

/// Check an ATRAC3plus request against what atracdenc accepts, so that the
/// batch fails at plan time rather than during encoding.
fn check_atrac3plus(spec: &TranscodeSpec, sample_rate_hz: u32, channels: u8) -> Result<()> {
    if spec.media_type != MediaType::Audio || spec.video_codec.is_some() {
        anyhow::bail!("codec 'atrac3p' is audio only");
    }
    if spec.container != "oma" || spec.extension != "oma" {
        anyhow::bail!("codec 'atrac3p' requires --container oma with extension oma");
    }
    if sample_rate_hz != 44_100 {
        anyhow::bail!(
            "ATRAC3plus encodes 44100 Hz only but the output would be {sample_rate_hz} Hz; \
             pass --sample-rate 44100 to resample"
        );
    }
    if !matches!(channels, 1 | 2) {
        anyhow::bail!(
            "ATRAC3plus encoding supports mono or stereo but the output would have \
             {channels} channel(s); pass --channels 2 to convert"
        );
    }
    Ok(())
}

/// Check an AAL request. AAL stores 44.1 kHz / 16-bit / stereo only, and a
/// lossless target must never reduce a source unless the caller says so.
fn resolve_aal(
    source: &MediaInfo,
    spec: &TranscodeSpec,
    sample_rate_hz: u32,
    channels: u8,
) -> Result<&'static aal::Profile> {
    let codec = &spec.audio_codec;
    if spec.media_type != MediaType::Audio || spec.video_codec.is_some() {
        anyhow::bail!("codec '{codec}' is audio only");
    }
    if spec.container != "oma" || !matches!(spec.extension.as_str(), "oma" | "aa3") {
        anyhow::bail!("codec '{codec}' requires --container oma with extension oma or aa3");
    }
    if sample_rate_hz != aal::SAMPLE_RATE_HZ {
        anyhow::bail!(
            "AAL stores 44100 Hz only but the output would be {sample_rate_hz} Hz; \
             pass --sample-rate 44100 to resample (not lossless against the source)"
        );
    }
    if channels != aal::CHANNELS {
        anyhow::bail!(
            "AAL stores stereo only but the output would have {channels} channel(s); \
             pass --channels 2 to convert"
        );
    }
    if spec.audio_bit_depth.is_none() {
        match source {
            MediaInfo::Audio(a) => {
                if let Some(bits) = a
                    .bits_per_sample
                    .filter(|&bits| bits > aal::BITS_PER_SAMPLE)
                {
                    anyhow::bail!(
                        "AAL stores 16-bit only but the source is {bits}-bit; \
                         pass --bit-depth 16 to reduce it"
                    );
                }
            }
            // Stream probing does not report depth for video containers.
            MediaInfo::Video(_) => anyhow::bail!(
                "source bit depth is unknown for video containers; pass --bit-depth 16 for AAL"
            ),
        }
    }
    aal::requested_profile(
        codec,
        spec.audio_profile.as_deref(),
        spec.audio_bitrate_kbps,
    )
}

/// Symphonia lowercases the full iTunes atom domain key.
/// The raw MP4 key is `com.apple.iTunes:iTunSMPB`.
const ITUNSMPB_TAG_KEY: &str = "com.apple.itunes:itunsmpb";

/// Derive iTunSMPB gapless trim for AAC/M4A sources.
///
/// Only applied when the source is an AAC codec in an M4A container with a
/// parseable iTunSMPB tag that carries non-zero trailing padding.
///
/// Output frame count authority (in order):
/// 1. iTunSMPB word 3 (total_pcm_samples) — matches afconvert when present.
/// 2. n_frames − encoder_delay − trailing_padding — fallback when word 3 is absent.
fn compute_gapless_trim(source: &MediaInfo) -> Option<GaplessTrim> {
    let audio = match source {
        MediaInfo::Audio(a) => a,
        MediaInfo::Video(_) => return None,
    };

    if !is_aac_m4a(audio) {
        return None;
    }

    let raw = audio.tags.get(ITUNSMPB_TAG_KEY)?;
    let smpb = gapless::parse_itunsmpb(raw)?;

    if smpb.trailing_padding == 0 {
        return None;
    }

    let output_frames = if let Some(total) = smpb.total_pcm_samples {
        total
    } else {
        let n = audio.n_frames?;
        // n_frames includes priming + valid + trailing; subtract both ends
        n.saturating_sub(smpb.encoder_delay)
            .saturating_sub(smpb.trailing_padding)
    };

    if output_frames == 0 {
        return None;
    }

    Some(GaplessTrim {
        encoder_delay: smpb.encoder_delay,
        trailing_padding: smpb.trailing_padding,
        output_frames,
    })
}

fn is_aac_m4a(audio: &AudioInfo) -> bool {
    audio.container == "m4a" && audio.codec == "aac"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::AudioInfo;
    use std::collections::BTreeMap;

    fn make_aac_m4a(tags: BTreeMap<String, String>, n_frames: Option<u64>) -> MediaInfo {
        MediaInfo::Audio(AudioInfo {
            path: "/tmp/test.m4a".into(),
            container: "m4a".to_string(),
            detected_container: Some("mp4".to_string()),
            codec: "aac".to_string(),
            sample_rate_hz: Some(44100),
            channels: Some(2),
            bits_per_sample: None,
            channel_layout: None,
            channel_layout_status: Default::default(),
            audio_streams: Vec::new(),
            details: Default::default(),
            dsd: None,
            duration_secs: None,
            n_frames,
            bitrate_kbps: None,
            audio_bitrates: Default::default(),
            has_artwork: false,
            profile: None,
            priming_samples: None,
            has_chapters: false,
            tags,
        })
    }

    #[test]
    fn trim_from_total_pcm_samples() {
        // dbpoweramp fixture: total_pcm_samples word is authoritative
        let mut tags = BTreeMap::new();
        tags.insert(
            ITUNSMPB_TAG_KEY.to_string(),
            "00000000 00000840 000003C8 0000000000AE13F8".to_string(),
        );
        let source = make_aac_m4a(tags, Some(11411456));
        let trim = compute_gapless_trim(&source).expect("should compute trim");
        assert_eq!(trim.encoder_delay, 2112);
        assert_eq!(trim.trailing_padding, 968);
        // word 3 (total_pcm_samples) takes precedence → matches afconvert
        assert_eq!(trim.output_frames, 11408376);
    }

    #[test]
    fn trim_fallback_without_total_pcm() {
        // Without word 3, derive from n_frames − delay − trailing
        // n_frames = 2112 + 11408376 + 968 = 11411456
        let mut tags = BTreeMap::new();
        tags.insert(
            ITUNSMPB_TAG_KEY.to_string(),
            "00000000 00000840 000003C8".to_string(),
        );
        let source = make_aac_m4a(tags, Some(11411456));
        let trim = compute_gapless_trim(&source).expect("should compute trim");
        assert_eq!(trim.output_frames, 11408376);
    }

    #[test]
    fn no_trim_when_itunsmpb_absent() {
        let source = make_aac_m4a(BTreeMap::new(), Some(11411456));
        assert!(compute_gapless_trim(&source).is_none());
    }

    #[test]
    fn no_trim_when_trailing_padding_zero() {
        let mut tags = BTreeMap::new();
        tags.insert(
            ITUNSMPB_TAG_KEY.to_string(),
            "00000000 00000840 00000000 0000000000AE13F8".to_string(),
        );
        let source = make_aac_m4a(tags, Some(11411456));
        assert!(compute_gapless_trim(&source).is_none());
    }

    #[test]
    fn no_trim_for_non_m4a_source() {
        let mut tags = BTreeMap::new();
        tags.insert(
            ITUNSMPB_TAG_KEY.to_string(),
            "00000000 00000840 000003C8 0000000000AE13F8".to_string(),
        );
        let source = MediaInfo::Audio(AudioInfo {
            path: "/tmp/test.flac".into(),
            container: "flac".to_string(),
            detected_container: Some("flac".to_string()),
            codec: "flac".to_string(),
            sample_rate_hz: Some(44100),
            channels: Some(2),
            bits_per_sample: Some(16),
            channel_layout: None,
            channel_layout_status: Default::default(),
            audio_streams: Vec::new(),
            details: Default::default(),
            dsd: None,
            duration_secs: None,
            n_frames: Some(11408376),
            bitrate_kbps: None,
            audio_bitrates: Default::default(),
            has_artwork: false,
            profile: None,
            priming_samples: None,
            has_chapters: false,
            tags,
        });
        assert!(compute_gapless_trim(&source).is_none());
    }

    #[test]
    fn dbpoweramp_fixture_frame_count_matches_afconvert() {
        // End-to-end: simulate the failing fixture.
        // ffmpeg decoded 11409344 frames (priming stripped, trailing kept).
        // After trim with output_frames=11408376 → matches afconvert.
        let mut tags = BTreeMap::new();
        tags.insert(
            ITUNSMPB_TAG_KEY.to_string(),
            "00000000 00000840 000003C8 0000000000AE13F8".to_string(),
        );
        let source = make_aac_m4a(tags, Some(11411456));
        let trim = compute_gapless_trim(&source).unwrap();

        // Simulate: ffmpeg decoded (n_frames - encoder_delay) = 11409344 frames
        let ffmpeg_decoded: u64 = 11411456 - 2112; // 11409344
        let after_trim = ffmpeg_decoded.min(trim.output_frames);
        assert_eq!(after_trim, 11408376, "trimmed count must match afconvert");
    }
}
