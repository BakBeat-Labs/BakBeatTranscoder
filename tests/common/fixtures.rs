// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::f64::consts::TAU;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

pub const COVER_PNG_HEX: &str = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63606060f80f00010401005fe5c34b0000000049454e44ae426082";

pub fn write_pcm_wav(
    path: &Path,
    rate: u32,
    channels: u8,
    bits: u16,
    frames: u32,
    mut sample: impl FnMut(u32) -> i32,
) {
    assert!(matches!(bits, 16 | 24 | 32));
    let channels = u16::from(channels);
    let bytes_per_sample = usize::from(bits / 8);
    let block_align = channels * (bits / 8);
    let data_bytes = frames * u32::from(block_align);
    let padding = data_bytes % 2;
    let mut wav = Vec::with_capacity((44 + data_bytes + padding) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes + padding).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes()); // Integer PCM.
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for frame in 0..frames {
        let bytes = sample(frame).to_le_bytes();
        for _ in 0..channels {
            wav.extend_from_slice(&bytes[..bytes_per_sample]);
        }
    }
    if padding != 0 {
        wav.push(0);
    }
    fs::write(path, wav).expect("write PCM WAV fixture");
}

pub fn write_tone_wav(path: &Path, rate: u32, channels: u8, frames: u32) {
    write_pcm_wav(path, rate, channels, 16, frames, |frame| {
        (12_000.0 * (TAU * 440.0 * f64::from(frame) / f64::from(rate)).sin()).round() as i32
    });
}

pub fn tone_wav(rate: u32, channels: u8, seconds: f64) -> tempfile::TempPath {
    let wav = tempfile::Builder::new()
        .suffix(".wav")
        .tempfile()
        .expect("create PCM WAV fixture")
        .into_temp_path();
    let frames = (f64::from(rate) * seconds).round() as u32;
    write_tone_wav(&wav, rate, channels, frames);
    wav
}

pub fn write_yuv420p(path: &Path, width: usize, height: usize, frames: usize) {
    assert!(width % 2 == 0 && height % 2 == 0);
    let luma_size = width * height;
    let chroma_size = luma_size / 4;
    let mut frame = vec![0; luma_size + 2 * chroma_size];
    let mut output = BufWriter::new(File::create(path).expect("create raw video fixture"));
    for number in 0..frames {
        for (index, value) in frame[..luma_size].iter_mut().enumerate() {
            let x = index % width;
            let y = index / width;
            let texture = (x * y + (x ^ number) * (y ^ number)) % 64;
            *value = (16 + (x * 4 + y * 2 + number * 8 + texture) % 220) as u8;
        }
        let (u, v) = frame[luma_size..].split_at_mut(chroma_size);
        for (index, (u, v)) in u.iter_mut().zip(v).enumerate() {
            *u = 128 + ((index + number * 3) % 32) as u8;
            *v = 128 - ((index + number * 5) % 32) as u8;
        }
        output.write_all(&frame).expect("write raw video fixture");
    }
    output.flush().expect("flush raw video fixture");
}
