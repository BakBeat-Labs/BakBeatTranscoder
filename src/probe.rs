// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Media probing.
//!
//! Symphonia supplies native audio measurements where available. FFprobe
//! expands container and codec coverage without linking against FFmpeg.
//!
//! Video files: probed via ffprobe (ships with FFmpeg). ffprobe is called as
//! an external subprocess; its output is parsed from JSON. This keeps the
//! licensing boundary clean — we call a binary, we don't link a library.
//!
//! Entry point: `probe_media(path)` routes to the right prober automatically.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::CodecType;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTagKey, Value};
use symphonia::core::probe::Hint;

use crate::aal;
use crate::binaries;
use crate::dsdiff;
use crate::mp4_aac::{self, AudiobookFacts};
use crate::spec::TranscodeSpec;

// ── Public types ──────────────────────────────────────────────────────────────

/// Result of probing any media file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "media_type", rename_all = "snake_case")]
pub enum MediaInfo {
    Audio(AudioInfo),
    Video(VideoInfo),
}

/// Probe result for an audio file (Symphonia-based).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioInfo {
    pub path: PathBuf,
    /// Container format from file extension (e.g. "flac", "mp3", "m4a").
    /// Kept for consumer compatibility; this is not content-derived identity.
    pub container: String,
    /// Container identity detected from file content, independent of filename.
    /// Values are normalized container families such as `flac`, `mp3`, `mp4`,
    /// `wav`, `asf`, `ogg`, `aiff`, or `matroska`. `None` means unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_container: Option<String>,
    /// Codec string (e.g. "mp3", "aac", "flac", "vorbis", "alac", "pcm_s16le")
    pub codec: String,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u8>,
    #[serde(default)]
    pub channel_layout: Option<String>,
    #[serde(default)]
    pub channel_layout_status: ChannelLayoutStatus,
    #[serde(default)]
    pub audio_streams: Vec<AudioStream>,
    #[serde(flatten)]
    pub details: InspectionDetails,
    pub bits_per_sample: Option<u32>,
    /// Native one-bit audio facts, present for DSF and DSDIFF inspection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsd: Option<DsdInfo>,
    pub duration_secs: Option<f64>,
    /// Total frame count from the container (includes encoder priming + trailing padding for AAC).
    /// Used for gapless trim calculations when iTunSMPB total_pcm_samples is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n_frames: Option<u64>,
    /// Legacy bitrate projection in kbps. See the audio inspection contract.
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "AudioBitrates::is_empty")]
    pub audio_bitrates: AudioBitrates,
    /// Whether the source carries an embedded picture (cover art, FLAC PICTURE
    /// block, MP4 covr / attached_pic, ID3 APIC). Used to decide whether the
    /// transcode graph needs to preserve a video/image stream.
    pub has_artwork: bool,
    /// AAC profile when known (`LC`, `HE-AAC`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Encoder delay in PCM samples from the MP4 edit list (or equivalent).
    /// `null` when this file is not ISO-BMFF or priming could not be read —
    /// BakBeat must not treat `null` as Shuffle-ready.
    pub priming_samples: Option<u64>,
    #[serde(default)]
    pub has_chapters: bool,
    pub tags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioBitrates {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoded_audio: Option<AudioRate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whole_file_average: Option<AudioRate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncompressed_audio: Option<AudioRate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nominal_core: Option<AudioRate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<BitrateMode>,
}

