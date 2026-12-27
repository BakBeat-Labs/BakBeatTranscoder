// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

use crate::adapters::ffmpeg::FfmpegAdapter;
use crate::adapters::EncoderAdapter;
use crate::audio_capabilities::{codec_id, listing, profile};
use crate::cli::{AudioInputArgs, DecodeArgs, ExtractArtworkArgs, RemuxArgs};
use crate::spec::TranscodeSpec;
use crate::{aal, binaries, dsdiff, mp4_aac, planner, probe};

mod oma;

const RAW_PCM: &[&str] = &[
    "alaw", "f32be", "f32le", "f64be", "f64le", "mulaw", "s16be", "s16le", "s24be", "s24le",
    "s32be", "s32le", "s8", "u16be", "u16le", "u24be", "u24le", "u32be", "u32le", "u8",
];

fn local_file(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_file(),
        "input is not a local file: {}",
        path.display()
    );
    ensure!(
        !mp4_aac::is_protected_audiobook_path(path),
        "protected audiobook input is unsupported: {}",
        path.display()
    );
    if let Some(header) = aal::read_ea3_header(&mut File::open(path)?) {
        ensure!(
            aal::is_unprotected_oma(&header),
            "protected OMA input is unsupported: {}",
            path.display()
        );
    }
    Ok(std::env::current_dir()?.join(path))
}

fn input_options(source: &AudioInputArgs) -> Result<Vec<String>> {
    let mut options = vec!["-format_whitelist".into(), profile().input_whitelist()];
    let format = if let Some(id) = &source.input_container {
        Some(profile().demuxer(id).with_context(|| {
            format!("unknown audio input container '{id}'; see bbt capabilities")
        })?)
    } else {
        match probe::detect_container(&source.input) {
            Some(known @ ("oma" | "aea")) => Some(known),
            Some(_) => None,
            None => probe::raw_audio_hint(&source.input),
        }
    };
    if let Some(format) = format {
        options.extend(["-f".into(), format.into()]);
    }
    if format.is_some_and(|id| RAW_PCM.contains(&id)) {
        let rate = source.input_sample_rate.filter(|rate| *rate > 0);
        let count = source.input_channels.filter(|count| *count > 0);
        let (Some(rate), Some(count)) = (rate, count) else {
            bail!("headerless PCM requires positive --input-sample-rate and --input-channels");
        };
        options.extend([
            "-sample_rate".into(),
            rate.to_string(),
            "-ch_layout".into(),
            format!("{count}c"),
        ]);
    } else if matches!(format, Some("aptx" | "aptx_hd" | "g726" | "g726le")) {
        ensure!(
            source.input_channels.is_none(),
            "the input channel count is fixed for this container"
        );
        if let Some(rate) = source.input_sample_rate {
            ensure!(rate > 0, "--input-sample-rate must be positive");
            options.extend(["-sample_rate".into(), rate.to_string()]);
        }
    } else {
        ensure!(
            source.input_sample_rate.is_none() && source.input_channels.is_none(),
            "this input container does not accept sample-rate or channel hints"
        );
    }
    if let Some(size) = source.input_code_size {
        ensure!(
            matches!(format, Some("g726" | "g726le")),
            "--input-code-size requires G.726"
        );
        options.extend(["-code_size".into(), size.to_string()]);
    }
    if matches!(format, Some("g726" | "g726le")) {
        // The raw demuxer marks every short final packet corrupt. A final group
        // of complete, byte-aligned G.726 codes is valid at any packet length.
        let bytes = fs::metadata(&source.input)?.len();
        let group = match source.input_code_size.unwrap_or(4) {
            3 => 3,
            5 => 5,
            _ => 1,
        };
        ensure!(
            bytes > 0 && bytes % group == 0,
            "raw G.726 input does not contain complete byte-aligned code groups"
        );
    }
    Ok(options)
}

fn inspect_streams(path: &Path, options: &[String]) -> Result<Value> {
    let options: Vec<_> = options.iter().map(String::as_str).collect();
    probe::run_ffprobe_json_with_options(path, &options)
}

