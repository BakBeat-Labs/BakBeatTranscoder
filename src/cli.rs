// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "bbt",
    version,
    about = "BakBeat Transcoder — structured media transcoding",
    long_about = "Structured transcoder for BakBeat device sync.\n\
                  BakBeat supplies the requested artifact spec; bbt executes it.\n\
                  Source files are never modified."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,

    /// Output machine-readable JSON instead of human-readable text.
    /// Exit code 0 = success, non-zero = error.
    #[arg(long, global = true)]
    pub json: bool,

    /// Log verbosity (off, error, warn, info, debug, trace)
    #[arg(long, global = true, default_value = "warn", env = "BBT_LOG")]
    pub log_level: String,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Transcode media files: probe → plan → resolve → execute → verify.
    /// Produces a manifest.json in the output directory.
    Transcode(TranscodeArgs),

    /// Build an execution graph without encoding.
    /// Saves a graph.json you can inspect or pass to `execute`.
    Plan(PlanArgs),

    /// Execute a previously generated graph.json.
    Execute(ExecuteArgs),

    /// Verify artifacts against a manifest.json.
    Verify(VerifyArgs),

    /// Resume a previous run: re-encode failed or missing artifacts, carry forward intact ones.
    Resume(ResumeArgs),

    /// Probe a media file and show its format, codec, and metadata.
    Probe(ProbeArgs),

    /// Inspect audiobook containers, including chapters and tags.
    AudiobookProbe(ProbeArgs),

    /// Merge a folder of MP3/M4A chapter files into one chaptered `.m4b`.
    AudiobookMerge(AudiobookMergeArgs),

    /// Extract embedded cover artwork from a media file.
    ExtractArtwork(ExtractArtworkArgs),

    /// Render a local video thumbnail using an established application policy.
    Thumbnail(crate::video_thumbnail::ThumbnailArgs),

    /// Report the installed audio processing capabilities as versioned JSON.
    Capabilities,

    /// Inspect a local file's audio streams, tags, chapters, and artwork.
    InspectAudio(AudioInputArgs),

    /// Measure standalone lossy, PCM padding, and bandwidth evidence as versioned JSON.
    AnalyzeAudio(crate::audio_authenticity::AnalyzeArgs),

    /// Decode a single audio stream to a PCM WAV.
    Decode(DecodeArgs),

    /// Copy audio streams to a new container and optionally edit tags and artwork.
    Remux(RemuxArgs),

    /// Check which encoder backends are available on this system.
    Check,

    /// List hardware acceleration methods reported by the bundled FFmpeg.
    Hwaccels,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliMediaType {
    Audio,
    Video,
}

#[derive(Args, Debug)]
pub struct TranscodeArgs {
    /// Input media files or directories (directories are searched recursively)
    #[arg(required = true, num_args = 1..)]
    pub inputs: Vec<PathBuf>,

    /// Requested media type.
    #[arg(long, value_enum, default_value = "audio")]
    pub media: CliMediaType,

    /// Output audio codec. `--codec` is kept as the short caller-facing alias.
    /// ATRAC Advanced Lossless is `aalp` or `aal3` (OMA container).
    #[arg(long, alias = "audio-codec")]
    pub codec: Option<String>,

    /// Output container (e.g. mp3, m4a, ogg, wav, asf, oma).
    /// Defaults to the codec's output container.
    #[arg(long)]
    pub container: Option<String>,

    /// Output file extension. Defaults to the codec or container's extension.
    #[arg(long)]
    pub extension: Option<String>,

    /// Output audio bitrate in kbps. `--bitrate` is kept for existing callers.
    #[arg(long)]
    pub bitrate: Option<u32>,

    /// Explicitly requested audio codec profile (e.g. `aac_low`, `LC`,
    /// `aalp-352`, `aal3-132`).
    #[arg(long)]
    pub audio_profile: Option<String>,

    /// Output sample rate in Hz (default: preserve source; MP3 requires a supported rate)
    #[arg(long)]
    pub sample_rate: Option<u32>,

    /// Output channel count (default: preserve source)
    #[arg(long)]
    pub channels: Option<u8>,

