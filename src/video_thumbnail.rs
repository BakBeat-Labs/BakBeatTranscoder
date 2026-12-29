use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use clap::{Args, ValueEnum};
use serde::Serialize;
use serde_json::Value;

use crate::{binaries, probe};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Style {
    SyncCrop,
    SyncFit,
    LibraryCover,
}

#[derive(Args, Debug)]
pub struct ThumbnailArgs {
    input: PathBuf,
    output: PathBuf,
    #[arg(long, value_enum)]
    style: Style,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=4096))]
    width: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=4096))]
    height: Option<u32>,
    #[arg(long, default_value_t = 0.8)]
    quality: f64,
    #[arg(long)]
    still_image: bool,
    #[arg(long)]
    unknown_duration_start: bool,
    #[arg(long)]
    duration_milliseconds: Option<u64>,
}

#[derive(Serialize)]
struct ThumbnailResult<'a> {
    schema_version: u32,
    output: &'a Path,
    mime_type: &'static str,
    byte_count: u64,
    timestamp_milliseconds: Option<u64>,
}

pub fn run(args: &ThumbnailArgs, json: bool) -> Result<()> {
    let input = args
        .input
        .canonicalize()
        .context("opening thumbnail input")?;
    ensure!(input.is_file(), "thumbnail input is not a local file");
    if let Ok(output) = args.output.canonicalize() {
        ensure!(
            output != input,
            "thumbnail output cannot replace the input file"
        );
    }
    let parent = args
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let work = tempfile::tempdir_in(parent)?;
    let ffmpeg = binaries::find_ffmpeg().context("FFmpeg not found")?;
    let output = work.path().join("thumbnail.jpg");
    let time = match args.style {
        Style::SyncCrop | Style::SyncFit => {
            sync_thumbnail(args, &input, &output, &ffmpeg, work.path())?
        }
        Style::LibraryCover => Some(library_cover(args, &input, &output, &ffmpeg, work.path())?),
    };
    let bytes = fs::read(&output).context("reading thumbnail output")?;
    ensure!(
        bytes.len() > 3 && bytes.starts_with(&[0xff, 0xd8]),
        "invalid JPEG thumbnail output"
    );
    fs::rename(&output, &args.output).context("publishing thumbnail")?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&ThumbnailResult {
                schema_version: 1,
                output: &args.output,
                mime_type: "image/jpeg",
                byte_count: bytes.len() as u64,
                timestamp_milliseconds: time,
            })?
        );
    }
    Ok(())
}

