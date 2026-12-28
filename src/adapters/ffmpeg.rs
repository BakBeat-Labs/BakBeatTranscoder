// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! FFmpeg encoder adapter.
//!
//! BBT calls bundled FFmpeg as an external subprocess.
//!
//! Licensing note: calling FFmpeg as a subprocess does not create a derivative
//! work under LGPL/GPL. Our MPL-2.0 code and FFmpeg remain separate programs.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tracing::{debug, trace};

use crate::adapters::{
    ensure_parent, measure_artifact, probe_output, ArtifactInfo, EncoderAdapter,
};
use crate::audio_capabilities;
use crate::binaries;
use crate::codec_profile;
use crate::dsdiff;
use crate::error::AdapterError;
use crate::graph::{ExecutionNode, MediaType};
use crate::progress::EncodeProgressSample;

/// Ordinary progress publication interval. FFmpeg's default stats period is
/// 0.5s; coalescing to ~1 Hz keeps NDJSON volume bounded for long movies.
const PROGRESS_THROTTLE: Duration = Duration::from_secs(1);

/// Movie timescale for MP4/MOV-family video outputs. A bounded timescale keeps
/// long movies within version-0 32-bit duration fields; legacy players reject
/// version-1 headers and oversized timescales. Clean Mac BBT and HandBrake
/// references use 1,000.
const VIDEO_MOVIE_TIMESCALE: u32 = 1000;

pub struct FfmpegAdapter {
    binary: PathBuf,
    /// Encoders reported by the active binary's `-encoders` output. Codec
    /// availability is a runtime fact: LGPL builds commonly omit x264/x265/xvid,
    /// and a static codec map must never claim a capability the binary lacks.
    available_encoders: HashSet<String>,
}

impl FfmpegAdapter {
    pub fn detect() -> Option<Self> {
        binaries::find_ffmpeg().map(|p| {
            let available_encoders = detect_encoders(&p);
            Self {
                binary: p,
                available_encoders,
            }
        })
    }

    #[cfg(test)]
    pub(crate) fn for_testing(has_libxvid: bool) -> Self {
        let mut available_encoders = all_mapped_encoder_names();
        if !has_libxvid {
            available_encoders.remove("libxvid");
        }
        Self {
            binary: "/usr/bin/ffmpeg".into(),
            available_encoders,
        }
    }

