// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ATRAC encoder adapter using atracdenc (preferred, open source, LGPL) or
//! atracenc (Sony binary, if available). Handles MiniDisc SP, LP2, and LP4 modes.
//!
//! ATRAC encoding requires a two-step pipeline:
//!   1. FFmpeg decodes input to an intermediate PCM WAV (44.1 kHz stereo)
//!   2. atracdenc encodes the WAV to the ATRAC output format
//!
//! The intermediate WAV is written to a temp directory and cleaned up after encode.
//!
//! Output formats:
//!   atrac1  (MD SP)  → .aea  (raw ATRAC1 data, ~292 kbps)
//!   atrac3  (MD LP2) → .oma  (ATRAC3, 132 kbps)
//!   atrac3  (MD LP4) → .oma  (ATRAC3, 66 kbps)
//!   atrac3p          → .oma  (ATRAC3plus, atracdenc builds with `atrac3plus` only)

use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;
use tracing::{debug, trace};

use crate::adapters::{ensure_parent, probe_output, ArtifactInfo, EncoderAdapter};
use crate::binaries;
use crate::error::AdapterError;
use crate::graph::ExecutionNode;

pub struct AtracAdapter {
    /// atracdenc binary (preferred, open source, LGPL)
    atracdenc: Option<PathBuf>,
    /// atracenc binary (Sony, fallback)
    atracenc: Option<PathBuf>,
    /// FFmpeg binary — required for the decode-to-WAV step
    ffmpeg: Option<PathBuf>,
    /// Whether the selected encoder can produce ATRAC3plus.
    atrac3plus: bool,
}

impl AtracAdapter {
    pub fn detect() -> Self {
        let atracdenc = binaries::find_atracdenc();
        let atrac3plus = atracdenc.as_deref().is_some_and(probe_atrac3plus);
        Self {
            atrac3plus,
            atracdenc,
            atracenc: None, // find_atracdenc() already checks atracenc as fallback
            ffmpeg: binaries::find_ffmpeg(),
        }
    }

    fn encoder_binary(&self) -> Option<(&PathBuf, AtracTool)> {
        if let Some(p) = &self.atracdenc {
            return Some((p, AtracTool::Atracdenc));
        }
        if let Some(p) = &self.atracenc {
            return Some((p, AtracTool::Atracenc));
        }
        None
    }

    /// Decode input to a temporary WAV file using FFmpeg.
    fn decode_to_wav(
        &self,
        input: &std::path::Path,
        tmp_dir: &TempDir,
        sample_rate: u32,
        channels: u8,
    ) -> Result<PathBuf, AdapterError> {
        let ffmpeg = self
            .ffmpeg
            .as_ref()
            .ok_or_else(|| AdapterError::BinaryNotFound {
                binary: "ffmpeg".to_string(),
            })?;

        let wav_path = tmp_dir.path().join("intermediate.wav");
        trace!(?ffmpeg, input = ?input, wav = ?wav_path, "decoding to intermediate WAV");

        let output = Command::new(ffmpeg)
            .args([
                "-y",
                "-i",
                &input.to_string_lossy(),
                "-ar",
                &sample_rate.to_string(),
                "-ac",
                &channels.to_string(),
                // 16-bit signed PCM — atracdenc expects standard WAV
                "-codec:a",
                "pcm_s16le",
                "-f",
                "wav",
                &wav_path.to_string_lossy(),
            ])
            .output()
            .map_err(AdapterError::Io)?;

        if !output.status.success() {
            return Err(AdapterError::DecodeFailed {
                path: input.to_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            });
        }

        Ok(wav_path)
    }

