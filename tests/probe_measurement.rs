// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Audio container identity, ASF/WMA inspection, and measured artifact data.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use common::Toolchain;

fn ffmpeg(tools: &Toolchain, args: &[&str], output: &Path) -> Command {
    let mut command = tools.ffmpeg();
    command.args(args).arg(output);
    command
}

fn generate_flac(tools: &Toolchain, output: &Path, bits: u32) {
    let wav = common::fixtures::tone_wav(44_100, 2, 2.0);
    let sample_fmt = if bits == 24 { "s32" } else { "s16" };
    let status = ffmpeg(
        tools,
        &[
            "-v",
            "error",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-ac",
            "2",
            "-sample_fmt",
            sample_fmt,
            "-bits_per_raw_sample",
            &bits.to_string(),
            "-c:a",
            "flac",
        ],
        output,
    )
    .status()
    .expect("generate flac");
    assert!(status.success(), "ffmpeg flac generation failed");
}

fn generate_alac(tools: &Toolchain, output: &Path, bits: u32) {
    let wav = common::fixtures::tone_wav(44_100, 2, 2.0);
    let sample_fmt = if bits == 24 { "s32p" } else { "s16p" };
    let status = ffmpeg(
        tools,
        &[
            "-v",
            "error",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-ac",
            "2",
            "-sample_fmt",
            sample_fmt,
            "-bits_per_raw_sample",
            &bits.to_string(),
            "-c:a",
            "alac",
        ],
        output,
    )
    .status()
    .expect("generate alac");
    assert!(status.success(), "ffmpeg alac generation failed");
}

fn generate_audio(tools: &Toolchain, codec: &str, output: &Path) {
    let wav = common::fixtures::tone_wav(44_100, 2, 2.0);
    let status = ffmpeg(
        tools,
        &[
            "-v",
            "error",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-ac",
            "2",
            "-c:a",
            codec,
            "-b:a",
            "128k",
        ],
        output,
    )
    .status()
    .expect("generate audio");
    assert!(status.success(), "ffmpeg {codec} generation failed");
}

fn probe(tools: &Toolchain, path: &Path) -> Value {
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

fn transcode_to_manifest(
    tools: &Toolchain,
    input: &Path,
    output_file: &Path,
    manifest: &Path,
    args: &[&str],
) -> Value {
    let output = tools
        .bbt()
        .args(["transcode", "--no-skip", "--json"])
        .arg(input)
        .args(args)
        .arg("--output")
        .arg(output_file.parent().unwrap())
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
    let manifest_json: Value =
        serde_json::from_slice(&fs::read(manifest).expect("read manifest")).expect("manifest JSON");
    manifest_json
}

#[test]
fn detected_container_ignores_misleading_extensions() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    let flac = dir.path().join("valid.flac");
    generate_flac(&tools, &flac, 16);
    let mp3 = dir.path().join("valid.mp3");
    generate_audio(&tools, "libmp3lame", &mp3);
    let alac = dir.path().join("valid-alac.m4a");
    generate_alac(&tools, &alac, 16);
    let aac = dir.path().join("valid-aac.m4a");
    generate_audio(&tools, "aac", &aac);
    let wav = dir.path().join("valid.wav");
    generate_audio(&tools, "pcm_s16le", &wav);
    let wma = dir.path().join("valid.wma");
    generate_audio(&tools, "wmav2", &wma);

    let mp3_as_flac = dir.path().join("disguised.flac");
    fs::copy(&mp3, &mp3_as_flac).unwrap();
    let mp3_as_m4a = dir.path().join("disguised.m4a");
    fs::copy(&mp3, &mp3_as_m4a).unwrap();

    let flac_json = probe(&tools, &flac);
    assert_eq!(flac_json["container"], "flac");
    assert_eq!(flac_json["detected_container"], "flac");

    let mp3_json = probe(&tools, &mp3);
    assert_eq!(mp3_json["container"], "mp3");
    assert_eq!(mp3_json["detected_container"], "mp3");

    let alac_json = probe(&tools, &alac);
    assert_eq!(alac_json["container"], "m4a");
    assert_eq!(alac_json["detected_container"], "mp4");
    assert_eq!(alac_json["codec"], "alac");

    let aac_json = probe(&tools, &aac);
    assert_eq!(aac_json["container"], "m4a");
    assert_eq!(aac_json["detected_container"], "mp4");
    assert_eq!(aac_json["codec"], "aac");

    let wav_json = probe(&tools, &wav);
    assert_eq!(wav_json["container"], "wav");
    assert_eq!(wav_json["detected_container"], "wav");

    let wma_json = probe(&tools, &wma);
    assert_eq!(wma_json["container"], "wma");
    assert_eq!(wma_json["detected_container"], "asf");

    let disguised_flac = probe(&tools, &mp3_as_flac);
    assert_eq!(disguised_flac["container"], "flac");
    assert_eq!(disguised_flac["detected_container"], "mp3");
    assert_eq!(disguised_flac["codec"], "mp3");

    let disguised_m4a = probe(&tools, &mp3_as_m4a);
    assert_eq!(disguised_m4a["container"], "m4a");
    assert_eq!(disguised_m4a["detected_container"], "mp3");
    assert_eq!(disguised_m4a["codec"], "mp3");
}

