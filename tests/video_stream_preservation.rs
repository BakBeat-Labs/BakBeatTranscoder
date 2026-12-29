// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use common::Toolchain;
use serde_json::Value;

fn succeeded(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn fixture(tools: &Toolchain, root: &Path, hdr: bool) -> PathBuf {
    let video = root.join("source.yuv");
    common::fixtures::write_yuv420p(&video, 320, 180, 12);
    let tone = common::fixtures::tone_wav(48_000, 1, 1.0);
    let subtitle = root.join("source.srt");
    fs::write(
        &subtitle,
        "1\n00:00:00,000 --> 00:00:00,750\nSample subtitle\n",
    )
    .unwrap();
    let chapters = root.join("chapters.txt");
    fs::write(
        &chapters,
        ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=First\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Second\n",
    )
    .unwrap();
    let output = root.join("source.mkv");
    let mut command = tools.ffmpeg();
    command
        .args([
            "-v",
            "error",
            "-f",
            "rawvideo",
            "-pixel_format",
            "yuv420p",
            "-video_size",
            "320x180",
            "-framerate",
            "12",
            "-i",
        ])
        .arg(video)
        .arg("-i")
        .arg(&tone)
        .arg("-i")
        .arg(subtitle)
        .args(["-f", "ffmetadata", "-i"])
        .arg(chapters)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "1:a",
            "-map",
            "2:s",
            "-map_chapters",
            "3",
            "-c:v",
            "libx264",
            "-c:a:0",
            "flac",
            "-c:a:1",
            "pcm_s16le",
            "-c:s",
            "copy",
            "-metadata:s:a:0",
            "language=eng",
            "-metadata:s:a:1",
            "language=fra",
            "-metadata:s:s:0",
            "language=eng",
            "-disposition:s:0",
            "forced",
        ]);
    if hdr {
        command.args([
            "-vf",
            "format=yuv420p10le,setparams=range=limited:colorspace=bt2020nc:color_trc=smpte2084:color_primaries=bt2020",
            "-pix_fmt",
            "yuv420p10le",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
            "-colorspace",
            "bt2020nc",
        ]);
    } else {
        command.args([
            "-colorspace",
            "smpte170m",
            "-color_trc",
            "smpte170m",
            "-color_primaries",
            "smpte170m",
        ]);
    }
    succeeded(command.arg(&output).output().unwrap());
    output
}

