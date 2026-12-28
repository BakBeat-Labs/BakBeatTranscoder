// SPDX-License-Identifier: MPL-2.0

use std::fs::File;
use std::io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use dsd2pcm::dff::{DffReader, DffWriter};
use dsd2pcm::dsf::{DsfReader, DsfWriter};
use dsd2pcm::io::{DsdInfo, DsdRead, DsdWrite};
use id3::frame::{Comment, ExtendedText, Lyrics};
use id3::{Tag, TagLike, Version};

const MAX_ID3: usize = 16 << 20;
const IDLE: u8 = 0x69;

#[derive(Clone, Copy)]
pub enum Format {
    Dsf,
    Dff,
}

impl Format {
    pub fn output(path: &Path) -> Result<Self> {
        match path.extension().and_then(|x| x.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("dsf") => Ok(Self::Dsf),
            Some(ext) if ext.eq_ignore_ascii_case("dff") => Ok(Self::Dff),
            _ => bail!("output must have a .dsf or .dff extension"),
        }
    }

    fn reader(self, file: File) -> Result<Box<dyn DsdRead>> {
        Ok(match self {
            Self::Dsf => Box::new(DsfReader::new(file)?),
            Self::Dff => Box::new(DffReader::new(file).context("opening uncompressed DFF")?),
        })
    }
}

pub struct Source {
    pub info: DsdInfo,
    pub channel_type: u32,
    pub tag: Option<Vec<u8>>,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut magic = [0; 4];
        file.read_exact(&mut magic)?;
        file.rewind()?;
        let format = match &magic {
            b"DSD " => Format::Dsf,
            b"FRM8" => Format::Dff,
            _ => bail!("input must be DSF or uncompressed DFF"),
        };
        if let Format::Dsf = format {
            let mut offset = [0; 8];
            file.seek(SeekFrom::Start(20))?;
            file.read_exact(&mut offset)?;
            file.rewind()?;
            let offset = u64::from_le_bytes(offset);
            if offset != 0 {
                let len = file.metadata()?.len();
                ensure!(
                    (92..len).contains(&offset) && len - offset <= MAX_ID3 as u64,
                    "invalid or oversized DSF metadata region"
                );
            }
        }
        let reader = format.reader(file)?;
        let info = reader.info();
        let channel_type = match (
            format,
            info.channels,
            reader.channel_type(),
            reader.channel_mask(),
        ) {
            (Format::Dsf, 1, Some(1), _) | (Format::Dff, 1, _, Some(4)) => 1,
            (Format::Dsf, 2, Some(2), _) | (Format::Dff, 2, _, Some(3)) => 2,
            (Format::Dsf, 5, Some(6), _) | (Format::Dff, 5, _, Some(0x37)) => 6,
            (Format::Dsf, 6, Some(7), _) | (Format::Dff, 6, _, Some(0x3f)) => 7,
            _ => bail!("prototype requires recognized mono, stereo, 5.0 or 5.1 channel order"),
        };
        let tag = match format {
            Format::Dsf => {
                if let Some(tag) = reader.metadata() {
                    Tag::read_from2(Cursor::new(tag)).context("validating source DSF ID3")?;
                    Some(tag.to_vec())
                } else {
                    None
                }
            }
            Format::Dff => dff_tag(path)?,
        };
        Ok(Self {
            info,
            channel_type,
            tag,
        })
    }
}

