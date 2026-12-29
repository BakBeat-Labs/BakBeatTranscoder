// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use common::Toolchain;
use serde_json::Value;

fn success(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn bbt(tools: &Toolchain, dir: &Path, args: &[&str]) -> Output {
    success(tools.bbt().current_dir(dir).args(args))
}

fn json(tools: &Toolchain, dir: &Path, args: &[&str]) -> Value {
    serde_json::from_slice(&bbt(tools, dir, args).stdout).unwrap()
}

fn has(list: &Value, id: &str) -> bool {
    list.as_array().unwrap().iter().any(|item| item == id)
}

fn pcm_fixture(dir: &Path) -> Vec<u8> {
    let mut pcm = Vec::new();
    for n in 0..22_050 {
        let sample = ((n * 227 % 6553) - 3276) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
        pcm.extend_from_slice(&(-sample).to_le_bytes());
    }
    let len = pcm.len() as u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(len + 36).to_le_bytes());
    wav.extend_from_slice(
        b"WAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data",
    );
    wav.extend_from_slice(&len.to_le_bytes());
    wav.extend_from_slice(&pcm);
    fs::write(dir.join("source.wav"), wav).unwrap();
    pcm
}

fn transcode(tools: &Toolchain, dir: &Path, input: &str, codec: &str, output: &str) {
    bbt(
        tools,
        dir,
        &[
            "transcode",
            input,
            "--codec",
            codec,
            "--audio-only",
            "--no-skip",
            "--output-file",
            output,
            "--manifest",
            "manifest.json",
        ],
    );
}

#[test]
fn audio_capabilities_match_atrac_container_and_pcm_processing() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let caps = json(&tools, dir, &["capabilities"]);
    assert_eq!(caps["schema_version"], 1);
    let decode = &caps["codecs"]["decode_to_pcm"];
    let encode = &caps["codecs"]["encode"];
    if !tools.strict && (encode["atrac3p"].is_null() || !has(decode, "atrac3p")) {
        eprintln!("[bbt-tests] SKIP ATRAC media test: selected tools lack ATRAC3plus");
        return;
    }
    pcm_fixture(dir);
    for (codec, container, output) in [
        ("atrac1", "aea", "atrac1.aea"),
        ("atrac3", "oma", "atrac3.oma"),
        ("atrac3p", "oma", "atrac3p.oma"),
    ] {
        assert!(has(decode, codec), "missing decoder {codec}");
        assert_eq!(encode[codec]["container"], container);
        assert!(has(&caps["containers"]["inspect"], container));
        assert!(has(&caps["containers"]["demux"], container));
        assert!(has(&caps["containers"]["mux"], container));
        bbt(
            &tools,
            dir,
            &[
                "transcode",
                "source.wav",
                "--codec",
                codec,
                "--container",
                container,
                "--no-skip",
                "--output-file",
                output,
                "--manifest",
                "atrac.json",
            ],
        );
        bbt(&tools, dir, &["verify", "atrac.json"]);
        let probe = json(&tools, dir, &["probe", "--json", output]);
        assert_eq!(probe["codec"], codec);
        assert_eq!(probe["detected_container"], container);
        let inspection = json(&tools, dir, &["inspect-audio", output]);
        assert_eq!(inspection["audio_streams"][0]["sample_rate_hz"], 44_100);
        assert_eq!(inspection["audio_streams"][0]["channels"], 2);
        let decoded = format!("{codec}.wav");
        bbt(&tools, dir, &["decode", output, &decoded]);
        let pcm = bbt(&tools, dir, &["inspect-audio", &decoded]);
        assert!(String::from_utf8_lossy(&pcm.stdout).contains("pcm_s16le"));
        assert!(fs::metadata(dir.join(decoded)).unwrap().len() > 4096);
        transcode(&tools, dir, output, "flac", &format!("{codec}.flac"));
    }
    bbt(
        &tools,
        dir,
        &["remux", "atrac3p.oma", "remuxed.oma", "--container", "oma"],
    );
    let remuxed = json(&tools, dir, &["inspect-audio", "remuxed.oma"]);
    assert_eq!(remuxed["audio_streams"][0]["codec"], "atrac3p");

    let mut protected = fs::read(dir.join("atrac3.oma")).unwrap();
    assert_eq!(&protected[..3], b"EA3");
    protected[6..8].copy_from_slice(&0_u16.to_be_bytes());
    fs::write(dir.join("protected.bin"), protected).unwrap();
    let refused = tools
        .bbt()
        .current_dir(dir)
        .args(["decode", "protected.bin", "refused.wav"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("protected OMA"));
    assert!(!dir.join("refused.wav").exists());
}

