// SPDX-License-Identifier: MPL-2.0

mod container;
// Reuse BBT's DFF metadata precedence without linking its executable or changing it.
#[allow(dead_code)]
#[path = "../../../src/dsdiff.rs"]
mod dsdiff;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use anyhow::{bail, ensure, Context, Result};
use clap::Parser;
use container::{Format, Sink, Source};
use dsd_upsample::modulator::InputBound;
use dsd_upsample::{FilterPreset, InputFormat, ModulatorKind, Options, Output, Stream};
use serde_json::json;
use tempfile::NamedTempFile;

const CLOCK: u32 = 44_100;
const BLOCK_FRAMES: usize = 4096;
const DECKARD: &str = "9.1-deckard-p10";

#[derive(Parser)]
#[command(version, about = "Experimental Deckard-to-native-DSD downconverter")]
struct Args {
    input: PathBuf,
    output: PathBuf,
    /// Maximum DSD multiple supported by the destination (64, 128, 256, 512).
    #[arg(long)]
    max_rate: u32,
    /// Explicit path to the BBT Deckard p10 binary. Defaults to BBT_FFMPEG_PATH.
    #[arg(long)]
    ffmpeg: Option<PathBuf>,
    #[arg(long, default_value_t = 176_400)]
    pcm_rate: u32,
    #[arg(long, default_value_t = 28_000)]
    cutoff_hz: u32,
    #[arg(long, default_value_t = 192)]
    filter_size: u32,
    #[arg(long)]
    order: Option<usize>,
    /// Encoder gain relative to the engine's 50% modulation PCM reference.
    #[arg(long, default_value_t = 3.0, allow_negative_numbers = true)]
    gain_db: f64,
    #[arg(long, default_value = "crfb")]
    modulator: ModulatorKind,
    #[arg(long, default_value = "linear")]
    interpolator: FilterPreset,
    /// Enable TPDF dither, which is enabled by default for DSD128.
    #[arg(long, conflicts_with = "no_dither")]
    dither: bool,
    /// Disable TPDF dither for the DSD128 comparison.
    #[arg(long)]
    no_dither: bool,
    /// Research setting. Use the engine's soft envelope instead of input clipping.
    #[arg(long)]
    soft_bound: bool,
    /// Publish a measurement file even if its modulator input was limited.
    #[arg(long)]
    allow_limiting: bool,
}

