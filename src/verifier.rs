// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Artifact verifier and TranscodeManifest.
//!
//! Every execution produces a manifest. The manifest is the ground truth
//! record of what was produced: paths, sizes, shapes, timestamps.
//! `bbt verify <manifest.json>` re-checks all artifacts at any future point.
//! `bbt resume <manifest.json>` re-encodes anything that failed or drifted.
//!
//! bbt produces device-friendly derivatives, not archival copies. Artifact
//! validity is judged the way a build system judges an artifact: does the
//! output exist, is it playable-shaped (right container/codec/rate/channels/
//! dimensions), and is its duration sane relative to the source — not "does
//! its content hash match byte-for-byte". See `crate::graph::SourceFingerprint`.
//!
//! Manifests created from measured properties declare
//! `verification_contract = measured_v1`; older manifests without the marker
//! use the preserved legacy contract. ATRAC records use an explicit
//! `existence_only` scope because their output format is not probeable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::adapters::{measure_artifact, unmeasured_artifact, ArtifactInfo};
use crate::codec_profile;
use crate::error::BbtError;
use crate::graph::{ExecutionGraph, ExecutionNode, MediaType};
use crate::mp4_aac::is_zero_priming_aac_m4b_target;
use crate::probe::probe_media;

pub const MANIFEST_SCHEMA_VERSION: &str = "2.0";

/// Verification rules in force for a manifest.
///
/// Slice 1 and older manifests have no marker and use the legacy contract.
/// Manifests created by the measured-property verifier always set `MeasuredV1`
/// explicitly; legacy status is never inferred from a missing measured field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VerificationContract {
    #[default]
    Legacy,
    MeasuredV1,
}

/// Per-artifact scope within a measured contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationScope {
    Full,
    /// Legacy contract for outputs that did not require inspection.
    /// Existence and nonzero size are checked; unmeasured properties are not
    /// claimed as verified.
    ExistenceOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscodeManifest {
    pub schema_version: String,
    /// Explicit verification contract. Missing on legacy manifests.
    #[serde(default)]
    pub verification_contract: VerificationContract,
    pub manifest_id: Uuid,
    pub completed_at: DateTime<Utc>,
    pub total_elapsed_ms: u64,
    pub success_count: usize,
    pub failure_count: usize,
    pub carried_forward_count: usize,
    /// manifest_id of the manifest this run resumed from, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<Uuid>,
    pub graph: ExecutionGraph,
    pub artifacts: Vec<ArtifactRecord>,
}

/// The facts recorded about a produced artifact — build-artifact facts, not
/// archival provenance. Enough to tell a device file exists and is
/// playable-shaped; not a promise the bytes never changed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub node_id: Uuid,
    pub output_path: PathBuf,
    pub size_bytes: u64,
    pub duration_ms: Option<u64>,
    pub container: String,
    /// Container identity measured from the artifact content. Optional for
    /// compatibility with manifests produced before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    /// Measured video profile, codec-specific (e.g. `Constrained Baseline`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_profile: Option<String>,
    /// Measured codec-specific video level. H.264 levels are tenths (`30` =
    /// 3.0); MPEG-4 Part 2 levels are small integers (`1` = Level 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    /// Measured audio codec profile (e.g. AAC `LC`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Measured video pixel format (e.g. `yuv420p`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_pixel_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_bit_depth: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_frame_rate: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_sample_aspect_ratio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_display_aspect_ratio: Option<String>,
    /// Measured video stream bitrate. Informational; never an exact target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_bitrate_kbps: Option<u32>,
    /// Measured audio properties from the artifact itself. Optional for
    /// compatibility with manifests produced before these fields existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bits_per_sample: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priming_samples: Option<u64>,
    /// Verification scope for measured-contract manifests. Missing means
    /// `Full` for new records and is ignored by the legacy contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_scope: Option<VerificationScope>,
    pub encode_elapsed_ms: u64,
    pub verified_at: Option<DateTime<Utc>>,
    pub status: ArtifactStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ArtifactStatus {
    /// Freshly encoded this run.
    Success,
    /// Verified intact from a previous run; not re-encoded.
    CarriedForward { from_manifest_id: Uuid },
    /// Encode failed.
    Failed { error: String },
    /// Intentionally skipped (e.g. already in target format).
    Skipped { reason: String },
}

impl ArtifactStatus {
    /// Whether this artifact is available and usable.
    pub fn is_good(&self) -> bool {
        matches!(self, Self::Success | Self::CarriedForward { .. })
    }
}

