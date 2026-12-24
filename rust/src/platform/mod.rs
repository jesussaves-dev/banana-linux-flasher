//! Native storage access. Every platform provides:
//!
//! - `list_devices()`: all physical drives, with protected ones marked. An
//!   error means that nothing may be offered.
//! - `open_drive(&Device)`: unmount, lock, open exclusively, check identity.
//! - `open_image(&Path)`: open the image for reading only.
//! - `is_elevated()`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{list_devices, open_drive};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod media;
#[cfg(target_os = "macos")]
pub use macos::{list_devices, open_drive};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{is_elevated, open_image};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{is_elevated, list_devices, open_drive, open_image};

#[cfg(all(windows, feature = "gui"))]
pub(crate) use windows::wide;
