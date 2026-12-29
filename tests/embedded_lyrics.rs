// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use std::{fs, path::Path};

use common::Toolchain;
use serde_json::{json, Value};

const TEXT: &str = "朝の空 🌤\r\nDeuxième ligne\n";
const LRC: &str = "[offset:-125]\r\n[00:00.25][00:01.43]月 🌙\n[00:02.00]終わり";
const OTHER: &str = "Une autre version\n";

fn synchsafe(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7f) as u8)
}

fn frame(id: &[u8; 4], value: &[u8]) -> Vec<u8> {
    [id, &synchsafe(value.len())[..], &[0, 0], value].concat()
}

fn id3(frames: &[Vec<u8>]) -> Vec<u8> {
    let frames = frames.concat();
    [b"ID3\x04\0\0".as_slice(), &synchsafe(frames.len()), &frames].concat()
}

fn uslt(language: &[u8; 3], description: &str, text: &str) -> Vec<u8> {
    frame(
        b"USLT",
        &[
            &[3],
            language.as_slice(),
            description.as_bytes(),
            &[0],
            text.as_bytes(),
        ]
        .concat(),
    )
}

fn sylt(unit: u8, content: u8, description: &str, cues: &[(&str, u32)]) -> Vec<u8> {
    let mut data = [
        b"\x03jpn".as_slice(),
        &[unit, content],
        description.as_bytes(),
        &[0],
    ]
    .concat();
    for &(text, timestamp) in cues {
        data.extend_from_slice(text.as_bytes());
        data.push(0);
        data.extend(timestamp.to_be_bytes());
    }
    frame(b"SYLT", &data)
}

fn ape(items: &[(&str, &str)]) -> Vec<u8> {
    let mut data = Vec::new();
    for &(key, value) in items {
        data.extend((value.len() as u32).to_le_bytes());
        data.extend([0; 4]);
        data.extend(key.as_bytes());
        data.push(0);
        data.extend(value.as_bytes());
    }
    let size = (data.len() as u32 + 32).to_le_bytes();
    data.extend(b"APETAGEX");
    data.extend(2000_u32.to_le_bytes());
    data.extend(size);
    data.extend((items.len() as u32).to_le_bytes());
    data.extend([0; 12]);
    data
}

fn encode(tools: &Toolchain, dir: &Path, name: &str, options: &[&str]) -> Vec<u8> {
    let wav = dir.join("source.wav");
    common::fixtures::write_tone_wav(&wav, 44100, 2, 8820);
    let output = dir.join(name);
    let result = tools
        .ffmpeg()
        .args(["-v", "error", "-nostdin", "-y", "-i"])
        .arg(&wav)
        .args(options)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::read(output).unwrap()
}

