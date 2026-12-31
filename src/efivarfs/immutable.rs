//! Linux `FS_IMMUTABLE_FL` ioctl handling with RAII restoration.
//!
//! Linux's `efivarfs` marks most UEFI variables with `FS_IMMUTABLE_FL` to prevent
//! accidental deletion (`rm -rf`). Before writing to an existing variable file,
//! we clear `FS_IMMUTABLE_FL` via `FS_IOC_SETFLAGS` and guarantee restoration
//! when the [`ImmutableGuard`] is dropped.

use crate::error::{Result, SceError};
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::raw::{c_char, c_int, c_ulong};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    /// `FS_IMMUTABLE_FL` from `<linux/fs.h>`.
    pub const FS_IMMUTABLE_FL: c_int = 0x0000_0010;

    /// `_IOR('f', 1, long)` from `<linux/fs.h>`.
    #[cfg(target_pointer_width = "64")]
    const FS_IOC_GETFLAGS: c_ulong = 0x8008_6601;
    #[cfg(target_pointer_width = "32")]
    const FS_IOC_GETFLAGS: c_ulong = 0x8004_6601;

    /// `_IOW('f', 2, long)` from `<linux/fs.h>`.
    #[cfg(target_pointer_width = "64")]
    const FS_IOC_SETFLAGS: c_ulong = 0x4008_6602;
    #[cfg(target_pointer_width = "32")]
    const FS_IOC_SETFLAGS: c_ulong = 0x4004_6602;

    use crate::efivarfs::dirfd::sys::{O_CLOEXEC, O_NOFOLLOW, O_RDONLY};
    const AT_FDCWD: c_int = -100;

    // Linux errno constants for filesystems that do not support ext2/fs flags.
    const EINVAL: i32 = 22;
    const ENOTTY: i32 = 25;
    const ENOSYS: i32 = 38;
    const EOPNOTSUPP: i32 = 95;

    #[cfg(not(target_env = "musl"))]
    extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        fn openat(dirfd: c_int, pathname: *const c_char, flags: c_int, ...) -> c_int;
    }

    #[cfg(target_env = "musl")]
    extern "C" {
        fn ioctl(fd: c_int, request: c_int, ...) -> c_int;
        fn openat(dirfd: c_int, pathname: *const c_char, flags: c_int, ...) -> c_int;
    }

    #[inline]
    unsafe fn call_ioctl(fd: c_int, request: c_ulong, flags: *mut c_int) -> c_int {
        #[cfg(not(target_env = "musl"))]
        {
            ioctl(fd, request, flags)
        }
        #[cfg(target_env = "musl")]
        {
            ioctl(fd, request as c_int, flags)
        }
    }

    fn is_unsupported_ioctl_err(err: &io::Error) -> bool {
        matches!(
            err.raw_os_error(),
            Some(ENOTTY | EOPNOTSUPP | EINVAL | ENOSYS)
        )
    }

    /// RAII guard that clears `FS_IMMUTABLE_FL` on an existing file and restores
    /// the original flags on [`ImmutableGuard::restore`] (or best-effort on drop).
    #[derive(Debug)]
    pub struct ImmutableGuard {
        file: Option<File>,
        path: PathBuf,
        original_flags: c_int,
        was_immutable: bool,
    }

    impl ImmutableGuard {
        /// Inspect `path` (without following symlinks) and clear `FS_IMMUTABLE_FL` if set.
        pub fn clear_if_immutable(path: &Path) -> Result<Self> {
            let cpath = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
                SceError::io(
                    path,
                    io::Error::new(io::ErrorKind::InvalidInput, "Path contains NUL byte"),
                )
            })?;
            Self::clear_if_immutable_at(AT_FDCWD, &cpath, path)
        }

        /// Inspect `name` relative to `dir_fd` (without following symlinks) and clear
        /// `FS_IMMUTABLE_FL` if set.
        pub fn clear_if_immutable_at(
            dir_fd: RawFd,
            name: &CStr,
            display_path: &Path,
        ) -> Result<Self> {
            // SAFETY: `name` is a valid NUL-terminated C string; `dir_fd` is a valid dir FD or AT_FDCWD.
            let fd = unsafe { openat(dir_fd, name.as_ptr(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC) };
            if fd < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::NotFound {
                    return Ok(Self {
                        file: None,
                        path: display_path.to_path_buf(),
                        original_flags: 0,
                        was_immutable: false,
                    });
                }
                return Err(SceError::io(display_path, err));
            }
            // SAFETY: `fd` was just returned by `openat` and is owned by `file`.
            let file = unsafe { File::from_raw_fd(fd) };

            let mut flags: c_int = 0;
            // SAFETY: `file.as_raw_fd()` is a valid open file descriptor, and
            // `FS_IOC_GETFLAGS` writes a single `c_int` to `&mut flags`.
            let rc = unsafe { call_ioctl(file.as_raw_fd(), FS_IOC_GETFLAGS, &mut flags) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if is_unsupported_ioctl_err(&err) {
                    return Ok(Self {
                        file: None,
                        path: display_path.to_path_buf(),
                        original_flags: 0,
                        was_immutable: false,
                    });
                }
                return Err(SceError::io(display_path, err));
            }

            if (flags & FS_IMMUTABLE_FL) == 0 {
                return Ok(Self {
                    file: None,
                    path: display_path.to_path_buf(),
                    original_flags: flags,
                    was_immutable: false,
                });
            }

            let mut cleared = flags & !FS_IMMUTABLE_FL;
            // SAFETY: `file.as_raw_fd()` is valid and `FS_IOC_SETFLAGS` reads a `c_int`.
            let rc = unsafe { call_ioctl(file.as_raw_fd(), FS_IOC_SETFLAGS, &mut cleared) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if is_unsupported_ioctl_err(&err) {
                    return Ok(Self {
                        file: None,
                        path: display_path.to_path_buf(),
                        original_flags: flags,
                        was_immutable: false,
                    });
                }
                return Err(SceError::io(display_path, err));
            }

            Ok(Self {
                file: Some(file),
                path: display_path.to_path_buf(),
                original_flags: flags,
                was_immutable: true,
            })
        }

        /// Explicitly restore `FS_IMMUTABLE_FL` if it was cleared, returning any OS error.
        pub fn restore(mut self) -> Result<()> {
            if self.was_immutable {
                self.was_immutable = false;
                if let Some(ref file) = self.file {
                    let mut restore = self.original_flags;
                    // SAFETY: `file.as_raw_fd()` is valid until `self.file` is dropped.
                    let rc = unsafe { call_ioctl(file.as_raw_fd(), FS_IOC_SETFLAGS, &mut restore) };
                    if rc != 0 {
                        return Err(SceError::io(&self.path, io::Error::last_os_error()));
                    }
                }
            }
            Ok(())
        }

        /// Returns `true` if `FS_IMMUTABLE_FL` was set and cleared by this guard.
        pub fn was_immutable(&self) -> bool {
            self.was_immutable
        }
    }

    impl Drop for ImmutableGuard {
        fn drop(&mut self) {
            if self.was_immutable {
                if let Some(ref file) = self.file {
                    let mut restore = self.original_flags;
                    // SAFETY: `file.as_raw_fd()` is valid until `self.file` is dropped.
                    let _ = unsafe { call_ioctl(file.as_raw_fd(), FS_IOC_SETFLAGS, &mut restore) };
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod non_linux_impl {
    use super::*;

    /// No-op guard on non-Linux platforms where `FS_IMMUTABLE_FL` does not apply.
    #[derive(Debug)]
    pub struct ImmutableGuard;

    impl ImmutableGuard {
        pub fn clear_if_immutable(_path: &Path) -> Result<Self> {
            Ok(Self)
        }

        pub fn restore(self) -> Result<()> {
            Ok(())
        }

        pub fn was_immutable(&self) -> bool {
            false
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_impl::{ImmutableGuard, FS_IMMUTABLE_FL};

#[cfg(not(target_os = "linux"))]
pub use non_linux_impl::ImmutableGuard;
