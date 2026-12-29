// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Measured video inspection and measured_v1 output verification.
//!
//! Every fixture is generated with the selected FFmpeg and independently
//! inspected with the selected ffprobe before BBT is asked to act on it.

mod common;

use std::fs;
use std::path::Path;

use serde_json::Value;

use common::Toolchain;

const WIDTH: u64 = 320;
const HEIGHT: u64 = 240;
const FRAME_RATE: f64 = 25.0;

fn make_source(tools: &Toolchain, path: &Path) {
    let raw = path.with_extension("yuv");
    common::fixtures::write_yuv420p(&raw, 320, 240, 25);
    let wav = common::fixtures::tone_wav(44_100, 2, 1.0);
    let status = tools
        .ffmpeg()
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            "yuv420p",
            "-video_size",
            "320x240",
            "-framerate",
            "25",
            "-i",
            raw.to_str().unwrap(),
            "-i",
            wav.to_str().unwrap(),
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "high",
            "-level:v",
            "3.0",
            "-aspect",
            "4:3",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "64k",
            "-ar",
            "44100",
            "-ac",
            "2",
        ])
        .arg(path)
        .status()
        .expect("generate video source");
    assert!(status.success(), "ffmpeg video source generation failed");
}

fn direct_video_stream(tools: &Toolchain, path: &Path) -> Value {
    let output = tools
        .ffprobe()
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,profile,level,width,height,pix_fmt,bits_per_raw_sample,r_frame_rate,avg_frame_rate,sample_aspect_ratio,display_aspect_ratio",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .expect("run direct ffprobe");
    assert!(
        output.status.success(),
        "direct ffprobe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).expect("ffprobe JSON");
    json["streams"][0].clone()
}

fn bbt_probe(tools: &Toolchain, path: &Path) -> Value {
    let output = tools
        .bbt()
        .args(["--json", "probe"])
        .arg(path)
        .output()
        .expect("run bbt probe");
    assert!(
        output.status.success(),
        "probe failed for {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("probe JSON")
}

fn verify(tools: &Toolchain, manifest: &Path) -> (i32, Value) {
    let output = tools
        .bbt()
        .args(["--json", "verify"])
        .arg(manifest)
        .output()
        .expect("run bbt verify");
    let json = serde_json::from_slice(&output.stdout).expect("verify JSON");
    (output.status.code().unwrap_or(-1), json)
}

fn assert_verify_ok(tools: &Toolchain, manifest: &Path) {
    let (exit, results) = verify(tools, manifest);
    assert_eq!(exit, 0, "verify failed: {results}");
    let status = results[0]["status"]["type"].as_str().unwrap_or_default();
    assert!(
        matches!(status, "ok" | "carried_forward"),
        "unexpected success status: {results}"
    );
}

fn assert_verify_shape_mismatch(tools: &Toolchain, manifest: &Path, needle: &str) -> Value {
    let (exit, results) = verify(tools, manifest);
    assert_eq!(exit, 2, "expected verification failure: {results}");
    let status = results[0]["status"].clone();
    assert_eq!(status["type"], "shape_mismatch", "status: {status}");
    let detail = status["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains(needle),
        "expected detail containing {needle:?}, got {detail:?}"
    );
    status
}

struct VideoRequest<'a> {
    codec: &'a str,
    profile: Option<&'a str>,
    level: Option<&'a str>,
    pixel_format: &'a str,
    container: &'a str,
    extension: &'a str,
    audio_codec: &'a str,
    audio_profile: Option<&'a str>,
}

fn encode_video(
    tools: &Toolchain,
    input: &Path,
    output_dir: &Path,
    output_file: &Path,
    manifest: &Path,
    request: &VideoRequest<'_>,
) -> Value {
    fs::create_dir_all(output_dir).unwrap();
    let mut command = tools.bbt();
    command
        .args(["transcode", "--no-skip", "--json"])
        .arg(input)
        .args([
            "--media",
            "video",
            "--video-codec",
            request.codec,
            "--width",
            &WIDTH.to_string(),
            "--height",
            &HEIGHT.to_string(),
            "--frame-rate",
            &FRAME_RATE.to_string(),
            "--pixel-format",
            request.pixel_format,
            "--codec",
            request.audio_codec,
            "--bitrate",
            "64",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
            "--container",
            request.container,
            "--extension",
            request.extension,
        ]);
    if let Some(profile) = request.profile {
        command.args(["--video-profile", profile]);
    }
    if let Some(level) = request.level {
        command.args(["--video-level", level]);
    }
    if let Some(audio_profile) = request.audio_profile {
        command.args(["--audio-profile", audio_profile]);
    }
    let output = command
        .arg("--output")
        .arg(output_dir)
        .arg("--output-file")
        .arg(output_file)
        .arg("--manifest")
        .arg(manifest)
        .output()
        .expect("run bbt transcode");
    assert!(
        output.status.success(),
        "transcode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&fs::read(manifest).expect("read manifest")).expect("manifest JSON")
}

fn ffmpeg_from_source(
    tools: &Toolchain,
    source: &Path,
    output: &Path,
    video_args: &[&str],
    audio_args: &[&str],
) -> std::process::ExitStatus {
    tools
        .ffmpeg()
        .args(["-v", "error", "-y", "-i"])
        .arg(source)
        .args(video_args)
        .args(audio_args)
        .arg(output)
        .status()
        .expect("run fixture ffmpeg")
}

fn h264_request<'a>(
    profile: &'a str,
    level: &'a str,
    container: &'a str,
    extension: &'a str,
) -> VideoRequest<'a> {
    VideoRequest {
        codec: "h264",
        profile: Some(profile),
        level: Some(level),
        pixel_format: "yuv420p",
        container,
        extension,
        audio_codec: "aac",
        audio_profile: Some("aac_low"),
    }
}

