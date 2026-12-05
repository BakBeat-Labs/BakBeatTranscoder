// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Artifact verification contract and publication regression tests.

mod common;

use std::fs;
use std::path::Path;

use serde_json::Value;

use common::Toolchain;

fn generate_flac(
    tools: &Toolchain,
    path: &Path,
    sample_rate: u32,
    duration: &str,
    bits: u32,
    channels: u8,
) {
    let sample_fmt = if bits == 24 { "s32" } else { "s16" };
    let status = tools
        .ffmpeg()
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:sample_rate={sample_rate}:duration={duration}"),
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            &channels.to_string(),
            "-sample_fmt",
            sample_fmt,
            "-bits_per_raw_sample",
            &bits.to_string(),
            "-c:a",
            "flac",
        ])
        .arg(path)
        .status()
        .expect("generate flac");
    assert!(status.success(), "ffmpeg flac generation failed");
}

fn generate_audio(tools: &Toolchain, codec: &str, path: &Path) {
    let status = tools
        .ffmpeg()
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100:duration=2",
            "-ar",
            "44100",
            "-ac",
            "2",
            "-c:a",
            codec,
            "-b:a",
            "128k",
        ])
        .arg(path)
        .status()
        .expect("generate audio");
    assert!(status.success(), "ffmpeg {codec} generation failed");
}

fn transcode(
    tools: &Toolchain,
    input: &Path,
    output_dir: &Path,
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

fn assert_verify_status(
    tools: &Toolchain,
    manifest: &Path,
    expected_exit: i32,
    expected_type: &str,
) -> Value {
    let (exit, results) = verify(tools, manifest);
    assert_eq!(
        exit, expected_exit,
        "unexpected verify exit; results: {results}"
    );
    let status = results[0]["status"].clone();
    assert_eq!(status["type"], expected_type, "status: {status}");
    status
}

fn assert_verify_ok(tools: &Toolchain, manifest: &Path) {
    assert_verify_status(tools, manifest, 0, "ok");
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
        "probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("probe JSON")
}

#[test]
fn misleading_container_and_codec_are_rejected() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);
    let mp3 = dir.path().join("fixture.mp3");
    generate_audio(&tools, "libmp3lame", &mp3);
    let aac = dir.path().join("fixture-aac.m4a");
    generate_audio(&tools, "aac", &aac);

    let flac = dir.path().join("expected.flac");
    let flac_manifest = dir.path().join("flac-manifest.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &flac,
        &flac_manifest,
        &["--codec", "flac"],
    );
    assert_verify_ok(&tools, &flac_manifest);
    fs::copy(&mp3, &flac).unwrap();
    let status = assert_verify_status(&tools, &flac_manifest, 2, "shape_mismatch");
    assert!(
        status["detail"].as_str().unwrap().contains("container"),
        "unexpected detail: {status}"
    );

    let alac = dir.path().join("expected.m4a");
    let alac_manifest = dir.path().join("alac-manifest.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &alac,
        &alac_manifest,
        &[
            "--codec",
            "alac",
            "--container",
            "m4a",
            "--extension",
            "m4a",
        ],
    );
    assert_verify_ok(&tools, &alac_manifest);
    fs::copy(&aac, &alac).unwrap();
    let status = assert_verify_status(&tools, &alac_manifest, 2, "shape_mismatch");
    assert!(
        status["detail"].as_str().unwrap().contains("audio codec"),
        "unexpected detail: {status}"
    );

    let aac_target = dir.path().join("expected-aac.m4a");
    let aac_manifest = dir.path().join("aac-manifest.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &aac_target,
        &aac_manifest,
        &["--codec", "aac", "--container", "m4a", "--extension", "m4a"],
    );
    assert_verify_ok(&tools, &aac_manifest);
    fs::copy(&mp3, &aac_target).unwrap();
    assert_verify_status(&tools, &aac_manifest, 2, "shape_mismatch");
}

#[test]
fn wrong_sample_rate_channels_and_duration_are_rejected() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "10", 16, 2);
    let output = dir.path().join("expected.flac");
    let manifest = dir.path().join("manifest.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &output,
        &manifest,
        &[
            "--codec",
            "flac",
            "--sample-rate",
            "48000",
            "--channels",
            "2",
        ],
    );
    assert_verify_ok(&tools, &manifest);
    let base = dir.path().join("base.flac");
    fs::copy(&output, &base).unwrap();

    let wrong_rate = dir.path().join("wrong-rate.flac");
    generate_flac(&tools, &wrong_rate, 44100, "10", 16, 2);
    fs::copy(&wrong_rate, &output).unwrap();
    let status = assert_verify_status(&tools, &manifest, 2, "shape_mismatch");
    assert!(
        status["detail"].as_str().unwrap().contains("sample rate"),
        "unexpected detail: {status}"
    );

    fs::copy(&base, &output).unwrap();
    let wrong_channels = dir.path().join("wrong-channels.flac");
    generate_flac(&tools, &wrong_channels, 48000, "10", 16, 1);
    fs::copy(&wrong_channels, &output).unwrap();
    let status = assert_verify_status(&tools, &manifest, 2, "shape_mismatch");
    assert!(
        status["detail"].as_str().unwrap().contains("channels"),
        "unexpected detail: {status}"
    );

    fs::copy(&base, &output).unwrap();
    let short = dir.path().join("short.flac");
    generate_flac(&tools, &short, 48000, "2", 16, 2);
    fs::copy(&short, &output).unwrap();
    assert_verify_status(&tools, &manifest, 2, "duration_mismatch");
}