#[test]
fn asf_audio_and_video_are_distinguished() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    let wmav1 = dir.path().join("wmav1.wma");
    generate_audio(&tools, "wmav1", &wmav1);
    let wmav2 = dir.path().join("wmav2.wma");
    generate_audio(&tools, "wmav2", &wmav2);

    let audio_only = dir.path().join("audio-only.asf");
    fs::copy(&wmav2, &audio_only).unwrap();

    let video = dir.path().join("video.asf");
    let raw = video.with_extension("yuv");
    common::fixtures::write_yuv420p(&raw, 320, 240, 15);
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
            "15",
            "-i",
            raw.to_str().unwrap(),
            "-i",
            wav.to_str().unwrap(),
            "-c:v",
            "mpeg4",
            "-c:a",
            "wmav2",
        ])
        .arg(&video)
        .status()
        .expect("generate video asf");
    assert!(status.success(), "ffmpeg video asf generation failed");

    for (path, codec) in [(&wmav1, "wmav1"), (&wmav2, "wmav2")] {
        let facts = probe(&tools, path);
        assert_eq!(facts["media_type"], "audio");
        assert_eq!(facts["container"], "wma");
        assert_eq!(facts["detected_container"], "asf");
        assert_eq!(facts["codec"], codec);
        assert_eq!(facts["sample_rate_hz"], 44100);
        assert_eq!(facts["channels"], 2);
        assert!(facts["bits_per_sample"].is_null());
        assert!(facts["bitrate_kbps"].as_u64().unwrap() > 0);
    }

    let audio_facts = probe(&tools, &audio_only);
    assert_eq!(audio_facts["media_type"], "audio");
    assert_eq!(audio_facts["container"], "asf");
    assert_eq!(audio_facts["detected_container"], "asf");
    assert_eq!(audio_facts["codec"], "wmav2");

    let video_facts = probe(&tools, &video);
    assert_eq!(video_facts["media_type"], "video");
    assert_eq!(video_facts["container"], "asf");
    assert_eq!(video_facts["detected_container"], "asf");
    assert!(!video_facts["video_streams"].as_array().unwrap().is_empty());
    assert!(!video_facts["audio_streams"].as_array().unwrap().is_empty());

    // Malformed and truncated ASF content is detected as ASF by signature and
    // then rejected by the existing ffprobe boundary instead of being misread
    // through Symphonia.
    let malformed = dir.path().join("malformed.wma");
    let mut malformed_bytes = vec![0_u8; 128];
    malformed_bytes[..16].copy_from_slice(&[
        0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce,
        0x6c,
    ]);
    fs::write(&malformed, malformed_bytes).unwrap();
    let malformed_output = tools
        .bbt()
        .args(["--json", "probe"])
        .arg(&malformed)
        .output()
        .unwrap();
    assert!(!malformed_output.status.success());
    assert!(
        String::from_utf8_lossy(&malformed_output.stderr).contains("ffprobe failed"),
        "unexpected error: {}",
        String::from_utf8_lossy(&malformed_output.stderr)
    );

    let truncated = dir.path().join("truncated.wma");
    let bytes = fs::read(&wmav2).unwrap();
    fs::write(&truncated, &bytes[..64]).unwrap();
    let truncated_output = tools
        .bbt()
        .args(["--json", "probe"])
        .arg(&truncated)
        .output()
        .unwrap();
    assert!(!truncated_output.status.success());
}

