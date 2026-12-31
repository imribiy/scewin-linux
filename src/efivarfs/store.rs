//! UEFI variable storage trait, Linux `efivarfs` implementation, and in-memory mock store.

use crate::efivarfs::immutable::ImmutableGuard;
use crate::error::{Result, SceError};
use crate::types::{EfiVariable, EfiVariableId};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;

/// Standard mount point for Linux `efivarfs`.
pub const DEFAULT_EFIVARS_DIR: &str = "/sys/firmware/efi/efivars";

/// Trait abstracting UEFI NVRAM variable storage (real `efivarfs` or mock stores).
pub trait EfiVarStore {
    /// List all UEFI variables present in the store.
    fn list_vars(&self) -> Result<Vec<EfiVariableId>>;

    /// Return `true` if the given variable exists in the store.
    fn var_exists(&self, id: &EfiVariableId) -> bool;

    /// Read a UEFI variable (attributes + payload).
    fn read_var(&self, id: &EfiVariableId) -> Result<EfiVariable>;

    /// Write a UEFI variable (preserving its 4-byte attribute header and payload).
    fn write_var(&self, var: &EfiVariable) -> Result<()>;
}

/// Diagnostic snapshot returned by [`SysEfivarfsStore::doctor_check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EfivarfsStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub readable: bool,
    pub writable: bool,
    pub euid: Option<u32>,
    pub var_count: usize,
}

impl fmt::Display for EfivarfsStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "efivarfs={} exists={} readable={} writable={} euid={} vars={}",
            self.path.display(),
            self.exists,
            self.readable,
            self.writable,
            self.euid
                .map(|u| u.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            self.var_count
        )
    }
}

/// Filesystem-backed UEFI variable store targeting Linux `efivarfs`
/// (or a mock directory for safe testing).
#[derive(Debug, Clone)]
pub struct SysEfivarfsStore {
    root: PathBuf,
}

impl SysEfivarfsStore {
    /// Create a store rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create a store targeting the system's `/sys/firmware/efi/efivars`.
    pub fn system_default() -> Self {
        Self::new(DEFAULT_EFIVARS_DIR)
    }

    /// Return the root directory path for this store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Return the full path for a variable file `<root>/<Name>-<guid>`.
    pub fn var_path(&self, id: &EfiVariableId) -> PathBuf {
        self.root.join(id.filename())
    }

    /// Return `true` if the efivarfs root directory exists and is a directory.
    pub fn is_efi_booted(&self) -> bool {
        self.root.is_dir()
    }

    /// Inspect accessibility, permissions, and variable count for diagnostics.
    pub fn doctor_check(&self) -> EfivarfsStatus {
        let exists = self.root.is_dir();
        let euid = current_euid();

        if !exists {
            return EfivarfsStatus {
                path: self.root.clone(),
                exists: false,
                readable: false,
                writable: false,
                euid,
                var_count: 0,
            };
        }

        let (readable, var_count) = match self.list_vars() {
            Ok(vars) => (true, vars.len()),
            Err(_) => (false, 0),
        };

        let writable = check_dir_writable(&self.root, euid);

        EfivarfsStatus {
            path: self.root.clone(),
            exists,
            readable,
            writable,
            euid,
            var_count,
        }
    }
}

impl EfiVarStore for SysEfivarfsStore {
    fn list_vars(&self) -> Result<Vec<EfiVariableId>> {
        let entries = fs::read_dir(&self.root).map_err(|e| SceError::io(&self.root, e))?;
        let mut vars = Vec::new();

        for entry_res in entries {
            let entry = entry_res.map_err(|e| SceError::io(&self.root, e))?;
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if let Ok(id) = EfiVariableId::from_str(name_str) {
                vars.push(id);
            }
        }

        vars.sort();
        Ok(vars)
    }

    fn var_exists(&self, id: &EfiVariableId) -> bool {
        self.var_path(id).is_file()
    }