#[test]
fn audio_inventory_outputs_and_raw_pcm_remux_round_trip() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let caps = json(&tools, dir, &["capabilities"]);
    let pcm = pcm_fixture(dir);
    for (codec, output) in [
        ("wavpack", "audio.wv"),
        ("tta", "audio.tta"),
        ("pcm_s24be", "audio.aiff"),
        ("ac3", "audio.ac3"),
        ("mp2", "audio.mp2"),
        ("adpcm_ima_wav", "adpcm.wav"),
        ("aptx_hd", "audio.aptxhd"),
        ("truehd", "audio.thd"),
        ("opus", "audio.opus"),
    ] {
        if !tools.strict && caps["codecs"]["encode"][codec].is_null() {
            eprintln!("[bbt-tests] SKIP {codec}: encoder unavailable");
            continue;
        }
        assert!(caps["codecs"]["encode"][codec].is_object(), "{codec}");
        transcode(&tools, dir, "source.wav", codec, output);
        assert_eq!(
            json(&tools, dir, &["inspect-audio", output])["audio_streams"][0]["codec"],
            codec
        );
        bbt(&tools, dir, &["decode", output, &format!("{codec}.wav")]);
    }
    bbt(
        &tools,
        dir,
        &["remux", "source.wav", "samples.raw", "--container", "s16le"],
    );
    assert_eq!(fs::read(dir.join("samples.raw")).unwrap(), pcm);
    let raw_args = [
        "--input-container",
        "s16le",
        "--input-sample-rate",
        "44100",
        "--input-channels",
        "2",
    ];
    let mut inspect_args = vec!["inspect-audio", "samples.raw"];
    inspect_args.extend(raw_args);
    let inspected = json(&tools, dir, &inspect_args);
    assert_eq!(inspected["audio_streams"][0]["channels"], 2);
    assert_eq!(
        inspected["audio_streams"][0]["channel_layout_status"],
        "unknown"
    );
    assert_eq!(
        inspected["audio_streams"][0].get("channel_layout"),
        Some(&Value::Null)
    );
    let mut decode_args = vec!["decode", "samples.raw", "raw.wav"];
    decode_args.extend(raw_args);
    bbt(&tools, dir, &decode_args);
    bbt(
        &tools,
        dir,
        &["remux", "raw.wav", "recovered.raw", "--container", "s16le"],
    );
    assert_eq!(fs::read(dir.join("recovered.raw")).unwrap(), pcm);
}

#[test]
fn decode_aal_recovers_the_original_samples() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    if tools.atracdenc_aal.is_none() {
        eprintln!("[bbt-tests] SKIP AAL: no atracdenc-aal selected");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let caps = json(&tools, dir, &["capabilities"]);
    let pcm = pcm_fixture(dir);
    for codec in ["aal3", "aalp"] {
        assert!(has(&caps["codecs"]["decode_to_pcm"], codec));
        assert!(caps["codecs"]["encode"][codec]["profiles"].is_array());
        let oma = format!("{codec}.oma");
        let wav = format!("{codec}.wav");
        let raw = format!("{codec}.raw");
        transcode(&tools, dir, "source.wav", codec, &oma);
        assert_eq!(
            json(&tools, dir, &["inspect-audio", &oma])["audio_streams"][0]["codec"],
            codec
        );
        bbt(&tools, dir, &["decode", &oma, &wav]);
        bbt(&tools, dir, &["remux", &wav, &raw, "--container", "s16le"]);
        assert_eq!(fs::read(dir.join(raw)).unwrap(), pcm);
    }
}