#[test]
fn wav_and_lossless_measurements_are_exact() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    let flac16 = dir.path().join("flac16.flac");
    generate_flac(&tools, &flac16, 16);
    let flac24 = dir.path().join("flac24.flac");
    generate_flac(&tools, &flac24, 24);
    let alac16 = dir.path().join("alac16.m4a");
    generate_alac(&tools, &alac16, 16);
    let alac24 = dir.path().join("alac24.m4a");
    generate_alac(&tools, &alac24, 24);

    for (path, detected, bits) in [
        (&flac16, "flac", 16),
        (&flac24, "flac", 24),
        (&alac16, "mp4", 16),
        (&alac24, "mp4", 24),
    ] {
        let facts = probe(&tools, path);
        assert_eq!(facts["detected_container"], detected);
        assert_eq!(facts["sample_rate_hz"], 44100);
        assert_eq!(facts["channels"], 2);
        assert_eq!(facts["bits_per_sample"], bits);
        assert_eq!(facts["stream_inventory_complete"], true);
        let stream = &facts["audio_streams"][0];
        assert_eq!(stream["index"], 0);
        assert_eq!(stream["bits_per_sample"], bits);
        assert_eq!(stream["sample_rate_hz"], 44_100);
        assert_eq!(stream["channel_layout"], "stereo");
        assert_eq!(stream["channel_layout_status"], "known");
        assert_eq!(stream["duration_secs"], 2.0);
    }

    let wav16 = dir.path().join("wav16.wav");
    generate_audio(&tools, "pcm_s16le", &wav16);
    let wav24 = dir.path().join("wav24.wav");
    generate_audio(&tools, "pcm_s24le", &wav24);
    let wav_float = dir.path().join("float.wav");
    generate_audio(&tools, "pcm_f32le", &wav_float);
    let wav_6ch = dir.path().join("six-channel.wav");
    let wav = common::fixtures::tone_wav(44_100, 1, 2.0);
    let status = tools
        .ffmpeg()
        .args([
            "-v",
            "error",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-ac",
            "6",
            "-c:a",
            "pcm_s24le",
        ])
        .arg(&wav_6ch)
        .status()
        .expect("generate six-channel wav");
    assert!(status.success());

    let wav16_json = probe(&tools, &wav16);
    assert_eq!(wav16_json["detected_container"], "wav");
    assert_eq!(wav16_json["bits_per_sample"], 16);
    let wav24_json = probe(&tools, &wav24);
    assert_eq!(wav24_json["detected_container"], "wav");
    assert_eq!(wav24_json["bits_per_sample"], 24);
    let float_json = probe(&tools, &wav_float);
    assert_eq!(float_json["detected_container"], "wav");
    assert!(float_json["bits_per_sample"].is_null());
    let six_channel_json = probe(&tools, &wav_6ch);
    assert_eq!(six_channel_json["detected_container"], "wav");
    assert_eq!(six_channel_json["channels"], 6);
    assert_eq!(six_channel_json["bits_per_sample"], 24);
    assert_eq!(six_channel_json["channel_layout"], "5.1");
    assert_eq!(
        six_channel_json["audio_streams"][0]["channel_layout"],
        "5.1"
    );
    assert_eq!(six_channel_json["audio_streams"][0]["bits_per_sample"], 24);
    assert_eq!(
        wav16_json["audio_streams"][0]["channel_layout_status"],
        "unknown"
    );
    assert_eq!(
        wav16_json["audio_streams"][0].get("channel_layout"),
        Some(&Value::Null)
    );
}

#[test]
fn measured_properties_reach_artifact_manifest() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 24);
    let output = dir.path().join("out.flac");
    let manifest = dir.path().join("manifest.json");

    let manifest_json =
        transcode_to_manifest(&tools, &source, &output, &manifest, &["--codec", "flac"]);
    assert_eq!(manifest_json["schema_version"], "2.0");
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["status"]["type"], "success");
    assert_eq!(artifact["container"], "flac");
    assert_eq!(artifact["detected_container"], "flac");
    assert_eq!(artifact["audio_codec"], "flac");
    assert_eq!(artifact["sample_rate_hz"], 44100);
    assert_eq!(artifact["channels"], 2);
    assert_eq!(artifact["bits_per_sample"], 24);
    assert!(artifact["bitrate_kbps"].as_u64().unwrap() > 0);
    assert!(artifact["duration_ms"].as_u64().unwrap() > 0);
}

