// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{process, Finding};

pub(super) const MIN_RATE: u32 = 8_000;
pub(super) const MAX_RATE: u32 = 384_000;
pub(super) const MIN_SECONDS: u64 = 2;
const THRESHOLD: f64 = 0.5;

pub(super) fn pin() -> Value {
    super::lock()["lossprint"].clone()
}

pub(super) fn platform_pin(pin: &Value) -> &Value {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("windows", "x86_64") => "windows-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        _ => "",
    };
    &pin["platforms"][platform]
}

pub(super) fn analyze(tool: &Path, directory: &Path) -> Finding {
    match score(tool, directory) {
        Ok(row) => {
            let mut finding = Finding::measured(row.verdict == "transcode");
            finding.evidence = json!({
                "transcode_probability": row.transcode_probability,
                "threshold": THRESHOLD,
                "encoder_family": row.encoder.as_deref().map(|name| {
                    if name == "ffmpeg_aac" { "aac" } else { name }
                }),
                "upstream_encoder_label": row.encoder,
                "estimated_bitrate_kbps": row.bitrate_kbps,
            });
            finding
        }
        Err(error) => Finding::failed("lossprint_failed", error),
    }
}

fn score(tool: &Path, directory: &Path) -> Result<Score> {
    let pin = pin();
    ensure!(
        !platform_pin(&pin).is_null(),
        "no pinned lossprint for this platform"
    );
    // The distribution verifies the complete unsigned image against the lock.
    // The runtime verifies the CLI protocol version after platform signing.
    let version = process::checked(process::capture(
        Command::new(&tool).arg("--version"),
        Duration::from_secs(5),
    )?)?;
    let expected = pin["version"]
        .as_str()
        .context("missing lossprint version pin")?;
    ensure!(
        String::from_utf8_lossy(&version.stdout).trim() == format!("lossprint {expected}"),
        "lossprint version differs from the toolchain lock"
    );

    let output = process::checked(process::capture(
        Command::new(tool).current_dir(directory).args([
            "--jobs",
            "1",
            "--threshold",
            "0.5",
            "--output-format",
            "jsonl",
            "--",
            "audio.wav",
        ]),
        Duration::from_secs(120),
    )?)?;
    let row: Score = serde_json::from_slice(&output.stdout)?;
    let positive = row.transcode_probability >= THRESHOLD;
    ensure!(
        row.path == "audio.wav"
            && (0.0..=1.0).contains(&row.transcode_probability)
            && row.verdict == if positive { "transcode" } else { "clean" }
            && positive == row.encoder.is_some()
            && positive == row.bitrate_kbps.is_some()
            && row
                .bitrate_kbps
                .map_or(true, |rate| rate.is_finite() && rate >= 0.0),
        "invalid lossprint evidence row"
    );
    Ok(row)
}

#[derive(Deserialize)]
struct Score {
    path: String,
    transcode_probability: f64,
    verdict: String,
    encoder: Option<String>,
    bitrate_kbps: Option<f64>,
}