#[test]
fn probe_exposes_measured_video_and_audio_profile_facts() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);

    let direct = direct_video_stream(&tools, &source);
    assert_eq!(direct["codec_name"], "h264");
    assert_eq!(direct["profile"], "High");
    assert_eq!(direct["level"], 30);
    assert_eq!(direct["width"], WIDTH);
    assert_eq!(direct["height"], HEIGHT);
    assert_eq!(direct["pix_fmt"], "yuv420p");
    assert_eq!(direct["bits_per_raw_sample"], "8");

    let facts = bbt_probe(&tools, &source);
    assert_eq!(facts["media_type"], "video");
    assert_eq!(facts["container"], "mov");
    assert_eq!(facts["detected_container"], "mp4");
    let video = &facts["video_streams"][0];
    assert_eq!(video["codec"], "h264");
    assert_eq!(video["profile"], "High");
    assert_eq!(video["level"], "30");
    assert_eq!(video["width"], WIDTH);
    assert_eq!(video["height"], HEIGHT);
    assert_eq!(video["frame_rate"], FRAME_RATE);
    assert_eq!(video["pixel_format"], "yuv420p");
    assert_eq!(video["bit_depth"], 8);
    assert_eq!(video["sample_aspect_ratio"], "1:1");
    assert_eq!(video["display_aspect_ratio"], "4:3");
    assert!(video["bitrate_kbps"].as_u64().unwrap() > 0);

    let audio = &facts["audio_streams"][0];
    assert_eq!(audio["codec"], "aac");
    assert_eq!(audio["profile"], "LC");
    assert_eq!(audio["sample_rate_hz"], 44100);
    assert_eq!(audio["channels"], 2);
    assert_eq!(audio["index"], 1);
    assert_eq!(audio["channel_layout"], "stereo");
    assert_eq!(audio["channel_layout_status"], "known");
    assert_eq!(audio["sample_format"], "fltp");
    assert!(audio["duration_secs"].as_f64().unwrap() > 0.0);
    assert_eq!(audio["priming_samples"], 1024);
    assert_eq!(video["index"], 0);
    assert_eq!(video["average_frame_rate"], direct["avg_frame_rate"]);
    assert!(video["disposition"]["default"].as_bool().unwrap());
}