impl AudioBitrates {
    fn is_empty(&self) -> bool {
        self.encoded_audio.is_none()
            && self.whole_file_average.is_none()
            && self.uncompressed_audio.is_none()
            && self.nominal_core.is_none()
            && self.mode.is_none()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AudioRate {
    pub bps: u64,
    pub source: AudioRateSource,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRateSource {
    SampleGeometry,
    FileSizeAndDuration,
    PayloadSizeAndDuration,
    CodecDeclaredAverage,
    NominalCoreProfile,
    FfprobeStream,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitrateMode {
    Constant,
}

fn sample_throughput(
    rate: Option<u32>,
    channels: Option<u8>,
    bits: Option<u32>,
) -> Option<AudioRate> {
    let bps = u64::from(rate?)
        .checked_mul(u64::from(channels?))?
        .checked_mul(u64::from(bits?))?;
    (bps > 0).then_some(AudioRate {
        bps,
        source: AudioRateSource::SampleGeometry,
    })
}

fn average_rate(bytes: u64, duration: f64, source: AudioRateSource) -> Option<AudioRate> {
    let bps = (bytes as f64 * 8.0 / duration).round();
    (bps.is_finite() && bps >= 1.0 && bps < u64::MAX as f64).then_some(AudioRate {
        bps: bps as u64,
        source,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsdInfo {
    /// One-bit samples per channel per second.
    pub sample_rate_hz: u32,
    pub compression: DsdCompression,
    #[serde(default)]
    pub channel_layout: Option<String>,
    /// DSF fmt channel type, including unrecognized codes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_type: Option<u32>,
    /// DSDIFF CHNL identifiers in file order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_ids: Option<Vec<String>>,
    /// DSDIFF LSCO code, including the unspecified value 65535.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudspeaker_config: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsdCompression {
    Raw,
    Dst,
}

/// Probe result for a video file (ffprobe-based).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoInfo {
    pub path: PathBuf,
    /// Primary container format from ffprobe (e.g. "mp4", "mov", "mkv").
    /// Kept for consumer compatibility; use `detected_container` for a
    /// normalized content-derived family.
    pub container: String,
    /// Normalized container identity detected from the stream metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_container: Option<String>,
    pub duration_secs: Option<f64>,
    pub video_streams: Vec<VideoStream>,
    pub audio_streams: Vec<AudioStream>,
    #[serde(flatten)]
    pub details: InspectionDetails,
    pub tags: BTreeMap<String, String>,
}

/// Container-level inventory shared by audio and video inspection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InspectionDetails {
    /// False when the stream inventory is limited to native audio facts.
    #[serde(default)]
    pub stream_inventory_complete: bool,
    #[serde(default)]
    pub container_tags: BTreeMap<String, String>,
    #[serde(default)]
    pub embedded_lyrics: Vec<crate::lyrics::EmbeddedLyrics>,
    #[serde(default)]
    pub artwork: Vec<ArtworkStream>,
    #[serde(default)]
    pub chapters: Vec<InspectionChapter>,
    #[serde(default)]
    pub other_streams: Vec<OtherStream>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtworkStream {
    pub index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectionChapter {
    pub start_secs: Option<f64>,
    pub end_secs: Option<f64>,
    pub title: Option<String>,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtherStream {
    pub index: Option<u32>,
    pub kind: Option<String>,
    pub codec: Option<String>,
    pub duration_secs: Option<f64>,
    pub disposition: BTreeMap<String, bool>,
    pub tags: BTreeMap<String, String>,
}

/// A single video stream within a container.
///
/// These are measured facts from ffprobe, not requested encoder settings.
/// Unknown values stay `None`; no defaults are invented.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoStream {
    #[serde(default)]
    pub index: Option<u32>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    #[serde(default)]
    pub disposition: BTreeMap<String, bool>,
    pub codec: String,
    /// Codec profile as reported by ffprobe (for example `High`,
    /// `Constrained Baseline`, or `Simple Profile`). Representation is
    /// codec-specific; see `docs/contracts/BBT-Video-Inspection-and-Verification.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Codec-specific level as reported by ffprobe, kept as a string so the
    /// original representation is preserved. H.264 levels are tenths
    /// (`30` means 3.0); MPEG-4 Part 2 levels are small integers (`1` means
    /// Level 1). They are not interchangeable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_format: Option<String>,
    /// Encoded bit depth where reliably observable from stream metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
    /// Sample (pixel) aspect ratio as reported by ffprobe, e.g. `1:1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_aspect_ratio: Option<String>,
    /// Display aspect ratio as reported by ffprobe, e.g. `4:3`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_aspect_ratio: Option<String>,
    #[serde(default)]
    pub average_frame_rate: Option<String>,
    #[serde(default)]
    pub nominal_frame_rate: Option<String>,
    #[serde(default)]
    pub color_range: Option<String>,
    #[serde(default)]
    pub color_space: Option<String>,
    #[serde(default)]
    pub color_transfer: Option<String>,
    #[serde(default)]
    pub color_primaries: Option<String>,
    #[serde(default)]
    pub field_order: Option<String>,
    #[serde(default)]
    pub rotation_degrees: Option<i32>,
}

/// Whether inspection obtained speaker identities.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelLayoutStatus {
    Known,
    /// The inspected headers or backend did not establish speaker identities.
    Unknown,
    /// Speaker layout data was unavailable from the native inventory.
    #[default]
    Unavailable,
}

impl ChannelLayoutStatus {
    fn inspected(layout: Option<&str>) -> Self {
        if layout.is_some() {
            Self::Known
        } else {
            Self::Unknown
        }
    }
}

/// A single audio stream within a container.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioStream {
    #[serde(default)]
    pub index: Option<u32>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priming_samples: Option<u64>,
    /// Total samples on the native track clock when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_frames: Option<u64>,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    #[serde(default)]
    pub disposition: BTreeMap<String, bool>,
    pub codec: String,
    /// Audio codec profile as reported by ffprobe (for example AAC `LC`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u8>,
    #[serde(default)]
    pub channel_layout: Option<String>,
    #[serde(default)]
    pub channel_layout_status: ChannelLayoutStatus,
    #[serde(default)]
    pub bits_per_sample: Option<u32>,
    #[serde(default)]
    pub sample_format: Option<String>,
    #[serde(default)]
    pub bit_rate_bps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsd: Option<DsdInfo>,
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "AudioBitrates::is_empty")]
    pub audio_bitrates: AudioBitrates,
}

impl AudioInfo {
    fn primary_stream(&self) -> AudioStream {
        let stream_rate = self.audio_bitrates.encoded_audio;
        AudioStream {
            codec: self.codec.clone(),
            profile: self.profile.clone(),
            sample_rate_hz: self.sample_rate_hz,
            channels: self.channels,
            channel_layout: self.channel_layout.clone(),
            channel_layout_status: self.channel_layout_status,
            bits_per_sample: self.bits_per_sample,
            duration_secs: self.duration_secs,
            priming_samples: self.priming_samples,
            n_frames: self.n_frames,
            dsd: self.dsd.clone(),
            bit_rate_bps: stream_rate.map(|rate| rate.bps),
            bitrate_kbps: stream_rate.and_then(|rate| u32::try_from(rate.bps / 1000).ok()),
            audio_bitrates: AudioBitrates {
                whole_file_average: None,
                ..self.audio_bitrates.clone()
            },
            ..Default::default()
        }
    }

    fn add_native_streams(&mut self, json: &serde_json::Value, streams: &[serde_json::Value]) {
        let mut audio_streams = collect_audio_streams(streams);
        let Some(primary) = audio_streams.first_mut() else {
            return;
        };
        if self.codec == primary.codec {
            self.channel_layout.clone_from(&primary.channel_layout);
            self.channel_layout_status = primary.channel_layout_status;
            let native = self.primary_stream();
            if let Some(native_stream) = self.audio_streams.first() {
                for (key, value) in &native_stream.tags {
                    primary
                        .tags
                        .entry(key.clone())
                        .or_insert_with(|| value.clone());
                }
            }
            primary.sample_rate_hz = native.sample_rate_hz.or(primary.sample_rate_hz);
            primary.channels = native.channels.or(primary.channels);
            primary.bits_per_sample = native.bits_per_sample.or(primary.bits_per_sample);
            primary.duration_secs = primary.duration_secs.or(native.duration_secs);
            primary.n_frames = native.n_frames;
            primary.profile = native.profile.or_else(|| primary.profile.take());
            if native.audio_bitrates.encoded_audio.is_some() {
                primary.audio_bitrates.encoded_audio = native.audio_bitrates.encoded_audio;
                primary.bit_rate_bps = native.bit_rate_bps;
                primary.bitrate_kbps = native.bitrate_kbps;
            }
            primary.audio_bitrates.uncompressed_audio = native
                .audio_bitrates
                .uncompressed_audio
                .or(primary.audio_bitrates.uncompressed_audio);
            primary.audio_bitrates.mode =
                native.audio_bitrates.mode.or(primary.audio_bitrates.mode);
            self.sample_rate_hz = primary.sample_rate_hz;
            self.channels = primary.channels;
            self.profile.clone_from(&primary.profile);
            self.duration_secs = self.duration_secs.or(primary.duration_secs);
            self.audio_bitrates.encoded_audio = self
                .audio_bitrates
                .encoded_audio
                .or(primary.audio_bitrates.encoded_audio);
        }
        self.details = inspection_details(json, streams, true);
        self.has_artwork |= !self.details.artwork.is_empty();
        self.has_chapters |= !self.details.chapters.is_empty();
        for (key, value) in ffprobe_format_tags(&json["format"]) {
            self.tags.entry(key).or_insert(value);
        }
        for (key, value) in &primary.tags {
            self.tags
                .entry(key.to_lowercase())
                .or_insert_with(|| value.clone());
        }
        self.audio_streams = audio_streams;
    }

    pub(crate) fn finish_inspection(&mut self) {
        add_mp4_stream_details(
            &self.path,
            self.detected_container.as_deref(),
            &mut self.audio_streams,
        );
        if let Some(primary) = self.audio_streams.first_mut() {
            self.priming_samples = self.priming_samples.or(primary.priming_samples);
            primary.priming_samples = self.priming_samples;
        }
        if self.detected_container.as_deref() == Some("oma") {
            match crate::audio_io::oma::inspect_tag(&self.path) {
                Ok(Some(tag)) => {
                    self.tags.extend(crate::id3_metadata::text_fields(&tag));
                    self.has_artwork |= tag.pictures().any(|picture| !picture.data.is_empty());
                    if self.details.chapters.is_empty() {
                        self.details.chapters =
                            tag.chapters().map(inspection_id3_chapter).collect();
                        self.has_chapters |= !self.details.chapters.is_empty();
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, path = ?self.path, "Ignoring unreadable optional OMA metadata")
                }
            }
        }
        crate::lyrics::inspect(
            &self.path,
            self.detected_container.as_deref(),
            &self.details.container_tags,
            self.audio_streams
                .iter()
                .map(|stream| (stream.index, &stream.tags)),
            &mut self.details.embedded_lyrics,
        );
        self.add_presence_only_artwork();
    }

    pub(crate) fn omit_count_only_layout(&mut self) {
        self.channel_layout = None;
        self.channel_layout_status = ChannelLayoutStatus::Unknown;
        for stream in &mut self.audio_streams {
            stream.channel_layout = None;
            stream.channel_layout_status = ChannelLayoutStatus::Unknown;
        }
    }

    fn add_presence_only_artwork(&mut self) {
        if self.has_artwork && self.details.artwork.is_empty() {
            self.details.artwork.push(ArtworkStream {
                index: None,
                codec: None,
                width: None,
                height: None,
            });
        }
    }
}

// ── MediaInfo helpers ─────────────────────────────────────────────────────────

impl VideoInfo {
    fn finish_inspection(&mut self) {
        add_mp4_stream_details(
            &self.path,
            self.detected_container.as_deref(),
            &mut self.audio_streams,
        );
        let streams = self.audio_streams.iter().map(|stream| (stream.index, &stream.tags))
            .chain(
                self.video_streams.iter().map(|stream| (stream.index, &stream.tags))
            );
        crate::lyrics::inspect(
            &self.path,
            self.detected_container.as_deref(),
            &self.details.container_tags,
            streams,
            &mut self.details.embedded_lyrics,
        );
    }
}

impl MediaInfo {
    /// Whether this file already matches the requested target format.
    /// Used by the planner to skip no-op transcodes.
    pub fn already_matches_spec(&self, spec: &TranscodeSpec) -> bool {
        use crate::graph::MediaType;
        use crate::mp4_aac::{containers_match_audiobook, is_zero_priming_aac_m4b_target};
        match (self, &spec.media_type) {
            // AAL files are lossless: they match unless the caller names a
            // different core profile (by name or by core bitrate).
            (MediaInfo::Audio(a), MediaType::Audio) if aal::is_aal_codec(&spec.audio_codec) => {
                let profile_matches = (spec.audio_profile.is_none()
                    && spec.audio_bitrate_kbps.is_none())
                    || aal::requested_profile(
                        &spec.audio_codec,
                        spec.audio_profile.as_deref(),
                        spec.audio_bitrate_kbps,
                    )
                    .is_ok_and(|p| a.profile.as_deref() == Some(p.id));
                a.codec == spec.audio_codec
                    && a.detected_container.as_deref() == Some(spec.container.as_str())
                    && a.container.eq_ignore_ascii_case(&spec.extension)
                    && spec
                        .sample_rate_hz
                        .map_or(true, |rate| a.sample_rate_hz == Some(rate))
                    && spec.channels.map_or(true, |c| a.channels == Some(c))
                    && spec
                        .audio_bit_depth
                        .map_or(true, |bits| a.bits_per_sample == Some(bits))
                    && profile_matches
            }
            (MediaInfo::Audio(a), MediaType::Audio) => {
                if !a.codec.eq_ignore_ascii_case(&spec.audio_codec)
                    || !a.detected_container.as_deref().is_some_and(|actual| {
                        crate::verifier::container_matches(&spec.container, &spec.extension, actual)
                    })
                    || spec
                        .sample_rate_hz
                        .is_some_and(|rate| a.sample_rate_hz != Some(rate))
                    || spec
                        .channels
                        .is_some_and(|channels| a.channels != Some(channels))
                    || spec
                        .audio_bit_depth
                        .is_some_and(|bits| a.bits_per_sample != Some(bits))
                    || spec
                        .audio_bitrate_kbps
                        .is_some_and(|rate| a.bitrate_kbps != Some(rate))
                    || (spec.audio_bitrate_kbps.is_some() && requires_unverified_cbr(spec))
                    || spec.audio_block_size.is_some()
                    || spec.audio_profile.is_some()
                    || spec.movflags.is_some()
                    || (!spec.preserve_artwork && (a.has_artwork || a.has_chapters))
                {
                    return false;
                }
                if is_zero_priming_aac_m4b_target(
                    true,
                    &spec.audio_codec,
                    &spec.container,
                    &spec.extension,
                    spec.aac_priming,
                ) {
                    let profile_ok = a
                        .profile
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("LC"));
                    let priming_ok = a.priming_samples == Some(0);
                    return a.container.eq_ignore_ascii_case(&spec.extension)
                        && containers_match_audiobook(
                            &a.container,
                            &spec.container,
                            &spec.extension,
                        )
                        && profile_ok
                        && priming_ok;
                }
                a.container.eq_ignore_ascii_case(&spec.container)
                    && a.container.eq_ignore_ascii_case(&spec.extension)
                    && spec.aac_priming.map_or(true, |samples| {
                        a.priming_samples == Some(u64::from(samples))
                    })
            }
            (MediaInfo::Video(v), MediaType::Video) => {
                let Some(audio) = v.audio_streams.first() else {
                    return false;
                };
                let Some(video) = v.video_streams.first() else {
                    return false;
                };
                v.container.eq_ignore_ascii_case(&spec.container)
                    && v.path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(&spec.extension))
                    && audio.codec.eq_ignore_ascii_case(&spec.audio_codec)
                    && spec
                        .sample_rate_hz
                        .map_or(true, |rate| audio.sample_rate_hz == Some(rate))
                    && spec
                        .channels
                        .map_or(true, |channels| audio.channels == Some(channels))
                    && spec
                        .audio_bitrate_kbps
                        .map_or(true, |rate| audio.bitrate_kbps == Some(rate))
                    && !(spec.audio_bitrate_kbps.is_some() && requires_unverified_cbr(spec))
                    && spec
                        .video_codec
                        .as_deref()
                        .map_or(true, |codec| video.codec.eq_ignore_ascii_case(codec))
                    && spec
                        .video_bitrate_kbps
                        .map_or(true, |rate| video.bitrate_kbps == Some(rate))
                    && spec.width.map_or(true, |width| video.width == Some(width))
                    && spec
                        .height
                        .map_or(true, |height| video.height == Some(height))
                    && spec
                        .frame_rate
                        .map_or(true, |rate| video.frame_rate == Some(rate))
                    && spec
                        .pixel_format
                        .as_deref()
                        .map_or(true, |format| video.pixel_format.as_deref() == Some(format))
                    && spec.video_filter.is_none()
                    && spec.video_profile.is_none()
                    && spec.video_level.is_none()
                    && spec.audio_profile.is_none()
                    && spec.poster_artwork_path.is_none()
                    && spec.movflags.is_none()
                    && spec.audio_block_size.is_none()
                    && spec.aac_priming.is_none()
                    && spec.audio_bit_depth.is_none()
            }
            // Media type mismatch — never a pass-through
            _ => false,
        }
    }

    pub fn duration_secs(&self) -> Option<f64> {
        match self {
            MediaInfo::Audio(a) => a.duration_secs,
            MediaInfo::Video(v) => v.duration_secs,
        }
    }

    pub fn container(&self) -> &str {
        match self {
            MediaInfo::Audio(a) => &a.container,
            MediaInfo::Video(v) => &v.container,
        }
    }

    /// Primary video dimensions, if this is a video file with a video stream.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        match self {
            MediaInfo::Audio(_) => None,
            MediaInfo::Video(v) => v.video_streams.first().and_then(|s| s.width.zip(s.height)),
        }
    }

    /// Short, cheap codec fingerprint — e.g. `"aac"` or `"hevc+aac"`.
    /// Used for shape/staleness comparisons, not content identity.
    pub fn codec_summary(&self) -> String {
        match self {
            MediaInfo::Audio(a) => a.codec.clone(),
            MediaInfo::Video(v) => {
                let vcodec = v
                    .video_streams
                    .first()
                    .map(|s| s.codec.as_str())
                    .unwrap_or("none");
                let acodec = v
                    .audio_streams
                    .first()
                    .map(|s| s.codec.as_str())
                    .unwrap_or("none");
                format!("{vcodec}+{acodec}")
            }
        }
    }
}

fn requires_unverified_cbr(spec: &TranscodeSpec) -> bool {
    // The probe only reports average bitrate. These encoders also apply
    // CBR-specific options when a bitrate is requested.
    spec.cbr && matches!(spec.audio_codec.as_str(), "mp3" | "vorbis" | "opus")
}

// ── Public entry point ────────────────────────────────────────────────────────

/// Probe any media file.
///
/// Native audio formats remain on the Symphonia path. ASF/WMA is verified by
/// content signature and delegated to the existing ffprobe subprocess boundary
/// because Symphonia 0.5.5 has no ASF demuxer. All other video files retain the
/// previous extension-routed ffprobe behavior.
pub fn probe_media(path: &Path) -> Result<MediaInfo> {
    probe_media_with_dsd(path, false)
}