    /// Resolve the encoder name for a caller-facing codec. Vorbis prefers
    /// libvorbis when the build provides it, and falls back to FFmpeg's native
    /// `vorbis` encoder so a build without libvorbis remains truthful and usable.
    fn ffmpeg_codec_name(&self, codec: &str) -> Result<&'static str, AdapterError> {
        if codec == "vorbis" {
            if self.available_encoders.contains("libvorbis") {
                return Ok("libvorbis");
            }
            if self.available_encoders.contains("vorbis") {
                return Ok("vorbis");
            }
        }
        codec_to_ffmpeg(codec)
    }

    fn build_args(&self, node: &ExecutionNode) -> Result<Vec<String>, AdapterError> {
        self.build_args_with_output(node, &node.output_path)
    }

    fn build_args_with_output(
        &self,
        node: &ExecutionNode,
        output_path: &Path,
    ) -> Result<Vec<String>, AdapterError> {
        self.build_args_with_mux_metadata(node, output_path, None)
    }

    fn build_args_with_mux_metadata(
        &self,
        node: &ExecutionNode,
        output_path: &Path,
        metadata: Option<&dsdiff::MuxMetadata>,
    ) -> Result<Vec<String>, AdapterError> {
        let p = &node.params;
        let preserve_streams = p.video_preservation.is_some();
        let mut args: Vec<String> = Vec::new();

        args.push("-y".into());
        if preserve_streams {
            args.extend(["-xerror".into(), "-noautorotate".into()]);
        }
        if let Some(dsd) = &p.dsd_conversion {
            args.extend(["-xerror".into(), "-c:a".into(), dsd.decoder.clone()]);
        }
        if let Some(hwaccel) = &p.hwaccel {
            args.extend(["-hwaccel".into(), hwaccel.clone()]);
        }
        if let Some(format) = crate::probe::raw_audio_hint(&node.input_path)
            .filter(|_| crate::probe::detect_container(&node.input_path).is_none())
        {
            args.extend(["-f".into(), format.into()]);
        }
        args.extend(["-i".into(), node.input_path.to_string_lossy().into_owned()]);
        if let Some(metadata) = metadata {
            args.extend([
                "-f".into(),
                "ffmetadata".into(),
                "-i".into(),
                metadata.tags_file.to_string_lossy().into_owned(),
            ]);
            if let Some(artwork) = &metadata.artwork_file {
                args.extend(["-i".into(), artwork.to_string_lossy().into_owned()]);
            }
        }

        if preserve_streams {
            args.extend(["-map", "0", "-map_chapters", "0", "-c", "copy"].map(str::to_owned));
        } else if p.media_type == MediaType::Video {
            if let Some(poster_path) = &p.poster_artwork_path {
                args.extend(["-i".into(), poster_path.to_string_lossy().into_owned()]);
            }
            args.extend([
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "0:a:0?".into(),
            ]);
            if let Some(poster_path) = &p.poster_artwork_path {
                let _ = poster_path;
                args.extend(["-map".into(), "1:v:0".into()]);
            }
            args.extend([
                "-sn".into(),
                "-dn".into(),
                "-map_chapters".into(),
                "-1".into(),
            ]);
        }

        // Audio-only output: map the audio track plus any embedded cover art
        // (FLAC PICTURE block, MP4 covr/attached_pic, ID3 APIC all surface to
        // ffmpeg as a video stream). The mapping is optional so files without art
        // are unaffected. `-c:v copy` carries the image bytes through as-is;
        // the disposition flag marks it as the front-cover attached picture
        // in the output container (ID3 APIC for MP3, covr atom for MP4/M4A).
        if p.media_type == MediaType::Audio {
            args.extend([
                "-map".into(),
                if p.preserve_artwork { "0:a" } else { "0:a:0" }.into(),
            ]);

            // ASF/WMA support for embedded artwork is inconsistent across old
            // players and can make ffmpeg reject otherwise valid transcodes.
            let preserve_artwork = if let Some(metadata) = metadata {
                metadata.artwork_file.is_some()
            } else {
                p.preserve_artwork
                    && !matches!(p.audio_codec.as_str(), "wma" | "wmav2" | "wmav1")
                    && audio_capabilities::profile()
                        .muxer(&p.container)
                        .map_or(true, |muxer| {
                            audio_capabilities::profile()
                                .artwork_containers
                                .iter()
                                .any(|container| container == muxer)
                        })
                    && (p.dsd_conversion.is_none() || dsd_artwork_container(&p.container))
            };
            if preserve_artwork {
                args.extend([
                    "-map".into(),
                    if metadata.is_some() {
                        "2:v:0".into()
                    } else {
                        "0:v:disp:attached_pic?".into()
                    },
                    "-c:v".into(),
                    "copy".into(),
                    "-disposition:v:0".into(),
                    "attached_pic".into(),
                ]);
            } else {
                args.extend([
                    "-vn".into(),
                    "-sn".into(),
                    "-dn".into(),
                    "-map_chapters".into(),
                    "-1".into(),
                ]);
            }
        }

        if metadata.is_some() {
            args.extend(["-map_metadata".into(), "1".into()]);
            if p.preserve_artwork && matches!(p.container.as_str(), "m4a" | "mp4" | "mov" | "ipod")
            {
                args.extend(["-map_chapters".into(), "1".into()]);
            }
        } else {
            args.extend(["-map_metadata".into(), "0".into()]);
            if p.dsd_conversion.is_some()
                || crate::probe::detect_container(&node.input_path) == Some("ogg")
            {
                args.extend(["-map_metadata".into(), "0:s:a:0".into()]);
            }
        }

        // ID3v2.3 is the most broadly compatible tag version for legacy MSC
        // device players; ffmpeg defaults to 2.4 which some older firmwares
        // can't read. `bbt probe` (Symphonia) reads either version fine.
        if p.audio_codec == "mp3" {
            args.extend(["-id3v2_version".into(), "3".into()]);
        }

        // ── Video stream args (video encodes only) ────────────────────────────
        if p.media_type == MediaType::Video {
            if let Some(vcodec) = &p.video_codec {
                args.extend(["-c:v:0".into(), codec_to_ffmpeg(vcodec)?.into()]);
                if vcodec.eq_ignore_ascii_case("amv") {
                    // AMV encodes heights that are not multiples of 16 (for
                    // example 160x120) only when FFmpeg's experimental
                    // strictness override is enabled.
                    args.extend(["-strict".into(), "-1".into()]);
                }
                if !preserve_streams && h264_bitstream_needs_legacy_sei_strip(vcodec) {
                    args.extend(["-bsf:v:0".into(), "filter_units=remove_types=6".into()]);
                }
            }
            if let Some(vbr) = p.video_bitrate_kbps {
                args.extend(["-b:v:0".into(), format!("{vbr}k")]);
            }
            let base_video_filter = p.video_filter.clone().or_else(|| {
                if let (Some(w), Some(h)) = (p.width, p.height) {
                    Some(format!("scale={w}:{h}"))
                } else {
                    None
                }
            });
            let video_filter = if preserve_streams {
                base_video_filter
            } else {
                video_filter_with_legacy_sdr_tags(base_video_filter, p.pixel_format.as_deref())
            };
            if let Some(filter) = video_filter {
                args.extend(["-filter:v:0".into(), filter]);
            }
            if preserve_streams {
                args.extend(["-fps_mode:v:0".into(), "passthrough".into()]);
            } else if let Some(fps) = p.frame_rate {
                args.extend(["-r:v:0".into(), fps.to_string()]);
            }
            if let Some(pf) = &p.pixel_format {
                let pixel_format = if preserve_streams {
                    format!("+{pf}")
                } else {
                    pf.clone()
                };
                args.extend(["-pix_fmt:v:0".into(), pixel_format]);
                if !preserve_streams && pf == "yuv420p" {
                    args.extend([
                        "-colorspace:v:0".into(),
                        "bt709".into(),
                        "-color_trc:v:0".into(),
                        "bt709".into(),
                        "-color_primaries:v:0".into(),
                        "bt709".into(),
                    ]);
                }
            }
            if let Some(profile) = &p.video_profile {
                let profile =
                    codec_profile::video_profile_argument(p.video_codec.as_deref(), profile)
                        .map_err(AdapterError::UnsupportedCodec)?;
                args.extend(["-profile:v:0".into(), profile]);
            }
            if let Some(level) = &p.video_level {
                let level = codec_profile::video_level_argument(p.video_codec.as_deref(), level)
                    .map_err(AdapterError::UnsupportedCodec)?;
                args.extend(["-level:v:0".into(), level]);
            }
        }

        if let Some(preservation) = &p.video_preservation {
            for (index, disposition) in preservation.dispositions() {
                args.extend([format!("-disposition:{index}"), disposition]);
            }
            args.extend(["-default_mode", "passthrough", "-f", "matroska"].map(str::to_owned));
            args.push(output_path.to_string_lossy().into_owned());
            return Ok(args);
        }

        // ── Audio track args ──────────────────────────────────────────────────
        let ffmpeg_acodec = self.ffmpeg_codec_name(&p.audio_codec)?;
        args.extend(["-codec:a".into(), ffmpeg_acodec.into()]);
        if audio_capabilities::output(&p.audio_codec).is_some_and(|target| target.experimental)
            || ffmpeg_acodec == "vorbis"
        {
            args.extend(["-strict".into(), "experimental".into()]);
        }

        if let Some(profile) = &p.audio_profile {
            let profile = codec_profile::audio_profile_argument(&p.audio_codec, profile)
                .map_err(AdapterError::UnsupportedCodec)?;
            args.extend(["-profile:a".into(), profile]);
        }

        if let Some(kbps) = p.audio_bitrate_kbps {
            args.extend(["-b:a".into(), format!("{kbps}k")]);

            if p.cbr {
                match p.audio_codec.as_str() {
                    "mp3" => {
                        args.extend(["-reservoir".into(), "0".into()]);
                    }
                    "vorbis" => {
                        args.extend([
                            "-minrate".into(),
                            format!("{kbps}k"),
                            "-maxrate".into(),
                            format!("{kbps}k"),
                        ]);
                    }
                    "opus" => {
                        args.extend(["-vbr".into(), "off".into()]);
                    }
                    _ => {}
                }
            }
        }

        args.extend(["-ar".into(), p.sample_rate_hz.to_string()]);
        args.extend(["-ac".into(), p.channels.to_string()]);

        if let Some(bits) = p.audio_bit_depth {
            let sample_format =
                crate::graph::sample_format_for_audio_bit_depth(&p.audio_codec, bits)
                    .map_err(AdapterError::UnsupportedCodec)?;
            args.extend(["-sample_fmt".into(), sample_format.into()]);
        }

        if let Some(dsd) = &p.dsd_conversion {
            // Keep the DSD decoder's float samples through low-pass resampling
            // and any layout-aware remix. Cap the transition at 24 kHz for
            // high-rate PCM, where the decoder can pass ultrasonic DSD noise.
            let cutoff = (48_000.0 / f64::from(p.sample_rate_hz)).min(0.95);
            let mut filters = format!(
                "aresample={}:osf=fltp:tsf=fltp:ochl={}:flags=res:filter_size=128:cutoff={cutoff:.8}:rematrix_maxval=1",
                p.sample_rate_hz, dsd.output_layout
            );
            if let Some(bits) = p.audio_bit_depth {
                let format = crate::graph::sample_format_for_audio_bit_depth(&p.audio_codec, bits)
                    .map_err(AdapterError::UnsupportedCodec)?;
                filters.push_str(&format!(
                    ",aresample=osf={format}:dither_method=triangular:output_sample_bits={bits}"
                ));
            }
            args.extend(["-af".into(), filters]);
            args.extend(["-ch_layout".into(), dsd.output_layout.clone()]);
        }

        if let Some(block_size) = p.audio_block_size {
            args.extend(["-block_size".into(), block_size.to_string()]);
        }

        // Strip iTunSMPB trailing padding so output frame count matches afconvert.
        // `atrim=end_sample=N` sees the post-start_pts stream (priming already removed).
        // `asetpts=PTS-STARTPTS` resets timestamps to start at 0 after the trim.
        if let Some(trim) = &p.gapless_trim {
            args.extend([
                "-af".into(),
                format!(
                    "atrim=end_sample={},asetpts=PTS-STARTPTS",
                    trim.output_frames
                ),
            ]);
        }

        for (k, v) in &p.extra {
            args.push(format!("-{k}"));
            if !v.is_empty() {
                args.push(v.clone());
            }
        }

        if p.media_type == MediaType::Video {
            if uses_movie_timescale(&p.container) {
                args.extend(["-movie_timescale".into(), VIDEO_MOVIE_TIMESCALE.to_string()]);
            }
            args.extend(["-f".into(), p.container.clone()]);
            if let Some(movflags) = &p.movflags {
                args.extend(["-movflags".into(), movflags.clone()]);
            }
            if p.poster_artwork_path.is_some() {
                args.extend([
                    "-c:v:1".into(),
                    "copy".into(),
                    "-disposition:v:1".into(),
                    "attached_pic".into(),
                ]);
            }
        } else if audio_uses_ipod_mux(p) {
            args.extend(["-f".into(), ipod_mux_name(p).into()]);
            if let Some(movflags) = &p.movflags {
                args.extend(["-movflags".into(), movflags.clone()]);
            }
        } else if p.dsd_conversion.is_some() {
            let muxer = match p.container.as_str() {
                "aac" => "adts",
                "m4a" => "ipod",
                other => other,
            };
            args.extend(["-f".into(), muxer.into()]);
            if uses_movie_timescale(muxer) {
                if let Some(movflags) = &p.movflags {
                    args.extend(["-movflags".into(), movflags.clone()]);
                }
            }
        } else if let Some(muxer) = audio_capabilities::profile().muxer(&p.container) {
            args.extend(["-f".into(), muxer.into()]);
            if muxer == "aiff" {
                args.extend(["-write_id3v2".into(), "1".into()]);
            }
        }

        args.push(output_path.to_string_lossy().into_owned());

        Ok(args)
    }

    fn run_ffmpeg(&self, args: &[String], path: &Path) -> Result<(), AdapterError> {
        trace!(binary = ?self.binary, ?args, "running ffmpeg");

        let output = Command::new(&self.binary)
            .args(args)
            .output()
            .map_err(AdapterError::Io)?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            debug!(stderr = %stderr, "ffmpeg failed");
            return Err(AdapterError::EncodeFailed {
                path: path.to_path_buf(),
                stderr,
            });
        }

        Ok(())
    }

    /// Run FFmpeg with `-progress pipe:1`, draining stderr concurrently and
    /// publishing parsed progress samples. The process lifecycle and failure
    /// shape match `run_ffmpeg`.
    fn run_ffmpeg_with_progress(
        &self,
        args: &[String],
        path: &Path,
        source_duration_ms: Option<u64>,
        progress: &mut dyn FnMut(EncodeProgressSample),
    ) -> Result<(), AdapterError> {
        trace!(binary = ?self.binary, ?args, "running ffmpeg with progress");

        let mut child = Command::new(&self.binary)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(AdapterError::Io)?;

        let stderr_thread = child.stderr.take().map(|stderr| {
            std::thread::spawn(move || {
                let mut buf = String::new();
                let _ = BufReader::new(stderr).read_to_string(&mut buf);
                buf
            })
        });

        let mut parser = FfmpegProgressParser::default();
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(sample) = parser.push_line(&line, source_duration_ms) {
                    progress(sample);
                }
            }
        }

        let status = child.wait().map_err(AdapterError::Io)?;
        let stderr = stderr_thread
            .map(|thread| thread.join().unwrap_or_default())
            .unwrap_or_default();

        if !status.success() {
            debug!(stderr = %stderr, "ffmpeg failed");
            return Err(AdapterError::EncodeFailed {
                path: path.to_path_buf(),
                stderr,
            });
        }

        Ok(())
    }

    fn encode_zero_priming_aac_m4b(
        &self,
        node: &ExecutionNode,
    ) -> Result<ArtifactInfo, AdapterError> {
        let p = &node.params;
        if p.audio_codec.eq_ignore_ascii_case("aac_at")
            || p.extra.values().any(|v| v.eq_ignore_ascii_case("aac_at"))
        {
            return Err(AdapterError::EncodeFailed {
                path: node.output_path.clone(),
                stderr: "aac_at / AudioToolbox is refused for Shuffle audiobook m4b".to_string(),
            });
        }
        if p.aac_priming.is_some() && p.aac_priming != Some(0) {
            return Err(AdapterError::EncodeFailed {
                path: node.output_path.clone(),
                stderr: format!(
                    "only --aac-priming 0 is supported (got {:?})",
                    p.aac_priming
                ),
            });
        }

        let parent = node
            .output_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let temp_dir = tempfile::Builder::new()
            .prefix(".bbt-m4b-")
            .tempdir_in(parent)
            .map_err(AdapterError::Io)?;
        let adts_path = temp_dir.path().join("encoded.aac");
        let stripped_path = temp_dir.path().join("stripped.aac");

        let encode_args = build_zero_priming_adts_args(node, &adts_path);
        if let Err(first) = self.run_ffmpeg(&encode_args, &adts_path) {
            let fallback = build_zero_priming_adts_args_without_optional_flags(node, &adts_path);
            self.run_ffmpeg(&fallback, &adts_path).map_err(|_| first)?;
        }

        crate::mp4_aac::drop_first_adts_frame_file(&adts_path, &stripped_path).map_err(|e| {
            AdapterError::EncodeFailed {
                path: node.output_path.clone(),
                stderr: e.to_string(),
            }
        })?;

        let mux_args = build_zero_priming_ipod_mux_args(node, &stripped_path);
        self.run_ffmpeg(&mux_args, &node.output_path)?;

        crate::probe::verify_zero_priming_aac_m4b(&node.output_path, p.sample_rate_hz, p.channels)
            .map_err(|e| AdapterError::EncodeFailed {
                path: node.output_path.clone(),
                stderr: e.to_string(),
            })?;

        probe_output(&node.output_path)
    }
}

