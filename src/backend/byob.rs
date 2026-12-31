//! Clean-room Bring-Your-Own-Binary (BYOB) wrapper for a user-supplied `SCELNX_64`.
//!
//! `scewin-linux` NEVER embeds, bundles, vendors, or downloads any proprietary AMI binary.
//! Users who legally possess `SCELNX_64` from their OEM/board vendor may point this
//! adapter at their local executable via `--scelnx-bin` or the `SCELNX_BIN` environment
//! variable.

use crate::error::{Result, SceError};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// Configuration pointing to a user-supplied `SCELNX_64` executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByobConfig {
    pub scelnx_bin: PathBuf,
}

/// High-level operation to translate into `SCELNX_64` command-line arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ByobRequest {
    Export {
        script_path: PathBuf,
        hii_path: Option<PathBuf>,
        lang: Option<String>,
    },
    Import {
        script_path: PathBuf,
        lang: Option<String>,
        non_interactive: bool,
    },
    ModifySingle {
        question: String,
        value: String,
        lang: Option<String>,
    },
}

/// Outcome of a BYOB `SCELNX_64` invocation (or dry-run preview).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByobExecutionResult {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub dry_run: bool,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Translate a [`ByobRequest`] into `SCELNX_64`-compatible command-line flags.
pub fn translate_to_scelnx_args(req: &ByobRequest) -> Vec<String> {
    let mut args = Vec::new();
    match req {
        ByobRequest::Export {
            script_path,
            hii_path,
            lang,
        } => {
            args.push("/o".to_string());
            args.push("/s".to_string());
            args.push(script_path.to_string_lossy().into_owned());
            if let Some(hii) = hii_path {
                args.push("/h".to_string());
                args.push(hii.to_string_lossy().into_owned());
            }
            if let Some(tag) = lang {
                args.push("/lang".to_string());
                args.push(tag.clone());
            }
        }
        ByobRequest::Import {
            script_path,
            lang,
            non_interactive,
        } => {
            args.push("/i".to_string());
            args.push("/s".to_string());
            args.push(script_path.to_string_lossy().into_owned());
            if let Some(tag) = lang {
                args.push("/lang".to_string());
                args.push(tag.clone());
            }
            if *non_interactive {
                args.push("/n".to_string());
            }
        }
        ByobRequest::ModifySingle {
            question,
            value,
            lang,
        } => {
            args.push("/i".to_string());
            args.push("/ms".to_string());
            args.push(question.clone());
            args.push("/qv".to_string());
            args.push(value.clone());
            if let Some(tag) = lang {
                args.push("/lang".to_string());
                args.push(tag.clone());
            }
        }
    }
    args
}

impl ByobConfig {
    /// Resolve the user-supplied `SCELNX_64` path from an explicit CLI path or the
    /// `SCELNX_BIN` environment variable.
    pub fn resolve(explicit: Option<PathBuf>) -> Result<Self> {
        if let Some(path) = explicit {
            return Ok(Self { scelnx_bin: path });
        }

        if let Some(env_val) = std::env::var_os("SCELNX_BIN") {
            if !env_val.is_empty() {
                return Ok(Self {
                    scelnx_bin: PathBuf::from(env_val),
                });
            }
        }

        Err(SceError::ByobError(
            "No SCELNX binary configured. Pass --scelnx-bin <path> or set SCELNX_BIN \
             (scewin-linux does not bundle or download proprietary AMI binaries)."
                .to_string(),
        ))
    }

    /// Verify that the configured `SCELNX` path exists, is a regular file, and is executable.
    pub fn validate_binary(&self) -> Result<()> {
        let meta = fs::metadata(&self.scelnx_bin).map_err(|e| {
            SceError::ByobError(format!(
                "SCELNX binary '{}' is not accessible: {}",
                self.scelnx_bin.display(),
                e
            ))
        })?;

        if !meta.is_file() {
            return Err(SceError::ByobError(format!(
                "SCELNX path '{}' is not a regular file",
                self.scelnx_bin.display()
            )));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(SceError::ByobError(format!(
                    "SCELNX binary '{}' is not executable (run `chmod +x`)",
                    self.scelnx_bin.display()
                )));
            }
        }

        Ok(())
    }

    /// Execute `req` via the configured `SCELNX` binary, or preview the translated
    /// command without spawning a process when `dry_run` is `true`.
    pub fn execute(&self, req: &ByobRequest, dry_run: bool) -> Result<ByobExecutionResult> {
        let args = translate_to_scelnx_args(req);

        if dry_run {
            return Ok(ByobExecutionResult {
                binary: self.scelnx_bin.clone(),
                args,
                dry_run: true,
                success: true,
                exit_code: None,
                signal: None,
                stdout: String::new(),
                stderr: String::new(),
            });
        }

        self.validate_binary()?;

        let output = Command::new(&self.scelnx_bin)
            .args(&args)
            .output()
            .map_err(|e| {
                SceError::ByobError(format!(
                    "Failed to execute '{}': {}",
                    self.scelnx_bin.display(),
                    e
                ))
            })?;

        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt;
            output.status.signal()
        };
        #[cfg(not(unix))]
        let signal = None;

        Ok(ByobExecutionResult {
            binary: self.scelnx_bin.clone(),
            args,
            dry_run: false,
            success: output.status.success(),
            exit_code: output.status.code(),
            signal,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}