fn inspect(tools: &Toolchain, path: &Path) -> Value {
    let result = succeeded(
        tools
            .ffprobe()
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_chapters",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap(),
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn preserve_opt_in_copies_tracks_and_chapters_and_verifies_them() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let source = fixture(&tools, work.path(), true);
    assert_eq!(
        inspect(&tools, &source)["streams"][0]["color_transfer"],
        "smpte2084"
    );
    // A mislabeled Matroska file still has a video track and auxiliary streams.
    let mislabeled = work.path().join("source.flac");
    fs::copy(&source, &mislabeled).unwrap();
    let public: Value = serde_json::from_slice(
        &succeeded(
            tools
                .bbt()
                .args(["probe", "--json"])
                .arg(&mislabeled)
                .output()
                .unwrap(),
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(public["media_type"], "video");
    assert_eq!(public["video_streams"][0]["color_transfer"], "smpte2084");
    assert_eq!(public["audio_streams"][0]["tags"]["language"], "eng");
    assert_eq!(public["audio_streams"][1]["index"], 2);
    assert_eq!(public["audio_streams"][1]["tags"]["language"], "fra");
    assert_eq!(public["other_streams"][0]["kind"], "subtitle");
    assert_eq!(public["other_streams"][0]["tags"]["language"], "eng");
    assert_eq!(public["chapters"][1]["title"], "Second");
    assert_eq!(public["chapters"][1]["start_secs"], 0.5);
    let output = work.path().join("out.mkv");
    let manifest = work.path().join("manifest.json");

    let encoded = succeeded(
        tools
            .bbt()
            .args(["--json", "transcode"])
            .arg(&source)
            .args([
                "--media",
                "video",
                "--preserve-streams",
                "--video-codec",
                "av1",
                "--container",
                "matroska",
                "--width",
                "160",
                "--height",
                "90",
                "--stop-on-error",
                "--output-file",
            ])
            .arg(&output)
            .arg("--manifest")
            .arg(&manifest)
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&encoded.stdout).contains("\"type\":\"encode_progress\""));
    let result = inspect(&tools, &output);
    let streams = result["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 4);
    assert_eq!(streams[0]["codec_name"], "av1");
    assert_eq!(streams[0]["width"], 160);
    assert_eq!(streams[0]["height"], 90);
    assert_eq!(streams[0]["pix_fmt"], "yuv420p10le");
    assert_eq!(streams[0]["color_transfer"], "smpte2084");
    assert_eq!(streams[0]["color_primaries"], "bt2020");
    assert_eq!(streams[0]["color_space"], "bt2020nc");
    assert_eq!(streams[1]["codec_name"], "flac");
    assert_eq!(streams[1]["tags"]["language"], "eng");
    assert_eq!(streams[2]["codec_name"], "pcm_s16le");
    assert_eq!(streams[2]["tags"]["language"], "fra");
    assert_eq!(streams[3]["codec_name"], "subrip");
    assert_eq!(streams[3]["tags"]["language"], "eng");
    assert_eq!(streams[3]["disposition"]["forced"], 1);
    let chapter_titles: Vec<_> = result["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chapter| chapter["tags"]["title"].as_str().unwrap())
        .collect();
    assert_eq!(chapter_titles, ["First", "Second"]);

    // Verify the stored expectations with the source unavailable.
    fs::remove_file(&source).unwrap();
    succeeded(
        tools
            .bbt()
            .args(["--json", "verify"])
            .arg(&manifest)
            .output()
            .unwrap(),
    );

    let complete = work.path().join("complete.mkv");
    fs::rename(&output, &complete).unwrap();
    succeeded(
        tools
            .ffmpeg()
            .args(["-v", "error", "-i"])
            .arg(complete)
            .args(["-map", "0:v", "-map", "0:a:0", "-c", "copy"])
            .arg(&output)
            .output()
            .unwrap(),
    );
    let verify = tools
        .bbt()
        .args(["--json", "verify"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(!verify.status.success());
    assert!(String::from_utf8_lossy(&verify.stdout).contains("expected 4 streams, found 2"));
}

#[test]
fn unsupported_subtitle_is_reported_before_encoding_and_default_mapping_is_unchanged() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let source = fixture(&tools, work.path(), false);
    let mp4 = work.path().join("mov-text.mp4");
    succeeded(
        tools
            .ffmpeg()
            .args(["-v", "error", "-i"])
            .arg(&source)
            .args([
                "-map",
                "0:v",
                "-map",
                "0:a",
                "-map",
                "0:s",
                "-map_chapters",
                "-1",
                "-c:v",
                "copy",
                "-c:a",
                "aac",
                "-c:s",
                "mov_text",
            ])
            .arg(&mp4)
            .output()
            .unwrap(),
    );
    let output = work.path().join("output.mkv");
    let manifest = work.path().join("manifest.json");
    let denied = tools
        .bbt()
        .args(["--json", "transcode"])
        .arg(&mp4)
        .args([
            "--media",
            "video",
            "--preserve-streams",
            "--video-codec",
            "h264",
            "--container",
            "matroska",
            "--output-file",
        ])
        .arg(&output)
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(!denied.status.success());
    let diagnostic = String::from_utf8_lossy(&denied.stdout);
    assert!(
        diagnostic.contains("operation_failed") && diagnostic.contains("mov_text"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains("encode_start"));
    assert!(!output.exists() && !manifest.exists());

    succeeded(
        tools
            .bbt()
            .args(["transcode"])
            .arg(&source)
            .args([
                "--media",
                "video",
                "--video-codec",
                "h264",
                "--codec",
                "aac",
                "--container",
                "matroska",
                "--pixel-format",
                "yuv420p",
                "--extension",
                "mkv",
                "--output-file",
            ])
            .arg(&output)
            .arg("--manifest")
            .arg(manifest)
            .output()
            .unwrap(),
    );
    let existing = inspect(&tools, &output);
    let streams = existing["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0]["color_transfer"], "bt709");
    assert_eq!(streams[1]["codec_name"], "aac");
    assert_eq!(streams[1]["tags"]["language"], "eng");
    assert!(existing["chapters"].as_array().unwrap().is_empty());
}