impl EncoderAdapter for FfmpegAdapter {
    fn supported_output_codecs(&self) -> &[&str] {
        &[
            // Audio
            "mp3",
            "aac",
            "flac",
            "vorbis",
            "opus",
            "wma",
            "alac",
            "pcm_s16le",
            "pcm_s24le",
            "pcm_s32le",
            "pcm_f32le",
            "wav",
            "adpcm_ima_amv",
            // Video
            "h264",
            "avc",
            "h264_avc",
            "h265",
            "hevc",
            "mpeg4",
            "mpeg4_simple_profile",
            "mpeg2",
            "xvid",
            "avi_motion_jpeg",
            "mjpeg",
            "amv",
            "vp8",
            "vp9",
            "av1",
        ]
    }

    fn is_available(&self) -> bool {
        self.binary.exists()
    }

    fn is_codec_available(&self, codec: &str) -> bool {
        self.ffmpeg_codec_name(codec)
            .map(|encoder| self.available_encoders.contains(encoder))
            .unwrap_or(false)
    }

    fn encode(&self, node: &ExecutionNode) -> Result<ArtifactInfo, AdapterError> {
        self.encode_inner(node, None)
    }

    fn encode_with_progress(
        &self,
        node: &ExecutionNode,
        progress: Option<&mut dyn FnMut(EncodeProgressSample)>,
    ) -> Result<ArtifactInfo, AdapterError> {
        self.encode_inner(node, progress)
    }
}