fn artwork_input_options(path: &Path) -> Result<[String; 4]> {
    let invalid = || {
        format!(
            "artwork must be a standalone JPEG or PNG file: {}",
            path.display()
        )
    };
    let mut signature = [0_u8; 8];
    File::open(path)?
        .read_exact(&mut signature)
        .with_context(&invalid)?;
    let (format, codec) = match &signature {
        b"\x89PNG\r\n\x1a\n" => ("png_pipe", "png"),
        // SOF55 (0xf7) marks JPEG-LS.
        [0xff, 0xd8, 0xff, marker, ..] if *marker != 0xf7 => ("jpeg_pipe", "mjpeg"),
        _ => bail!("{}", invalid()),
    };

    // Filename-based probing can select image2, which interprets sequences and
    // glob patterns. Force the single-file demuxer for both probe and remux.
    let options = [
        "-format_whitelist".into(),
        format.into(),
        "-f".into(),
        format.into(),
    ];
    let details = inspect_streams(path, &options)?;
    let mut pictures = streams(&details);
    ensure!(
        details["format"]["format_name"] == format
            && pictures.next().is_some_and(|stream| {
                stream["codec_type"] == "video"
                    && stream["codec_name"] == codec
                    && stream["width"].as_u64().is_some_and(|width| width > 0)
                    && stream["height"].as_u64().is_some_and(|height| height > 0)
            })
            && pictures.next().is_none(),
        "{}",
        invalid()
    );
    Ok(options)
}

fn streams(info: &Value) -> impl Iterator<Item = &Value> {
    info["streams"].as_array().into_iter().flatten()
}

fn audio_streams(info: &Value) -> impl Iterator<Item = &Value> {
    streams(info).filter(|stream| stream["codec_type"] == "audio")
}

fn stream_codec(stream: &Value) -> &str {
    codec_id(stream["codec_name"].as_str().unwrap_or("unknown"))
}

pub fn inspect(source: &AudioInputArgs) -> Result<()> {
    let path = local_file(&source.input)?;
    let options = input_options(source)?;
    let detected = probe::detect_container(&path);
    if aal::inspect(&path)?.is_some() {
        let info = probe::probe_audio_file(&path)?;
        println!(
            "{}",
            json!({
                "schema_version": 1, "summary": info,
                "audio_streams": [{
                    "index": 0, "codec": info.codec, "sample_rate_hz": info.sample_rate_hz,
                    "channels": info.channels, "bits_per_sample": info.bits_per_sample,
                    "channel_layout": "stereo", "duration_secs": info.duration_secs,
                    "profile": info.profile, "tags": info.tags,
                }],
                "artwork": [], "chapters": [],
            })
        );
        return Ok(());
    }
    let dsd = matches!(detected, Some("dsf" | "dsdiff"));
    let mut options = options;
    if dsd {
        options.push("-nofind_stream_info".into());
    }
    let details = inspect_streams(&path, &options)?;
    let summary = if dsd {
        let probe::MediaInfo::Audio(audio) = probe::inspect_media(&path)? else {
            unreachable!("DSD inputs are audio")
        };
        audio
    } else {
        probe::parse_ffprobe_audio(&path, &details)?
    };
    let audio: Vec<_> = audio_streams(&details).map(|stream| {
        let number = |key: &str| stream[key].as_str().and_then(|value| value.parse::<u64>().ok());
        json!({
            "index": stream["index"], "codec": stream_codec(stream),
            "profile": stream["profile"], "sample_format": stream["sample_fmt"],
            "sample_rate_hz": if dsd { summary.sample_rate_hz.map(u64::from) } else { number("sample_rate") },
            "channels": stream["channels"], "channel_layout": stream["channel_layout"],
            "bits_per_sample": stream["bits_per_sample"].as_u64().filter(|bits| *bits > 0)
                .or_else(|| number("bits_per_raw_sample")),
            "bit_rate_bps": number("bit_rate"),
            "duration_secs": stream["duration"].as_str().and_then(|value| value.parse::<f64>().ok()),
            "tags": stream["tags"].as_object().cloned().unwrap_or_default(),
        })
    }).collect();
    let mut artwork: Vec<_> = streams(&details)
        .filter(|stream| probe::stream_is_attached_pic(stream))
        .map(|stream| {
            json!({
                "index": stream["index"], "codec": stream["codec_name"],
                "width": stream["width"], "height": stream["height"],
            })
        })
        .collect();
    if artwork.is_empty() && summary.has_artwork {
        artwork.push(json!({ "index": null }));
    }
    let chapters: Vec<_> = if detected == Some("dsdiff") {
        dsdiff::read(&path)?
            .chapters
            .iter()
            .map(|chapter| {
                let title = chapter
                    .frames
                    .iter()
                    .find(|frame| frame.id() == "TIT2")
                    .and_then(|frame| frame.content().text());
                json!({
                    "start_secs": f64::from(chapter.start_time) / 1000.0,
                    "end_secs": f64::from(chapter.end_time) / 1000.0,
                    "title": title,
                })
            })
            .collect()
    } else {
        details["chapters"].as_array().into_iter().flatten().map(|chapter| json!({
            "start_secs": chapter["start_time"].as_str().and_then(|value| value.parse::<f64>().ok()),
            "end_secs": chapter["end_time"].as_str().and_then(|value| value.parse::<f64>().ok()),
            "title": chapter["tags"]["title"],
        })).collect()
    };
    println!(
        "{}",
        json!({
            "schema_version": 1, "summary": summary, "audio_streams": audio,
            "artwork": artwork, "chapters": chapters,
        })
    );
    Ok(())
}

