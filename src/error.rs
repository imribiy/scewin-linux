use std::fmt;
use std::io;
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, SceError>;

#[derive(Debug)]
pub enum SceError {
    Io {
        path: Option<PathBuf>,
        source: io::Error,
    },
    PermissionDenied {
        path: PathBuf,
        hint: String,
    },
    InvalidGuid(String),
    InvalidVariableId(String),
    VariableNotFound(String),
    OutOfBounds {
        var: String,
        offset: usize,
        width: usize,
        len: usize,
    },
    ScriptParse {
        line: usize,
        message: String,
    },
    ScriptValidation {
        question: String,
        message: String,
    },
    HiiParse {
        offset: usize,
        message: String,
    },
    QuestionNotFound(String),
    InvalidValue(String),
    BackupError(String),
    ByobError(String),
    CliError(String),
    ReadOnly(String),
    PartialWrite {
        failed_var: String,
        cause: String,
        applied: Vec<String>,
        rolled_back: Vec<String>,
        rollback_errors: Vec<String>,
    },
    UnsupportedPlatform(String),
}

impl SceError {
    pub fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let p = path.into();
        if source.kind() == io::ErrorKind::PermissionDenied {
            return Self::PermissionDenied {
                path: p,
                hint: "Run with sudo/root privileges (CAP_SYS_ADMIN) to modify UEFI efivarfs variables.".to_string(),
            };
        }
        Self::Io {
            path: Some(p),
            source,
        }
    }
}

impl fmt::Display for SceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                path: Some(p),
                source,
            } => write!(f, "I/O error at {}: {}", p.display(), source),
            Self::Io { path: None, source } => write!(f, "I/O error: {}", source),
            Self::PermissionDenied { path, hint } => {
                write!(f, "Permission denied accessing {}: {}", path.display(), hint)
            }
            Self::InvalidGuid(s) => write!(f, "Invalid UEFI GUID: '{}'", s),
            Self::InvalidVariableId(s) => {
                write!(f, "Invalid UEFI variable ID (expected Name-GUID): '{}'", s)
            }
            Self::VariableNotFound(s) => write!(f, "UEFI variable not found: '{}'", s),
            Self::OutOfBounds {
                var,
                offset,
                width,
                len,
            } => write!(
                f,
                "Out-of-bounds access on '{}': offset 0x{:X} + width 0x{:X} exceeds variable length 0x{:X}",
                var, offset, width, len
            ),
            Self::ScriptParse { line, message } => {
                write!(f, "nvram.txt parse error at line {}: {}", line, message)
            }
            Self::ScriptValidation { question, message } => {
                write!(f, "Validation error in '{}': {}", question, message)
            }
            Self::HiiParse { offset, message } => {
                write!(f, "UEFI HII/IFR parse error at offset 0x{:X}: {}", offset, message)
            }
            Self::QuestionNotFound(q) => write!(f, "Setup question not found: '{}'", q),
            Self::InvalidValue(msg) => write!(f, "Invalid setting value: {}", msg),
            Self::BackupError(msg) => write!(f, "Backup/restore error: {}", msg),
            Self::ByobError(msg) => write!(f, "BYOB SCELNX backend error: {}", msg),
            Self::CliError(msg) => write!(f, "CLI error: {}", msg),
            Self::ReadOnly(msg) => write!(f, "Write blocked (read-only/dry-run policy): {}", msg),
            Self::PartialWrite {
                failed_var,
                cause,
                applied,
                rolled_back,
                rollback_errors,
            } => {
                write!(
                    f,
                    "Partial write failure on '{}': {} (previously written: [{}]; rolled back: [{}]{})",
                    failed_var,
                    cause,
                    applied.join(", "),
                    rolled_back.join(", "),
                    if rollback_errors.is_empty() {
                        String::new()
                    } else {
                        format!("; rollback errors: {}", rollback_errors.join("; "))
                    }
                )
            }
            Self::UnsupportedPlatform(msg) => write!(f, "Unsupported platform: {}", msg),
        }
    }
}

impl std::error::Error for SceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for SceError {
    fn from(source: io::Error) -> Self {
        Self::Io { path: None, source }
    }
}