impl ArtifactRecord {
    pub(crate) fn apply_measurement(&mut self, info: &ArtifactInfo) {
        self.size_bytes = info.size_bytes;
        self.duration_ms = info.duration_ms;
        self.container = info.container.clone();
        self.detected_container = info.detected_container.clone();
        self.video_codec = info.video_codec.clone();
        self.video_profile = info.video_profile.clone();
        self.video_level = info.video_level.clone();
        self.audio_codec = info.audio_codec.clone();
        self.audio_profile = info.audio_profile.clone();
        self.width = info.width;
        self.height = info.height;
        self.video_pixel_format = info.video_pixel_format.clone();
        self.video_bit_depth = info.video_bit_depth;
        self.video_frame_rate = info.video_frame_rate;
        self.video_sample_aspect_ratio = info.video_sample_aspect_ratio.clone();
        self.video_display_aspect_ratio = info.video_display_aspect_ratio.clone();
        self.video_bitrate_kbps = info.video_bitrate_kbps;
        self.sample_rate_hz = info.sample_rate_hz;
        self.channels = info.channels;
        self.bits_per_sample = info.bits_per_sample;
        self.bitrate_kbps = info.bitrate_kbps;
        self.priming_samples = info.priming_samples;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationResult {
    pub node_id: Uuid,
    pub output_path: PathBuf,
    pub status: VerificationStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VerificationStatus {
    Ok,
    Missing,
    /// File exists but is zero bytes.
    Empty,
    /// File exists and is nonzero, but bbt's probers couldn't parse it as
    /// media at all (distinct from an intentionally unprobeable format like
    /// ATRAC — this means it failed to open, e.g. truncated/corrupt).
    Unreadable {
        error: String,
    },
    /// Container, codec, audio properties, dimensions, priming, or a required
    /// measurement did not match the output contract.
    ShapeMismatch {
        detail: String,
    },
    /// Output duration is not close to the source duration recorded at plan time.
    DurationMismatch {
        expected_secs: f64,
        actual_secs: f64,
    },
    OriginallyFailed {
        error: String,
    },
    CarriedForward,
}

impl VerificationStatus {
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Ok | Self::CarriedForward)
    }

    pub(crate) fn failure_message(&self) -> String {
        match self {
            Self::Ok | Self::CarriedForward => "verified".to_string(),
            Self::Missing => "artifact is missing".to_string(),
            Self::Empty => "artifact is empty".to_string(),
            Self::Unreadable { error } => format!("artifact is unreadable: {error}"),
            Self::ShapeMismatch { detail } => format!("shape mismatch: {detail}"),
            Self::DurationMismatch {
                expected_secs,
                actual_secs,
            } => {
                format!("duration mismatch: expected {expected_secs:.3}s, found {actual_secs:.3}s")
            }
            Self::OriginallyFailed { error } => format!("artifact originally failed: {error}"),
        }
    }
}

impl TranscodeManifest {
    pub fn new(
        graph: ExecutionGraph,
        artifacts: Vec<ArtifactRecord>,
        total_elapsed_ms: u64,
        success_count: usize,
        failure_count: usize,
    ) -> Self {
        Self {
            schema_version: MANIFEST_SCHEMA_VERSION.to_string(),
            verification_contract: VerificationContract::MeasuredV1,
            manifest_id: Uuid::new_v4(),
            completed_at: Utc::now(),
            total_elapsed_ms,
            success_count,
            failure_count,
            carried_forward_count: 0,
            resumed_from: None,
            graph,
            artifacts,
        }
    }

    pub fn new_resumed(
        graph: ExecutionGraph,
        artifacts: Vec<ArtifactRecord>,
        total_elapsed_ms: u64,
        success_count: usize,
        failure_count: usize,
        carried_forward_count: usize,
        resumed_from: Uuid,
    ) -> Self {
        Self {
            schema_version: MANIFEST_SCHEMA_VERSION.to_string(),
            verification_contract: VerificationContract::MeasuredV1,
            manifest_id: Uuid::new_v4(),
            completed_at: Utc::now(),
            total_elapsed_ms,
            success_count,
            failure_count,
            carried_forward_count,
            resumed_from: Some(resumed_from),
            graph,
            artifacts,
        }
    }

    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn load_from_file(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .map_err(|_| BbtError::ManifestNotFound(path.to_owned()))?;
        serde_json::from_str(&content).map_err(|e| {
            BbtError::InvalidManifest {
                path: path.to_owned(),
                reason: e.to_string(),
            }
            .into()
        })
    }