    fn read_var(&self, id: &EfiVariableId) -> Result<EfiVariable> {
        let path = self.var_path(id);
        let raw = fs::read(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                SceError::VariableNotFound(id.to_string())
            } else {
                SceError::io(&path, e)
            }
        })?;

        if raw.len() < 4 {
            return Err(SceError::io(
                &path,
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "efivarfs file '{}' is {} byte(s), expected at least 4-byte attribute header",
                        id,
                        raw.len()
                    ),
                ),
            ));
        }

        let attributes = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let data = raw[4..].to_vec();

        Ok(EfiVariable {
            id: id.clone(),
            attributes,
            data,
        })
    }

    fn write_var(&self, var: &EfiVariable) -> Result<()> {
        let path = self.var_path(&var.id);

        // Assemble `[4-byte LE attributes][payload]` so the kernel receives
        // the entire variable in a single write call.
        let mut buf = Vec::with_capacity(4 + var.data.len());
        buf.extend_from_slice(&var.attributes.to_le_bytes());
        buf.extend_from_slice(&var.data);

        // Clear FS_IMMUTABLE_FL if present; restored automatically on drop.
        let _guard = ImmutableGuard::clear_if_immutable(&path)?;

        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| SceError::io(&path, e))?;

        file.write_all(&buf).map_err(|e| SceError::io(&path, e))?;
        Ok(())
    }
}

/// Thread-safe in-memory [`EfiVarStore`] implementation for unit and integration tests.
#[derive(Debug, Default)]
pub struct MemoryEfivarStore {
    vars: Mutex<BTreeMap<EfiVariableId, EfiVariable>>,
}

impl MemoryEfivarStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        Self {
            vars: Mutex::new(BTreeMap::new()),
        }
    }

    /// Create an in-memory store pre-populated with `vars`.
    pub fn from_vars(vars: impl IntoIterator<Item = EfiVariable>) -> Self {
        let mut map = BTreeMap::new();
        for v in vars {
            map.insert(v.id.clone(), v);
        }
        Self {
            vars: Mutex::new(map),
        }
    }

    /// Insert or overwrite a variable directly.
    pub fn insert(&self, var: EfiVariable) {
        let mut guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(var.id.clone(), var);
    }

    /// Remove a variable from the store, returning it if it existed.
    pub fn remove(&self, id: &EfiVariableId) -> Option<EfiVariable> {
        let mut guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(id)
    }

    /// Number of stored variables.
    pub fn len(&self) -> usize {
        let guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        guard.len()
    }

    /// Return `true` if no variables are stored.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl EfiVarStore for MemoryEfivarStore {
    fn list_vars(&self) -> Result<Vec<EfiVariableId>> {
        let guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.keys().cloned().collect())
    }

    fn var_exists(&self, id: &EfiVariableId) -> bool {
        let guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        guard.contains_key(id)
    }

    fn read_var(&self, id: &EfiVariableId) -> Result<EfiVariable> {
        let guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(id)
            .cloned()
            .ok_or_else(|| SceError::VariableNotFound(id.to_string()))
    }

    fn write_var(&self, var: &EfiVariable) -> Result<()> {
        let mut guard = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(var.id.clone(), var.clone());
        Ok(())
    }
}

#[cfg(unix)]
fn current_euid() -> Option<u32> {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` is always safe to call on Unix.
    Some(unsafe { geteuid() })
}

#[cfg(not(unix))]
fn current_euid() -> Option<u32> {
    None
}

#[cfg(unix)]
fn check_dir_writable(path: &Path, euid: Option<u32>) -> bool {
    if euid == Some(0) {
        return true;
    }
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};
    use std::os::unix::ffi::OsStrExt;

    const W_OK: c_int = 2;
    extern "C" {
        fn access(pathname: *const c_char, mode: c_int) -> c_int;
    }

    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `cpath` is a valid NUL-terminated path string.
    unsafe { access(cpath.as_ptr(), W_OK) == 0 }
}

#[cfg(not(unix))]
fn check_dir_writable(path: &Path, _euid: Option<u32>) -> bool {
    fs::metadata(path)
        .map(|m| !m.permissions().readonly())
        .unwrap_or(false)
}
