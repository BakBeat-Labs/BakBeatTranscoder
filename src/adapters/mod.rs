// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Encoder adapter trait and artifact types.
//! Adapters are stateless — all encoding parameters come in via ExecutionNode,
//! all results come out via ArtifactInfo. Adapters are replaceable by design.

pub mod aal;
pub mod atrac;
pub mod ffmpeg;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::AdapterError;
use crate::graph::ExecutionNode;
use crate::progress::EncodeProgressSample;

/// Result of a successful encode operation — the facts needed to decide the
/// output exists, is playable-shaped, and matches what was asked for. Not a
/// content hash: see `crate::graph::SourceFingerprint` for why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactInfo {
    pub output_path: PathBuf,
    pub size_bytes: u64,
    /// Duration probed from the output file, if available.
    pub duration_ms: Option<u64>,
    /// Existing extension/container-derived value retained for compatibility.
    pub container: String,
    /// Container identity measured from the artifact content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_container: Option<String>,
    pub video_codec: Option<String>,
    /// Measured video profile, codec-specific (e.g. `Constrained Baseline`,
    /// `Main`, `High`, `Simple Profile`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_profile: Option<String>,
    /// Measured codec-specific video level (e.g. H.264 `30` = 3.0,
    /// MPEG-4 Part 2 `1` = Level 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_level: Option<String>,
    pub audio_codec: Option<String>,
    /// Measured audio codec profile (e.g. AAC `LC`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_profile: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Measured video pixel format (e.g. `yuv420p`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_pixel_format: Option<String>,
    /// Measured encoded video bit depth, where observable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_bit_depth: Option<u32>,
    /// Measured video frame rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_frame_rate: Option<f32>,
    /// Measured video sample (pixel) aspect ratio, e.g. `1:1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_sample_aspect_ratio: Option<String>,
    /// Measured video display aspect ratio, e.g. `4:3`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_display_aspect_ratio: Option<String>,
    /// Measured video stream bitrate. Informational, not an exact target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_bitrate_kbps: Option<u32>,
    /// Measured audio properties from the artifact itself.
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
}

/// Trait implemented by all encoder backends.
/// Adapters must be Send + Sync — the graph executor will run them
/// across threads when concurrency is enabled in a future release.
pub trait EncoderAdapter: Send + Sync {
    /// Codec strings this adapter can produce (e.g. ["mp3", "aac", "flac"])
    fn supported_output_codecs(&self) -> &[&str];

    /// Whether the underlying binary is present and executable.
    fn is_available(&self) -> bool;

    /// Whether this adapter's active binary can actually produce the given
    /// codec right now. Defaults to a static membership check against
    /// `supported_output_codecs`; adapters whose binary may be built without
    /// some optional encoder (e.g. FFmpeg without `--enable-libxvid`) should
    /// override this with a runtime check.
    fn is_codec_available(&self, codec: &str) -> bool {
        self.supported_output_codecs().contains(&codec)
    }

    /// Encode one node. Receives fully resolved parameters.
    /// Must not modify the input file. Output directory will be created if absent.
    fn encode(&self, node: &ExecutionNode) -> Result<ArtifactInfo, AdapterError>;

    /// Encode one node while optionally reporting intra-file progress.
    ///
    /// Adapters that do not implement progress keep the exact `encode` behavior.
    /// Progress samples are informational only; the returned `ArtifactInfo` and
    /// the caller's completion events remain authoritative.
    fn encode_with_progress(
        &self,
        node: &ExecutionNode,
        progress: Option<&mut dyn FnMut(EncodeProgressSample)>,
    ) -> Result<ArtifactInfo, AdapterError> {
        let _ = progress;
        self.encode(node)
    }
}