fn dff_tag(path: &Path) -> Result<Option<Vec<u8>>> {
    let metadata = crate::dsdiff::read(path)?;
    let mut tag = Tag::new();
    for (key, value) in metadata.tags {
        let frame = match key.as_str() {
            "title" => "TIT2",
            "artist" => "TPE1",
            "album" => "TALB",
            "album_artist" | "albumartist" => "TPE2",
            "track" => "TRCK",
            "disc" => "TPOS",
            "genre" => "TCON",
            "composer" => "TCOM",
            "date" => "TDRC",
            "comment" => {
                tag.add_frame(Comment {
                    lang: "eng".into(),
                    description: String::new(),
                    text: value,
                });
                continue;
            }
            "lyrics" => {
                tag.add_frame(Lyrics {
                    lang: "eng".into(),
                    description: String::new(),
                    text: value,
                });
                continue;
            }
            _ => {
                let description = key.strip_prefix("txxx:").unwrap_or(&key).to_owned();
                tag.add_frame(ExtendedText { description, value });
                continue;
            }
        };
        tag.set_text(frame, value);
    }
    if let Some(picture) = metadata.picture {
        tag.add_frame(picture);
    }
    for chapter in metadata.chapters {
        tag.add_frame(chapter);
    }
    if tag.frames().next().is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    tag.write_to(&mut bytes, Version::Id3v24)?;
    ensure!(
        bytes.len() <= MAX_ID3,
        "resolved DFF ID3 exceeds the prototype limit"
    );
    Ok(Some(bytes))
}

enum Writer<'a> {
    Dsf(DsfWriter<BufWriter<&'a mut File>>),
    Dff(DffWriter<BufWriter<&'a mut File>>, Option<Vec<u8>>),
}

pub struct Sink<'a> {
    writer: Writer<'a>,
    samples: u64,
    written: u64,
}

impl<'a> Sink<'a> {
    pub fn new(
        file: &'a mut File,
        format: Format,
        source: Source,
        rate: u32,
        samples: u64,
    ) -> Result<Self> {
        let file = BufWriter::new(file);
        let writer = match format {
            Format::Dsf => {
                let mut writer =
                    DsfWriter::new(file, source.info.channels, rate, Some(source.channel_type))?;
                writer.set_metadata(source.tag);
                Writer::Dsf(writer)
            }
            Format::Dff => Writer::Dff(
                DffWriter::new(file, source.info.channels, rate)?,
                source.tag,
            ),
        };
        Ok(Self {
            writer,
            samples,
            written: 0,
        })
    }

    pub fn write(&mut self, channels: &mut [Vec<u8>]) -> Result<()> {
        let remaining = self.samples.div_ceil(8) - self.written;
        let take = remaining.min(channels[0].len() as u64) as usize;
        if take == 0 {
            return Ok(());
        }
        self.written += take as u64;
        for channel in channels.iter_mut() {
            channel.truncate(take);
            if self.written == self.samples.div_ceil(8) && !self.samples.is_multiple_of(8) {
                let mask = u8::MAX >> (self.samples % 8);
                channel[take - 1] = (channel[take - 1] & !mask) | (IDLE & mask);
            }
        }
        match &mut self.writer {
            Writer::Dsf(writer) => writer.write_bytes(channels)?,
            Writer::Dff(writer, _) => writer.write_bytes(channels)?,
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        ensure!(
            self.written == self.samples.div_ceil(8),
            "encoder produced an incomplete payload"
        );
        match self.writer {
            Writer::Dsf(mut writer) => writer.finish(self.samples)?,
            Writer::Dff(mut writer, tag) => {
                writer.finish(self.samples)?;
                if let Some(tag) = tag {
                    let mut file = writer.into_inner();
                    file.write_all(b"ID3 ")?;
                    file.write_all(&(tag.len() as u64).to_be_bytes())?;
                    file.write_all(&tag)?;
                    if tag.len() % 2 == 1 {
                        file.write_all(&[0])?;
                    }
                    let end = file.stream_position()?;
                    file.seek(SeekFrom::Start(4))?;
                    file.write_all(&(end - 12).to_be_bytes())?;
                    file.flush()?;
                }
            }
        }
        Ok(())
    }
}

pub fn verify(
    file: &mut File,
    format: Format,
    channels: u16,
    rate: u32,
    samples: u64,
) -> Result<u64> {
    file.rewind()?;
    let actual = format.reader(file.try_clone()?)?.info();
    let stored_samples = match format {
        Format::Dsf => samples,
        Format::Dff => samples.div_ceil(8) * 8,
    };
    ensure!(
        actual == DsdInfo::new(channels, rate, stored_samples),
        "staged output has unexpected geometry"
    );
    Ok(stored_samples)
}
