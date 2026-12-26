// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{aal, binaries, resolver::ResolvedCapabilities};

#[derive(Deserialize)]
pub struct AudioProfile {
    pub decoders: Vec<String>,
    decoder_names: BTreeMap<String, String>,
    demuxers: Vec<String>,
    demuxer_names: BTreeMap<String, String>,
    muxers: Vec<String>,
    muxer_names: BTreeMap<String, String>,
    encoder_names: BTreeMap<String, String>,
    artwork_demuxers: BTreeMap<String, String>,
    pub outputs: BTreeMap<String, AudioOutput>,
    pub tag_containers: Vec<String>,
    pub artwork_containers: Vec<String>,
    pub directory_extensions: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct AudioOutput {
    #[serde(skip_serializing)]
    pub encoder: String,
    pub container: String,
    pub extension: String,
    #[serde(default, skip_serializing)]
    pub experimental: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_required: Option<bool>,
}

pub fn profile() -> &'static AudioProfile {
    static PROFILE: OnceLock<AudioProfile> = OnceLock::new();
    PROFILE.get_or_init(|| {
        serde_json::from_str(include_str!("../toolchain/audio-profile.json"))
            .expect("checked-in BBT audio profile")
    })
}

impl AudioProfile {
    pub fn input_whitelist(&self) -> String {
        self.demuxers
            .iter()
            .map(|id| runtime_name(&self.demuxer_names, id))
            .chain(self.artwork_demuxers.values().map(String::as_str))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn encoder_name<'a>(&'a self, output: &'a AudioOutput) -> &'a str {
        runtime_name(&self.encoder_names, &output.encoder)
    }

    pub fn muxer(&self, container: &str) -> Option<&str> {
        let id = match container {
            "aac" => "adts",
            "m4a" | "m4b" => "ipod",
            "mka" | "mkv" => "matroska",
            "oga" | "opus" => "ogg",
            "wma" => "asf",
            other => other,
        };
        self.muxers.iter().find_map(|name| {
            let runtime = runtime_name(&self.muxer_names, name);
            (id == name || id == runtime).then_some(runtime)
        })
    }

    pub fn demuxer(&self, container: &str) -> Option<&str> {
        let id = match container {
            "dff" | "dsdiff" => "iff",
            "aa3" => "oma",
            "adts" => "aac",
            "mp4" | "ipod" | "m4a" | "m4b" => "mov",
            "mka" | "mkv" | "webm" => "matroska",
            "oga" | "opus" => "ogg",
            "wma" => "asf",
            other => other,
        };
        self.demuxers.iter().find_map(|name| {
            let runtime = runtime_name(&self.demuxer_names, name);
            (id == name || id == runtime).then_some(runtime)
        })
    }
}

fn runtime_name<'a>(names: &'a BTreeMap<String, String>, name: &'a str) -> &'a str {
    names.get(name).map(String::as_str).unwrap_or(name)
}

pub fn output(codec: &str) -> Option<&'static AudioOutput> {
    profile().outputs.get(match codec {
        "wav" => "pcm_s16le",
        "wmav2" => "wma",
        "dca" => "dts",
        other => other,
    })
}

pub fn codec_id(codec: &str) -> &str {
    match codec {
        "atrac3plus" => "atrac3p",
        "atrac3plusal" => "atrac3pal",
        "dca" => "dts",
        "acelp.kelvin" => "acelp_kelvin",
        "interplayacm" => "interplay_acm",
        "mp1float" => "mp1",
        "mp2float" => "mp2",
        "mp3float" => "mp3",
        "mp3adufloat" => "mp3adu",
        "mp3on4float" => "mp3on4",
        other => other,
    }
}

pub fn listing(binary: &Path, option: &str, kind: char) -> Result<BTreeSet<String>> {
    let output = Command::new(binary)
        .args(["-hide_banner", option])
        .output()
        .with_context(|| format!("running {} {option}", binary.display()))?;
    if !output.status.success() {
        bail!(
            "{} {option} failed ({})\n{}",
            binary.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let flags = columns.next()?;
            let name = columns.next()?;
            (flags.starts_with(kind) && name != "=").then_some(name.split(','))
        })
        .flatten()
        .map(String::from)
        .collect())
}

