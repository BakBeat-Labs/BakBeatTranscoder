// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Structured progress emission for both human and machine consumers.
//!
//! In `--json` mode: NDJSON on stdout — one complete JSON event per line.
//! BakBeat reads this line-by-line and maps it to its status lane.
//!
//! In human mode: indicatif progress bars on stderr, summary on stdout.
//!
//! Failure taxonomy:
//!   file_failed      — a single file could not be processed; batch may continue
//!   operation_failed — the entire operation is aborting; no further work will happen
//!
//! file_complete is always a success. Consumers can filter on type without
//! inspecting boolean fields.

use std::path::Path;

use indicatif::{ProgressBar, ProgressStyle};
use serde::Serialize;

// ── Event types ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Probe,
    Plan,
    Resolve,
    Encode,
}

/// One intra-file encode progress sample from an encoder adapter.
///
/// This is informational telemetry only. It never establishes that the BBT
/// operation, or even the file encode, has completed successfully.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncodeProgressSample {
    /// Output media timestamp reported by the encoder, in milliseconds.
    pub processed_ms: u64,
    /// Plan-time source duration, when known.
    pub source_duration_ms: Option<u64>,
    /// Estimated percentage of the source timeline processed, when calculable.
    pub percent: Option<f64>,
    /// Encoder speed as a multiple of realtime, when reported.
    pub speed: Option<f64>,
}

/// A single progress event. Serialized as a tagged JSON object.
/// Every event is self-contained — no shared state required to interpret it.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// A pipeline phase is beginning.
    PhaseStart {
        phase: Phase,
        /// Total item count, if known before the phase runs.
        #[serde(skip_serializing_if = "Option::is_none")]
        total: Option<usize>,
        /// For resume runs: nodes verified intact from the previous manifest.
        #[serde(skip_serializing_if = "Option::is_none")]
        carrying_forward: Option<usize>,
    },

    /// A file was successfully processed within a phase.
    /// Always indicates success — see file_failed for the failure case.
    FileComplete {
        phase: Phase,
        current: usize,
        total: usize,
        file: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        elapsed_ms: u64,
    },

    /// A file could not be processed. The batch may continue depending on
    /// --stop-on-error. Subsequent files are still attempted unless aborted.
    FileFailed {
        phase: Phase,
        current: usize,
        total: usize,
        file: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        elapsed_ms: u64,
        error: String,
    },

    /// Encoding of a specific file is starting (encode phase only).
    /// Emitted before the encode begins so the consumer can show "currently encoding X".
    EncodeStart {
        current: usize,
        total: usize,
        file: String,
        output: String,
    },

    /// Informational intra-file encode progress (encode phase only).
    ///
    /// `processed_ms` is the encoder's output media timestamp, not wall-clock
    /// time. `percent` is an estimate derived from that timestamp and the
    /// plan-time source duration; it is not proof that the operation finished.
    /// `file_complete` remains the authoritative success signal.
    EncodeProgress {
        current: usize,
        total: usize,
        file: String,
        processed_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_duration_ms: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        percent: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        speed: Option<f64>,
    },

    /// A pipeline phase completed (possibly with some file failures).
    PhaseComplete {
        phase: Phase,
        #[serde(skip_serializing_if = "Option::is_none")]
        total: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        jobs: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        success: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<usize>,
    },

    /// The entire operation is aborting. No further events will be emitted.
    /// Caused by --stop-on-error, a capability failure, or an unrecoverable error.
    OperationFailed {
        /// Phase in which the failure occurred, if known.
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<Phase>,
        error: String,
    },

    /// All phases complete. Final summary event.
    Complete {
        success: usize,
        failed: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<usize>,
        total_elapsed_ms: u64,
        manifest: String,
        /// Nodes verified from a previous run and not re-encoded (resume only).
        #[serde(skip_serializing_if = "Option::is_none")]
        carried_forward: Option<usize>,
        /// Nodes actually encoded this run (resume only).
        #[serde(skip_serializing_if = "Option::is_none")]
        re_encoded: Option<usize>,
        /// Produced artifact path (audiobook merge).
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// Chapter markers written into the merged audiobook.
        #[serde(skip_serializing_if = "Option::is_none")]
        chapters: Option<usize>,
    },
}

// ── Emitter ───────────────────────────────────────────────────────────────────

/// Emits progress events to either NDJSON (machine) or indicatif (human).
pub struct Emitter {
    json_mode: bool,
    bar: Option<ProgressBar>,
}

impl Emitter {
    pub fn new(json_mode: bool) -> Self {
        Self {
            json_mode,
            bar: None,
        }
    }

    /// Whether this emitter is producing machine-readable NDJSON.
    /// Intra-file encode progress is currently JSON-only.
    pub fn is_json(&self) -> bool {
        self.json_mode
    }

