// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Explicit audio bit-depth preparation and persistence.

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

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

fn generate_alac(
    tools: &Toolchain,
    path: &Path,
    sample_rate: u32,
    duration: &str,
    bits: u32,
    channels: u8,
) {
    let sample_fmt = if bits == 24 { "s32p" } else { "s16p" };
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
            "alac",
        ])
        .arg(path)
        .status()
        .expect("generate alac");
    assert!(status.success(), "ffmpeg alac generation failed");
}

fn run_transcode(
    tools: &Toolchain,
    input: &Path,
    output_dir: &Path,
    output_file: &Path,
    manifest: &Path,
    args: &[&str],
    no_skip: bool,
) -> Output {
    let mut command = tools.bbt();
    command
        .args(["transcode", "--json"])
        .arg(input)
        .args(args)
        .arg("--output")
        .arg(output_dir)
        .arg("--output-file")
        .arg(output_file)
        .arg("--manifest")
        .arg(manifest);
    if no_skip {
        command.arg("--no-skip");
    }
    command.output().expect("run bbt transcode")
}

fn transcode_manifest(
    tools: &Toolchain,
    input: &Path,
    output_dir: &Path,
    output_file: &Path,
    manifest: &Path,
    args: &[&str],
) -> Value {
    let output = run_transcode(tools, input, output_dir, output_file, manifest, args, true);
    assert!(
        output.status.success(),
        "transcode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&fs::read(manifest).expect("read manifest")).expect("manifest JSON")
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

fn verify(tools: &Toolchain, manifest: &Path) -> (i32, Value) {
    let output = tools
        .bbt()
        .args(["--json", "verify"])
        .arg(manifest)
        .output()
        .expect("run bbt verify");
    (
        output.status.code().unwrap_or(-1),
        serde_json::from_slice(&output.stdout).expect("verify JSON"),
    )
}

fn assert_depth(tools: &Toolchain, path: &Path, bits: u32, sample_rate: u32, channels: u8) {
    let facts = probe(tools, path);
    assert_eq!(facts["bits_per_sample"], bits, "probe: {facts}");
    assert_eq!(facts["sample_rate_hz"], sample_rate);
    assert_eq!(facts["channels"], channels);
}

#[test]
fn default_behavior_preserves_source_precision() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let flac16 = dir.path().join("source16.flac");
    generate_flac(&tools, &flac16, 44100, "2", 16, 2);
    let flac24 = dir.path().join("source24.flac");
    generate_flac(&tools, &flac24, 44100, "2", 24, 2);
    let flac24_96 = dir.path().join("source24-96k.flac");
    generate_flac(&tools, &flac24_96, 96000, "2", 24, 2);
    let alac16 = dir.path().join("source16.m4a");
    generate_alac(&tools, &alac16, 44100, "2", 16, 2);

    let cases: &[(&str, &Path, &str, &[&str], u32, u32, u8)] = &[
        (
            "flac16",
            &flac16,
            "out16.flac",
            &["--codec", "flac"],
            16,
            44100,
            2,
        ),
        (
            "flac24",
            &flac24,
            "out24.flac",
            &["--codec", "flac"],
            24,
            44100,
            2,
        ),
        (
            "alac16-to-flac",
            &alac16,
            "from-alac.flac",
            &["--codec", "flac"],
            16,
            44100,
            2,
        ),
        (
            "flac24-to-alac",
            &flac24,
            "to-alac.m4a",
            &[
                "--codec",
                "alac",
                "--container",
                "m4a",
                "--extension",
                "m4a",
            ],
            24,
            44100,
            2,
        ),
        (
            "resampled",
            &flac24_96,
            "resampled.flac",
            &["--codec", "flac", "--sample-rate", "48000"],
            24,
            48000,
            2,
        ),
        (
            "channel-converted",
            &flac24,
            "mono.flac",
            &["--codec", "flac", "--channels", "1"],
            24,
            44100,
            1,
        ),
    ];

    for (name, input, file_name, args, bits, rate, channels) in cases {
        let output = dir.path().join(file_name);
        let manifest = dir.path().join(format!("{name}.json"));
        transcode_manifest(&tools, input, dir.path(), &output, &manifest, args);
        assert_depth(&tools, &output, *bits, *rate, *channels);
    }
}

#[test]
fn explicit_depths_produce_measured_output() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source24 = dir.path().join("source24.flac");
    generate_flac(&tools, &source24, 44100, "2", 24, 2);
    let source16 = dir.path().join("source16.flac");
    generate_flac(&tools, &source16, 44100, "2", 16, 2);
    let source24_96 = dir.path().join("source24-96k.flac");
    generate_flac(&tools, &source24_96, 96000, "2", 24, 2);

    let cases: &[(&str, &Path, &str, &[&str], u32, u32, u8)] = &[
        (
            "24-to-16-flac",
            &source24,
            "out16.flac",
            &["--codec", "flac", "--bit-depth", "16"],
            16,
            44100,
            2,
        ),
        (
            "24-to-16-alac",
            &source24,
            "out16.m4a",
            &[
                "--codec",
                "alac",
                "--container",
                "m4a",
                "--extension",
                "m4a",
                "--bit-depth",
                "16",
            ],
            16,
            44100,
            2,
        ),
        (
            "16-to-24-flac",
            &source16,
            "up24.flac",
            &["--codec", "flac", "--bit-depth", "24"],
            24,
            44100,
            2,
        ),
        (
            "16-to-24-alac",
            &source16,
            "up24.m4a",
            &[
                "--codec",
                "alac",
                "--container",
                "m4a",
                "--extension",
                "m4a",
                "--bit-depth",
                "24",
            ],
            24,
            44100,
            2,
        ),
        (
            "pcm16",
            &source24,
            "pcm16.wav",
            &[
                "--codec",
                "pcm_s16le",
                "--container",
                "wav",
                "--extension",
                "wav",
                "--bit-depth",
                "16",
            ],
            16,
            44100,
            2,
        ),
        (
            "pcm24",
            &source24,
            "pcm24.wav",
            &[
                "--codec",
                "pcm_s24le",
                "--container",
                "wav",
                "--extension",
                "wav",
                "--bit-depth",
                "24",
            ],
            24,
            44100,
            2,
        ),
        (
            "pcm32",
            &source24,
            "pcm32.wav",
            &[
                "--codec",
                "pcm_s32le",
                "--container",
                "wav",
                "--extension",
                "wav",
                "--bit-depth",
                "32",
            ],
            32,
            44100,
            2,
        ),
        (
            "wav-alias",
            &source24,
            "wav16.wav",
            &[
                "--codec",
                "wav",
                "--container",
                "wav",
                "--extension",
                "wav",
                "--bit-depth",
                "16",
            ],
            16,
            44100,
            2,
        ),
        (
            "combined",
            &source24_96,
            "combined.flac",
            &[
                "--codec",
                "flac",
                "--sample-rate",
                "48000",
                "--channels",
                "1",
                "--bit-depth",
                "16",
            ],
            16,
            48000,
            1,
        ),
    ];

    for (name, input, file_name, args, bits, rate, channels) in cases {
        let output = dir.path().join(file_name);
        let manifest = dir.path().join(format!("{name}.json"));
        let manifest_json = transcode_manifest(&tools, input, dir.path(), &output, &manifest, args);
        assert_depth(&tools, &output, *bits, *rate, *channels);
        assert_eq!(manifest_json["artifacts"][0]["bits_per_sample"], *bits);
        assert_eq!(
            manifest_json["graph"]["nodes"][0]["params"]["audio_bit_depth"],
            *bits
        );
    }
}