    /// Re-verify all artifacts using the contract recorded for this manifest.
    pub fn verify(&self) -> Vec<VerificationResult> {
        let nodes: HashMap<Uuid, &ExecutionNode> =
            self.graph.nodes.iter().map(|n| (n.id, n)).collect();

        self.artifacts
            .iter()
            .map(|record| {
                let contract = self.verification_contract;
                let status = match &record.status {
                    ArtifactStatus::Failed { error } => VerificationStatus::OriginallyFailed {
                        error: error.clone(),
                    },
                    ArtifactStatus::Skipped { .. } => VerificationStatus::OriginallyFailed {
                        error: "skipped".to_string(),
                    },
                    ArtifactStatus::CarriedForward { .. } => {
                        let checked =
                            validate_record(record, nodes.get(&record.node_id).copied(), contract);
                        if checked.is_success() {
                            VerificationStatus::CarriedForward
                        } else {
                            checked
                        }
                    }
                    ArtifactStatus::Success => {
                        validate_record(record, nodes.get(&record.node_id).copied(), contract)
                    }
                };
                VerificationResult {
                    node_id: record.node_id,
                    output_path: record.output_path.clone(),
                    status,
                }
            })
            .collect()
    }
}

pub(crate) fn verification_scope_for_node(node: &ExecutionNode) -> VerificationScope {
    let codec = node.params.audio_codec.as_str();
    let container = node.params.container.as_str();
    if is_atrac_codec(codec)
        && !matches!(
            (codec, container),
            ("atrac1", "aea") | ("atrac3" | "atrac3p", "oma")
        )
    {
        VerificationScope::ExistenceOnly
    } else {
        VerificationScope::Full
    }
}

pub(crate) fn validate_artifact_info(
    node: &ExecutionNode,
    artifact: &ArtifactInfo,
    scope: VerificationScope,
    expected_bits_per_sample: Option<u32>,
) -> VerificationStatus {
    if artifact.size_bytes == 0 {
        return VerificationStatus::Empty;
    }
    if scope == VerificationScope::ExistenceOnly {
        return VerificationStatus::Ok;
    }
    let measured = compare_measured_artifact(node, artifact, expected_bits_per_sample);
    if !measured.is_success() {
        return measured;
    }
    if let Some(expected) = &node.params.video_preservation {
        if let Err(error) = expected.verify(&artifact.output_path, artifact.width, artifact.height)
        {
            return VerificationStatus::ShapeMismatch {
                detail: format!("stream preservation: {error:#}"),
            };
        }
    }
    measured
}

fn validate_record(
    record: &ArtifactRecord,
    node: Option<&ExecutionNode>,
    contract: VerificationContract,
) -> VerificationStatus {
    match contract {
        VerificationContract::Legacy => check_artifact_legacy(record, node),
        VerificationContract::MeasuredV1 => {
            let Some(node) = node else {
                return VerificationStatus::Unreadable {
                    error: "graph node is missing from the manifest".to_string(),
                };
            };
            let scope = record.verification_scope.unwrap_or(VerificationScope::Full);
            validate_record_path(record, node, scope)
        }
    }
}

fn validate_record_path(
    record: &ArtifactRecord,
    node: &ExecutionNode,
    scope: VerificationScope,
) -> VerificationStatus {
    match validate_artifact_path(node, &record.output_path, scope) {
        Ok(_) => VerificationStatus::Ok,
        Err(status) => status,
    }
}

/// Measure and validate an artifact path under the measured contract.
pub(crate) fn validate_artifact_path(
    node: &ExecutionNode,
    path: &Path,
    scope: VerificationScope,
) -> Result<ArtifactInfo, VerificationStatus> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Err(VerificationStatus::Missing),
    };
    if meta.len() == 0 {
        return Err(VerificationStatus::Empty);
    }
    if scope == VerificationScope::ExistenceOnly {
        return Ok(unmeasured_artifact(path, meta.len()));
    }

    let artifact = match measure_artifact(path, node.params.dsd_conversion.is_some()) {
        Ok(artifact) => artifact,
        Err(error) => {
            return Err(VerificationStatus::Unreadable {
                error: error.to_string(),
            })
        }
    };
    let status = validate_artifact_info(node, &artifact, scope, node.params.audio_bit_depth);
    if status.is_success() {
        Ok(artifact)
    } else {
        Err(status)
    }
}

