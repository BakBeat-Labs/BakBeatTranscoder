// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use std::io::Cursor;

const HEADER_LEN: u64 = 10;

pub(super) fn read_file(
    file: &mut File,
    len: u64,
    container: Option<&str>,
    entries: &mut Vec<EmbeddedLyrics>,
) -> u64 {
    match container {
        Some("dsf") => {
            if let Ok(pointer) = read_at::<8>(file, 20) {
                let offset = u64::from_le_bytes(pointer);
                if offset >= 28 {
                    read(file, offset, len, entries);
                }
            }
            return 0;
        }
        Some("wav" | "aiff") => {
            read_chunks(file, len, entries);
            return 0;
        }
        _ => {}
    };
    let mut offset = 0;
    while let Some(next) = read(file, offset, len, entries) {
        offset = next;
    }

    // An appended ID3v2.4 tag has a footer. Look before an optional ID3v1 tag.
    let mut end = len;
    if len >= 128 && read_at::<3>(file, len - 128).is_ok_and(|id| &id == b"TAG") {
        end -= 128;
    }
    if let Some(footer) = end.checked_sub(HEADER_LEN) {
        if let Ok(header) = read_at::<10>(file, footer) {
            if &header[..4] == b"3DI\x04" {
                if let Some(size) = synchsafe(&header[6..]) {
                    if let Some(start) = footer.checked_sub(HEADER_LEN + size as u64) {
                        if start >= offset {
                            read(file, start, end, entries);
                        }
                    }
                }
            }
        }
    }
    offset
}

fn read_chunks(file: &mut File, len: u64, entries: &mut Vec<EmbeddedLyrics>) {
    let Ok(form) = read_at::<12>(file, 0) else {
        return;
    };
    let big_endian = &form[..4] == b"FORM";
    let rf64 = matches!(&form[..4], b"RF64" | b"BW64");
    let chunk_size = |bytes: &[u8]| {
        if big_endian {
            u32::from_be_bytes(bytes.try_into().unwrap())
        } else {
            le_u32(bytes)
        }
    };
    let mut end = len.min(8 + u64::from(chunk_size(&form[4..8])));
    let mut data_size = None;
    if rf64 {
        let Ok(ds64) = read_at::<24>(file, 12) else {
            return;
        };
        if &ds64[..4] != b"ds64" || le_u32(&ds64[4..8]) < 28 {
            return;
        }
        end = len.min(8_u64.saturating_add(u64::from_le_bytes(ds64[8..16].try_into().unwrap())));
        data_size = Some(u64::from_le_bytes(ds64[16..24].try_into().unwrap()));
    }
    let mut offset = 12;
    while end.saturating_sub(offset) >= 8 {
        let Ok(header) = read_at::<8>(file, offset) else {
            break;
        };
        let payload = offset + 8;
        let mut size = u64::from(chunk_size(&header[4..]));
        if size == u64::from(u32::MAX) && &header[..4] == b"data" {
            size = data_size.take().unwrap_or(size);
        }
        if size > end - payload {
            break;
        }
        if header[..4].eq_ignore_ascii_case(b"ID3 ") {
            read(file, payload, payload + size, entries);
        }
        offset = payload + size + size % 2;
    }
}

pub(super) fn read(
    file: &mut File,
    offset: u64,
    limit: u64,
    entries: &mut Vec<EmbeddedLyrics>,
) -> Option<u64> {
    if limit.checked_sub(offset)? < HEADER_LEN {
        return None;
    }
    let header = read_at::<10>(file, offset).ok()?;
    let version = header[3];
    if !matches!(&header[..3], b"ID3" | b"ea3" | b"EA3") || !(2..=4).contains(&version) {
        return None;
    }
    let size = synchsafe(&header[6..])?;
    let footer = if version == 4 && header[5] & 0x10 != 0 {
        10
    } else {
        0
    };
    let end = offset + HEADER_LEN + u64::try_from(size).ok()? + footer;
    if end > limit {
        return None;
    }
    if version == 2 && header[5] & 0x40 != 0 {
        return Some(end); // ID3v2.2 tag-level compression is undefined.
    }
    let mut body = vec![0; size];
    file.read_exact(&mut body).ok()?;
    let unsync = header[5] & 0x80 != 0;
    if version < 4 && unsync {
        // Remove the inserted zero after FF before interpreting frame lengths.
        let mut previous = 0;
        body.retain(|&byte| {
            let keep = previous != 0xff || byte != 0;
            previous = byte;
            keep
        });
    }
    let mut frames = body.as_slice();
    if version >= 3 && header[5] & 0x40 != 0 {
        let size = frames.get(..4)?;
        let skip = if version == 4 {
            synchsafe(size)?
        } else {
            4 + u32::from_be_bytes(size.try_into().ok()?) as usize
        };
        frames = frames.get(skip..)?;
    }
    read_frames(frames, version, unsync, entries);
    Some(end)
}

fn synchsafe(bytes: &[u8]) -> Option<usize> {
    bytes.iter().try_fold(0, |value, &byte| {
        (byte < 0x80).then_some((value << 7) | usize::from(byte))
    })
}

