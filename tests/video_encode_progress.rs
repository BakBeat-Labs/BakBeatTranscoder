// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Live video encode progress: NDJSON order, streaming, and completion truth.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn ffmpeg_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("BBT_FFMPEG_PATH") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    let app = PathBuf::from("/Applications/BakBeat.app/Contents/Resources/ffmpeg");
    if app.is_file() {
        return Some(app);
    }

    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|_| PathBuf::from("ffmpeg"))
}

fn ffprobe_path(ffmpeg: &Path) -> Option<PathBuf> {
    let candidate = ffmpeg.with_file_name("ffprobe");
    candidate.is_file().then_some(candidate)
}

fn bbt(ffmpeg: &Path, ffprobe: Option<&Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bbt"));
    if ffmpeg.is_absolute() || ffmpeg.exists() {
        command.env("BBT_FFMPEG_PATH", ffmpeg);
    }
    if let Some(ffprobe) = ffprobe {
        command.env("BBT_FFPROBE_PATH", ffprobe);
    }
    command
}

fn make_source(ffmpeg: &Path, output: &Path) {
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x480:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100",
            "-t",
            "10",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "64k",
        ])
        .arg(output)
        .status()
        .expect("run ffmpeg source generation");
    assert!(status.success(), "ffmpeg source generation failed");
}

fn transcode_args(input: &Path, output_dir: &Path, output_file: &Path) -> Vec<String> {
    vec![
        "--json".to_string(),
        "transcode".to_string(),
        input.to_string_lossy().into_owned(),
        "--media".to_string(),
        "video".to_string(),
        "--video-codec".to_string(),
        "h264".to_string(),
        "--video-bitrate".to_string(),
        "500".to_string(),
        "--width".to_string(),
        "1280".to_string(),
        "--height".to_string(),
        "720".to_string(),
        "--frame-rate".to_string(),
        "25".to_string(),
        "--pixel-format".to_string(),
        "yuv420p".to_string(),
        // Deliberately expensive enough to produce a mid-encode sample on
        // ordinary developer hardware without making the test media large.
        "--video-filter".to_string(),
        "noise=alls=100:allf=t,scale=1280:720".to_string(),
        "--codec".to_string(),
        "aac".to_string(),
        "--bitrate".to_string(),
        "64".to_string(),
        "--container".to_string(),
        "mp4".to_string(),
        "--extension".to_string(),
        "mp4".to_string(),
        "--output".to_string(),
        output_dir.to_string_lossy().into_owned(),
        "--output-file".to_string(),
        output_file.to_string_lossy().into_owned(),
        "--no-skip".to_string(),
    ]
}

struct LiveRun {
    events: Vec<Value>,
    progress_at: Vec<(Instant, Value)>,
    exit_at: Instant,
    status: ExitStatus,
    stderr: String,
}

fn run_live(mut command: Command) -> LiveRun {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bbt");

    let stderr_thread = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut text);
            text
        })
    });

    let stdout = child.stdout.take().expect("bbt stdout");
    let mut events = Vec::new();
    let mut progress_at = Vec::new();
    let mut saw_complete = false;
    for line in BufReader::new(stdout).lines() {
        let line = line.expect("read bbt stdout");
        if saw_complete {
            // `transcode --json` prints the pretty-printed manifest after the
            // final `complete` event. Drain it without parsing.
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let event: Value = serde_json::from_str(&line).expect("bbt NDJSON line");
        if event["type"] == "encode_progress" {
            progress_at.push((Instant::now(), event.clone()));
        }
        saw_complete = event["type"] == "complete";
        events.push(event);
    }

    let status = child.wait().expect("wait for bbt");
    let exit_at = Instant::now();
    let stderr = stderr_thread
        .map(|thread| thread.join().unwrap_or_default())
        .unwrap_or_default();

    LiveRun {
        events,
        progress_at,
        exit_at,
        status,
        stderr,
    }
}

fn encode_event_index(events: &[Value], event_type: &str) -> Option<usize> {
    events.iter().position(|event| {
        event["type"] == event_type
            && (event_type.starts_with("encode_") || event["phase"] == "encode")
    })
}

