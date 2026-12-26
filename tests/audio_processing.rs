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
