// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The deterministic execution graph — frozen, serialized, hashable machine truth.
//!
//! A graph is fully resolved before any I/O begins: every parameter is explicit,
//! every input is fingerprinted (size/mtime/probed shape — see
//! `SourceFingerprint`), every output path is determined. The same graph run
//! against unchanged inputs must produce identical outputs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Schema 1.4 — source identity is a cheap staleness fingerprint (size/mtime/
/// probed shape) instead of a full-file SHA-256. bbt produces device-friendly
/// derivatives, not archival copies; hashing gigabytes of source video before
/// every encode was pure overhead for that job. See `SourceFingerprint`.
pub const GRAPH_SCHEMA_VERSION: &str = "1.4";

/// Whether a node encodes audio-only or a video file (with embedded audio track).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    #[default]
    Audio,
    Video,
}

/// iTunSMPB-derived gapless trim to apply when decoding AAC/M4A to canonical WAV.
/// Ensures output frame count matches CoreAudio / afconvert semantics.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GaplessTrim {
    /// Encoder priming samples (already handled by ffmpeg start_pts; recorded for auditability).
    pub encoder_delay: u64,
    /// Trailing padding samples stripped from the decoded output.
    pub trailing_padding: u64,
    /// Target output frame count (equals iTunSMPB word 3 when present).
    pub output_frames: u64,
}

/// A fully resolved, serializable transcoding plan ready for execution.
/// Saved as JSON — canonical ordering matters for stable hashing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionGraph {
    pub schema_version: String,
    pub graph_id: Uuid,
    pub created_at: DateTime<Utc>,
    /// SHA-256 of the canonically serialized nodes array.
    /// Changing any parameter changes this hash — use it to detect tampering or drift.
    pub graph_hash: String,
    pub nodes: Vec<ExecutionNode>,
}

/// A single encode operation with all parameters fully resolved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionNode {
    pub id: Uuid,
    /// Stable ordering index within the graph (for reproducible sequential execution)
    pub sequence: u32,
    pub input_path: PathBuf,
    /// Cheap facts about the source at plan time, used to detect whether the
    /// plan has gone stale before execution. Not a content hash.
    pub input: SourceFingerprint,
    pub output_path: PathBuf,
    /// Which adapter handles this node (e.g. "ffmpeg", "atrac")
    pub adapter: String,
    pub params: EncodeParams,
}

/// A cheap, non-cryptographic signal that a source file changed since plan
/// time — size, mtime, and the probed shape (duration + codec summary).
///
/// Deliberately not a content hash: bbt transcodes device-friendly derivatives
/// for daily use, not archival copies, and hashing a multi-gigabyte 4K source
/// before every encode is wasted I/O and RAM pressure for that job. If a
/// caller needs cryptographic provenance of a source file, that's a job for a
/// dedicated tool outside bbt's hot path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceFingerprint {
    pub size_bytes: u64,
    pub modified_at: DateTime<Utc>,
    pub duration_secs: Option<f64>,
    pub codec_summary: String,
}

impl SourceFingerprint {
    /// Re-check against the current filesystem state. False if the file is
    /// gone, or its size/mtime drifted from what was recorded at plan time.
    pub fn still_matches(&self, path: &std::path::Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        if meta.len() != self.size_bytes {
            return false;
        }
        match meta.modified() {
            Ok(m) => DateTime::<Utc>::from(m) == self.modified_at,
            // Platform/filesystem doesn't report mtime — size match is all we can do.
            Err(_) => true,
        }
    }
}