#[test]
fn valid_aliases_verify_against_measured_artifacts() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);

    let cases: &[(&str, &str, &[&str])] = &[
        ("flac", "out.flac", &["--codec", "flac"]),
        (
            "alac",
            "out-alac.m4a",
            &[
                "--codec",
                "alac",
                "--container",
                "m4a",
                "--extension",
                "m4a",
            ],
        ),
        (
            "aac",
            "out-aac.m4a",
            &["--codec", "aac", "--container", "m4a", "--extension", "m4a"],
        ),
        (
            "wma",
            "out.wma",
            &[
                "--codec",
                "wma",
                "--container",
                "asf",
                "--extension",
                "wma",
                "--bitrate",
                "128",
            ],
        ),
        (
            "pcm16",
            "out-pcm16.wav",
            &[
                "--codec",
                "pcm_s16le",
                "--container",
                "wav",
                "--extension",
                "wav",
            ],
        ),
        (
            "pcm24",
            "out-pcm24.wav",
            &[
                "--codec",
                "pcm_s24le",
                "--container",
                "wav",
                "--extension",
                "wav",
            ],
        ),
        (
            "wav-alias",
            "out-wav.wav",
            &["--codec", "wav", "--container", "wav", "--extension", "wav"],
        ),
        (
            "zero-priming-m4b",
            "out.m4b",
            &[
                "--codec",
                "aac",
                "--container",
                "ipod",
                "--extension",
                "m4b",
                "--bitrate",
                "128",
                "--sample-rate",
                "44100",
                "--channels",
                "2",
                "--cbr",
                "--audio-only",
                "--movflags",
                "+faststart",
                "--stop-on-error",
            ],
        ),
    ];

    for (name, file_name, args) in cases {
        let output = dir.path().join(file_name);
        let manifest = dir.path().join(format!("{name}.json"));
        let manifest_json = transcode(&tools, &source, dir.path(), &output, &manifest, args);
        assert!(
            manifest_json["artifacts"][0]["verified_at"].is_string(),
            "{name} was not marked verified after successful validation"
        );
        assert_verify_ok(&tools, &manifest);
    }
}

#[test]
fn zero_priming_mismatch_is_rejected() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);
    let output = dir.path().join("book.m4b");
    let manifest = dir.path().join("manifest.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &output,
        &manifest,
        &[
            "--codec",
            "aac",
            "--container",
            "ipod",
            "--extension",
            "m4b",
            "--bitrate",
            "128",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
            "--cbr",
            "--audio-only",
            "--movflags",
            "+faststart",
            "--stop-on-error",
        ],
    );
    assert_verify_ok(&tools, &manifest);

    let primed = dir.path().join("primed.m4b");
    let status = tools
        .ffmpeg()
        .args(["-v", "error", "-y", "-i"])
        .arg(&source)
        .args([
            "-c:a",
            "aac",
            "-profile:a",
            "aac_low",
            "-b:a",
            "128k",
            "-ar",
            "44100",
            "-ac",
            "2",
            "-vn",
            "-f",
            "ipod",
        ])
        .arg(&primed)
        .status()
        .expect("generate primed m4b");
    assert!(status.success());
    fs::copy(&primed, &output).unwrap();
    let status = assert_verify_status(&tools, &manifest, 2, "shape_mismatch");
    assert!(
        status["detail"].as_str().unwrap().contains("priming"),
        "unexpected detail: {status}"
    );
}

#[test]
fn legacy_contract_is_weaker_than_measured_contract() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "10", 16, 2);
    let output = dir.path().join("expected.flac");
    let manifest = dir.path().join("manifest.json");
    let mut manifest_json = transcode(
        &tools,
        &source,
        dir.path(),
        &output,
        &manifest,
        &[
            "--codec",
            "flac",
            "--sample-rate",
            "48000",
            "--channels",
            "2",
        ],
    );
    assert_eq!(manifest_json["verification_contract"], "measured_v1");
    assert_eq!(manifest_json["artifacts"][0]["verification_scope"], "full");

    let wrong = dir.path().join("wrong.flac");
    generate_flac(&tools, &wrong, 44100, "10", 16, 2);
    fs::copy(&wrong, &output).unwrap();
    assert_verify_status(&tools, &manifest, 2, "shape_mismatch");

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
    let legacy = dir.path().join("legacy.json");
    fs::write(&legacy, serde_json::to_vec_pretty(&manifest_json).unwrap()).unwrap();
    assert_verify_ok(&tools, &legacy);
}

