// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ATRAC Advanced Lossless (AAL): profiles, file identification, and the
//! subprocess boundary to `atracdenc-aal` (LGPL-2.1-or-later, separate
//! executable).
//!
//! Identification reads only the OMA container framing. All audio
//! reconstruction is done by the native AAL decoder: FFmpeg plays the lossy
//! core layer of these files and does not reproduce the original PCM.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};

pub const SAMPLE_RATE_HZ: u32 = 44_100;
pub const CHANNELS: u8 = 2;
pub const BITS_PER_SAMPLE: u32 = 16;

/// One of the ten upstream AAL configurations.
#[derive(Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: &'static str,
    /// BBT codec name: `aal3` (ATRAC3 core) or `aalp` (ATRAC3plus core).
    pub codec: &'static str,
    /// Nominal lossy-core bitrate. The lossless file is far larger.
    pub core_kbps: u32,
    core_bytes: u16,
    frame_samples: u16,
    pcm_trim: u16,
    oma_codec_id: u8,
    oma_frame_parameters: u8,
    core_parameters: u32,
}

macro_rules! aalp {
    ($kbps:literal, $bytes:literal, $params:literal) => {
        Profile {
            id: concat!("aalp-", $kbps),
            codec: "aalp",
            core_kbps: $kbps,
            core_bytes: $bytes,
            frame_samples: 2048,
            pcm_trim: 368,
            oma_codec_id: 0x21,
            oma_frame_parameters: 0x91,
            core_parameters: $params,
        }
    };
}

pub const PROFILES: [Profile; 10] = [
    Profile {
        id: "aal3-132",
        codec: "aal3",
        core_kbps: 132,
        core_bytes: 384,
        frame_samples: 1024,
        pcm_trim: 138,
        oma_codec_id: 0x22,
        oma_frame_parameters: 0x52,
        core_parameters: 0x00_2030,
    },
    aalp!(48, 280, 0x00_2822),
    aalp!(64, 376, 0x00_282e),
    aalp!(96, 560, 0x00_2845),
    aalp!(128, 744, 0x00_285c),
    aalp!(160, 936, 0x00_2874),
    aalp!(192, 1120, 0x00_288b),
    aalp!(256, 1488, 0x00_28b9),
    aalp!(320, 1864, 0x00_28e8),
    aalp!(352, 2048, 0x00_28ff),
];

pub fn is_aal_codec(codec: &str) -> bool {
    matches!(codec, "aal3" | "aalp")
}

/// Resolve a request to exactly one profile. Unsupported settings fail; a
/// different core is never substituted.
pub fn requested_profile(
    codec: &str,
    profile: Option<&str>,
    bitrate_kbps: Option<u32>,
) -> Result<&'static Profile> {
    let of_codec = || PROFILES.iter().filter(|p| p.codec == codec);
    let supported = || of_codec().map(|p| p.id).collect::<Vec<_>>().join(", ");

    let found = match (profile, bitrate_kbps) {
        (Some(id), _) => of_codec().find(|p| p.id.eq_ignore_ascii_case(id)),
        (None, Some(kbps)) => of_codec().find(|p| p.core_kbps == kbps),
        (None, None) => {
            let default = if codec == "aal3" { 132 } else { 352 };
            of_codec().find(|p| p.core_kbps == default)
        }
    };
    let found = found.ok_or_else(|| {
        anyhow!(
            "unsupported {codec} profile or core bitrate; supported: {}",
            supported()
        )
    })?;
    if let Some(kbps) = bitrate_kbps {
        if kbps != found.core_kbps {
            bail!(
                "--audio-profile {} contradicts --bitrate {kbps}; its core is {} kbps",
                found.id,
                found.core_kbps
            );
        }
    }
    Ok(found)
}

/// Facts about an AAL file, read from its container framing.
#[derive(Debug)]
pub struct AalFile {
    pub profile: &'static Profile,
    pub sample_frames: u64,
    pub payload_bytes: u64,
}