fn compare_measured_artifact(
    node: &ExecutionNode,
    artifact: &ArtifactInfo,
    expected_bits_per_sample: Option<u32>,
) -> VerificationStatus {
    let params = &node.params;

    let Some(actual_container) = artifact.detected_container.as_deref() else {
        return VerificationStatus::ShapeMismatch {
            detail: "detected container: required measurement unavailable".to_string(),
        };
    };
    if !container_matches(&params.container, &params.extension, actual_container) {
        return VerificationStatus::ShapeMismatch {
            detail: format!(
                "container: expected {} (extension {}), detected {actual_container}",
                params.container, params.extension
            ),
        };
    }

    if let Some(expected_video_codec) = &params.video_codec {
        let Some(actual_video_codec) = artifact.video_codec.as_deref() else {
            return VerificationStatus::ShapeMismatch {
                detail: "video codec: required measurement unavailable".to_string(),
            };
        };
        if !video_codec_matches(expected_video_codec, actual_video_codec) {
            return VerificationStatus::ShapeMismatch {
                detail: format!(
                    "video codec: expected {expected_video_codec}, found {actual_video_codec}"
                ),
            };
        }
    }

    if let Some(expected_profile) = &params.video_profile {
        let Some(actual_codec) = artifact.video_codec.as_deref() else {
            return VerificationStatus::ShapeMismatch {
                detail: "video profile: required video codec measurement unavailable".to_string(),
            };
        };
        let Some(actual_profile) = artifact.video_profile.as_deref() else {
            return VerificationStatus::ShapeMismatch {
                detail: "video profile: required measurement unavailable".to_string(),
            };
        };
        if !codec_profile::video_profile_matches(expected_profile, actual_codec, actual_profile) {
            return VerificationStatus::ShapeMismatch {
                detail: format!(
                    "video profile: expected {expected_profile} for {actual_codec}, found {actual_profile}"
                ),
            };
        }
    }

    if let Some(expected_level) = &params.video_level {
        let Some(actual_codec) = artifact.video_codec.as_deref() else {
            return VerificationStatus::ShapeMismatch {
                detail: "video level: required video codec measurement unavailable".to_string(),
            };
        };
        let Some(actual_level) = artifact.video_level.as_deref() else {
            return VerificationStatus::ShapeMismatch {
                detail: "video level: required measurement unavailable".to_string(),
            };
        };
        match codec_profile::video_level_within_request(
            expected_level,
            actual_codec,
            actual_level,
        ) {
            Ok(true) => {}
            Ok(false) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!(
                        "video level: requested maximum {expected_level} for {actual_codec}, found {actual_level}"
                    ),
                }
            }
            Err(detail) => return VerificationStatus::ShapeMismatch { detail },
        }
    }

    if let Some(expected_pixel_format) = &params.pixel_format {
        match artifact.video_pixel_format.as_deref() {
            Some(actual) if actual.eq_ignore_ascii_case(expected_pixel_format) => {}
            Some(actual) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!(
                        "pixel format: expected {expected_pixel_format}, found {actual}"
                    ),
                }
            }
            None => {
                return VerificationStatus::ShapeMismatch {
                    detail: "pixel format: required measurement unavailable".to_string(),
                }
            }
        }
    }

    if let Some(expected_frame_rate) = params.frame_rate {
        match artifact.video_frame_rate {
            Some(actual) if frame_rate_matches(expected_frame_rate, actual) => {}
            Some(actual) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!("frame rate: expected {expected_frame_rate}, found {actual}"),
                }
            }
            None => {
                return VerificationStatus::ShapeMismatch {
                    detail: "frame rate: required measurement unavailable".to_string(),
                }
            }
        }
    }

    // Audio is mandatory for audio-only outputs. Video mappings use an
    // optional audio stream (`0:a:0?`), so only verify audio when present.
    let audio_expected = params.video_preservation.is_none()
        && (params.media_type == MediaType::Audio || artifact.audio_codec.is_some());
    if audio_expected {
        let Some(actual_audio_codec) = artifact.audio_codec.as_deref() else {
            return VerificationStatus::ShapeMismatch {
                detail: "audio codec: required measurement unavailable".to_string(),
            };
        };
        if !audio_codec_matches(&params.audio_codec, actual_audio_codec) {
            return VerificationStatus::ShapeMismatch {
                detail: format!(
                    "audio codec: expected {}, found {actual_audio_codec}",
                    params.audio_codec
                ),
            };
        }

        if let Some(expected_profile) = &params.audio_profile {
            let Some(actual_profile) = artifact.audio_profile.as_deref() else {
                return VerificationStatus::ShapeMismatch {
                    detail: "audio profile: required measurement unavailable".to_string(),
                };
            };
            if !codec_profile::audio_profile_matches(
                &params.audio_codec,
                expected_profile,
                actual_profile,
            ) {
                return VerificationStatus::ShapeMismatch {
                    detail: format!(
                        "audio profile: expected {expected_profile} for {}, found {actual_profile}",
                        params.audio_codec
                    ),
                };
            }
        }

        let expected_rate = if params.audio_codec == "opus" {
            48_000 // Opus stream timestamps and decoded sample rate use a 48 kHz clock.
        } else {
            params.sample_rate_hz
        };
        match artifact.sample_rate_hz {
            Some(actual) if actual == expected_rate => {}
            Some(actual) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!("sample rate: expected {expected_rate} Hz, found {actual} Hz"),
                }
            }
            None => {
                return VerificationStatus::ShapeMismatch {
                    detail: "sample rate: required measurement unavailable".to_string(),
                }
            }
        }

        match artifact.channels {
            Some(actual) if actual == params.channels => {}
            Some(actual) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!("channels: expected {}, found {actual}", params.channels),
                }
            }
            None => {
                return VerificationStatus::ShapeMismatch {
                    detail: "channels: required measurement unavailable".to_string(),
                }
            }
        }

        if let Some(expected_bits) = expected_bits_per_sample {
            if !integer_bit_depth_applicable(&params.audio_codec) {
                return VerificationStatus::ShapeMismatch {
                    detail: format!(
                        "bits per sample: expectation is not applicable to codec {}",
                        params.audio_codec
                    ),
                };
            }
            match artifact.bits_per_sample {
                Some(actual) if actual == expected_bits => {}
                Some(actual) => {
                    return VerificationStatus::ShapeMismatch {
                        detail: format!(
                            "bits per sample: expected {expected_bits}, found {actual}"
                        ),
                    }
                }
                None => {
                    return VerificationStatus::ShapeMismatch {
                        detail: "bits per sample: required measurement unavailable".to_string(),
                    }
                }
            }
        }
    }

    if params.media_type == MediaType::Video
        && params.video_filter.is_none()
        && params.width.is_some()
        && params.height.is_some()
    {
        let expected = (params.width.unwrap(), params.height.unwrap());
        match artifact.width.zip(artifact.height) {
            Some(actual) if actual == expected => {}
            Some((width, height)) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!(
                        "dimensions: expected {}x{}, found {width}x{height}",
                        expected.0, expected.1
                    ),
                }
            }
            None => {
                return VerificationStatus::ShapeMismatch {
                    detail: "dimensions: required measurement unavailable".to_string(),
                }
            }
        }
    }

    if params.video_preservation.is_some() && params.video_filter.is_some() {
        for (axis, bound, observed) in [
            ("width", params.width, artifact.width),
            ("height", params.height, artifact.height),
        ] {
            if let Some(bound) = bound {
                if !observed.is_some_and(|observed| observed <= bound) {
                    return VerificationStatus::ShapeMismatch {
                        detail: format!(
                            "video {axis}: expected at most {bound}, found {observed:?}"
                        ),
                    };
                }
            }
        }
    }

    if let Some(expected_secs) = node.input.duration_secs {
        let Some(actual_ms) = artifact.duration_ms else {
            return VerificationStatus::ShapeMismatch {
                detail: "duration: required measurement unavailable".to_string(),
            };
        };
        let actual_secs = actual_ms as f64 / 1000.0;
        let tolerance = if params.dsd_conversion.is_some() {
            match params.audio_codec.as_str() {
                // Allow for encoder delay and the final partial frame.
                "aac" | "mp3" => 3_456.0 / f64::from(params.sample_rate_hz) + 0.002,
                _ => 0.002,
            }
        } else {
            duration_tolerance_secs(expected_secs)
        };
        if (actual_secs - expected_secs).abs() > tolerance {
            return VerificationStatus::DurationMismatch {
                expected_secs,
                actual_secs,
            };
        }
    }

    if is_zero_priming_aac_m4b_target(
        params.media_type == MediaType::Audio,
        &params.audio_codec,
        &params.container,
        &params.extension,
        params.aac_priming,
    ) {
        match artifact.priming_samples {
            Some(0) => {}
            Some(actual) => {
                return VerificationStatus::ShapeMismatch {
                    detail: format!("priming: expected 0 samples, found {actual}"),
                }
            }
            None => {
                return VerificationStatus::ShapeMismatch {
                    detail: "priming: required measurement unavailable".to_string(),
                }
            }
        }
    }

    VerificationStatus::Ok
}