#[test]
fn skip_eligibility_and_unsupported_combinations() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source16 = dir.path().join("source16.flac");
    generate_flac(&tools, &source16, 44100, "2", 16, 2);
    let source24 = dir.path().join("source24.flac");
    generate_flac(&tools, &source24, 44100, "2", 24, 2);

    let skipped = run_transcode(
        &tools,
        &source16,
        dir.path(),
        &dir.path().join("skip.flac"),
        &dir.path().join("skip.json"),
        &["--codec", "flac", "--bit-depth", "16"],
        false,
    );
    assert!(skipped.status.success());
    let complete = String::from_utf8_lossy(&skipped.stdout)
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .expect("complete event");
    assert_eq!(complete["type"], "complete");
    assert_eq!(complete["skipped"], 1);
    assert_eq!(complete["success"], 0);

    let prepared = run_transcode(
        &tools,
        &source24,
        dir.path(),
        &dir.path().join("prepared.flac"),
        &dir.path().join("prepared.json"),
        &["--codec", "flac", "--bit-depth", "16"],
        false,
    );
    assert!(prepared.status.success());
    let complete = String::from_utf8_lossy(&prepared.stdout)
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .expect("complete event");
    assert_eq!(complete["skipped"].as_u64().unwrap_or(0), 0);
    assert_eq!(complete["success"], 1);
    assert_depth(&tools, &dir.path().join("prepared.flac"), 16, 44100, 2);

    let rejected: &[(&str, &[&str], &str)] = &[
        (
            "mp3",
            &["--codec", "mp3", "--bit-depth", "16"],
            "does not support",
        ),
        (
            "aac",
            &["--codec", "aac", "--bit-depth", "16"],
            "does not support",
        ),
        (
            "wma",
            &["--codec", "wma", "--bit-depth", "16"],
            "does not support",
        ),
        (
            "atrac",
            &["--codec", "atrac3", "--bit-depth", "16"],
            "does not support",
        ),
        (
            "float-pcm",
            &["--codec", "pcm_f32le", "--bit-depth", "16"],
            "floating-point PCM",
        ),
        (
            "flac-32",
            &["--codec", "flac", "--bit-depth", "32"],
            "32-bit",
        ),
        (
            "alac-32",
            &["--codec", "alac", "--bit-depth", "32"],
            "32-bit",
        ),
        (
            "pcm16-contradiction",
            &[
                "--codec",
                "pcm_s16le",
                "--container",
                "wav",
                "--bit-depth",
                "24",
            ],
            "contradictory",
        ),
        (
            "pcm24-contradiction",
            &[
                "--codec",
                "pcm_s24le",
                "--container",
                "wav",
                "--bit-depth",
                "16",
            ],
            "contradictory",
        ),
        (
            "wav-alias-contradiction",
            &["--codec", "wav", "--container", "wav", "--bit-depth", "24"],
            "only supports --bit-depth 16",
        ),
    ];

    for (name, args, needle) in rejected {
        let output_file = dir.path().join(format!("rejected-{name}.out"));
        let result = run_transcode(
            &tools,
            &source16,
            dir.path(),
            &output_file,
            &dir.path().join(format!("rejected-{name}.json")),
            args,
            true,
        );
        assert_eq!(
            result.status.code(),
            Some(1),
            "{name} unexpectedly succeeded: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(needle),
            "{name} error did not contain {needle:?}: {stderr}"
        );
        assert!(!output_file.exists(), "{name} left an output artifact");
    }
}