/// Fully resolved encoding parameters. All audio fields are always present.
/// Video fields are None for audio-only nodes.
/// BTreeMap fields use stable ordering for deterministic hashing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncodeParams {
    #[serde(default)]
    pub media_type: MediaType,

    pub container: String,
    pub extension: String,
    pub cbr: bool,

    // ── Audio track ───────────────────────────────────────────────────────────
    // For audio-only: the primary codec.
    // For video: the codec used for the embedded audio track.
    pub audio_codec: String,
    pub audio_bitrate_kbps: Option<u32>,
    /// Explicitly requested audio codec profile. Omitted from serialized
    /// graphs when absent so existing graph shapes and hashes are preserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_profile: Option<String>,
    pub sample_rate_hz: u32,
    pub channels: u8,

    /// Exact requested integer output bit depth. None preserves the existing
    /// behavior and omits this field from serialized graphs, preserving old
    /// graph hashes and enabling the field into the graph identity when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_bit_depth: Option<u32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsd_conversion: Option<DsdConversion>,

    /// For audio outputs, whether to copy embedded cover art/attached pictures.
    /// Defaults true so older serialized graphs preserve the previous behavior.
    #[serde(default = "default_preserve_artwork")]
    pub preserve_artwork: bool,

    /// Source facts required by an explicit stream-preserving video request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_preservation: Option<crate::video_preservation::VideoPreservation>,

    // ── Video stream ──────────────────────────────────────────────────────────
    // All None for audio-only nodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Frames per second. None = preserve source frame rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f32>,
    /// FFmpeg pixel format string (e.g. "yuv420p"). None = let FFmpeg decide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_format: Option<String>,
    /// FFmpeg filter string for the primary output video stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_filter: Option<String>,
    /// FFmpeg profile for the primary output video stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_profile: Option<String>,
    /// FFmpeg level for the primary output video stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_level: Option<String>,
    /// Poster image path to attach as a secondary video stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster_artwork_path: Option<PathBuf>,
    /// Hardware acceleration method to ask FFmpeg to use while decoding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hwaccel: Option<String>,
    /// FFmpeg movflags value, e.g. "+faststart".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub movflags: Option<String>,
    /// FFmpeg audio block size override for legacy muxer/codec combinations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_block_size: Option<u32>,

    // ── Gapless trim (AAC/M4A → WAV only) ────────────────────────────────────
    /// When set, the ffmpeg adapter applies `atrim=end_sample={output_frames}`
    /// to strip iTunSMPB trailing padding and match afconvert frame count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gapless_trim: Option<GaplessTrim>,

    /// Requested AAC encoder priming. `Some(0)` selects the Shuffle audiobook
    /// ADTS → drop-first-frame → ipod remux path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aac_priming: Option<u32>,

    // ── Adapter-specific overrides ────────────────────────────────────────────
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, String>,
}

