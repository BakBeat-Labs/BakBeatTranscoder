// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Shared integration-test toolchain selection.
//!
//! This module is test-only. It deliberately reuses BBT's public environment
//! overrides instead of adding a second production resolver:
//!
//! - `BBT_FFMPEG_PATH`
//! - `BBT_FFPROBE_PATH`
//! - `BBT_ATRACDENC_PATH`
//! - `BBT_ATRACDENC_AAL_PATH`
//!
//! Ordinary development runs may use tools from `PATH`. Distribution
//! validation is opt-in and strict:
//!
//! ```text
//! BBT_DISTRIBUTION_VALIDATION=1
//! ```
//!
//! In strict mode every required tool must be supplied explicitly. Missing or
//! invalid overrides fail immediately; they never fall through to `PATH`.

#![allow(dead_code)]

pub mod fixtures;

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use sha2::{Digest, Sha256};

pub const DISTRIBUTION_VALIDATION_ENV: &str = "BBT_DISTRIBUTION_VALIDATION";

/// Selected media toolchain for one integration-test process.
pub struct Toolchain {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub atracdenc: Option<PathBuf>,
    pub atracdenc_aal: Option<PathBuf>,
    pub strict: bool,
}

impl Toolchain {
    /// Resolve the toolchain for media integration tests.
    ///
    /// Ordinary mode returns `None` only when required tools are absent, which
    /// lets tests skip on machines without media tools. An explicit but invalid
    /// override is always fatal. Strict mode is always fatal on any missing or
    /// invalid required tool.
    pub fn media() -> Option<Self> {
        match Self::resolve() {
            Ok(toolchain) => Some(toolchain),
            Err(error) => {
                if error.always_fatal() || strict_mode() {
                    panic!("{error}");
                }
                eprintln!("[bbt-tests] SKIP media test: {error}");
                None
            }
        }
    }

    fn resolve() -> Result<Self, ToolchainError> {
        let strict = strict_mode();

        let ffmpeg_override = tool_override("ffmpeg", "BBT_FFMPEG_PATH")?;
        let ffprobe_override = tool_override("ffprobe", "BBT_FFPROBE_PATH")?;
        let ffmpeg_was_overridden = ffmpeg_override.is_some();

        let ffmpeg = match ffmpeg_override {
            Some(path) => path,
            None if strict => {
                return Err(ToolchainError::missing_required(
                    "ffmpeg",
                    "BBT_FFMPEG_PATH",
                ))
            }
            None => match ffprobe_override.as_ref() {
                Some(ffprobe) => sibling_tool(ffprobe, "ffmpeg", "BBT_FFMPEG_PATH")?,
                None => tool_from_path("ffmpeg")?,
            },
        };

        let ffprobe = match ffprobe_override {
            Some(path) => path,
            None if strict => {
                return Err(ToolchainError::missing_required(
                    "ffprobe",
                    "BBT_FFPROBE_PATH",
                ))
            }
            None if ffmpeg_was_overridden => sibling_tool(&ffmpeg, "ffprobe", "BBT_FFPROBE_PATH")?,
            None => tool_from_path("ffprobe")?,
        };

        let atracdenc = match tool_override("atracdenc", "BBT_ATRACDENC_PATH")? {
            Some(path) => Some(path),
            None if strict => {
                return Err(ToolchainError::missing_required(
                    "atracdenc",
                    "BBT_ATRACDENC_PATH",
                ))
            }
            None => tool_from_path("atracdenc").ok(),
        };

        let atracdenc_aal = match tool_override("atracdenc-aal", "BBT_ATRACDENC_AAL_PATH")? {
            Some(path) => Some(path),
            None if strict => {
                return Err(ToolchainError::missing_required(
                    "atracdenc-aal",
                    "BBT_ATRACDENC_AAL_PATH",
                ))
            }
            None => tool_from_path("atracdenc-aal").ok(),
        };

        let toolchain = Self {
            ffmpeg,
            ffprobe,
            atracdenc,
            atracdenc_aal,
            strict,
        };
        toolchain.report_selection_once();
        Ok(toolchain)
    }

    /// Command for the BBT binary built from the current source revision.
    ///
    /// Every BBT child receives the selected tool paths, so fixture generation,
    /// direct inspection, and BBT execution cannot accidentally use different
    /// binaries.
    pub fn bbt(&self) -> Command {
        self.configured_bbt(&bbt_path())
    }

