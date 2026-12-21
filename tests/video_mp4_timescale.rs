// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Regression coverage for MP4 video packaging.
//!
//! Legacy Walkman/PSP-style parsers require version-0 MP4 headers and a small
//! movie timescale. With an oversized timescale, ordinary long videos overflow
//! the 32-bit version-0 duration fields and force version-1 headers inside
//! `moov`. This test transcodes a >76 second video through BBT and inspects
//! the generated MP4 boxes directly.

mod common;

use std::fs;
use std::path::Path;

use common::Toolchain;

#[derive(Debug, Default)]
struct Mp4HeaderSummary {
    mvhd_version: Option<u8>,
    movie_timescale: Option<u32>,
    movie_duration: Option<u64>,
    tkhd_versions: Vec<u8>,
    mdhd_versions: Vec<u8>,
    elst_versions: Vec<u8>,
    elst_media_times: Vec<i64>,
    has_movie_fragments: bool,
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

fn walk_moov(bytes: &[u8], start: usize, end: usize, summary: &mut Mp4HeaderSummary) {
    let mut pos = start;
    while pos + 8 <= end {
        let Some(size32) = read_u32(bytes, pos) else {
            return;
        };
        let typ = &bytes[pos + 4..pos + 8];
        let (header_len, size) = if size32 == 1 {
            let Some(size) = read_u64(bytes, pos + 8) else {
                return;
            };
            (16u64, size)
        } else if size32 == 0 {
            (8u64, (end - pos) as u64)
        } else {
            (8u64, u64::from(size32))
        };
        let Ok(size) = usize::try_from(size) else {
            return;
        };
        let Ok(header_len) = usize::try_from(header_len) else {
            return;
        };
        if size < header_len || pos.checked_add(size).map_or(true, |box_end| box_end > end) {
            return;
        }
        let box_end = pos + size;
        let payload = pos + header_len;
        match typ {
            b"mvhd" => {
                let Some(&version) = bytes.get(payload) else {
                    return;
                };
                summary.mvhd_version = Some(version);
                match version {
                    0 => {
                        summary.movie_timescale = read_u32(bytes, payload + 12);
                        summary.movie_duration = read_u32(bytes, payload + 16).map(u64::from);
                    }
                    1 => {
                        summary.movie_timescale = read_u32(bytes, payload + 20);
                        summary.movie_duration = read_u64(bytes, payload + 24);
                    }
                    _ => {}
                }
            }
            b"tkhd" => {
                if let Some(&version) = bytes.get(payload) {
                    summary.tkhd_versions.push(version);
                }
            }
            b"mdhd" => {
                if let Some(&version) = bytes.get(payload) {
                    summary.mdhd_versions.push(version);
                }
            }
            b"elst" => {
                let Some(&version) = bytes.get(payload) else {
                    return;
                };
                summary.elst_versions.push(version);
                let Some(entry_count) = read_u32(bytes, payload + 4) else {
                    return;
                };
                let mut entry = payload + 8;
                for _ in 0..entry_count {
                    match version {
                        0 => {
                            let Some(media_time) = read_u32(bytes, entry + 4) else {
                                return;
                            };
                            summary.elst_media_times.push(i64::from(media_time as i32));
                            entry += 12;
                        }
                        1 => {
                            let Some(media_time) = read_u64(bytes, entry + 8) else {
                                return;
                            };
                            summary.elst_media_times.push(media_time as i64);
                            entry += 20;
                        }
                        _ => return,
                    }
                    if entry > box_end {
                        return;
                    }
                }
            }
            b"moof" | b"mvex" => summary.has_movie_fragments = true,
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"edts" | b"dinf" => {
                walk_moov(bytes, payload, box_end, summary);
            }
            _ => {}
        }
        pos = box_end;
    }
}

fn inspect_mp4_headers(bytes: &[u8]) -> Mp4HeaderSummary {
    let mut summary = Mp4HeaderSummary::default();
    let mut pos = 0usize;
    while pos + 8 <= bytes.len() {
        let size32 = read_u32(bytes, pos).expect("box size");
        let typ = &bytes[pos + 4..pos + 8];
        let (header_len, size) = if size32 == 1 {
            (
                16usize,
                read_u64(bytes, pos + 8).expect("extended box size") as usize,
            )
        } else if size32 == 0 {
            (8usize, bytes.len() - pos)
        } else {
            (8usize, size32 as usize)
        };
        assert!(size >= header_len, "invalid MP4 box size at {pos}");
        let box_end = pos.checked_add(size).expect("box end overflow");
        assert!(box_end <= bytes.len(), "truncated MP4 box at {pos}");
        if typ == b"moof" || typ == b"mvex" {
            summary.has_movie_fragments = true;
        }
        if typ == b"moov" {
            walk_moov(bytes, pos + header_len, box_end, &mut summary);
        }
        pos = box_end;
    }
    summary
}

fn write_raw_fixture(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
}

fn write_silence_wav(path: &Path, sample_rate: u32, channels: u16, seconds: usize) {
    let data_len = sample_rate as usize * channels as usize * 2 * seconds;
    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&(channels * 2).to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    wav.resize(44 + data_len, 0);
    fs::write(path, wav).unwrap();
}

#[test]
fn long_video_aac_mp4_uses_version_zero_headers_and_bounded_movie_timescale() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    let video_raw = dir.path().join("video.yuv");
    let audio_wav = dir.path().join("audio.wav");