#[test]
fn h264_profiles_and_mpeg4_simple_are_measured_and_verified() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);

    for (requested, expected) in [
        ("baseline", "Constrained Baseline"),
        ("main", "Main"),
        ("high", "High"),
    ] {
        let output = dir.path().join(format!("out-{requested}.mp4"));
        let manifest = dir.path().join(format!("manifest-{requested}.json"));
        let request = h264_request(requested, "3.0", "mp4", "mp4");
        let manifest_json = encode_video(&tools, &source, dir.path(), &output, &manifest, &request);

        let artifact = &manifest_json["artifacts"][0];
        assert_eq!(artifact["status"]["type"], "success");
        assert_eq!(artifact["detected_container"], "mp4");
        assert_eq!(artifact["video_codec"], "h264");
        assert_eq!(artifact["video_profile"], expected);
        assert_eq!(artifact["video_level"], "30");
        assert_eq!(artifact["width"], WIDTH);
        assert_eq!(artifact["height"], HEIGHT);
        assert_eq!(artifact["video_pixel_format"], "yuv420p");
        assert_eq!(artifact["video_frame_rate"], FRAME_RATE);
        assert_eq!(artifact["audio_codec"], "aac");
        assert_eq!(artifact["audio_profile"], "LC");
        assert_eq!(artifact["sample_rate_hz"], 44100);
        assert_eq!(artifact["channels"], 2);
        assert!(artifact["video_bitrate_kbps"].as_u64().unwrap() > 0);

        let direct = direct_video_stream(&tools, &output);
        assert_eq!(direct["profile"], expected);
        assert_eq!(direct["level"], 30);
        assert_verify_ok(&tools, &manifest);
    }

    // MPEG-4 Part 2 Simple Profile uses numeric encoder profile `0` even
    // though callers request the human-readable name `simple`.
    let output = dir.path().join("out-mpeg4.avi");
    let manifest = dir.path().join("manifest-mpeg4.json");
    let request = VideoRequest {
        codec: "mpeg4",
        profile: Some("simple"),
        level: Some("1"),
        pixel_format: "yuv420p",
        container: "avi",
        extension: "avi",
        audio_codec: "mp3",
        audio_profile: None,
    };
    let manifest_json = encode_video(&tools, &source, dir.path(), &output, &manifest, &request);
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["status"]["type"], "success");
    assert_eq!(artifact["detected_container"], "avi");
    assert_eq!(artifact["video_codec"], "mpeg4");
    assert_eq!(artifact["video_profile"], "Simple Profile");
    assert_eq!(artifact["video_level"], "1");
    assert_eq!(artifact["width"], WIDTH);
    assert_eq!(artifact["height"], HEIGHT);
    assert_eq!(artifact["video_pixel_format"], "yuv420p");
    assert_eq!(artifact["video_frame_rate"], FRAME_RATE);
    assert_eq!(artifact["audio_codec"], "mp3");
    assert!(artifact.get("audio_profile").is_none());

    let direct = direct_video_stream(&tools, &output);
    assert_eq!(direct["profile"], "Simple Profile");
    assert_eq!(direct["level"], 1);
    assert_verify_ok(&tools, &manifest);
}

#[test]
fn incorrect_video_profile_and_level_are_rejected() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);

    let output = dir.path().join("out.mp4");
    let manifest = dir.path().join("manifest.json");
    let request = h264_request("high", "3.0", "mp4", "mp4");
    encode_video(&tools, &source, dir.path(), &output, &manifest, &request);
    assert_verify_ok(&tools, &manifest);

    let wrong_profile = dir.path().join("wrong-profile.mp4");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &wrong_profile,
        &[
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "main",
            "-level:v",
            "3.0",
            "-pix_fmt",
            "yuv420p",
        ],
        &["-c:a", "aac", "-b:a", "64k", "-ar", "44100", "-ac", "2"],
    )
    .success());
    assert_eq!(
        direct_video_stream(&tools, &wrong_profile)["profile"],
        "Main"
    );
    fs::copy(&wrong_profile, &output).unwrap();
    assert_verify_shape_mismatch(&tools, &manifest, "video profile");

    let wrong_level = dir.path().join("wrong-level.mp4");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &wrong_level,
        &[
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "high",
            "-level:v",
            "4.0",
            "-pix_fmt",
            "yuv420p",
        ],
        &["-c:a", "aac", "-b:a", "64k", "-ar", "44100", "-ac", "2"],
    )
    .success());
    assert_eq!(direct_video_stream(&tools, &wrong_level)["level"], 40);
    fs::copy(&wrong_level, &output).unwrap();
    assert_verify_shape_mismatch(&tools, &manifest, "video level");
}

