// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Inspect comment headers across Ogg logical streams and chained links.
//! Symphonia's initial metadata queue loses the stream identity and can stop
//! before later logical streams or links. Skip pages of known audio payload.

use super::*;
use std::collections::HashMap;
use std::io;

enum Header {
    Identification,
    Vorbis,
    Opus,
    Speex,
    Theora,
    Flac(u16),
}

struct Stream {
    start: u64,
    header: Header,
    packet: Vec<u8>,
}

pub(super) fn read(
    file: &mut File,
    len: u64,
    entries: &mut Vec<EmbeddedLyrics>,
) -> io::Result<bool> {
    let mut streams = HashMap::new();
    let mut offset = 0;
    let mut recognized = false;
    while len - offset >= 27 {
        let page = read_at::<27>(file, offset)?;
        if &page[..5] != b"OggS\0" {
            break;
        }
        let flags = page[5];
        let serial = le_u32(&page[14..18]);
        let count = usize::from(page[26]);
        let mut segments = [0u8; 255];
        if len - offset - 27 < count as u64 {
            break;
        }
        file.read_exact(&mut segments[..count])?;
        let segments = &segments[..count];
        let payload_len: usize = segments.iter().map(|&len| usize::from(len)).sum();
        let payload_start = offset + 27 + count as u64;
        if len - payload_start < payload_len as u64 {
            break;
        }
        if flags & 2 != 0 {
            streams.insert(
                serial,
                Stream {
                    start: offset,
                    header: Header::Identification,
                    packet: Vec::new(),
                },
            );
        }
        offset = payload_start + payload_len as u64;
        let Some(stream) = streams.get_mut(&serial) else {
            continue;
        };
        let continued = flags & 1 != 0;
        let has_partial_packet = !stream.packet.is_empty();
        if continued != has_partial_packet {
            streams.remove(&serial);
            continue;
        }
        let mut payload = vec![0; payload_len];
        file.read_exact(&mut payload)?;
        let mut position = 0;
        for &segment in segments {
            let end = position + usize::from(segment);
            stream.packet.extend_from_slice(&payload[position..end]);
            position = end;
            if segment == 255 {
                continue;
            }
            match stream.next_header(serial, entries) {
                Some(next) => {
                    recognized = true;
                    stream.header = next;
                    stream.packet.clear();
                }
                None => {
                    streams.remove(&serial);
                    break;
                }
            }
        }
    }
    Ok(recognized)
}

impl Stream {
    fn next_header(&self, serial: u32, entries: &mut Vec<EmbeddedLyrics>) -> Option<Header> {
        let packet = self.packet.as_slice();
        let comments = match self.header {
            Header::Identification => return identification(packet),
            Header::Vorbis => packet.strip_prefix(b"\x03vorbis"),
            Header::Opus => packet.strip_prefix(b"OpusTags"),
            Header::Speex => Some(packet),
            Header::Theora => packet.strip_prefix(b"\x81theora"),
            Header::Flac(remaining) => {
                if packet.first().is_some_and(|byte| byte & 0x7f == 4) {
                    read_comments(packet.get(4..)?, serial, self.start, entries);
                }
                return (remaining > 1 && packet.first().is_some_and(|byte| byte & 0x80 == 0))
                    .then(|| Header::Flac(remaining - 1));
            }
        };
        if let Some(comments) = comments {
            read_comments(comments, serial, self.start, entries);
        }
        None
    }
}

fn identification(packet: &[u8]) -> Option<Header> {
    if packet.starts_with(b"\x01vorbis") {
        Some(Header::Vorbis)
    } else if packet.starts_with(b"OpusHead") {
        Some(Header::Opus)
    } else if packet.starts_with(b"Speex   ") {
        Some(Header::Speex)
    } else if packet.starts_with(b"\x80theora") {
        Some(Header::Theora)
    } else if packet.starts_with(b"\x7fFLAC") {
        let remaining = u16::from_be_bytes(packet.get(7..9)?.try_into().ok()?);
        (remaining > 0).then_some(Header::Flac(remaining))
    } else {
        None
    }
}

fn read_comments(data: &[u8], serial: u32, start: u64, entries: &mut Vec<EmbeddedLyrics>) {
    let mut remaining = data;
    let Some(_) = comment_field(&mut remaining) else {
        return; // Vendor string.
    };
    let Some(count) = take_u32(&mut remaining) else {
        return;
    };
    for _ in 0..count {
        let Some(field) = comment_field(&mut remaining) else {
            break;
        };
        if let Ok(field) = std::str::from_utf8(field) {
            if let Some((key, text)) = field.split_once('=') {
                if is_lyrics_key(key) {
                    let mut source = LyricsSource::new(Mechanism::VorbisComment, key);
                    source.ogg_serial = Some(serial);
                    source.ogg_stream_offset = Some(start);
                    entries.push(EmbeddedLyrics::text(source, text));
                }
            }
        }
    }
}

fn comment_field<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = take_u32(data)? as usize;
    let field = data.get(..len)?;
    *data = &data[len..];
    Some(field)
}

fn take_u32(data: &mut &[u8]) -> Option<u32> {
    let value = le_u32(data.get(..4)?);
    *data = &data[4..];
    Some(value)
}
