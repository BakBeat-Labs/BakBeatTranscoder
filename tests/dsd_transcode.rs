// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, you can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

use common::Toolchain;
use serde_json::Value;

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn dsd_tools() -> Option<Toolchain> {
    let tools = Toolchain::media()?;
    let decoders = success(
        tools
            .ffmpeg()
            .args(["-hide_banner", "-decoders"])
            .output()
            .unwrap(),
    );
    for decoder in ["dsd_lsbf_planar", "dsd_msbf_planar", "dsd_msbf", "dst"] {
        if !String::from_utf8_lossy(&decoders)
            .split_whitespace()
            .any(|word| word == decoder)
        {
            assert!(!tools.strict, "distribution is missing {decoder}");
            eprintln!("[bbt-tests] SKIP DSD conversion: FFmpeg is missing {decoder}");
            return None;
        }
    }
    Some(tools)
}

fn probe(tools: &Toolchain, path: &Path) -> Value {
    serde_json::from_slice(&success(
        tools
            .ffprobe()
            .args([
                "-v",
                "error",
                "-show_format",
                "-show_streams",
                "-show_chapters",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap(),
    ))
    .unwrap()
}

fn transcode(
    tools: &Toolchain,
    input: &Path,
    output: &Path,
    codec: &str,
    container: &str,
    extra: &[&str],
) -> Output {
    tools
        .bbt()
        .args(["--json", "transcode"])
        .arg(input)
        .args(["--codec", codec, "--container", container, "--output"])
        .arg(output.parent().unwrap())
        .arg("--output-file")
        .arg(output)
        .args(extra)
        .output()
        .unwrap()
}

fn dsd_silence_dsf(rate: u32, lsb_first: bool) -> Vec<u8> {
    let block_size = 4096u32;
    let packed_bytes = rate / 8 / 5;
    let payload_size = u64::from(packed_bytes.div_ceil(block_size) * block_size * 2);
    let mut file = b"DSD ".to_vec();
    file.extend(28u64.to_le_bytes());
    file.extend((92 + payload_size).to_le_bytes());
    file.extend(0u64.to_le_bytes());
    file.extend(b"fmt ");
    file.extend(52u64.to_le_bytes());
    for field in [1, 0, 2, 2, rate, if lsb_first { 1 } else { 8 }] {
        file.extend(field.to_le_bytes());
    }
    file.extend((u64::from(packed_bytes) * 8).to_le_bytes());
    file.extend(block_size.to_le_bytes());
    file.extend(0u32.to_le_bytes());
    file.extend(b"data");
    file.extend((12 + payload_size).to_le_bytes());
    file.resize(92 + payload_size as usize, 0x69);
    file
}

fn iff_chunk(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut chunk = tag.to_vec();
    chunk.extend((payload.len() as u64).to_be_bytes());
    chunk.extend(payload);
    if payload.len() % 2 != 0 {
        chunk.push(0);
    }
    chunk
}

fn dsdiff(rate: u32, dst: bool, surround: bool) -> Vec<u8> {
    dsdiff_with_id3(rate, dst, surround, &[], &[])
}

fn dsdiff_with_id3(
    rate: u32,
    dst: bool,
    surround: bool,
    property_chunks: &[u8],
    trailing_chunks: &[u8],
) -> Vec<u8> {
    let mut props = b"SND ".to_vec();
    props.extend(iff_chunk(b"FS  ", &rate.to_be_bytes()));
    let channels: &[u8] = if surround {
        b"\0\x06MLFTMRGTC   LFE LS  RS  "
    } else {
        b"\0\x02SLFTSRGT"
    };
    props.extend(iff_chunk(b"CHNL", channels));
    let compression = if dst { b"DST " } else { b"DSD " };
    props.extend(iff_chunk(b"CMPR", compression));
    props.extend_from_slice(property_chunks);
    let mut form = b"DSD ".to_vec();
    form.extend(iff_chunk(b"FVER", &[1, 5, 0, 0]));
    form.extend(iff_chunk(b"PROP", &props));
    form.extend(iff_chunk(
        b"DIIN",
        &[
            iff_chunk(b"DITI", b"\0\0\0\x0bBBT fixture"),
            iff_chunk(b"DIAR", b"\0\0\0\x16Original master artist"),
        ]
        .concat(),
    ));
    if dst {
        let mut stream = iff_chunk(b"FRTE", &[0, 0, 0, 15, 0, 75]);
        // Shared segmentation, mapping and tables, one predictor coefficient
        // of +1, and a probability table of [1]. The arithmetic payload is
        // all zero bits, selecting residual 1 and alternating the output bits.
        let header = [
            (0b11111100u16, 8),
            (0, 7),
            (0, 1),
            (1, 9),
            (0, 6),
            (0, 1),
            (0, 7),
            (0, 1),
        ];
        let mut frame = vec![0u8; 256];
        let mut offset = 0;
        for (value, width) in header {
            for bit in (0..width).rev() {
                frame[offset / 8] |= (((value >> bit) & 1) as u8) << (7 - offset % 8);
                offset += 1;
            }
        }
        for _ in 0..15 {
            stream.extend(iff_chunk(b"DSTF", &frame));
        }
        form.extend(iff_chunk(b"DST ", &stream));
    } else {
        form.extend(iff_chunk(
            b"DSD ",
            &vec![0x69; (rate / 8 / 5 * u32::from(channels[1])) as usize],
        ));
    }
    form.extend_from_slice(trailing_chunks);
    iff_chunk(b"FRM8", &form)
}

fn repro_id3(frames: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut payload = Vec::new();
    for (id, data) in frames {
        payload.extend_from_slice(*id);
        payload.extend_from_slice(&(data.len() as u32).to_be_bytes());
        payload.extend_from_slice(&[0, 0]);
        payload.extend_from_slice(data);
    }
    let mut tag = b"ID3\x03\0\0".to_vec();
    for shift in [21, 14, 7, 0] {
        tag.push(((payload.len() >> shift) & 0x7f) as u8);
    }
    tag.extend(payload);
    tag
}

#[test]
fn dsdiff_repro_reads_root_and_property_id3_ahead_of_diin_and_extracts_apic() {
    let Some(tools) = dsd_tools() else { return };
    let temp = tempfile::tempdir().unwrap();
    // Same 1x1 PNG and ID3 title/artist as the root/PROP DFF repro.
    let png = hex::decode(concat!(
        "89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c02",
        "0000000b4944415478da63fcff1f0003030200efe302280000000049454e44ae426082"
    ))
    .unwrap();
    let apic = [b"\0image/png\0\x03\0".as_slice(), &png].concat();
    let tag = repro_id3(&[
        (b"TIT2", b"\0Edited title"),
        (b"TPE1", b"\0Edited artist"),
        (b"APIC", &apic),
    ]);
    let nested = iff_chunk(
        b"ID3 ",
        &repro_id3(&[
            (b"TIT2", b"\0Older property title"),
            (b"TALB", b"\0Property album"),
        ]),
    );
    for (dst, codec) in [(false, "dsd_msbf"), (true, "dst")] {
        for (name, props, trailing, title, artist, album, artwork) in [
            (
                "native-only",
                vec![],
                vec![],
                "BBT fixture",
                "Original master artist",
                None,
                false,
            ),
            (
                "root-after",
                vec![],
                iff_chunk(b"ID3 ", &tag),
                "Edited title",
                "Edited artist",
                None,
                true,
            ),
            (
                "root-lower",
                vec![],
                iff_chunk(b"id3 ", &tag),
                "Edited title",
                "Edited artist",
                None,
                true,
            ),
            (
                "prop-with-diin",
                iff_chunk(b"ID3 ", &tag),
                vec![],
                "Edited title",
                "Edited artist",
                None,
                true,
            ),
            (
                "both",
                nested.clone(),
                iff_chunk(b"ID3 ", &tag),
                "Edited title",
                "Edited artist",
                Some("Property album"),
                true,
            ),
        ] {
            let input = temp.path().join(format!("{codec}-{name}.dff"));
            let bytes = dsdiff_with_id3(2_822_400, dst, false, &props, &trailing);
            fs::write(&input, &bytes).unwrap();
            let probe: Value = serde_json::from_slice(&success(
                tools
                    .bbt()
                    .args(["probe", "--json"])
                    .arg(&input)
                    .output()
                    .unwrap(),
            ))
            .unwrap();
            assert_eq!(probe["codec"], codec, "{name}");
            assert_eq!(probe["dsd"]["sample_rate_hz"], 2_822_400, "{name}");
            assert_eq!(probe["duration_secs"], 0.2, "{name}");
            assert_eq!(probe["tags"]["title"], title, "{name}");
            assert_eq!(probe["tags"]["artist"], artist, "{name}");
            assert_eq!(probe["tags"]["album"].as_str(), album, "{name}");
            assert_eq!(probe["has_artwork"], artwork, "{name}");

            let output = input.with_extension("png");
            let extracted = tools
                .bbt()
                .arg("extract-artwork")
                .arg(&input)
                .arg(&output)
                .output()
                .unwrap();
            if artwork {
                success(extracted);
                assert_eq!(fs::read(output).unwrap(), png, "{name}");
            } else {
                assert!(!extracted.status.success(), "{name}");
                assert!(!output.exists(), "{name}");
            }
            assert_eq!(fs::read(&input).unwrap(), bytes, "{name}");
        }
    }
}

#[test]
fn converts_raw_and_dst_dsd_through_the_normal_cli() {
    let Some(tools) = dsd_tools() else { return };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    for (name, bytes, expected_codec) in [
        (
            "renamed.bin",
            dsd_silence_dsf(2_822_400, true),
            "dsd_lsbf_planar",
        ),
        (
            "msb.dsf",
            dsd_silence_dsf(22_579_200, false),
            "dsd_msbf_planar",
        ),
        ("raw.dff", dsdiff(2_822_400, false, false), "dsd_msbf"),
        ("compressed.dff", dsdiff(2_822_400, true, false), "dst"),
    ] {
        let input = dir.join(name);
        fs::write(&input, bytes).unwrap();
        let inspected: Value = serde_json::from_slice(&success(
            tools
                .bbt()
                .args(["--json", "probe"])
                .arg(&input)
                .output()
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(inspected["codec"], expected_codec);
        assert!(inspected["sample_rate_hz"].is_null());

        for (codec, container, measured_codec, rate, depth) in [
            ("flac", "flac", "flac", "88200", Some("24")),
            ("alac", "m4a", "alac", "88200", Some("24")),
            ("pcm_s24le", "wav", "pcm_s24le", "88200", Some("24")),
            ("mp3", "mp3", "mp3", "44100", None),
            ("aac", "m4a", "aac", "44100", None),
        ] {
            let output = dir.join(format!("{name}-{codec}.{container}"));
            success(transcode(&tools, &input, &output, codec, container, &[]));
            let measured = probe(&tools, &output);
            let stream = &measured["streams"][0];
            assert_eq!(stream["codec_name"], measured_codec);
            assert_eq!(stream["sample_rate"], rate);
            assert_eq!(stream["channels"], 2);
            if let Some(depth) = depth {
                assert_eq!(stream["bits_per_raw_sample"], depth);
            }
            if expected_codec == "dsd_msbf" || expected_codec == "dst" {
                assert_eq!(measured["format"]["tags"]["title"], "BBT fixture");
            }
            success(
                tools
                    .ffmpeg()
                    .args(["-v", "error", "-xerror", "-i"])
                    .arg(output)
                    .args(["-map", "0:a:0", "-f", "null", "-"])
                    .output()
                    .unwrap(),
            );
        }
    }

    let input = dir.join("truncated.dsf");
    let mut truncated = dsd_silence_dsf(2_822_400, true);
    truncated.truncate(truncated.len() / 2);
    fs::write(&input, truncated).unwrap();
    let output = dir.join("truncated.flac");
    assert!(!transcode(&tools, &input, &output, "flac", "flac", &[])
        .status
        .success());
    assert!(!output.exists());
}

#[test]
fn preserves_dsd_surround_or_downmixes_on_request() {
    let Some(tools) = dsd_tools() else { return };
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("surround.dff");
    fs::write(&input, dsdiff(2_822_400, false, true)).unwrap();

    let flac = temp.path().join("surround.flac");
    success(transcode(
        &tools,
        &input,
        &flac,
        "flac",
        "flac",
        &["--sample-rate", "48000", "--bit-depth", "16"],
    ));
    let output = probe(&tools, &flac);
    assert_eq!(output["streams"][0]["channel_layout"], "5.1(side)");
    assert_eq!(output["streams"][0]["sample_rate"], "48000");
    assert_eq!(output["streams"][0]["bits_per_raw_sample"], "16");

    let mp3 = temp.path().join("mixed.mp3");
    let rejected = transcode(&tools, &input, &mp3, "mp3", "mp3", &[]);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("MP3 supports mono or stereo"));
    success(transcode(
        &tools,
        &input,
        &mp3,
        "mp3",
        "mp3",
        &["--channels", "2"],
    ));
    assert_eq!(
        probe(&tools, &mp3)["streams"][0]["channel_layout"],
        "stereo"
    );

    let adts = temp.path().join("mixed.aac");
    success(transcode(
        &tools,
        &input,
        &adts,
        "aac",
        "aac",
        &["--channels", "2"],
    ));
    assert_eq!(probe(&tools, &adts)["streams"][0]["codec_name"], "aac");
    success(
        tools
            .bbt()
            .args(["--json", "verify"])
            .arg(temp.path().join("manifest.json"))
            .output()
            .unwrap(),
    );
}

#[test]
fn sync_conversion_uses_the_same_dff_metadata_as_probe_and_artwork_extraction() {
    let Some(tools) = dsd_tools() else { return };
    let temp = tempfile::tempdir().unwrap();
    let png = hex::decode(concat!(
        "89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c02",
        "0000000b4944415478da63fcff1f0003030200efe302280000000049454e44ae426082"
    ))
    .unwrap();
    let apic = [b"\0image/png\0\x03\0".as_slice(), &png].concat();
    let root_frames: &[(&[u8; 4], &[u8])] = &[
        (b"TIT2", b"\0Edited title"),
        (b"TPE1", b"\0Edited artist"),
        (b"TALB", b"\0Edited album"),
        (b"TPE2", b"\0Album artist"),
        (b"TCOM", b"\0Composer"),
        (b"TPE3", b"\0Conductor"),
        (b"TRCK", b"\x003/12"),
        (b"TPOS", b"\x002/3"),
        (b"TYER", b"\x002026"),
        (b"TIT1", b"\0Grouping"),
        (b"TCON", b"\0Jazz"),
        (b"TBPM", b"\x00103"),
        (b"TCMP", b"\x001"),
        (b"COMM", b"\0fra\0Other language"),
        (b"COMM", b"\0eng\0Edited comment"),
        (b"USLT", b"\0eng\0Edited lyrics"),
        (b"APIC", &apic),
        (b"TXXX", b"\0Mastering\0Edition A"),
    ];
    let old_tag = iff_chunk(
        b"ID3 ",
        &repro_id3(&[
            (b"TCMP", b"\x000"),
            (b"COMM", b"\0eng\0Old nested comment"),
            (b"USLT", b"\0eng\0Old nested lyrics"),
        ]),
    );
    let expected = [
        ("title", "Edited title"),
        ("artist", "Edited artist"),
        ("album", "Edited album"),
        ("album_artist", "Album artist"),
        ("composer", "Composer"),
        ("conductor", "Conductor"),
        ("track", "3/12"),
        ("disc", "2/3"),
        ("date", "2026"),
        ("grouping", "Grouping"),
        ("genre", "Jazz"),
        ("bpm", "103"),
        ("compilation", "1"),
        ("comment", "Edited comment"),
        ("lyrics", "Edited lyrics"),
    ];
    for (dst, name) in [(false, "raw"), (true, "dst")] {
        let mut chapter = b"ch1\0".to_vec();
        chapter.extend_from_slice(&0_u32.to_be_bytes());
        chapter.extend_from_slice(&150_u32.to_be_bytes());
        chapter.extend_from_slice(&u64::MAX.to_be_bytes());
        let title = b"\0First chapter";
        chapter.extend_from_slice(b"TIT2");
        chapter.extend_from_slice(&(title.len() as u32).to_be_bytes());
        chapter.extend_from_slice(&[0, 0]);
        chapter.extend_from_slice(title);
        let mut tagged = root_frames.to_vec();
        tagged.push((b"CHAP", &chapter));
        let root = iff_chunk(b"ID3 ", &repro_id3(&tagged));
        let original = dsdiff_with_id3(2_822_400, dst, false, &old_tag, &root);
        let input = temp.path().join(format!("{name}.dff"));
        fs::write(&input, &original).unwrap();
        let inspected: Value = serde_json::from_slice(&success(
            tools
                .bbt()
                .args(["probe", "--json"])
                .arg(&input)
                .output()
                .unwrap(),
        ))
        .unwrap();
        for (key, value) in expected {
            assert_eq!(inspected["tags"][key], value, "{name}: {key}");
        }
        assert_eq!(inspected["tags"]["comment-fra"], "Other language");
        assert_eq!(inspected["tags"]["txxx:mastering"], "Edition A");
        assert!(inspected["tags"]["comment-eng"].is_null());
        assert!(inspected["tags"]["lyrics-eng"].is_null());
        assert!(inspected["container_tags"]["comment-eng"].is_string());
        assert_eq!(inspected["chapters"][0]["title"], "First chapter");
        assert_eq!(inspected["chapters"][0]["end_secs"], 0.15);

        assert_eq!(inspected["has_chapters"], true);

        for (codec, container) in [("flac", "flac"), ("alac", "m4a"), ("mp3", "mp3")] {
            let output = temp.path().join(format!("{name}.{container}"));
            success(transcode(&tools, &input, &output, codec, container, &[]));
            let json = probe(&tools, &output);
            let fields = if container == "flac" {
                expected.len()
            } else {
                4
            };
            for (key, value) in expected.into_iter().take(fields) {
                let tags = json["format"]["tags"].as_object().unwrap();
                let observed = tags.iter().find(|(name, _)| name.eq_ignore_ascii_case(key));
                assert_eq!(
                    observed.map(|(_, value)| value.as_str().unwrap()),
                    Some(value),
                    "{name}.{container}: {key}"
                );
            }
            if container == "m4a" {
                let chapters = json["chapters"].as_array().unwrap();
                assert_eq!(chapters.len(), 1, "{name}.{container}");
                assert_eq!(chapters[0]["start_time"], "0.000000", "{name}.{container}");
                assert_eq!(
                    chapters[0]["tags"]["title"], "First chapter",
                    "{name}.{container}"
                );
            }
            let cover = temp.path().join(format!("{name}-{container}.png"));
            success(
                tools
                    .bbt()
                    .arg("extract-artwork")
                    .arg(&output)
                    .arg(&cover)
                    .output()
                    .unwrap(),
            );
            assert_eq!(fs::read(cover).unwrap(), png, "{name}.{container}");
        }

        // A broken optional tag must not block inspection/decoding of valid sound data.
        let malformed = iff_chunk(b"ID3 ", b"ID3\x03\0\0\0\0\x01\0");
        fs::write(
            temp.path().join("malformed.dff"),
            dsdiff_with_id3(2_822_400, dst, false, &[], &malformed),
        )
        .unwrap();
        let fallback: Value = serde_json::from_slice(&success(
            tools
                .bbt()
                .args(["probe", "--json"])
                .arg(temp.path().join("malformed.dff"))
                .output()
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(fallback["tags"]["title"], "BBT fixture");
        assert_eq!(fallback["duration_secs"], 0.2);
        assert_eq!(fs::read(input).unwrap(), original);
    }
}

fn public_dsd_inspection(
    tools: &Toolchain,
    path: &Path,
    layout: Option<&str>,
    channels: u8,
) -> Value {
    let probe: Value = serde_json::from_slice(&success(
        tools
            .bbt()
            .args(["probe", "--json"])
            .arg(path)
            .output()
            .unwrap(),
    ))
    .unwrap();
    let inspect: Value = serde_json::from_slice(&success(
        tools.bbt().arg("inspect-audio").arg(path).output().unwrap(),
    ))
    .unwrap();
    assert_eq!(probe["audio_streams"].as_array().unwrap().len(), 1);
    assert_eq!(probe["audio_streams"], inspect["audio_streams"]);
    assert_eq!(probe["dsd"], inspect["summary"]["dsd"]);
    let stream = &probe["audio_streams"][0];
    for facts in [&probe, stream, &probe["dsd"]] {
        assert_eq!(
            facts.get("channel_layout"),
            Some(&serde_json::json!(layout))
        );
    }
    for facts in [&probe, stream] {
        assert_eq!(facts["channels"], channels);
        assert_eq!(
            facts["channel_layout_status"],
            if layout.is_some() { "known" } else { "unknown" }
        );
        assert!(facts.get("sample_rate_hz").unwrap().is_null());
        assert!(facts.get("bits_per_sample").unwrap().is_null());
    }
    assert_eq!(stream["dsd"], probe["dsd"]);
    assert_eq!(stream["duration_secs"], probe["duration_secs"]);
    assert_eq!(probe["dsd"]["sample_rate_hz"], 2_822_400);
    probe
}

#[test]
fn inspection_serializes_declared_dsd_layouts_and_preserves_unresolved_speakers() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let demuxers = success(
        tools
            .ffprobe()
            .args(["-hide_banner", "-demuxers"])
            .output()
            .unwrap(),
    );
    for demuxer in ["dsf", "iff"] {
        if !String::from_utf8_lossy(&demuxers)
            .split_whitespace()
            .any(|word| word == demuxer)
        {
            assert!(!tools.strict, "distribution is missing {demuxer}");
            eprintln!("[bbt-tests] SKIP DSD inspection: ffprobe is missing {demuxer}");
            return;
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let dsf = dir.path().join("fixture.dsf");
    let mut bytes = dsd_silence_dsf(2_822_400, true);
    for (channel_type, layout) in [(2_u32, Some("stereo")), (0, None)] {
        bytes[48..52].copy_from_slice(&channel_type.to_le_bytes());
        fs::write(&dsf, &bytes).unwrap();
        let facts = public_dsd_inspection(&tools, &dsf, layout, 2);
        assert_eq!(facts["dsd"]["channel_type"], channel_type);
        assert!(facts["dsd"].get("channel_ids").is_none());
    }

    let dff = dir.path().join("fixture.dff");
    for (dst, compression) in [(false, "raw"), (true, "dst")] {
        fs::write(&dff, dsdiff(2_822_400, dst, false)).unwrap();
        let facts = public_dsd_inspection(&tools, &dff, Some("stereo"), 2);
        assert_eq!(facts["dsd"]["compression"], compression);
        assert_eq!(
            facts["dsd"]["channel_ids"],
            serde_json::json!(["SLFT", "SRGT"])
        );
        assert_eq!(facts["dsd"].get("loudspeaker_config"), None);
        assert_eq!(
            facts["audio_streams"][0]["bit_rate_bps"].as_u64(),
            (!dst).then_some(5_644_800)
        );
    }

    let mut surround = dsdiff(2_822_400, false, true);
    fs::write(&dff, &surround).unwrap();
    let facts = public_dsd_inspection(&tools, &dff, Some("5.1(side)"), 6);
    assert_eq!(
        facts["dsd"]["channel_ids"],
        serde_json::json!(["MLFT", "MRGT", "C   ", "LFE ", "LS  ", "RS  "])
    );
    let index = surround
        .windows(4)
        .position(|bytes| bytes == b"LS  ")
        .unwrap();
    surround[index..index + 8].copy_from_slice(b"RS  LS  ");
    fs::write(&dff, &surround).unwrap();
    let facts = public_dsd_inspection(&tools, &dff, None, 6);
    assert_eq!(facts["dsd"]["channel_ids"][4], "RS  ");

    let lsco = iff_chunk(b"LSCO", &4u16.to_be_bytes());
    let conflicting = dsdiff_with_id3(2_822_400, false, false, &lsco, &[]);
    fs::write(&dff, conflicting).unwrap();
    let facts = public_dsd_inspection(&tools, &dff, None, 2);
    assert_eq!(facts["dsd"]["loudspeaker_config"], 4);
    assert_eq!(facts["duration_secs"], 0.2);
}

#[test]
#[ignore = "requires the locally authorized Genesis SACD extractions"]
fn genesis_dsf_extractions_match_container_channel_types() {
    use std::io::Read;
    use std::path::PathBuf;

    let tools = Toolchain::media().expect("Genesis regression requires the selected toolchain");
    let root =
        PathBuf::from(std::env::var_os("BBT_GENESIS_DSF_ROOT").expect("set BBT_GENESIS_DSF_ROOT"));
    for (directory, channel_type, layout, channels) in [
        ("2ch/Genesis/Stereo", 2, "stereo", 2),
        ("5.1ch/Genesis/6ch", 7, "5.1", 6),
    ] {
        let mut count = 0;
        for entry in fs::read_dir(root.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("dsf") {
                continue;
            }
            let mut header = [0; 60];
            fs::File::open(&path)
                .unwrap()
                .read_exact(&mut header)
                .unwrap();
            let field = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
            assert_eq!(&header[28..32], b"fmt ");
            assert_eq!(field(48), channel_type);
            assert_eq!(field(52), u32::from(channels));
            assert_eq!(field(56), 2_822_400);
            let direct: Value = serde_json::from_slice(&success(
                tools
                    .ffprobe()
                    .args([
                        "-v",
                        "error",
                        "-nofind_stream_info",
                        "-select_streams",
                        "a:0",
                        "-show_entries",
                        "stream=channels,channel_layout",
                        "-of",
                        "json",
                    ])
                    .arg(&path)
                    .output()
                    .unwrap(),
            ))
            .unwrap();
            assert_eq!(direct["streams"][0]["channel_layout"], layout);
            assert_eq!(direct["streams"][0]["channels"], channels);
            let facts = public_dsd_inspection(&tools, &path, Some(layout), channels);
            assert_eq!(facts["dsd"]["channel_type"], channel_type);
            assert_eq!(facts["tags"]["artist"], "Genesis");
            count += 1;
        }
        assert_eq!(count, 9, "{directory}");
    }
}