    /// Stage the Cargo-built BBT and the selected distribution's lossprint
    /// together so the test exercises the normal executable-relative lookup.
    pub fn with_bundled_lossprint(&self) -> Option<tempfile::TempDir> {
        let sidecar = self
            .ffmpeg
            .with_file_name(format!("lossprint{}", env::consts::EXE_SUFFIX));
        if !sidecar.is_file() {
            assert!(
                !self.strict,
                "strict validation requires {}",
                sidecar.display()
            );
            return None;
        }
        let work = tempfile::tempdir().expect("stage bundled lossprint test");
        fs::copy(bbt_path(), self.staged_bbt_path(work.path())).expect("copy Cargo-built bbt");
        fs::copy(&sidecar, work.path().join(sidecar.file_name().unwrap()))
            .expect("copy staged lossprint");
        #[cfg(windows)]
        for dll in ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"] {
            let source = sidecar.with_file_name(dll);
            let result = fs::copy(source, work.path().join(dll));
            if self.strict {
                result.expect("copy staged MSVC runtime");
            }
        }
        eprintln!(
            "[bbt-tests] lossprint: {} version={} sha256={}",
            sidecar.display(),
            command_text(Command::new(&sidecar).arg("--version")),
            hash_file(&sidecar).unwrap_or_default()
        );
        Some(work)
    }

    pub fn staged_bbt(&self, directory: &Path) -> Command {
        self.configured_bbt(&self.staged_bbt_path(directory))
    }

    fn staged_bbt_path(&self, directory: &Path) -> PathBuf {
        directory.join(format!("bbt{}", env::consts::EXE_SUFFIX))
    }

    fn configured_bbt(&self, path: &Path) -> Command {
        let mut command = Command::new(path);
        command.env("BBT_FFMPEG_PATH", &self.ffmpeg);
        command.env("BBT_FFPROBE_PATH", &self.ffprobe);
        match &self.atracdenc {
            Some(path) => {
                command.env("BBT_ATRACDENC_PATH", path);
            }
            None => {
                command.env_remove("BBT_ATRACDENC_PATH");
            }
        }
        match &self.atracdenc_aal {
            Some(path) => {
                command.env("BBT_ATRACDENC_AAL_PATH", path);
            }
            None => {
                command.env_remove("BBT_ATRACDENC_AAL_PATH");
            }
        }
        command
    }

    pub fn ffmpeg(&self) -> Command {
        Command::new(&self.ffmpeg)
    }

    pub fn ffprobe(&self) -> Command {
        Command::new(&self.ffprobe)
    }

    fn report_selection_once(&self) {
        static REPORT: Once = Once::new();
        REPORT.call_once(|| self.report_selection());
    }

    fn report_selection(&self) {
        eprintln!(
            "[bbt-tests] toolchain: ffmpeg={} ffprobe={} atracdenc={} mode={}",
            self.ffmpeg.display(),
            self.ffprobe.display(),
            self.atracdenc
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "<not selected>".to_string()),
            if self.strict {
                "distribution-validation"
            } else {
                "development"
            }
        );

        if !self.strict {
            return;
        }

        eprintln!("[bbt-tests] ===== distribution toolchain evidence =====");
        eprintln!(
            "[bbt-tests] host: {} {}",
            env::consts::OS,
            env::consts::ARCH
        );
        eprintln!(
            "[bbt-tests] source revision: {}",
            git_output(&["rev-parse", "HEAD"]).unwrap_or_else(|| "<unavailable>".to_string())
        );
        eprintln!(
            "[bbt-tests] source describe: {}",
            git_output(&["describe", "--tags", "--always", "--dirty"])
                .unwrap_or_else(|| "<unavailable>".to_string())
        );
        eprintln!(
            "[bbt-tests] working tree: {}",
            match git_output(&["status", "--porcelain"]) {
                Some(status) if status.is_empty() => "clean",
                Some(_) => "dirty",
                None => "<unavailable>",
            }
        );

        let bbt = bbt_path();
        eprintln!(
            "[bbt-tests] bbt under test: {} (CARGO_BIN_EXE_bbt)",
            bbt.display()
        );
        eprintln!(
            "[bbt-tests] bbt version: {}",
            command_text(&mut Command::new(&bbt).arg("--version"))
        );
        eprintln!(
            "[bbt-tests] bbt sha256: {}",
            hash_file(&bbt).unwrap_or_else(|| "<unavailable>".to_string())
        );

        for (name, path) in [
            ("ffmpeg", Some(&self.ffmpeg)),
            ("ffprobe", Some(&self.ffprobe)),
            ("atracdenc", self.atracdenc.as_ref()),
            ("atracdenc-aal", self.atracdenc_aal.as_ref()),
        ] {
            match path {
                Some(path) => {
                    eprintln!("[bbt-tests] {name}: {}", path.display());
                    eprintln!(
                        "[bbt-tests] {name} sha256: {}",
                        hash_file(path).unwrap_or_else(|| "<unavailable>".to_string())
                    );
                }
                None => eprintln!("[bbt-tests] {name}: <not selected>"),
            }
        }

        if let Some(path) = &self.atracdenc_aal {
            eprintln!(
                "[bbt-tests] atracdenc-aal version: {}",
                command_text(Command::new(path).arg("--version"))
            );
        }
        eprintln!(
            "[bbt-tests] ffmpeg version/config:\n{}",
            command_text(&mut self.ffmpeg().arg("-version"))
        );
        eprintln!(
            "[bbt-tests] ffprobe version/config:\n{}",
            command_text(&mut self.ffprobe().arg("-version"))
        );
        eprintln!("[bbt-tests] ===== end toolchain evidence =====");
    }
}