    /// Requested integer audio output bit depth, e.g. 16 or 24 for FLAC/ALAC.
    /// Must agree with an explicitly selected integer PCM codec.
    #[arg(long)]
    pub bit_depth: Option<u32>,

    /// Output video codec for video requests.
    #[arg(long)]
    pub video_codec: Option<String>,

    /// Output video bitrate in kbps.
    #[arg(long)]
    pub video_bitrate: Option<u32>,

    /// Output video width in pixels. Defaults to preserve source.
    #[arg(long)]
    pub width: Option<u32>,

    /// Output video height in pixels. Defaults to preserve source.
    #[arg(long)]
    pub height: Option<u32>,

    /// Output frame rate. Defaults to preserve source.
    #[arg(long)]
    pub frame_rate: Option<f32>,

    /// FFmpeg pixel format, e.g. yuv420p. Defaults to adapter choice.
    #[arg(long)]
    pub pixel_format: Option<String>,

    /// FFmpeg video filter for the primary output video stream.
    #[arg(long)]
    pub video_filter: Option<String>,

    /// Copy all compatible side streams and chapters during a Matroska video encode.
    #[arg(long, conflicts_with_all = ["audio_only", "poster_artwork", "frame_rate", "bitrate",
        "audio_profile", "sample_rate", "channels", "audio_block_size", "aac_priming", "movflags"])]
    pub preserve_streams: bool,

    /// FFmpeg video profile for the primary output video stream.
    #[arg(long)]
    pub video_profile: Option<String>,

    /// FFmpeg video level for the primary output video stream.
    #[arg(long)]
    pub video_level: Option<String>,

    /// Poster image to attach as the secondary video stream.
    #[arg(long)]
    pub poster_artwork: Option<PathBuf>,

    /// FFmpeg hardware acceleration method to use while decoding.
    #[arg(long)]
    pub hwaccel: Option<String>,

    /// FFmpeg movflags value, e.g. +faststart.
    #[arg(long)]
    pub movflags: Option<String>,

    /// FFmpeg audio block size override.
    #[arg(long)]
    pub audio_block_size: Option<u32>,

    /// Emit only the primary audio stream; do not copy cover art or side streams.
    #[arg(long)]
    pub audio_only: bool,

    /// Requested AAC encoder priming in PCM samples. Pass `0` for Shuffle
    /// audiobook `.m4b` (ipod mux). Inferred when `--container ipod --extension m4b`.
    #[arg(long)]
    pub aac_priming: Option<u32>,

    /// Force constant bitrate encoding (default: true for lossy codecs)
    #[arg(long, default_value = "true")]
    pub cbr: bool,

    /// Output directory (default: ./transcoded)
    #[arg(short, long, default_value = "transcoded")]
    pub output: PathBuf,

    /// Exact output file path. Requires exactly one input after expansion.
    #[arg(long)]
    pub output_file: Option<PathBuf>,

    /// Source root for computing relative output paths.
    /// Defaults to the common directory prefix of all inputs.
    #[arg(long)]
    pub source_root: Option<PathBuf>,

    /// Where to save the manifest (default: <output>/manifest.json)
    #[arg(long)]
    pub manifest: Option<PathBuf>,

    /// Abort the entire batch on the first encode error
    #[arg(long)]
    pub stop_on_error: bool,

    /// Force an encode even if the source already matches the requested spec.
    #[arg(long)]
    pub no_skip: bool,
}

#[derive(Args, Debug)]
pub struct PlanArgs {
    #[arg(required = true, num_args = 1..)]
    pub inputs: Vec<PathBuf>,

    /// Requested media type.
    #[arg(long, value_enum, default_value = "audio")]
    pub media: CliMediaType,

    /// Output audio codec. `--codec` is kept as the short caller-facing alias.
    /// ATRAC Advanced Lossless is `aalp` or `aal3` (OMA container).
    #[arg(long, alias = "audio-codec")]
    pub codec: Option<String>,

    /// Output container (e.g. mp3, m4a, ogg, wav, asf, oma).
    /// Defaults to the codec's output container.
    #[arg(long)]
    pub container: Option<String>,

    /// Output file extension. Defaults to the codec or container's extension.
    #[arg(long)]
    pub extension: Option<String>,