pub fn inspect_media(path: &Path) -> Result<MediaInfo> {
    if let Some(container @ ("dsf" | "dsdiff")) = detect_container(path) {
        let mut audio = inspect_dsd_file(path, container, &[])?;
        audio.finish_inspection();
        return Ok(MediaInfo::Audio(audio));
    }
    let mut info = probe_media(path).or_else(|error| {
        // A video container need not have a recognized video extension.
        match run_ffprobe_json(path) {
            Ok(json) if has_real_video_stream(&json) => {
                video_info_with_duration(path, &json).map(MediaInfo::Video)
            }
            _ => Err(error),
        }
    })?;
    match &mut info {
        MediaInfo::Audio(audio) => {
            let native_only = !audio.details.stream_inventory_complete;
            if native_only
                || audio
                    .details
                    .other_streams
                    .iter()
                    .any(|stream| stream.kind.as_deref() == Some("video"))
            {
                if let Ok(json) = run_ffprobe_json(path) {
                    if has_real_video_stream(&json) {
                        let mut video = video_info_with_duration(path, &json)?;
                        video.finish_inspection();
                        return Ok(MediaInfo::Video(video));
                    }
                    if native_only {
                        if let Ok(streams) = ffprobe_streams(&json) {
                            audio.add_native_streams(&json, streams);
                        }
                    }
                }
                if audio.audio_streams.is_empty() {
                    audio.audio_streams.push(audio.primary_stream());
                }
            }
            audio.finish_inspection();
        }
        MediaInfo::Video(video) => video.finish_inspection(),
    }
    Ok(info)
}

pub fn probe_artifact_media(path: &Path, exact_adts_duration: bool) -> Result<MediaInfo> {
    if exact_adts_duration && detect_container(path) == Some("aac") {
        return probe_audio_file_native(path, Some("aac"), true).map(MediaInfo::Audio);
    }
    probe_media(path)
}

pub(crate) fn probe_media_with_dsd(path: &Path, inspect_dsd: bool) -> Result<MediaInfo> {
    let detected = detect_container(path);

    if let Some(container @ ("dsf" | "dsdiff")) = detected {
        if !inspect_dsd {
            return Err(anyhow!("DSD input is unsupported for this operation"));
        }
        return probe_dsd_file(path, container, &[], false).map(MediaInfo::Audio);
    }

    if detected == Some("asf") {
        return probe_asf_file(path);
    }

    if is_video_extension(path) {
        let json = run_ffprobe_json(path)?;
        if has_real_video_stream(&json) {
            video_info_with_duration(path, &json).map(MediaInfo::Video)
        } else {
            parse_ffprobe_audio(path, &json).map(MediaInfo::Audio)
        }
    } else {
        probe_audio_file(path).map(MediaInfo::Audio)
    }
}

/// Detect a container family from file content.
///
/// This intentionally does not consult the filename extension. It supplies only
/// container identity; Symphonia remains the technical/metadata authority for
/// native formats, and ffprobe remains the authority for ASF/WMA.
pub(crate) fn detect_container(path: &Path) -> Option<&'static str> {
    const ASF_GUID: [u8; 16] = [
        0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce,
        0x6c,
    ];

    let mut header = [0_u8; 64];
    let mut file = File::open(path).ok()?;
    let read = file.read(&mut header).ok()?;
    let header = &header[..read];

    if header.starts_with(b"DSD \x1c\0\0\0\0\0\0\0") {
        return Some("dsf");
    }
    if header.len() >= 16 && header.starts_with(b"FRM8") && &header[12..16] == b"DSD " {
        return Some("dsdiff");
    }

    if (header.starts_with(b"EA3") || header.starts_with(b"ea3") || header.starts_with(b"ID3"))
        && aal::read_ea3_header(&mut file).is_some()
    {
        return Some("oma");
    }
    if header.starts_with(b"ID3") {
        return detect_id3_container(&mut file, header);
    }
    if header.starts_with(&[0, 8, 0, 0])
        && file.metadata().is_ok_and(|metadata| metadata.len() > 2048)
        && extension_lowercase(path) == "aea"
    {
        return Some("aea");
    }

    if header.starts_with(b"fLaC") {
        return Some("flac");
    }
    if header.len() >= 16 && header[..16] == ASF_GUID {
        return Some("asf");
    }
    if header.len() >= 12
        && matches!(&header[..4], b"RIFF" | b"RF64" | b"BW64")
        && &header[8..12] == b"WAVE"
    {
        return Some("wav");
    }
    if header.starts_with(b"OggS") {
        return Some("ogg");
    }
    if header.len() >= 12 && &header[..4] == b"FORM" && matches!(&header[8..12], b"AIFF" | b"AIFC")
    {
        return Some("aiff");
    }
    if header.len() >= 8 && &header[4..8] == b"ftyp" {
        return Some("mp4");
    }
    if header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Some("matroska");
    }
    if matches!(
        header.get(..4),
        Some(
            [0x7f, 0xfe, 0x80, 0x01]
                | [0xfe, 0x7f, 0x01, 0x80]
                | [0x1f, 0xff, 0xe8, 0x00]
                | [0xff, 0x1f, 0x00, 0xe8]
        )
    ) {
        return Some("dts");
    }
    if is_mp3_frame_sync(header) {
        return Some("mp3");
    }
    if is_adts_sync(header) {
        return Some("aac");
    }

    None
}

fn detect_id3_container(file: &mut File, header: &[u8]) -> Option<&'static str> {
    if header.len() < 10 {
        return None;
    }

    // ID3v2 size is a 28-bit synchsafe integer. A v2.4 footer, when present,
    // follows the tag payload.
    let size = (u64::from(header[6] & 0x7f) << 21)
        | (u64::from(header[7] & 0x7f) << 14)
        | (u64::from(header[8] & 0x7f) << 7)
        | u64::from(header[9] & 0x7f);
    let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
    let frame_offset = 10 + size + footer;

    file.seek(SeekFrom::Start(frame_offset)).ok()?;
    let mut frame = [0_u8; 2];
    file.read_exact(&mut frame).ok()?;

    if is_mp3_frame_sync(&frame) {
        Some("mp3")
    } else if is_adts_sync(&frame) {
        Some("aac")
    } else {
        None
    }
}

fn is_mp3_frame_sync(header: &[u8]) -> bool {
    // MPEG audio frame sync, Layer III. ADTS has layer bits 00, so it is
    // excluded from this check.
    header.len() >= 2
        && header[0] == 0xff
        && (header[1] & 0xe0) == 0xe0
        && ((header[1] >> 1) & 0x03) == 0x01
}

fn is_adts_sync(header: &[u8]) -> bool {
    header.len() >= 2 && header[0] == 0xff && (header[1] & 0xf6) == 0xf0
}

// ── Audio probing (Symphonia) ─────────────────────────────────────────────────

pub fn probe_audio_file(path: &Path) -> Result<AudioInfo> {
    if !path.is_file() {
        return Err(anyhow!(
            "audio input is not a local file: {}",
            path.display()
        ));
    }
    let detected = detect_container(path);
    if detected == Some("dts") {
        return run_ffprobe_json_with_options(path, &["-f", "dts"])
            .and_then(|details| parse_ffprobe_audio(path, &details));
    }
    if let Some(format) = raw_audio_hint(path).filter(|_| detected.is_none()) {
        return run_ffprobe_json_with_options(path, &["-f", format])
            .and_then(|details| parse_ffprobe_audio(path, &details));
    }
    let native = probe_audio_file_native(path, detected, false);
    match native {
        Ok(mut audio) if audio.codec != "unknown" => {
            if audio.detected_container.is_none() {
                if let Ok(details) = run_ffprobe_json_with_options(
                    path,
                    &[
                        "-format_whitelist",
                        &crate::audio_capabilities::profile().input_whitelist(),
                    ],
                ) {
                    audio.detected_container = ffprobe_detected_container(&details["format"]);
                }
            }
            Ok(audio)
        }
        result if matches!(detected, Some("oma" | "aea")) => result,
        result => run_ffprobe_json_with_options(
            path,
            &[
                "-format_whitelist",
                &crate::audio_capabilities::profile().input_whitelist(),
            ],
        )
        .and_then(|json| parse_ffprobe_audio(path, &json))
        .map_err(|error| match result {
            Err(native_error) => error.context(format!("{native_error:#}")),
            Ok(_) => error,
        }),
    }
}

/// These formats have no dependable signature or container timing. Their
/// conventional extensions supply a format hint, and explicit commands can
/// supply the corresponding input container and any external parameters.
pub(crate) fn raw_audio_hint(path: &Path) -> Option<&'static str> {
    match extension_lowercase(path).as_str() {
        "aptx" => Some("aptx"),
        "aptxhd" | "aptx_hd" => Some("aptx_hd"),
        "g722" => Some("g722"),
        "g726" => Some("g726"),
        "g726le" => Some("g726le"),
        "mlp" => Some("mlp"),
        "sbc" | "msbc" => Some("sbc"),
        "thd" | "truehd" => Some("truehd"),
        _ => None,
    }
}