pub fn report() -> Value {
    let bins = binaries::BinaryPaths::detect();
    let profile = profile();
    let mut issues = Vec::new();
    let mut read = |path: Option<&Path>, tool: &str, option, kind| match path {
        Some(path) => match listing(path, option, kind) {
            Ok(names) => names,
            Err(error) => {
                issues.push(format!("{error:#}"));
                BTreeSet::new()
            }
        },
        None => {
            let issue = format!("{tool} is missing from the BBT installation");
            if !issues.contains(&issue) {
                issues.push(issue);
            }
            BTreeSet::new()
        }
    };
    let encoders = read(bins.ffmpeg.as_deref(), "ffmpeg", "-encoders", 'A');
    let decoders = read(bins.ffmpeg.as_deref(), "ffmpeg", "-decoders", 'A');
    let demuxers = read(bins.ffmpeg.as_deref(), "ffmpeg", "-demuxers", 'D');
    let probe_demuxers = read(bins.ffprobe.as_deref(), "ffprobe", "-demuxers", 'D');
    let muxers = read(bins.ffmpeg.as_deref(), "ffmpeg", "-muxers", 'E');
    let caps = ResolvedCapabilities::detect();
    let aal = bins.atracdenc_aal.as_deref().and_then(aal::tool_report);
    let wav_decode = muxers.contains("wav") && encoders.contains("pcm_s16le");
    let mut decode: BTreeSet<&str> = profile
        .decoders
        .iter()
        .filter(|id| wav_decode && decoders.contains(runtime_name(&profile.decoder_names, id)))
        .map(|id| codec_id(id))
        .collect();
    if aal.is_some() {
        decode.extend(["aal3", "aalp"]);
    }
    let mut encode = BTreeMap::new();
    for (codec, target) in &profile.outputs {
        if caps.supports_audio_encoder(codec)
            && profile
                .muxer(&target.container)
                .is_some_and(|muxer| muxers.contains(muxer))
        {
            encode.insert(codec.as_str(), json!(target));
        }
    }
    for (codec, container, extension) in [
        ("atrac1", "aea", "aea"),
        ("atrac3", "oma", "oma"),
        ("atrac3p", "oma", "oma"),
    ] {
        if wav_decode
            && caps.supports_audio_encoder(codec)
            && profile
                .demuxer(container)
                .is_some_and(|name| probe_demuxers.contains(name))
        {
            encode.insert(
                codec,
                json!({
                    "container": container, "extension": extension,
                    "sample_rate_hz": aal::SAMPLE_RATE_HZ
                }),
            );
        }
    }
    if let Some(aal) = &aal {
        if wav_decode && caps.has_adapter("aal") {
            for (codec, prefix) in [("aal3", "aal3-"), ("aalp", "aalp-")] {
                let profiles: Vec<_> = aal
                    .profiles
                    .iter()
                    .filter(|id| id.starts_with(prefix))
                    .collect();
                if !profiles.is_empty() {
                    encode.insert(
                        codec,
                        json!({
                            "container": "oma", "extension": "oma", "profiles": profiles,
                            "sample_rate_hz": aal::SAMPLE_RATE_HZ, "channels": aal::CHANNELS,
                            "bits_per_sample": aal::BITS_PER_SAMPLE
                        }),
                    );
                }
            }
        }
    }
    let input_formats = |registered: &BTreeSet<String>| -> BTreeSet<&str> {
        profile
            .demuxers
            .iter()
            .map(|id| runtime_name(&profile.demuxer_names, id))
            .filter(|name| registered.contains(*name))
            .collect()
    };
    let inspect = input_formats(&probe_demuxers);
    let demux = input_formats(&demuxers);
    let mux: BTreeSet<_> = profile
        .muxers
        .iter()
        .map(|id| runtime_name(&profile.muxer_names, id))
        .filter(|name| muxers.contains(*name))
        .collect();
    let writable = |containers: &[String]| -> Vec<String> {
        containers
            .iter()
            .filter(|id| mux.contains(id.as_str()))
            .cloned()
            .collect()
    };
    let tag_write = writable(&profile.tag_containers);
    let artwork_write = if profile
        .artwork_demuxers
        .values()
        .all(|name| probe_demuxers.contains(name) && demuxers.contains(name))
    {
        writable(&profile.artwork_containers)
    } else {
        Vec::new()
    };
    json!({
        "schema_version": 1,
        "codecs": { "decode_to_pcm": decode, "encode": encode },
        "containers": {
            "inspect": inspect,
            "demux": demux,
            "mux": mux,
            "write_tags": tag_write,
            "write_artwork": artwork_write,
        },
        "operations": {
            "inspect_audio": !inspect.is_empty(),
            "decode": !decode.is_empty(),
            "encode": !encode.is_empty(),
            "transcode": !encode.is_empty() && !decode.is_empty(),
            "remux": !inspect.is_empty() && !demux.is_empty() && !mux.is_empty(),
            "read_tags": !inspect.is_empty(),
            "write_tags": !tag_write.is_empty(),
            "write_artwork": !artwork_write.is_empty(),
            "extract_artwork": !inspect.is_empty() && muxers.contains("image2"),
            "inspect_aal": true,
            "inspect_dsd": inspect.contains("dsf") && inspect.contains("iff"),
            "decode_dsd": (demux.contains("dsf") && decode.contains("dsd_lsbf_planar"))
                || (demux.contains("iff") && decode.contains("dsd_msbf")),
        },
        "issues": issues,
    })
}
