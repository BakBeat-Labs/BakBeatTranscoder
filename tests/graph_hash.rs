// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! An unmodified graph keeps its hash through plan, execute and resume.

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

use common::Toolchain;

/// A length whose duration in seconds was parsed back inexactly.
const SAMPLES: u32 = 52_759;
const WARNING: &str = "graph hash mismatch";

fn run(tools: &Toolchain, dir: &Path, args: &[&str]) -> Output {
    let output = tools.bbt().current_dir(dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "bbt {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn warned(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stderr).contains(WARNING)
}

fn json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn unmodified_graph_keeps_its_hash_and_modified_graph_warns() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let status = tools
        .ffmpeg()
        .current_dir(dir)
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=44100")
        .arg("-af")
        .arg(format!("atrim=end_sample={SAMPLES}"))
        .args(["-ac", "2", "in.wav"])
        .status()
        .unwrap();
    assert!(status.success());

    run(
        &tools,
        dir,
        &[
            "plan",
            "in.wav",
            "--output",
            "out",
            "--codec",
            "flac",
            "--graph-out",
            "graph.json",
        ],
    );
    let graph = json(&dir.join("graph.json"));
    assert_eq!(
        graph["nodes"][0]["input"]["duration_secs"].as_f64(),
        Some(f64::from(SAMPLES) / 44_100.0)
    );

    let executed = run(
        &tools,
        dir,
        &["execute", "graph.json", "--manifest", "m.json"],
    );
    assert!(!warned(&executed), "execute warned on an unmodified graph");
    let manifest = json(&dir.join("m.json"));
    assert_eq!(manifest["graph"], graph, "execute must not alter the graph");

    let resumed = run(&tools, dir, &["resume", "m.json"]);
    assert!(!warned(&resumed), "resume warned on an unmodified graph");

    // A real modification is still reported, and still only as a warning.
    let mut modified = graph;
    modified["nodes"][0]["params"]["sample_rate_hz"] = 22_050.into();
    fs::write(dir.join("modified.json"), modified.to_string()).unwrap();
    let executed = run(
        &tools,
        dir,
        &["execute", "modified.json", "--manifest", "mm.json"],
    );
    assert!(warned(&executed), "a modified graph must still warn");
}
