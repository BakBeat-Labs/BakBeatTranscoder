// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Sequential graph executor.
//!
//! The graph model supports independent-node parallelism, but execution is
//! intentionally sequential in v1. Determinism, observability, and debuggability
//! take priority over throughput. Concurrency will be added as an explicit,
//! bounded option in a future release.

use std::{fs, path::Path, time::Instant};

use anyhow::Result;

use std::collections::HashMap;

use crate::aal;
use crate::adapters::{ensure_parent, ArtifactInfo, EncoderAdapter};
use crate::binaries;
use crate::error::AdapterError;
use crate::graph::{ExecutionGraph, ExecutionNode};
use crate::progress::{Emitter, EncodeProgressSample, Event, Phase};
use crate::resolver::ResolvedCapabilities;
use crate::verifier::{
    validate_artifact_info, validate_artifact_path, verification_scope_for_node, ArtifactRecord,
    ArtifactStatus, TranscodeManifest,
};

fn encode_and_publish(
    adapter: &dyn EncoderAdapter,
    node: &ExecutionNode,
    progress: Option<&mut dyn FnMut(EncodeProgressSample)>,
) -> Result<ArtifactInfo, AdapterError> {
    let output = &node.output_path;
    if node.params.video_preservation.is_some() && !node.input.still_matches(&node.input_path) {
        return Err(AdapterError::EncodeFailed {
            path: node.input_path.clone(),
            stderr: "source changed after stream preservation was planned".into(),
        });
    }
    let name = output
        .file_name()
        .ok_or_else(|| AdapterError::EncodeFailed {
            path: output.clone(),
            stderr: "output path must name a file".into(),
        })?;
    if let Ok(existing) = output.canonicalize() {
        if existing == node.input_path.canonicalize()? {
            return Err(AdapterError::EncodeFailed {
                path: output.clone(),
                stderr: "output path points to the input file".into(),
            });
        }
    }
    ensure_parent(output)?;
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // Keep the filename for format inference and stage on the destination filesystem.
    let temp = tempfile::Builder::new()
        .prefix(".bbt-encode-")
        .tempdir_in(parent)?;
    let mut staged = node.clone();
    staged.output_path = temp.path().join(name);
    // AAL sources are reconstructed by the native decoder before any adapter
    // sees them; FFmpeg would only decode the lossy core.
    let _decoded = decode_aal_source(&mut staged)?;
    let mut artifact = adapter.encode_with_progress(&staged, progress)?;

    let scope = verification_scope_for_node(node);
    let validation = validate_artifact_info(node, &artifact, scope, node.params.audio_bit_depth);
    if !validation.is_success() {
        return Err(AdapterError::EncodeFailed {
            path: output.clone(),
            stderr: format!(
                "artifact validation failed: {}",
                validation.failure_message()
            ),
        });
    }

    if node.params.video_preservation.is_some() && !node.input.still_matches(&node.input_path) {
        return Err(AdapterError::EncodeFailed {
            path: node.input_path.clone(),
            stderr: "source changed during stream-preserving encode".into(),
        });
    }
    fs::rename(&staged.output_path, output)?;
    artifact.output_path = output.clone();
    Ok(artifact)
}

/// Point `node` at a lossless WAV reconstruction when its input is AAL. The
/// returned directory keeps that file alive.
fn decode_aal_source(node: &mut ExecutionNode) -> Result<Option<tempfile::TempDir>, AdapterError> {
    let failed = |path: &Path, message: String| AdapterError::DecodeFailed {
        path: path.to_path_buf(),
        stderr: message,
    };
    let source = node.input_path.clone();
    if aal::inspect(&source)
        .map_err(|error| failed(&source, error.to_string()))?
        .is_none()
    {
        return Ok(None);
    }
    let binary = binaries::find_atracdenc_aal().ok_or_else(|| AdapterError::BinaryNotFound {
        binary: "atracdenc-aal".to_string(),
    })?;
    let temp = tempfile::tempdir()?;
    let wav = temp.path().join("decoded.wav");
    aal::decode(&binary, &source, &wav).map_err(|error| failed(&source, format!("{error:#}")))?;
    node.input_path = wav;
    Ok(Some(temp))
}

