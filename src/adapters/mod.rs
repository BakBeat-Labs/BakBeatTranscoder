// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Encoder adapter trait and artifact types.
//! Adapters are stateless — all encoding parameters come in via ExecutionNode,
//! all results come out via ArtifactInfo. Adapters are replaceable by design.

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
    pub audio_codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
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
pub(crate) fn measure_artifact(path: &std::path::Path) -> Result<ArtifactInfo, AdapterError> {
    let size_bytes = std::fs::metadata(path)?.len();
    if size_bytes == 0 {
        return Err(AdapterError::EncodeFailed {
            path: path.to_path_buf(),
            stderr: "output file is empty".to_string(),
        });
    }

    let info = crate::probe::probe_media(path).map_err(|error| AdapterError::DecodeFailed {
        path: path.to_path_buf(),
        stderr: error.to_string(),
    })?;
    Ok(artifact_info_from_media(path, size_bytes, &info))
}

/// Build an `ArtifactInfo` by re-probing a freshly encoded output — cheap
/// header-level facts (container, codec, dimensions, duration), not a
/// content hash. A format bbt itself can't probe (ATRAC's .aea/.oma) is
/// represented by an unmeasured artifact; validation decides whether that is
/// acceptable under the applicable contract.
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
    let (
        detected_container,
        video_codec,
        audio_codec,
        width,
        height,
        sample_rate_hz,
        channels,
        bits_per_sample,
        bitrate_kbps,
        priming_samples,
    ) = match info {
        crate::probe::MediaInfo::Audio(a) => (
            a.detected_container.clone(),
            None,
            Some(a.codec.clone()),
            None,
            None,
            a.sample_rate_hz,
            a.channels,
            a.bits_per_sample,
            a.bitrate_kbps,
            a.priming_samples,
        ),
        crate::probe::MediaInfo::Video(v) => {
            let audio = v.audio_streams.first();
            (
                v.detected_container.clone(),
                v.video_streams.first().map(|s| s.codec.clone()),
                audio.map(|s| s.codec.clone()),
                v.video_streams.first().map(|s| s.width),
                v.video_streams.first().map(|s| s.height),
                audio.and_then(|s| s.sample_rate_hz),
                audio.and_then(|s| s.channels),
                None,
                audio.and_then(|s| s.bitrate_kbps),
                None,
            )
        }
    };

    ArtifactInfo {
        output_path: path.to_path_buf(),
        size_bytes,
        duration_ms,
        container: info.container().to_string(),
        detected_container,
        video_codec,
        audio_codec,
        width,
        height,
        sample_rate_hz,
        channels,
        bits_per_sample,
        bitrate_kbps,
        priming_samples,
    }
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
        audio_codec: None,
        width: None,
        height: None,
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