fn inspect(tools: &Toolchain, path: &Path, bytes: &[u8]) -> (Value, Value) {
    fs::write(path, bytes).unwrap();
    let run = |args: &[&str]| {
        let result = tools.bbt().args(args).arg(path).output().unwrap();
        assert!(
            result.status.success(),
            "{path:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(path).unwrap(), bytes, "{path:?} changed");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let probe = run(&["probe", "--json"]);
    let audio = run(&["inspect-audio"]);
    assert_eq!(audio["schema_version"], 1);
    assert!(probe["embedded_lyrics"].is_array());
    assert_eq!(
        audio["embedded_lyrics"],
        audio["summary"]["embedded_lyrics"]
    );
    assert_eq!(probe["embedded_lyrics"], audio["embedded_lyrics"]);
    (probe, audio)
}

fn text(mechanism: &str, field: &str, text: &str) -> Value {
    json!({"kind":"text", "source":{"mechanism":mechanism, "field":field}, "text":text})
}

#[test]
fn mp3_preserves_conflicting_frames_and_raw_timing_alongside_ape() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mp3 = encode(
        &tools,
        dir.path(),
        "source.mp3",
        &["-id3v2_version", "0", "-write_xing", "0"],
    );
    let ordinary = id3(&[uslt(b"eng", "", LRC)]);
    let (probe, audio) = inspect(
        &tools,
        &dir.path().join("ordinary.mp3"),
        &[ordinary, mp3.clone()].concat(),
    );
    assert_eq!(probe["tags"]["lyrics"], LRC);
    assert_eq!(audio["summary"]["tags"]["lyrics-eng"], LRC);
    assert_eq!(
        probe["embedded_lyrics"],
        json!([{
            "kind":"text", "text":LRC, "source":{"mechanism":"id3v2","field":"USLT"},
            "language":"eng","description":""
        }])
    );

    let frames = id3(&[
        uslt(b"eng", "", LRC),
        uslt(b"eng", "", TEXT),
        uslt(b"fra", "édition", OTHER),
        sylt(2, 1, "歌詞 🌙", &[("朝\r\n", 0), ("空 🌤", 431)]),
        sylt(1, 5, "accords", &[("C", 3), (" G", u32::MAX)]),
        sylt(2, 8, "歌詞 🌙", &[("cover.png", 431)]),
        frame(
            b"TXXX",
            &[b"\x03Lyrics\0".as_slice(), OTHER.as_bytes()].concat(),
        ),
    ]);
    let apes = ape(&[("LYRICS", "ape one\0ape two 🎵"), ("Lyrics", OTHER)]);
    let mut id3v1 = [0; 128];
    id3v1[..3].copy_from_slice(b"TAG");
    let (probe, _) = inspect(
        &tools,
        &dir.path().join("conflicting.mp3"),
        &[frames, mp3, apes, id3v1.to_vec()].concat(),
    );
    let entries = probe["embedded_lyrics"].as_array().unwrap();
    assert_eq!(entries.len(), 10);
    assert_eq!(entries[0]["text"], LRC);
    assert_eq!(entries[1]["text"], TEXT);
    assert_eq!(
        entries[2],
        json!({
            "kind":"text", "text":OTHER, "source":{"mechanism":"id3v2","field":"USLT"},
            "language":"fra","description":"édition"
        })
    );
    assert_eq!(
        entries[3],
        json!({
            "kind":"synchronized", "source":{"mechanism":"id3v2","field":"SYLT"},
            "language":"jpn","description":"歌詞 🌙", "content_type":1,
            "timing":{"format_code":2,"reference":"file_start","unit":"milliseconds"},
            "cues":[{"text":"朝\r\n","timestamp":0},{"text":"空 🌤","timestamp":431}]
        })
    );
    assert_eq!(
        entries[4],
        json!({
            "kind":"synchronized", "source":{"mechanism":"id3v2","field":"SYLT"},
            "language":"jpn","description":"accords", "content_type":5,
            "timing":{"format_code":1,"reference":"file_start","unit":"mpeg_frames"},
            "cues":[{"text":"C","timestamp":3},{"text":" G","timestamp":u32::MAX}]
        })
    );
    assert_eq!(entries[5]["content_type"], 8);
    assert_eq!(
        entries[6]["source"],
        json!({"mechanism":"id3v2", "field":"TXXX", "name":"Lyrics"})
    );
    assert_eq!(
        entries[7..],
        [
            text("ape", "LYRICS", "ape one"),
            text("ape", "LYRICS", "ape two 🎵"),
            text("ape", "Lyrics", OTHER)
        ]
    );
}

fn dsf(tag: &[u8]) -> Vec<u8> {
    let block_size = 4096_u32;
    let metadata_offset = 92 + 2 * u64::from(block_size);
    let mut data = b"DSD ".to_vec();
    data.extend(28_u64.to_le_bytes());
    data.extend((metadata_offset + tag.len() as u64).to_le_bytes());
    data.extend(metadata_offset.to_le_bytes());
    data.extend(b"fmt ");
    data.extend(52_u64.to_le_bytes());
    for value in [1, 0, 2, 2, 2_822_400, 1] {
        data.extend((value as u32).to_le_bytes());
    }
    data.extend((8 * u64::from(block_size)).to_le_bytes());
    data.extend(block_size.to_le_bytes());
    data.extend([0; 4]);
    data.extend(b"data");
    data.extend((12 + 2 * u64::from(block_size)).to_le_bytes());
    data.resize(metadata_offset as usize, 0x69);
    data.extend_from_slice(tag);
    data
}

#[test]
fn dsf_pointer_and_wave_chunks_expose_id3() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let tag = id3(&[uslt(b"eng", "", TEXT), sylt(2, 1, "DSF", &[("歌", 14)])]);
    let (dsf, _) = inspect(&tools, &dir.path().join("input.dsf"), &dsf(&tag));
    assert_eq!(dsf["embedded_lyrics"][0]["text"], TEXT);
    assert_eq!(
        dsf["embedded_lyrics"][1]["cues"],
        json!([{"text":"歌","timestamp":14}])
    );

    let wav = dir.path().join("input.wav");
    common::fixtures::write_tone_wav(&wav, 44100, 2, 4410);
    let mut bytes = fs::read(&wav).unwrap();
    let (empty, _) = inspect(&tools, &wav, &bytes);
    assert_eq!(empty["embedded_lyrics"], json!([]));
    bytes.extend(b"id3 ");
    bytes.extend((tag.len() as u32).to_le_bytes());
    bytes.extend(&tag);
    if tag.len() % 2 != 0 {
        bytes.push(0);
    }
    let size = (bytes.len() as u32 - 8).to_le_bytes();
    bytes[4..8].copy_from_slice(&size);
    let (wave, _) = inspect(&tools, &wav, &bytes);
    assert_eq!(wave["embedded_lyrics"], dsf["embedded_lyrics"]);
}