fn ffmpeg(options: &[String]) -> Result<(PathBuf, Command)> {
    let binary = binaries::find_ffmpeg().context("FFmpeg is missing from the BBT installation")?;
    let mut command = Command::new(&binary);
    command.args(["-hide_banner", "-nostdin", "-v", "error", "-y"]);
    if options
        .windows(2)
        .any(|pair| pair[0] == "-f" && matches!(pair[1].as_str(), "g726" | "g726le"))
    {
        command.args(["-max_error_rate", "0"]);
    } else {
        command.arg("-xerror");
    }
    Ok((binary, command))
}

fn input(command: &mut Command, path: &Path, options: &[String]) {
    command
        .args(["-protocol_whitelist", "file"])
        .args(options)
        .arg("-i")
        .arg(path);
}

fn run(command: &mut Command, operation: &str, path: &Path) -> Result<()> {
    let result = command
        .output()
        .with_context(|| format!("starting {operation}"))?;
    ensure!(
        result.status.success(),
        "{operation} failed for {} ({})\n{}",
        path.display(),
        result.status,
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(())
}

fn destination_parent(output: &Path) -> Result<&Path> {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    Ok(parent)
}

fn publish(staged: &Path, output: &Path, json_output: bool) -> Result<()> {
    tempfile::TempPath::try_from_path(staged)?
        .persist_noclobber(output)
        .with_context(|| format!("publishing new output {}", output.display()))?;
    if json_output {
        println!("{}", json!({ "output": output }));
    } else {
        println!("{}", output.display());
    }
    Ok(())
}

pub fn decode(args: &DecodeArgs, json_output: bool) -> Result<()> {
    let path = local_file(&args.source.input)?;
    let options = input_options(&args.source)?;
    ensure!(
        args.sample_rate != Some(0) && args.channels != Some(0),
        "output sample rate and channel count must be positive"
    );
    ensure!(
        !args.output.exists(),
        "output already exists: {}",
        args.output.display()
    );
    let temp = tempfile::tempdir_in(destination_parent(&args.output)?)?;
    let wav = temp.path().join("decoded.wav");
    let dsd = matches!(probe::detect_container(&path), Some("dsf" | "dsdiff"));
    if dsd {
        ensure!(
            args.stream == 0,
            "DSD input has one audio stream; use --stream 0"
        );
        let spec = TranscodeSpec {
            audio_codec: args.codec.clone(),
            container: "wav".into(),
            extension: "wav".into(),
            sample_rate_hz: args.sample_rate,
            channels: args.channels,
            ..Default::default()
        };
        let mut plan = planner::build_plan(
            &[path.clone()],
            &spec,
            temp.path(),
            Some(&wav),
            None,
            true,
            |_, _, _, _| {},
        )?;
        plan.jobs
            .first_mut()
            .context("could not plan DSD decode")?
            .assigned_adapter = Some("ffmpeg".into());
        let graph = planner::plan_to_graph(&plan)?;
        FfmpegAdapter::detect()
            .context("FFmpeg is missing from the BBT installation")?
            .encode(&graph.nodes[0])?;
    } else if aal::inspect(&path)?.is_some() {
        ensure!(
            args.stream == 0,
            "ATRAC Advanced Lossless has one audio stream; use --stream 0"
        );
        let binary = binaries::find_atracdenc_aal()
            .context("ATRAC Advanced Lossless decoder is missing from the BBT installation")?;
        if args.codec == "pcm_s16le" && args.channels.is_none() && args.sample_rate.is_none() {
            aal::decode(&binary, &path, &wav)?;
        } else {
            let native = temp.path().join("native.wav");
            aal::decode(&binary, &path, &native)?;
            decode_pcm(&native, &[], args, &wav)?;
        }
    } else {
        decode_pcm(&path, &options, args, &wav)?;
    }
    let measured = probe::probe_audio_file(&wav)?;
    ensure!(
        measured.codec == args.codec && measured.duration_secs.is_some_and(|seconds| seconds > 0.0),
        "decoded WAV contains no verified {} samples",
        args.codec
    );
    publish(&wav, &args.output, json_output)
}

fn decode_pcm(path: &Path, options: &[String], args: &DecodeArgs, wav: &Path) -> Result<()> {
    let (_, mut command) = ffmpeg(options)?;
    input(&mut command, path, options);
    command.args([
        "-map",
        &format!("0:a:{}", args.stream),
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-c:a",
        &args.codec,
    ]);
    if let Some(rate) = args.sample_rate {
        command.args(["-ar", &rate.to_string()]);
    }
    if let Some(channels) = args.channels {
        command.args(["-ac", &channels.to_string()]);
    }
    command.args(["-f", "wav"]).arg(wav);
    run(&mut command, "decode to PCM", path)
}

pub fn remux(args: &RemuxArgs, json_output: bool) -> Result<()> {
    let path = local_file(&args.source.input)?;
    let mut options = input_options(&args.source)?;
    ensure!(
        aal::inspect(&path)?.is_none(),
        "ATRAC Advanced Lossless packets cannot be remuxed; use decode or transcode"
    );
    ensure!(
        !args.output.exists(),
        "output already exists: {}",
        args.output.display()
    );
    let profile = profile();
    let muxer = profile.muxer(&args.container).with_context(|| {
        format!(
            "unknown audio output container '{}'; see bbt capabilities",
            args.container
        )
    })?;
    let (binary, mut command) = ffmpeg(&options)?;
    ensure!(
        listing(&binary, "-muxers", 'E')?.contains(muxer),
        "this BBT installation cannot write {muxer}; see bbt capabilities"
    );
    let writes_artwork = profile.artwork_containers.iter().any(|id| id == muxer);
    ensure!(
        args.artwork.is_none() || writes_artwork,
        "{muxer} does not support writing artwork in BBT"
    );
    ensure!(
        args.tags.is_empty() || profile.tag_containers.iter().any(|id| id == muxer),
        "{muxer} does not support writing tags in BBT"
    );
    let temp = tempfile::tempdir_in(destination_parent(&args.output)?)?;
    let normalized = if options.windows(2).any(|pair| pair == ["-f", "oma"]) {
        oma::normalize_for_remux(&path, temp.path())?
    } else {
        None
    };
    let input_path = if let Some((path, format)) = &normalized {
        options = vec![
            "-format_whitelist".into(),
            (*format).into(),
            "-f".into(),
            (*format).into(),
        ];
        path.as_path()
    } else {
        path.as_path()
    };
    let details = inspect_streams(input_path, &options)?;
    let source_audio: Vec<_> = audio_streams(&details).collect();
    ensure!(
        !source_audio.is_empty(),
        "no audio stream in {}",
        path.display()
    );
    if let Some(index) = args.stream {
        ensure!(
            index < source_audio.len(),
            "audio stream {index} is absent from {}",
            path.display()
        );
    }
    input(&mut command, input_path, &options);
    if let Some(image) = &args.artwork {
        let image = local_file(image)?;
        input(&mut command, &image, &artwork_input_options(&image)?);
    }
    let selector = args
        .stream
        .map_or_else(|| "0:a".into(), |index| format!("0:a:{index}"));
    command.args(["-map", &selector, "-c", "copy", "-map_metadata", "0"]);
    if details["format"]["format_name"] == "ogg" {
        command.args([
            "-map_metadata",
            &format!("0:s:a:{}", args.stream.unwrap_or(0)),
        ]);
    }
    if args.artwork.is_some() {
        command.args(["-map", "1:v:0", "-disposition:v", "attached_pic"]);
    } else if writes_artwork && !args.remove_artwork {
        command.args([
            "-map",
            "0:v:disp:attached_pic?",
            "-disposition:v",
            "attached_pic",
        ]);
    }
    let mut tags = std::collections::BTreeMap::new();
    for tag in &args.tags {
        let (key, value) = tag.split_once('=').context("--tag requires KEY=VALUE")?;
        ensure!(!key.trim().is_empty(), "--tag requires a nonempty key");
        tags.insert(key.to_ascii_lowercase(), value);
    }
    for (key, value) in &tags {
        command.args(["-metadata", &format!("{key}={value}")]);
        if muxer == "ogg" {
            command.args(["-metadata:s:a", &format!("{key}={value}")]);
        }
    }
    if muxer == "mp3" {
        command.args(["-id3v2_version", "3"]);
    }
    if muxer == "aiff" {
        command.args(["-write_id3v2", "1"]);
    }
    let staged = temp.path().join("remuxed");
    command.args(["-f", muxer]).arg(&staged);
    if streams(&details).count() == 1
        && args.tags.is_empty()
        && args.artwork.is_none()
        && details["format"]["format_name"] == muxer
        && matches!(
            (muxer, stream_codec(source_audio[0])),
            ("adx", "adpcm_adx") | ("rm", "ra_144")
        )
    {
        // Packet-copy on these muxers drops the ADX header or creates invalid
        // RealAudio timestamps. A single-stream file already has the requested shape.
        fs::copy(&path, &staged)?;
    } else {
        run(&mut command, "remux audio", &path)?;
    }
    let selected: Vec<_> = args
        .stream
        .map_or_else(|| source_audio.clone(), |idx| vec![source_audio[idx]]);
    let verify_options = if RAW_PCM.contains(&muxer) {
        let stream = selected[0];
        input_options(&AudioInputArgs {
            input: staged.clone(),
            input_container: Some(muxer.into()),
            input_sample_rate: stream["sample_rate"]
                .as_str()
                .and_then(|value| value.parse().ok()),
            input_channels: stream["channels"]
                .as_u64()
                .and_then(|value| value.try_into().ok()),
            input_code_size: None,
        })?
    } else if matches!(muxer, "aptx" | "aptx_hd" | "g726" | "g726le")
        && details["format"]["format_name"] == muxer
    {
        options
    } else if matches!(
        muxer,
        "adx"
            | "rm"
            | "oma"
            | "aea"
            | "aptx"
            | "aptx_hd"
            | "g722"
            | "g726"
            | "g726le"
            | "mlp"
            | "sbc"
            | "truehd"
    ) {
        vec!["-f".into(), muxer.into()]
    } else {
        Vec::new()
    };
    let written = inspect_streams(&staged, &verify_options)?;
    ensure!(
        audio_streams(&written)
            .map(stream_codec)
            .eq(selected.iter().map(|stream| stream_codec(stream))),
        "remuxed {muxer} did not preserve the requested audio codecs"
    );
    if args.artwork.is_some() {
        ensure!(
            streams(&written).any(probe::stream_is_attached_pic),
            "remuxed {muxer} did not retain the requested artwork"
        );
    }
    let reported = probe::parse_ffprobe_audio(&staged, &written)?;
    for (key, value) in tags {
        let found = reported
            .tags
            .iter()
            .find_map(|(tag, value)| tag.eq_ignore_ascii_case(&key).then_some(value.as_str()));
        ensure!(
            found.unwrap_or_default() == value,
            "{muxer} did not retain the requested value for tag '{key}'"
        );
    }
    publish(&staged, &args.output, json_output)
}

pub fn extract_artwork(args: &ExtractArtworkArgs) -> Result<()> {
    let path = local_file(&args.input)?;
    let parent = destination_parent(&args.output)?;
    let temp = tempfile::tempdir_in(parent)?;
    let image = temp.path().join("cover");
    if probe::detect_container(&path) == Some("dsdiff") {
        dsdiff::extract_artwork(&path, &image)?;
    } else {
        let options = input_options(&AudioInputArgs {
            input: path.clone(),
            input_container: None,
            input_sample_rate: None,
            input_channels: None,
            input_code_size: None,
        })?;
        let details = inspect_streams(&path, &options)?;
        let index = streams(&details)
            .find(|stream| probe::stream_is_attached_pic(stream))
            .and_then(|stream| stream["index"].as_u64())
            .context("input has no embedded artwork")?;
        let (_, mut command) = ffmpeg(&options)?;
        input(&mut command, &path, &options);
        command
            .args([
                "-map",
                &format!("0:{index}"),
                "-c:v",
                "copy",
                "-frames:v",
                "1",
                "-f",
                "image2",
                "-update",
                "1",
            ])
            .arg(&image);
        run(&mut command, "extract artwork", &path)?;
    }
    ensure!(
        fs::metadata(&image)?.len() > 0,
        "extracted artwork is empty"
    );
    if args.output.exists() {
        ensure!(
            args.output.canonicalize()? != path.canonicalize()?,
            "artwork output cannot replace the input file"
        );
    }
    fs::rename(&image, &args.output)
        .with_context(|| format!("writing artwork to {}", args.output.display()))
}