pub fn execute_graph(
    graph: &ExecutionGraph,
    caps: &ResolvedCapabilities,
    emitter: &mut Emitter,
    stop_on_error: bool,
) -> Result<TranscodeManifest> {
    let total = graph.nodes.len();

    emitter.emit(Event::PhaseStart {
        phase: Phase::Encode,
        total: Some(total),
        carrying_forward: None,
    });

    let batch_start = Instant::now();
    let mut artifacts: Vec<ArtifactRecord> = Vec::with_capacity(total);
    let mut success_count = 0usize;
    let mut failure_count = 0usize;

    for (idx, node) in graph.nodes.iter().enumerate() {
        let current = idx + 1;

        emitter.emit(Event::EncodeStart {
            current,
            total,
            file: node.input_path.to_string_lossy().into_owned(),
            output: node.output_path.to_string_lossy().into_owned(),
        });

        let adapter = caps.adapters.get(&node.adapter).ok_or_else(|| {
            anyhow::anyhow!(
                "adapter '{}' assigned but unavailable — planner bug",
                node.adapter
            )
        })?;

        let encode_start = Instant::now();
        let json_mode = emitter.is_json();
        let result = {
            let mut on_progress = |sample: EncodeProgressSample| {
                emitter.emit(Event::EncodeProgress {
                    current,
                    total,
                    file: node.input_path.to_string_lossy().into_owned(),
                    processed_ms: sample.processed_ms,
                    source_duration_ms: sample.source_duration_ms,
                    percent: sample.percent,
                    speed: sample.speed,
                });
            };
            let progress: Option<&mut dyn FnMut(EncodeProgressSample)> = if json_mode {
                Some(&mut on_progress)
            } else {
                None
            };
            encode_and_publish(adapter.as_ref(), node, progress)
        };
        let elapsed_ms = encode_start.elapsed().as_millis() as u64;

        let record = match result {
            Ok(info) => {
                success_count += 1;
                tracing::info!(output = ?info.output_path, elapsed_ms, "encoded");

                emitter.emit(Event::FileComplete {
                    phase: Phase::Encode,
                    current,
                    total,
                    file: node.input_path.to_string_lossy().into_owned(),
                    output: Some(info.output_path.to_string_lossy().into_owned()),
                    elapsed_ms,
                });

                ArtifactRecord {
                    node_id: node.id,
                    output_path: info.output_path,
                    size_bytes: info.size_bytes,
                    duration_ms: info.duration_ms,
                    container: info.container,
                    detected_container: info.detected_container,
                    video_codec: info.video_codec,
                    video_profile: info.video_profile,
                    video_level: info.video_level,
                    audio_codec: info.audio_codec,
                    audio_profile: info.audio_profile,
                    width: info.width,
                    height: info.height,
                    video_pixel_format: info.video_pixel_format,
                    video_bit_depth: info.video_bit_depth,
                    video_frame_rate: info.video_frame_rate,
                    video_sample_aspect_ratio: info.video_sample_aspect_ratio,
                    video_display_aspect_ratio: info.video_display_aspect_ratio,
                    video_bitrate_kbps: info.video_bitrate_kbps,
                    sample_rate_hz: info.sample_rate_hz,
                    channels: info.channels,
                    bits_per_sample: info.bits_per_sample,
                    bitrate_kbps: info.bitrate_kbps,
                    priming_samples: info.priming_samples,
                    verification_scope: Some(verification_scope_for_node(node)),
                    encode_elapsed_ms: elapsed_ms,
                    verified_at: Some(chrono::Utc::now()),
                    status: ArtifactStatus::Success,
                }
            }
            Err(e) => {
                failure_count += 1;
                tracing::error!(input = ?node.input_path, error = %e, "encode failed");

                emitter.emit(Event::FileFailed {
                    phase: Phase::Encode,
                    current,
                    total,
                    file: node.input_path.to_string_lossy().into_owned(),
                    output: Some(node.output_path.to_string_lossy().into_owned()),
                    elapsed_ms,
                    error: e.to_string(),
                });

                if stop_on_error {
                    emitter.emit(Event::OperationFailed {
                        phase: Some(Phase::Encode),
                        error: format!("aborted after failure: {e}"),
                    });
                    return Err(e.into());
                }

                ArtifactRecord {
                    node_id: node.id,
                    output_path: node.output_path.clone(),
                    size_bytes: 0,
                    duration_ms: None,
                    container: String::new(),
                    detected_container: None,
                    video_codec: None,
                    video_profile: None,
                    video_level: None,
                    audio_codec: None,
                    audio_profile: None,
                    width: None,
                    height: None,
                    video_pixel_format: None,
                    video_bit_depth: None,
                    video_frame_rate: None,
                    video_sample_aspect_ratio: None,
                    video_display_aspect_ratio: None,
                    video_bitrate_kbps: None,
                    sample_rate_hz: None,
                    channels: None,
                    bits_per_sample: None,
                    bitrate_kbps: None,
                    priming_samples: None,
                    verification_scope: None,
                    encode_elapsed_ms: elapsed_ms,
                    verified_at: None,
                    status: ArtifactStatus::Failed {
                        error: e.to_string(),
                    },
                }
            }
        };

        artifacts.push(record);
    }

    emitter.emit(Event::PhaseComplete {
        phase: Phase::Encode,
        total: Some(total),
        jobs: None,
        skipped: None,
        success: Some(success_count),
        failed: Some(failure_count),
    });

    Ok(TranscodeManifest::new(
        graph.clone(),
        artifacts,
        batch_start.elapsed().as_millis() as u64,
        success_count,
        failure_count,
    ))
}

