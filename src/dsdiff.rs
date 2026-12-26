// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ID3 metadata carried by DSDIFF. FFmpeg still supplies the stream geometry
//! and decodes the DSD or DST audio.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

use anyhow::{anyhow, ensure, Context, Result};
use symphonia::core::io::BufReader;
use symphonia::core::meta::{MetadataBuilder, MetadataRevision, StandardVisualKey, Visual};
use symphonia_metadata::id3v2::read_id3v2;

pub struct Id3Metadata {
    top_level: Option<MetadataRevision>,
    properties: Option<MetadataRevision>,
}

impl Id3Metadata {
    /// Apply properties first so a top-level ID3 tag takes precedence.
    pub fn revisions(&self) -> impl Iterator<Item = &MetadataRevision> {
        self.properties.iter().chain(self.top_level.iter())
    }

    pub fn artwork(&self) -> Option<&Visual> {
        let pictures = self
            .top_level
            .iter()
            .chain(self.properties.iter())
            .flat_map(|tag| tag.visuals())
            .filter(|picture| !picture.data.is_empty() && picture.media_type.starts_with("image/"));
        pictures
            .clone()
            .find(|picture| picture.usage == Some(StandardVisualKey::FrontCover))
            .or_else(|| pictures.into_iter().next())
    }
}

pub fn read_id3(path: &Path) -> Result<Id3Metadata> {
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

    let (top_level, properties) = locate_id3(&mut file, 16..end, true)?;
    Ok(Id3Metadata {
        top_level: top_level
            .map(|range| read_tag(&mut file, range))
            .transpose()?,
        properties: properties
            .map(|range| read_tag(&mut file, range))
            .transpose()?,
    })
}

/// Walk the outer form and the immediate children of `PROP/SND `. Audio and
/// all other chunks are skipped by seeking, including multi-gigabyte DST data.
fn locate_id3(
    file: &mut File,
    range: Range<u64>,
    allow_properties: bool,
) -> Result<(Option<Range<u64>>, Option<Range<u64>>)> {
    let mut id3 = None;
    let mut properties = None;
    let mut offset = range.start;
    while offset < range.end {
        ensure!(range.end - offset >= 12, "truncated DSDIFF chunk header");
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 12];
        file.read_exact(&mut header)?;
        let size = u64::from_be_bytes(header[4..].try_into()?);
        let start = offset + 12;
        ensure!(
            size <= range.end - start,
            "DSDIFF chunk extends past its container"
        );
        let end = start + size;
        let padding = size % 2;
        ensure!(padding <= range.end - end, "truncated DSDIFF chunk padding");
        match &header[..4] {
            b"ID3 " | b"id3 " if id3.is_none() => id3 = Some(start..end),
            b"PROP" if allow_properties && properties.is_none() && size >= 4 => {
                let mut kind = [0; 4];
                file.read_exact(&mut kind)?;
                if &kind == b"SND " {
                    properties = locate_id3(file, start + 4..end, false)?.0;
                }
            }
            _ => {}
        }
        offset = end + padding;
    }
    Ok((id3, properties))
}

fn read_tag(file: &mut File, range: Range<u64>) -> Result<MetadataRevision> {
    ensure!(range.end - range.start >= 10, "truncated DSDIFF ID3 header");
    file.seek(SeekFrom::Start(range.start))?;
    let mut header = [0; 10];
    file.read_exact(&mut header)?;
    ensure!(
        &header[..3] == b"ID3" && header[6..].iter().all(|byte| byte < &0x80),
        "invalid DSDIFF ID3 header"
    );
    let size = header[6..]
        .iter()
        .fold(0_u32, |size, &byte| (size << 7) | u32::from(byte));
    ensure!(
        u64::from(size) <= range.end - range.start - 10,
        "DSDIFF ID3 tag extends past its chunk"
    );
    let mut bytes = vec![0; 10 + size as usize];
    bytes[..10].copy_from_slice(&header);
    file.read_exact(&mut bytes[10..])?;
    let mut metadata = MetadataBuilder::new();
    read_id3v2(&mut BufReader::new(&bytes), &mut metadata).context("parsing DSDIFF ID3 tag")?;
    Ok(metadata.metadata())
}

pub fn extract_artwork(input: &Path, output: &Path) -> Result<()> {
    let id3 = read_id3(input)?;
    let picture = id3
        .artwork()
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
