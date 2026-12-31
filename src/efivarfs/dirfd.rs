//! Directory-FD-relative, no-follow file operations for path confinement on Linux/Unix.

use crate::error::{Result, SceError};
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path};

/// Validate that `name` is a single normal filename component (no `/`, `\`, NUL, `.`, or `..`).
pub fn validate_single_component(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(SceError::InvalidVariableId(format!(
            "Unsafe filename component '{}'",
            name
        )));
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(SceError::InvalidVariableId(format!(
            "Unsafe filename component '{}'",
            name
        ))),
    }
}

#[cfg(target_os = "linux")]
pub mod sys {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::raw::{c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;

    pub const O_RDONLY: c_int = 0;
    pub const O_WRONLY: c_int = 1;
    pub const O_CREAT: c_int = 0o100;
    pub const O_EXCL: c_int = 0o200;
    pub const O_CLOEXEC: c_int = 0o2000000;

    #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
    pub const O_DIRECTORY: c_int = 0o40000;
    #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
    pub const O_DIRECTORY: c_int = 0o200000;

    #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
    pub const O_NOFOLLOW: c_int = 0o100000;
    #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
    pub const O_NOFOLLOW: c_int = 0o400000;

    extern "C" {
        fn open(pathname: *const c_char, flags: c_int, ...) -> c_int;
        fn openat(dirfd: c_int, pathname: *const c_char, flags: c_int, ...) -> c_int;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn ftruncate(fd: c_int, length: i64) -> c_int;
    }

