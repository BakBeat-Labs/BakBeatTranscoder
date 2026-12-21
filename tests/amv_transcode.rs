// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! End-to-end AMV conversion through the bundled FFmpeg toolchain.
//!
//! Fixtures are generated from rawvideo and PCM WAV without `lavfi` so this
//! test can run against the Windows distribution FFmpeg build.

mod common;

use std::f64::consts::PI;
use std::fs;
use std::path::Path;

use serde_json::Value;

use common::Toolchain;

const SRC_WIDTH: usize = 64;
const SRC_HEIGHT: usize = 64;
const SRC_FRAMES: usize = 10;
const SAMPLE_RATE: u32 = 44_100;

fn write_raw_yuv(path: &Path) {
    let y_size = SRC_WIDTH * SRC_HEIGHT;
    let uv_size = (SRC_WIDTH / 2) * (SRC_HEIGHT / 2);
    let frame_size = y_size + 2 * uv_size;
    let mut data = vec![0_u8; frame_size * SRC_FRAMES];
    for frame in 0..SRC_FRAMES {
        let base = frame * frame_size;
        for y in 0..SRC_HEIGHT {
            for x in 0..SRC_WIDTH {
                data[base + y * SRC_WIDTH + x] = ((x * 4 + y * 2 + frame * 8) % 256) as u8;
            }
        }
        let uv_base = base + y_size;
        for i in 0..uv_size {
            data[uv_base + i] = (128 + ((i + frame * 3) % 32)) as u8;
            data[uv_base + uv_size + i] = (128 - ((i + frame * 5) % 32)) as u8;
        }
    }
    fs::write(path, data).expect("write raw YUV fixture");
}

fn write_pcm16_wav(path: &Path) {
    let frames = SAMPLE_RATE as usize;
    let channels = 2_u16;
    let bytes_per_sample = 2_u16;
    let data_len = frames * usize::from(channels) * usize::from(bytes_per_sample);
    let byte_rate = SAMPLE_RATE * u32::from(channels) * u32::from(bytes_per_sample);
    let block_align = channels * bytes_per_sample;

    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&(8 * bytes_per_sample).to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    for i in 0..frames {
        let value = (2.0 * PI * 440.0 * i as f64 / f64::from(SAMPLE_RATE)).sin();
        let sample = (12_000.0 * value).round() as i16;
        for _ in 0..channels {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
    }
    fs::write(path, wav).expect("write WAV fixture");
}

#[test]
fn amv_transcode_uses_bundled_encoder_and_verifies() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let raw_yuv = dir.path().join("fixture.yuv");
    let wav = dir.path().join("fixture.wav");
    let source = dir.path().join("source.mp4");
    write_raw_yuv(&raw_yuv);
    write_pcm16_wav(&wav);

    let status = tools
        .ffmpeg()
        .args([
            "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", "64x64", "-r",
            "10", "-i",
        ])
        .arg(&raw_yuv)
        .arg("-i")
        .arg(&wav)
        .args([
            "-shortest",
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
        .arg(&source)
        .status()
        .expect("generate source fixture");
    assert!(status.success(), "source fixture generation failed");

    let output_dir = dir.path().join("out");
    fs::create_dir_all(&output_dir).unwrap();
    let output = output_dir.join("result.amv");
    let manifest = dir.path().join("manifest.json");
    let transcode = tools
        .bbt()
        .args(["transcode", "--no-skip", "--json"])
        .arg(&source)
        .args([
            "--media",
            "video",
            "--video-codec",
            "amv",
            "--video-bitrate",
            "128",
            "--width",
            "160",
            "--height",
            "128",
            "--frame-rate",
            "15",
            "--pixel-format",
            "yuvj420p",
            "--codec",
            "adpcm_ima_amv",
            "--sample-rate",
            "22050",
            "--channels",
            "1",
            "--audio-block-size",
            "1470",
            "--container",
            "amv",
            "--extension",
            "amv",
            "--output",
        ])
        .arg(&output_dir)
        .arg("--output-file")
        .arg(&output)
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .expect("run bbt transcode");
    assert!(
        transcode.status.success(),
        "AMV transcode failed: {}",
        String::from_utf8_lossy(&transcode.stderr)
    );

    let manifest_json: Value = serde_json::from_slice(&fs::read(&manifest).expect("read manifest"))
        .expect("manifest JSON");
    let artifact = &manifest_json["artifacts"][0];
    assert_eq!(artifact["status"]["type"], "success");
    assert_eq!(artifact["video_codec"], "amv");
    assert_eq!(artifact["audio_codec"], "adpcm_ima_amv");
    assert_eq!(artifact["detected_container"], "avi");
    assert!(artifact["duration_ms"].as_u64().unwrap() > 0);

    let probe = tools
        .ffprobe()
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&output)
        .output()
        .expect("run direct ffprobe");
    assert!(
        probe.status.success(),
        "direct ffprobe failed: {}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let probe_json: Value = serde_json::from_slice(&probe.stdout).expect("ffprobe JSON");
    let streams = probe_json["streams"].as_array().expect("streams");
    let video = streams
        .iter()
        .find(|stream| stream["codec_type"] == "video")
        .expect("video stream");
    assert_eq!(video["codec_name"], "amv");
    assert_eq!(video["width"], 160);
    assert_eq!(video["height"], 128);
    assert_eq!(video["pix_fmt"], "yuvj420p");
    let audio = streams
        .iter()
        .find(|stream| stream["codec_type"] == "audio")
        .expect("audio stream");
    assert_eq!(audio["codec_name"], "adpcm_ima_amv");
    assert_eq!(audio["sample_rate"], "22050");
    assert_eq!(audio["channels"], 1);

    let verify = tools
        .bbt()
        .args(["--json", "verify"])
        .arg(&manifest)
        .output()
        .expect("run bbt verify");
    assert!(
        verify.status.success(),
        "standalone verify failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let verify_json: Value = serde_json::from_slice(&verify.stdout).expect("verify JSON");
    assert_eq!(verify_json[0]["status"]["type"], "ok");
}