fn sync_thumbnail(
    args: &ThumbnailArgs,
    input: &Path,
    output: &Path,
    tool: &Path,
    work: &Path,
) -> Result<Option<u64>> {
    let width = args.width.context("Sync thumbnails require --width")?;
    let height = args.height.context("Sync thumbnails require --height")?;
    // Use the shared ffprobe inspector. The Sync policies use reported container duration,
    // retaining their existing fallback timestamps when the container supplies none.
    let details = if args.still_image && matches!(args.style, Style::SyncCrop) {
        None
    } else {
        probe::run_ffprobe_json_with_options(
            input, &["-show_entries", "format=duration:stream=codec_type,width,height:stream_tags=rotate:stream_side_data=rotation"],
        ).ok()
    };
    let (width, height, filter) = if matches!(args.style, Style::SyncFit) {
        let (w, h) = fit_dimensions(
            details
                .as_ref()
                .and_then(display_dimensions)
                .context("the source dimensions could not be probed")?,
            (width, height),
        );
        (w, h, format!("scale={w}:{h}:flags=lanczos"))
    } else {
        (
            width,
            height,
            format!(
                "scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height}"
            ),
        )
    };
    ensure!(args.quality.is_finite(), "thumbnail quality must be finite");
    let quality = ((1.0 - args.quality.clamp(0.0, 1.0)) * 30.0)
        .round()
        .clamp(1.0, 31.0)
        .to_string();
    if args.still_image {
        let mut command = ffmpeg_command(tool);
        command
            .arg("-i")
            .arg(input)
            .args(["-vf", &filter, "-frames:v", "1", "-q:v", &quality])
            .arg(output);
        execute(command, work, Duration::from_secs(60))?;
        return Ok(None);
    }
    let duration = details
        .as_ref()
        .and_then(|v| number(&v["format"]["duration"]));
    let times = sample_times(duration, args.unknown_duration_start, false);
    let raw = work.join("sample.rgb");
    let expected = width as usize * height as usize * 3;
    let mut best = None;
    let mut last_error = None;
    for time in times {
        remove_if_present(&raw)?;
        let mut command = ffmpeg_command(tool);
        command
            .args(["-ss", &timestamp(time), "-i"])
            .arg(input)
            .args([
                "-an",
                "-sn",
                "-vf",
                &filter,
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
            ])
            .arg(&raw);
        if let Err(error) = execute(command, work, Duration::from_secs(30)) {
            last_error = Some(error);
            continue;
        }
        let bytes = fs::read(&raw).unwrap_or_default();
        if let Some(frame) = bytes.get(..expected) {
            if select_frame(&mut best, frame.to_vec(), frame, time) {
                break;
            }
        }
    }
    let (_, time, frame) = best.context(last_error.map_or_else(
        || "no video frame could be extracted for the thumbnail".into(),
        |e| e.to_string(),
    ))?;
    fs::write(&raw, frame)?;
    let mut command = ffmpeg_command(tool);
    let size = format!("{width}x{height}");
    command
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &size, "-i"])
        .arg(&raw)
        .args(["-frames:v", "1", "-q:v", &quality])
        .arg(output);
    execute(command, work, Duration::from_secs(60))?;
    Ok(Some(time))
}

fn library_cover(
    args: &ThumbnailArgs,
    input: &Path,
    output: &Path,
    tool: &Path,
    work: &Path,
) -> Result<u64> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let times = sample_times(
        args.duration_milliseconds.map(|ms| ms as f64 / 1000.0),
        false,
        true,
    );
    let filter = "scale=w='min(640,iw*if(gt(sar,0),sar,1))':h='min(640,ih)':force_original_aspect_ratio=decrease:reset_sar=1:flags=lanczos";
    let raw = work.join("cover.rgb");
    let mut best = None;
    for time in times {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let mut command = ffmpeg_command(tool);
        command
            .args(["-ss", &timestamp(time), "-i"])
            .arg(input)
            .args([
                "-map",
                "0:V:0",
                "-an",
                "-sn",
                "-vf",
                filter,
                "-frames:v",
                "1",
                "-c:v",
                "mjpeg",
                "-q:v",
                "4",
                "-f",
                "image2",
                "-update",
                "1",
            ])
            .arg(output);
        remove_if_present(output)?;
        if execute(command, work, remaining.min(Duration::from_millis(1500))).is_err() {
            continue;
        }
        let Ok(jpeg) = fs::read(output) else { continue };
        remove_if_present(&raw)?;
        let mut decode = ffmpeg_command(tool);
        decode
            .arg("-i")
            .arg(output)
            .args([
                "-vf",
                "scale='min(iw,96)':'min(ih,96)'",
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
            ])
            .arg(&raw);
        if execute(
            decode,
            work,
            deadline.saturating_duration_since(Instant::now()),
        )
        .is_err()
        {
            continue;
        }
        let Ok(pixels) = fs::read(&raw) else { continue };
        if select_frame(&mut best, jpeg, &pixels, time) {
            break;
        }
    }
    let (_, time, jpeg) =
        best.context("no video frame could be extracted for the library cover")?;
    fs::write(output, jpeg)?;
    Ok(time)
}

fn ffmpeg_command(tool: &Path) -> Command {
    let mut command = Command::new(tool);
    command.args([
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-protocol_whitelist",
        "file",
    ]);
    command
}