#[test]
fn verification_and_resume_enforce_requested_depth() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source24 = dir.path().join("source24.flac");
    generate_flac(&tools, &source24, 44100, "2", 24, 2);
    let output = dir.path().join("out16.flac");
    let manifest = dir.path().join("manifest.json");
    transcode_manifest(
        &tools,
        &source24,
        dir.path(),
        &output,
        &manifest,
        &["--codec", "flac", "--bit-depth", "16"],
    );
    assert_depth(&tools, &output, 16, 44100, 2);
    let (exit, _) = verify(&tools, &manifest);
    assert_eq!(exit, 0);

    let wrong = dir.path().join("wrong24.flac");
    generate_flac(&tools, &wrong, 44100, "2", 24, 2);
    fs::copy(&wrong, &output).unwrap();
    let (exit, results) = verify(&tools, &manifest);
    assert_eq!(exit, 2);
    let status = &results[0]["status"];
    assert_eq!(status["type"], "shape_mismatch");
    assert!(
        status["detail"]
            .as_str()
            .unwrap()
            .contains("bits per sample"),
        "unexpected status: {status}"
    );

    let resumed = dir.path().join("resumed.json");
    let resume = tools
        .bbt()
        .args(["resume"])
        .arg(&manifest)
        .arg("--output-manifest")
        .arg(&resumed)
        .output()
        .expect("run resume");
    assert!(
        resume.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let resumed_json: Value = serde_json::from_slice(&fs::read(&resumed).unwrap()).unwrap();
    assert_eq!(resumed_json["artifacts"][0]["status"]["type"], "success");
    assert_depth(&tools, &output, 16, 44100, 2);

    let (exit, results) = verify(&tools, &resumed);
    assert_eq!(exit, 0, "resumed verify: {results}");
}

