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
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::raw::{c_int, c_ulong};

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

    // Linux errno constants for filesystems that do not support ext2/fs flags.
    const EINVAL: i32 = 22;
    const ENOTTY: i32 = 25;
    const ENOSYS: i32 = 38;
    const EOPNOTSUPP: i32 = 95;

    #[cfg(not(target_env = "musl"))]
    extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    #[cfg(target_env = "musl")]
    extern "C" {
        fn ioctl(fd: c_int, request: c_int, ...) -> c_int;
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
    /// the original flags on drop if `FS_IMMUTABLE_FL` was originally set.
    #[derive(Debug)]
    pub struct ImmutableGuard {
        file: Option<File>,
        original_flags: c_int,
        was_immutable: bool,
    }

    impl ImmutableGuard {
        /// Inspect `path` and clear `FS_IMMUTABLE_FL` if set.
        ///
        /// If the file does not yet exist, or the underlying filesystem does not
        /// support `FS_IOC_GETFLAGS`/`FS_IOC_SETFLAGS` (`ENOTTY`, `EOPNOTSUPP`,
        /// `EINVAL`, `ENOSYS`), this succeeds as a no-op guard.
        pub fn clear_if_immutable(path: &Path) -> Result<Self> {
            let file = match OpenOptions::new().read(true).open(path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Ok(Self {
                        file: None,
                        original_flags: 0,
                        was_immutable: false,
                    });
                }
                Err(e) => return Err(SceError::io(path, e)),
            };

            let mut flags: c_int = 0;
            // SAFETY: `file.as_raw_fd()` is a valid open file descriptor, and
            // `FS_IOC_GETFLAGS` writes a single `c_int` to `&mut flags`.
            let rc = unsafe { call_ioctl(file.as_raw_fd(), FS_IOC_GETFLAGS, &mut flags) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if is_unsupported_ioctl_err(&err) {
                    return Ok(Self {
                        file: None,
                        original_flags: 0,
                        was_immutable: false,
                    });
                }
                return Err(SceError::io(path, err));
            }

            if (flags & FS_IMMUTABLE_FL) == 0 {
                return Ok(Self {
                    file: None,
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
                        original_flags: flags,
                        was_immutable: false,
                    });
                }
                return Err(SceError::io(path, err));
            }

            Ok(Self {
                file: Some(file),
                original_flags: flags,
                was_immutable: true,
            })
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

        pub fn was_immutable(&self) -> bool {
            false
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_impl::{ImmutableGuard, FS_IMMUTABLE_FL};

#[cfg(not(target_os = "linux"))]
pub use non_linux_impl::ImmutableGuard;