    pub fn open_dir_fd(dir: &Path) -> Result<File> {
        let cdir = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
            SceError::io(
                dir,
                io::Error::new(io::ErrorKind::InvalidInput, "Directory path contains NUL"),
            )
        })?;
        // SAFETY: `cdir` is a valid NUL-terminated path.
        let fd = unsafe { open(cdir.as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
        if fd < 0 {
            return Err(SceError::io(dir, io::Error::last_os_error()));
        }
        // SAFETY: `fd` is a newly opened directory descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn open_file_read_at(dir_fd: RawFd, name: &str, display_path: &Path) -> Result<File> {
        validate_single_component(name)?;
        let cname = CString::new(name).map_err(|_| {
            SceError::io(
                display_path,
                io::Error::new(io::ErrorKind::InvalidInput, "Filename contains NUL"),
            )
        })?;
        // SAFETY: `cname` is a valid single-component NUL-terminated filename.
        let fd = unsafe { openat(dir_fd, cname.as_ptr(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC) };
        if fd < 0 {
            return Err(SceError::io(display_path, io::Error::last_os_error()));
        }
        // SAFETY: `fd` is a newly opened file descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata().map_err(|e| SceError::io(display_path, e))?;
        if !meta.is_file() {
            return Err(SceError::io(
                display_path,
                io::Error::new(io::ErrorKind::InvalidInput, "Target is not a regular file"),
            ));
        }
        Ok(file)
    }

    pub fn open_file_write_at(
        dir_fd: RawFd,
        name: &str,
        display_path: &Path,
        create: bool,
        excl: bool,
    ) -> Result<File> {
        validate_single_component(name)?;
        let cname = CString::new(name).map_err(|_| {
            SceError::io(
                display_path,
                io::Error::new(io::ErrorKind::InvalidInput, "Filename contains NUL"),
            )
        })?;
        let mut flags = O_WRONLY | O_NOFOLLOW | O_CLOEXEC;
        if create {
            flags |= O_CREAT;
        }
        if excl {
            flags |= O_EXCL;
        }
        // SAFETY: `cname` is a valid single-component NUL-terminated filename.
        let fd = unsafe { openat(dir_fd, cname.as_ptr(), flags, 0o644 as c_int) };
        if fd < 0 {
            return Err(SceError::io(display_path, io::Error::last_os_error()));
        }
        // SAFETY: `fd` is a newly opened file descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata().map_err(|e| SceError::io(display_path, e))?;
        if !meta.is_file() {
            return Err(SceError::io(
                display_path,
                io::Error::new(io::ErrorKind::InvalidInput, "Target is not a regular file"),
            ));
        }
        Ok(file)
    }

    /// Issue a single complete `write(2)` syscall without splitting the buffer.
    /// Fails if the kernel returns a short write. If the file was a regular file
    /// longer than `buf.len()`, trims any trailing bytes via `ftruncate`.
    pub fn write_single_complete(file: &File, buf: &[u8], display_path: &Path) -> Result<()> {
        let fd = file.as_raw_fd();
        loop {
            // SAFETY: `fd` is valid and `buf` points to `buf.len()` readable bytes.
            let n = unsafe { write(fd, buf.as_ptr() as *const c_void, buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(SceError::io(display_path, err));
            }
            let written = n as usize;
            if written != buf.len() {
                return Err(SceError::io(
                    display_path,
                    io::Error::new(
                        io::ErrorKind::WriteZero,
                        format!(
                            "Incomplete single write: wrote {} of {} byte(s)",
                            written,
                            buf.len()
                        ),
                    ),
                ));
            }
            break;
        }

        // For regular files (e.g. mock efivarfs directories), trim leftover tail if payload shrank.
        // On real efivarfs, the kernel replaces the whole variable on write and ftruncate is unnecessary.
        if let Ok(meta) = file.metadata() {
            if meta.len() > buf.len() as u64 {
                // SAFETY: `fd` is a valid writable file descriptor.
                let rc = unsafe { ftruncate(fd, buf.len() as i64) };
                if rc != 0 {
                    let err = io::Error::last_os_error();
                    // Ignore EINVAL/EOPNOTSUPP on special filesystems like efivarfs
                    if !matches!(err.raw_os_error(), Some(22 | 95)) {
                        return Err(SceError::io(display_path, err));
                    }
                }
            }
        }

        Ok(())
    }

    pub fn read_all_no_follow(dir: &Path, name: &str) -> Result<Vec<u8>> {
        let display_path = dir.join(name);
        let dir_fd = open_dir_fd(dir)?;
        let mut file = open_file_read_at(dir_fd.as_raw_fd(), name, &display_path)?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)
            .map_err(|e| SceError::io(&display_path, e))?;
        Ok(buf)
    }

    pub fn write_new_file_no_follow(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
        let display_path = dir.join(name);
        let dir_fd = open_dir_fd(dir)?;
        let file = open_file_write_at(dir_fd.as_raw_fd(), name, &display_path, true, true)?;
        write_single_complete(&file, data, &display_path)
    }

    pub fn is_regular_file_no_follow(dir: &Path, name: &str) -> bool {
        if validate_single_component(name).is_err() {
            return false;
        }
        let Ok(dir_fd) = open_dir_fd(dir) else {
            return false;
        };
        let display_path = dir.join(name);
        open_file_read_at(dir_fd.as_raw_fd(), name, &display_path).is_ok()
    }
}

/// Write `data` to `path` without following a trailing symlink.
/// Creates parent directories if needed and overwrites an existing regular file in place.
pub fn write_regular_file_no_follow(path: &Path, data: &[u8]) -> Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let file_name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        SceError::InvalidVariableId(format!("Invalid output path '{}'", path.display()))
    })?;
    validate_single_component(file_name)?;
    std::fs::create_dir_all(parent).map_err(|e| SceError::io(parent, e))?;

    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let dir_fd = sys::open_dir_fd(parent)?;
        let file = sys::open_file_write_at(dir_fd.as_raw_fd(), file_name, path, true, false)?;
        sys::write_single_complete(&file, data, path)
    }

    #[cfg(not(target_os = "linux"))]
    {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(SceError::io(
                    path,
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Refusing to write through symlink",
                    ),
                ));
            }
        }
        std::fs::write(path, data).map_err(|e| SceError::io(path, e))
    }
}
