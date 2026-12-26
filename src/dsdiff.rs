// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The metadata authority for DSDIFF probing, image extraction and conversion.
//! FFmpeg supplies stream geometry and decodes the DSD or DST audio.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, ensure, Context, Result};
use id3::frame::{Chapter, Picture, PictureType};
use id3::{Tag, TagLike};

#[derive(Default)]
pub struct Metadata {
    pub tags: BTreeMap<String, String>,
    pub picture: Option<Picture>,
    pub chapters: Vec<Chapter>,
    raw_payload_bytes: Option<u64>,
    dst_duration_secs: Option<f64>,
}

struct Chunk {
    id: [u8; 4],
    payload: Range<u64>,
    next: u64,
}

impl Chunk {
    fn read(file: &mut File, offset: u64, limit: u64) -> Result<Self> {
        ensure!(limit - offset >= 12, "truncated DSDIFF chunk header");
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 12];
        file.read_exact(&mut header)?;
        let size = u64::from_be_bytes(header[4..].try_into()?);
        let start = offset + 12;
        ensure!(size <= limit - start, "DSDIFF chunk exceeds its container");
        let end = start + size;
        ensure!(size % 2 <= limit - end, "truncated DSDIFF chunk padding");
        Ok(Self {
            id: header[..4].try_into()?,
            payload: start..end,
            next: end + size % 2,
        })
    }

    fn id3(&self, file: &mut File) -> Result<Tag> {
        file.seek(SeekFrom::Start(self.payload.start))?;
        let mut header = [0; 10];
        ensure!(
            self.payload.end - self.payload.start >= 10,
            "truncated DSDIFF ID3 header"
        );
        file.read_exact(&mut header)?;
        ensure!(
            &header[..3] == b"ID3" && header[6..].iter().all(|&byte| byte < 0x80),
            "invalid DSDIFF ID3 header"
        );
        let size = header[6..]
            .iter()
            .fold(0_u32, |size, &byte| (size << 7) | u32::from(byte));
        ensure!(
            u64::from(size) <= self.payload.end - self.payload.start - 10,
            "DSDIFF ID3 tag exceeds its chunk"
        );
        let mut data = vec![0; 10 + size as usize];
        data[..10].copy_from_slice(&header);
        file.read_exact(&mut data[10..])?;
        Tag::read_from2(Cursor::new(data)).context("decoding DSDIFF ID3")
    }
}

pub fn read(path: &Path) -> Result<Metadata> {
    let mut file = File::open(path)?;
    let mut header = [0; 16];
    file.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"FRM8" && &header[12..] == b"DSD ",
        "invalid DSDIFF form"
    );
    let size = u64::from_be_bytes(header[4..12].try_into()?);
    let end = 12_u64
        .checked_add(size)
        .ok_or_else(|| anyhow!("invalid DSDIFF form size"))?;
    ensure!(
        (16..=file.metadata()?.len()).contains(&end),
        "truncated DSDIFF form"
    );

    let mut offset = 16;
    let mut result = Metadata::default();
    let mut top_level = Metadata::default();
    let mut properties = Metadata::default();
    while offset < end {
        let chunk = Chunk::read(&mut file, offset, end)?;
        match &chunk.id {
            b"ID3 " | b"id3 " => top_level.append_id3(&mut file, &chunk),
            b"PROP" if chunk.payload.end - chunk.payload.start >= 4 => {
                let mut kind = [0; 4];
                file.read_exact(&mut kind)?;
                if &kind == b"SND " {
                    let mut child_offset = chunk.payload.start + 4;
                    while child_offset < chunk.payload.end {
                        let child = Chunk::read(&mut file, child_offset, chunk.payload.end)?;
                        if matches!(&child.id, b"ID3 " | b"id3 ") {
                            properties.append_id3(&mut file, &child);
                        }
                        child_offset = child.next;
                    }
                }
            }
            b"DIIN" => read_native_tags(&mut file, chunk.payload, &mut result.tags)?,
            b"DSD " => result.raw_payload_bytes = Some(chunk.payload.end - chunk.payload.start),
            b"DST " if chunk.payload.end - chunk.payload.start >= 18 => {
                let frame_info = Chunk::read(&mut file, chunk.payload.start, chunk.payload.end)?;
                if &frame_info.id == b"FRTE"
                    && frame_info.payload.end - frame_info.payload.start >= 6
                {
                    let mut data = [0; 6];
                    file.read_exact(&mut data)?;
                    let frames = u32::from_be_bytes(data[..4].try_into()?);
                    let rate = u16::from_be_bytes(data[4..].try_into()?);
                    if frames > 0 && rate > 0 {
                        result.dst_duration_secs = Some(f64::from(frames) / f64::from(rate));
                    }
                }
            }
            _ => {}
        }
        offset = chunk.next;
    }

    // ID3 overrides the same native field. Root overrides PROP per field.
    result.tags.extend(properties.tags);
    result.tags.extend(top_level.tags);
    result.picture = preferred_picture(top_level.picture, properties.picture);
    result.chapters = if top_level.chapters.is_empty() {
        properties.chapters
    } else {
        top_level.chapters
    };
    Ok(result)
}

