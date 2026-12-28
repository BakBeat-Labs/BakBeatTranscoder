// SPDX-License-Identifier: MPL-2.0

use anyhow::{ensure, Result};
use dsd_dsp::dither::DITHER_LSB;
use dsd_dsp::filters::{InterpTable, Interpolator};
use dsd_dsp::tables;
use dsd_upsample::{FilterPreset, DEFAULT_INPUT_LIMIT};

/// Encoder dial that cancels the pinned engine's 0.5 PCM scaling.
pub const UNITY_DB: f64 = 6.020_599_913_279_624;
// Covers floating-point rounding when the engine multiplies before the FIR
// instead of scaling its output. TPDF peak allowance is separate.
const ROUNDING_GUARD: f64 = 1e-10;

pub fn safe_gain_db(peak: f64, dither: bool, ceiling_db: f64) -> Result<f64> {
    ensure!(peak.is_finite() && peak >= 0.0, "invalid interpolated peak");
    let allowed = DEFAULT_INPUT_LIMIT - ROUNDING_GUARD - if dither { DITHER_LSB } else { 0.0 };
    if peak == 0.0 {
        return Ok(ceiling_db);
    }
    let gain = (UNITY_DB + 20.0 * (allowed / peak).log10()).min(ceiling_db);
    ensure!(
        gain >= -120.0,
        "required attenuation is outside the encoder's gain range"
    );
    Ok(gain)
}

/// Same pinned FIR cascade as the engine's 44.1 kHz-family PCM front end.
/// No dither or gain is applied here. The peak includes start history and
/// the complete filter tail, even where the encoder later trims output.
pub struct PeakScan {
    channels: Vec<Vec<Interpolator>>,
    a: Vec<f64>,
    b: Vec<f64>,
    tail_frames: usize,
    peak: f64,
}

impl PeakScan {
    pub fn new(pcm_rate: u32, bit_rate: u32, preset: FilterPreset, channels: u16) -> Self {
        let mut rate = pcm_rate * 2;
        let mut plan = Vec::new();
        while rate <= bit_rate {
            let table: &InterpTable = if plan.is_empty() && rate <= 352_800 {
                preset.steep(rate)
            } else {
                match rate {
                    352_800 => &tables::HB_352800,
                    705_600 => &tables::HB_705600,
                    1_411_200 => &tables::HB_1411200,
                    2_822_400 => &tables::HB_2822400,
                    5_644_800 => &tables::HB_5644800,
                    11_289_600 => &tables::HB_11289600,
                    _ => unreachable!("validated output and PCM rates define the FIR plan"),
                }
            };
            plan.push(table);
            rate *= 2;
        }
        let tail_frames = plan
            .iter()
            .enumerate()
            .map(|(stage, table)| {
                let span = table
                    .phases
                    .iter()
                    .map(|p| p.offset + p.taps.len())
                    .max()
                    .unwrap_or(1);
                (span - 1).div_ceil(1 << stage)
            })
            .sum();
        Self {
            channels: (0..channels)
                .map(|_| plan.iter().map(|table| Interpolator::new(table)).collect())
                .collect(),
            a: Vec::new(),
            b: Vec::new(),
            tail_frames,
            peak: 0.0,
        }
    }

    pub fn push(&mut self, channels: &[&[f64]]) {
        for (filters, samples) in self.channels.iter_mut().zip(channels) {
            // The upstream front end works in 1024-frame sub-blocks.
            for block in samples.chunks(1024) {
                self.a.clear();
                self.a.extend_from_slice(block);
                for filter in filters.iter_mut() {
                    self.b.clear();
                    filter.process(&self.a, &mut self.b);
                    std::mem::swap(&mut self.a, &mut self.b);
                }
                self.peak = self
                    .a
                    .iter()
                    .fold(self.peak, |peak, sample| peak.max(sample.abs()));
            }
        }
    }

    pub fn finish(mut self) -> f64 {
        let zero = vec![0.0; self.tail_frames];
        self.push(&[zero.as_slice(); 6][..self.channels.len()]);
        self.peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsd_upsample::{InputFormat, Options, Output, Stream};

    #[test]
    fn caps_at_unity_and_only_attenuates_to_guarded_peak() -> Result<()> {
        assert_eq!(safe_gain_db(0.1, true, UNITY_DB)?, UNITY_DB);
        assert_eq!(safe_gain_db(0.0, false, 3.0)?, 3.0);
        let peak = 0.60709;
        let gain = safe_gain_db(peak, true, UNITY_DB)?;
        assert!(gain < UNITY_DB);
        assert!(
            (peak * 0.5 * 10f64.powf(gain / 20.0) + DITHER_LSB - DEFAULT_INPUT_LIMIT).abs() < 2e-10
        );
        Ok(())
    }

    #[test]
    fn scanned_bound_matches_stream_with_interpolation_and_tail() -> Result<()> {
        for pcm_rate in [88_200, 176_400, 352_800] {
            for mult in [64, 128, 256] {
                let bit_rate = 44_100 * mult;
                let signal: Vec<_> = (0..3073)
                    .map(|i| {
                        (std::f64::consts::TAU * 930.0 * i as f64 / f64::from(pcm_rate)).sin()
                            * 0.63
                    })
                    .collect();
                let quiet = vec![0.0; signal.len()];
                let mut scan = PeakScan::new(pcm_rate, bit_rate, FilterPreset::Linear, 2);
                for (left, right) in quiet.chunks(101).zip(signal.chunks(101)) {
                    scan.push(&[left, right]);
                }
                let peak = scan.finish();
                let ceiling = safe_gain_db(peak, true, UNITY_DB)?;
                assert!(ceiling < UNITY_DB);
                for extra in [0.0, 0.01] {
                    let mut options = Options::new(Output::Dsd { mult });
                    options.gain_db = ceiling + extra;
                    options.dither = true;
                    let mut stream = Stream::new(InputFormat::Pcm { rate: pcm_rate }, 2, &options)?;
                    stream.push_pcm(&[&quiet, &signal], &mut |_| Ok(()))?;
                    stream.finish(&mut |_| Ok(()))?;
                    let counters = stream.counters();
                    assert_eq!(counters[0].limited, 0);
                    assert_eq!(counters[1].limited == 0, extra == 0.0);
                    if extra == 0.0 {
                        assert_eq!(counters[1].clipped + counters[1].resets, 0);
                    }
                }
            }
        }
        Ok(())
    }
}