fn read_frames(mut data: &[u8], version: u8, unsync: bool, entries: &mut Vec<EmbeddedLyrics>) {
    let (id_len, header_len) = if version == 2 { (3, 6) } else { (4, 10) };
    while let Some(header) = data.get(..header_len) {
        let id = &header[..id_len];
        if id[0] == 0 {
            break;
        }
        let size = match version {
            2 => u32::from_be_bytes([0, header[3], header[4], header[5]]) as usize,
            3 => u32::from_be_bytes(header[4..8].try_into().unwrap()) as usize,
            _ => match synchsafe(&header[4..8]) {
                Some(size) => size,
                None => break,
            },
        };
        if size > data.len() - header_len {
            tracing::warn!("Truncated ID3 frame while inspecting embedded lyrics");
            break;
        }
        let (frame, remaining) = data.split_at(header_len + size);
        data = remaining;
        if !matches!(id, b"ULT" | b"USLT" | b"SLT" | b"SYLT" | b"TXX" | b"TXXX") {
            continue;
        }
        if let Some(entry) = read_frame(id, frame, version, unsync) {
            entries.push(entry);
        }
    }
}

fn read_frame(id: &[u8], frame: &[u8], version: u8, unsync: bool) -> Option<EmbeddedLyrics> {
    let synchronized = matches!(id, b"SLT" | b"SYLT");
    // id3's Tag insertion replaces duplicate language/descriptor pairs. Decode
    // each candidate in isolation. For SYLT, ask for the decoded opaque payload
    // so we can retain ID3v2.4 encodings and codes the pinned reader rejects.
    let mut header = *b"ID3\0\0\0\0\0\0\0";
    header[3] = version;
    let size = frame.len();
    for (i, byte) in header[6..].iter_mut().rev().enumerate() {
        *byte = ((size >> (i * 7)) & 0x7f) as u8;
    }
    let mut frame = frame.to_vec();
    if synchronized {
        frame[..id.len()].copy_from_slice(&b"ZZZZ"[..id.len()]);
    }
    if version == 4 {
        if unsync {
            frame[9] |= 0x02;
        }
        if frame[9] & 0x01 != 0 && frame.len() < 14 {
            return None;
        }
    } else if version == 3 && frame[9] & 0x80 != 0 && frame.len() < 14 {
        return None;
    }

    let tag = match id3::Tag::read_from2(Cursor::new([header.as_slice(), &frame].concat())) {
        Ok(tag) => tag,
        Err(error) => {
            tracing::warn!(field = ?id, %error, "Unable to decode ID3 lyrics frame");
            return None;
        }
    };
    let mut source = LyricsSource::new(Mechanism::Id3v2, std::str::from_utf8(id).ok()?);
    let content = tag.frames().next()?.content();
    if let Some(lyrics) = content.lyrics() {
        let mut entry = EmbeddedLyrics::text(source, &lyrics.text);
        entry.language = Some(lyrics.lang.clone());
        entry.description = Some(lyrics.description.clone());
        Some(entry)
    } else if let Some(text) = content.extended_text() {
        if !is_lyrics_key(&text.description) {
            return None;
        }
        source.name = Some(text.description.clone());
        Some(EmbeddedLyrics::text(source, &text.value))
    } else if synchronized {
        let id3::Content::Unknown(raw) = content else {
            return None;
        };
        let entry = sync_lyrics(source, &raw.data);
        if entry.is_none() {
            tracing::warn!(field = ?id, "Malformed ID3 synchronized lyrics frame");
        }
        entry
    } else {
        None
    }
}

fn sync_lyrics(source: LyricsSource, bytes: &[u8]) -> Option<EmbeddedLyrics> {
    let header = bytes.get(..6)?;
    let encoding = header[0];
    let language: String = header[1..4].iter().copied().map(char::from).collect();
    let format_code = header[4];
    let (unit, reference) = match format_code {
        1 => (TimestampUnit::MpegFrames, TimestampReference::FileStart),
        2 => (TimestampUnit::Milliseconds, TimestampReference::FileStart),
        _ => (TimestampUnit::Unknown, TimestampReference::Unknown),
    };
    let content_type = header[5];
    let mut data = &bytes[6..];
    let mut little_endian = false;
    let description = sync_text(&mut data, encoding, &mut little_endian)?;
    let mut cues = Vec::new();
    while !data.is_empty() {
        let text = sync_text(&mut data, encoding, &mut little_endian)?;
        let timestamp = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
        data = &data[4..];
        cues.push(LyricsCue { text, timestamp });
    }
    Some(EmbeddedLyrics {
        source,
        language: Some(language),
        description: Some(description),
        payload: LyricsPayload::Synchronized {
            content_type,
            timing: LyricsTiming {
                format_code,
                unit,
                reference,
            },
            cues,
        },
    })
}

fn sync_text(data: &mut &[u8], encoding: u8, little_endian: &mut bool) -> Option<String> {
    let width = if matches!(encoding, 1 | 2) { 2 } else { 1 };
    let end = data
        .chunks_exact(width)
        .position(|part| part.iter().all(|&byte| byte == 0))?
        * width;
    let mut text = &data[..end];
    *data = &data[end + width..];
    match encoding {
        0 => Some(text.iter().map(|&byte| char::from(byte)).collect()),
        3 => String::from_utf8(text.to_vec()).ok(),
        1 | 2 => {
            if encoding == 1 {
                if let Some(rest) = text.strip_prefix(&[0xff, 0xfe]) {
                    *little_endian = true;
                    text = rest;
                } else if let Some(rest) = text.strip_prefix(&[0xfe, 0xff]) {
                    *little_endian = false;
                    text = rest;
                }
            }
            let units: Vec<_> = text
                .chunks_exact(2)
                .map(|pair| {
                    let pair = [pair[0], pair[1]];
                    if *little_endian {
                        u16::from_le_bytes(pair)
                    } else {
                        u16::from_be_bytes(pair)
                    }
                })
                .collect();
            String::from_utf16(&units).ok()
        }
        _ => None,
    }
}
