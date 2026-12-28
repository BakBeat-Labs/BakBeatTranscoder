// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{adapters::ffmpeg::codec_to_ffmpeg, binaries, graph::EncodeParams, probe};

const MASTERING: &str = "Mastering display metadata";
const LIGHT_LEVEL: &str = "Content light level metadata";
const PRIVATE_SEI: &str = "H.26[45] User Data Unregistered SEI message";
const COLOR_FIELDS: &[&str] = &[
    "color_range",
    "color_space",
    "color_transfer",
    "color_primaries",
    "chroma_location",
];

type Metadata = BTreeMap<String, String>;

/// Expectations recorded with an opted-in graph so verify and resume work
/// even if the original file is no longer accessible.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoPreservation {
    streams: Vec<Stream>,
    chapters: Vec<Chapter>,
    picture: Picture,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stream {
    kind: String,
    codec: String,
    tags: Metadata,
    flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Chapter {
    start: f64,
    end: f64,
    tags: Metadata,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Picture {
    pixel_format: String,
    color: Metadata,
    display_aspect_ratio: Option<f64>,
    frames: u64,
    static_hdr: Metadata,
}

impl VideoPreservation {
    pub(crate) fn prepare(path: &Path, params: &EncodeParams) -> Result<Self> {
        let source = Self::inspect(path, true)?;
        let codec = params
            .video_codec
            .as_deref()
            .context("missing video codec")?;
        if let Some(requested) = params.pixel_format.as_deref() {
            ensure!(
                requested == source.pixel_format(),
                "pixel format {requested} would change the source format {}",
                source.pixel_format()
            );
        }
        let transfer = source
            .picture
            .color
            .get("color_transfer")
            .map(String::as_str);
        if matches!(transfer, Some("smpte2084" | "arib-std-b67"))
            || !source.picture.static_hdr.is_empty()
        {
            ensure!(
                codec == "av1",
                "keeping HDR in preservation mode requires the AV1 encoder; requested {codec}"
            );
            ensure!(
                matches!(transfer, Some("smpte2084" | "arib-std-b67"))
                    && source.picture.color.contains_key("color_primaries")
                    && source.picture.color.contains_key("color_space"),
                "HDR color signaling is incomplete"
            );
        }
        check_mux_and_pixel_format(path, codec, source.pixel_format(), source.streams.len() > 1)?;
        Ok(source)
    }

    pub(crate) fn pixel_format(&self) -> &str {
        &self.picture.pixel_format
    }

    pub(crate) fn dispositions(&self) -> impl Iterator<Item = (usize, String)> + '_ {
        self.streams.iter().enumerate().map(|(index, stream)| {
            let flags = if stream.flags.is_empty() {
                "0".into()
            } else {
                stream.flags.join("+")
            };
            (index, flags)
        })
    }

    pub(crate) fn verify(
        &self,
        path: &Path,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<()> {
        let output = Self::inspect(path, false)?;
        ensure!(
            self.streams.len() == output.streams.len(),
            "expected {} streams, found {}",
            self.streams.len(),
            output.streams.len()
        );
        for (index, (before, after)) in self.streams.iter().zip(&output.streams).enumerate() {
            ensure!(
                before.kind == after.kind
                    && (before.kind == "video" || before.codec == after.codec),
                "stream {index}: expected {} {}, found {} {}",
                before.kind,
                before.codec,
                after.kind,
                after.codec
            );
            ensure!(
                before.tags == after.tags && before.flags == after.flags,
                "stream {index}: {} track tags or dispositions changed",
                before.kind
            );
        }
        ensure!(
            self.chapters.len() == output.chapters.len(),
            "chapter count changed"
        );
        for (index, (before, after)) in self.chapters.iter().zip(&output.chapters).enumerate() {
            // Matroska carries timestamps at millisecond precision in this toolchain.
            ensure!(
                (before.start - after.start).abs() <= 0.001
                    && (before.end - after.end).abs() <= 0.001
                    && before.tags == after.tags,
                "chapter {}: timing or tags changed",
                index + 1
            );
        }
        ensure!(
            self.picture.pixel_format == output.picture.pixel_format,
            "video pixel format changed"
        );
        for (key, value) in &self.picture.color {
            ensure!(
                output.picture.color.get(key) == Some(value),
                "video {key} changed from {value}"
            );
        }
        ensure!(
            self.picture.static_hdr == output.picture.static_hdr,
            "static HDR metadata changed"
        );
        ensure!(
            self.picture.frames == output.picture.frames,
            "decoded video frame count changed from {} to {}",
            self.picture.frames,
            output.picture.frames
        );
        if let Some(before) = self.picture.display_aspect_ratio {
            let after = output
                .picture
                .display_aspect_ratio
                .context("output aspect ratio is unavailable")?;
            // Allow rounding by one output pixel on either axis.
            let tolerance = 1.0 / f64::from(width.unwrap_or(1).max(1))
                + 1.0 / f64::from(height.unwrap_or(1).max(1));
            ensure!(
                (before - after).abs() / before <= tolerance,
                "display aspect ratio changed"
            );
        }
        Ok(())
    }

    fn inspect(path: &Path, report_limitations: bool) -> Result<Self> {
        let details = probe::run_ffprobe_json_with_options(path, &[])?;
        let streams = details["streams"]
            .as_array()
            .context("no stream inventory")?;
        let mut picture = None;
        let mut inventory = Vec::new();
        for stream in streams {
            let kind = stream["codec_type"]
                .as_str()
                .context("unknown stream type")?;
            let codec = stream["codec_name"]
                .as_str()
                .context("unknown stream codec")?;
            let flags: Vec<_> = stream["disposition"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, value)| value.as_u64() == Some(1))
                .map(|(key, _)| key.clone())
                .collect();
            match kind {
                "audio" | "subtitle" | "attachment" => {}
                "video" => {
                    ensure!(!flags.iter().any(|flag| flag == "attached_pic" || flag == "timed_thumbnails"),
                        "embedded picture or thumbnail video track cannot be preserved in this Matroska mode");
                    ensure!(
                        picture.replace(stream).is_none(),
                        "alternate video tracks cannot be preserved in this mode"
                    );
                }
                _ => bail!(
                    "stream {}: {kind} ({codec}) cannot be preserved in Matroska",
                    stream["index"]
                ),
            }
            inventory.push(Stream {
                kind: kind.into(),
                codec: codec.into(),
                tags: tags(stream, Some(&["language", "title", "filename", "mimetype"])),
                flags,
            });
        }
        let video = picture.context("no primary video track")?;
        if let Some(field_order) = video["field_order"].as_str() {
            ensure!(
                matches!(field_order, "progressive" | "unknown"),
                "interlaced picture cannot be preserved in this mode ({field_order})"
            );
        }
        let pixel_format = video["pix_fmt"]
            .as_str()
            .context("unknown source pixel format")?
            .into();
        let mut static_hdr = Metadata::new();
        for side in video["side_data_list"].as_array().into_iter().flatten() {
            let kind = side["side_data_type"]
                .as_str()
                .context("unknown video side data")?;
            if check_side_data(kind)? {
                for (key, value) in side.as_object().into_iter().flatten() {
                    if key != "side_data_type" {
                        let scalar = value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string());
                        record_hdr(&mut static_hdr, kind, key, &scalar)?;
                    }
                }
            }
        }
        let (frames, private_sei) = scan_frames(path, &mut static_hdr)?;
        if report_limitations && private_sei {
            tracing::warn!(path = %path.display(), "unregistered video SEI is encoder-private and may be omitted");
        }
        let chapters = details["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|chapter| {
                Ok(Chapter {
                    start: chapter_time(chapter, "start_time")?,
                    end: chapter_time(chapter, "end_time")?,
                    tags: tags(chapter, None),
                })
            })
            .collect::<Result<_>>()?;
        let color = COLOR_FIELDS
            .iter()
            .filter_map(|&key| {
                let value = video[key]
                    .as_str()
                    .filter(|&value| !matches!(value, "unknown" | "unspecified" | "reserved"))?;
                Some((key.into(), value.into()))
            })
            .collect();
        let display_aspect_ratio = video["display_aspect_ratio"]
            .as_str()
            .and_then(aspect_ratio)
            .or_else(|| {
                let w = video["width"].as_u64()?;
                let h = video["height"].as_u64()?;
                (w > 0 && h > 0).then_some(w as f64 / h as f64)
            });
        Ok(Self {
            streams: inventory,
            chapters,
            picture: Picture {
                pixel_format,
                color,
                display_aspect_ratio,
                frames,
                static_hdr,
            },
        })
    }
}

