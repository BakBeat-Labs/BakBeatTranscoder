// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Capability resolver — detects available encoder backends and validates
//! that a planned set of jobs can be fully executed before any encoding starts.
//!
//! The resolver enforces the invariant: fail completely before starting,
//! never fail partway through a batch.

use std::collections::HashMap;

use anyhow::Result;

use crate::aal;
use crate::adapters::aal::AalAdapter;
use crate::adapters::atrac::AtracAdapter;
use crate::adapters::ffmpeg::FfmpegAdapter;
use crate::adapters::EncoderAdapter;
use crate::binaries;
use crate::error::BbtError;
use crate::planner::PlannedJob;

/// The set of encoder adapters available on this system.
pub struct ResolvedCapabilities {
    pub adapters: HashMap<String, Box<dyn EncoderAdapter>>,
}

impl ResolvedCapabilities {
    /// Detect all available adapters.
    pub fn detect() -> Self {
        let mut adapters: HashMap<String, Box<dyn EncoderAdapter>> = HashMap::new();

        if let Some(ffmpeg) = FfmpegAdapter::detect() {
            adapters.insert("ffmpeg".to_string(), Box::new(ffmpeg));
        }

        let atrac = AtracAdapter::detect();
        if atrac.is_available() {
            adapters.insert("atrac".to_string(), Box::new(atrac));
        }

        if let Some(aal) = AalAdapter::detect() {
            adapters.insert("aal".to_string(), Box::new(aal));
        }

        Self { adapters }
    }

    pub fn has_adapter(&self, name: &str) -> bool {
        self.adapters.contains_key(name)
    }

    pub fn supports_audio_encoder(&self, codec: &str) -> bool {
        self.adapter_for_codec(codec)
            .and_then(|adapter| self.adapters.get(adapter))
            .is_some_and(|adapter| adapter.is_codec_available(codec))
    }

    /// Find the best available adapter for a given output codec.
    /// ATRAC codecs route exclusively to the atrac adapter, AAL to the aal one.
    /// All other codecs route to ffmpeg.
    pub fn adapter_for_codec(&self, codec: &str) -> Option<&str> {
        let preference: &[&str] = match codec {
            "atrac1" | "atrac3" | "atrac3p" => &["atrac"],
            "aal3" | "aalp" => &["aal"],
            _ => &["ffmpeg"],
        };
        for name in preference {
            // The ATRAC3plus encoder is optional within the ATRAC backend.
            if self
                .adapters
                .get(*name)
                .is_some_and(|a| codec != "atrac3p" || a.is_codec_available(codec))
            {
                return Some(name);
            }
        }
        None
    }