    // 90 seconds is beyond the ~76 s point where a 56,448,000 movie timescale
    // overflows the 32-bit version-0 mvhd/tkhd/elst duration fields.
    let frames = 90usize;
    let width = 16usize;
    let height = 16usize;
    let frame_size = width * height + 2 * (width / 2) * (height / 2);
    write_raw_fixture(&video_raw, &vec![128u8; frames * frame_size]);
    write_silence_wav(&audio_wav, 8000, 1, frames);

    let status = tools
        .ffmpeg()
        .args([
            "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", "16x16", "-r", "1",
            "-i",
        ])
        .arg(&video_raw)
        .arg("-i")
        .arg(&audio_wav)
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "32k",
            "-ar",
            "48000",
            "-ac",
            "1",
            "-metadata",
            "title=Timescale Regression",
            "-shortest",
        ])
        .arg(&source)
        .status()
        .expect("generate long video/aac source");
    assert!(status.success(), "generating source fixture failed");

    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let output = out_dir.join("long.mp4");
    let manifest = dir.path().join("manifest.json");
    let transcode = tools
        .bbt()
        .args(["transcode", "--no-skip", "--json"])
        .arg(&source)
        .args([
            "--media",
            "video",
            "--video-codec",
            "h264_avc",
            "--video-profile",
            "baseline",
            "--video-level",
            "3.0",
            "--width",
            "320",
            "--height",
            "240",
            "--video-filter",
            "scale=320:240:force_original_aspect_ratio=decrease",
            "--frame-rate",
            "1",
            "--pixel-format",
            "yuv420p",
            "--codec",
            "aac",
            "--audio-profile",
            "aac_low",
            "--bitrate",
            "64",
            "--sample-rate",
            "48000",
            "--channels",
            "2",
            "--container",
            "mp4",
            "--extension",
            "mp4",
            "--movflags",
            "+faststart",
        ])
        .arg("--output")
        .arg(&out_dir)
        .arg("--output-file")
        .arg(&output)
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .expect("run bbt transcode");
    assert!(
        transcode.status.success(),
        "bbt transcode failed: {}",
        String::from_utf8_lossy(&transcode.stderr)
    );

    let source_bytes = fs::read(&output).expect("read output mp4");
    let headers = inspect_mp4_headers(&source_bytes);
    assert_eq!(headers.mvhd_version, Some(0), "mvhd must be version 0");
    assert_eq!(
        headers.movie_timescale,
        Some(1000),
        "movie timescale must stay bounded"
    );
    let duration = headers.movie_duration.expect("mvhd duration");
    assert!(
        duration <= u64::from(u32::MAX),
        "movie duration overflowed version-0 field: {duration}"
    );
    assert!(
        duration > 76_000,
        "fixture must exceed the 76 second overflow threshold: {duration}"
    );
    assert!(!headers.tkhd_versions.is_empty());
    assert!(headers.tkhd_versions.iter().all(|&version| version == 0));
    assert!(!headers.mdhd_versions.is_empty());
    assert!(headers.mdhd_versions.iter().all(|&version| version == 0));
    assert!(!headers.elst_versions.is_empty());
    assert!(headers.elst_versions.iter().all(|&version| version == 0));
    assert!(
        headers.elst_media_times.contains(&1024),
        "AAC priming edit list must be preserved: {:?}",
        headers.elst_media_times
    );
    assert!(
        !headers.has_movie_fragments,
        "video output must not be fragmented"
    );

    let tags = tools
        .ffprobe()
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags=title",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(&output)
        .output()
        .expect("probe output tags");
    assert!(tags.status.success(), "ffprobe output tags failed");
    assert_eq!(
        String::from_utf8_lossy(&tags.stdout).trim(),
        "Timescale Regression",
        "source metadata must be preserved"
    );
}