fn read_native_tags(
    file: &mut File,
    range: Range<u64>,
    tags: &mut BTreeMap<String, String>,
) -> Result<()> {
    let mut offset = range.start;
    while offset < range.end {
        let chunk = Chunk::read(file, offset, range.end)?;
        let key = match &chunk.id {
            b"DITI" => Some("title"),
            b"DIAR" => Some("artist"),
            _ => None,
        };
        if let Some(key) = key.filter(|_| chunk.payload.end - chunk.payload.start >= 4) {
            let mut length = [0; 4];
            file.read_exact(&mut length)?;
            let length = u32::from_be_bytes(length);
            if u64::from(length) <= chunk.payload.end - chunk.payload.start - 4
                && length <= 1024 * 1024
            {
                let mut value = vec![0; length as usize];
                file.read_exact(&mut value)?;
                let text = String::from_utf8(value).unwrap_or_else(|invalid| {
                    invalid.into_bytes().into_iter().map(char::from).collect()
                });
                let text = text.trim_end_matches('\0');
                if !text.is_empty() {
                    tags.entry(key.into()).or_insert_with(|| text.into());
                }
            } else {
                tracing::warn!("Invalid DSDIFF {key} length at {offset}");
            }
        }
        offset = chunk.next;
    }
    Ok(())
}

impl Metadata {
    pub fn duration_secs(&self, bit_rate: u64) -> Option<f64> {
        self.dst_duration_secs.or_else(|| {
            let bytes = self.raw_payload_bytes.filter(|&bytes| bytes > 0)?;
            (bit_rate > 0).then_some(bytes as f64 * 8.0 / bit_rate as f64)
        })
    }

    fn append_id3(&mut self, file: &mut File, chunk: &Chunk) {
        let tag = match chunk.id3(file) {
            Ok(tag) => tag,
            Err(error) => {
                tracing::warn!(offset = chunk.payload.start, %error, "Ignoring unreadable optional DSDIFF ID3 metadata");
                return;
            }
        };
        let mut fields = BTreeMap::new();
        for frame in tag.frames() {
            let key = match frame.id() {
                "TIT2" => "title",
                "TPE1" => "artist",
                "TALB" => "album",
                "TPE2" => "album_artist",
                "TCOM" => "composer",
                "TPE3" => "conductor",
                "TCON" => "genre",
                "TRCK" => "track",
                "TPOS" => "disc",
                "TYER" | "TDRC" => "date",
                "TIT1" | "GRP1" => "grouping",
                "TCOP" => "copyright",
                "TPUB" => "publisher",
                "TENC" => "encoded_by",
                "TSRC" => "isrc",
                "TBPM" => "bpm",
                "TCMP" => "compilation",
                "TSOT" => "title-sort",
                "TSOP" => "artist-sort",
                "TSOA" => "album-sort",
                "TSO2" => "tso2",
                "TSOC" => "tsoc",
                _ => "",
            };
            if let Some(text) = frame.content().text_values() {
                let key = if key.is_empty() {
                    frame.id().to_ascii_lowercase()
                } else {
                    key.into()
                };
                let value = text.collect::<Vec<_>>().join("; ");
                if !value.is_empty() {
                    fields.entry(key).or_insert(value);
                }
            }
        }
        for (key, number, total) in [
            ("track", tag.track(), tag.total_tracks()),
            ("disc", tag.disc(), tag.total_discs()),
        ] {
            if let Some(number) = number {
                let text =
                    total.map_or_else(|| number.to_string(), |total| format!("{number}/{total}"));
                fields.insert(key.into(), text);
            }
        }
        if let Some(genre) = tag.genre_parsed() {
            fields.insert("genre".into(), genre.into_owned());
        }
        if let Some(date) = tag.date_recorded() {
            fields.insert("date".into(), date.to_string());
        }

        for comment in tag.comments() {
            localized(
                &mut fields,
                "comment",
                &comment.lang,
                &comment.description,
                &comment.text,
            );
        }
        for lyrics in tag.lyrics() {
            localized(
                &mut fields,
                "lyrics",
                &lyrics.lang,
                &lyrics.description,
                &lyrics.text,
            );
        }
        for text in tag.extended_texts() {
            let key = text.description.to_lowercase();
            if !key.is_empty() && !fields.contains_key(&key) {
                fields
                    .entry(format!("txxx:{key}"))
                    .or_insert_with(|| text.value.clone());
            }
        }
        for (key, value) in fields {
            self.tags.entry(key).or_insert(value);
        }

        let picture = tag
            .pictures()
            .filter(|picture| !picture.data.is_empty() && picture.mime_type.starts_with("image/"))
            .min_by_key(|picture| picture.picture_type != PictureType::CoverFront)
            .cloned();
        self.picture = preferred_picture(self.picture.take(), picture);
        if self.chapters.is_empty() {
            self.chapters.extend(tag.chapters().cloned());
        }
    }

