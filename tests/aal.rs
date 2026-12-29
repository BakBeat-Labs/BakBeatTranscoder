// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ATRAC Advanced Lossless through the `bbt` command line.

mod common;

use std::fs;

use std::path::{Path, PathBuf};
use std::process::Output;

use common::Toolchain;

const PROFILES: [&str; 10] = [
    "aal3-132", "aalp-48", "aalp-64", "aalp-96", "aalp-128", "aalp-160", "aalp-192", "aalp-256",
    "aalp-320", "aalp-352",
];

/// `None` when media tools are absent in ordinary development mode. Strict
/// mode never reaches the skip: the helper requires every tool.
fn tools() -> Option<Toolchain> {
    let tools = Toolchain::media()?;
    if tools.atracdenc_aal.is_none() {
        eprintln!("[bbt-tests] SKIP AAL test: set BBT_ATRACDENC_AAL_PATH");
        return None;
    }
    Some(tools)
}

/// Full-scale noise plus tones, so prediction and the raw fallback both run.
fn fixture(tools: &Toolchain, path: &Path, rate: u32, channels: u8, sample_format: &str) {
    let bits = if sample_format == "s32" { 24 } else { 16 };
    let peak = (1_i32 << (bits - 1)) - 1;
    let wav = path.with_extension("wav");
    let mut seed = 1_u32;
    common::fixtures::write_pcm_wav(&wav, rate, channels, bits, rate * 37 / 100, |frame| {
        if frame < rate / 10 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            return (seed >> (32 - bits)) as i32 - peak - 1;
        }
        let phase = std::f64::consts::TAU * 997.0 * f64::from(frame) / f64::from(rate);
        (0.8 * f64::from(peak) * phase.sin()).round() as i32
    });
    let status = tools
        .ffmpeg()
        .args(["-v", "error", "-y", "-i"])
        .arg(wav)
        .args(["-c:a", "flac", "-sample_fmt", sample_format])
        .args(["-metadata", "title=fixture"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "fixture generation failed");
}

fn pcm(tools: &Toolchain, path: &Path) -> Vec<u8> {
    let output = tools
        .ffmpeg()
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:a", "-f", "s16le", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!output.stdout.is_empty());
    output.stdout
}

fn transcode(tools: &Toolchain, input: &Path, output: &Path, extra: &[&str]) -> Output {
    let dir = output.parent().unwrap();
    tools
        .bbt()
        .arg("transcode")
        .arg(input)
        .args(extra)
        .arg("--output")
        .arg(dir)
        .arg("--output-file")
        .arg(output)
        .arg("--manifest")
        .arg(output.with_extension("manifest.json"))
        .output()
        .unwrap()
}