#[test]
fn video_progress_streams_before_authoritative_completion() {
    let Some(ffmpeg) = ffmpeg_path() else {
        eprintln!("skipping: ffmpeg not available");
        return;
    };
    let ffprobe = ffprobe_path(&ffmpeg);

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&ffmpeg, &source);

    let out_dir = dir.path().join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let output_file = out_dir.join("source.mp4");

    let mut command = bbt(&ffmpeg, ffprobe.as_deref());
    command.args(transcode_args(&source, &out_dir, &output_file));
    let run = run_live(command);

    assert!(run.status.success(), "transcode failed: {}", run.stderr);

    let start = encode_event_index(&run.events, "encode_start").expect("encode_start");
    let complete = encode_event_index(&run.events, "file_complete").expect("file_complete");
    assert!(start < complete, "encode_start must precede file_complete");

    let progress_index =
        encode_event_index(&run.events, "encode_progress").expect("encode_progress");
    assert!(
        start < progress_index && progress_index < complete,
        "encode_progress must sit between encode_start and file_complete"
    );

    let source_duration_ms = run.events[progress_index]["source_duration_ms"]
        .as_u64()
        .expect("known source duration");
    let mid_encode = run
        .progress_at
        .iter()
        .find(|(_, event)| {
            event["processed_ms"]
                .as_u64()
                .is_some_and(|processed| processed < source_duration_ms)
        })
        .expect("at least one genuine mid-encode sample");
    assert!(
        mid_encode.0 + Duration::from_millis(200) < run.exit_at,
        "progress arrived only at process completion, not while encoding"
    );

    let final_event = run.events.last().expect("final event");
    assert_eq!(final_event["type"], "complete");
    assert_eq!(final_event["success"], 1);
    assert_eq!(final_event["failed"], 0);
    assert!(
        !run.events
            .iter()
            .any(|event| event["type"] == "file_failed"),
        "successful encode must not emit file_failed"
    );

    let manifest = out_dir.join("manifest.json");
    let verify = bbt(&ffmpeg, ffprobe.as_deref())
        .args(["--json", "verify"])
        .arg(&manifest)
        .output()
        .expect("run bbt verify");
    assert!(
        verify.status.success(),
        "verify failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let results: Value = serde_json::from_slice(&verify.stdout).expect("verify JSON");
    let results = results.as_array().expect("verify results array");
    assert!(!results.is_empty(), "verify returned no results");
    for result in results {
        assert_eq!(result["status"]["type"], "ok", "verify result: {result}");
    }
}

#[test]
fn failed_encode_does_not_publish_file_complete_after_progress() {
    let Some(ffmpeg) = ffmpeg_path() else {
        eprintln!("skipping: ffmpeg not available");
        return;
    };
    let ffprobe = ffprobe_path(&ffmpeg);

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    make_source(&ffmpeg, &source);

    let out_dir = dir.path().join("fail-out");
    std::fs::create_dir_all(&out_dir).unwrap();
    // The encoder succeeds into a staged path, then publication fails because
    // the destination is an existing directory. This guarantees progress
    // telemetry is received before the failure.
    let output_file = out_dir.join("source.mp4");
    std::fs::create_dir_all(&output_file).unwrap();

    let mut command = bbt(&ffmpeg, ffprobe.as_deref());
    command.args(transcode_args(&source, &out_dir, &output_file));
    let run = run_live(command);

    assert!(!run.status.success(), "expected publication failure");
    assert_eq!(run.status.code(), Some(2), "stderr: {}", run.stderr);
    assert!(
        encode_event_index(&run.events, "encode_progress").is_some(),
        "progress telemetry should have been received before failure"
    );
    assert!(
        encode_event_index(&run.events, "file_failed").is_some(),
        "failure must be reported as file_failed"
    );
    assert!(
        encode_event_index(&run.events, "file_complete").is_none(),
        "failed encode must not emit file_complete"
    );

    let final_event = run.events.last().expect("final event");
    assert_eq!(final_event["type"], "complete");
    assert_eq!(final_event["success"], 0);
    assert_eq!(final_event["failed"], 1);
}