fn main() {
    if let Err(error) = convert(Args::parse()) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn convert(args: Args) -> Result<()> {
    let start = Instant::now();
    let input = args.input.canonicalize().context("resolving input")?;
    let initial_stat = input.metadata()?;
    ensure!(initial_stat.is_file(), "input must be a regular file");
    let source = Source::open(&input)?;
    let info = source.info;
    let mult = info.sample_rate / CLOCK;
    ensure!(
        matches!(mult, 64 | 128 | 256 | 512) && info.sample_rate == mult * CLOCK,
        "source must use the 44.1 kHz DSD64/128/256/512 family"
    );
    ensure!(info.samples > 0, "source contains no samples");
    ensure!(
        matches!(args.max_rate, 64 | 128 | 256 | 512),
        "invalid maximum DSD rate"
    );
    if mult <= args.max_rate {
        println!(
            "{}",
            json!({"status":"passthrough", "source_rate":mult, "source_samples":info.samples})
        );
        return Ok(());
    }

    let format = Format::output(&args.output)?;
    match fs::symlink_metadata(&args.output) {
        Ok(_) => bail!("output already exists"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    ensure!(
        matches!(args.pcm_rate, 88_200 | 176_400 | 352_800),
        "unsupported intermediate rate"
    );
    ensure!(
        (21_000..=40_000).contains(&args.cutoff_hz),
        "cutoff must be 21000..40000 Hz"
    );
    ensure!(
        (64..=256).contains(&args.filter_size),
        "filter size must be 64..256"
    );

    let rate = args.max_rate * CLOCK;
    let samples = scale_count(info.samples, rate, info.sample_rate)?;
    ensure!(
        samples > 0,
        "source is too short at the requested output rate"
    );
    let order = args.order.unwrap_or(7);
    let mut options = Options::new(Output::Dsd {
        mult: args.max_rate,
    });
    options.order = order;
    options.gain_db = args.gain_db;
    options.modulator = args.modulator;
    options.filter = args.interpolator;
    options.dither = args.dither || (args.max_rate == 128 && !args.no_dither);
    if args.soft_bound {
        options.input_bound =
            InputBound::default_soft(args.max_rate, dsd_upsample::DEFAULT_INPUT_LIMIT);
    }
    let mut stream = Stream::new(
        InputFormat::Pcm {
            rate: args.pcm_rate,
        },
        info.channels,
        &options,
    )?;
    let ffmpeg = args
        .ffmpeg
        .clone()
        .or_else(|| std::env::var_os("BBT_FFMPEG_PATH").map(PathBuf::from))
        .context("supply --ffmpeg or BBT_FFMPEG_PATH with the BBT p10 binary")?
        .canonicalize()?;
    verify_decoder(&ffmpeg)?;

    let parent = args
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged =
        NamedTempFile::new_in(parent).context("creating destination-local staging file")?;
    let tags = source.tag.as_ref().map_or(0, Vec::len);
    let mut sink = Sink::new(staged.as_file_mut(), format, source, rate, samples)?;
    let mut decoder = Decoder::start(&ffmpeg, &input, &args)?;
    let mut stdout = decoder.0.stdout.take().context("missing decoder stdout")?;
    let (mut frames, peak_pcm) = stream_pcm(&mut stdout, &mut stream, &mut sink, info.channels)?;
    drop(stdout);
    ensure!(
        decoder.0.wait()?.success(),
        "Deckard failed decoding source"
    );

    let expected_floor = scale_count(info.samples, args.pcm_rate, info.sample_rate)?;
    // SWR's integer frame count and DSF's partial input byte can differ from
    // the exact container time by a single frame. Larger discrepancies fail.
    ensure!(
        frames > 0 && frames.abs_diff(expected_floor) <= 1,
        "decoded {frames} PCM frames, expected about {expected_floor}"
    );
    let decoded_frames = frames;
    let mut padded_frames = 0;
    if scale_count(frames, rate, args.pcm_rate)? < samples {
        let zero = [&[0.0][..]; 6];
        let mut encoded = vec![Vec::new(); usize::from(info.channels)];
        stream.push_pcm_into(&zero[..usize::from(info.channels)], &mut encoded)?;
        sink.write(&mut encoded)?;
        padded_frames = 1;
        frames += 1;
    }
    let emitted = stream.finish(&mut |out| {
        sink.write(&mut out.to_vec())
            .map_err(|error| dsd_upsample::Error::Format(error.to_string()))
    })?;
    ensure!(
        emitted == scale_count(frames, rate, args.pcm_rate)? && emitted >= samples,
        "encoder did not reach the planned sample count"
    );
    let counters = stream.counters();
    let limited: u64 = counters.iter().map(|c| c.limited).sum();
    ensure!(
        counters.iter().all(|c| c.clipped == 0 && c.resets == 0),
        "modulator state clipped or reset: {counters:?}"
    );
    ensure!(limited == 0 || args.allow_limiting,
        "modulator limited {limited} samples; reduce gain or explicitly allow limiting for measurement");
    sink.finish()?;
    let stored = container::verify(staged.as_file_mut(), format, info.channels, rate, samples)?;
    let final_stat = input.metadata()?;
    ensure!(
        initial_stat.len() == final_stat.len()
            && initial_stat.modified()? == final_stat.modified()?,
        "source changed during decoding"
    );
    staged.as_file().sync_all()?;
    staged
        .persist_noclobber(&args.output)
        .context("publishing without replacing an existing file")?;
    println!(
        "{}",
        json!({
            "status":"converted", "engine":dsd_upsample::engine_id(), "decoder":DECKARD,
            "source_rate":mult, "target_rate":args.max_rate, "channels":info.channels,
            "source_samples":info.samples, "logical_samples":samples, "stored_samples":stored,
            "pcm_rate":args.pcm_rate, "decoded_frames":decoded_frames, "padded_frames":padded_frames,
            "cutoff_hz":args.cutoff_hz, "filter_size":args.filter_size, "interpolator":args.interpolator.to_string(),
        "modulator":args.modulator.name(), "order":order, "gain_db":options.gain_db, "dither":options.dither,
            "id3_bytes":tags, "peak_pcm":peak_pcm,
            "seconds":start.elapsed().as_secs_f64(),
            "counters":counters.iter().map(|c| json!({"limited":c.limited,"clipped":c.clipped,"resets":c.resets})).collect::<Vec<_>>()
        })
    );
    Ok(())
}

fn scale_count(count: u64, to: u32, from: u32) -> Result<u64> {
    Ok(u64::try_from(
        u128::from(count) * u128::from(to) / u128::from(from),
    )?)
}

fn stream_pcm(
    reader: &mut impl Read,
    stream: &mut Stream,
    sink: &mut Sink<'_>,
    channels: u16,
) -> Result<(u64, f64)> {
    let channels = usize::from(channels);
    let frame_bytes = channels * 8;
    let block_bytes = BLOCK_FRAMES * frame_bytes;
    let mut bytes = Vec::with_capacity(block_bytes);
    let mut planar = vec![Vec::with_capacity(BLOCK_FRAMES); channels];
    let mut encoded = vec![Vec::new(); channels];
    let mut frames = 0u64;
    let mut peak = 0.0f64;
    loop {
        bytes.clear();
        reader.take(block_bytes as u64).read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            break;
        }
        ensure!(
            bytes.len() % frame_bytes == 0,
            "decoder ended inside a PCM frame"
        );
        for channel in &mut planar {
            channel.clear();
        }
        // The engine appends to the caller's buffers. Keep capacity, discard
        // the output of the previous push before accepting the next block.
        for channel in &mut encoded {
            channel.clear();
        }
        for frame in bytes.chunks_exact(frame_bytes) {
            for (sample, channel) in frame.as_chunks::<8>().0.iter().zip(&mut planar) {
                let sample = f64::from_le_bytes(*sample);
                ensure!(sample.is_finite(), "decoder produced a non-finite sample");
                peak = peak.max(sample.abs());
                channel.push(sample);
            }
        }
        {
            let mut channels = [&[][..]; 6];
            for (view, channel) in channels.iter_mut().zip(&planar) {
                *view = channel;
            }
            stream.push_pcm_into(&channels[..planar.len()], &mut encoded)?;
        }
        sink.write(&mut encoded)?;
        frames += (bytes.len() / frame_bytes) as u64;
    }
    Ok((frames, peak))
}

fn verify_decoder(path: &Path) -> Result<()> {
    let result = Command::new(path).arg("-version").output()?;
    let version = String::from_utf8_lossy(&result.stdout);
    ensure!(
        result.status.success() && version.split_whitespace().nth(2) == Some(DECKARD),
        "expected BBT's Deckard {DECKARD} decoder"
    );
    Ok(())
}

struct Decoder(Child);

impl Decoder {
    fn start(path: &Path, input: &Path, args: &Args) -> Result<Self> {
        let cutoff = 2.0 * f64::from(args.cutoff_hz) / f64::from(args.pcm_rate);
        let filter = format!(
            "aresample={}:osf=dbl:tsf=dblp:filter_size={}:cutoff={cutoff:.10}",
            args.pcm_rate, args.filter_size
        );
        let child = Command::new(path)
            .args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-i"])
            .arg(input)
            .args([
                "-map",
                "0:a:0",
                "-af",
                &filter,
                "-c:a",
                "pcm_f64le",
                "-f",
                "f64le",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Self(child))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsd2pcm::dsf::DsfReader;
    use dsd2pcm::io::{DsdInfo, DsdRead};
    use std::io::Cursor;

    #[test]
    fn streamed_blocks_match_a_single_encoder_push() -> Result<()> {
        let pcm: Vec<_> = (0..3 * BLOCK_FRAMES + 13)
            .map(|i| ((i % 97) as f64 - 48.0) / 1000.0 + (i / BLOCK_FRAMES) as f64 * 0.1)
            .collect();
        let options = Options::new(Output::Dsd { mult: 64 });
        let input = InputFormat::Pcm { rate: 176_400 };
        let mut reference = Stream::new(input, 1, &options)?;
        let mut expected = Vec::new();
        let mut collect = |out: &[Vec<u8>]| {
            expected.extend_from_slice(&out[0]);
            Ok(())
        };
        reference.push_pcm(&[&pcm], &mut collect)?;
        let samples = reference.finish(&mut collect)?;

        let mut file = tempfile::tempfile()?;
        let source = Source {
            info: DsdInfo::new(1, 5_644_800, 2 * samples),
            channel_type: 1,
            tag: None,
        };
        let mut sink = Sink::new(&mut file, Format::Dsf, source, 2_822_400, samples)?;
        let mut stream = Stream::new(input, 1, &options)?;
        let bytes: Vec<_> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        assert_eq!(
            stream_pcm(&mut Cursor::new(bytes), &mut stream, &mut sink, 1)?.0,
            pcm.len() as u64
        );
        stream.finish(&mut |out| {
            sink.write(&mut out.to_vec())
                .map_err(|error| dsd_upsample::Error::Format(error.to_string()))
        })?;
        sink.finish()?;
        let mut reader = DsfReader::new(file)?;
        let mut actual = [Vec::new()];
        while reader.read_bytes(4096, &mut actual)? != 0 {}
        assert_eq!(actual[0], expected);
        Ok(())
    }
}