    fn encode_atrac(
        &self,
        binary: &PathBuf,
        tool: AtracTool,
        wav_input: &std::path::Path,
        output: &std::path::Path,
        codec: &str,
        bitrate_kbps: Option<u32>,
    ) -> Result<(), AdapterError> {
        let args = match tool {
            AtracTool::Atracdenc => build_atracdenc_args(wav_input, output, codec, bitrate_kbps)?,
            AtracTool::Atracenc => build_atracenc_args(wav_input, output, codec, bitrate_kbps)?,
        };

        trace!(?binary, ?args, "running ATRAC encoder");

        let result = Command::new(binary)
            .args(&args)
            .output()
            .map_err(AdapterError::Io)?;

        if !result.status.success() {
            let stderr = String::from_utf8_lossy(&result.stderr).to_string();
            debug!(stderr = %stderr, "ATRAC encoder failed");
            return Err(AdapterError::EncodeFailed {
                path: wav_input.to_owned(),
                stderr,
            });
        }

        Ok(())
    }
}

impl EncoderAdapter for AtracAdapter {
    fn supported_output_codecs(&self) -> &[&str] {
        if self.atrac3plus {
            &["atrac1", "atrac3", "atrac3p"]
        } else {
            &["atrac1", "atrac3"]
        }
    }

    fn is_available(&self) -> bool {
        self.encoder_binary().is_some() && self.ffmpeg.is_some()
    }

    fn encode(&self, node: &ExecutionNode) -> Result<ArtifactInfo, AdapterError> {
        let (binary, tool) = self
            .encoder_binary()
            .ok_or_else(|| AdapterError::BinaryNotFound {
                binary: "atracdenc or atracenc".to_string(),
            })?;

        ensure_parent(&node.output_path)?;

        let tmp_dir = tempfile::tempdir().map_err(AdapterError::Io)?;

        // Step 1: decode input to WAV
        let wav_path = self.decode_to_wav(
            &node.input_path,
            &tmp_dir,
            node.params.sample_rate_hz,
            node.params.channels,
        )?;

        // Step 2: encode WAV to ATRAC
        self.encode_atrac(
            binary,
            tool,
            &wav_path,
            &node.output_path,
            &node.params.audio_codec,
            node.params.audio_bitrate_kbps,
        )?;

        // tmp_dir drops here, cleaning up the intermediate WAV

        probe_output(&node.output_path)
    }
}

#[derive(Clone, Copy)]
enum AtracTool {
    Atracdenc,
    Atracenc,
}

/// Ask the selected encoder whether it offers ATRAC3plus. Older atracdenc
/// builds and the Sony atracenc fallback do not.
fn probe_atrac3plus(binary: &std::path::Path) -> bool {
    // The exit status is ignored: only the usage text matters.
    Command::new(binary)
        .arg("--help")
        .output()
        .is_ok_and(|out| help_lists_atrac3plus(&out.stdout) || help_lists_atrac3plus(&out.stderr))
}

fn help_lists_atrac3plus(help: &[u8]) -> bool {
    String::from_utf8_lossy(help).contains("atrac3plus")
}

