// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use std::path::Path;

use common::{fixtures::write_pcm_wav, Toolchain};
use serde_json::Value;

fn analyze(tools: &Toolchain, path: &Path, staged: Option<&Path>) -> Value {
    let mut command = match staged {
        Some(directory) => tools.staged_bbt(directory),
        None => tools.bbt(),
    };
    command.arg("analyze-audio");
    let output = command.arg("--").arg(path).output().expect("run bbt");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("single evidence object")
}

#[test]
fn measures_exact_padding_without_inventing_other_findings() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    for (name, low_bit) in [("padded", 0), ("occupied", 1)] {
        let wav = dir.path().join(format!("{name}.wav"));
        write_pcm_wav(&wav, 44_100, 2, 24, 8192, |frame| {
            (((frame as i32 * 125_829) % 65_536 - 32_768) << 8) | low_bit
        });
        let result = analyze(&tools, &wav, None);
        assert_eq!(result["pcm"]["frames"], 8192, "{result}");
        assert_eq!(result["pcm"]["channels"], 2);
        assert_eq!(result["pcm"]["sample_rate_hz"], 44_100);
        assert_eq!(result["source"]["integer_bits"], 24);
        assert_eq!(
            result["prior_lossy_encoding"]["reason"],
            "lossprint_missing_from_installation"
        );
        assert_eq!(result["restricted_bandwidth"]["status"], "unavailable");
        let depth = &result["expanded_pcm_bit_depth"];
        assert_eq!(
            depth["status"],
            if low_bit == 0 {
                "evidence_detected"
            } else {
                "no_evidence_detected"
            },
            "{result}"
        );
        assert_eq!(
            depth["evidence"]["exact_effective_bits"],
            if low_bit == 0 { 16 } else { 24 }
        );
    }
}

#[test]
fn preserves_low_bits_in_32_bit_pcm() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("full-width.wav");
    write_pcm_wav(&wav, 96_000, 1, 32, 8192, |frame| {
        // The least significant bit differs between samples whose normalized
        // f32 representations are identical.
        0x4000_0000 | (frame % 2) as i32
    });
    let result = analyze(&tools, &wav, None);
    assert_eq!(result["source"]["integer_bits"], 32, "{result}");
    assert_eq!(result["pcm"]["codec"], "pcm_s32le");
    assert_eq!(
        result["expanded_pcm_bit_depth"]["evidence"]["exact_effective_bits"],
        32
    );
    assert_eq!(
        result["expanded_pcm_bit_depth"]["status"],
        "no_evidence_detected"
    );
    assert_eq!(result["restricted_bandwidth"]["status"], "inconclusive");
}

#[test]
fn bundled_lossprint_runs_offline_and_abstains_on_silence() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let Some(staging) = tools.with_bundled_lossprint() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let silent = dir.path().join("silent.wav");
    write_pcm_wav(&silent, 96_000, 1, 24, 2 * 96_000, |_| 0);
    let result = analyze(&tools, &silent, Some(staging.path()));
    for key in [
        "prior_lossy_encoding",
        "expanded_pcm_bit_depth",
        "restricted_bandwidth",
    ] {
        assert_eq!(result[key]["reason"], "constant_or_silent_pcm", "{result}");
    }
    let signal = dir.path().join("signal.wav");
    write_pcm_wav(&signal, 44_100, 1, 16, 132_300, |i| {
        (i % 4096) as i32 - 2048
    });
    let result = analyze(&tools, &signal, Some(staging.path()));
    assert_eq!(result["engines"]["lossprint"]["installation"], "bundled");
    assert!(
        result["prior_lossy_encoding"]["evidence"]["transcode_probability"].is_number(),
        "{result}"
    );
}

#[test]
#[ignore = "requires the local 439e6d2 specimens and pinned lossprint executable"]
fn investigation_specimens() {
    let tools = Toolchain::media().expect("selected media tools");
    assert!(tools.strict, "use the strict bundled toolchain");
    let fixtures = std::env::var_os("BBT_AUTHENTICITY_SPECIMENS").expect("specimen directory");
    let staging = tools
        .with_bundled_lossprint()
        .expect("pinned distribution lossprint");
    let mut specimens = std::fs::read_dir(fixtures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "flac"))
        .collect::<Vec<_>>();
    specimens.sort();
    assert_eq!(specimens.len(), 106);
    if let Some(short) = std::env::var_os("BBT_AUTHENTICITY_SHORT_SPECIMEN") {
        specimens.push(short.into());
    }

    // Limit concurrent inference to two workers, each with one lossprint job.
    std::thread::scope(|scope| {
        let tools = &tools;
        let staged = staging.path();
        for worker in 0..2 {
            let specimens = &specimens;
            scope.spawn(move || {
                for (index, path) in specimens.iter().enumerate().skip(worker).step_by(2) {
                    let result = analyze(tools, path, Some(staged));
                    let tag = if index < 106 {
                        path.file_stem().unwrap().to_string_lossy().into_owned()
                    } else {
                        "short_specimen".to_owned()
                    };
                    let mut evidence = result;
                    evidence["source"].as_object_mut().unwrap().remove("path");
                    eprintln!(
                        "BBT_AUTH_RESULT {}",
                        serde_json::json!({"tag": tag, "report": evidence})
                    );
                    let (group, kind) = tag.split_once("__").unwrap_or(("", ""));
                    let lossy = matches!(
                        kind,
                        "aac_128"
                            | "aac_192"
                            | "aac_256"
                            | "aac_wide"
                            | "mp3_128"
                            | "mp3_320"
                            | "opus_128"
                    );
                    let expected_lossy = match tag.as_str() {
                        "short_specimen" => "unavailable",
                        _ if lossy => "evidence_detected",
                        _ => "no_evidence_detected",
                    };
                    assert_eq!(
                        evidence["prior_lossy_encoding"]["status"], expected_lossy,
                        "{tag}"
                    );
                    if matches!(kind, "cd" | "pad" | "pad_dither") && group != "SYN" {
                        let depth = &evidence["expanded_pcm_bit_depth"];
                        assert_eq!(
                            depth["status"],
                            if kind == "pad" {
                                "evidence_detected"
                            } else {
                                "no_evidence_detected"
                            },
                            "{tag}"
                        );
                        assert_eq!(
                            depth["evidence"]["exact_effective_bits"],
                            if kind == "pad_dither" { 24 } else { 16 },
                            "{tag}"
                        );
                    }
                    if matches!(kind, "up_swr" | "up_soxr" | "native96_filter") {
                        assert_eq!(
                            evidence["restricted_bandwidth"]["status"], "evidence_detected",
                            "{tag}"
                        );
                    } else if kind == "native96" {
                        assert_eq!(
                            evidence["restricted_bandwidth"]["status"], "no_evidence_detected",
                            "{tag}"
                        );
                    }
                }
            });
        }
    });
}
