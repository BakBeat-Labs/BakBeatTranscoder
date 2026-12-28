// SPDX-License-Identifier: MPL-2.0
//! Bounded-input stability screen. It emits counters and discards all bits.

use std::f64::consts::TAU;

use dsd_dsp::dither::SplitMix;
use dsd_dsp::modulator::{Counters, Modulator, SecondOrder};
use dsd_dsp::{dsd64_h144_table, tables};
use dsd_upsample::{accepted_orders, Band, ModulatorKind};
use serde_json::json;

const LENGTH: usize = 262_144;
const LEVELS: [f64; 25] = [
    0.20, 0.30, 0.35, 0.40, 0.42, 0.45, 0.48, 0.49, 0.50, 0.51, 0.52, 0.53, 0.54, 0.55, 0.57, 0.59,
    0.60, 0.6075, 0.61, 0.62, 0.63, 0.65, 0.70, 0.75, 0.80,
];

fn main() {
    for mult in [64, 128, 256] {
        let fs = f64::from(mult * 44_100);
        let mut signals = Vec::new();
        for hz in [1000.0, 20_000.0, 100_000.0] {
            signals.push((
                format!("sine-{hz}"),
                (0..LENGTH)
                    .map(|i| (TAU * hz * i as f64 / fs).sin())
                    .collect::<Vec<_>>(),
            ));
        }
        signals.push((
            "two-tone".into(),
            (0..LENGTH)
                .map(|i| {
                    let t = TAU * i as f64 / fs;
                    0.7 * (1000.0 * t).sin() + 0.3 * (19_000.0 * t).sin()
                })
                .collect(),
        ));
        for period in [8, 64, 4096] {
            signals.push((
                format!("step-{period}"),
                (0..LENGTH)
                    .map(|i| {
                        if (i / period).is_multiple_of(2) {
                            1.0
                        } else {
                            -1.0
                        }
                    })
                    .collect(),
            ));
        }
        let mut random = SplitMix::new(1349);
        signals.push((
            "random-steps".into(),
            (0..LENGTH / 64)
                .flat_map(|_| std::iter::repeat_n(2.0 * random.unit() - 1.0, 64))
                .collect(),
        ));

        let mut configurations: Vec<_> = accepted_orders(Band::Audio, mult)
            .iter()
            .map(|&order| (ModulatorKind::Crfb, Some(order)))
            .collect();
        configurations.push((ModulatorKind::SecondOrder, None));
        if mult == 64 {
            configurations.push((ModulatorKind::CrfbDsd64H144, None));
        }
        let mut input = vec![0.0; LENGTH];
        for (kind, order) in configurations {
            for level in LEVELS {
                let mut failures = Vec::new();
                for (name, waveform) in &signals {
                    for (out, sample) in input.iter_mut().zip(waveform) {
                        *out = level * sample;
                    }
                    let result = screen(mult, kind, order, level, &input);
                    if result.clipped != 0 || result.resets != 0 || result.limited != 0 {
                        failures.push(json!({"signal":name, "clips":result.clipped,
                            "resets":result.resets,"limited":result.limited}));
                    }
                }
                println!(
                    "{}",
                    json!({"rate":mult,"modulator":kind.name(),"order":order,
                    "level":level,"samples_per_signal":LENGTH,"failures":failures})
                );
            }
        }
    }
}

fn screen(
    mult: u32,
    kind: ModulatorKind,
    order: Option<usize>,
    bound: f64,
    input: &[f64],
) -> Counters {
    if kind == ModulatorKind::SecondOrder {
        let mut model = SecondOrder::new(bound).for_rate(mult);
        model.run(input, &mut |_| {});
        return model.counters;
    }
    let table = if kind == ModulatorKind::CrfbDsd64H144 {
        &dsd64_h144_table::MOD_DSD64_A7_H144
    } else {
        tables::modulator(mult, order.unwrap(), false).unwrap()
    };
    let mut model = Modulator::new(table, bound);
    model.run(input, &mut |_| {});
    model.counters
}