fn is_atrac_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "atrac1" | "atrac3" | "atrac3p"
    )
}

fn integer_bit_depth_applicable(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "aal3"
            | "aalp"
            | "flac"
            | "alac"
            | "wav"
            | "pcm_s16le"
            | "pcm_s16be"
            | "pcm_s24le"
            | "pcm_s32le"
    )
}

pub(crate) fn container_matches(container: &str, extension: &str, actual: &str) -> bool {
    let container = container.to_ascii_lowercase();
    let extension = extension.to_ascii_lowercase();
    let actual = actual.to_ascii_lowercase();

    // ISO-BMFF family, including audiobook/ipod and AAC-in-MP4 targets.
    if matches!(
        extension.as_str(),
        "mp4" | "m4a" | "m4b" | "m4v" | "mov" | "3gp" | "3g2" | "f4v"
    ) || matches!(
        container.as_str(),
        "mp4" | "m4a" | "m4b" | "m4v" | "mov" | "ipod" | "3gp" | "3g2" | "f4v"
    ) {
        return actual == "mp4";
    }

    match (container.as_str(), extension.as_str()) {
        ("flac", _) => actual == "flac",
        ("mp2" | "mp3", _) => actual == "mp3",
        ("aac" | "adts", _) => actual == "aac",
        ("wma", _) | ("asf", _) | (_, "wma") | (_, "asf") => actual == "asf",
        ("wav", _)
        | ("pcm_s16le", _)
        | ("pcm_s16be", _)
        | ("pcm_s24le", _)
        | ("pcm_s32le", _)
        | ("pcm_f32le", _)
        | (_, "wav") => actual == "wav",
        ("ogg", _) | ("vorbis", _) | ("opus", _) | (_, "ogg") | (_, "oga") | (_, "ogv") => {
            actual == "ogg"
        }
        ("aiff", _) | ("aif", _) | (_, "aiff") | (_, "aif") => actual == "aiff",
        ("avi", _) | (_, "avi") | ("amv", _) | (_, "amv") => actual == "avi",
        ("mkv", _) | ("webm", _) | ("matroska", _) | (_, "mkv") | (_, "webm") => {
            actual == "matroska"
        }
        ("flv", _) | (_, "flv") => actual == "flv",
        ("ts", _) | ("mts", _) | ("m2ts", _) | (_, "ts") | (_, "mts") | (_, "m2ts") => {
            actual == "mpegts"
        }
        ("mpeg", _)
        | ("mpg", _)
        | ("m2v", _)
        | ("vob", _)
        | (_, "mpeg")
        | (_, "mpg")
        | (_, "m2v")
        | (_, "vob") => actual == "mpeg",
        // Unknown requested containers must match exactly. No permissive
        // family or substring comparison is applied.
        _ => actual == container || actual == extension,
    }
}

