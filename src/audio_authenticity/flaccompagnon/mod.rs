// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod mdct;
mod upsampling;

use serde_json::json;

use super::Finding;
pub(super) use upsampling::UpsamplingMeter;

// From upstream analysis/analyzer.rs and analysis/detections.rs.
const CLIP_THRESHOLD: f32 = 0.9997;
pub(super) const HIRES_RATE: u32 = 48_000;
pub(super) const MAX_WINDOWS: usize = upsampling::MAX_WINDOWS;

pub(super) fn finish(meter: UpsamplingMeter, rate: u32) -> Finding {
    let (evidence, active, sampled) = meter.finish();
    let supported = active.iter().any(|&n| n > 0)
        && active
            .iter()
            .all(|&n| n == 0 || n >= upsampling::MIN_MATCHES);
    let edge = evidence.cutoff_ratio.zip(evidence.dead_db);
    let detected = supported
        && edge.is_some_and(|(ratio, residual)| {
            evidence
                .dead_fraction
                .is_some_and(|fraction| (upsampling::MIN_EDGE_FRACTION..=1.0).contains(&fraction))
                && upsampling::valid_edge(ratio, residual)
        });
    let mut finding = if !supported {
        Finding::inconclusive("insufficient_active_windows")
    } else {
        Finding::measured(detected)
    };
    finding.evidence = json!({
        "edge_hz": evidence.cutoff_ratio.map(|ratio| ratio * f64::from(rate) / 2.0),
        "upper_band_residual_db_relative_to_passband": evidence.dead_db,
        "minimum_persistence": evidence.dead_fraction,
        "selected_windows_per_channel": sampled,
        "active_windows_by_channel": active,
        "half_rate_image_used": evidence.used_half_rate_image && detected,
        "clipping_mask_required_for_edge": evidence.dead_db.map(upsampling::requires_clipping),
    });
    finding
}