fn probe_audio_file_native(
    path: &Path,
    detected_container: Option<&'static str>,
    measure_adts_duration: bool,
) -> Result<AudioInfo> {
    if !path.exists() {
        return Err(anyhow!("file not found: {}", path.display()));
    }

    let file_size = std::fs::metadata(path)
        .context("reading file metadata")?
        .len();

    if let Some(file) = aal::inspect(path)? {
        return Ok(aal_audio_info(path, file_size, &file));
    }
    if let Some(container @ ("oma" | "aea")) = detected_container {
        return probe_atrac_file(path, container);
    }

    let src = File::open(path).context("opening audio file")?;
    let mss = MediaSourceStream::new(Box::new(src), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let fmt_opts = FormatOptions {
        enable_gapless: false,
        ..Default::default()
    };
    let meta_opts: MetadataOptions = Default::default();

    let mut probed = symphonia::default::get_probe()
        .format(&hint, mss, &fmt_opts, &meta_opts)
        .with_context(|| format!("probing {}", path.display()))?;

    // Clone codec params before taking mutable borrow for metadata
    let track = probed
        .format
        .default_track()
        .ok_or_else(|| anyhow!("no audio track found in {}", path.display()))?;
    let track_index = track.id;
    let codec_params = track.codec_params.clone();

    let mut codec = codec_type_to_str(codec_params.codec);
    let mut sample_rate_hz = codec_params.sample_rate;
    let mut channels = codec_params.channels.map(|c| c.count() as u8);
    let mut bits_per_sample = codec_params
        .bits_per_sample
        .or(codec_params.bits_per_coded_sample);
    let mut n_frames = codec_params.n_frames;
    let mut duration_secs = n_frames
        .zip(codec_params.sample_rate)
        .filter(|&(_, rate)| rate > 0)
        .map(|(frames, rate)| frames as f64 / rate as f64);

    let mut has_artwork = false;
    let tags = {
        let from_format: Option<BTreeMap<String, String>> = {
            let meta = probed.format.metadata();
            if let Some(rev) = meta.current() {
                has_artwork |= !rev.visuals().is_empty();
                Some(collect_tags(rev.tags()))
            } else {
                None
            }
        };
        if let Some(t) = from_format.filter(|t| !t.is_empty()) {
            t
        } else if let Some(meta) = probed.metadata.get() {
            if let Some(rev) = meta.current() {
                has_artwork |= !rev.visuals().is_empty();
                collect_tags(rev.tags())
            } else {
                BTreeMap::new()
            }
        } else {
            BTreeMap::new()
        }
    };

    let container = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("unknown")
        .to_lowercase();

    let mut profile = None;
    let mut declared_average_bps = None;
    let mut priming_samples = None;
    let mut has_chapters = false;
    if detected_container == Some("mp4") || mp4_aac::is_iso_bmff_audio_ext(&container) {
        match mp4_aac::inspect_mp4(path, track_index) {
            Ok(mp4) if mp4.parsed => {
                profile = mp4.profile;
                // Missing elst is unknown, not zero. BakBeat must not copy on null.
                priming_samples = mp4.priming_samples;
                has_chapters = mp4.has_chapters;
                has_artwork |= mp4.has_artwork;
                if let Some(alac) = mp4.alac {
                    // Symphonia may not identify ALAC when the cookie is in a wave box.
                    codec = "alac";
                    declared_average_bps = alac.average_bps;
                    sample_rate_hz = alac.sample_rate_hz;
                    bits_per_sample = alac.bits_per_sample;
                    channels = alac.channels;
                } else {
                    if codec == "aac" {
                        declared_average_bps = mp4.average_bps;
                    }
                    channels = channels.or(mp4.channels);
                    sample_rate_hz = sample_rate_hz.or(mp4.sample_rate_hz);
                }
            }
            Ok(_) => {}
            Err(e) => {
                tracing::debug!(path = ?path, error = %e, "mp4 inspect failed; priming unknown");
            }
        }
    }

    if detected_container == Some("mp4") || codec == "alac" {
        // For MP4, Symphonia's n_frames is mdhd duration in media ticks.
        let timing = n_frames
            .zip(codec_params.time_base)
            .filter(|(_, base)| base.denom > 0 && base.numer > 0);
        duration_secs = timing
            .map(|(ticks, base)| ticks as f64 * f64::from(base.numer) / f64::from(base.denom));
        n_frames = timing
            .zip(sample_rate_hz)
            .and_then(|((ticks, base), rate)| {
                let samples = u128::from(ticks) * u128::from(base.numer) * u128::from(rate);
                let scale = u128::from(base.denom);
                u64::try_from((samples + scale / 2) / scale).ok()
            });
    }
    if measure_adts_duration {
        // The ADTS reader extrapolates from early packet sizes. Encoder delay
        // and VBR make that estimate unsuitable for artifact verification.
        let mut samples = 0;
        loop {
            match probed.format.next_packet() {
                Ok(packet) => samples += packet.dur(),
                Err(symphonia::core::errors::Error::IoError(error))
                    if error.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break
                }
                Err(error) => return Err(error).context("measuring ADTS audio duration"),
            }
        }
        n_frames = Some(samples);
        duration_secs = sample_rate_hz
            .filter(|&rate| rate > 0)
            .map(|rate| samples as f64 / f64::from(rate));
    }
    let bitrate_kbps = duration_secs
        .filter(|&d| d > 0.0)
        .map(|d| ((file_size as f64 * 8.0) / d / 1000.0) as u32);

    let mut audio_bitrates = AudioBitrates {
        whole_file_average: duration_secs.and_then(|duration| {
            average_rate(file_size, duration, AudioRateSource::FileSizeAndDuration)
        }),
        ..Default::default()
    };
    let pcm = linear_pcm_width(codec);
    if let Some(width) = pcm {
        let stored_bits = codec_params.bits_per_coded_sample.unwrap_or(width);
        audio_bitrates.encoded_audio =
            sample_throughput(sample_rate_hz, channels, Some(stored_bits));
        audio_bitrates.mode = audio_bitrates.encoded_audio.map(|_| BitrateMode::Constant);
    } else {
        audio_bitrates.encoded_audio = declared_average_bps.map(|bps| AudioRate {
            bps: u64::from(bps),
            source: AudioRateSource::CodecDeclaredAverage,
        });
    }
    if pcm.is_some() || matches!(codec, "flac" | "alac") {
        let valid_bits = if codec.starts_with("pcm_f") {
            pcm
        } else {
            bits_per_sample
        };
        audio_bitrates.uncompressed_audio = sample_throughput(sample_rate_hz, channels, valid_bits);
    }

    let mut audio = AudioInfo {
        path: path.to_owned(),
        container,
        detected_container: detected_container.map(str::to_owned),
        codec: codec.to_owned(),
        sample_rate_hz,
        channels,
        bits_per_sample,
        channel_layout: None,
        channel_layout_status: ChannelLayoutStatus::Unavailable,
        audio_streams: Vec::new(),
        details: InspectionDetails::default(),
        dsd: None,
        duration_secs,
        n_frames,
        bitrate_kbps,
        audio_bitrates,
        has_artwork,
        profile,
        priming_samples,
        has_chapters,
        tags,
    };
    let mut primary = audio.primary_stream();
    let tracks = probed.format.tracks();
    if let Some(language) = tracks
        .iter()
        .find(|track| track.id == track_index)
        .and_then(|track| track.language.as_ref())
    {
        primary.tags.insert("language".into(), language.clone());
    }
    audio.audio_streams.push(primary);
    for other in tracks.iter().filter(|track| track.id != track_index) {
        let params = &other.codec_params;
        let codec = codec_type_to_str(params.codec);
        if matches!(codec, "unknown" | "null") {
            continue;
        }
        audio.audio_streams.push(AudioStream {
            codec: codec.to_owned(),
            sample_rate_hz: params.sample_rate,
            channels: params
                .channels
                .and_then(|channels| u8::try_from(channels.count()).ok()),
            bits_per_sample: params.bits_per_sample.or(params.bits_per_coded_sample),
            tags: other
                .language
                .iter()
                .map(|language| ("language".into(), language.clone()))
                .collect(),
            ..Default::default()
        });
    }
    Ok(audio)
}

/// Symphonia has no OMA demuxer, so AAL facts come from BBT's header reader.
pub(crate) fn aal_audio_info(path: &Path, file_size: u64, file: &aal::AalFile) -> AudioInfo {
    let duration_secs = file.sample_frames as f64 / f64::from(aal::SAMPLE_RATE_HZ);
    let mut audio = AudioInfo {
        path: path.to_owned(),
        container: extension_lowercase(path),
        detected_container: Some("oma".to_string()),
        codec: file.profile.codec.to_string(),
        sample_rate_hz: Some(aal::SAMPLE_RATE_HZ),
        channels: Some(aal::CHANNELS),
        channel_layout: Some("stereo".into()),
        channel_layout_status: ChannelLayoutStatus::Known,
        audio_streams: Vec::new(),
        details: InspectionDetails {
            stream_inventory_complete: true,
            ..Default::default()
        },
        bits_per_sample: Some(aal::BITS_PER_SAMPLE),
        dsd: None,
        duration_secs: Some(duration_secs),
        n_frames: Some(file.sample_frames),
        bitrate_kbps: Some(((file_size as f64 * 8.0) / duration_secs / 1000.0) as u32),
        audio_bitrates: AudioBitrates {
            encoded_audio: average_rate(
                file.payload_bytes,
                duration_secs,
                AudioRateSource::PayloadSizeAndDuration,
            ),
            whole_file_average: average_rate(
                file_size,
                duration_secs,
                AudioRateSource::FileSizeAndDuration,
            ),
            uncompressed_audio: sample_throughput(
                Some(aal::SAMPLE_RATE_HZ),
                Some(aal::CHANNELS),
                Some(aal::BITS_PER_SAMPLE),
            ),
            nominal_core: Some(AudioRate {
                bps: u64::from(file.profile.core_kbps) * 1000,
                source: AudioRateSource::NominalCoreProfile,
            }),
            ..Default::default()
        },
        has_artwork: false,
        profile: Some(file.profile.id.to_string()),
        priming_samples: None,
        has_chapters: false,
        tags: BTreeMap::new(),
    };
    let mut stream = audio.primary_stream();
    stream.index = Some(0);
    stream.tags.clone_from(&audio.tags);
    audio.audio_streams.push(stream);
    audio
}

/// Structured audiobook probe for BakBeat copy-vs-create. Not a raw ffprobe dump.
pub fn probe_audiobook_facts(path: &Path) -> Result<AudiobookFacts> {
    if !path.exists() {
        return Err(anyhow!("file not found: {}", path.display()));
    }
    if mp4_aac::is_protected_audiobook_path(path) {
        return Err(anyhow!(
            "refusing FairPlay/Audible DRM source: {}",
            path.display()
        ));
    }

    let audio = probe_audio_file(path)?;
    Ok(AudiobookFacts {
        codec: audio.codec,
        profile: audio.profile,
        sample_rate_hz: audio.sample_rate_hz,
        channels: audio.channels,
        bitrate_kbps: audio.bitrate_kbps,
        priming_samples: audio.priming_samples,
        has_chapters: Some(audio.has_chapters),
        has_artwork: Some(audio.has_artwork),
        container: audio.container,
    })
}