#[test]
fn flac_remux_sets_tags_and_round_trips_cover() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let caps = json(&tools, dir, &["capabilities"]);
    if !tools.strict && !has(&caps["containers"]["write_artwork"], "flac") {
        eprintln!("[bbt-tests] SKIP artwork: selected toolchain lacks JPEG or PNG demuxing");
        return;
    }
    assert!(has(&caps["containers"]["write_artwork"], "flac"));
    pcm_fixture(dir);
    transcode(&tools, dir, "source.wav", "flac", "source.flac");
    // One-pixel RGBA PNG. The file name deliberately has no image extension.
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63606060f80f00010401005fe5c34b0000000049454e44ae426082";
    let cover = hex::decode(hex).unwrap();
    fs::write(dir.join("cover"), &cover).unwrap();
    bbt(
        &tools,
        dir,
        &[
            "remux",
            "source.flac",
            "tagged.flac",
            "--container",
            "flac",
            "--tag",
            "title=A test title",
            "--artwork",
            "cover",
        ],
    );
    let facts = json(&tools, dir, &["inspect-audio", "tagged.flac"]);
    assert_eq!(facts["summary"]["tags"]["title"], "A test title");
    assert_eq!(facts["artwork"][0]["codec"], "png");
    bbt(
        &tools,
        dir,
        &["extract-artwork", "tagged.flac", "round-trip.png"],
    );
    assert_eq!(fs::read(dir.join("round-trip.png")).unwrap(), cover);
    bbt(
        &tools,
        dir,
        &[
            "remux",
            "tagged.flac",
            "stripped.flac",
            "--container",
            "flac",
            "--tag",
            "title=",
            "--remove-artwork",
        ],
    );
    let stripped = json(&tools, dir, &["inspect-audio", "stripped.flac"]);
    assert_eq!(stripped["artwork"], serde_json::json!([]));
    assert!(stripped["summary"]["tags"]["title"].is_null());
}

#[test]
fn aal_to_flac_round_trips_extracted_jpeg_with_tags() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let caps = json(&tools, dir, &["capabilities"]);
    if !tools.strict
        && (tools.atracdenc_aal.is_none() || !has(&caps["containers"]["write_artwork"], "flac"))
    {
        eprintln!(
            "[bbt-tests] SKIP JPEG extraction: selected toolchain lacks AAL or artwork support"
        );
        return;
    }
    let expected_pcm = pcm_fixture(dir);
    transcode(&tools, dir, "source.wav", "aalp", "source.oma");
    transcode(&tools, dir, "source.oma", "flac", "converted.flac");

    // Use a real JPEG with compressed data beyond the initial format probe buffer.
    let mut seed = 1_u32;
    let pixels: Vec<u8> = (0..128 * 128 * 3)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    fs::write(dir.join("cover.rgb"), pixels).unwrap();
    success(tools.ffmpeg().current_dir(dir).args([
        "-v",
        "error",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgb24",
        "-video_size",
        "128x128",
        "-i",
        "cover.rgb",
        "-frames:v",
        "1",
        "-c:v",
        "mjpeg",
        "-threads",
        "1",
        "-q:v",
        "2",
        "-f",
        "image2",
        "-update",
        "1",
        "original.jpg",
    ]));
    let jpeg = fs::read(dir.join("original.jpg")).unwrap();
    assert!(jpeg.starts_with(b"\xff\xd8\xff") && jpeg.len() > 2048);
    success(tools.ffmpeg().current_dir(dir).args([
        "-v",
        "error",
        "-i",
        "converted.flac",
        "-f",
        "jpeg_pipe",
        "-i",
        "original.jpg",
        "-map",
        "0:a",
        "-map",
        "1:v",
        "-c",
        "copy",
        "-disposition:v",
        "attached_pic",
        "donor.flac",
    ]));
    bbt(&tools, dir, &["extract-artwork", "donor.flac", "cover.jpg"]);
    assert_eq!(fs::read(dir.join("cover.jpg")).unwrap(), jpeg);
    bbt(
        &tools,
        dir,
        &[
            "remux",
            "converted.flac",
            "extracted.flac",
            "--container",
            "flac",
            "--tag",
            "title=Extracted track",
            "--tag",
            "artist=Fixture artist",
            "--artwork",
            "cover.jpg",
        ],
    );
    let facts = json(&tools, dir, &["inspect-audio", "extracted.flac"]);
    assert_eq!(facts["audio_streams"][0]["codec"], "flac");
    assert_eq!(facts["summary"]["tags"]["title"], "Extracted track");
    assert_eq!(facts["summary"]["tags"]["artist"], "Fixture artist");
    assert_eq!(facts["artwork"][0]["codec"], "mjpeg");
    assert_eq!(facts["artwork"][0]["width"], 128);
    assert_eq!(facts["artwork"][0]["height"], 128);
    bbt(
        &tools,
        dir,
        &["extract-artwork", "extracted.flac", "restored.jpg"],
    );
    assert_eq!(fs::read(dir.join("restored.jpg")).unwrap(), jpeg);

    let pcm = success(tools.ffmpeg().current_dir(dir).args([
        "-v",
        "error",
        "-i",
        "extracted.flac",
        "-map",
        "0:a:0",
        "-c:a",
        "pcm_s16le",
        "-f",
        "s16le",
        "-",
    ]));
    assert_eq!(pcm.stdout, expected_pcm);

    fs::copy(dir.join("source.wav"), dir.join("not-artwork.jpg")).unwrap();
    let rejected = tools
        .bbt()
        .current_dir(dir)
        .args([
            "remux",
            "converted.flac",
            "rejected.flac",
            "--container",
            "flac",
            "--artwork",
            "not-artwork.jpg",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("standalone JPEG or PNG"));
    assert!(!dir.join("rejected.flac").exists());
}