fn audio_codec_matches(expected: &str, actual: &str) -> bool {
    let expected = expected.to_ascii_lowercase();
    let actual = actual.to_ascii_lowercase();
    match expected.as_str() {
        "mp3" => actual == "mp3",
        "aac" => actual == "aac",
        "flac" => actual == "flac",
        "vorbis" => actual == "vorbis",
        "opus" => actual == "opus",
        "wma" => actual == "wmav2",
        "dca" => actual == "dts",
        "alac" => actual == "alac",
        "wav" => actual == "pcm_s16le",
        "pcm_s16le" | "pcm_s16be" | "pcm_s24le" | "pcm_s32le" | "pcm_f32le" | "adpcm_ima_amv" => {
            actual == expected
        }
        _ => actual == expected,
    }
}

fn frame_rate_matches(expected: f32, actual: f32) -> bool {
    if !expected.is_finite() || !actual.is_finite() || expected <= 0.0 || actual <= 0.0 {
        return false;
    }
    let tolerance = (expected * 0.001).max(0.01);
    (expected - actual).abs() <= tolerance
}

fn video_codec_matches(expected: &str, actual: &str) -> bool {
    let expected = expected.to_ascii_lowercase();
    let actual = actual.to_ascii_lowercase();
    match expected.as_str() {
        "h264" | "avc" | "h264_avc" => actual == "h264",
        "h265" | "hevc" => actual == "hevc",
        "mpeg4" | "mpeg4_simple_profile" | "xvid" => actual == "mpeg4",
        "mpeg2" => actual == "mpeg2video",
        "avi_motion_jpeg" | "mjpeg" => actual == "mjpeg",
        "vp8" => actual == "vp8",
        "vp9" => actual == "vp9",
        "av1" => actual == "av1",
        _ => actual == expected,
    }
}

/// Duration tolerance: 5% of the expected length, or 2s, whichever is larger.
/// Loose on purpose — this is a sanity check against truncated/wrong-track
/// outputs, not a frame-accurate comparison.
fn duration_tolerance_secs(expected_secs: f64) -> f64 {
    (expected_secs * 0.05).max(2.0)
}