/// Fail unless an AAC-LC ipod/m4b artifact matches the requested rate/channels
/// with zero encoder priming.
pub fn verify_zero_priming_aac_m4b(path: &Path, sample_rate_hz: u32, channels: u8) -> Result<()> {
    let facts = probe_audiobook_facts(path)?;
    if !facts.codec.eq_ignore_ascii_case("aac") {
        return Err(anyhow!(
            "shuffle m4b verify: expected AAC, found {}",
            facts.codec
        ));
    }
    match facts.profile.as_deref() {
        Some("LC") => {}
        other => {
            return Err(anyhow!(
                "shuffle m4b verify: expected AAC-LC, found profile {other:?}"
            ));
        }
    }
    if facts.sample_rate_hz != Some(sample_rate_hz) {
        return Err(anyhow!(
            "shuffle m4b verify: expected {sample_rate_hz} Hz, found {:?}",
            facts.sample_rate_hz
        ));
    }
    if facts.channels != Some(channels) {
        return Err(anyhow!(
            "shuffle m4b verify: expected {channels} channels, found {:?}",
            facts.channels
        ));
    }
    match facts.priming_samples {
        Some(0) => {}
        Some(n) => {
            return Err(anyhow!(
                "shuffle m4b verify: expected 0 priming samples, found {n}"
            ));
        }
        None => {
            return Err(anyhow!(
                "shuffle m4b verify: priming_samples unknown; refusing success"
            ));
        }
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "m4b" && facts.container != "ipod" && facts.container != "m4b" {
        return Err(anyhow!(
            "shuffle m4b verify: expected .m4b / ipod, found ext={ext} container={}",
            facts.container
        ));
    }
    Ok(())
}

// ── ffprobe probing (video and explicit ASF/WMA) ─────────────────────────────

fn add_mp4_stream_details(path: &Path, container: Option<&str>, streams: &mut [AudioStream]) {
    if container != Some("mp4") {
        return;
    }
    for stream in streams.iter_mut().filter(|stream| stream.codec == "aac") {
        if let Some(facts) = stream
            .index
            .and_then(|index| mp4_aac::inspect_mp4(path, index).ok())
            .filter(|facts| facts.parsed)
        {
            stream.priming_samples = facts.priming_samples;
            stream.profile = facts.profile.or_else(|| stream.profile.take());
        }
    }
}

fn video_info_with_duration(path: &Path, json: &serde_json::Value) -> Result<VideoInfo> {
    let mut info = parse_ffprobe_video(path, json)?;
    if info.duration_secs.is_none() {
        info.duration_secs = ffprobe_video_duration_from_packets(path);
    }
    Ok(info)
}

/// Some containers (notably AMV) omit format/stream duration metadata.
/// Fall back to packet count and the video stream frame rate so measured
/// verification can still check output duration.
fn ffprobe_video_duration_from_packets(path: &Path) -> Option<f64> {
    let ffprobe = binaries::find_ffprobe()?;
    let output = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_packets",
            "-show_entries",
            "stream=nb_read_packets,avg_frame_rate,r_frame_rate",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let stream = json["streams"].as_array()?.first()?;
    let packets = stream["nb_read_packets"]
        .as_u64()
        .or_else(|| stream["nb_read_packets"].as_str()?.parse::<u64>().ok())?;
    let frame_rate = parse_frame_rate(stream["avg_frame_rate"].as_str())
        .filter(|rate| *rate > 0.0)
        .or_else(|| parse_frame_rate(stream["r_frame_rate"].as_str()))
        .filter(|rate| *rate > 0.0)?;
    let duration = packets as f64 / f64::from(frame_rate);
    (duration.is_finite() && duration > 0.0).then_some(duration)
}

/// Explicit ASF/WMA inspection.
///
/// Symphonia 0.5.5 has no ASF demuxer. This path is selected by ASF content
/// signature, not by filename extension, and uses the existing ffprobe
/// subprocess boundary. Audio-only ASF (including attached artwork) returns
/// `AudioInfo`; ASF with real video streams returns `VideoInfo`.
fn probe_asf_file(path: &Path) -> Result<MediaInfo> {
    if !path.exists() {
        return Err(anyhow!("file not found: {}", path.display()));
    }

    let json = run_ffprobe_json(path)?;
    if has_real_video_stream(&json) {
        parse_ffprobe_video(path, &json).map(MediaInfo::Video)
    } else {
        parse_ffprobe_audio(path, &json).map(MediaInfo::Audio)
    }
}

fn probe_atrac_file(path: &Path, container: &str) -> Result<AudioInfo> {
    if container == "oma" {
        let header = aal::read_ea3_header(&mut File::open(path)?)
            .ok_or_else(|| anyhow!("invalid OMA header in {}", path.display()))?;
        if !aal::is_unprotected_oma(&header) {
            return Err(anyhow!("protected OMA input is unsupported"));
        }
    }

    let json = run_ffprobe_json_with_options(path, &["-v", "error", "-f", container])?;
    parse_ffprobe_audio(path, &json)
}

fn run_ffprobe_json(path: &Path) -> Result<serde_json::Value> {
    run_ffprobe_json_with_options(path, &[])
}

pub(crate) fn has_only_primary_audio(path: &Path) -> bool {
    run_ffprobe_json_with_options(
        path,
        &[
            "-format_whitelist",
            &crate::audio_capabilities::profile().input_whitelist(),
        ],
    )
    .is_ok_and(|details| {
        details["streams"].as_array().is_some_and(
            |streams| matches!(streams.as_slice(), [stream] if stream["codec_type"] == "audio"),
        ) && details["chapters"].as_array().is_some_and(Vec::is_empty)
    })
}

pub(crate) fn run_ffprobe_json_with_options(
    path: &Path,
    options: &[&str],
) -> Result<serde_json::Value> {
    let ffprobe = binaries::find_ffprobe().ok_or_else(|| {
        anyhow!(
            "ffprobe not found — install FFmpeg (https://ffmpeg.org) or set \
             BBT_FFPROBE_PATH to the binary location"
        )
    })?;

    let output = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
            "-show_chapters",
            "-protocol_whitelist",
            "file",
        ])
        .args(options)
        .arg("-i")
        .arg(path)
        .output()
        .context("running ffprobe")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow!(
            "ffprobe failed for {}: {}",
            path.display(),
            stderr.trim()
        ));
    }

    serde_json::from_slice(&output.stdout).context("parsing ffprobe JSON output")
}

fn parse_ffprobe_video(path: &Path, json: &serde_json::Value) -> Result<VideoInfo> {
    let streams = ffprobe_streams(json)?;
    let fmt = &json["format"];

    let container = ffprobe_container(fmt);
    let detected_container = ffprobe_detected_container(fmt);

    let duration_secs = ffprobe_duration(fmt);
    let mut video_streams: Vec<VideoStream> = Vec::new();
    let mut audio_streams: Vec<AudioStream> = Vec::new();

    for stream in streams {
        match stream["codec_type"].as_str() {
            Some("video") if !stream_is_attached_pic(stream) => {
                video_streams.push(VideoStream {
                    index: ffprobe_index(stream),
                    duration_secs: ffprobe_duration(stream),
                    tags: ffprobe_stream_tags(stream),
                    disposition: ffprobe_disposition(stream),
                    codec: stream["codec_name"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_string(),
                    profile: ffprobe_optional_string(stream, "profile"),
                    level: ffprobe_level(stream),
                    width: stream["width"].as_u64().map(|value| value as u32),
                    height: stream["height"].as_u64().map(|value| value as u32),
                    frame_rate: parse_frame_rate(stream["r_frame_rate"].as_str()),
                    bitrate_kbps: stream_bitrate_kbps(stream),
                    pixel_format: ffprobe_optional_string(stream, "pix_fmt"),
                    bit_depth: ffprobe_video_bit_depth(stream),
                    sample_aspect_ratio: ffprobe_optional_ratio(stream, "sample_aspect_ratio"),
                    display_aspect_ratio: ffprobe_optional_ratio(stream, "display_aspect_ratio"),
                    average_frame_rate: ffprobe_optional_ratio(stream, "avg_frame_rate"),
                    nominal_frame_rate: ffprobe_optional_ratio(stream, "r_frame_rate"),
                    color_range: ffprobe_optional_string(stream, "color_range"),
                    color_space: ffprobe_optional_string(stream, "color_space"),
                    color_transfer: ffprobe_optional_string(stream, "color_transfer"),
                    color_primaries: ffprobe_optional_string(stream, "color_primaries"),
                    field_order: ffprobe_optional_string(stream, "field_order"),
                    rotation_degrees: stream["side_data_list"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find_map(|data| i32::try_from(data["rotation"].as_i64()?).ok()),
                });
            }
            Some("audio") => audio_streams.push(parse_audio_stream(stream)),
            _ => {}
        }
    }

    Ok(VideoInfo {
        path: path.to_owned(),
        container,
        detected_container,
        duration_secs,
        video_streams,
        audio_streams,
        details: inspection_details(json, streams, false),
        tags: ffprobe_format_tags(fmt),
    })
}

pub(crate) fn parse_ffprobe_audio(path: &Path, json: &serde_json::Value) -> Result<AudioInfo> {
    let streams = ffprobe_streams(json)?;
    let fmt = &json["format"];
    let stream = first_audio_stream(path, streams)?;
    let mut duration_secs = ffprobe_duration(fmt).or_else(|| ffprobe_duration(stream));
    let bitrate_kbps = stream_bitrate_kbps(stream).or_else(|| {
        fmt["bit_rate"]
            .as_str()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|&value| value > 0)
            .map(|value| (value / 1000) as u32)
    });

    let AudioStream {
        codec,
        profile,
        sample_rate_hz,
        channels,
        channel_layout,
        channel_layout_status,
        mut audio_bitrates,
        ..
    } = parse_audio_stream(stream);
    if duration_secs.is_none() {
        if let Some(format @ ("aptx" | "aptx_hd" | "mlp" | "sbc" | "truehd")) =
            fmt["format_name"].as_str()
        {
            duration_secs = sample_rate_hz.and_then(|rate| {
                ffprobe_decoded_samples(path, format)
                    .map(|samples| samples as f64 / f64::from(rate))
            });
        }
    }
    audio_bitrates.whole_file_average = ffprobe_file_average(fmt, duration_secs);
    let mut tags = ffprobe_format_tags(fmt);
    for (key, value) in ffprobe_format_tags(stream) {
        tags.entry(key).or_insert(value);
    }
    Ok(AudioInfo {
        path: path.to_owned(),
        container: extension_lowercase(path),
        detected_container: ffprobe_detected_container(fmt),
        codec,
        sample_rate_hz,
        channels,
        bits_per_sample: ffprobe_integer_bits(stream),
        channel_layout,
        channel_layout_status,
        audio_streams: collect_audio_streams(streams),
        details: inspection_details(json, streams, true),
        dsd: None,
        duration_secs,
        n_frames: None,
        bitrate_kbps,
        audio_bitrates,
        has_artwork: has_attached_pic(streams),
        profile,
        priming_samples: None,
        has_chapters: json["chapters"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        tags,
    })
}

fn ffprobe_decoded_samples(path: &Path, format: &str) -> Option<u64> {
    let mut child = Command::new(binaries::find_ffprobe()?)
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            format,
            "-select_streams",
            "a:0",
            "-show_frames",
            "-show_entries",
            "frame=nb_samples",
            "-of",
            "csv=p=0",
            "-i",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let samples = BufReader::new(child.stdout.take()?)
        .lines()
        .map_while(|line| line.ok())
        .filter_map(|line| line.split(',').next()?.parse::<u64>().ok())
        .try_fold(0_u64, u64::checked_add);
    if child.wait().ok()?.success() {
        samples.filter(|count| *count > 0)
    } else {
        None
    }
}

fn first_audio_stream<'a>(
    path: &Path,
    streams: &'a [serde_json::Value],
) -> Result<&'a serde_json::Value> {
    streams
        .iter()
        .find(|stream| stream["codec_type"].as_str() == Some("audio"))
        .ok_or_else(|| anyhow!("no audio track found in {}", path.display()))
}

pub(crate) fn inspect_dsd_file(
    path: &Path,
    container: &str,
    options: &[&str],
) -> Result<AudioInfo> {
    probe_dsd_file(path, container, options, true)
}