/// Resume a previously failed or incomplete run.
///
/// For each node in the original graph:
///   - If its artifact was successful AND the output still looks intact
///     (exists, nonzero, expected shape) AND the source hasn't changed since
///     plan time (size/mtime) → carry it forward, do not re-encode.
///   - Otherwise → re-encode.
///
/// Produces a new manifest with `resumed_from` set to the original manifest_id.
pub fn resume_graph(
    prior: &TranscodeManifest,
    caps: &ResolvedCapabilities,
    emitter: &mut Emitter,
    stop_on_error: bool,
) -> Result<TranscodeManifest> {
    let graph = &prior.graph;

    // Build lookup: node_id → prior artifact record
    let prior_artifacts: HashMap<_, _> = prior.artifacts.iter().map(|r| (r.node_id, r)).collect();

    // Partition nodes into carry-forward vs needs-encode
    let mut carry_forward: Vec<ArtifactRecord> = Vec::new();
    let mut needs_encode: Vec<_> = Vec::new();

    for node in &graph.nodes {
        let validated = prior_artifacts
            .get(&node.id)
            .filter(|record| record.status.is_good())
            .filter(|_| node.input.still_matches(&node.input_path))
            .and_then(|record| {
                let scope = verification_scope_for_node(node);
                validate_artifact_path(node, &record.output_path, scope)
                    .ok()
                    .map(|info| ((*record).clone(), info, scope))
            });

        if let Some((mut record, info, scope)) = validated {
            record.apply_measurement(&info);
            record.verification_scope = Some(scope);
            record.status = ArtifactStatus::CarriedForward {
                from_manifest_id: prior.manifest_id,
            };
            record.verified_at = Some(chrono::Utc::now());
            carry_forward.push(record);
        } else {
            needs_encode.push(node);
        }
    }

    let carried_forward_count = carry_forward.len();
    let encode_total = needs_encode.len();

    emitter.emit(Event::PhaseStart {
        phase: Phase::Encode,
        total: Some(encode_total),
        carrying_forward: Some(carried_forward_count),
    });

    let batch_start = Instant::now();
    let mut new_artifacts: Vec<ArtifactRecord> = Vec::new();
    let mut success_count = 0usize;
    let mut failure_count = 0usize;

    for (idx, node) in needs_encode.iter().enumerate() {
        let current = idx + 1;

        emitter.emit(Event::EncodeStart {
            current,
            total: encode_total,
            file: node.input_path.to_string_lossy().into_owned(),
            output: node.output_path.to_string_lossy().into_owned(),
        });

        let adapter = caps.adapters.get(&node.adapter).ok_or_else(|| {
            anyhow::anyhow!(
                "adapter '{}' assigned but unavailable — planner bug",
                node.adapter
            )
        })?;

        let encode_start = Instant::now();
        let json_mode = emitter.is_json();
        let result = {
            let mut on_progress = |sample: EncodeProgressSample| {
                emitter.emit(Event::EncodeProgress {
                    current,
                    total: encode_total,
                    file: node.input_path.to_string_lossy().into_owned(),
                    processed_ms: sample.processed_ms,
                    source_duration_ms: sample.source_duration_ms,
                    percent: sample.percent,
                    speed: sample.speed,
                });
            };
            let progress: Option<&mut dyn FnMut(EncodeProgressSample)> = if json_mode {
                Some(&mut on_progress)
            } else {
                None
            };
            encode_and_publish(adapter.as_ref(), node, progress)
        };
        let elapsed_ms = encode_start.elapsed().as_millis() as u64;

        let record = match result {
            Ok(info) => {
                success_count += 1;
                tracing::info!(output = ?info.output_path, elapsed_ms, "re-encoded");

                emitter.emit(Event::FileComplete {
                    phase: Phase::Encode,
                    current,
                    total: encode_total,
                    file: node.input_path.to_string_lossy().into_owned(),
                    output: Some(info.output_path.to_string_lossy().into_owned()),
                    elapsed_ms,
                });

                ArtifactRecord {
                    node_id: node.id,
                    output_path: info.output_path,
                    size_bytes: info.size_bytes,
                    duration_ms: info.duration_ms,
                    container: info.container,
                    detected_container: info.detected_container,
                    video_codec: info.video_codec,
                    video_profile: info.video_profile,
                    video_level: info.video_level,
                    audio_codec: info.audio_codec,
                    audio_profile: info.audio_profile,
                    width: info.width,
                    height: info.height,
                    video_pixel_format: info.video_pixel_format,
                    video_bit_depth: info.video_bit_depth,
                    video_frame_rate: info.video_frame_rate,
                    video_sample_aspect_ratio: info.video_sample_aspect_ratio,
                    video_display_aspect_ratio: info.video_display_aspect_ratio,
                    video_bitrate_kbps: info.video_bitrate_kbps,
                    sample_rate_hz: info.sample_rate_hz,
                    channels: info.channels,
                    bits_per_sample: info.bits_per_sample,
                    bitrate_kbps: info.bitrate_kbps,
                    priming_samples: info.priming_samples,
                    verification_scope: Some(verification_scope_for_node(node)),
                    encode_elapsed_ms: elapsed_ms,
                    verified_at: Some(chrono::Utc::now()),
                    status: ArtifactStatus::Success,
                }
            }
            Err(e) => {
                failure_count += 1;
                tracing::error!(input = ?node.input_path, error = %e, "re-encode failed");

                emitter.emit(Event::FileFailed {
                    phase: Phase::Encode,
                    current,
                    total: encode_total,
                    file: node.input_path.to_string_lossy().into_owned(),
                    output: Some(node.output_path.to_string_lossy().into_owned()),
                    elapsed_ms,
                    error: e.to_string(),
                });

                if stop_on_error {
                    emitter.emit(Event::OperationFailed {
                        phase: Some(Phase::Encode),
                        error: format!("aborted after failure: {e}"),
                    });
                    return Err(e.into());
                }

                ArtifactRecord {
                    node_id: node.id,
                    output_path: node.output_path.clone(),
                    size_bytes: 0,
                    duration_ms: None,
                    container: String::new(),
                    detected_container: None,
                    video_codec: None,
                    video_profile: None,
                    video_level: None,
                    audio_codec: None,
                    audio_profile: None,
                    width: None,
                    height: None,
                    video_pixel_format: None,
                    video_bit_depth: None,
                    video_frame_rate: None,
                    video_sample_aspect_ratio: None,
                    video_display_aspect_ratio: None,
                    video_bitrate_kbps: None,
                    sample_rate_hz: None,
                    channels: None,
                    bits_per_sample: None,
                    bitrate_kbps: None,
                    priming_samples: None,
                    verification_scope: None,
                    encode_elapsed_ms: elapsed_ms,
                    verified_at: None,
                    status: ArtifactStatus::Failed {
                        error: e.to_string(),
                    },
                }
            }
        };

        new_artifacts.push(record);
    }

    emitter.emit(Event::PhaseComplete {
        phase: Phase::Encode,
        total: Some(encode_total),
        jobs: None,
        skipped: None,
        success: Some(success_count),
        failed: Some(failure_count),
    });

    // Merge: carried-forward first (preserves original ordering), then newly encoded.
    // Re-sort by node sequence to restore graph order.
    let mut all_artifacts = carry_forward;
    all_artifacts.extend(new_artifacts);
    let node_sequence: HashMap<_, _> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();
    all_artifacts.sort_by_key(|r| node_sequence.get(&r.node_id).copied().unwrap_or(usize::MAX));

    Ok(TranscodeManifest::new_resumed(
        graph.clone(),
        all_artifacts,
        batch_start.elapsed().as_millis() as u64,
        success_count,
        failure_count,
        carried_forward_count,
        prior.manifest_id,
    ))
}