#[test]
fn transcode_corrects_a_mislabeled_container_and_strips_secondary_audio() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    pcm_fixture(dir);
    success(tools.ffmpeg().current_dir(dir).args([
        "-v",
        "error",
        "-i",
        "source.wav",
        "-c:a",
        "flac",
        "-f",
        "matroska",
        "mislabeled.flac",
    ]));
    bbt(
        &tools,
        dir,
        &[
            "transcode",
            "mislabeled.flac",
            "--codec",
            "flac",
            "--output-file",
            "fixed.flac",
            "--manifest",
            "fixed.json",
        ],
    );
    assert_eq!(
        json(&tools, dir, &["probe", "fixed.flac", "--json"])["detected_container"],
        "flac"
    );

    success(tools.ffmpeg().current_dir(dir).args([
        "-v",
        "error",
        "-i",
        "source.wav",
        "-map",
        "0:a",
        "-map",
        "0:a",
        "-c:a",
        "alac",
        "-f",
        "ipod",
        "dual.m4a",
    ]));
    let facts = json(&tools, dir, &["probe", "--json", "dual.m4a"]);
    let streams = facts["audio_streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0]["index"], 0);
    assert_eq!(streams[1]["index"], 1);
    assert_eq!(streams[1]["codec"], "alac");
    assert_eq!(
        json(&tools, dir, &["inspect-audio", "dual.m4a"])["audio_streams"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    bbt(
        &tools,
        dir,
        &[
            "transcode",
            "dual.m4a",
            "--codec",
            "alac",
            "--container",
            "m4a",
            "--audio-only",
            "--output-file",
            "primary.m4a",
            "--manifest",
            "primary.json",
        ],
    );
    assert_eq!(
        json(&tools, dir, &["inspect-audio", "primary.m4a"])["audio_streams"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn audio_encoder_defaults_and_dts_probe_match_the_written_artifacts() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    pcm_fixture(dir);
    let caps = json(&tools, dir, &["capabilities"]);
    for (codec, extension, container) in [
        ("alac", "m4a", "mp4"),
        ("vorbis", "ogg", "ogg"),
        ("pcm_s24le", "wav", "wav"),
        ("pcm_s16be", "aiff", "aiff"),
        ("dts", "dts", "dts"),
    ] {
        if !tools.strict && caps["codecs"]["encode"][codec].is_null() {
            continue;
        }
        let mut args = vec![
            "transcode",
            "source.wav",
            "--codec",
            codec,
            "--output",
            codec,
            "--no-skip",
        ];
        if codec == "dts" {
            args.extend(["--sample-rate", "48000"]);
        }
        bbt(&tools, dir, &args);
        let target = format!("{codec}/source.{extension}");
        let facts = json(&tools, dir, &["probe", &target, "--json"]);
        assert_eq!(facts["codec"], codec);
        assert_eq!(facts["detected_container"], container);
        if codec == "dts" {
            let inspected = json(&tools, dir, &["inspect-audio", &target]);
            assert_eq!(inspected["audio_streams"][0]["codec"], "dts");
            bbt(&tools, dir, &["decode", &target, "dts-decoded.wav"]);
        }
    }
}

#[test]
fn ogg_stream_tags_follow_audio_into_file_level_tags() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    pcm_fixture(dir);
    let caps = json(&tools, dir, &["capabilities"]);
    for (codec, encoder, ext) in [
        ("vorbis", "libvorbis", "ogg"),
        ("opus", "libopus", "opus"),
        ("flac", "flac", "oga"),
    ] {
        if !tools.strict && caps["codecs"]["encode"][codec].is_null() {
            continue;
        }
        let source = format!("{codec}.{ext}");
        success(tools.ffmpeg().current_dir(dir).args([
            "-v",
            "error",
            "-i",
            "source.wav",
            "-c:a",
            encoder,
            "-metadata",
            "title=Stream title",
            "-metadata",
            "artist=Stream artist",
            "-f",
            "ogg",
            &source,
        ]));
        let (target, title) = match codec {
            "flac" => {
                bbt(
                    &tools,
                    dir,
                    &[
                        "remux",
                        &source,
                        "remux.flac",
                        "--container",
                        "flac",
                        "--tag",
                        "title=Edited title",
                    ],
                );
                ("remux.flac", "Edited title")
            }
            "vorbis" => {
                transcode(&tools, dir, &source, "mp3", "vorbis.mp3");
                ("vorbis.mp3", "Stream title")
            }
            _ => {
                transcode(&tools, dir, &source, "flac", "opus.flac");
                ("opus.flac", "Stream title")
            }
        };
        let facts = json(&tools, dir, &["inspect-audio", target]);
        assert_eq!(facts["summary"]["tags"]["title"], title);
        assert_eq!(facts["summary"]["tags"]["artist"], "Stream artist");
    }
}

#[test]
fn aiff_and_zero_priming_aac_keep_cover_bytes_and_tags() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    pcm_fixture(dir);
    let caps = json(&tools, dir, &["capabilities"]);
    if !tools.strict && !has(&caps["containers"]["write_artwork"], "aiff") {
        return;
    }
    assert!(has(&caps["containers"]["write_artwork"], "aiff"));
    assert!(!has(&caps["containers"]["write_artwork"], "mov"));
    let cover = hex::decode("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63606060f80f00010401005fe5c34b0000000049454e44ae426082").unwrap();
    fs::write(dir.join("cover.png"), &cover).unwrap();
    transcode(&tools, dir, "source.wav", "pcm_s16be", "plain.aiff");
    bbt(
        &tools,
        dir,
        &[
            "remux",
            "plain.aiff",
            "tagged.aiff",
            "--container",
            "aiff",
            "--tag",
            "title=AIFF title",
            "--artwork",
            "cover.png",
        ],
    );
    bbt(
        &tools,
        dir,
        &["remux", "tagged.aiff", "copied.aiff", "--container", "aiff"],
    );
    bbt(
        &tools,
        dir,
        &[
            "transcode",
            "tagged.aiff",
            "--codec",
            "pcm_s24be",
            "--output-file",
            "converted.aiff",
            "--manifest",
            "converted.json",
            "--no-skip",
        ],
    );
    for file in ["tagged.aiff", "copied.aiff", "converted.aiff"] {
        let facts = json(&tools, dir, &["inspect-audio", file]);
        assert_eq!(facts["summary"]["tags"]["title"], "AIFF title");
        let extracted = format!("{file}.png");
        bbt(&tools, dir, &["extract-artwork", file, &extracted]);
        assert_eq!(fs::read(dir.join(extracted)).unwrap(), cover);
    }

    fs::write(
        dir.join("chapters.txt"),
        concat!(
            ";FFMETADATA1\ntitle=Book\nartist=Author\n",
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=250\ntitle=Opening\n",
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=250\nEND=500\ntitle=Closing\n",
        ),
    )
    .unwrap();
    success(tools.ffmpeg().current_dir(dir).args([
        "-v",
        "error",
        "-i",
        "source.wav",
        "-f",
        "ffmetadata",
        "-i",
        "chapters.txt",
        "-f",
        "png_pipe",
        "-i",
        "cover.png",
        "-map",
        "0:a",
        "-map",
        "2:v",
        "-c:a",
        "aac",
        "-c:v",
        "copy",
        "-disposition:v",
        "attached_pic",
        "-map_metadata",
        "1",
        "-map_chapters",
        "1",
        "-f",
        "ipod",
        "book.m4a",
    ]));
    for (name, audio_only) in [("book.m4b", false), ("primary.m4b", true)] {
        let mut args = vec![
            "transcode",
            "book.m4a",
            "--codec",
            "aac",
            "--container",
            "ipod",
            "--extension",
            "m4b",
            "--output-file",
            name,
            "--manifest",
            "book.json",
            "--no-skip",
        ];
        if audio_only {
            args.push("--audio-only");
        }
        bbt(&tools, dir, &args);
        let facts = json(&tools, dir, &["inspect-audio", name]);
        let public = json(&tools, dir, &["probe", "--json", name]);
        assert_eq!(public["chapters"], facts["chapters"]);
        assert_eq!(public["artwork"], facts["artwork"]);
        assert_eq!(facts["summary"]["tags"]["title"], "Book");
        assert_eq!(facts["summary"]["tags"]["artist"], "Author");
        if audio_only {
            assert_eq!(facts["artwork"], serde_json::json!([]));
            assert_eq!(facts["chapters"], serde_json::json!([]));
        } else {
            assert_eq!(facts["chapters"][0]["title"], "Opening");
            assert_eq!(facts["chapters"][1]["title"], "Closing");
            bbt(&tools, dir, &["extract-artwork", name, "book-cover.png"]);
            assert_eq!(fs::read(dir.join("book-cover.png")).unwrap(), cover);
        }
        assert_eq!(
            json(&tools, dir, &["audiobook-probe", name, "--json"])["priming_samples"],
            0
        );
    }
}

#[test]
fn g726_short_final_packets_and_legacy_same_container_copies_are_valid() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    pcm_fixture(dir);
    let caps = json(&tools, dir, &["capabilities"]);
    for (codec, muxer) in [
        ("adpcm_g726", "g726"),
        ("adpcm_g726le", "g726le"),
        ("adpcm_adx", "adx"),
        ("ra_144", "rm"),
    ] {
        if !tools.strict && caps["codecs"]["encode"][codec].is_null() {
            continue;
        }
        let source = format!("source.{muxer}");
        let copied = format!("copied.{muxer}");
        let decoded = format!("decoded-{muxer}.wav");
        let mut args = vec![
            "transcode",
            "source.wav",
            "--codec",
            codec,
            "--output-file",
            &source,
            "--manifest",
            "manifest.json",
            "--no-skip",
        ];
        if codec == "ra_144" {
            args.extend(["--sample-rate", "8000", "--channels", "1"]);
        }
        bbt(&tools, dir, &args);
        let original = fs::read(dir.join(&source)).unwrap();
        if muxer.starts_with("g726") {
            assert_ne!(original.len() % 1020, 0);
        }
        bbt(
            &tools,
            dir,
            &["remux", &source, &copied, "--container", muxer],
        );
        assert_eq!(fs::read(dir.join(&copied)).unwrap(), original);
        bbt(&tools, dir, &["decode", &copied, &decoded]);
        if muxer.starts_with("g726") {
            let raw = format!("decoded-{muxer}.pcm");
            bbt(
                &tools,
                dir,
                &["remux", &decoded, &raw, "--container", "s16le"],
            );
            assert_eq!(
                fs::metadata(dir.join(raw)).unwrap().len(),
                4 * original.len() as u64
            );
        }
    }
}

#[test]
fn oma_remux_preserves_frames_tags_and_cover_art() {
    use id3::frame::EncapsulatedObject;
    use id3::{Tag, TagLike, Version};

    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let pcm = pcm_fixture(dir);
    let cover = hex::decode("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63606060f80f00010401005fe5c34b0000000049454e44ae426082").unwrap();
    let mut tag = Tag::new();
    tag.set_title("OMA fixture");
    tag.set_artist("Fixture artist");
    tag.add_frame(id3::frame::ExtendedText {
        description: "OMG_TRACK".into(),
        value: "3".into(),
    });
    tag.add_frame(EncapsulatedObject {
        mime_type: "image/png".into(),
        filename: String::new(),
        description: "OMG_FENCA1".into(),
        data: cover.clone(),
    });
    let mut prefix = Vec::new();
    tag.write_to(&mut prefix, Version::Id3v23).unwrap();
    prefix[..3].copy_from_slice(b"ea3");

    let caps = json(&tools, dir, &["capabilities"]);
    for (id, codec, encoder, raw_format, muxer, output) in [
        (3, "mp3", "libmp3lame", "mp3", "mp3", "result.mp3"),
        (2, "aac", "aac", "adts", "ipod", "result.m4a"),
        (4, "pcm_s16be", "pcm_s16be", "s16be", "aiff", "result.aiff"),
    ] {
        if !tools.strict && caps["codecs"]["encode"][codec].is_null() {
            continue;
        }
        let mut raw_args = vec!["-f", raw_format];
        if codec == "mp3" {
            raw_args.extend(["-write_xing", "0", "-id3v2_version", "0"]);
        }
        let mut encode = tools.ffmpeg();
        encode.current_dir(dir).args([
            "-v",
            "error",
            "-xerror",
            "-i",
            "source.wav",
            "-c:a",
            encoder,
        ]);
        if codec == "mp3" {
            encode.args(["-q:a", "4"]);
        }
        let audio = if codec == "pcm_s16be" {
            // A valid final 64-byte OMA read after a full 1024-byte read.
            pcm[..1088]
                .chunks_exact(2)
                .flat_map(|pair| [pair[1], pair[0]])
                .collect()
        } else {
            success(encode.args(&raw_args).arg("pipe:1")).stdout
        };
        assert_ne!(audio.len() % 1024, 0);
        let mut header = [0; 96];
        header[..8].copy_from_slice(b"EA3\x02\0\x60\xff\xff");
        header[32] = id;
        let mut source = prefix.clone();
        source.extend_from_slice(&header);
        source.extend_from_slice(&audio);
        fs::write(dir.join("source.oma"), &source).unwrap();

        bbt(
            &tools,
            dir,
            &["remux", "source.oma", output, "--container", muxer],
        );
        let facts = json(&tools, dir, &["inspect-audio", output]);
        assert_eq!(facts["audio_streams"][0]["codec"], codec);
        let tags = &facts["summary"]["tags"];
        assert_eq!(tags["title"], "OMA fixture");
        assert_eq!(tags["artist"], "Fixture artist");
        assert_eq!(tags["track"], "3");
        let picture = format!("{output}.png");
        bbt(&tools, dir, &["extract-artwork", output, &picture]);
        assert_eq!(fs::read(dir.join(picture)).unwrap(), cover);
        let copied = success(
            tools
                .ffmpeg()
                .current_dir(dir)
                .args([
                    "-v", "error", "-xerror", "-i", output, "-map", "0:a:0", "-c:a", "copy",
                ])
                .args(&raw_args)
                .arg("pipe:1"),
        );
        assert_eq!(copied.stdout, audio);
        success(tools.ffmpeg().current_dir(dir).args([
            "-v", "error", "-xerror", "-i", output, "-map", "0:a:0", "-f", "null", "-",
        ]));

        if codec == "aac" {
            let packet_data: Value = serde_json::from_slice(
                &success(tools.ffprobe().current_dir(dir).args([
                    "-v",
                    "error",
                    "-select_streams",
                    "a:0",
                    "-show_entries",
                    "packet=dts,duration",
                    "-of",
                    "json",
                    output,
                ]))
                .stdout,
            )
            .unwrap();
            let packets = packet_data["packets"].as_array().unwrap();
            assert!(packets.len() > 1);
            for pair in packets.windows(2) {
                let next_dts =
                    pair[0]["dts"].as_i64().unwrap() + pair[0]["duration"].as_i64().unwrap();
                assert_eq!(pair[1]["dts"], next_dts);
            }
        }

        assert_eq!(fs::read(dir.join("source.oma")).unwrap(), source);
        let error = if codec == "pcm_s16be" {
            source.pop();
            "incomplete sample frame"
        } else {
            source[prefix.len() + 6..prefix.len() + 8].fill(0);
            "protected OMA"
        };
        fs::write(dir.join("invalid.oma"), source).unwrap();
        let target = format!("invalid.{output}");
        let rejected = tools
            .bbt()
            .current_dir(dir)
            .args(["remux", "invalid.oma", &target, "--container", muxer])
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains(error));
        assert!(!dir.join(target).exists());
    }
}