fn comments(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut bytes = vec![0; 4]; // Empty vendor.
    bytes.extend((fields.len() as u32).to_le_bytes());
    for &(key, value) in fields {
        let field = format!("{key}={value}");
        bytes.extend((field.len() as u32).to_le_bytes());
        bytes.extend(field.as_bytes());
    }
    bytes
}

#[test]
fn flac_repeated_comments_and_ogg_stream_comments_preserve_spelling() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut flac = encode(&tools, dir.path(), "source.flac", &[]);
    // Insert a Vorbis Comment block after the FLAC STREAMINFO block.
    let block = comments(&[("LYRICS", TEXT), ("LYRICS", OTHER), ("UnsyncedLyrics", LRC)]);
    assert_eq!(flac[4] & 0x7f, 0);
    assert_eq!(flac[7], 34);
    let len = (block.len() as u32).to_be_bytes();
    flac.splice(42..42, [&[4u8], &len[1..], block.as_slice()].concat());
    let (probe, _) = inspect(&tools, &dir.path().join("repeated.flac"), &flac);
    assert_eq!(
        probe["embedded_lyrics"],
        json!([
            text("vorbis_comment", "LYRICS", TEXT),
            text("vorbis_comment", "LYRICS", OTHER),
            text("vorbis_comment", "UnsyncedLyrics", LRC)
        ])
    );

    let ogg = encode(
        &tools,
        dir.path(),
        "source.opus",
        &["-c:a", "libopus", "-metadata", &format!("LYRICS={LRC}")],
    );
    let serial = u32::from_le_bytes(ogg[14..18].try_into().unwrap());
    let other_text = "別の行 🌙\n".repeat(6000);
    let next = encode(
        &tools,
        dir.path(),
        "chain.opus",
        &[
            "-c:a",
            "libopus",
            "-metadata",
            &format!("Lyrics={other_text}"),
        ],
    );
    let next_serial = u32::from_le_bytes(next[14..18].try_into().unwrap());
    let next_offset = ogg.len();
    let (probe, _) = inspect(
        &tools,
        &dir.path().join("input.opus"),
        &[ogg, next].concat(),
    );
    let entries = probe["embedded_lyrics"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0],
        json!({
            "kind":"text", "text":LRC,
            "source":{"mechanism":"vorbis_comment","field":"LYRICS","ogg_serial":serial,"ogg_stream_offset":0}
        })
    );
    assert_eq!(
        entries[1]["source"],
        json!({
            "mechanism":"vorbis_comment","field":"Lyrics","ogg_serial":next_serial,"ogg_stream_offset":next_offset
        })
    );
    assert!(
        entries[1]["text"] == other_text,
        "multi-page lyrics changed"
    );
}

fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    [&((8 + payload.len()) as u32).to_be_bytes(), kind, payload].concat()
}

fn data(locale: u32, text: &str) -> Vec<u8> {
    atom(
        b"data",
        &[&1_u32.to_be_bytes(), &locale.to_be_bytes(), text.as_bytes()].concat(),
    )
}