fn aspect_ratio(value: &str) -> Option<f64> {
    let (a, b) = value.split_once(':')?;
    let (a, b) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
    (a > 0 && b > 0).then_some(f64::from(a) / f64::from(b))
}

fn tags(value: &Value, keys: Option<&[&str]>) -> Metadata {
    value["tags"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let key = key.to_ascii_lowercase();
            let value = value.as_str()?;
            // Some containers use 'und' where others omit a language.
            if (key == "language" && value == "und")
                || keys.is_some_and(|keys| !keys.contains(&key.as_str()))
            {
                return None;
            }
            Some((key, value.into()))
        })
        .collect()
}

fn chapter_time(chapter: &Value, key: &str) -> Result<f64> {
    chapter[key]
        .as_str()
        .context("missing chapter time")?
        .parse()
        .context("invalid chapter time")
}

fn check_side_data(kind: &str) -> Result<bool> {
    match kind {
        MASTERING | LIGHT_LEVEL => Ok(true),
        // Unregistered encoder-private SEI has no portable container representation.
        PRIVATE_SEI => Ok(false),
        _ => bail!("video side data '{kind}' cannot be preserved"),
    }
}

fn record_hdr(metadata: &mut Metadata, kind: &str, key: &str, value: &str) -> Result<()> {
    // ffprobe can report equivalent ratios with different denominators after remuxing.
    let (a, b) = value.split_once('/').unwrap_or((value, "1"));
    let (mut n, mut d): (u64, u64) = (a.parse()?, b.parse()?);
    ensure!(d > 0, "invalid HDR metadata ratio");
    let (mut x, mut y) = (n, d);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    n /= x;
    d /= x;
    let value = format!("{n}/{d}");
    let entry = metadata
        .entry(format!("{kind}/{key}"))
        .or_insert_with(|| value.clone());
    ensure!(
        *entry == value,
        "changing HDR metadata '{kind}/{key}' cannot be preserved"
    );
    Ok(())
}