/// Build args for the atracdenc open-source encoder.
/// https://github.com/dcherednik/atracdenc
fn build_atracdenc_args(
    input: &std::path::Path,
    output: &std::path::Path,
    codec: &str,
    bitrate_kbps: Option<u32>,
) -> Result<Vec<String>, AdapterError> {
    let mut args = Vec::new();

    match codec {
        "atrac1" => {
            // MD SP: ATRAC1, ~292 kbps
            args.extend(["-e".into(), "atrac1".into()]);
        }
        "atrac3" => {
            // MD LP2 (132 kbps default) or LP4 (66 kbps Sony nominal).
            // atracdenc LP4 token is 64 (reports ~66150 bps effective).
            // Passing 66 selects a wrong ~94 kbps mode — always use 64 for LP4.
            // 132 kbps is atracdenc's default for atrac3; no flag needed for LP2.
            args.extend(["-e".into(), "atrac3".into()]);
            if let Some(kbps) = bitrate_kbps {
                if kbps <= 66 {
                    args.extend(["--bitrate".into(), "64".into()]);
                }
            }
        }
        // Writes an OMA container; the encoder has no bitrate option.
        "atrac3p" => {
            args.extend(["-e".into(), "atrac3plus".into()]);
        }
        other => return Err(AdapterError::UnsupportedCodec(other.to_string())),
    }

    args.extend([
        "-i".into(),
        input.to_string_lossy().into_owned(),
        "-o".into(),
        output.to_string_lossy().into_owned(),
    ]);

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atracdenc_args(codec: &str, bitrate_kbps: Option<u32>) -> Vec<String> {
        build_atracdenc_args(
            std::path::Path::new("/tmp/in.wav"),
            std::path::Path::new("/tmp/out.oma"),
            codec,
            bitrate_kbps,
        )
        .expect("should build args")
    }

    fn bitrate_arg(args: &[String]) -> Option<&str> {
        args.windows(2)
            .find(|w| w[0] == "--bitrate")
            .map(|w| w[1].as_str())
    }

    #[test]
    fn lp4_nominal_66_uses_token_64() {
        // Profile exposes Sony nominal 66 kbps; atracdenc LP4 token is 64.
        // Passing 66 triggers a wrong ~94 kbps mode — must be 64.
        let args = atracdenc_args("atrac3", Some(66));
        assert_eq!(bitrate_arg(&args), Some("64"), "LP4 must use --bitrate 64");
    }

    #[test]
    fn lp4_explicit_64_uses_token_64() {
        let args = atracdenc_args("atrac3", Some(64));
        assert_eq!(bitrate_arg(&args), Some("64"));
    }

    #[test]
    fn lp2_132_passes_no_bitrate_flag() {
        // 132 kbps is atracdenc's default for atrac3; no --bitrate needed.
        let args = atracdenc_args("atrac3", Some(132));
        assert_eq!(bitrate_arg(&args), None, "LP2 must not pass --bitrate");
    }

    #[test]
    fn lp2_no_bitrate_hint_passes_no_bitrate_flag() {
        let args = atracdenc_args("atrac3", None);
        assert_eq!(bitrate_arg(&args), None);
    }

    #[test]
    fn atrac3p_uses_the_atrac3plus_encoder() {
        let args = atracdenc_args("atrac3p", None);
        assert_eq!(args[..2], ["-e", "atrac3plus"]);
        assert_eq!(bitrate_arg(&args), None);
    }

    #[test]
    fn atrac3p_is_advertised_only_when_the_encoder_offers_it() {
        assert!(help_lists_atrac3plus(b"{atrac1 | atrac3 | atrac3plus}"));
        assert!(!help_lists_atrac3plus(b"{atrac1 | atrac3 | atrac3_lp}"));

        let mut adapter = AtracAdapter {
            atracdenc: None,
            atracenc: None,
            ffmpeg: None,
            atrac3plus: false,
        };
        assert!(!adapter.is_codec_available("atrac3p"));
        assert!(adapter.is_codec_available("atrac3"));
        adapter.atrac3plus = true;
        assert!(adapter.is_codec_available("atrac3p"));
    }

    #[test]
    fn sp_atrac1_passes_no_bitrate_flag() {
        let args = atracdenc_args("atrac1", None);
        assert_eq!(bitrate_arg(&args), None);
        assert!(args.contains(&"-e".to_string()));
        assert!(args.contains(&"atrac1".to_string()));
    }
}

/// Build args for the Sony atracenc binary (fallback, closed source).
/// Exact flags may vary by version; document and adjust as needed.
fn build_atracenc_args(
    input: &std::path::Path,
    output: &std::path::Path,
    codec: &str,
    bitrate_kbps: Option<u32>,
) -> Result<Vec<String>, AdapterError> {
    let mut args = Vec::new();

    match codec {
        "atrac1" => {
            args.push("--mode=SP".into());
        }
        "atrac3" => {
            let kbps = bitrate_kbps.unwrap_or(132);
            if kbps <= 66 {
                args.push("--mode=LP4".into());
            } else {
                args.push("--mode=LP2".into());
            }
        }
        other => return Err(AdapterError::UnsupportedCodec(other.to_string())),
    }

    args.extend([
        input.to_string_lossy().into_owned(),
        output.to_string_lossy().into_owned(),
    ]);

    Ok(args)
}