/// Identify an AAL file by content.
///
/// Returns `Ok(None)` for anything that is not AAL, including ordinary lossy
/// ATRAC in OMA. A file that declares AAL but is damaged, truncated, encrypted
/// or of an unsupported configuration is an error.
pub fn inspect(path: &Path) -> Result<Option<AalFile>> {
    let Ok(file) = File::open(path) else {
        return Ok(None);
    };
    let mut reader = BufReader::new(file);
    let Some(header) = read_ea3_header(&mut reader) else {
        return Ok(None);
    };
    // OMA codec ids 33 and 34 are the two AAL variants.
    if !matches!(header[32], 0x21 | 0x22) {
        return Ok(None);
    }

    let invalid = |what: &str| anyhow!("invalid AAL file {}: {what}", path.display());
    if !is_unprotected_oma(&header) {
        return Err(invalid("encrypted OMA is unsupported"));
    }
    let parameters = (u32::from(header[49]) << 16) | u32::from(be16(&header[50..]));
    let profile = PROFILES
        .iter()
        .find(|p| p.oma_codec_id == header[32] && p.core_parameters == parameters)
        .filter(|p| {
            header[48] == u8::from(p.codec == "aalp")
                && be16(&header[33..]) & 0xfff0 == u16::from(p.oma_frame_parameters) << 8
        })
        .ok_or_else(|| invalid("unsupported codec or core configuration"))?;

    let samples = u64::from(profile.frame_samples);
    let packets = u64::from(be32(&header[40..]));
    let tail = u64::from(be16(&header[34..]));
    if packets < 2 || tail == 0 || tail > samples {
        return Err(invalid("bad packet or sample count"));
    }
    let declared = (packets - 2) * samples + tail;
    let carry = if tail + u64::from(profile.pcm_trim) > samples {
        samples
    } else {
        0
    };
    let sample_frames = declared
        .checked_sub(carry)
        .filter(|&frames| frames > 0)
        .ok_or_else(|| invalid("empty PCM length"))?;

    // Walk the packets so truncation and trailing data are caught.
    let length = reader.get_ref().metadata()?.len();
    let mut position = reader.stream_position()?;
    let mut payload_bytes = 0;
    for ordinal in 0..packets {
        let mut block = [0_u8; 24];
        reader
            .read_exact(&mut block)
            .map_err(|_| invalid("truncated packet"))?;
        let size = u64::from(be16(&block[4..]));
        let last = be16(&block[12..]) & 0x8000 != 0;
        if !block.starts_with(b"BLK")
            || u64::from(be32(&block[8..])) != ordinal
            || last != (ordinal + 1 == packets)
            || size < u64::from(profile.core_bytes)
        {
            return Err(invalid("bad packet framing"));
        }
        position += 24 + size;
        payload_bytes += size;
        if position > length {
            return Err(invalid("truncated packet"));
        }
        reader.seek(SeekFrom::Current(size as i64))?;
    }
    if position != length {
        return Err(invalid("unexpected trailing data"));
    }

    Ok(Some(AalFile {
        profile,
        sample_frames,
        payload_bytes,
    }))
}

/// Read the EA3 container header and leave the reader at the encoded audio.
/// The optional tag is skipped by length without reading its payload.
pub(crate) fn read_ea3_header(reader: &mut (impl Read + Seek)) -> Option<[u8; 96]> {
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut start = [0_u8; 10];
    reader.read_exact(&mut start).ok()?;
    let mut offset = 0;
    if start.starts_with(b"ea3") || start.starts_with(b"ID3") {
        if start[6..10].iter().any(|&byte| byte > 0x7f) {
            return None;
        }
        let size = start[6..10]
            .iter()
            .fold(0_u64, |size, &byte| (size << 7) | u64::from(byte));
        let footer = start[3] == 4 && start[5] & 0x10 != 0;
        offset = 10 + size + if footer { 10 } else { 0 };
    }
    let mut header = [0_u8; 96];
    reader.seek(SeekFrom::Start(offset)).ok()?;
    reader.read_exact(&mut header).ok()?;
    (header.starts_with(b"EA3") && header[4..6] == [0, 96]).then_some(header)
}