fn strict_mode() -> bool {
    match env::var(DISTRIBUTION_VALIDATION_ENV) {
        Ok(value) => {
            let value = value.trim();
            value == "1" || value.eq_ignore_ascii_case("true")
        }
        Err(_) => false,
    }
}

fn tool_override(name: &str, variable: &str) -> Result<Option<PathBuf>, ToolchainError> {
    match env::var(variable) {
        Ok(value) if !value.trim().is_empty() => {
            let path = PathBuf::from(value);
            if is_executable(&path) {
                Ok(Some(canonicalize(path)))
            } else {
                Err(ToolchainError::InvalidOverride {
                    tool: name.to_string(),
                    variable: variable.to_string(),
                    path,
                })
            }
        }
        Ok(_) => Ok(None),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(ToolchainError::InvalidOverride {
            tool: name.to_string(),
            variable: variable.to_string(),
            path: PathBuf::from("<non-Unicode value>"),
        }),
    }
}

fn tool_from_path(name: &str) -> Result<PathBuf, ToolchainError> {
    which::which(name)
        .map(canonicalize)
        .map_err(|_| ToolchainError::NotFound(name.to_string()))
}

fn sibling_tool(
    selected: &Path,
    companion: &str,
    variable: &str,
) -> Result<PathBuf, ToolchainError> {
    let candidate = selected.with_file_name(companion);
    if is_executable(&candidate) {
        Ok(canonicalize(candidate))
    } else {
        Err(ToolchainError::MissingCompanion {
            companion: companion.to_string(),
            expected_beside: selected.to_path_buf(),
            variable: variable.to_string(),
        })
    }
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn canonicalize(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

pub fn bbt_path() -> PathBuf {
    let path = PathBuf::from(env!("CARGO_BIN_EXE_bbt"));
    assert!(
        path.is_file(),
        "CARGO_BIN_EXE_bbt does not exist: {}",
        path.display()
    );
    path
}

fn command_text(command: &mut Command) -> String {
    match command.output() {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            text.trim().to_string()
        }
        Err(error) => format!("<failed to run: {error}>"),
    }
}

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(env!("CARGO_MANIFEST_DIR"))
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn hash_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

#[derive(Debug)]
enum ToolchainError {
    MissingRequired {
        tool: String,
        variable: String,
    },
    InvalidOverride {
        tool: String,
        variable: String,
        path: PathBuf,
    },
    MissingCompanion {
        companion: String,
        expected_beside: PathBuf,
        variable: String,
    },
    NotFound(String),
}

impl ToolchainError {
    fn missing_required(tool: &str, variable: &str) -> Self {
        Self::MissingRequired {
            tool: tool.to_string(),
            variable: variable.to_string(),
        }
    }

    fn always_fatal(&self) -> bool {
        matches!(
            self,
            Self::InvalidOverride { .. } | Self::MissingCompanion { .. }
        )
    }
}

impl std::fmt::Display for ToolchainError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingRequired { tool, variable } => write!(
                formatter,
                "distribution validation requires {variable} for {tool}; it is not set"
            ),
            Self::InvalidOverride {
                tool,
                variable,
                path,
            } => write!(
                formatter,
                "{variable} for {tool} is set to an invalid executable: {}",
                path.display()
            ),
            Self::MissingCompanion {
                companion,
                expected_beside,
                variable,
            } => write!(
                formatter,
                "could not derive {companion} beside {}; set {variable} explicitly",
                expected_beside.display()
            ),
            Self::NotFound(tool) => write!(
                formatter,
                "{tool} was not found on PATH; set BBT_{}_PATH or run distribution validation with explicit tool paths",
                tool.to_ascii_uppercase()
            ),
        }
    }
}