impl FfmpegAdapter {
    fn encode_inner(
        &self,
        node: &ExecutionNode,
        progress: Option<&mut dyn FnMut(EncodeProgressSample)>,
    ) -> Result<ArtifactInfo, AdapterError> {
        ensure_parent(&node.output_path)?;

        if crate::mp4_aac::is_protected_audiobook_path(&node.input_path) {
            return Err(AdapterError::EncodeFailed {
                path: node.input_path.clone(),
                stderr: "refusing FairPlay/Audible DRM source (.m4p/.aax)".to_string(),
            });
        }

        let rate = node.params.sample_rate_hz;
        if node.params.audio_codec == "mp3" && !crate::graph::mp3_sample_rate_supported(rate) {
            return Err(AdapterError::EncodeFailed {
                path: node.input_path.clone(),
                stderr: crate::graph::unsupported_mp3_sample_rate(rate),
            });
        }

        // Intra-file progress is a video feature. Audio-only paths keep their
        // existing invocation and behavior exactly.
        let progress = if node.params.media_type == MediaType::Video {
            progress
        } else {
            None
        };

        if audio_aac_output_needs_zero_priming(node) {
            return self.encode_zero_priming_aac_m4b(node);
        }

        // Video AAC MP4-family output is produced in a single FFmpeg pass.
        // Re-encoding the audio through raw ADTS and remuxing discarded AAC
        // priming/edit-list timing and metadata, degraded audio, and let the
        // final mux choose an oversized movie timescale.
        let mux_metadata = if node
            .params
            .dsd_conversion
            .as_ref()
            .is_some_and(|dsd| dsd.native_dsdiff_metadata)
        {
            let include_artwork =
                node.params.preserve_artwork && dsd_artwork_container(&node.params.container);
            Some(
                dsdiff::read(&node.input_path)
                    .and_then(|metadata| metadata.stage_for_mux(include_artwork))
                    .map_err(|error| AdapterError::EncodeFailed {
                        path: node.input_path.clone(),
                        stderr: format!("preparing DSDIFF metadata: {error:#}"),
                    })?,
            )
        } else {
            None
        };
        let args = if let Some(metadata) = &mux_metadata {
            self.build_args_with_mux_metadata(node, &node.output_path, Some(metadata))?
        } else {
            self.build_args(node)?
        };
        if let Some(progress) = progress {
            let args = with_progress_args(args);
            self.run_ffmpeg_with_progress(
                &args,
                &node.input_path,
                source_duration_ms(node),
                progress,
            )?;
        } else {
            self.run_ffmpeg(&args, &node.input_path)?;
        }

        if let Some(dsd) = node
            .params
            .dsd_conversion
            .as_ref()
            .filter(|_| node.params.channels > 2)
        {
            let layout =
                crate::probe::probe_audio_channel_layout(&node.output_path).map_err(|error| {
                    AdapterError::EncodeFailed {
                        path: node.output_path.clone(),
                        stderr: format!("cannot verify DSD output speaker layout: {error}"),
                    }
                })?;
            if layout.as_deref() != Some(dsd.output_layout.as_str()) {
                return Err(AdapterError::EncodeFailed {
                    path: node.output_path.clone(),
                    stderr: format!(
                        "expected DSD output layout {}, found {}",
                        dsd.output_layout,
                        layout.as_deref().unwrap_or("unknown")
                    ),
                });
            }
        }

        if node.params.dsd_conversion.is_some() {
            return measure_artifact(&node.output_path, true);
        }
        probe_output(&node.output_path)
    }
}

fn dsd_artwork_container(container: &str) -> bool {
    matches!(container, "flac" | "mp3" | "m4a" | "mp4" | "ipod")
}

/// Insert `-progress pipe:1` immediately before the output path.
/// `-progress` is a global FFmpeg option; keeping the output last preserves
/// the existing argument shape.
fn with_progress_args(mut args: Vec<String>) -> Vec<String> {
    let output = args
        .pop()
        .expect("ffmpeg args always end with the output path");
    args.extend(["-progress".to_string(), "pipe:1".to_string()]);
    args.push(output);
    args
}

fn source_duration_ms(node: &ExecutionNode) -> Option<u64> {
    node.input
        .duration_secs
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| (secs * 1000.0).round() as u64)
}

/// Parses FFmpeg's `-progress pipe:1` key/value blocks.
///
/// FFmpeg repeats all keys in each block and terminates the block with
/// `progress=continue` or `progress=end`. `out_time_us` and `out_time_ms`
/// are both microseconds despite the latter's name.
#[derive(Debug, Default)]
struct FfmpegProgressParser {
    out_time_us: Option<u64>,
    out_time_ms: Option<u64>,
    speed: Option<f64>,
    last_seen_ms: u64,
    last_emit: Option<Instant>,
}

impl FfmpegProgressParser {
    fn push_line(
        &mut self,
        line: &str,
        source_duration_ms: Option<u64>,
    ) -> Option<EncodeProgressSample> {
        self.push_line_at(line, source_duration_ms, Instant::now())
    }

    fn push_line_at(
        &mut self,
        line: &str,
        source_duration_ms: Option<u64>,
        now: Instant,
    ) -> Option<EncodeProgressSample> {
        let line = line.trim();

        if let Some(value) = line.strip_prefix("out_time_us=") {
            self.out_time_us = parse_progress_u64(value);
            return None;
        }
        if let Some(value) = line.strip_prefix("out_time_ms=") {
            self.out_time_ms = parse_progress_u64(value);
            return None;
        }
        if let Some(value) = line.strip_prefix("speed=") {
            self.speed = parse_progress_speed(value);
            return None;
        }

        if line == "progress=continue" || line == "progress=end" {
            let is_end = line == "progress=end";
            let sample = self.finish_block(source_duration_ms, is_end, now);
            self.out_time_us = None;
            self.out_time_ms = None;
            self.speed = None;
            return sample;
        }

        None
    }

    fn finish_block(
        &mut self,
        source_duration_ms: Option<u64>,
        is_end: bool,
        now: Instant,
    ) -> Option<EncodeProgressSample> {
        let processed_ms = self
            .out_time_us
            .or(self.out_time_ms)
            .map(|micros| micros / 1000)?;

        // Never let a stale or non-monotonic block move progress backwards,
        // even if the previous block was coalesced away by throttling.
        if processed_ms < self.last_seen_ms {
            return None;
        }
        self.last_seen_ms = processed_ms;

        let due = self
            .last_emit
            .map(|last| now.saturating_duration_since(last) >= PROGRESS_THROTTLE)
            .unwrap_or(true);
        if !due && !is_end {
            return None;
        }

        self.last_emit = Some(now);

        let percent = source_duration_ms
            .filter(|duration| *duration > 0)
            .map(|duration| {
                let percent = processed_ms as f64 / duration as f64 * 100.0;
                (percent.clamp(0.0, 100.0) * 10.0).round() / 10.0
            });

        Some(EncodeProgressSample {
            processed_ms,
            source_duration_ms,
            percent,
            speed: self.speed.filter(|speed| speed.is_finite() && *speed > 0.0),
        })
    }
}

fn parse_progress_u64(value: &str) -> Option<u64> {
    value.trim().parse().ok()
}

fn parse_progress_speed(value: &str) -> Option<f64> {
    let value = value.trim();
    let value = value
        .strip_suffix('x')
        .or_else(|| value.strip_suffix('X'))?
        .trim();
    value.parse().ok()
}

fn audio_aac_output_needs_zero_priming(node: &ExecutionNode) -> bool {
    crate::mp4_aac::is_zero_priming_aac_m4b_target(
        node.params.media_type == MediaType::Audio,
        &node.params.audio_codec,
        &node.params.container,
        &node.params.extension,
        node.params.aac_priming,
    )
}

fn audio_uses_ipod_mux(p: &crate::graph::EncodeParams) -> bool {
    p.media_type == MediaType::Audio
        && (p.container.eq_ignore_ascii_case("ipod")
            || p.container.eq_ignore_ascii_case("m4b")
            || p.extension.eq_ignore_ascii_case("m4b"))
}

fn uses_movie_timescale(container: &str) -> bool {
    matches!(
        container.to_ascii_lowercase().as_str(),
        "ipod" | "mp4" | "mov"
    )
}

fn ipod_mux_name(_p: &crate::graph::EncodeParams) -> &'static str {
    "ipod"
}