#[test]
fn failed_depth_validation_preserves_destination() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source24.flac");
    generate_flac(&tools, &source, 44100, "2", 24, 2);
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
            "--bit-depth",
            "16",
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

    let mut graph_json: Value = serde_json::from_slice(&fs::read(&graph).unwrap()).unwrap();
    assert_eq!(graph_json["nodes"][0]["params"]["audio_bit_depth"], 16);
    graph_json["nodes"][0]["params"]["extra"] = serde_json::json!({ "sample_fmt": "s32" });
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
    assert_eq!(fs::read(&output).unwrap(), b"existing-destination");

    let manifest_json: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["status"]["type"], "failed");
    assert!(artifact["verified_at"].is_null());
    assert!(
        artifact["status"]["error"]
            .as_str()
            .unwrap()
            .contains("bits per sample"),
        "unexpected failure: {}",
        artifact["status"]
    );
}

#[test]
fn plan_serialization_and_legacy_graph_shape() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source16.flac");
    generate_flac(&tools, &source, 44100, "2", 16, 2);

    let legacy_graph = dir.path().join("legacy-graph.json");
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
        .arg(dir.path())
        .arg("--output-file")
        .arg(dir.path().join("legacy.flac"))
        .arg("--graph-out")
        .arg(&legacy_graph)
        .output()
        .expect("run plan");
    assert!(plan.status.success());
    let legacy_json: Value = serde_json::from_slice(&fs::read(&legacy_graph).unwrap()).unwrap();
    assert!(
        legacy_json["nodes"][0]["params"]
            .get("audio_bit_depth")
            .is_none(),
        "absent bit depth must not appear in serialized graph"
    );

    let legacy_manifest = dir.path().join("legacy-manifest.json");
    let execute = tools
        .bbt()
        .args(["execute"])
        .arg(&legacy_graph)
        .arg("--manifest")
        .arg(&legacy_manifest)
        .output()
        .expect("run legacy execute");
    assert!(execute.status.success());
    assert!(
        !String::from_utf8_lossy(&execute.stderr).contains("graph hash mismatch"),
        "legacy graph identity changed: {}",
        String::from_utf8_lossy(&execute.stderr)
    );
    assert_depth(&tools, &dir.path().join("legacy.flac"), 16, 48000, 2);

    let depth_graph = dir.path().join("depth-graph.json");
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
            "--bit-depth",
            "16",
        ])
        .arg("--output")
        .arg(dir.path())
        .arg("--output-file")
        .arg(dir.path().join("depth.flac"))
        .arg("--graph-out")
        .arg(&depth_graph)
        .output()
        .expect("run depth plan");
    assert!(plan.status.success());
    let depth_json: Value = serde_json::from_slice(&fs::read(&depth_graph).unwrap()).unwrap();
    assert_eq!(depth_json["nodes"][0]["params"]["audio_bit_depth"], 16);
    assert_ne!(depth_json["graph_hash"], legacy_json["graph_hash"]);

    let depth_manifest = dir.path().join("depth-manifest.json");
    let execute = tools
        .bbt()
        .args(["execute"])
        .arg(&depth_graph)
        .arg("--manifest")
        .arg(&depth_manifest)
        .output()
        .expect("run depth execute");
    assert!(execute.status.success());
    assert_depth(&tools, &dir.path().join("depth.flac"), 16, 48000, 2);
    let depth_manifest_json: Value =
        serde_json::from_slice(&fs::read(&depth_manifest).unwrap()).unwrap();
    assert_eq!(
        depth_manifest_json["graph"]["nodes"][0]["params"]["audio_bit_depth"],
        16
    );
    assert_eq!(depth_manifest_json["artifacts"][0]["bits_per_sample"], 16);
}
