// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Inspection-only lyrics inventory. Legacy tag maps are projected separately.

mod id3_tag;
mod mp4;
mod ogg;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use symphonia::core::{io::MediaSourceStream, meta::Value, probe::Hint};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedLyrics {
    source: LyricsSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(flatten)]
    payload: LyricsPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LyricsSource {
    mechanism: Mechanism,
    field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    locale: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ogg_serial: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ogg_stream_offset: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mechanism {
    Id3v2,
    VorbisComment,
    Mp4,
    Ape,
    DemuxerTag,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LyricsPayload {
    Text {
        text: String,
    },
    Synchronized {
        content_type: u8,
        timing: LyricsTiming,
        cues: Vec<LyricsCue>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LyricsTiming {
    format_code: u8,
    unit: TimestampUnit,
    reference: TimestampReference,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TimestampUnit {
    MpegFrames,
    Milliseconds,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TimestampReference {
    FileStart,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LyricsCue {
    text: String,
    timestamp: u32,
}

impl LyricsSource {
    fn new(mechanism: Mechanism, field: impl Into<String>) -> Self {
        Self {
            mechanism,
            field: field.into(),
            namespace: None,
            name: None,
            locale: None,
            stream_index: None,
            ogg_serial: None,
            ogg_stream_offset: None,
        }
    }
}

impl EmbeddedLyrics {
    fn text(source: LyricsSource, text: impl Into<String>) -> Self {
        Self {
            source,
            language: None,
            description: None,
            payload: LyricsPayload::Text { text: text.into() },
        }
    }
}

fn is_lyrics_key(key: &str) -> bool {
    [
        "lyrics",
        "unsyncedlyrics",
        "unsynced lyrics",
        "syncedlyrics",
        "synced lyrics",
        "lyric",
    ]
    .iter()
    .any(|candidate| key.eq_ignore_ascii_case(candidate))
}

pub(crate) fn inspect<'a>(
    path: &Path,
    container: Option<&str>,
    container_tags: &'a BTreeMap<String, String>,
    streams: impl IntoIterator<Item = (Option<u32>, &'a BTreeMap<String, String>)>,
    entries: &mut Vec<EmbeddedLyrics>,
) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let Ok(len) = file.metadata().map(|metadata| metadata.len()) else {
        return;
    };
    let mut leading_end = 0;
    if container != Some("iff") {
        leading_end = id3_tag::read_file(&mut file, len, container, entries);
    }
    let mut native_fields = false;
    match container {
        Some("flac") => native_fields = vorbis_comments(path, entries),
        Some("ogg") => native_fields = ogg::read(&mut file, len, entries).unwrap_or(false),
        Some("mp4") => native_fields = mp4::read(&mut file, len, entries).unwrap_or(false),
        _ => {}
    }
    read_ape(&mut file, leading_end, len, entries);

    // Where a source reader supplied lyrics, the demuxer's flattened lyrics
    // keys are projections of the same metadata and have no independent identity.
    if native_fields || !entries.is_empty() {
        return;
    }
    for (index, tags) in std::iter::once((None, container_tags)).chain(streams) {
        for (key, value) in tags {
            if is_lyrics_key(key) || key.eq_ignore_ascii_case("WM/Lyrics") {
                let mut source = LyricsSource::new(Mechanism::DemuxerTag, key);
                source.stream_index = index;
                entries.push(EmbeddedLyrics::text(source, value));
            }
        }
    }
}

pub(crate) fn read_id3_chunk(
    file: &mut File,
    range: std::ops::Range<u64>,
    entries: &mut Vec<EmbeddedLyrics>,
) {
    id3_tag::read(file, range.start, range.end, entries);
}

fn vorbis_comments(path: &Path, entries: &mut Vec<EmbeddedLyrics>) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let Ok(mut probed) = symphonia::default::get_probe().format(
        &Hint::new(),
        stream,
        &Default::default(),
        &Default::default(),
    ) else {
        return false;
    };
    let mut metadata = probed.format.metadata();
    while let Some(revision) = metadata.current() {
        for tag in revision.tags() {
            if let Value::String(text) = &tag.value {
                if is_lyrics_key(&tag.key) {
                    let source = LyricsSource::new(Mechanism::VorbisComment, &tag.key);
                    entries.push(EmbeddedLyrics::text(source, text));
                }
            }
        }
        if metadata.pop().is_none() {
            break;
        }
    }
    true
}

fn read_at<const N: usize>(file: &mut File, offset: u64) -> std::io::Result<[u8; N]> {
    file.seek(SeekFrom::Start(offset))?;
    let mut data = [0; N];
    file.read_exact(&mut data)?;
    Ok(data)
}

fn le_u32(data: &[u8]) -> u32 {
    u32::from_le_bytes(data.try_into().unwrap())
}

fn read_ape(file: &mut File, leading_end: u64, len: u64, entries: &mut Vec<EmbeddedLyrics>) {
    let mut end = len;
    if len >= 128 && read_at::<3>(file, len - 128).is_ok_and(|id| &id == b"TAG") {
        end -= 128;
    }
    let footer_items = end.checked_sub(32).and_then(|footer| {
        let header = read_at::<32>(file, footer).ok()?;
        let (size, count, is_header) = ape_descriptor(&header)?;
        let start = end.checked_sub(size)?;
        if is_header {
            return None;
        }
        read_ape_items(file, start, footer, count, entries);
        Some(start)
    });
    if let Ok(header) = read_at::<32>(file, leading_end) {
        if let Some((size, count, true)) = ape_descriptor(&header) {
            let start = leading_end + 32;
            if Some(start) != footer_items && size <= len - leading_end {
                read_ape_items(file, start, leading_end + size, count, entries);
            }
        }
    }
}

fn ape_descriptor(data: &[u8; 32]) -> Option<(u64, u32, bool)> {
    let size = u64::from(le_u32(&data[12..16]));
    let version = le_u32(&data[8..12]);
    if &data[..8] != b"APETAGEX" || size < 32 || !matches!(version, 1000 | 2000) {
        return None;
    }
    Some((
        size,
        le_u32(&data[16..20]),
        le_u32(&data[20..24]) & (1 << 29) != 0,
    ))
}

fn read_ape_items(
    file: &mut File,
    start: u64,
    end: u64,
    count: u32,
    entries: &mut Vec<EmbeddedLyrics>,
) {
    let mut offset = start;
    for _ in 0..count {
        if end - offset < 9 {
            break;
        }
        let Ok(header) = read_at::<8>(file, offset) else {
            break;
        };
        let value_len = u64::from(le_u32(&header[..4]));
        let mut key = [0; 256];
        let key_bytes = (end - offset - 8).min(key.len() as u64) as usize;
        if file.read_exact(&mut key[..key_bytes]).is_err() {
            break;
        }
        let Some(key_len) = key[..key_bytes].iter().position(|&byte| byte == 0) else {
            break;
        };
        let value_start = offset + 9 + key_len as u64;
        if value_len > end - value_start {
            break;
        }
        offset = value_start + value_len;
        let Ok(key) = std::str::from_utf8(&key[..key_len]) else {
            continue;
        };
        // Bits 1–2 distinguish UTF-8 text from binary and external values.
        if le_u32(&header[4..]) & 6 != 0 || !is_lyrics_key(key) {
            continue;
        }
        let mut value = Vec::new();
        if file.seek(SeekFrom::Start(value_start)).is_ok()
            && file.take(value_len).read_to_end(&mut value).is_ok()
        {
            if let Ok(text) = std::str::from_utf8(&value) {
                for text in text.split('\0') {
                    entries.push(EmbeddedLyrics::text(
                        LyricsSource::new(Mechanism::Ape, key),
                        text,
                    ));
                }
            }
        }
    }
}