#[test]
fn incorrect_dimensions_and_pixel_format_are_rejected() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);

    let output = dir.path().join("out.avi");
    let manifest = dir.path().join("manifest.json");
    let request = VideoRequest {
        codec: "mjpeg",
        profile: None,
        level: None,
        pixel_format: "yuvj420p",
        container: "avi",
        extension: "avi",
        audio_codec: "mp3",
        audio_profile: None,
    };
    encode_video(&tools, &source, dir.path(), &output, &manifest, &request);
    assert_verify_ok(&tools, &manifest);

    let wrong_pixel = dir.path().join("wrong-pixel.avi");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &wrong_pixel,
        &["-c:v", "mjpeg", "-pix_fmt", "yuvj444p", "-r", "25"],
        &[
            "-c:a",
            "libmp3lame",
            "-b:a",
            "64k",
            "-ar",
            "44100",
            "-ac",
            "2"
        ],
    )
    .success());
    assert_eq!(
        direct_video_stream(&tools, &wrong_pixel)["pix_fmt"],
        "yuvj444p"
    );
    fs::copy(&wrong_pixel, &output).unwrap();
    assert_verify_shape_mismatch(&tools, &manifest, "pixel format");

    let wrong_size = dir.path().join("wrong-size.avi");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &wrong_size,
        &[
            "-c:v",
            "mjpeg",
            "-pix_fmt",
            "yuvj420p",
            "-r",
            "25",
            "-vf",
            "scale=160:120",
        ],
        &[
            "-c:a",
            "libmp3lame",
            "-b:a",
            "64k",
            "-ar",
            "44100",
            "-ac",
            "2"
        ],
    )
    .success());
    assert_eq!(direct_video_stream(&tools, &wrong_size)["width"], 160);
    assert_eq!(direct_video_stream(&tools, &wrong_size)["height"], 120);
    fs::copy(&wrong_size, &output).unwrap();
    assert_verify_shape_mismatch(&tools, &manifest, "dimensions");
}

#[test]
fn incorrect_video_audio_sample_rate_and_channels_are_rejected() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);

    let output = dir.path().join("out.mp4");
    let manifest = dir.path().join("manifest.json");
    let request = h264_request("high", "3.0", "mp4", "mp4");
    encode_video(&tools, &source, dir.path(), &output, &manifest, &request);
    assert_verify_ok(&tools, &manifest);
    let base = dir.path().join("base.mp4");
    fs::copy(&output, &base).unwrap();

    let wrong_rate = dir.path().join("wrong-rate.mp4");
    let status = tools
        .ffmpeg()
        .args(["-v", "error", "-y", "-i"])
        .arg(&base)
        .args([
            "-map", "0:v:0", "-map", "0:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a", "64k", "-ar",
            "48000", "-ac", "2",
        ])
        .arg(&wrong_rate)
        .status()
        .expect("generate wrong-rate fixture");
    assert!(status.success());
    fs::copy(&wrong_rate, &output).unwrap();
    assert_verify_shape_mismatch(&tools, &manifest, "sample rate");

    let wrong_channels = dir.path().join("wrong-channels.mp4");
    let status = tools
        .ffmpeg()
        .args(["-v", "error", "-y", "-i"])
        .arg(&base)
        .args([
            "-map", "0:v:0", "-map", "0:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a", "64k", "-ar",
            "44100", "-ac", "1",
        ])
        .arg(&wrong_channels)
        .status()
        .expect("generate wrong-channels fixture");
    assert!(status.success());
    fs::copy(&wrong_channels, &output).unwrap();
    assert_verify_shape_mismatch(&tools, &manifest, "channels");
}

#[test]
fn failed_video_validation_preserves_an_existing_destination() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);
    let output_dir = dir.path().join("out");
    fs::create_dir_all(&output_dir).unwrap();
    let output = output_dir.join("result.mp4");
    let graph = dir.path().join("graph.json");
    let manifest = dir.path().join("manifest.json");

    let plan = tools
        .bbt()
        .args(["plan"])
        .arg(&source)
        .args([
            "--media",
            "video",
            "--video-codec",
            "h264",
            "--video-profile",
            "high",
            "--video-level",
            "3.0",
            "--width",
            "320",
            "--height",
            "240",
            "--frame-rate",
            "25",
            "--pixel-format",
            "yuv420p",
            "--codec",
            "aac",
            "--bitrate",
            "64",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
            "--container",
            "mp4",
            "--extension",
            "mp4",
        ])
        .arg("--output")
        .arg(&output_dir)
        .arg("--output-file")
        .arg(&output)
        .arg("--graph-out")
        .arg(&graph)
        .output()
        .expect("run plan");
    assert!(
        plan.status.success(),
        "plan failed: {}",
        String::from_utf8_lossy(&plan.stderr)
    );

    let mut graph_json: Value =
        serde_json::from_slice(&fs::read(&graph).unwrap()).expect("graph JSON");
    graph_json["nodes"][0]["params"]["extra"] = serde_json::json!({ "level:v:0": "4.0" });
    fs::write(&graph, serde_json::to_vec_pretty(&graph_json).unwrap()).unwrap();

    fs::write(&output, b"existing-destination").unwrap();
    let execute = tools
        .bbt()
        .args(["execute"])
        .arg(&graph)
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .expect("run execute");
    assert_eq!(execute.status.code(), Some(2));
    assert_eq!(
        fs::read(&output).unwrap(),
        b"existing-destination",
        "validation failure replaced an existing destination"
    );

    let manifest_json: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["status"]["type"], "failed");
    assert!(artifact["verified_at"].is_null());
    assert!(
        artifact["status"]["error"]
            .as_str()
            .unwrap()
            .contains("artifact validation failed"),
        "unexpected failure: {}",
        artifact["status"]
    );
}