fn build_zero_priming_adts_args(node: &ExecutionNode, adts_path: &Path) -> Vec<String> {
    let p = &node.params;
    let audio_profile = match &p.audio_profile {
        Some(profile) => codec_profile::audio_profile_argument(&p.audio_codec, profile)
            .unwrap_or_else(|_| "aac_low".to_string()),
        None => "aac_low".to_string(),
    };
    let mut args = vec![
        "-y".to_string(),
        "-i".to_string(),
        node.input_path.to_string_lossy().into_owned(),
        "-map".to_string(),
        "0:a:0".to_string(),
        "-vn".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-map_chapters".to_string(),
        "-1".to_string(),
        "-map_metadata".to_string(),
        "-1".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        "-profile:a".to_string(),
        audio_profile,
    ];
    if let Some(kbps) = p.audio_bitrate_kbps {
        args.extend(["-b:a".to_string(), format!("{kbps}k")]);
    }
    args.extend([
        "-ar".to_string(),
        p.sample_rate_hz.to_string(),
        "-ac".to_string(),
        p.channels.to_string(),
        "-aac_pns".to_string(),
        "0".to_string(),
        "-aac_is".to_string(),
        "0".to_string(),
        "-aac_tns".to_string(),
        "0".to_string(),
        "-aac_ms".to_string(),
        "0".to_string(),
        "-f".to_string(),
        "adts".to_string(),
        adts_path.to_string_lossy().into_owned(),
    ]);
    args
}

fn build_zero_priming_adts_args_without_optional_flags(
    node: &ExecutionNode,
    adts_path: &Path,
) -> Vec<String> {
    let skip = ["-aac_pns", "-aac_is", "-aac_tns", "-aac_ms"];
    let args = build_zero_priming_adts_args(node, adts_path);
    let mut out = Vec::with_capacity(args.len());
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if skip.contains(&arg.as_str()) {
            skip_next = true;
            continue;
        }
        out.push(arg);
    }
    out
}

