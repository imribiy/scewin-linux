//! UEFI variable storage trait, Linux `efivarfs` implementation, and in-memory mock store.

use crate::efivarfs::dirfd;
use crate::efivarfs::immutable::ImmutableGuard;
use crate::error::{Result, SceError};
use crate::types::{EfiVariable, EfiVariableId};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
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
        if id.validate().is_err() {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            dirfd::sys::is_regular_file_no_follow(&self.root, &id.filename())
        }
        #[cfg(not(target_os = "linux"))]
        {
            fs::symlink_metadata(self.var_path(id))
                .map(|m| m.file_type().is_file())
                .unwrap_or(false)
        }
    }

    fn read_var(&self, id: &EfiVariableId) -> Result<EfiVariable> {
        id.validate()?;
        let filename = id.filename();
        let path = self.root.join(&filename);

        #[cfg(target_os = "linux")]
        let raw = dirfd::sys::read_all_no_follow(&self.root, &filename).map_err(|e| match e {
            SceError::Io { ref source, .. } if source.kind() == io::ErrorKind::NotFound => {
                SceError::VariableNotFound(id.to_string())
            }
            other => other,
        })?;

        #[cfg(not(target_os = "linux"))]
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
        var.id.validate()?;
        let filename = var.id.filename();
        let path = self.root.join(&filename);

        // Assemble `[4-byte LE attributes][payload]` so the kernel receives
        // the entire variable in a single write call.
        let mut buf = Vec::with_capacity(4 + var.data.len());
        buf.extend_from_slice(&var.attributes.to_le_bytes());
        buf.extend_from_slice(&var.data);

        #[cfg(target_os = "linux")]
        {
            use std::ffi::CString;
            use std::os::fd::AsRawFd;

            let dir_fd = dirfd::sys::open_dir_fd(&self.root)?;
            let cname = CString::new(filename.as_str()).map_err(|_| {
                SceError::InvalidVariableId(format!("Variable name contains NUL: '{}'", var.id))
            })?;

            // Clear FS_IMMUTABLE_FL via dirfd without following symlinks.
            let guard = ImmutableGuard::clear_if_immutable_at(dir_fd.as_raw_fd(), &cname, &path)?;

            let file =
                dirfd::sys::open_file_write_at(dir_fd.as_raw_fd(), &filename, &path, true, false)?;
            let write_res = dirfd::sys::write_single_complete(&file, &buf, &path);
            drop(file);

            // Always explicitly restore immutable flag and surface restoration errors.
            let restore_res = guard.restore();
            write_res?;
            restore_res?;
        }

        #[cfg(not(target_os = "linux"))]
        {
            use std::fs::OpenOptions;
            use std::io::Write;
            let guard = ImmutableGuard::clear_if_immutable(&path)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&path)
                .map_err(|e| SceError::io(&path, e))?;
            let write_res = file.write_all(&buf).map_err(|e| SceError::io(&path, e));
            drop(file);
            let restore_res = guard.restore();
            write_res?;
            restore_res?;
        }

        // Read-back verification: ensure stored attributes and payload match what was written.
        let verified = self.read_var(&var.id)?;
        if verified.attributes != var.attributes || verified.data != var.data {
            return Err(SceError::io(
                &path,
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Read-back verification failed for '{}': stored bytes do not match written payload",
                        var.id
                    ),
                ),
            ));
        }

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
    // Check whether the underlying mount is read-only (e.g. `ro` efivarfs or `efi_read_only`).
    #[cfg(target_os = "linux")]
    if is_mount_readonly(path) {
        return false;
    }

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

#[cfg(target_os = "linux")]
fn is_mount_readonly(path: &Path) -> bool {
    // Inspect `/proc/self/mountinfo` for the longest matching mount point prefix to see if
    // the mount options contain `ro` (works cleanly across both glibc and musl without struct ABI drift).
    let Ok(canon) = fs::canonicalize(path) else {
        return false;
    };
    let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    let canon_str = canon.to_string_lossy();
    let mut best_len = 0usize;
    let mut best_ro = false;

    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 {
            continue;
        }
        let mount_point = fields[4];
        let mount_opts = fields[5];
        let matches = mount_point == "/"
            || canon_str == mount_point
            || canon_str.starts_with(&format!("{}/", mount_point));
        if matches && mount_point.len() >= best_len {
            best_len = mount_point.len();
            best_ro = mount_opts.split(',').any(|opt| opt == "ro");
        }
    }

    best_ro
}

#[cfg(not(unix))]
fn check_dir_writable(path: &Path, _euid: Option<u32>) -> bool {
    fs::metadata(path)
        .map(|m| !m.permissions().readonly())
        .unwrap_or(false)
}