/// Legacy contract: preserves the verification guarantees of manifests created
/// before measured technical properties existed. New manifests do not use this
/// path.
fn check_artifact_legacy(
    record: &ArtifactRecord,
    node: Option<&ExecutionNode>,
) -> VerificationStatus {
    let meta = match std::fs::metadata(&record.output_path) {
        Ok(m) => m,
        Err(_) => return VerificationStatus::Missing,
    };
    if meta.len() == 0 {
        return VerificationStatus::Empty;
    }

    let probed = match probe_media(&record.output_path) {
        Ok(p) => p,
        Err(e) => {
            // Formats bbt can't parse at all (ATRAC's .aea/.oma) were never
            // shape-checked to begin with — exists + nonzero is the whole bar.
            if record.video_codec.is_none() && record.audio_codec.is_none() {
                return VerificationStatus::Ok;
            }
            return VerificationStatus::Unreadable {
                error: e.to_string(),
            };
        }
    };

    if !probed.container().eq_ignore_ascii_case(&record.container) {
        return VerificationStatus::ShapeMismatch {
            detail: format!(
                "container: expected {}, found {}",
                record.container,
                probed.container()
            ),
        };
    }

    if let (Some((rec_w, rec_h)), Some((w, h))) =
        (record.width.zip(record.height), probed.dimensions())
    {
        if (rec_w, rec_h) != (w, h) {
            return VerificationStatus::ShapeMismatch {
                detail: format!("dimensions: expected {rec_w}x{rec_h}, found {w}x{h}"),
            };
        }
    }

    if let (Some(node), Some(actual_secs)) = (node, probed.duration_secs()) {
        if let Some(expected_secs) = node.input.duration_secs {
            let tolerance = duration_tolerance_secs(expected_secs);
            if (actual_secs - expected_secs).abs() > tolerance {
                return VerificationStatus::DurationMismatch {
                    expected_secs,
                    actual_secs,
                };
            }
        }
    }

    VerificationStatus::Ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{EncodeParams, SourceFingerprint};
    use std::collections::BTreeMap;

    fn node(codec: &str, container: &str, extension: &str) -> ExecutionNode {
        ExecutionNode {
            id: Uuid::new_v4(),
            sequence: 0,
            input_path: "/tmp/input".into(),
            input: SourceFingerprint {
                size_bytes: 1,
                modified_at: Utc::now(),
                duration_secs: None,
                codec_summary: "test".to_string(),
            },
            output_path: "/tmp/output".into(),
            adapter: "ffmpeg".to_string(),
            params: EncodeParams {
                media_type: MediaType::Audio,
                container: container.to_string(),
                extension: extension.to_string(),
                cbr: true,
                audio_codec: codec.to_string(),
                audio_bitrate_kbps: None,
                audio_profile: None,
                sample_rate_hz: 44100,
                channels: 2,
                audio_bit_depth: None,
                dsd_conversion: None,
                preserve_artwork: true,
                video_preservation: None,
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
                gapless_trim: None,
                aac_priming: None,
                extra: BTreeMap::new(),
            },
        }
    }

    fn artifact(
        audio_codec: &str,
        detected_container: &str,
        bits_per_sample: Option<u32>,
    ) -> ArtifactInfo {
        ArtifactInfo {
            output_path: "/tmp/output".into(),
            size_bytes: 1,
            duration_ms: Some(1000),
            container: "test".to_string(),
            detected_container: Some(detected_container.to_string()),
            video_codec: None,
            video_profile: None,
            video_level: None,
            audio_codec: Some(audio_codec.to_string()),
            audio_profile: None,
            width: None,
            height: None,
            video_pixel_format: None,
            video_bit_depth: None,
            video_frame_rate: None,
            video_sample_aspect_ratio: None,
            video_display_aspect_ratio: None,
            video_bitrate_kbps: None,
            sample_rate_hz: Some(44100),
            channels: Some(2),
            bits_per_sample,
            bitrate_kbps: Some(128),
            priming_samples: None,
        }
    }

    #[test]
    fn explicit_bit_depth_is_checked_only_for_integer_audio() {
        let flac = node("flac", "flac", "flac");
        let actual = artifact("flac", "flac", Some(16));
        assert!(matches!(
            validate_artifact_info(&flac, &actual, VerificationScope::Full, Some(24)),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("bits per sample")
        ));
        assert!(matches!(
            validate_artifact_info(&flac, &actual, VerificationScope::Full, Some(16)),
            VerificationStatus::Ok
        ));
        assert!(matches!(
            validate_artifact_info(&flac, &actual, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let mut missing = artifact("flac", "flac", None);
        missing.bits_per_sample = None;
        assert!(matches!(
            validate_artifact_info(&flac, &missing, VerificationScope::Full, Some(16)),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("required measurement unavailable")
        ));

        let mp3 = node("mp3", "mp3", "mp3");
        let lossy = artifact("mp3", "mp3", None);
        assert!(matches!(
            validate_artifact_info(&mp3, &lossy, VerificationScope::Full, Some(16)),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("not applicable")
        ));
        assert!(matches!(
            validate_artifact_info(&mp3, &lossy, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));
    }

    fn video_node(codec: &str, profile: Option<&str>, level: Option<&str>) -> ExecutionNode {
        let mut node = node("aac", "mp4", "mp4");
        node.params.media_type = MediaType::Video;
        node.params.video_codec = Some(codec.to_string());
        node.params.video_profile = profile.map(str::to_string);
        node.params.video_level = level.map(str::to_string);
        node.params.width = Some(320);
        node.params.height = Some(240);
        node.params.pixel_format = Some("yuv420p".to_string());
        node.params.frame_rate = Some(25.0);
        node
    }

    fn video_artifact(codec: &str, profile: &str, level: &str) -> ArtifactInfo {
        let mut artifact = artifact("aac", "mp4", None);
        artifact.video_codec = Some(codec.to_string());
        artifact.video_profile = Some(profile.to_string());
        artifact.video_level = Some(level.to_string());
        artifact.width = Some(320);
        artifact.height = Some(240);
        artifact.video_pixel_format = Some("yuv420p".to_string());
        artifact.video_frame_rate = Some(25.0);
        artifact
    }

    #[test]
    fn video_profile_aliases_are_codec_specific() {
        let baseline = video_node("h264", Some("baseline"), None);
        let constrained = video_artifact("h264", "Constrained Baseline", "30");
        assert!(matches!(
            validate_artifact_info(&baseline, &constrained, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let mpeg4 = video_node("mpeg4", Some("simple"), None);
        let simple = video_artifact("mpeg4", "Simple Profile", "1");
        assert!(matches!(
            validate_artifact_info(&mpeg4, &simple, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let high = video_node("h264", Some("high"), None);
        let main = video_artifact("h264", "Main", "30");
        assert!(matches!(
            validate_artifact_info(&high, &main, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("video profile")
        ));
    }

    #[test]
    fn video_level_is_a_codec_specific_maximum_constraint() {
        let high = video_node("h264", Some("high"), Some("3.0"));
        let at = video_artifact("h264", "High", "30");
        let below = video_artifact("h264", "High", "21");
        let above = video_artifact("h264", "High", "40");
        assert!(matches!(
            validate_artifact_info(&high, &at, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));
        assert!(matches!(
            validate_artifact_info(&high, &below, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));
        assert!(matches!(
            validate_artifact_info(&high, &above, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("video level")
        ));

        // MPEG-4 level 1 must not be compared as H.264 level 1.
        let mpeg4 = video_node("mpeg4", Some("simple"), Some("1"));
        let simple = video_artifact("mpeg4", "Simple Profile", "1");
        assert!(matches!(
            validate_artifact_info(&mpeg4, &simple, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));
    }

    #[test]
    fn video_pixel_format_frame_rate_and_audio_profile_are_required_measurements() {
        let mut video = video_node("h264", Some("high"), Some("3.0"));
        video.params.audio_profile = Some("aac_low".to_string());
        let mut actual = video_artifact("h264", "High", "30");
        actual.audio_profile = Some("LC".to_string());
        assert!(matches!(
            validate_artifact_info(&video, &actual, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let mut wrong_pixel = actual.clone();
        wrong_pixel.video_pixel_format = Some("yuv444p".to_string());
        assert!(matches!(
            validate_artifact_info(&video, &wrong_pixel, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("pixel format")
        ));

        let mut wrong_rate = actual.clone();
        wrong_rate.video_frame_rate = Some(30.0);
        assert!(matches!(
            validate_artifact_info(&video, &wrong_rate, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("frame rate")
        ));

        let mut wrong_audio_profile = actual.clone();
        wrong_audio_profile.audio_profile = Some("HE-AAC".to_string());
        assert!(matches!(
            validate_artifact_info(&video, &wrong_audio_profile, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("audio profile")
        ));

        let mut missing_profile = actual.clone();
        missing_profile.video_profile = None;
        assert!(matches!(
            validate_artifact_info(&video, &missing_profile, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("video profile")
        ));
    }

    #[test]
    fn required_measurements_must_be_present() {
        let flac = node("flac", "flac", "flac");
        let mut actual = artifact("flac", "flac", Some(24));
        actual.sample_rate_hz = None;
        assert!(matches!(
            validate_artifact_info(&flac, &actual, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("sample rate")
        ));

        let mut actual = artifact("flac", "flac", Some(24));
        actual.detected_container = None;
        assert!(matches!(
            validate_artifact_info(&flac, &actual, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("detected container")
        ));
    }

    #[test]
    fn aliases_are_explicit_and_not_broad_fallbacks() {
        assert!(container_matches("amv", "amv", "avi"));
        assert!(!container_matches("amv", "amv", "mp4"));

        let wma = node("wma", "asf", "wma");
        let wma_actual = artifact("wmav2", "asf", None);
        assert!(matches!(
            validate_artifact_info(&wma, &wma_actual, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let wav = node("wav", "wav", "wav");
        let wav_actual = artifact("pcm_s16le", "wav", Some(16));
        assert!(matches!(
            validate_artifact_info(&wav, &wav_actual, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let audiobook = node("aac", "ipod", "m4b");
        let mut audiobook_actual = artifact("aac", "mp4", None);
        audiobook_actual.priming_samples = Some(0);
        assert!(matches!(
            validate_artifact_info(&audiobook, &audiobook_actual, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));

        let flac = node("flac", "flac", "flac");
        let mislabeled = artifact("mp3", "mp3", None);
        assert!(matches!(
            validate_artifact_info(&flac, &mislabeled, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { .. }
        ));
    }

    #[test]
    fn zero_priming_audiobook_requires_measured_zero() {
        let mut audiobook = node("aac", "ipod", "m4b");
        audiobook.params.audio_bitrate_kbps = Some(128);
        let mut actual = artifact("aac", "mp4", None);
        actual.priming_samples = Some(1024);
        assert!(matches!(
            validate_artifact_info(&audiobook, &actual, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { detail } if detail.contains("priming")
        ));

        actual.priming_samples = Some(0);
        assert!(matches!(
            validate_artifact_info(&audiobook, &actual, VerificationScope::Full, None),
            VerificationStatus::Ok
        ));
    }

    #[test]
    fn atrac_uses_the_explicit_existence_only_scope() {
        let atrac = node("atrac3", "atrac3", "atrac3");
        assert_eq!(
            verification_scope_for_node(&atrac),
            VerificationScope::ExistenceOnly
        );
        let unmeasured = ArtifactInfo {
            output_path: "/tmp/output".into(),
            size_bytes: 1,
            duration_ms: None,
            container: "oma".to_string(),
            detected_container: None,
            video_codec: None,
            video_profile: None,
            video_level: None,
            audio_codec: None,
            audio_profile: None,
            width: None,
            height: None,
            video_pixel_format: None,
            video_bit_depth: None,
            video_frame_rate: None,
            video_sample_aspect_ratio: None,
            video_display_aspect_ratio: None,
            video_bitrate_kbps: None,
            sample_rate_hz: None,
            channels: None,
            bits_per_sample: None,
            bitrate_kbps: None,
            priming_samples: None,
        };
        assert!(matches!(
            validate_artifact_info(
                &atrac,
                &unmeasured,
                verification_scope_for_node(&atrac),
                None
            ),
            VerificationStatus::Ok
        ));
    }

    #[test]
    fn existence_only_scope_does_not_claim_property_verification() {
        let flac = node("flac", "flac", "flac");
        let unmeasured = ArtifactInfo {
            output_path: "/tmp/output".into(),
            size_bytes: 1,
            duration_ms: None,
            container: "flac".to_string(),
            detected_container: None,
            video_codec: None,
            video_profile: None,
            video_level: None,
            audio_codec: None,
            audio_profile: None,
            width: None,
            height: None,
            video_pixel_format: None,
            video_bit_depth: None,
            video_frame_rate: None,
            video_sample_aspect_ratio: None,
            video_display_aspect_ratio: None,
            video_bitrate_kbps: None,
            sample_rate_hz: None,
            channels: None,
            bits_per_sample: None,
            bitrate_kbps: None,
            priming_samples: None,
        };
        assert!(matches!(
            validate_artifact_info(&flac, &unmeasured, VerificationScope::ExistenceOnly, None),
            VerificationStatus::Ok
        ));
        assert!(matches!(
            validate_artifact_info(&flac, &unmeasured, VerificationScope::Full, None),
            VerificationStatus::ShapeMismatch { .. }
        ));
    }
}