#[test]
fn mp4_preserves_repeated_values_locales_and_lyric_namespaces() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut mp4 = encode(
        &tools,
        dir.path(),
        "source.m4a",
        &["-metadata", &format!("lyrics={TEXT}")],
    );
    let keys = atom(
        b"keys",
        &[
            &[0; 4],
            &1_u32.to_be_bytes(),
            atom(b"mdta", b"com.apple.quicktime.lyrics").as_slice(),
        ]
        .concat(),
    );
    let lyric_values = atom(b"\xa9lyr", &[data(9, LRC), data(10, OTHER)].concat());
    let freeform = atom(
        b"----",
        &[
            atom(b"mean", b"\0\0\0\0com.apple.iTunes"),
            atom(b"name", b"\0\0\0\0LYRICS"),
            data(0, OTHER),
        ]
        .concat(),
    );
    let list = atom(
        b"ilst",
        &[
            lyric_values,
            freeform,
            atom(&1_u32.to_be_bytes(), &data(11, TEXT)),
        ]
        .concat(),
    );
    mp4.extend(atom(b"meta", &[vec![0; 4], keys, list].concat()));
    let (probe, _) = inspect(&tools, &dir.path().join("input.m4a"), &mp4);
    assert_eq!(
        probe["embedded_lyrics"],
        json!([
            {"kind":"text","source":{"mechanism":"mp4","field":"©lyr","locale":0},"text":TEXT},
            {"kind":"text","source":{"mechanism":"mp4","field":"©lyr","locale":9},"text":LRC},
            {"kind":"text","source":{"mechanism":"mp4","field":"©lyr","locale":10},"text":OTHER},
            {"kind":"text","source":{"mechanism":"mp4","field":"----","namespace":"com.apple.iTunes","name":"LYRICS","locale":0},"text":OTHER},
            {"kind":"text","source":{"mechanism":"mp4","field":"com.apple.quicktime.lyrics","namespace":"mdta","locale":11},"text":TEXT}
        ])
    );
}

#[test]
fn id3_legacy_frame_ids_and_utf16_synchronized_text_are_preserved() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mp3 = encode(
        &tools,
        dir.path(),
        "source.mp3",
        &["-id3v2_version", "0", "-write_xing", "0"],
    );
    let mut sync = b"\x01jpn\x01\x01".to_vec();
    for (text, timestamp) in [("字幕", None), ("行\r\n", Some(7_u32)), ("🌙", Some(11))] {
        sync.extend([0xff, 0xfe]);
        sync.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        sync.extend([0, 0]);
        if let Some(timestamp) = timestamp {
            sync.extend(timestamp.to_be_bytes());
        }
    }
    for (version, plain_id, sync_id) in [
        (2u8, b"ULT".as_slice(), b"SLT".as_slice()),
        (3u8, b"USLT".as_slice(), b"SYLT".as_slice()),
    ] {
        let mut frames = Vec::new();
        for (id, value) in [
            (plain_id, b"\0fraedition\0Deuxi\xe8me ligne".as_slice()),
            (sync_id, sync.as_slice()),
        ] {
            frames.extend(id);
            let len = (value.len() as u32).to_be_bytes();
            if version == 2 {
                frames.extend(&len[1..]);
            } else {
                frames.extend(len);
                frames.extend([0, 0]);
            }
            frames.extend(value);
        }
        let tagged = [
            b"ID3".as_slice(),
            &[version, 0, 0],
            &synchsafe(frames.len()),
            &frames,
            &mp3,
        ]
        .concat();
        let (probe, _) = inspect(
            &tools,
            &dir.path().join(format!("id3v2-{version}.mp3")),
            &tagged,
        );
        assert_eq!(
            probe["embedded_lyrics"],
            json!([
                {"kind":"text","source":{"mechanism":"id3v2","field":std::str::from_utf8(plain_id).unwrap()},
                    "description":"edition","language":"fra","text":"Deuxième ligne"},
                {"kind":"synchronized","source":{"mechanism":"id3v2","field":std::str::from_utf8(sync_id).unwrap()},
                    "description":"字幕","language":"jpn","content_type":1,
                    "timing":{"format_code":1,"reference":"file_start","unit":"mpeg_frames"},
                    "cues":[{"text":"行\r\n","timestamp":7},{"text":"🌙","timestamp":11}]}
            ])
        );
    }
}
