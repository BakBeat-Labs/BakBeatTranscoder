// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Read lyric items with their original atom/key, value multiplicity and locale.
//! The native MP4 tag projection does not carry these details.

use super::*;
use std::io;
use std::ops::Range;

struct Atom {
    kind: [u8; 4],
    payload: Range<u64>,
}

fn atoms(
    file: &mut File,
    range: Range<u64>,
    mut visit: impl FnMut(&mut File, Atom) -> io::Result<()>,
) -> io::Result<()> {
    let mut offset = range.start;
    while range.end.saturating_sub(offset) >= 8 {
        let header = read_at::<8>(file, offset)?;
        let size = u64::from(be_u32(&header[..4]));
        let (header_len, size) = match size {
            0 => (8, range.end - offset),
            1 if range.end - offset >= 16 => (16, u64::from_be_bytes(read_at(file, offset + 8)?)),
            _ => (8, size),
        };
        if size < header_len || size > range.end - offset {
            break;
        }
        let end = offset + size;
        visit(
            file,
            Atom {
                kind: header[4..].try_into().unwrap(),
                payload: offset + header_len..end,
            },
        )?;
        offset = end;
    }
    Ok(())
}

pub(super) fn read(
    file: &mut File,
    len: u64,
    entries: &mut Vec<EmbeddedLyrics>,
) -> io::Result<bool> {
    let mut moov = false;
    atoms(file, 0..len, |file, atom| {
        match &atom.kind {
            b"moov" => {
                moov = true;
                read_scope(file, atom.payload, true, entries)?;
            }
            b"meta" => read_meta(file, atom.payload, entries)?,
            _ => {}
        }
        Ok(())
    })?;
    Ok(moov)
}

fn read_scope(
    file: &mut File,
    range: Range<u64>,
    movie: bool,
    entries: &mut Vec<EmbeddedLyrics>,
) -> io::Result<()> {
    atoms(file, range, |file, atom| {
        match &atom.kind {
            b"trak" if movie => read_scope(file, atom.payload, false, entries)?,
            b"udta" => atoms(file, atom.payload, |file, atom| {
                match &atom.kind {
                    b"meta" => read_meta(file, atom.payload, entries)?,
                    b"\xa9lyr" => read_user_data(file, atom.payload, entries)?,
                    _ => {}
                }
                Ok(())
            })?,
            b"meta" => read_meta(file, atom.payload, entries)?,
            _ => {}
        }
        Ok(())
    })
}

fn read_user_data(
    file: &mut File,
    range: Range<u64>,
    entries: &mut Vec<EmbeddedLyrics>,
) -> io::Result<()> {
    let data = bytes(file, range)?;
    let mut remaining = data.as_slice();
    while let Some(header) = remaining.get(..4) {
        let len = usize::from(u16::from_be_bytes(header[..2].try_into().unwrap()));
        let Some(text) = remaining.get(4..4 + len) else {
            break;
        };
        if let Ok(text) = std::str::from_utf8(text) {
            let mut source = LyricsSource::new(Mechanism::Mp4, "©lyr");
            source.namespace = Some("udta".into());
            source.locale = Some(u32::from(u16::from_be_bytes(
                header[2..].try_into().unwrap(),
            )));
            entries.push(EmbeddedLyrics::text(source, text));
        }
        remaining = &remaining[4 + len..];
    }
    Ok(())
}

fn read_meta(
    file: &mut File,
    mut range: Range<u64>,
    entries: &mut Vec<EmbeddedLyrics>,
) -> io::Result<()> {
    if range.end - range.start < 4 {
        return Ok(());
    }
    // ISO meta is a FullBox. QuickTime also permits children directly in meta.
    if read_at::<4>(file, range.start)? == [0; 4] {
        range.start += 4;
    }
    let mut keys = Vec::new();
    let mut lists = Vec::new();
    atoms(file, range, |file, atom| {
        match &atom.kind {
            b"keys" => keys = read_keys(file, atom.payload)?,
            b"ilst" => lists.push(atom.payload),
            _ => {}
        }
        Ok(())
    })?;
    for list in lists {
        atoms(file, list, |file, atom| {
            read_item(file, atom, &keys, entries)
        })?;
    }
    Ok(())
}

fn read_keys(file: &mut File, range: Range<u64>) -> io::Result<Vec<Option<String>>> {
    let mut keys = Vec::new();
    if range.end - range.start >= 8 {
        atoms(file, range.start + 8..range.end, |file, atom| {
            let key = if &atom.kind == b"mdta" {
                String::from_utf8(bytes(file, atom.payload)?).ok()
            } else {
                None
            };
            keys.push(key);
            Ok(())
        })?;
    }
    Ok(keys)
}

fn read_item(
    file: &mut File,
    atom: Atom,
    keys: &[Option<String>],
    entries: &mut Vec<EmbeddedLyrics>,
) -> io::Result<()> {
    let mut source = LyricsSource::new(Mechanism::Mp4, "©lyr");
    let mut values = Vec::new();
    if &atom.kind == b"----" {
        source.field = "----".into();
        atoms(file, atom.payload, |file, child| {
            match &child.kind {
                b"mean" | b"name" if child.payload.end - child.payload.start >= 4 => {
                    let value =
                        String::from_utf8(bytes(file, child.payload.start + 4..child.payload.end)?)
                            .ok();
                    if &child.kind == b"mean" {
                        source.namespace = value;
                    } else {
                        source.name = value;
                    }
                }
                b"data" => values.push(child.payload),
                _ => {}
            }
            Ok(())
        })?;
        if !source.name.as_deref().is_some_and(is_lyrics_key) {
            return Ok(());
        }
    } else {
        if &atom.kind != b"\xa9lyr" {
            let index = u32::from_be_bytes(atom.kind);
            let key = index
                .checked_sub(1)
                .and_then(|i| keys.get(i as usize))
                .and_then(Option::as_deref);
            let Some(key) = key.filter(|key| {
                is_lyrics_key(key) || key.eq_ignore_ascii_case("com.apple.quicktime.lyrics")
            }) else {
                return Ok(());
            };
            source.field = key.into();
            source.namespace = Some("mdta".into());
        }
        atoms(file, atom.payload, |_, child| {
            if &child.kind == b"data" {
                values.push(child.payload);
            }
            Ok(())
        })?;
    }
    for value in values {
        if value.end - value.start < 8 {
            continue;
        }
        let header = read_at::<8>(file, value.start)?;
        let text = match be_u32(&header[..4]) {
            0 | 1 => String::from_utf8(bytes(file, value.start + 8..value.end)?).ok(),
            2 => {
                let data = bytes(file, value.start + 8..value.end)?;
                let data = data.strip_prefix(&[0xfe, 0xff]).unwrap_or(&data);
                let units: Vec<_> = data
                    .chunks_exact(2)
                    .map(|pair| u16::from_be_bytes(pair.try_into().unwrap()))
                    .collect();
                if data.len() % 2 == 0 {
                    String::from_utf16(&units).ok()
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(text) = text {
            let mut source = source.clone();
            source.locale = Some(be_u32(&header[4..]));
            entries.push(EmbeddedLyrics::text(source, text));
        }
    }
    Ok(())
}

fn bytes(file: &mut File, range: Range<u64>) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(range.start))?;
    let mut data = Vec::new();
    file.take(range.end - range.start).read_to_end(&mut data)?;
    Ok(data)
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().unwrap())
}