#[test]
fn bbt_generated_wma_is_inspectable_and_measured() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 16);
    let output = dir.path().join("out.wma");
    let manifest = dir.path().join("manifest.json");

    let manifest_json = transcode_to_manifest(
        &tools,
        &source,
        &output,
        &manifest,
        &[
            "--codec",
            "wma",
            "--container",
            "asf",
            "--extension",
            "wma",
            "--bitrate",
            "128",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
        ],
    );

    let facts = probe(&tools, &output);
    assert_eq!(facts["media_type"], "audio");
    assert_eq!(facts["container"], "wma");
    assert_eq!(facts["detected_container"], "asf");
    assert_eq!(facts["codec"], "wmav2");
    assert_eq!(facts["sample_rate_hz"], 44100);
    assert_eq!(facts["channels"], 2);
    assert!(facts["bits_per_sample"].is_null());
    assert!(facts["bitrate_kbps"].as_u64().unwrap() > 0);

    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["status"]["type"], "success");
    assert_eq!(artifact["container"], "wma");
    assert_eq!(artifact["detected_container"], "asf");
    assert_eq!(artifact["audio_codec"], "wmav2");
    assert_eq!(artifact["sample_rate_hz"], 44100);
    assert_eq!(artifact["channels"], 2);
    assert!(artifact["bitrate_kbps"].as_u64().unwrap() > 0);
    assert!(
        artifact.get("bits_per_sample").is_none() || artifact["bits_per_sample"].is_null(),
        "lossy WMA must not acquire an artificial bit depth"
    );
}

#[test]
fn legacy_manifest_without_measured_fields_deserializes() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 16);
    let output = dir.path().join("out.flac");
    let manifest = dir.path().join("manifest.json");

    let mut manifest_json =
        transcode_to_manifest(&tools, &source, &output, &manifest, &["--codec", "flac"]);
    assert_eq!(manifest_json["verification_contract"], "measured_v1");
    manifest_json
        .as_object_mut()
        .expect("manifest object")
        .remove("verification_contract");

    let artifact = manifest_json["artifacts"][0]
        .as_object_mut()
        .expect("artifact object");
    for field in [
        "detected_container",
        "sample_rate_hz",
        "channels",
        "bits_per_sample",
        "bitrate_kbps",
        "verification_scope",
    ] {
        artifact.remove(field);
    }

    let legacy_path = dir.path().join("legacy-manifest.json");
    fs::write(
        &legacy_path,
        serde_json::to_vec_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    let verify = tools
        .bbt()
        .args(["--json", "verify"])
        .arg(&legacy_path)
        .output()
        .expect("run bbt verify");
    assert!(
        verify.status.success(),
        "legacy manifest verify failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let results: Value = serde_json::from_slice(&verify.stdout).unwrap();
    assert_eq!(results[0]["status"]["type"], "ok");
}

#[test]
fn unknown_properties_are_not_fabricated() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    let mp3 = dir.path().join("source.mp3");
    generate_audio(&tools, "libmp3lame", &mp3);
    let aac = dir.path().join("source.m4a");
    generate_audio(&tools, "aac", &aac);
    let wma = dir.path().join("source.wma");
    generate_audio(&tools, "wmav2", &wma);
    let float_wav = dir.path().join("source.wav");
    generate_audio(&tools, "pcm_f32le", &float_wav);

    for path in [&mp3, &aac, &wma, &float_wav] {
        let facts = probe(&tools, path);
        assert!(
            facts["bits_per_sample"].is_null(),
            "{} unexpectedly reported bit depth {}",
            path.display(),
            facts["bits_per_sample"]
        );
        assert_eq!(facts["audio_streams"][0]["codec"], facts["codec"]);
        assert_eq!(facts["audio_streams"][0]["index"], 0);
        assert_eq!(facts["audio_streams"][0]["channels"], facts["channels"]);
        assert!(facts["audio_streams"][0]["sample_format"].is_string());
        assert!(facts.get("dsd").is_none());
    }
}
