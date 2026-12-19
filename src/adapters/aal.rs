// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ATRAC Advanced Lossless encoder adapter.
//!
//! Two steps, like ATRAC: FFmpeg prepares a 44.1 kHz / 16-bit / stereo WAV,
//! then `atracdenc-aal` encodes it. The planner guarantees the preparation is
//! either bit-preserving or a conversion the caller explicitly asked for.
//!
//! Decoding AAL sources is handled by the executor, for every target codec.

use std::path::PathBuf;

use crate::aal;
use crate::adapters::ffmpeg::FfmpegAdapter;
use crate::adapters::{ensure_parent, probe_output, ArtifactInfo, EncoderAdapter};
use crate::binaries;
use crate::error::AdapterError;
use crate::graph::ExecutionNode;

pub struct AalAdapter {
    binary: PathBuf,
    ffmpeg: FfmpegAdapter,
}

impl AalAdapter {
    pub fn detect() -> Option<Self> {
        let binary = binaries::find_atracdenc_aal()?;
        aal::tool_report(&binary)?;
        Some(Self {
            binary,
            ffmpeg: FfmpegAdapter::detect()?,
        })
    }
}

impl EncoderAdapter for AalAdapter {
    fn supported_output_codecs(&self) -> &[&str] {
        &["aal3", "aalp"]
    }

    fn is_available(&self) -> bool {
        true
    }

    fn encode(&self, node: &ExecutionNode) -> Result<ArtifactInfo, AdapterError> {
        let failed = |message: String| AdapterError::EncodeFailed {
            path: node.input_path.clone(),
            stderr: message,
        };
        let params = &node.params;
        let profile = aal::requested_profile(
            &params.audio_codec,
            params.audio_profile.as_deref(),
            params.audio_bitrate_kbps,
        )
        .map_err(|error| failed(error.to_string()))?;

        ensure_parent(&node.output_path)?;
        let temp = tempfile::tempdir().map_err(AdapterError::Io)?;

        let mut pcm = node.clone();
        pcm.output_path = temp.path().join("intermediate.wav");
        pcm.params.audio_codec = "pcm_s16le".into();
        pcm.params.container = "wav".into();
        pcm.params.extension = "wav".into();
        pcm.params.audio_bitrate_kbps = None;
        pcm.params.audio_profile = None;
        pcm.params.audio_bit_depth = None;
        pcm.params.audio_block_size = None;
        pcm.params.movflags = None;
        pcm.params.preserve_artwork = false;
        self.ffmpeg.encode(&pcm)?;

        aal::encode(&self.binary, &pcm.output_path, &node.output_path, profile)
            .map_err(|error| failed(format!("{error:#}")))?;
        probe_output(&node.output_path)
    }
}