pub(crate) fn is_unprotected_oma(header: &[u8; 96]) -> bool {
    matches!(be16(&header[6..]), 0xff80 | 0xffff)
}

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// What the installed `atracdenc-aal` reports about itself.
pub struct ToolReport {
    pub version: String,
    pub profiles: Vec<&'static str>,
}

/// Ask the binary for its version and profile list, so capability reporting
/// reflects the actual executable rather than what BBT expects.
pub fn tool_report(binary: &Path) -> Option<ToolReport> {
    let text = |argument: &str| {
        let output = Command::new(binary).arg(argument).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let version = text("--version")?
        .trim()
        .strip_prefix("AtracDEnc-AAL ")?
        .to_string();
    let listing = text("--list-profiles")?;
    let listed: Vec<&str> = listing
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    let profiles = PROFILES
        .iter()
        .map(|p| p.id)
        .filter(|id| listed.contains(id))
        .collect();
    Some(ToolReport { version, profiles })
}

/// Encode a 44.1 kHz / 16-bit / stereo PCM WAV. The tool verifies every packet
/// against the input and refuses to overwrite `output`.
pub fn encode(binary: &Path, wav: &Path, output: &Path, profile: &Profile) -> Result<()> {
    let mut command = Command::new(binary);
    command.args(["--profile", profile.id, "-i"]).arg(wav);
    command.arg("-o").arg(output);
    run(command).context("AAL encode failed")
}

/// Reconstruct the original PCM into a new WAV file.
pub fn decode(binary: &Path, input: &Path, wav: &Path) -> Result<()> {
    let mut command = Command::new(binary);
    command.arg("--decode").arg("-i").arg(input);
    command.arg("-o").arg(wav);
    run(command).context("AAL decode failed")
}

fn run(mut command: Command) -> Result<()> {
    let output = command.output().context("running atracdenc-aal")?;
    if output.status.success() {
        return Ok(());
    }
    // stderr is mostly progress lines; keep the diagnostic.
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr
        .lines()
        .rev()
        .find(|line| line.starts_with("Error:"))
        .or_else(|| stderr.lines().last())
        .unwrap_or("no diagnostic");
    Err(anyhow!("{message} ({})", output.status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_profiles_with_unique_ids() {
        let mut ids: Vec<_> = PROFILES.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 10);
    }

    #[test]
    fn requests_resolve_without_substitution() {
        let id = |codec, profile, kbps| requested_profile(codec, profile, kbps).map(|p| p.id);
        assert_eq!(id("aalp", None, None).unwrap(), "aalp-352");
        assert_eq!(id("aal3", None, None).unwrap(), "aal3-132");
        assert_eq!(id("aalp", None, Some(64)).unwrap(), "aalp-64");
        assert_eq!(id("aalp", Some("AALP-128"), None).unwrap(), "aalp-128");
        assert!(id("aalp", None, Some(132)).is_err());
        assert!(id("aal3", Some("aalp-352"), None).is_err());
        assert!(id("aalp", Some("aalp-128"), Some(352)).is_err());
    }

    #[test]
    fn ordinary_atrac_oma_is_not_aal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lp2.oma");
        let mut header = [0_u8; 200];
        header[..3].copy_from_slice(b"EA3");
        header[5] = 96;
        header[32] = 0x00; // plain ATRAC3
        std::fs::write(&path, header).unwrap();
        assert!(inspect(&path).unwrap().is_none());

        header[32] = 0x21; // declares AAL but carries no valid stream
        std::fs::write(&path, header).unwrap();
        assert!(inspect(&path).is_err());
    }
}