    pub fn emit(&mut self, event: Event) {
        if self.json_mode {
            println!(
                "{}",
                serde_json::to_string(&event).expect("progress event always serializes")
            );
        } else {
            self.render_human(event);
        }
    }

    fn render_human(&mut self, event: Event) {
        match event {
            Event::PhaseStart {
                phase,
                total,
                carrying_forward,
            } => {
                if let Some(bar) = self.bar.take() {
                    bar.finish_and_clear();
                }
                match phase {
                    Phase::Probe => {
                        let n = total.unwrap_or(0) as u64;
                        let bar = ProgressBar::new(n);
                        bar.set_style(
                            ProgressStyle::with_template(
                                "  {spinner:.dim} Probing [{pos}/{len}] {msg}",
                            )
                            .unwrap(),
                        );
                        self.bar = Some(bar);
                    }
                    Phase::Plan => eprint!("  Planning..."),
                    Phase::Resolve => eprint!("  Checking capabilities..."),
                    Phase::Encode => {
                        let n = total.unwrap_or(0) as u64;
                        if let Some(cf) = carrying_forward.filter(|&c| c > 0) {
                            eprintln!("  resuming: {cf} already verified, {} to encode", n);
                        }
                        let bar = ProgressBar::new(n);
                        bar.set_style(
                            ProgressStyle::with_template(
                                "  {spinner:.green} [{elapsed_precise}] \
                                 [{bar:40.cyan/blue}] {pos}/{len}  {msg}",
                            )
                            .unwrap()
                            .progress_chars("=>-"),
                        );
                        self.bar = Some(bar);
                    }
                }
            }

            Event::FileComplete { phase, file, .. } => match phase {
                Phase::Probe | Phase::Encode => {
                    if let Some(bar) = &self.bar {
                        let name = filename(&file);
                        bar.set_message(name);
                        bar.inc(1);
                    }
                }
                _ => {}
            },

            Event::FileFailed {
                phase, file, error, ..
            } => {
                match phase {
                    Phase::Encode => {
                        if let Some(bar) = &self.bar {
                            bar.inc(1);
                        }
                    }
                    _ => {}
                }
                eprintln!("\n  FAILED  {}  —  {error}", filename(&file));
            }

            Event::EncodeStart { file, .. } => {
                if let Some(bar) = &self.bar {
                    bar.set_message(filename(&file));
                }
            }

            // JSON-only telemetry. Human mode keeps the existing file bar.
            Event::EncodeProgress { .. } => {}

            Event::PhaseComplete {
                phase,
                jobs,
                skipped,
                success,
                failed,
                ..
            } => {
                if let Some(bar) = self.bar.take() {
                    bar.finish_and_clear();
                }
                match phase {
                    Phase::Probe => {}
                    Phase::Plan => {
                        let j = jobs.unwrap_or(0);
                        let s = skipped.unwrap_or(0);
                        eprintln!(
                            " {j} to transcode{}",
                            if s > 0 {
                                format!(", {s} already in target format")
                            } else {
                                String::new()
                            }
                        );
                    }
                    Phase::Resolve => eprintln!(" ok"),
                    Phase::Encode => {
                        let ok = success.unwrap_or(0);
                        let fail = failed.unwrap_or(0);
                        eprintln!("  encoded: {ok} ok, {fail} failed");
                    }
                }
            }

            Event::OperationFailed { phase, error } => {
                if let Some(bar) = self.bar.take() {
                    bar.abandon_with_message("operation failed");
                }
                let where_ = phase
                    .map(|p| format!(" (during {p:?})").to_lowercase())
                    .unwrap_or_default();
                eprintln!("\n  operation failed{where_}: {error}");
            }

            Event::Complete {
                success,
                failed,
                skipped,
                total_elapsed_ms,
                manifest,
                carried_forward,
                re_encoded,
                output,
                chapters,
            } => {
                if let Some(bar) = self.bar.take() {
                    bar.finish_and_clear();
                }
                if let Some(skipped) = skipped.filter(|_| manifest.is_empty()) {
                    println!(
                        "Skipped all {skipped} input(s) because they already match the target."
                    );
                    return;
                }
                let secs = total_elapsed_ms as f64 / 1000.0;
                let resume_note = match (carried_forward, re_encoded) {
                    (Some(cf), Some(re)) if cf > 0 => {
                        format!("  ({re} newly encoded, {cf} carried forward)\n")
                    }
                    _ => String::new(),
                };
                let extra = match (output, chapters) {
                    (Some(path), Some(n)) => format!("output: {path}\nchapters: {n}\n"),
                    (Some(path), None) => format!("output: {path}\n"),
                    _ => format!("manifest: {manifest}\n"),
                };
                println!(
                    "\n{success} succeeded, {failed} failed  ({secs:.1}s)\n{resume_note}{extra}"
                );
            }
        }
    }
}

fn filename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}