    #[arg(long)]
    pub bitrate: Option<u32>,

    /// Explicitly requested audio codec profile (e.g. `aac_low`, `LC`,
    /// `aalp-352`, `aal3-132`).
    #[arg(long)]
    pub audio_profile: Option<String>,

    #[arg(long)]
    pub sample_rate: Option<u32>,

    #[arg(long)]
    pub channels: Option<u8>,

    /// Requested integer audio output bit depth, e.g. 16 or 24 for FLAC/ALAC.
    /// Must agree with an explicitly selected integer PCM codec.
    #[arg(long)]
    pub bit_depth: Option<u32>,

    /// Output video codec for video requests.
    #[arg(long)]
    pub video_codec: Option<String>,

    /// Output video bitrate in kbps.
    #[arg(long)]
    pub video_bitrate: Option<u32>,

    /// Output video width in pixels. Defaults to preserve source.
    #[arg(long)]
    pub width: Option<u32>,

    /// Output video height in pixels. Defaults to preserve source.
    #[arg(long)]
    pub height: Option<u32>,

    /// Output frame rate. Defaults to preserve source.
    #[arg(long)]
    pub frame_rate: Option<f32>,

    /// FFmpeg pixel format, e.g. yuv420p. Defaults to adapter choice.
    #[arg(long)]
    pub pixel_format: Option<String>,

    /// FFmpeg video filter for the primary output video stream.
    #[arg(long)]
    pub video_filter: Option<String>,

    /// Copy all compatible side streams and chapters during a Matroska video encode.
    #[arg(long, conflicts_with_all = ["audio_only", "poster_artwork", "frame_rate", "bitrate",
        "audio_profile", "sample_rate", "channels", "audio_block_size", "aac_priming", "movflags"])]
    pub preserve_streams: bool,

    /// FFmpeg video profile for the primary output video stream.
    #[arg(long)]
    pub video_profile: Option<String>,

    /// FFmpeg video level for the primary output video stream.
    #[arg(long)]
    pub video_level: Option<String>,

    /// Poster image to attach as the secondary video stream.
    #[arg(long)]
    pub poster_artwork: Option<PathBuf>,

    /// FFmpeg hardware acceleration method to use while decoding.
    #[arg(long)]
    pub hwaccel: Option<String>,

    /// FFmpeg movflags value, e.g. +faststart.
    #[arg(long)]
    pub movflags: Option<String>,

    /// FFmpeg audio block size override.
    #[arg(long)]
    pub audio_block_size: Option<u32>,

    /// Emit only the primary audio stream; do not copy cover art or side streams.
    #[arg(long)]
    pub audio_only: bool,

    /// Requested AAC encoder priming in PCM samples. Pass `0` for Shuffle
    /// audiobook `.m4b` (ipod mux). Inferred when `--container ipod --extension m4b`.
    #[arg(long)]
    pub aac_priming: Option<u32>,

    #[arg(long, default_value = "true")]
    pub cbr: bool,

    #[arg(short, long, default_value = "transcoded")]
    pub output: PathBuf,

    /// Exact output file path. Requires exactly one input after expansion.
    #[arg(long)]
    pub output_file: Option<PathBuf>,

    #[arg(long)]
    pub source_root: Option<PathBuf>,

    /// Where to save the graph (default: graph.json)
    #[arg(long, default_value = "graph.json")]
    pub graph_out: PathBuf,
}

#[derive(Args, Debug)]
pub struct ExecuteArgs {
    /// Path to a graph.json produced by `bbt plan`
    pub graph: PathBuf,

    /// Where to save the manifest (default: manifest.json)
    #[arg(long, default_value = "manifest.json")]
    pub manifest: PathBuf,

    #[arg(long)]
    pub stop_on_error: bool,
}

#[derive(Args, Debug)]
pub struct VerifyArgs {
    /// Path to a manifest.json to verify
    pub manifest: PathBuf,
}

#[derive(Args, Debug)]
pub struct ResumeArgs {
    /// Manifest from a previous run. The graph is loaded from inside it.
    pub manifest: PathBuf,