fn probe_dsd_file(
    path: &Path,
    container: &str,
    options: &[&str],
    public_details: bool,
) -> Result<AudioInfo> {
    let mut options = options.to_vec();
    options.push("-nofind_stream_info");
    let json = run_ffprobe_json_with_options(path, &options)?;
    let mut audio = parse_ffprobe_dsd(path, container, &json)?;
    if container == "dsdiff" {
        let metadata = if public_details {
            dsdiff::read_for_inspection(path, &mut audio.details.embedded_lyrics)
        } else {
            dsdiff::read(path)
        }
        .with_context(|| format!("reading DSDIFF metadata in {}", path.display()))?;
        if audio.duration_secs.is_none() {
            let bit_rate = audio
                .audio_bitrates
                .uncompressed_audio
                .as_ref()
                .map_or(0, |rate| rate.bps);
            audio.duration_secs = metadata.duration_secs(bit_rate);
            audio.audio_bitrates.whole_file_average =
                ffprobe_file_average(&json["format"], audio.duration_secs);
        }
        if public_details {
            if let Some(dsd) = &mut audio.dsd {
                dsd.channel_layout = metadata.channel_layout().map(str::to_owned);
                dsd.channel_ids = (!metadata.channel_ids.is_empty()).then(|| {
                    metadata
                        .channel_ids
                        .iter()
                        .map(|id| id.iter().map(|&byte| char::from(byte)).collect())
                        .collect()
                });
                dsd.loudspeaker_config = metadata.loudspeaker_config;
            }
            audio.channels = u8::try_from(metadata.channel_ids.len())
                .ok()
                .filter(|&count| count > 0);
            let bit_rate = audio
                .channels
                .zip(audio.dsd.as_ref())
                .map_or(0, |(channels, dsd)| {
                    u64::from(channels) * u64::from(dsd.sample_rate_hz)
                });
            audio.duration_secs = metadata.duration_secs(bit_rate).or(audio.duration_secs);
            audio.audio_bitrates.whole_file_average =
                ffprobe_file_average(&json["format"], audio.duration_secs);
            audio.has_artwork |= metadata.picture.is_some();
            if !metadata.chapters.is_empty() {
                audio.details.chapters = metadata
                    .chapters
                    .iter()
                    .map(inspection_id3_chapter)
                    .collect();
            }
            audio.has_chapters = !audio.details.chapters.is_empty();
            audio.tags = metadata.tags;
        } else {
            audio.has_artwork = metadata.picture.is_some();
            audio.has_chapters = !metadata.chapters.is_empty();
            audio.tags = metadata.tags;
        }
    } else if public_details {
        // The DSF demuxer validates fmt and derives its layout from Channel Type.
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(48))?;
        let mut field = [0; 4];
        file.read_exact(&mut field)?;
        if let Some(dsd) = &mut audio.dsd {
            dsd.channel_type = Some(u32::from_le_bytes(field));
        }
    }
    if public_details {
        let dsd = audio.dsd.as_ref().context("missing DSD stream facts")?;
        audio.channel_layout.clone_from(&dsd.channel_layout);
        audio.channel_layout_status =
            ChannelLayoutStatus::inspected(audio.channel_layout.as_deref());
        let throughput = sample_throughput(Some(dsd.sample_rate_hz), audio.channels, Some(1));
        audio.audio_bitrates.uncompressed_audio = throughput;
        if matches!(dsd.compression, DsdCompression::Raw) {
            audio.audio_bitrates.encoded_audio = throughput;
            audio.audio_bitrates.mode = throughput.map(|_| BitrateMode::Constant);
        }
        let mut streams = std::mem::take(&mut audio.audio_streams);
        if let Some(stream) = streams.first_mut() {
            let primary = audio.primary_stream();
            *stream = AudioStream {
                index: stream.index,
                tags: std::mem::take(&mut stream.tags),
                disposition: std::mem::take(&mut stream.disposition),
                sample_format: stream.sample_format.take(),
                ..primary
            };
        }
        audio.audio_streams = streams;
        audio.add_presence_only_artwork();
    }
    Ok(audio)
}

fn parse_ffprobe_dsd(path: &Path, container: &str, json: &serde_json::Value) -> Result<AudioInfo> {
    let mut audio = parse_ffprobe_audio(path, json)?;
    let compression = match (
        container,
        audio.detected_container.as_deref(),
        audio.codec.as_str(),
    ) {
        ("dsf", Some("dsf"), "dsd_lsbf_planar" | "dsd_msbf_planar")
        | ("dsdiff", Some("iff"), "dsd_msbf") => DsdCompression::Raw,
        ("dsdiff", Some("iff"), "dst") => DsdCompression::Dst,
        _ => {
            return Err(anyhow!(
                "unexpected DSD format or codec in {}",
                path.display()
            ))
        }
    };
    let sample_rate_hz = audio
        .sample_rate_hz
        .take()
        .filter(|&rate| rate > 0)
        .and_then(|rate| rate.checked_mul(8))
        .ok_or_else(|| anyhow!("invalid DSD sample rate in {}", path.display()))?;
    let stream = first_audio_stream(path, ffprobe_streams(json)?)?;
    audio.duration_secs = ffprobe_duration(stream).or(audio.duration_secs);
    if audio.audio_bitrates.whole_file_average.is_none() {
        audio.audio_bitrates.whole_file_average =
            ffprobe_file_average(&json["format"], audio.duration_secs);
    }
    audio.has_chapters = json["chapters"]
        .as_array()
        .is_some_and(|chapters| !chapters.is_empty());
    for (key, value) in ffprobe_format_tags(stream) {
        audio.tags.entry(key).or_insert(value);
    }
    audio.detected_container = Some(container.to_owned());
    let throughput = sample_throughput(Some(sample_rate_hz), audio.channels, Some(1));
    audio.audio_bitrates.uncompressed_audio = throughput;
    if matches!(compression, DsdCompression::Raw) {
        audio.audio_bitrates.encoded_audio = throughput;
        audio.audio_bitrates.mode = throughput.map(|_| BitrateMode::Constant);
    } else {
        // The bundled demuxer does not establish a compressed DST payload rate.
        audio.audio_bitrates.encoded_audio = None;
    }
    audio.dsd = Some(DsdInfo {
        sample_rate_hz,
        compression,
        channel_layout: ffprobe_channel_layout(stream),
        channel_type: None,
        channel_ids: None,
        loudspeaker_config: None,
    });
    Ok(audio)
}

fn ffprobe_streams(json: &serde_json::Value) -> Result<&[serde_json::Value]> {
    json["streams"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| anyhow!("ffprobe output has no streams array"))
}

pub fn probe_audio_channel_layout(path: &Path) -> Result<Option<String>> {
    let json = run_ffprobe_json(path)?;
    Ok(
        first_audio_stream(path, ffprobe_streams(&json)?)?["channel_layout"]
            .as_str()
            .map(str::to_owned),
    )
}

fn ffprobe_container(fmt: &serde_json::Value) -> String {
    fmt["format_name"]
        .as_str()
        .unwrap_or("unknown")
        .split(',')
        .next()
        .unwrap_or("unknown")
        .to_string()
}

fn ffprobe_detected_container(fmt: &serde_json::Value) -> Option<String> {
    let format_name = fmt["format_name"].as_str()?;
    let first = format_name.split(',').next()?.trim();
    if first.is_empty() {
        return None;
    }

    let normalized = match first {
        "mov" | "mp4" | "m4a" | "3gp" | "3g2" | "mj2" => "mp4",
        "matroska" | "webm" => "matroska",
        other => other,
    };
    Some(normalized.to_string())
}

fn ffprobe_duration(fmt: &serde_json::Value) -> Option<f64> {
    ffprobe_time(fmt, "duration").filter(|value| *value >= 0.0)
}

fn ffprobe_time(fmt: &serde_json::Value, key: &str) -> Option<f64> {
    fmt[key]
        .as_str()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
}