fn build_zero_priming_ipod_mux_args(node: &ExecutionNode, stripped_adts: &Path) -> Vec<String> {
    let p = &node.params;
    let mut args = vec![
        "-y".to_string(),
        "-i".to_string(),
        stripped_adts.to_string_lossy().into_owned(),
        "-i".to_string(),
        node.input_path.to_string_lossy().into_owned(),
        "-map".to_string(),
        "0:a:0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-map_metadata".to_string(),
        "1".to_string(),
    ];
    if crate::probe::detect_container(&node.input_path) == Some("ogg") {
        args.extend(["-map_metadata".into(), "1:s:a:0".into()]);
    }
    if p.preserve_artwork {
        args.extend([
            "-map".into(),
            "1:v:disp:attached_pic?".into(),
            "-disposition:v".into(),
            "attached_pic".into(),
        ]);
    } else {
        args.push("-vn".into());
    }
    args.extend([
        "-map_chapters".to_string(),
        if p.preserve_artwork { "1" } else { "-1" }.into(),
        "-f".to_string(),
        "ipod".to_string(),
    ]);
    if let Some(movflags) = &p.movflags {
        args.extend(["-movflags".to_string(), movflags.clone()]);
    } else {
        args.extend(["-movflags".to_string(), "+faststart".to_string()]);
    }
    args.push(node.output_path.to_string_lossy().into_owned());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::EncodeParams;
    use std::collections::BTreeMap;
    use uuid::Uuid;

    fn audio_node(audio_codec: &str, container: &str) -> ExecutionNode {
        audio_node_with_artwork(audio_codec, container, true)
    }

    fn audio_node_with_artwork(
        audio_codec: &str,
        container: &str,
        preserve_artwork: bool,
    ) -> ExecutionNode {
        ExecutionNode {
            id: Uuid::new_v4(),
            sequence: 0,
            input_path: "/tmp/in.flac".into(),
            input: crate::graph::SourceFingerprint {
                size_bytes: 0,
                modified_at: chrono::Utc::now(),
                duration_secs: None,
                codec_summary: "test".to_string(),
            },
            output_path: format!("/tmp/out.{container}").into(),
            adapter: "ffmpeg".to_string(),
            params: EncodeParams {
                media_type: MediaType::Audio,
                container: container.to_string(),
                extension: container.to_string(),
                cbr: true,
                audio_codec: audio_codec.to_string(),
                audio_bitrate_kbps: Some(128),
                audio_profile: None,
                sample_rate_hz: 44100,
                channels: 2,
                audio_bit_depth: None,
                dsd_conversion: None,
                preserve_artwork,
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

    fn gpx_mt861b_video_node() -> ExecutionNode {
        ExecutionNode {
            id: Uuid::new_v4(),
            sequence: 0,
            input_path: "/tmp/in.mp4".into(),
            input: crate::graph::SourceFingerprint {
                size_bytes: 0,
                modified_at: chrono::Utc::now(),
                duration_secs: None,
                codec_summary: "test".to_string(),
            },
            output_path: "/tmp/out.avi".into(),
            adapter: "ffmpeg".to_string(),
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

    fn windows_containing<'a>(args: &'a [String], first: &str) -> Option<&'a str> {
        args.windows(2)
            .find(|w| w[0] == first)
            .map(|w| w[1].as_str())
    }

    fn index_of_window(args: &[String], first: &str, second: &str) -> Option<usize> {
        args.windows(2)
            .position(|w| w[0] == first && w[1] == second)
    }

    #[test]
    fn audio_transcode_maps_audio_and_optional_cover_art() {
        let adapter = FfmpegAdapter::for_testing(false);
        let args = adapter.build_args(&audio_node("mp3", "mp3")).unwrap();

        // Must map the audio track explicitly and the optional embedded-art
        // video stream — replacing the old blanket `-vn` that dropped cover art.
        assert!(
            !args.contains(&"-vn".to_string()),
            "must not blanket-strip video/art streams"
        );
        assert_eq!(windows_containing(&args, "-map"), Some("0:a"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-map" && w[1] == "0:v:disp:attached_pic?"));
        assert_eq!(windows_containing(&args, "-c:v"), Some("copy"));
        assert_eq!(
            windows_containing(&args, "-disposition:v:0"),
            Some("attached_pic")
        );
    }

    #[test]
    fn mp3_target_uses_id3v2_3_for_device_compatibility() {
        let adapter = FfmpegAdapter::for_testing(false);
        let args = adapter.build_args(&audio_node("mp3", "mp3")).unwrap();
        assert_eq!(windows_containing(&args, "-id3v2_version"), Some("3"));
    }

    #[test]
    fn audio_only_target_strips_artwork_and_side_streams() {
        let adapter = FfmpegAdapter::for_testing(false);
        let args = adapter
            .build_args(&audio_node_with_artwork("mp3", "mp3", false))
            .unwrap();

        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a:0"));
        assert!(!args
            .windows(2)
            .any(|w| w[0] == "-map" && w[1] == "0:v:disp:attached_pic?"));
        assert!(args.contains(&"-vn".to_string()));
        assert!(args.contains(&"-sn".to_string()));
        assert!(args.contains(&"-dn".to_string()));
        assert_eq!(windows_containing(&args, "-map_chapters"), Some("-1"));
    }

    #[test]
    fn non_mp3_target_does_not_force_id3v2_version() {
        let adapter = FfmpegAdapter::for_testing(false);
        let args = adapter.build_args(&audio_node("alac", "m4a")).unwrap();
        assert_eq!(windows_containing(&args, "-id3v2_version"), None);
    }

    #[test]
    fn always_maps_source_metadata() {
        let adapter = FfmpegAdapter::for_testing(false);
        let args = adapter.build_args(&audio_node("mp3", "mp3")).unwrap();
        assert_eq!(windows_containing(&args, "-map_metadata"), Some("0"));
    }

    #[test]
    fn wma_target_uses_wmav2_and_skips_cover_art_mapping() {
        let adapter = FfmpegAdapter::for_testing(false);
        let args = adapter.build_args(&audio_node("wma", "wma")).unwrap();

        assert_eq!(windows_containing(&args, "-codec:a"), Some("wmav2"));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a"));
        assert!(!args
            .windows(2)
            .any(|w| w[0] == "-map" && w[1] == "0:v:disp:attached_pic?"));
        assert_eq!(windows_containing(&args, "-c:v"), None);
    }

    #[test]
    fn gpx_mt861b_xvid_target_uses_real_libxvid_encoder() {
        let adapter = FfmpegAdapter::for_testing(true);
        let args = adapter.build_args(&gpx_mt861b_video_node()).unwrap();

        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:v:0"));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a:0?"));
        assert!(args.contains(&"-sn".to_string()));
        assert!(args.contains(&"-dn".to_string()));
        assert_eq!(windows_containing(&args, "-map_chapters"), Some("-1"));
        assert_eq!(windows_containing(&args, "-c:v:0"), Some("libxvid"));
        assert_eq!(
            windows_containing(&args, "-filter:v:0"),
            Some("scale=320:240")
        );
        assert_eq!(windows_containing(&args, "-r:v:0"), Some("20"));
        assert_eq!(windows_containing(&args, "-b:v:0"), Some("256k"));
        assert_eq!(windows_containing(&args, "-codec:a"), Some("libmp3lame"));
        assert_eq!(windows_containing(&args, "-b:a"), Some("64k"));
        assert_eq!(windows_containing(&args, "-ar"), Some("44100"));
        assert_eq!(windows_containing(&args, "-ac"), Some("2"));
    }

    #[test]
    fn amv_target_sets_strict_override_for_non_multiple_of_16_height() {
        let adapter = FfmpegAdapter::for_testing(true);
        let mut node = gpx_mt861b_video_node();
        node.output_path = "/tmp/out.amv".into();
        node.params.container = "amv".to_string();
        node.params.extension = "amv".to_string();
        node.params.audio_codec = "adpcm_ima_amv".to_string();
        node.params.video_codec = Some("amv".to_string());
        node.params.video_bitrate_kbps = Some(128);
        node.params.width = Some(160);
        node.params.height = Some(120);
        node.params.frame_rate = Some(15.0);
        node.params.pixel_format = Some("yuvj420p".to_string());

        let args = adapter.build_args(&node).unwrap();
        assert_eq!(windows_containing(&args, "-c:v:0"), Some("amv"));
        assert_eq!(windows_containing(&args, "-strict"), Some("-1"));
        assert_eq!(
            windows_containing(&args, "-filter:v:0"),
            Some("scale=160:120")
        );

        let mut non_amv = node.clone();
        non_amv.params.video_codec = Some("mpeg4".to_string());
        let non_amv_args = adapter.build_args(&non_amv).unwrap();
        assert_eq!(windows_containing(&non_amv_args, "-strict"), None);
    }

    #[test]
    fn video_target_can_attach_poster_and_legacy_ipod_muxer() {
        let adapter = FfmpegAdapter::for_testing(true);
        let mut node = gpx_mt861b_video_node();
        node.output_path = "/tmp/out.m4v".into();
        node.params.container = "ipod".to_string();
        node.params.extension = "m4v".to_string();
        node.params.video_codec = Some("h264_avc".to_string());
        node.params.video_filter = Some(
            "scale=320:240:force_original_aspect_ratio=decrease:force_divisible_by=16".to_string(),
        );
        node.params.video_profile = Some("baseline".to_string());
        node.params.video_level = Some("3.0".to_string());
        node.params.pixel_format = Some("yuv420p".to_string());
        node.params.poster_artwork_path = Some("/tmp/poster.jpg".into());
        node.params.hwaccel = Some("videotoolbox".to_string());
        node.params.movflags = Some("+faststart".to_string());

        let args = adapter.build_args(&node).unwrap();

        assert_eq!(windows_containing(&args, "-hwaccel"), Some("videotoolbox"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-i" && w[1] == "/tmp/poster.jpg"));
        let poster_input_index = index_of_window(&args, "-i", "/tmp/poster.jpg").unwrap();
        let first_map_index = args.iter().position(|arg| arg == "-map").unwrap();
        assert!(poster_input_index < first_map_index);
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:v:0"));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a:0?"));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "1:v:0"));
        assert!(args.contains(&"-sn".to_string()));
        assert!(args.contains(&"-dn".to_string()));
        assert_eq!(windows_containing(&args, "-map_chapters"), Some("-1"));
        assert_eq!(windows_containing(&args, "-c:v:0"), Some("libx264"));
        assert_eq!(
            windows_containing(&args, "-bsf:v:0"),
            Some("filter_units=remove_types=6")
        );
        assert_eq!(windows_containing(&args, "-profile:v:0"), Some("baseline"));
        assert_eq!(windows_containing(&args, "-level:v:0"), Some("3.0"));
        assert_eq!(windows_containing(&args, "-pix_fmt:v:0"), Some("yuv420p"));
        assert_eq!(
            windows_containing(&args, "-filter:v:0"),
            Some("scale=320:240:force_original_aspect_ratio=decrease:force_divisible_by=16,setparams=colorspace=bt709:color_trc=bt709:color_primaries=bt709")
        );
        assert_eq!(windows_containing(&args, "-colorspace:v:0"), Some("bt709"));
        assert_eq!(windows_containing(&args, "-color_trc:v:0"), Some("bt709"));
        assert_eq!(
            windows_containing(&args, "-color_primaries:v:0"),
            Some("bt709")
        );
        assert_eq!(windows_containing(&args, "-f"), Some("ipod"));
        assert_eq!(windows_containing(&args, "-movflags"), Some("+faststart"));
        assert_eq!(windows_containing(&args, "-c:v:1"), Some("copy"));
        assert_eq!(
            windows_containing(&args, "-disposition:v:1"),
            Some("attached_pic")
        );
    }

    #[test]
    fn video_mp4_family_targets_set_bounded_movie_timescale() {
        let adapter = FfmpegAdapter::for_testing(true);
        for container in ["ipod", "mp4", "mov"] {
            let mut node = gpx_mt861b_video_node();
            node.output_path = format!("/tmp/out.{container}").into();
            node.params.container = container.to_string();
            node.params.extension = container.to_string();
            node.params.audio_codec = "aac".to_string();

            let args = adapter.build_args(&node).unwrap();
            assert_eq!(
                windows_containing(&args, "-movie_timescale"),
                Some("1000"),
                "container {container} must bound the movie timescale"
            );
            assert_eq!(windows_containing(&args, "-f"), Some(container));
            assert_eq!(windows_containing(&args, "-map_metadata"), Some("0"));
            assert_eq!(windows_containing(&args, "-codec:a"), Some("aac"));
        }

        let mut avi = gpx_mt861b_video_node();
        avi.params.audio_codec = "aac".to_string();
        let args = adapter.build_args(&avi).unwrap();
        assert_eq!(windows_containing(&args, "-movie_timescale"), None);
    }

    #[test]
    fn video_aac_mp4_output_uses_single_pass_without_adts_rebuild() {
        let adapter = FfmpegAdapter::for_testing(true);
        let mut node = gpx_mt861b_video_node();
        node.output_path = "/tmp/out.m4v".into();
        node.params.container = "ipod".to_string();
        node.params.extension = "m4v".to_string();
        node.params.audio_codec = "aac".to_string();
        node.params.audio_bitrate_kbps = Some(160);
        node.params.sample_rate_hz = 48000;
        node.params.channels = 2;
        node.params.movflags = Some("+faststart".to_string());

        let args = adapter.build_args(&node).unwrap();
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.m4v"));
        assert_eq!(windows_containing(&args, "-movie_timescale"), Some("1000"));
        assert_eq!(windows_containing(&args, "-map_metadata"), Some("0"));
        assert_eq!(windows_containing(&args, "-codec:a"), Some("aac"));
        assert_eq!(windows_containing(&args, "-f"), Some("ipod"));
        assert_eq!(windows_containing(&args, "-movflags"), Some("+faststart"));
        assert!(!args.iter().any(|arg| arg == "adts"));
        assert!(!args.iter().any(|arg| arg == "asetpts=N/SR/TB"));
        assert!(!args.iter().any(|arg| arg == "rebuilt-audio.aac"));
    }

    #[test]
    fn is_codec_available_gates_xvid_on_runtime_libxvid_detection() {
        let without_libxvid = FfmpegAdapter::for_testing(false);
        assert!(!without_libxvid.is_codec_available("xvid"));

        let with_libxvid = FfmpegAdapter::for_testing(true);
        assert!(with_libxvid.is_codec_available("xvid"));

        // Unrelated codecs aren't affected by the libxvid flag either way.
        assert!(without_libxvid.is_codec_available("mp3"));
        assert!(with_libxvid.is_codec_available("mp3"));
    }

    #[test]
    fn is_codec_available_gates_h264_on_runtime_encoder_detection() {
        let mut without_x264 = FfmpegAdapter::for_testing(true);
        without_x264.available_encoders.remove("libx264");
        assert!(!without_x264.is_codec_available("h264"));
        assert!(!without_x264.is_codec_available("avc"));
        assert!(without_x264.is_codec_available("mpeg4"));
    }

    #[test]
    fn is_codec_available_gates_amv_on_runtime_encoder_detection() {
        let mut adapter = FfmpegAdapter::for_testing(false);
        assert!(adapter.is_codec_available("amv"));
        assert_eq!(codec_to_ffmpeg("amv").unwrap(), "amv");

        adapter.available_encoders.remove("amv");
        assert!(!adapter.is_codec_available("amv"));
    }

    #[test]
    fn vorbis_prefers_libvorbis_and_falls_back_to_native_vorbis() {
        let preferred = FfmpegAdapter::for_testing(false);
        assert!(preferred.is_codec_available("vorbis"));
        assert_eq!(preferred.ffmpeg_codec_name("vorbis").unwrap(), "libvorbis");

        let mut native_only = FfmpegAdapter::for_testing(false);
        native_only.available_encoders.remove("libvorbis");
        assert!(native_only.is_codec_available("vorbis"));
        assert_eq!(native_only.ffmpeg_codec_name("vorbis").unwrap(), "vorbis");
    }

    #[test]
    fn encoders_list_names_parses_table_after_separator() {
        let sample = "\
Encoders:\n V..... = Video\n A..... = Audio\n -------\n V....D libx264              H.264\n A....D aac                  AAC\n";
        let names = encoders_list_names(sample);
        assert!(names.contains("libx264"));
        assert!(names.contains("aac"));
        assert!(!names.contains("Video"));
    }

    #[test]
    fn encoders_list_names_parses_amv_video_and_audio_encoders() {
        let sample = "\
Encoders:
 V..... = Video
 A..... = Audio
 -------
 V....D amv                  AMV Video
 A....D adpcm_ima_amv        ADPCM IMA AMV
";
        let names = encoders_list_names(sample);
        assert!(names.contains("amv"));
        assert!(names.contains("adpcm_ima_amv"));
    }

    #[test]
    fn detect_libxvid_true_when_encoders_list_contains_libxvid() {
        let sample = "\
Encoders:
 V..... = Video
 A..... = Audio
 -------
 V....D mpeg4                MPEG-4 part 2
 V....D libxvid              libxvidcore MPEG-4 part 2 (codec mpeg4)
 A....D libmp3lame           libmp3lame MP3 (MPEG audio layer 3)
";
        assert!(encoders_list_has_libxvid(sample));
    }

    #[test]
    fn detect_libxvid_false_when_encoders_list_omits_libxvid() {
        let sample = "\
Encoders:
 V..... = Video
 A..... = Audio
 -------
 V....D mpeg4                MPEG-4 part 2
 A....D libmp3lame           libmp3lame MP3 (MPEG audio layer 3)
";
        assert!(!encoders_list_has_libxvid(sample));
    }

    #[test]
    fn shuffle_audiobook_m4b_uses_ipod_mux_and_movflags() {
        let adapter = FfmpegAdapter::for_testing(false);
        let mut node = audio_node_with_artwork("aac", "ipod", false);
        node.output_path = "/tmp/out.m4b".into();
        node.params.extension = "m4b".to_string();
        node.params.movflags = Some("+faststart".to_string());

        assert!(audio_aac_output_needs_zero_priming(&node));
        let args = adapter.build_args(&node).unwrap();
        assert_eq!(windows_containing(&args, "-f"), Some("ipod"));
        assert_eq!(windows_containing(&args, "-movflags"), Some("+faststart"));
        assert_eq!(windows_containing(&args, "-map_chapters"), Some("-1"));
        assert_ne!(windows_containing(&args, "-codec:a"), Some("aac_at"));
    }

    #[test]
    fn zero_priming_adts_args_use_native_aac_lc() {
        let mut node = audio_node("aac", "ipod");
        node.output_path = "/tmp/out.m4b".into();
        node.params.extension = "m4b".to_string();
        node.params.preserve_artwork = false;
        node.params.movflags = Some("+faststart".to_string());

        let args = build_zero_priming_adts_args(&node, std::path::Path::new("/tmp/encoded.aac"));
        assert_eq!(windows_containing(&args, "-c:a"), Some("aac"));
        assert_eq!(windows_containing(&args, "-profile:a"), Some("aac_low"));
        assert_eq!(windows_containing(&args, "-b:a"), Some("128k"));
        assert_eq!(windows_containing(&args, "-ar"), Some("44100"));
        assert_eq!(windows_containing(&args, "-ac"), Some("2"));
        assert_eq!(windows_containing(&args, "-f"), Some("adts"));
        assert!(!args.iter().any(|a| a.contains("aac_at")));
    }

    #[test]
    fn zero_priming_mux_copies_into_ipod_m4b() {
        let mut node = audio_node("aac", "ipod");
        node.output_path = "/tmp/out.m4b".into();
        node.params.extension = "m4b".to_string();
        node.params.movflags = Some("+faststart".to_string());

        let args =
            build_zero_priming_ipod_mux_args(&node, std::path::Path::new("/tmp/stripped.aac"));
        assert_eq!(windows_containing(&args, "-c"), Some("copy"));
        assert_eq!(windows_containing(&args, "-f"), Some("ipod"));
        assert_eq!(windows_containing(&args, "-movflags"), Some("+faststart"));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.m4b"));
    }

    #[test]
    fn codec_to_ffmpeg_refuses_aac_at() {
        assert!(codec_to_ffmpeg("aac_at").is_err());
        assert_eq!(codec_to_ffmpeg("aac").unwrap(), "aac");
    }

    fn progress_sample(
        parser: &mut FfmpegProgressParser,
        lines: &[&str],
        source_duration_ms: Option<u64>,
        now: Instant,
    ) -> Option<EncodeProgressSample> {
        let mut sample = None;
        for line in lines {
            sample = parser.push_line_at(line, source_duration_ms, now);
        }
        sample
    }

    #[test]
    fn progress_args_are_inserted_before_output() {
        let args = with_progress_args(vec![
            "-y".to_string(),
            "-i".to_string(),
            "in.mp4".to_string(),
            "out.mp4".to_string(),
        ]);
        assert_eq!(
            args,
            vec!["-y", "-i", "in.mp4", "-progress", "pipe:1", "out.mp4",]
        );
    }

    #[test]
    fn progress_parses_out_time_us_as_milliseconds() {
        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=1500000", "speed=2.5x", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.processed_ms, 1500);
        assert_eq!(sample.source_duration_ms, Some(10_000));
        assert_eq!(sample.percent, Some(15.0));
        assert_eq!(sample.speed, Some(2.5));
    }

    #[test]
    fn progress_falls_back_to_out_time_ms() {
        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_ms=2500000", "progress=continue"],
            None,
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.processed_ms, 2500);
        assert_eq!(sample.source_duration_ms, None);
        assert_eq!(sample.percent, None);
    }

    #[test]
    fn progress_prefers_out_time_us_when_both_are_present() {
        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &[
                "out_time_us=1000000",
                "out_time_ms=999000",
                "progress=continue",
            ],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.processed_ms, 1000);
        assert_eq!(sample.percent, Some(10.0));
    }

    #[test]
    fn progress_ignores_missing_and_na_timestamps() {
        let mut parser = FfmpegProgressParser::default();
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=N/A", "out_time_ms=N/A", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .is_none());
        assert!(
            progress_sample(&mut parser, &["progress=end"], Some(10_000), Instant::now(),)
                .is_none()
        );
    }

    #[test]
    fn progress_ignores_invalid_timestamps() {
        let mut parser = FfmpegProgressParser::default();
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=abc", "out_time_ms=xyz", "progress=end"],
            Some(10_000),
            Instant::now(),
        )
        .is_none());
    }

    #[test]
    fn progress_parses_speed_and_ignores_na_or_zero() {
        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=1000000", "speed=1.75x", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.speed, Some(1.75));

        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=1000000", "speed=N/A", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.speed, None);

        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=1000000", "speed=0.00x", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.speed, None);
    }

    #[test]
    fn progress_percent_is_absent_without_source_duration() {
        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=1000000", "progress=continue"],
            None,
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.percent, None);
    }

    #[test]
    fn progress_percent_is_clamped_to_bounds() {
        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=12000000", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.percent, Some(100.0));

        let mut parser = FfmpegProgressParser::default();
        let sample = progress_sample(
            &mut parser,
            &["out_time_us=0", "progress=continue"],
            Some(10_000),
            Instant::now(),
        )
        .expect("sample");
        assert_eq!(sample.percent, Some(0.0));
    }

    #[test]
    fn progress_ignores_non_monotonic_timestamps() {
        let mut parser = FfmpegProgressParser::default();
        let start = Instant::now();
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=2000000", "progress=continue"],
            Some(10_000),
            start,
        )
        .is_some());
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=1000000", "progress=continue"],
            Some(10_000),
            start + Duration::from_secs(2),
        )
        .is_none());
    }

    #[test]
    fn progress_ignores_lower_timestamp_after_throttled_block() {
        let mut parser = FfmpegProgressParser::default();
        let start = Instant::now();
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=1000000", "progress=continue"],
            Some(10_000),
            start,
        )
        .is_some());
        // This block is coalesced away, but its timestamp still raises the
        // monotonic floor.
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=2000000", "progress=continue"],
            Some(10_000),
            start + Duration::from_millis(100),
        )
        .is_none());
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=1500000", "progress=continue"],
            Some(10_000),
            start + Duration::from_millis(1200),
        )
        .is_none());
    }

    #[test]
    fn progress_throttles_ordinary_samples() {
        let mut parser = FfmpegProgressParser::default();
        let start = Instant::now();
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=1000000", "progress=continue"],
            Some(10_000),
            start,
        )
        .is_some());
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=2000000", "progress=continue"],
            Some(10_000),
            start + Duration::from_millis(100),
        )
        .is_none());
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=3000000", "progress=continue"],
            Some(10_000),
            start + Duration::from_millis(1100),
        )
        .is_some());
    }

    #[test]
    fn progress_publishes_final_sample_even_within_throttle() {
        let mut parser = FfmpegProgressParser::default();
        let start = Instant::now();
        assert!(progress_sample(
            &mut parser,
            &["out_time_us=1000000", "progress=continue"],
            Some(10_000),
            start,
        )
        .is_some());
        let final_sample = progress_sample(
            &mut parser,
            &["out_time_us=2000000", "progress=end"],
            Some(10_000),
            start + Duration::from_millis(100),
        )
        .expect("final sample");
        assert_eq!(final_sample.processed_ms, 2000);
        assert_eq!(final_sample.percent, Some(20.0));
    }
}