#[test]
fn resume_carries_forward_valid_video_and_reencodes_drift() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);
    let output = dir.path().join("out.mp4");
    let manifest1 = dir.path().join("manifest1.json");
    let request = h264_request("high", "3.0", "mp4", "mp4");
    encode_video(&tools, &source, dir.path(), &output, &manifest1, &request);
    assert_verify_ok(&tools, &manifest1);

    let manifest2 = dir.path().join("manifest2.json");
    let resume = tools
        .bbt()
        .args(["resume"])
        .arg(&manifest1)
        .arg("--output-manifest")
        .arg(&manifest2)
        .output()
        .expect("run resume");
    assert!(
        resume.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let resumed: Value = serde_json::from_slice(&fs::read(&manifest2).unwrap()).unwrap();
    assert_eq!(resumed["artifacts"][0]["status"]["type"], "carried_forward");
    assert_verify_ok(&tools, &manifest2);

    let wrong_profile = dir.path().join("wrong-profile.mp4");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &wrong_profile,
        &[
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "main",
            "-level:v",
            "3.0",
            "-pix_fmt",
            "yuv420p",
        ],
        &["-c:a", "aac", "-b:a", "64k", "-ar", "44100", "-ac", "2"],
    )
    .success());
    fs::copy(&wrong_profile, &output).unwrap();

    let manifest3 = dir.path().join("manifest3.json");
    let resume = tools
        .bbt()
        .args(["resume"])
        .arg(&manifest1)
        .arg("--output-manifest")
        .arg(&manifest3)
        .output()
        .expect("run resume");
    assert!(
        resume.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let resumed: Value = serde_json::from_slice(&fs::read(&manifest3).unwrap()).unwrap();
    assert_eq!(resumed["artifacts"][0]["status"]["type"], "success");
    assert_eq!(
        direct_video_stream(&tools, &output)["profile"],
        "High",
        "resume did not restore the requested profile"
    );
    assert_verify_ok(&tools, &manifest3);
}

#[test]
fn attached_artwork_is_excluded_from_primary_video_streams() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);
    let cover = dir.path().join("cover.png");
    fs::write(
        &cover,
        hex::decode(common::fixtures::COVER_PNG_HEX).unwrap(),
    )
    .expect("write cover fixture");

    let with_art = dir.path().join("with-art.mp4");
    assert!(tools
        .ffmpeg()
        .args(["-v", "error", "-y", "-i"])
        .arg(&source)
        .args(["-i"])
        .arg(&cover)
        .args([
            "-map",
            "0",
            "-map",
            "1:v",
            "-c",
            "copy",
            "-disposition:v:1",
            "attached_pic",
            "-shortest",
        ])
        .arg(&with_art)
        .status()
        .expect("attach artwork")
        .success());

    let direct = tools
        .ffprobe()
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=index,codec_type,codec_name:stream_disposition=attached_pic",
            "-of",
            "json",
        ])
        .arg(&with_art)
        .output()
        .expect("run direct ffprobe");
    let direct: Value = serde_json::from_slice(&direct.stdout).unwrap();
    let attached = direct["streams"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|stream| stream["codec_type"] == "video")
        .filter(|stream| stream["disposition"]["attached_pic"] == 1)
        .count();
    assert_eq!(attached, 1, "fixture must contain one attached picture");

    let facts = bbt_probe(&tools, &with_art);
    let videos = facts["video_streams"].as_array().unwrap();
    assert_eq!(
        videos.len(),
        1,
        "attached picture leaked into video streams"
    );
    assert_eq!(videos[0]["codec"], "h264");
}