    /// Where to save the new manifest (default: <original dir>/manifest-resumed.json)
    #[arg(long)]
    pub output_manifest: Option<PathBuf>,

    #[arg(long)]
    pub stop_on_error: bool,
}

#[derive(Args, Debug)]
pub struct ProbeArgs {
    /// Media file to probe
    pub file: PathBuf,
}

#[derive(Args, Debug)]
pub struct AudiobookMergeArgs {
    /// Folder of chapter files (`.mp3` / `.m4a`). Walked recursively.
    pub input: PathBuf,

    /// Output directory when `--output-file` is omitted (default: ./transcoded)
    #[arg(short, long, default_value = "transcoded")]
    pub output: PathBuf,

    /// Exact output `.m4b` path. BakBeat should pass this for library import.
    #[arg(long)]
    pub output_file: Option<PathBuf>,

    /// Title metadata. Defaults to the input folder name.
    #[arg(long)]
    pub title: Option<String>,

    /// Artist / author metadata.
    #[arg(long)]
    pub artist: Option<String>,

    /// Album metadata. Defaults to `--title`.
    #[arg(long)]
    pub album: Option<String>,

    /// AAC bitrate in kbps (default: 64).
    #[arg(long, default_value_t = 64)]
    pub bitrate: u32,

    /// Output sample rate in Hz. Omit to let the encoder choose.
    #[arg(long)]
    pub sample_rate: Option<u32>,

    /// Output channel count. Omit to let the encoder choose.
    #[arg(long)]
    pub channels: Option<u8>,
}

#[derive(Args, Debug)]
pub struct ExtractArtworkArgs {
    /// Return a successful missing result when the input has no attached cover.
    #[arg(long)]
    pub allow_missing: bool,

    /// Input media file.
    pub input: PathBuf,

    /// Output image file.
    pub output: PathBuf,
}

#[derive(Args, Debug)]
pub struct AudioInputArgs {
    /// Local input media file.
    pub input: PathBuf,

    /// Override container detection using a container ID from capabilities.
    #[arg(long)]
    pub input_container: Option<String>,

    /// Input sample rate for headerless PCM, in Hz.
    #[arg(long)]
    pub input_sample_rate: Option<u32>,

    /// Input channel count for headerless PCM.
    #[arg(long)]
    pub input_channels: Option<u8>,

    /// Bits per sample code for headerless G.726 (2 through 5, default 4).
    #[arg(long, value_parser = clap::value_parser!(u8).range(2..=5))]
    pub input_code_size: Option<u8>,
}

#[derive(Args, Debug)]
pub struct DecodeArgs {
    #[command(flatten)]
    pub source: AudioInputArgs,

    /// Path to a new PCM WAV file.
    pub output: PathBuf,

    /// Zero-based audio stream ordinal.
    #[arg(long, default_value_t = 0)]
    pub stream: usize,

    /// PCM sample format in the output WAV.
    #[arg(long, value_parser = ["pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le", "pcm_f64le"], default_value = "pcm_s16le")]
    pub codec: String,

    /// Output sample rate in Hz. Defaults to the source rate for PCM and 88.2 kHz for DSD.
    #[arg(long)]
    pub sample_rate: Option<u32>,

    /// Output channel count. Defaults to the source layout.
    #[arg(long)]
    pub channels: Option<u8>,
}

#[derive(Args, Debug)]
pub struct RemuxArgs {
    #[command(flatten)]
    pub source: AudioInputArgs,

    /// Path to a new output file.
    pub output: PathBuf,

    /// Output container ID from capabilities.
    #[arg(long)]
    pub container: String,

    /// Copy just this zero-based audio stream ordinal. Defaults to all audio streams.
    #[arg(long)]
    pub stream: Option<usize>,

    /// Set a file tag with KEY=VALUE. An empty value removes the tag. Repeatable.
    #[arg(long = "tag", value_name = "KEY=VALUE")]
    pub tags: Vec<String>,

    /// Replace embedded cover artwork with a JPEG or PNG.
    #[arg(long, conflicts_with = "remove_artwork")]
    pub artwork: Option<PathBuf>,

    /// Omit embedded cover artwork.
    #[arg(long)]
    pub remove_artwork: bool,
}
