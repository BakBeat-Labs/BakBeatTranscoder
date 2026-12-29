// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{bail, ensure, Result};

use super::flaccompagnon::UpsamplingMeter;
use super::{MAX_CHANNELS, MAX_PCM_BYTES};

#[derive(Clone, Copy)]
pub(super) enum Encoding {
    S16,
    S24,
    S32,
    F32,
    F64,
}

impl Encoding {
    pub(super) fn integer(bits: u32) -> Option<Self> {
        match bits {
            1..=16 => Some(Self::S16),
            17..=24 => Some(Self::S24),
            25..=32 => Some(Self::S32),
            _ => None,
        }
    }

    pub(super) fn codec(self) -> &'static str {
        match self {
            Self::S16 => "pcm_s16le",
            Self::S24 => "pcm_s24le",
            Self::S32 => "pcm_s32le",
            Self::F32 => "pcm_f32le",
            Self::F64 => "pcm_f64le",
        }
    }

    fn bytes(self) -> usize {
        match self {
            Self::S16 => 2,
            Self::S24 => 3,
            Self::S32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    fn wave_tag(self) -> u16 {
        match self {
            Self::F32 | Self::F64 => 3,
            _ => 1,
        }
    }

    fn sample(self, bytes: &[u8]) -> (f64, u32) {
        let integer = match self {
            Self::S16 => i32::from(i16::from_le_bytes([bytes[0], bytes[1]])) << 16,
            Self::S24 => i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]),
            Self::S32 => i32::from_le_bytes(bytes.try_into().expect("s32 sample")),
            Self::F32 => {
                return (
                    f64::from(f32::from_le_bytes(bytes.try_into().expect("f32 sample"))),
                    0,
                )
            }
            Self::F64 => return (f64::from_le_bytes(bytes.try_into().expect("f64 sample")), 0),
        };
        (f64::from(integer) / 2_147_483_648.0, integer as u32)
    }
}

pub(super) struct Measurements {
    pub frames: u64,
    pub varies: bool,
    pub exact_bits_by_channel: Vec<u32>,
}

// Read only the RIFF WAV produced in our private temp directory. Validate its
// geometry before handing it to either analysis engine.
pub(super) fn measure(
    path: &Path,
    encoding: Encoding,
    rate: u32,
    channels: usize,
    mut meter: Option<&mut UpsamplingMeter>,
) -> Result<Measurements> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(len < MAX_PCM_BYTES, "decoded PCM size limit reached");
    let mut reader = BufReader::new(file);
    let mut header = [0; 12];
    reader.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"RIFF"
            && &header[8..] == b"WAVE"
            && u64::from(le_u32(&header[4..8])) + 8 == len,
        "invalid decoded WAV header"
    );

    let frame_bytes = channels * encoding.bytes();
    let mut format_checked = false;
    while reader.stream_position()? + 8 <= len {
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let bytes = u64::from(le_u32(&chunk[4..]));
        let end = reader.stream_position()? + bytes + bytes % 2;
        ensure!(end <= len, "truncated decoded WAV chunk");
        match &chunk[..4] {
            b"fmt " => {
                ensure!(matches!(bytes, 16 | 18 | 40), "invalid decoded WAV format");
                let mut fmt = [0; 40];
                reader.read_exact(&mut fmt[..bytes as usize])?;
                let mut tag = le_u16(&fmt[..2]);
                if tag == 0xfffe && bytes == 40 {
                    tag = le_u16(&fmt[24..26]);
                }
                ensure!(
                    tag == encoding.wave_tag()
                        && usize::from(le_u16(&fmt[2..4])) == channels
                        && le_u32(&fmt[4..8]) == rate
                        && usize::from(le_u16(&fmt[12..14])) == frame_bytes
                        && usize::from(le_u16(&fmt[14..16])) == encoding.bytes() * 8,
                    "decoded WAV geometry changed"
                );
                format_checked = true;
            }
            b"data" => {
                ensure!(
                    format_checked && bytes % frame_bytes as u64 == 0,
                    "invalid decoded WAV data"
                );
                let frames = bytes / frame_bytes as u64;
                let mut mask = [0_u32; MAX_CHANNELS];
                let mut first = [0.0_f64; MAX_CHANNELS];
                let mut samples = [0.0_f32; MAX_CHANNELS];
                let mut varies = false;
                let mut buffer = vec![0; frame_bytes * 2048];
                let mut offset = 0;
                while offset < frames {
                    let count = (frames - offset).min(2048) as usize;
                    let block = &mut buffer[..count * frame_bytes];
                    reader.read_exact(block)?;
                    for (i, frame) in block.chunks_exact(frame_bytes).enumerate() {
                        for (channel, bytes) in frame.chunks_exact(encoding.bytes()).enumerate() {
                            let (value, bits) = encoding.sample(bytes);
                            ensure!(value.is_finite(), "nonfinite decoded PCM sample");
                            if offset == 0 && i == 0 {
                                first[channel] = value;
                            }
                            varies |= value != first[channel];
                            mask[channel] |= bits;
                            if meter.is_some() {
                                samples[channel] = value as f32;
                                ensure!(samples[channel].is_finite(), "sample exceeds meter range");
                            }
                        }
                        if let Some(meter) = meter.as_deref_mut() {
                            meter.push_frame(&samples[..channels]);
                        }
                    }
                    offset += count as u64;
                }
                return Ok(Measurements {
                    frames,
                    varies,
                    exact_bits_by_channel: mask[..channels]
                        .iter()
                        .map(|bits| 32 - bits.trailing_zeros())
                        .collect(),
                });
            }
            _ => {}
        }
        reader.seek(SeekFrom::Start(end))?;
    }
    bail!("decoded WAV has no PCM data")
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().expect("two-byte WAV field"))
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("four-byte WAV field"))
}