/// Inspect in-band metadata too: HDR10+, Dolby Vision and captions can appear
/// later in the picture stream. Read one line at a time even for long movies.
fn scan_frames(path: &Path, static_hdr: &mut Metadata) -> Result<(u64, bool)> {
    let ffprobe =
        binaries::find_ffprobe().context("ffprobe is required for stream preservation")?;
    let mut errors = tempfile::tempfile()?;
    let mut child = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-select_streams",
            "V:0",
            "-show_frames",
            "-show_entries",
            "frame=media_type,interlaced_frame:frame_side_data",
            "-of",
            "compact",
            "-i",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(errors.try_clone()?)
        .spawn()?;
    let inspected = BufReader::new(child.stdout.take().context("missing frame probe output")?)
        .lines()
        .try_fold(
            (0u64, false),
            |(count, mut private_sei), line| -> Result<_> {
                let line = line?;
                let mut hdr_type = None;
                for field in line.split('|') {
                    let Some((key, value)) = field.split_once('=') else {
                        continue;
                    };
                    let key = key.rsplit(':').next().unwrap_or(key);
                    if key == "interlaced_frame" {
                        ensure!(
                            value != "1",
                            "interlaced video frame cannot be preserved in this mode"
                        );
                    } else if key == "side_data_type" {
                        private_sei |= value == PRIVATE_SEI;
                        hdr_type = check_side_data(value)?.then_some(value);
                    } else if let Some(kind) = hdr_type {
                        record_hdr(static_hdr, kind, key, value)?;
                    }
                }
                Ok((count + u64::from(line.starts_with("frame|")), private_sei))
            },
        );
    if inspected.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let (count, private_sei) = inspected?;
    errors.rewind()?;
    let mut diagnostic = String::new();
    errors.take(4096).read_to_string(&mut diagnostic)?;
    ensure!(
        status.success() && diagnostic.is_empty(),
        "decoding picture for preservation: {}",
        diagnostic.trim()
    );
    ensure!(count > 0, "no decodable video frames");
    Ok((count, private_sei))
}

fn check_mux_and_pixel_format(
    path: &Path,
    codec: &str,
    pixel_format: &str,
    has_side_streams: bool,
) -> Result<()> {
    let ffmpeg = binaries::find_ffmpeg().context("FFmpeg is required for stream preservation")?;
    let encoder = codec_to_ffmpeg(codec)?;
    let help = Command::new(&ffmpeg)
        .args(["-hide_banner", "-h", &format!("encoder={encoder}")])
        .output()?;
    let text = String::from_utf8_lossy(&help.stdout);
    let formats = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("Supported pixel formats:"));
    ensure!(
        formats.is_some_and(|formats| formats
            .split_whitespace()
            .any(|format| format == pixel_format)),
        "encoder {encoder} does not report support for source pixel format {pixel_format}"
    );
    if has_side_streams {
        // Ask the real muxer about source codecs/extradata without encoding any video.
        let trial = Command::new(&ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(path)
            .args([
                "-map",
                "0",
                "-map",
                "-0:v",
                "-c",
                "copy",
                "-map_chapters",
                "0",
                "-t",
                "0",
                "-f",
                "matroska",
                "pipe:1",
            ])
            .stdout(Stdio::null())
            .output()?;
        ensure!(
            trial.status.success(),
            "Matroska cannot carry the source side streams: {}",
            String::from_utf8_lossy(&trial.stderr).trim()
        );
    }
    Ok(())
}