/// Measure an artifact without a fallback. Verification uses this path so an
/// unreadable required artifact cannot be mistaken for a successful one.
pub(crate) fn measure_artifact(
    path: &std::path::Path,
    exact_adts_duration: bool,
) -> Result<ArtifactInfo, AdapterError> {
    let size_bytes = std::fs::metadata(path)?.len();
    if size_bytes == 0 {
        return Err(AdapterError::EncodeFailed {
            path: path.to_path_buf(),
            stderr: "output file is empty".to_string(),
        });
    }

    let info = crate::probe::probe_artifact_media(path, exact_adts_duration).map_err(|error| {
        AdapterError::DecodeFailed {
            path: path.to_path_buf(),
            stderr: error.to_string(),
        }
    })?;
    if let crate::probe::MediaInfo::Audio(audio) = &info {
        if !audio.sample_rate_hz.is_some_and(|rate| rate > 0)
            || !audio.channels.is_some_and(|channels| channels > 0)
        {
            return Err(AdapterError::DecodeFailed {
                path: path.to_path_buf(),
                stderr: "artifact has no readable audio stream parameters".into(),
            });
        }
    }
    Ok(artifact_info_from_media(path, size_bytes, &info))
}

/// Build an `ArtifactInfo` by re-probing a freshly encoded output — cheap
/// header-level facts (container, codec, dimensions, duration), not a
/// content hash. Some legacy targets permit unmeasured artifacts.
pub(crate) fn probe_output(path: &std::path::Path) -> Result<ArtifactInfo, AdapterError> {
    let size_bytes = std::fs::metadata(path)?.len();
    if size_bytes == 0 {
        return Err(AdapterError::EncodeFailed {
            path: path.to_path_buf(),
            stderr: "output file is empty".to_string(),
        });
    }

    match crate::probe::probe_media(path) {
        Ok(info) => Ok(artifact_info_from_media(path, size_bytes, &info)),
        Err(e) => {
            tracing::debug!(path = ?path, error = %e, "post-encode probe skipped: format not parseable by bbt's probers");
            Ok(unmeasured_artifact(path, size_bytes))
        }
    }
}

fn artifact_info_from_media(
    path: &std::path::Path,
    size_bytes: u64,
    info: &crate::probe::MediaInfo,
) -> ArtifactInfo {
    let duration_ms = info.duration_secs().map(|d| (d * 1000.0).round() as u64);
    let mut artifact = ArtifactInfo {
        output_path: path.to_path_buf(),
        size_bytes,
        duration_ms,
        container: info.container().to_string(),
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

    match info {
        crate::probe::MediaInfo::Audio(a) => {
            artifact.detected_container = a.detected_container.clone();
            artifact.audio_codec = Some(a.codec.clone());
            artifact.audio_profile = a.profile.clone();
            artifact.sample_rate_hz = a.sample_rate_hz;
            artifact.channels = a.channels;
            artifact.bits_per_sample = a.bits_per_sample;
            artifact.bitrate_kbps = a.bitrate_kbps;
            artifact.priming_samples = a.priming_samples;
        }
        crate::probe::MediaInfo::Video(v) => {
            artifact.detected_container = v.detected_container.clone();
            if let Some(video) = v.video_streams.first() {
                artifact.video_codec = Some(video.codec.clone());
                artifact.video_profile = video.profile.clone();
                artifact.video_level = video.level.clone();
                artifact.width = video.width;
                artifact.height = video.height;
                artifact.video_pixel_format = video.pixel_format.clone();
                artifact.video_bit_depth = video.bit_depth;
                artifact.video_frame_rate = video.frame_rate;
                artifact.video_sample_aspect_ratio = video.sample_aspect_ratio.clone();
                artifact.video_display_aspect_ratio = video.display_aspect_ratio.clone();
                artifact.video_bitrate_kbps = video.bitrate_kbps;
            }
            if let Some(audio) = v.audio_streams.first() {
                artifact.audio_codec = Some(audio.codec.clone());
                artifact.audio_profile = audio.profile.clone();
                artifact.sample_rate_hz = audio.sample_rate_hz;
                artifact.channels = audio.channels;
                artifact.bitrate_kbps = audio.bitrate_kbps;
            }
        }
    }

    artifact
}

pub(crate) fn unmeasured_artifact(path: &std::path::Path, size_bytes: u64) -> ArtifactInfo {
    let container = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_string();
    ArtifactInfo {
        output_path: path.to_path_buf(),
        size_bytes,
        duration_ms: None,
        container,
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
    }
}

/// Create parent directories for a path if they don't exist.
pub(crate) fn ensure_parent(path: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}