fn succeed(output: Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn probe(tools: &Toolchain, path: &Path) -> serde_json::Value {
    let output = tools
        .bbt()
        .args(["probe", "--json"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn source(tools: &Toolchain, dir: &Path) -> PathBuf {
    let path = dir.join("source.flac");
    fixture(tools, &path, 44_100, 2, "s16");
    path
}

#[test]
fn all_profiles_round_trip_bit_exactly() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = source(&tools, dir.path());
    let expected = pcm(&tools, &source);

    for profile in PROFILES {
        let codec = profile.split('-').next().unwrap();
        let aal = dir.path().join(format!("{profile}.oma"));
        succeed(transcode(
            &tools,
            &source,
            &aal,
            &["--codec", codec, "--audio-profile", profile],
        ));

        let facts = probe(&tools, &aal);
        assert_eq!(facts["codec"], codec);
        assert_eq!(facts["profile"], profile);
        assert_eq!(facts["detected_container"], "oma");
        assert_eq!(facts["sample_rate_hz"], 44_100);
        assert_eq!(facts["bits_per_sample"], 16);
        assert_eq!(facts["n_frames"], expected.len() / 4);

        assert_eq!(facts["channel_layout"], "stereo");
        let stream = &facts["audio_streams"][0];
        assert_eq!(stream["profile"], profile);
        assert_eq!(stream["index"], 0);
        assert_eq!(stream["channel_layout"], "stereo");
        assert_eq!(stream["duration_secs"], facts["duration_secs"]);
        assert_eq!(
            stream["audio_bitrates"]["nominal_core"],
            facts["audio_bitrates"]["nominal_core"]
        );

        if profile == "aal3-132" {
            // EA3 permits an ID3-style tag before the unchanged audio header.
            let mut tag = id3::Tag::new();
            id3::TagLike::set_title(&mut tag, "AAL inspection fixture");
            let mut bytes = Vec::new();
            tag.write_to(&mut bytes, id3::Version::Id3v23).unwrap();
            bytes[..3].copy_from_slice(b"ea3");
            bytes.extend(fs::read(&aal).unwrap());
            let tagged = dir.path().join("tagged.oma");
            fs::write(&tagged, bytes).unwrap();
            let facts = probe(&tools, &tagged);
            assert_eq!(facts["codec"], "aal3");
            assert_eq!(facts["tags"]["title"], "AAL inspection fixture");
        }

        let wav = dir.path().join(format!("{profile}.wav"));
        succeed(transcode(&tools, &aal, &wav, &["--codec", "wav"]));
        assert!(pcm(&tools, &wav) == expected, "{profile} is not bit-exact");

        succeed(
            tools
                .bbt()
                .arg("verify")
                .arg(aal.with_extension("manifest.json"))
                .output()
                .unwrap(),
        );
    }
}

#[test]
fn aal_sources_decode_natively_to_other_codecs() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = source(&tools, dir.path());
    let aal = dir.path().join("track.oma");
    succeed(transcode(&tools, &source, &aal, &["--codec", "aalp"]));

    for (codec, name) in [("flac", "back.flac"), ("alac", "back.m4a")] {
        let out = dir.path().join(name);
        let container = out.extension().unwrap().to_str().unwrap();
        succeed(transcode(
            &tools,
            &aal,
            &out,
            &["--codec", codec, "--container", container],
        ));
        assert!(pcm(&tools, &out) == pcm(&tools, &source), "{codec}");
    }
}

#[test]
fn bitrate_selects_the_core_and_bad_requests_fail() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = source(&tools, dir.path());

    let aal = dir.path().join("by-rate.oma");
    succeed(transcode(
        &tools,
        &source,
        &aal,
        &["--codec", "aalp", "--bitrate", "128"],
    ));
    assert_eq!(probe(&tools, &aal)["profile"], "aalp-128");

    for extra in [
        &["--codec", "aalp", "--bitrate", "100"][..],
        &["--codec", "aal3", "--audio-profile", "aalp-352"],
        &["--codec", "aalp", "--container", "flac"],
    ] {
        let out = dir.path().join("bad.oma");
        assert!(!transcode(&tools, &source, &out, extra).status.success());
        assert!(!out.exists());
    }
}

#[test]
fn never_reduces_a_source_without_being_asked() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let deep = dir.path().join("deep.flac");
    fixture(&tools, &deep, 48_000, 1, "s32");
    let out = dir.path().join("out.oma");

    for extra in [
        &["--codec", "aalp"][..],
        &["--codec", "aalp", "--sample-rate", "44100"],
        &[
            "--codec",
            "aalp",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
        ],
    ] {
        assert!(!transcode(&tools, &deep, &out, extra).status.success());
        assert!(!out.exists());
    }
    succeed(transcode(
        &tools,
        &deep,
        &out,
        &[
            "--codec",
            "aalp",
            "--sample-rate",
            "44100",
            "--channels",
            "2",
            "--bit-depth",
            "16",
        ],
    ));
}

#[test]
fn damaged_aal_is_rejected_and_capabilities_are_reported() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = source(&tools, dir.path());
    let aal = dir.path().join("track.oma");
    succeed(transcode(&tools, &source, &aal, &["--codec", "aal3"]));

    let bytes = std::fs::read(&aal).unwrap();
    std::fs::write(&aal, &bytes[..bytes.len() - 100]).unwrap();
    let probed = tools.bbt().arg("probe").arg(&aal).output().unwrap();
    assert!(!probed.status.success());
    let verified = tools
        .bbt()
        .arg("verify")
        .arg(aal.with_extension("manifest.json"))
        .output()
        .unwrap();
    assert!(!verified.status.success());

    let check = tools.bbt().args(["check", "--json"]).output().unwrap();
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    let aal = &report["atracdenc_aal"];
    assert_eq!(aal["version"], "0.5.0");
    assert_eq!(aal["encode"], true);
    assert_eq!(aal["decode"], true);
    assert_eq!(aal["profiles"], serde_json::json!(PROFILES));
}