    /// Validate that every job in the plan can be satisfied.
    /// Returns an error describing *all* unsatisfied requirements, not just the first.
    /// This is the "fail completely before starting" gate.
    pub fn validate_plan(&self, jobs: &[PlannedJob]) -> Result<()> {
        let mut errors: Vec<String> = Vec::new();

        // Check that at least ffmpeg is present for any non-ATRAC job
        let needs_ffmpeg = jobs.iter().any(|j| {
            !matches!(
                j.params.audio_codec.as_str(),
                "atrac1" | "atrac3" | "atrac3p"
            )
        });
        let needs_atrac = jobs.iter().any(|j| {
            matches!(
                j.params.audio_codec.as_str(),
                "atrac1" | "atrac3" | "atrac3p"
            )
        });

        if needs_ffmpeg && !self.has_adapter("ffmpeg") {
            errors.push(
                "FFmpeg is required but not found in PATH. \
                 Install from https://ffmpeg.org or via your package manager."
                    .to_string(),
            );
        }

        if needs_atrac && !self.has_adapter("atrac") {
            errors.push(
                "ATRAC encoding requires atracdenc (open source) or atracenc. \
                 Install atracdenc from https://github.com/dcherednik/atracdenc \
                 and ensure it is in your PATH."
                    .to_string(),
            );
        }

        if jobs
            .iter()
            .any(|j| aal::is_aal_codec(&j.params.audio_codec))
            && !self.has_adapter("aal")
        {
            errors.push(
                "ATRAC Advanced Lossless encoding requires atracdenc-aal (AtracDEnc-AAL) \
                 and FFmpeg. Set BBT_ATRACDENC_AAL_PATH or place atracdenc-aal beside bbt."
                    .to_string(),
            );
        }

        if self
            .adapters
            .get("atrac")
            .is_some_and(|a| !a.is_codec_available("atrac3p"))
            && jobs.iter().any(|j| j.params.audio_codec == "atrac3p")
        {
            errors.push(
                "codec 'atrac3p' requires an atracdenc build with the atrac3plus encoder; \
                 the selected ATRAC encoder does not offer it"
                    .to_string(),
            );
        }

        // AAL sources can only be reconstructed by the native decoder.
        if jobs
            .iter()
            .any(|j| aal::is_aal_codec(&j.fingerprint.codec_summary))
            && binaries::find_atracdenc_aal().is_none()
        {
            errors.push(
                "decoding ATRAC Advanced Lossless sources requires atracdenc-aal. \
                 Set BBT_ATRACDENC_AAL_PATH or place atracdenc-aal beside bbt."
                    .to_string(),
            );
        }

        // Check each job individually for unresolvable codec
        for job in jobs {
            if job.params.video_preservation.is_none()
                && !self.supports_audio_encoder(&job.params.audio_codec)
            {
                errors.push(format!(
                    "this BBT installation cannot encode codec '{}' (file: {}); see bbt capabilities",
                    job.params.audio_codec,
                    job.source_path.display()
                ));
            }

            if let Some(video_codec) = &job.params.video_codec {
                match self.adapters.get("ffmpeg") {
                    Some(adapter) if adapter.is_codec_available(video_codec) => {}
                    Some(_) => {
                        errors.push(format!(
                            "Bundled ffmpeg does not provide the required encoder for video codec '{}' \
                             (file: {})",
                            video_codec,
                            job.source_path.display()
                        ));
                    }
                    _ => {
                        errors.push(format!(
                            "no adapter can encode video to codec '{}' (file: {})",
                            video_codec,
                            job.source_path.display()
                        ));
                    }
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(BbtError::CapabilityError(errors.join("\n")).into())
        }
    }

    /// Assign an adapter name to each job. Call after validate_plan succeeds.
    pub fn assign_adapters(&self, jobs: &mut Vec<PlannedJob>) {
        for job in jobs {
            job.assigned_adapter = self
                .adapter_for_codec(&job.params.audio_codec)
                .map(str::to_string);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::ffmpeg::FfmpegAdapter;
    use crate::graph::{EncodeParams, MediaType};
    use std::collections::BTreeMap;

    fn gpx_mt861b_job() -> PlannedJob {
        PlannedJob {
            source_path: "/tmp/in.mp4".into(),
            output_path: "/tmp/out.avi".into(),
            assigned_adapter: None,
            fingerprint: crate::graph::SourceFingerprint {
                size_bytes: 0,
                modified_at: chrono::Utc::now(),
                duration_secs: None,
                codec_summary: "test".to_string(),
            },
            params: EncodeParams {
                media_type: MediaType::Video,
                container: "avi".to_string(),
                extension: "avi".to_string(),
                cbr: true,
                audio_codec: "mp3".to_string(),
                audio_bitrate_kbps: Some(64),
                audio_profile: None,
                sample_rate_hz: 44100,
                channels: 2,
                audio_bit_depth: None,
                dsd_conversion: None,
                preserve_artwork: true,
                video_preservation: None,
                video_codec: Some("xvid".to_string()),
                video_bitrate_kbps: Some(256),
                width: Some(320),
                height: Some(240),
                frame_rate: Some(20.0),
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

    fn capabilities_with_ffmpeg(has_libxvid: bool) -> ResolvedCapabilities {
        let mut adapters: HashMap<String, Box<dyn EncoderAdapter>> = HashMap::new();
        adapters.insert(
            "ffmpeg".to_string(),
            Box::new(FfmpegAdapter::for_testing(has_libxvid)),
        );
        ResolvedCapabilities { adapters }
    }

    #[test]
    fn xvid_target_blocked_when_ffmpeg_lacks_libxvid() {
        let capabilities = capabilities_with_ffmpeg(false);
        let err = capabilities.validate_plan(&[gpx_mt861b_job()]).unwrap_err();
        assert!(
            err.to_string().contains(
                "Bundled ffmpeg does not provide the required encoder for video codec 'xvid'"
            ),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn xvid_target_permitted_when_ffmpeg_has_libxvid() {
        let capabilities = capabilities_with_ffmpeg(true);
        assert!(capabilities.validate_plan(&[gpx_mt861b_job()]).is_ok());
    }

    #[test]
    fn amv_target_permitted_when_ffmpeg_has_amv() {
        let capabilities = capabilities_with_ffmpeg(true);
        let mut job = gpx_mt861b_job();
        job.params.video_codec = Some("amv".to_string());
        job.params.container = "amv".to_string();
        job.params.extension = "amv".to_string();
        assert!(capabilities.validate_plan(&[job]).is_ok());
    }

    #[test]
    fn xvid_target_blocked_when_ffmpeg_missing_entirely() {
        let capabilities = ResolvedCapabilities {
            adapters: HashMap::new(),
        };
        let err = capabilities.validate_plan(&[gpx_mt861b_job()]).unwrap_err();
        // Missing ffmpeg produces both the generic "ffmpeg is required" error
        // and the video-codec-specific one; just assert the batch fails.
        assert!(err.to_string().contains("no adapter can encode video"));
    }
}