fn execute(mut command: Command, work: &Path, timeout: Duration) -> Result<()> {
    ensure!(!timeout.is_zero(), "thumbnail time budget exhausted");
    let log = work.join("ffmpeg.log");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(&log)?)
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "FFmpeg thumbnail step failed: {}",
                fs::read_to_string(&log).unwrap_or_default().trim()
            );
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            bail!("FFmpeg thumbnail step timed out");
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

fn display_dimensions(value: &Value) -> Option<(u32, u32)> {
    let stream = value["streams"]
        .as_array()?
        .iter()
        .find(|s| s["codec_type"] == "video")?;
    let width = u32::try_from(stream["width"].as_u64()?).ok()?;
    let height = u32::try_from(stream["height"].as_u64()?).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let rotation = stream["side_data_list"]
        .as_array()
        .and_then(|list| list.iter().find_map(|entry| number(&entry["rotation"])))
        .or_else(|| number(&stream["tags"]["rotate"]))
        .unwrap_or(0.0);
    Some(if (rotation.abs().round() as u64) % 180 == 90 {
        (height, width)
    } else {
        (width, height)
    })
}

fn fit_dimensions((width, height): (u32, u32), (max_w, max_h): (u32, u32)) -> (u32, u32) {
    let ratio = (f64::from(max_w) / f64::from(width))
        .min(f64::from(max_h) / f64::from(height))
        .min(1.0);
    (
        (f64::from(width) * ratio).round().max(1.0) as u32,
        (f64::from(height) * ratio).round().max(1.0) as u32,
    )
}

fn sample_times(duration: Option<f64>, unknown_start: bool, library: bool) -> Vec<u64> {
    let Some(duration) = duration.filter(|d| *d > 0.0 && d.is_finite()) else {
        return if unknown_start {
            vec![0]
        } else {
            vec![1000, 3000, 6000, 10000, 20000, 30000]
        };
    };
    let mut times: Vec<f64> = Vec::new();
    for fraction in [0.10, 0.25, 0.50, 0.75] {
        let mut position = duration * fraction;
        if library {
            position = (position * 1000.0).round() / 1000.0;
            if times.is_empty() {
                position = position.min(6.0);
            }
        }
        position = position.min((duration - 0.05).max(0.0));
        if times.iter().all(|time| (time - position).abs() >= 0.01) {
            times.push(position);
        }
    }
    times
        .into_iter()
        .map(|seconds| (seconds * 1000.0).round() as u64)
        .collect()
}

fn timestamp(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn select_frame(
    best: &mut Option<(f64, u64, Vec<u8>)>,
    output: Vec<u8>,
    pixels: &[u8],
    time: u64,
) -> bool {
    let count = pixels.len() / 3;
    if count == 0 {
        return false;
    }
    let mut sum = 0.0;
    let mut bright = 0;
    for pixel in pixels.chunks_exact(3) {
        let luma = 0.2126 * f64::from(pixel[0])
            + 0.7152 * f64::from(pixel[1])
            + 0.0722 * f64::from(pixel[2]);
        sum += luma;
        if luma >= 32.0 {
            bright += 1;
        }
    }
    let average = sum / count as f64;
    let near_black = average <= 16.0 || (bright as f64 / count as f64) < 0.01;
    if !near_black || best.as_ref().map_or(true, |(luma, _, _)| average > *luma) {
        *best = Some((average, time, output));
    }
    !near_black
}

#[cfg(test)]
mod tests {
    use super::sample_times;

    #[test]
    fn preserves_each_sampling_schedule() {
        assert_eq!(
            sample_times(Some(1000.0), false, false),
            [100000, 250000, 500000, 750000]
        );
        assert_eq!(
            sample_times(None, false, false),
            [1000, 3000, 6000, 10000, 20000, 30000]
        );
        assert_eq!(sample_times(None, true, false), [0]);
        assert_eq!(
            sample_times(Some(240.0), false, true),
            [6000, 60000, 120000, 180000]
        );
    }
}