/// Map an explicit integer bit-depth request to the FFmpeg encoder sample
/// format that produces the intended encoded precision.
///
/// The bundled FFmpeg 8.1 evidence is:
/// - FLAC: s16 -> 16-bit, s32 -> 24-bit; 32-bit FLAC is not supported.
/// - ALAC: s16p -> 16-bit, s32p -> 24-bit; 32-bit ALAC is not supported.
/// - PCM: the codec itself fixes the encoded width; s16/s32 is the accepted
///   decoder container format.
pub(crate) fn sample_format_for_audio_bit_depth(
    codec: &str,
    bits: u32,
) -> Result<&'static str, String> {
    let codec = codec.to_ascii_lowercase();
    match codec.as_str() {
        "flac" => match bits {
            16 => Ok("s16"),
            24 => Ok("s32"),
            32 => Err(
                "codec 'flac' does not support 32-bit output with the bundled FFmpeg; \
                 use --bit-depth 16 or 24"
                    .to_string(),
            ),
            _ => Err(format!(
                "codec 'flac' supports --bit-depth 16 or 24, not {bits}"
            )),
        },
        "alac" => match bits {
            16 => Ok("s16p"),
            24 => Ok("s32p"),
            32 => Err(
                "codec 'alac' does not support 32-bit output with the bundled FFmpeg; \
                 use --bit-depth 16 or 24"
                    .to_string(),
            ),
            _ => Err(format!(
                "codec 'alac' supports --bit-depth 16 or 24, not {bits}"
            )),
        },
        "aal3" | "aalp" => match bits {
            16 => Ok("s16"),
            _ => Err(format!(
                "codec '{codec}' is 16-bit only; requested --bit-depth {bits}"
            )),
        },
        "pcm_s16le" => match bits {
            16 => Ok("s16"),
            _ => Err(format!(
                "codec 'pcm_s16le' is fixed at 16-bit; requested --bit-depth {bits} is contradictory"
            )),
        },
        "pcm_s24le" => match bits {
            24 => Ok("s32"),
            _ => Err(format!(
                "codec 'pcm_s24le' is fixed at 24-bit; requested --bit-depth {bits} is contradictory"
            )),
        },
        "pcm_s32le" => match bits {
            32 => Ok("s32"),
            _ => Err(format!(
                "codec 'pcm_s32le' is fixed at 32-bit; requested --bit-depth {bits} is contradictory"
            )),
        },
        "wav" => match bits {
            16 => Ok("s16"),
            _ => Err(format!(
                "codec 'wav' is the pcm_s16le alias and only supports --bit-depth 16; \
                 requested {bits}; use --codec pcm_s24le for 24-bit WAV"
            )),
        },
        "pcm_f32le" => Err(
            "codec 'pcm_f32le' is floating-point PCM and does not have an integer bit depth"
                .to_string(),
        ),
        "mp3" | "aac" | "aac_at" | "vorbis" | "opus" | "wma" | "atrac1" | "atrac3"
        | "atrac3p" | "adpcm_ima_amv" => Err(format!(
            "codec '{codec}' is lossy or non-integer and does not support explicit integer bit depth"
        )),
        _ => Err(format!(
            "codec '{codec}' does not support explicit integer bit depth"
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsdConversion {
    pub decoder: String,
    pub output_layout: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_dsdiff_metadata: bool,
}

pub(crate) fn mp3_sample_rate_supported(rate: u32) -> bool {
    matches!(
        rate,
        8000 | 11025 | 12000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000
    )
}

pub(crate) fn unsupported_mp3_sample_rate(rate: u32) -> String {
    format!(
        "MP3 cannot encode at {rate} Hz. Set --sample-rate to one of 8000, 11025, 12000, \
         16000, 22050, 24000, 32000, 44100, or 48000 Hz."
    )
}

fn default_preserve_artwork() -> bool {
    true
}

impl ExecutionGraph {
    pub fn new(nodes: Vec<ExecutionNode>) -> Self {
        let graph_id = Uuid::new_v4();
        let graph_hash = compute_graph_hash(&nodes);
        Self {
            schema_version: GRAPH_SCHEMA_VERSION.to_string(),
            graph_id,
            created_at: Utc::now(),
            graph_hash,
            nodes,
        }
    }

    pub fn save_to_file(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn load_from_file(path: &std::path::Path) -> anyhow::Result<Self> {
        use crate::error::BbtError;
        let content =
            std::fs::read_to_string(path).map_err(|_| BbtError::GraphNotFound(path.to_owned()))?;
        serde_json::from_str(&content).map_err(|e| {
            BbtError::InvalidGraph {
                path: path.to_owned(),
                reason: e.to_string(),
            }
            .into()
        })
    }

    /// Recompute and verify the graph hash. Returns true if intact.
    pub fn verify_hash(&self) -> bool {
        compute_graph_hash(&self.nodes) == self.graph_hash
    }
}

fn compute_graph_hash(nodes: &[ExecutionNode]) -> String {
    use sha2::{Digest, Sha256};
    let canonical = serde_json::to_string(nodes).expect("nodes always serialize");
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> EncodeParams {
        EncodeParams {
            media_type: MediaType::Audio,
            container: "flac".to_string(),
            extension: "flac".to_string(),
            cbr: true,
            audio_codec: "flac".to_string(),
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
        }
    }

    #[test]
    fn absent_bit_depth_does_not_change_serialized_graph_shape() {
        let mut params = params();
        let json = serde_json::to_value(&params).unwrap();
        assert!(
            json.get("audio_bit_depth").is_none(),
            "absent bit depth must not serialize a graph field"
        );
        let loaded: EncodeParams = serde_json::from_value(json).unwrap();
        assert_eq!(loaded.audio_bit_depth, None);

        params.audio_bit_depth = Some(16);
        let json = serde_json::to_value(&params).unwrap();
        assert_eq!(json["audio_bit_depth"], 16);
    }

    #[test]
    fn absent_audio_profile_does_not_change_serialized_graph_shape() {
        let mut params = params();
        let json = serde_json::to_value(&params).unwrap();
        assert!(
            json.get("audio_profile").is_none(),
            "absent audio profile must not serialize a graph field"
        );
        let loaded: EncodeParams = serde_json::from_value(json).unwrap();
        assert_eq!(loaded.audio_profile, None);

        params.audio_profile = Some("aac_low".to_string());
        let json = serde_json::to_value(&params).unwrap();
        assert_eq!(json["audio_profile"], "aac_low");
    }

    #[test]
    fn hash_survives_reload_of_a_52759_sample_duration() {
        let graph = ExecutionGraph::new(vec![ExecutionNode {
            id: Uuid::new_v4(),
            sequence: 0,
            input_path: "in.wav".into(),
            input: SourceFingerprint {
                size_bytes: 1,
                modified_at: Utc::now(),
                duration_secs: Some(52_759.0 / 44_100.0),
                codec_summary: "pcm_s16le".to_string(),
            },
            output_path: "out.flac".into(),
            adapter: "ffmpeg".to_string(),
            params: params(),
        }]);

        // Two generations: graph file, then the copy embedded in a manifest.
        let mut json = serde_json::to_string_pretty(&graph).unwrap();
        for _ in 0..2 {
            let loaded: ExecutionGraph = serde_json::from_str(&json).unwrap();
            assert!(loaded.verify_hash());
            assert_eq!(
                loaded.nodes[0].input.duration_secs,
                graph.nodes[0].input.duration_secs
            );
            json = serde_json::to_string_pretty(&loaded).unwrap();
        }
    }

    #[test]
    fn bit_depth_mapping_matches_bundled_toolchain_evidence() {
        assert_eq!(
            sample_format_for_audio_bit_depth("flac", 16).unwrap(),
            "s16"
        );
        assert_eq!(
            sample_format_for_audio_bit_depth("flac", 24).unwrap(),
            "s32"
        );
        assert_eq!(
            sample_format_for_audio_bit_depth("alac", 16).unwrap(),
            "s16p"
        );
        assert_eq!(
            sample_format_for_audio_bit_depth("alac", 24).unwrap(),
            "s32p"
        );
        assert_eq!(
            sample_format_for_audio_bit_depth("pcm_s16le", 16).unwrap(),
            "s16"
        );
        assert_eq!(
            sample_format_for_audio_bit_depth("pcm_s24le", 24).unwrap(),
            "s32"
        );
        assert_eq!(
            sample_format_for_audio_bit_depth("pcm_s32le", 32).unwrap(),
            "s32"
        );
        assert_eq!(sample_format_for_audio_bit_depth("wav", 16).unwrap(), "s16");
    }

    #[test]
    fn unsupported_or_contradictory_depths_are_rejected() {
        assert!(sample_format_for_audio_bit_depth("flac", 32).is_err());
        assert!(sample_format_for_audio_bit_depth("alac", 32).is_err());
        assert!(sample_format_for_audio_bit_depth("pcm_s16le", 24).is_err());
        assert!(sample_format_for_audio_bit_depth("pcm_s24le", 16).is_err());
        assert!(sample_format_for_audio_bit_depth("pcm_s32le", 24).is_err());
        assert!(sample_format_for_audio_bit_depth("wav", 24).is_err());
        assert!(sample_format_for_audio_bit_depth("pcm_f32le", 16).is_err());
        assert!(sample_format_for_audio_bit_depth("mp3", 16).is_err());
        assert!(sample_format_for_audio_bit_depth("aac", 16).is_err());
        assert!(sample_format_for_audio_bit_depth("wma", 16).is_err());
        assert!(sample_format_for_audio_bit_depth("atrac3", 16).is_err());
    }
}