#[test]
fn actual_container_detection_and_unknown_facts_stay_unknown() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&tools, &source);

    let avi = dir.path().join("real.avi");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &avi,
        &["-c:v", "mpeg4", "-pix_fmt", "yuv420p"],
        &[
            "-c:a",
            "libmp3lame",
            "-b:a",
            "64k",
            "-ar",
            "44100",
            "-ac",
            "2"
        ],
    )
    .success());
    let disguised = dir.path().join("disguised.mp4");
    fs::copy(&avi, &disguised).unwrap();
    let facts = bbt_probe(&tools, &disguised);
    assert_eq!(facts["container"], "avi");
    assert_eq!(facts["detected_container"], "avi");

    // Raw video has no codec profile or level.
    let raw_avi = dir.path().join("unknown.avi");
    assert!(ffmpeg_from_source(
        &tools,
        &source,
        &raw_avi,
        &["-c:v", "rawvideo", "-pix_fmt", "yuv420p"],
        &["-c:a", "pcm_s16le"],
    )
    .success());
    let facts = bbt_probe(&tools, &raw_avi);
    let video = &facts["video_streams"][0];
    assert_eq!(video["codec"], "rawvideo");
    assert!(
        video.get("profile").is_none(),
        "profile was invented: {video}"
    );
    assert!(video.get("level").is_none(), "level was invented: {video}");
}

#[test]
fn requested_aac_lc_audio_profile_is_measured_and_verified() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    let wav = common::fixtures::tone_wav(44_100, 2, 2.0);
    assert!(tools
        .ffmpeg()
        .args([
            "-v",
            "error",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-ac",
            "2",
            "-c:a",
            "flac",
        ])
        .arg(&source)
        .status()
        .expect("generate flac")
        .success());

    let output = dir.path().join("out.m4a");
    let manifest = dir.path().join("manifest.json");
    let output_json = tools
        .bbt()
        .args(["transcode", "--no-skip", "--json"])
        .arg(&source)
        .args([
            "--codec",
            "aac",
            "--audio-profile",
            "aac_low",
            "--container",
            "m4a",
            "--extension",
            "m4a",
            "--bitrate",
            "128",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
        ])
        .arg("--output")
        .arg(dir.path())
        .arg("--output-file")
        .arg(&output)
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .expect("run aac transcode");
    assert!(
        output_json.status.success(),
        "aac transcode failed: {}",
        String::from_utf8_lossy(&output_json.stderr)
    );
    let manifest_json: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["audio_codec"], "aac");
    assert_eq!(artifact["audio_profile"], "LC");
    assert_eq!(artifact["sample_rate_hz"], 44100);
    assert_eq!(artifact["channels"], 2);
    assert_eq!(bbt_probe(&tools, &output)["profile"], "LC");
    assert_verify_ok(&tools, &manifest);
}

#[test]
fn standalone_audio_measured_v1_behavior_is_unchanged() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    let wav = common::fixtures::tone_wav(44_100, 2, 2.0);
    assert!(tools
        .ffmpeg()
        .args([
            "-v",
            "error",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-ac",
            "2",
            "-c:a",
            "flac",
        ])
        .arg(&source)
        .status()
        .expect("generate flac")
        .success());

    let output = dir.path().join("out.flac");
    let manifest = dir.path().join("manifest.json");
    let output_json = tools
        .bbt()
        .args(["transcode", "--no-skip", "--json"])
        .arg(&source)
        .args(["--codec", "flac"])
        .arg("--output")
        .arg(dir.path())
        .arg("--output-file")
        .arg(&output)
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .expect("run audio transcode");
    assert!(
        output_json.status.success(),
        "audio transcode failed: {}",
        String::from_utf8_lossy(&output_json.stderr)
    );
    let manifest_json: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["video_codec"], Value::Null);
    assert_eq!(artifact["audio_codec"], "flac");
    assert_eq!(artifact["sample_rate_hz"], 44100);
    assert_eq!(artifact["channels"], 2);
    assert_eq!(artifact["bits_per_sample"], 16);
    assert_verify_ok(&tools, &manifest);
}
