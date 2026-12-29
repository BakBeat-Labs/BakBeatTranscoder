// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use id3::frame::{Picture, PictureType};
use id3::{Tag, TagLike, Version};

use crate::aal::{is_unprotected_oma, read_ea3_header};

/// Use the native demuxers for the byte streams carried inside EA3. The OMA
/// demuxer marks short 1024-byte reads corrupt even when they contain complete
/// frames, and its byte-based timestamps are unsuitable for variable-rate AAC.
pub(super) fn normalize_for_remux(
    path: &Path,
    directory: &Path,
) -> Result<Option<(PathBuf, &'static str)>> {
    let mut source = BufReader::new(File::open(path)?);
    let Some(header) = read_ea3_header(&mut source) else {
        return Ok(None);
    };
    ensure!(
        is_unprotected_oma(&header),
        "protected OMA input is unsupported"
    );
    let format = match header[32] {
        2 => "aac",
        3 => "mp3",
        4 => "aiff",
        _ => return Ok(None),
    };
    let audio_offset = source.stream_position()?;
    let audio_bytes = source
        .get_ref()
        .metadata()?
        .len()
        .saturating_sub(audio_offset);
    ensure!(audio_bytes > 0, "OMA input contains no audio payload");
    let tag = read_tag(&mut source, audio_offset - header.len() as u64)?;
    source.seek(SeekFrom::Start(audio_offset))?;

    let staged = directory.join(format!("oma-audio.{format}"));
    let mut output = BufWriter::new(File::create(&staged)?);
    if format == "aiff" {
        write_pcm_header(&mut output, audio_bytes, &tag)?;
    } else if tag.frames().next().is_some() {
        let version = match tag.version() {
            Version::Id3v22 => Version::Id3v23,
            version => version,
        };
        tag.write_to(&mut output, version)?;
    }
    let copied = io::copy(&mut source.take(audio_bytes), &mut output)?;
    ensure!(copied == audio_bytes, "OMA audio payload ended early");
    output.flush()?;
    Ok(Some((staged, format)))
}

/// Read optional ID3/EA3 metadata without staging the encoded stream.
pub(crate) fn inspect_tag(path: &Path) -> Result<Option<Tag>> {
    let mut source = BufReader::new(File::open(path)?);
    let Some(header) = read_ea3_header(&mut source) else {
        return Ok(None);
    };
    if !is_unprotected_oma(&header) {
        return Ok(None);
    }
    let tag_bytes = source.stream_position()? - header.len() as u64;
    read_tag(&mut source, tag_bytes).map(Some)
}

fn read_tag(source: &mut BufReader<File>, tag_bytes: u64) -> Result<Tag> {
    if tag_bytes == 0 {
        return Ok(Tag::new());
    }
    // EA3 uses ID3 framing with a different signature. Limit the reader to the
    // tag region so the EA3 header and audio never reach the tag parser.
    source.seek(SeekFrom::Start(3))?;
    let mut bytes = b"ID3".to_vec();
    source.take(tag_bytes - 3).read_to_end(&mut bytes)?;
    let mut tag = Tag::read_from2(Cursor::new(bytes)).context("reading OMA metadata")?;
    if tag.get("TRCK").is_none() {
        let track = tag
            .extended_texts()
            .find(|text| text.description == "OMG_TRACK" && !text.value.trim().is_empty())
            .map(|text| text.value.clone());
        if let Some(track) = track {
            tag.set_text("TRCK", track);
        }
    }
    // Walkman uses a GEOB object for its front cover. Expose those same bytes
    // as an attached picture so the shared artwork policy can map them.
    if !tag
        .pictures()
        .any(|picture| picture.picture_type == PictureType::CoverFront)
    {
        let cover = tag.encapsulated_objects().find(|object| {
            object.description == "OMG_FENCA1"
                && matches!(object.mime_type.as_str(), "image/jpeg" | "image/png")
                && !object.data.is_empty()
        });
        if let Some(cover) = cover {
            tag.add_frame(Picture {
                mime_type: cover.mime_type.clone(),
                picture_type: PictureType::CoverFront,
                description: String::new(),
                data: cover.data.clone(),
            });
        }
    }
    Ok(tag)
}

fn write_pcm_header(output: &mut impl Write, audio_bytes: u64, tag: &Tag) -> Result<()> {
    // EA3 LPCM is stereo 16-bit big-endian at 44.1 kHz. AIFF carries the
    // original PCM bytes and ID3 metadata with sample-accurate packet lengths.
    ensure!(
        audio_bytes % 4 == 0,
        "OMA LPCM payload contains an incomplete sample frame"
    );
    let mut id3 = Vec::new();
    if tag.frames().next().is_some() {
        tag.write_to(&mut id3, Version::Id3v23)?;
    }
    let tag_chunk_bytes = if id3.is_empty() {
        0
    } else {
        8 + id3.len() as u64 + (id3.len() % 2) as u64
    };
    let form_size = u32::try_from(46 + tag_chunk_bytes + audio_bytes)
        .context("OMA LPCM payload exceeds the AIFF size limit")?;
    output.write_all(b"FORM")?;
    output.write_all(&form_size.to_be_bytes())?;
    output.write_all(b"AIFFCOMM\0\0\0\x12\0\x02")?;
    output.write_all(&((audio_bytes / 4) as u32).to_be_bytes())?;
    output.write_all(b"\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0")?;
    if !id3.is_empty() {
        output.write_all(b"ID3 ")?;
        output.write_all(&(id3.len() as u32).to_be_bytes())?;
        output.write_all(&id3)?;
        if id3.len() % 2 != 0 {
            output.write_all(&[0])?;
        }
    }
    output.write_all(b"SSND")?;
    output.write_all(&(audio_bytes as u32 + 8).to_be_bytes())?;
    output.write_all(&[0; 8])?;
    Ok(())
}
