// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ATRAC3plus encoding and ATRAC input limits through bbt and the selected atracdenc.

mod common;

use std::path::Path;
use std::process::Output;

use common::Toolchain;

fn bbt(tools: &Toolchain, dir: &Path, args: &[&str]) -> Output {
    tools.bbt().current_dir(dir).args(args).output().unwrap()
}

fn tone(tools: &Toolchain, dir: &Path, name: &str, rate: u32, channels: u8) {
    let status = tools
        .ffmpeg()
        .current_dir(dir)
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:sample_rate={rate}:duration=2"))
        .args(["-ac", &channels.to_string(), name])
        .status()
        .unwrap();
    assert!(status.success());
}

/// The toolchain, when its atracdenc offers ATRAC3plus. Strict distribution
/// validation requires it instead of skipping.
fn atrac3plus_tools() -> Option<Toolchain> {
    let tools = Toolchain::media()?;
    let offered = tools.atracdenc.as_ref().is_some_and(|path| {
        let help = std::process::Command::new(path)
            .arg("--help")
            .output()
            .unwrap();
        [help.stdout, help.stderr]
            .iter()
            .any(|text| String::from_utf8_lossy(text).contains("atrac3plus"))
    });
    if !offered {
        assert!(
            !tools.strict,
            "selected atracdenc does not offer atrac3plus"
        );
        eprintln!("[bbt-tests] SKIP media test: no atracdenc with atrac3plus");
        return None;
    }
    Some(tools)
}

#[test]
fn atrac3p_transcodes_to_oma() {
    let Some(tools) = atrac3plus_tools() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let check = bbt(&tools, dir, &["check"]);
    assert!(String::from_utf8_lossy(&check.stdout).contains("atrac1, atrac3, atrac3p"));

    for (channels, name) in [(1, "mono"), (2, "stereo")] {
        tone(&tools, dir, &format!("{name}.wav"), 44_100, channels);
        let output = bbt(
            &tools,
            dir,
            &[
                "transcode",
                &format!("{name}.wav"),
                "--output",
                name,
                "--codec",
                "atrac3p",
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );

        let probe = tools
            .ffprobe()
            .current_dir(dir)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,sample_rate,channels",
            ])
            .args(["-of", "csv=p=0", &format!("{name}/{name}.oma")])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&probe.stdout).trim(),
            format!("atrac3p,44100,{channels}")
        );
    }
}

#[test]
fn atrac3p_rejects_unsupported_requests_at_plan_time() {
    let Some(tools) = atrac3plus_tools() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    tone(&tools, dir, "48k.wav", 48_000, 2);
    tone(&tools, dir, "ok.wav", 44_100, 2);

    for (input, extra, expected) in [
        ("48k.wav", &[][..], "44100 Hz only"),
        (
            "ok.wav",
            &["--extension", "atrac3p"][..],
            "requires --container oma",
        ),
    ] {
        let mut args = vec!["plan", input, "--output", "out", "--codec", "atrac3p"];
        args.extend(["--graph-out", "g.json"]);
        args.extend(extra);
        let output = bbt(&tools, dir, &args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
        assert!(!dir.join("g.json").exists());
    }
}

#[test]
fn atrac1_and_atrac3_require_44100_hz_at_plan_time() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    if tools.atracdenc.is_none() {
        eprintln!("[bbt-tests] SKIP media test: no atracdenc");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    tone(&tools, dir, "48k.wav", 48_000, 2);

    for codec in ["atrac1", "atrac3"] {
        let mut args = vec!["plan", "48k.wav", "--output", "out", "--codec", codec];
        args.extend(["--graph-out", "g.json"]);
        let output = bbt(&tools, dir, &args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("44100 Hz only"));
        assert!(!dir.join("g.json").exists());

        // Asking for the resample makes the same source encodable.
        let output = bbt(
            &tools,
            dir,
            &[
                "transcode",
                "48k.wav",
                "--output",
                codec,
                "--codec",
                codec,
                "--sample-rate",
                "44100",
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
