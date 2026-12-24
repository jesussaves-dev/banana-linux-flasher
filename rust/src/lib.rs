//! BananaLinux Flasher.
//!
//! The binary runs in two roles. Without arguments it is the unprivileged GUI.
//! With [`helper::FLAG`] it is the small elevated helper, which uses only
//! [`helper`], [`engine`], [`image`], [`device`] and [`platform`].

pub mod device;
pub mod engine;
pub mod helper;
pub mod image;
pub mod platform;
pub mod protocol;

#[cfg(feature = "gui")]
pub mod elevate;
#[cfg(feature = "gui")]
pub mod gui;
#[cfg(feature = "gui")]
pub mod net;
#[cfg(feature = "gui")]
pub mod release;
#[cfg(feature = "gui")]
pub mod worker;

pub const APP_NAME: &str = "BananaLinux Flasher";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Cancelled,
    Message(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }

    /// Wraps an I/O error with what was being done.
    pub fn io(what: impl std::fmt::Display, err: std::io::Error) -> Self {
        Self::Message(format!("{what}: {err}"))
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled."),
            Self::Message(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Error {}

/// Formats a byte count the way the drive list shows it.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_are_readable() {
        assert_eq!(super::human_size(512), "512 B");
        assert_eq!(super::human_size(31_914_983_424), "29.7 GiB");
    }
}