#[test]
fn carried_forward_is_validated_and_counts_as_success() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "10", 16, 2);
    let output = dir.path().join("expected.flac");
    let manifest1 = dir.path().join("manifest1.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &output,
        &manifest1,
        &[
            "--codec",
            "flac",
            "--sample-rate",
            "48000",
            "--channels",
            "2",
        ],
    );
    let base = dir.path().join("base.flac");
    fs::copy(&output, &base).unwrap();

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
    assert_verify_status(&tools, &manifest2, 0, "carried_forward");

    fs::remove_file(&output).unwrap();
    assert_verify_status(&tools, &manifest2, 2, "missing");

    fs::copy(&base, &output).unwrap();
    let wrong = dir.path().join("wrong.flac");
    generate_flac(&tools, &wrong, 44100, "10", 16, 2);
    fs::copy(&wrong, &output).unwrap();
    let status = assert_verify_status(&tools, &manifest2, 2, "shape_mismatch");
    assert!(
        status["detail"].as_str().unwrap().contains("sample rate"),
        "unexpected detail: {status}"
    );

    let manifest3 = dir.path().join("manifest3.json");
    let resume = tools
        .bbt()
        .args(["resume"])
        .arg(&manifest1)
        .arg("--output-manifest")
        .arg(&manifest3)
        .output()
        .expect("run resume");
    assert!(resume.status.success());
    let resumed: Value = serde_json::from_slice(&fs::read(&manifest3).unwrap()).unwrap();
    assert_eq!(resumed["artifacts"][0]["status"]["type"], "success");
    assert_eq!(probe(&tools, &output)["sample_rate_hz"], 48000);
}

#[test]
fn failed_validation_does_not_publish_or_replace_destination() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);
    let output_dir = dir.path().join("out");
    fs::create_dir_all(&output_dir).unwrap();
    let output = output_dir.join("result.flac");
    let graph = dir.path().join("graph.json");
    let manifest = dir.path().join("manifest.json");

    let plan = tools
        .bbt()
        .args(["plan"])
        .arg(&source)
        .args([
            "--codec",
            "flac",
            "--sample-rate",
            "48000",
            "--channels",
            "2",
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
    graph_json["nodes"][0]["params"]["extra"] = serde_json::json!({ "ar": "22050" });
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
    assert_eq!(manifest_json["verification_contract"], "measured_v1");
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
fn missing_empty_and_malformed_artifacts_are_reported() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);
    let output = dir.path().join("out.flac");
    let manifest = dir.path().join("manifest.json");
    transcode(
        &tools,
        &source,
        dir.path(),
        &output,
        &manifest,
        &["--codec", "flac"],
    );
    assert_verify_ok(&tools, &manifest);

    fs::remove_file(&output).unwrap();
    assert_verify_status(&tools, &manifest, 2, "missing");
    fs::write(&output, []).unwrap();
    assert_verify_status(&tools, &manifest, 2, "empty");
    fs::write(&output, b"not media").unwrap();
    assert_verify_status(&tools, &manifest, 2, "unreadable");
}

#[test]
fn lossy_and_float_measurements_are_not_required_to_be_integer() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);

    let cases: &[(&str, &str, &[&str])] = &[
        (
            "mp3",
            "out.mp3",
            &[
                "--codec",
                "mp3",
                "--bitrate",
                "128",
                "--sample-rate",
                "44100",
            ],
        ),
        (
            "wma",
            "out.wma",
            &[
                "--codec",
                "wma",
                "--container",
                "asf",
                "--extension",
                "wma",
                "--bitrate",
                "128",
            ],
        ),
        (
            "float-wav",
            "out.wav",
            &[
                "--codec",
                "pcm_f32le",
                "--container",
                "wav",
                "--extension",
                "wav",
            ],
        ),
    ];

    for (name, file_name, args) in cases {
        let output = dir.path().join(file_name);
        let manifest = dir.path().join(format!("{name}.json"));
        let manifest_json = transcode(&tools, &source, dir.path(), &output, &manifest, args);
        assert_verify_ok(&tools, &manifest);
        assert!(
            manifest_json["artifacts"][0]
                .get("bits_per_sample")
                .is_none(),
            "{name} acquired an artificial bit depth"
        );
    }
}