    pub fn stage_for_mux(&self, include_artwork: bool) -> Result<MuxMetadata> {
        let directory = tempfile::tempdir()?;
        let tags_file = directory.path().join("tags.ffmeta");
        let mut output = File::create(&tags_file)?;
        writeln!(output, ";FFMETADATA1")?;
        for (key, value) in &self.tags {
            if !key.starts_with("txxx:") || !self.tags.contains_key(&key[5..]) {
                writeln!(
                    output,
                    "{}={}",
                    ffmetadata_escape(key.strip_prefix("txxx:").unwrap_or(key)),
                    ffmetadata_escape(value)
                )?;
            }
        }
        for chapter in &self.chapters {
            if chapter.end_time <= chapter.start_time {
                continue;
            }
            writeln!(
                output,
                "[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}",
                chapter.start_time, chapter.end_time
            )?;
            if let Some(title) = chapter
                .frames
                .iter()
                .find(|frame| frame.id() == "TIT2")
                .and_then(|frame| frame.content().text())
            {
                writeln!(output, "title={}", ffmetadata_escape(title))?;
            }
        }
        drop(output);
        let artwork_file = self
            .picture
            .as_ref()
            .filter(|_| include_artwork)
            .map(|picture| -> Result<_> {
                let suffix = match picture.mime_type.as_str() {
                    "image/jpeg" | "image/jpg" => "jpg",
                    "image/png" => "png",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    "image/bmp" => "bmp",
                    other => return Err(anyhow!("unsupported DSDIFF artwork MIME type {other}")),
                };
                let path = directory.path().join(format!("cover.{suffix}"));
                fs::write(&path, &picture.data)?;
                Ok(path)
            })
            .transpose()?;
        Ok(MuxMetadata {
            tags_file,
            artwork_file,
            _directory: directory,
        })
    }
}

fn localized(
    fields: &mut BTreeMap<String, String>,
    field: &str,
    language: &str,
    description: &str,
    value: &str,
) {
    if value.is_empty() {
        return;
    }
    let language = language.to_ascii_lowercase();
    if description.is_empty() && matches!(language.as_str(), "eng" | "und" | "xxx" | "\0\0\0" | "")
    {
        // Prefer a defined English value to an undefined language.
        if language == "eng" {
            fields.insert(field.into(), value.into());
        } else {
            fields.entry(field.into()).or_insert_with(|| value.into());
        }
    } else {
        let key = if description.is_empty() {
            format!("{field}-{language}")
        } else {
            format!("{field}-{language}:{description}")
        };
        fields.entry(key).or_insert_with(|| value.into());
    }
}

fn preferred_picture(first: Option<Picture>, second: Option<Picture>) -> Option<Picture> {
    match (first, second) {
        (Some(first), Some(second))
            if first.picture_type != PictureType::CoverFront
                && second.picture_type == PictureType::CoverFront =>
        {
            Some(second)
        }
        (Some(first), _) => Some(first),
        (None, second) => second,
    }
}

pub struct MuxMetadata {
    pub tags_file: PathBuf,
    pub artwork_file: Option<PathBuf>,
    _directory: tempfile::TempDir,
}

fn ffmetadata_escape(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        if matches!(character, '\\' | '=' | ';' | '#' | '\n') {
            escaped.push('\\');
        }
        if character != '\0' {
            escaped.push(character);
        }
    }
    escaped
}

pub fn extract_artwork(input: &Path, output: &Path) -> Result<()> {
    let picture = read(input)?
        .picture
        .ok_or_else(|| anyhow!("DSDIFF file has no embedded artwork"))?;
    ensure!(
        output.canonicalize().ok().as_ref() != Some(&input.canonicalize()?),
        "artwork output would replace the source audio"
    );
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(&picture.data)?;
    staged.persist(output).context("saving DSDIFF artwork")?;
    Ok(())
}