/// Query the active FFmpeg binary's encoder list.
fn detect_encoders(binary: &std::path::Path) -> HashSet<String> {
    let output = match Command::new(binary).arg("-encoders").output() {
        Ok(output) if output.status.success() => output,
        _ => return HashSet::new(),
    };
    encoders_list_names(&String::from_utf8_lossy(&output.stdout))
}

/// Parse `ffmpeg -encoders` output. Each table line is
/// `<6-char flags> <name> <description>` after the `------` separator.
fn encoders_list_names(stdout: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut in_table = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !in_table {
            if trimmed.starts_with("------") {
                in_table = true;
            }
            continue;
        }
        if let Some(name) = trimmed.split_whitespace().nth(1) {
            names.insert(name.to_string());
        }
    }
    names
}

/// Test helper: every encoder reached by the production codec map.
fn all_mapped_encoder_names() -> HashSet<String> {
    [
        "libmp3lame",
        "aac",
        "flac",
        "libvorbis",
        "vorbis",
        "libopus",
        "wmav2",
        "alac",
        "pcm_s16le",
        "pcm_s16be",
        "pcm_s24le",
        "pcm_s32le",
        "pcm_f32le",
        "adpcm_ima_amv",
        "libx264",
        "libx265",
        "mpeg4",
        "mpeg2video",
        "libxvid",
        "mjpeg",
        "amv",
        "libvpx",
        "libvpx-vp9",
        "libaom-av1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// Compatibility helper retained for tests and diagnostics.
fn encoders_list_has_libxvid(stdout: &str) -> bool {
    encoders_list_names(stdout).contains("libxvid")
}

fn video_filter_with_legacy_sdr_tags(
    filter: Option<String>,
    pixel_format: Option<&str>,
) -> Option<String> {
    if pixel_format != Some("yuv420p") {
        return filter;
    }
    let sdr_filter = "setparams=colorspace=bt709:color_trc=bt709:color_primaries=bt709";
    Some(match filter {
        Some(filter) if !filter.is_empty() => format!("{filter},{sdr_filter}"),
        _ => sdr_filter.to_string(),
    })
}

fn h264_bitstream_needs_legacy_sei_strip(codec: &str) -> bool {
    matches!(codec, "h264" | "avc" | "h264_avc")
}

/// Maps our caller-facing codec strings to FFmpeg codec names.
pub(crate) fn codec_to_ffmpeg(codec: &str) -> Result<&'static str, AdapterError> {
    if let Some(output) = audio_capabilities::output(codec) {
        return Ok(audio_capabilities::profile().encoder_name(output));
    }
    match codec {
        "aac_at" => Err(AdapterError::UnsupportedCodec(
            "aac_at is refused (Shuffle audiobook priming)".to_string(),
        )),
        // Video
        "h264" | "avc" | "h264_avc" => Ok("libx264"),
        "h265" | "hevc" => Ok("libx265"),
        "mpeg4" | "mpeg4_simple_profile" => Ok("mpeg4"),
        "mpeg2" => Ok("mpeg2video"),
        "xvid" => Ok("libxvid"),
        "avi_motion_jpeg" | "mjpeg" => Ok("mjpeg"),
        "amv" => Ok("amv"),
        "vp8" => Ok("libvpx"),
        "vp9" => Ok("libvpx-vp9"),
        "av1" => Ok("libaom-av1"),
        other => Err(AdapterError::UnsupportedCodec(other.to_string())),
    }
}
