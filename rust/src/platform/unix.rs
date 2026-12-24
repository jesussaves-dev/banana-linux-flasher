//! Basic system calls for Unix systems.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub fn is_elevated() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// Never follows a symbolic link and never blocks on a FIFO.
pub fn open_image(path: &Path) -> io::Result<File> {
    File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
}

pub(super) fn cstring(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

pub(super) fn check(result: libc::c_int) -> io::Result<()> {
    if result == -1 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Runs an ioctl that takes a pointer to `value`.
///
/// # Safety
/// `request` must read or write exactly a `T` through its argument.
pub(super) unsafe fn ioctl<T>(
    file: &File,
    request: libc::c_ulong,
    value: &mut T,
) -> io::Result<()> {
    // SAFETY: the descriptor is open; the caller vouches for the type.
    check(unsafe { libc::ioctl(file.as_raw_fd(), request as _, value as *mut T) })
}

/// Runs an ioctl without an argument.
pub(super) fn ioctl_none(file: &File, request: libc::c_ulong) -> io::Result<()> {
    // SAFETY: the descriptor is open and the request ignores its argument.
    check(unsafe { libc::ioctl(file.as_raw_fd(), request as _, 0) })
}