fn ffprobe_format_tags(fmt: &serde_json::Value) -> BTreeMap<String, String> {
    fmt["tags"]
        .as_object()
        .map(|obj| {
            obj.iter()
                .map(|(key, value)| (key.to_lowercase(), value.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn ffprobe_index(stream: &serde_json::Value) -> Option<u32> {
    u32::try_from(stream["index"].as_u64()?).ok()
}

fn ffprobe_stream_tags(stream: &serde_json::Value) -> BTreeMap<String, String> {
    stream["tags"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}

fn ffprobe_disposition(stream: &serde_json::Value) -> BTreeMap<String, bool> {
    stream["disposition"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let flag = value.as_bool().or_else(|| value.as_u64().map(|n| n != 0))?;
            Some((key.clone(), flag))
        })
        .collect()
}

fn collect_audio_streams(streams: &[serde_json::Value]) -> Vec<AudioStream> {
    streams
        .iter()
        .filter(|stream| stream["codec_type"] == "audio")
        .map(parse_audio_stream)
        .collect()
}

fn inspection_id3_chapter(chapter: &id3::frame::Chapter) -> InspectionChapter {
    let title = chapter
        .frames
        .iter()
        .find(|frame| frame.id() == "TIT2")
        .and_then(|frame| frame.content().text())
        .map(str::to_owned);
    InspectionChapter {
        start_secs: Some(f64::from(chapter.start_time) / 1000.0),
        end_secs: Some(f64::from(chapter.end_time) / 1000.0),
        tags: title
            .iter()
            .map(|title| ("title".to_owned(), title.clone()))
            .collect(),
        title,
    }
}

fn inspection_details(
    json: &serde_json::Value,
    streams: &[serde_json::Value],
    include_video: bool,
) -> InspectionDetails {
    let artwork = streams
        .iter()
        .filter(|stream| stream_is_attached_pic(stream))
        .map(|stream| ArtworkStream {
            index: ffprobe_index(stream),
            codec: ffprobe_optional_string(stream, "codec_name"),
            width: u32::try_from(stream["width"].as_u64().unwrap_or(0))
                .ok()
                .filter(|&n| n > 0),
            height: u32::try_from(stream["height"].as_u64().unwrap_or(0))
                .ok()
                .filter(|&n| n > 0),
        })
        .collect();
    let chapters = json["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|chapter| InspectionChapter {
            start_secs: ffprobe_time(chapter, "start_time"),
            end_secs: ffprobe_time(chapter, "end_time"),
            title: ffprobe_optional_string(&chapter["tags"], "title"),
            tags: ffprobe_stream_tags(chapter),
        })
        .collect();
    let other_streams = streams
        .iter()
        .filter(|stream| match stream["codec_type"].as_str() {
            Some("audio") => false,
            Some("video") => include_video && !stream_is_attached_pic(stream),
            _ => true,
        })
        .map(|stream| OtherStream {
            index: ffprobe_index(stream),
            kind: ffprobe_optional_string(stream, "codec_type"),
            duration_secs: ffprobe_duration(stream),
            disposition: ffprobe_disposition(stream),
            codec: ffprobe_optional_string(stream, "codec_name"),
            tags: ffprobe_stream_tags(stream),
        })
        .collect();
    InspectionDetails {
        stream_inventory_complete: true,
        container_tags: ffprobe_stream_tags(&json["format"]),
        artwork,
        chapters,
        other_streams,
        embedded_lyrics: Vec::new(),
    }
}

fn parse_audio_stream(stream: &serde_json::Value) -> AudioStream {
    let codec =
        crate::audio_capabilities::codec_id(stream["codec_name"].as_str().unwrap_or("unknown"));
    let sample_rate_hz = ffprobe_positive_integer(&stream["sample_rate"])
        .and_then(|value| u32::try_from(value).ok());
    let channels =
        ffprobe_positive_integer(&stream["channels"]).and_then(|value| u8::try_from(value).ok());
    let pcm_width = linear_pcm_width(codec);
    let pcm_rate = sample_throughput(sample_rate_hz, channels, pcm_width);
    let valid_bits = if codec.starts_with("pcm_f") {
        pcm_width
    } else if pcm_width.is_some() || matches!(codec, "flac" | "alac") {
        ffprobe_integer_bits(stream)
    } else {
        None
    };
    let channel_layout = ffprobe_channel_layout(stream);
    AudioStream {
        index: ffprobe_index(stream),
        duration_secs: ffprobe_duration(stream),
        priming_samples: None,
        n_frames: None,
        tags: ffprobe_stream_tags(stream),
        disposition: ffprobe_disposition(stream),
        channel_layout_status: ChannelLayoutStatus::inspected(channel_layout.as_deref()),
        channel_layout,
        bits_per_sample: ffprobe_video_bit_depth(stream),
        sample_format: ffprobe_optional_string(stream, "sample_fmt"),
        bit_rate_bps: ffprobe_positive_integer(&stream["bit_rate"]),
        dsd: None,
        codec: codec.to_owned(),
        profile: ffprobe_optional_string(stream, "profile"),
        sample_rate_hz,
        channels,
        bitrate_kbps: stream_bitrate_kbps(stream),
        audio_bitrates: AudioBitrates {
            encoded_audio: pcm_rate.or_else(|| {
                ffprobe_positive_integer(&stream["bit_rate"]).map(|bps| AudioRate {
                    bps,
                    source: AudioRateSource::FfprobeStream,
                })
            }),
            uncompressed_audio: sample_throughput(sample_rate_hz, channels, valid_bits),
            mode: pcm_rate.map(|_| BitrateMode::Constant),
            ..Default::default()
        },
    }
}

fn ffprobe_channel_layout(stream: &serde_json::Value) -> Option<String> {
    ffprobe_optional_string(stream, "channel_layout").filter(|layout| {
        !layout
            .strip_suffix(" channels")
            .or_else(|| layout.strip_suffix(" channel"))
            .is_some_and(|count| count.parse::<u32>().is_ok())
    })
}

/// Return a non-empty ffprobe string field, treating `N/A` as unknown.
fn ffprobe_optional_string(stream: &serde_json::Value, key: &str) -> Option<String> {
    stream[key]
        .as_str()
        .map(str::trim)
        .filter(|value| {
            !value.is_empty()
                && !value.eq_ignore_ascii_case("N/A")
                && !value.eq_ignore_ascii_case("unknown")
        })
        .map(str::to_owned)
}

/// ffprobe reports level as a number or a string depending on codec/version.
/// Level `0` means "not signaled" and remains unknown.
fn ffprobe_level(stream: &serde_json::Value) -> Option<String> {
    let value = &stream["level"];
    let text = if let Some(text) = value.as_str() {
        text.trim().to_string()
    } else if let Some(number) = value.as_i64() {
        number.to_string()
    } else if let Some(number) = value.as_u64() {
        number.to_string()
    } else {
        return None;
    };

    if text.is_empty() || text.eq_ignore_ascii_case("N/A") {
        return None;
    }
    // ffprobe uses 0 or -99 when a level is absent/unknown.
    if text.parse::<i64>().is_ok_and(|level| level <= 0) {
        return None;
    }
    Some(text)
}

fn ffprobe_video_bit_depth(stream: &serde_json::Value) -> Option<u32> {
    ["bits_per_raw_sample", "bits_per_sample"]
        .iter()
        .find_map(|key| {
            stream[*key]
                .as_str()
                .and_then(|value| value.parse::<u32>().ok())
                .or_else(|| stream[*key].as_u64().map(|value| value as u32))
                .filter(|&value| value > 0)
        })
}

fn ffprobe_optional_ratio(stream: &serde_json::Value, key: &str) -> Option<String> {
    ffprobe_optional_string(stream, key)
        .filter(|value| !matches!(value.as_str(), "0:1" | "0/1" | "0/0" | "1:0" | "0:0"))
}

fn stream_bitrate_kbps(stream: &serde_json::Value) -> Option<u32> {
    stream["bit_rate"]
        .as_str()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&value| value > 0)
        .map(|value| (value / 1000) as u32)
}

fn ffprobe_positive_integer(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|&n| n > 0)
}

fn ffprobe_file_average(fmt: &serde_json::Value, duration: Option<f64>) -> Option<AudioRate> {
    average_rate(
        ffprobe_positive_integer(&fmt["size"])?,
        duration?,
        AudioRateSource::FileSizeAndDuration,
    )
}

fn linear_pcm_width(codec: &str) -> Option<u32> {
    match codec {
        "pcm_s8" | "pcm_u8" => Some(8),
        "pcm_s16le" | "pcm_s16be" | "pcm_u16le" | "pcm_u16be" => Some(16),
        "pcm_s24le" | "pcm_s24be" | "pcm_u24le" | "pcm_u24be" => Some(24),
        "pcm_s32le" | "pcm_s32be" | "pcm_u32le" | "pcm_u32be" | "pcm_f32le" | "pcm_f32be" => {
            Some(32)
        }
        "pcm_f64le" | "pcm_f64be" | "pcm_s64le" | "pcm_s64be" => Some(64),
        _ => None,
    }
}

pub(crate) fn ffprobe_integer_bits(stream: &serde_json::Value) -> Option<u32> {
    let codec = stream["codec_name"].as_str().unwrap_or_default();
    let integer_audio = codec.starts_with("pcm_") || matches!(codec, "flac" | "alac");
    if !integer_audio {
        return None;
    }

    let raw = stream["bits_per_raw_sample"]
        .as_str()
        .and_then(|value| value.parse::<u32>().ok())
        .or_else(|| {
            stream["bits_per_raw_sample"]
                .as_u64()
                .map(|value| value as u32)
        })
        .filter(|&value| value > 0);
    if raw.is_some() {
        return raw;
    }

    stream["bits_per_sample"]
        .as_str()
        .and_then(|value| value.parse::<u32>().ok())
        .or_else(|| stream["bits_per_sample"].as_u64().map(|value| value as u32))
        .filter(|&value| value > 0)
}

fn has_real_video_stream(json: &serde_json::Value) -> bool {
    ffprobe_streams(json)
        .map(|streams| {
            streams.iter().any(|stream| {
                stream["codec_type"].as_str() == Some("video") && !stream_is_attached_pic(stream)
            })
        })
        .unwrap_or(false)
}

fn has_attached_pic(streams: &[serde_json::Value]) -> bool {
    streams.iter().any(stream_is_attached_pic)
}

pub(crate) fn stream_is_attached_pic(stream: &serde_json::Value) -> bool {
    stream["disposition"]["attached_pic"]
        .as_u64()
        .is_some_and(|value| value == 1)
        || stream["disposition"]["attached_pic"]
            .as_bool()
            .is_some_and(|value| value)
}

fn extension_lowercase(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("unknown")
        .to_lowercase()
}

/// Parse an ffprobe frame-rate fraction string (e.g. "30000/1001", "25/1").
fn parse_frame_rate(s: Option<&str>) -> Option<f32> {
    let s = s?;
    let mut parts = s.splitn(2, '/');
    let num: f32 = parts.next()?.parse().ok()?;
    let den: f32 = parts.next().unwrap_or("1").parse().ok()?;
    if den == 0.0 {
        None
    } else {
        Some(num / den)
    }
}

// ── Routing ───────────────────────────────────────────────────────────────────

fn is_video_extension(path: &Path) -> bool {
    const VIDEO_EXTS: &[&str] = &[
        "mp4", "m4v", "mov", "avi", "mkv", "wmv", "flv", "webm", "mpeg", "mpg", "m2v", "ts", "mts",
        "m2ts", "3gp", "3g2", "ogv", "vob", "f4v", "amv",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| VIDEO_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

// ── Symphonia helpers ─────────────────────────────────────────────────────────

fn collect_tags(tags: &[symphonia::core::meta::Tag]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for tag in tags {
        let key = tag
            .std_key
            .map(std_key_name)
            .unwrap_or_else(|| tag.key.to_lowercase());
        let value = match &tag.value {
            Value::String(s) => s.clone(),
            Value::Boolean(b) => b.to_string(),
            Value::UnsignedInt(n) => n.to_string(),
            Value::SignedInt(n) => n.to_string(),
            Value::Float(f) => f.to_string(),
            Value::Binary(_) => continue,
            Value::Flag => "true".to_string(),
        };
        map.entry(key).or_insert(value);
    }
    map
}

fn std_key_name(key: StandardTagKey) -> String {
    match key {
        StandardTagKey::TrackTitle => "title",
        StandardTagKey::Artist => "artist",
        StandardTagKey::Album => "album",
        StandardTagKey::AlbumArtist => "album_artist",
        StandardTagKey::TrackNumber => "track",
        StandardTagKey::TrackTotal => "track_total",
        StandardTagKey::DiscNumber => "disc",
        StandardTagKey::DiscTotal => "disc_total",
        StandardTagKey::Date => "date",
        StandardTagKey::OriginalDate => "original_date",
        StandardTagKey::Genre => "genre",
        StandardTagKey::Comment => "comment",
        StandardTagKey::Composer => "composer",
        StandardTagKey::Lyrics => "lyrics",
        StandardTagKey::Label => "label",
        StandardTagKey::Bpm => "bpm",
        StandardTagKey::EncodedBy => "encoded_by",
        StandardTagKey::Encoder => "encoder",
        StandardTagKey::Copyright => "copyright",
        _ => return format!("{key:?}").to_lowercase(),
    }
    .to_string()
}

fn codec_type_to_str(codec: CodecType) -> &'static str {
    use symphonia::core::codecs::*;
    match codec {
        CODEC_TYPE_MP1 => "mp1",
        CODEC_TYPE_MP2 => "mp2",
        CODEC_TYPE_MP3 => "mp3",
        CODEC_TYPE_AAC => "aac",
        CODEC_TYPE_FLAC => "flac",
        CODEC_TYPE_VORBIS => "vorbis",
        CODEC_TYPE_OPUS => "opus",
        CODEC_TYPE_ALAC => "alac",
        CODEC_TYPE_PCM_S8 => "pcm_s8",
        CODEC_TYPE_PCM_U8 => "pcm_u8",
        CODEC_TYPE_PCM_S16LE => "pcm_s16le",
        CODEC_TYPE_PCM_S16BE => "pcm_s16be",
        CODEC_TYPE_PCM_U16LE => "pcm_u16le",
        CODEC_TYPE_PCM_U16BE => "pcm_u16be",
        CODEC_TYPE_PCM_S24LE => "pcm_s24le",
        CODEC_TYPE_PCM_S24BE => "pcm_s24be",
        CODEC_TYPE_PCM_S32LE => "pcm_s32le",
        CODEC_TYPE_PCM_S32BE => "pcm_s32be",
        CODEC_TYPE_PCM_F32LE => "pcm_f32le",
        CODEC_TYPE_PCM_F32BE => "pcm_f32be",
        CODEC_TYPE_PCM_F64LE => "pcm_f64le",
        CODEC_TYPE_PCM_F64BE => "pcm_f64be",
        CODEC_TYPE_NULL => "null",
        _ => "unknown",
    }
}

#[cfg(test)]
#[path = "../tests/common/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::MediaType;
    use crate::spec::TranscodeSpec;

    fn shuffle_spec() -> TranscodeSpec {
        TranscodeSpec {
            media_type: MediaType::Audio,
            container: "ipod".into(),
            extension: "m4b".into(),
            cbr: true,
            audio_codec: "aac".into(),
            audio_bitrate_kbps: Some(128),
            audio_profile: None,
            sample_rate_hz: Some(44100),
            channels: Some(2),
            audio_bit_depth: None,
            video_codec: None,
            video_bitrate_kbps: None,
            width: None,
            height: None,
            frame_rate: None,
            pixel_format: None,
            video_filter: None,
            video_profile: None,
            video_level: None,
            poster_artwork_path: None,
            hwaccel: None,
            movflags: None,
            audio_block_size: None,
            preserve_artwork: false,
            preserve_streams: false,
            aac_priming: None,
        }
    }

    fn audio(
        container: &str,
        codec: &str,
        rate: u32,
        channels: u8,
        profile: Option<&str>,
        priming: Option<u64>,
    ) -> MediaInfo {
        MediaInfo::Audio(AudioInfo {
            path: format!("/tmp/x.{container}").into(),
            container: container.into(),
            detected_container: Some(if matches!(container, "m4a" | "m4b") {
                "mp4".into()
            } else {
                container.into()
            }),
            codec: codec.into(),
            sample_rate_hz: Some(rate),
            channels: Some(channels),
            bits_per_sample: None,
            channel_layout: None,
            channel_layout_status: ChannelLayoutStatus::Unavailable,
            audio_streams: Vec::new(),
            details: InspectionDetails::default(),
            dsd: None,
            duration_secs: Some(1.0),
            n_frames: None,
            bitrate_kbps: Some(128),
            audio_bitrates: Default::default(),
            has_artwork: false,
            profile: profile.map(str::to_string),
            priming_samples: priming,
            has_chapters: false,
            tags: BTreeMap::new(),
        })
    }

    #[test]
    fn shuffle_skip_requires_lc_44100_stereo_zero_priming() {
        let spec = shuffle_spec();
        assert!(audio("m4b", "aac", 44100, 2, Some("LC"), Some(0)).already_matches_spec(&spec));
        assert!(!audio("m4b", "aac", 22050, 2, Some("LC"), Some(0)).already_matches_spec(&spec));
        assert!(!audio("m4b", "aac", 44100, 2, Some("LC"), Some(1024)).already_matches_spec(&spec));
        assert!(!audio("m4b", "aac", 44100, 2, Some("HE-AAC"), Some(0)).already_matches_spec(&spec));
        assert!(!audio("m4b", "aac", 44100, 2, None, Some(0)).already_matches_spec(&spec));
        assert!(!audio("m4a", "aac", 44100, 2, Some("LC"), Some(0)).already_matches_spec(&spec));
    }

    #[test]
    fn explicit_bit_depth_participates_in_skip_eligibility() {
        let mut spec = TranscodeSpec {
            container: "flac".into(),
            extension: "flac".into(),
            audio_codec: "flac".into(),
            sample_rate_hz: Some(44100),
            channels: Some(2),
            audio_bit_depth: Some(16),
            cbr: false,
            preserve_artwork: true,
            preserve_streams: false,
            ..shuffle_spec()
        };

        let mut source = audio("flac", "flac", 44100, 2, None, None);
        if let MediaInfo::Audio(info) = &mut source {
            info.bits_per_sample = Some(16);
        }
        assert!(source.already_matches_spec(&spec));

        if let MediaInfo::Audio(info) = &mut source {
            info.bits_per_sample = Some(24);
        }
        assert!(!source.already_matches_spec(&spec));

        if let MediaInfo::Audio(info) = &mut source {
            info.bits_per_sample = None;
        }
        assert!(!source.already_matches_spec(&spec));

        spec.audio_bit_depth = None;
        assert!(source.already_matches_spec(&spec));
    }

    #[test]
    fn generic_audio_skip_requires_requested_rate_channels_and_bitrate() {
        let spec = TranscodeSpec {
            container: "mp3".into(),
            extension: "mp3".into(),
            audio_codec: "mp3".into(),
            sample_rate_hz: Some(44100),
            channels: Some(2),
            cbr: false,
            preserve_artwork: true,
            preserve_streams: false,
            ..shuffle_spec()
        };
        assert!(audio("mp3", "mp3", 44100, 2, None, None).already_matches_spec(&spec));
        assert!(!audio("mp3", "mp3", 22050, 2, None, None).already_matches_spec(&spec));
        assert!(!audio("mp3", "mp3", 44100, 1, None, None).already_matches_spec(&spec));
        assert!(!audio("mp3", "aac", 44100, 2, None, None).already_matches_spec(&spec));
        let different_bitrate = TranscodeSpec {
            audio_bitrate_kbps: Some(96),
            ..spec
        };
        assert!(!audio("mp3", "mp3", 44100, 2, None, None).already_matches_spec(&different_bitrate));
    }

    fn ffmpeg_path() -> Option<std::path::PathBuf> {
        binaries::find_ffmpeg()
    }

    #[test]
    fn dsd_probe_uses_native_rate_and_stream_duration() {
        for (container, demuxer, codec, compression) in [
            ("dsf", "dsf", "dsd_lsbf_planar", "raw"),
            ("dsdiff", "iff", "dsd_msbf", "raw"),
            ("dsdiff", "iff", "dst", "dst"),
        ] {
            let json = serde_json::json!({
                "format": {"format_name": demuxer, "size": "1000000", "tags": {"TITLE": "Example"}},
                "streams": [
                    {"codec_type": "audio", "codec_name": codec, "sample_rate": "352800",
                     "channels": 2, "duration": "1.25"},
                    {"codec_type": "video", "disposition": {"attached_pic": 1}}
                ]
            });
            let path = Path::new("track.bin");
            let audio = parse_ffprobe_dsd(path, container, &json).unwrap();
            let result = serde_json::to_value(MediaInfo::Audio(audio)).unwrap();
            assert_eq!(result["container"], "bin");
            assert_eq!(result["detected_container"], container);
            assert_eq!(result["codec"], codec);
            assert!(result["sample_rate_hz"].is_null());
            assert!(result["bits_per_sample"].is_null());
            assert_eq!(result["dsd"]["sample_rate_hz"], 2_822_400);
            assert_eq!(result["dsd"]["compression"], compression);
            let rates = &result["audio_bitrates"];
            assert_eq!(rates["uncompressed_audio"]["bps"], 5_644_800);
            assert_eq!(rates["whole_file_average"]["bps"], 6_400_000);
            if compression == "raw" {
                assert_eq!(rates["encoded_audio"], rates["uncompressed_audio"]);
                assert_eq!(rates["mode"], "constant");
            } else {
                assert!(rates.get("encoded_audio").is_none());
                assert!(rates.get("mode").is_none());
            }
            assert_eq!(result["channels"], 2);
            assert_eq!(result["duration_secs"], 1.25);
            assert_eq!(result["tags"]["title"], "Example");
            assert_eq!(result["has_artwork"], true);
        }
    }

    #[test]
    fn attached_artwork_is_not_treated_as_video_content() {
        let json = serde_json::json!({
            "streams": [
                {
                    "codec_type": "audio",
                    "codec_name": "wmav2",
                    "sample_rate": "44100",
                    "channels": 2,
                    "bit_rate": "128000"
                },
                {
                    "codec_type": "video",
                    "codec_name": "mjpeg",
                    "width": 600,
                    "height": 600,
                    "disposition": { "attached_pic": 1 }
                }
            ],
            "format": {
                "format_name": "asf",
                "duration": "2.0",
                "bit_rate": "130000",
                "tags": { "title": "fixture" }
            }
        });

        assert!(has_attached_pic(ffprobe_streams(&json).unwrap()));
        assert!(!has_real_video_stream(&json));

        let audio = parse_ffprobe_audio(Path::new("/tmp/artwork.wma"), &json).unwrap();
        assert!(audio.has_artwork);
        assert_eq!(audio.detected_container.as_deref(), Some("asf"));
        assert_eq!(audio.codec, "wmav2");
        assert_eq!(audio.bits_per_sample, None);

        let video = parse_ffprobe_video(Path::new("/tmp/artwork.asf"), &json).unwrap();
        assert!(video.video_streams.is_empty());
        assert_eq!(video.audio_streams.len(), 1);
    }

    #[test]
    fn video_measurement_preserves_profile_level_and_unknowns() {
        let json = serde_json::json!({
            "streams": [
                {
                    "codec_type": "video",
                    "codec_name": "h264",
                    "profile": "High",
                    "level": 40,
                    "width": 320,
                    "height": 240,
                    "pix_fmt": "yuv420p",
                    "bits_per_raw_sample": "8",
                    "r_frame_rate": "30000/1001",
                    "bit_rate": "500000",
                    "sample_aspect_ratio": "1:1",
                    "display_aspect_ratio": "4:3",
                    "disposition": { "attached_pic": 0 }
                },
                {
                    "codec_type": "audio",
                    "codec_name": "aac",
                    "profile": "LC",
                    "sample_rate": "48000",
                    "channels": 2,
                    "bit_rate": "128000"
                }
            ],
            "format": {
                "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
                "duration": "1.0"
            }
        });

        let info = parse_ffprobe_video(Path::new("/tmp/video.mp4"), &json).unwrap();
        let video = &info.video_streams[0];
        assert_eq!(video.profile.as_deref(), Some("High"));
        assert_eq!(video.level.as_deref(), Some("40"));
        assert_eq!(video.width, Some(320));
        assert_eq!(video.height, Some(240));
        assert_eq!(video.pixel_format.as_deref(), Some("yuv420p"));
        assert_eq!(video.bit_depth, Some(8));
        assert_eq!(video.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(video.display_aspect_ratio.as_deref(), Some("4:3"));
        assert!(video.frame_rate.is_some());
        assert_eq!(info.audio_streams[0].profile.as_deref(), Some("LC"));
        let rates = &info.audio_streams[0].audio_bitrates;
        assert_eq!(rates.encoded_audio.unwrap().bps, 128_000);
        assert!(rates.whole_file_average.is_none());
        assert!(rates.uncompressed_audio.is_none());
        assert!(rates.mode.is_none());
    }

    #[test]
    fn unknown_video_facts_stay_unknown() {
        let json = serde_json::json!({
            "streams": [
                {
                    "codec_type": "video",
                    "codec_name": "mpeg4",
                    "level": 0,
                    "pix_fmt": "N/A",
                    "bits_per_raw_sample": "N/A",
                    "sample_aspect_ratio": "0:1",
                    "display_aspect_ratio": "N/A",
                    "disposition": { "attached_pic": 0 }
                }
            ],
            "format": { "format_name": "avi" }
        });

        let info = parse_ffprobe_video(Path::new("/tmp/video.avi"), &json).unwrap();
        let video = &info.video_streams[0];
        assert_eq!(video.profile, None);
        assert_eq!(video.level, None);
        assert_eq!(video.width, None);
        assert_eq!(video.height, None);
        assert_eq!(video.pixel_format, None);
        assert_eq!(video.bit_depth, None);
        assert_eq!(video.sample_aspect_ratio, None);
        assert_eq!(video.display_aspect_ratio, None);
    }

    #[test]
    fn amv_extension_routes_to_video_probe() {
        assert!(is_video_extension(Path::new("output.amv")));
        assert!(is_video_extension(Path::new("OUTPUT.AMV")));
    }

    #[test]
    fn ffprobe_bit_depth_only_comes_from_integer_audio() {
        let wma = serde_json::json!({
            "codec_name": "wmav2",
            "bits_per_raw_sample": "N/A",
            "bits_per_sample": 0
        });
        assert_eq!(ffprobe_integer_bits(&wma), None);

        let float_pcm = serde_json::json!({
            "codec_name": "pcm_f32le",
            "bits_per_raw_sample": "N/A",
            "bits_per_sample": 0
        });
        assert_eq!(ffprobe_integer_bits(&float_pcm), None);

        let pcm24 = serde_json::json!({
            "codec_name": "pcm_s24le",
            "bits_per_raw_sample": "24"
        });
        assert_eq!(ffprobe_integer_bits(&pcm24), Some(24));

        let flac24 = serde_json::json!({
            "codec_name": "flac",
            "bits_per_raw_sample": "24"
        });
        assert_eq!(ffprobe_integer_bits(&flac24), Some(24));
    }

    #[test]
    fn verify_rejects_native_ffmpeg_aac_priming() {
        let Some(ffmpeg) = ffmpeg_path() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let primed = dir.path().join("primed.m4b");
        let wav = super::fixtures::tone_wav(44_100, 2, 1.0);
        assert!(Command::new(ffmpeg)
            .args(["-y", "-i"])
            .arg(&wav)
            .args(["-c:a", "aac", "-b:a", "128k", "-f", "ipod",])
            .arg(&primed)
            .status()
            .unwrap()
            .success());
        let err = verify_zero_priming_aac_m4b(&primed, 44100, 2).unwrap_err();
        assert!(
            err.to_string().contains("priming"),
            "expected priming failure, got {err}"
        );
    }
}
