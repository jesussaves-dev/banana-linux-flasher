//! Messages between the GUI and the elevated helper: one JSON value per line.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::device::Device;
use crate::{Error, Result};

/// What the GUI asks the helper to do. The helper trusts none of it: it lists
/// the drives and hashes the image itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub image: PathBuf,
    /// SHA-256 of the compressed image, as published with the release.
    pub sha256: String,
    pub device: Device,
    /// The user confirmed that a non-removable drive may be erased.
    pub allow_fixed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Check,
    Erase,
    Write,
    Verify,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// The helper runs elevated and waits for its request.
    Ready,
    Log(String),
    Phase(Phase),
    Progress {
        done: u64,
        total: u64,
    },
    /// Everything was written and read back correctly.
    Done {
        written: u64,
    },
    /// `touched`: the drive may have been modified.
    Failed {
        message: String,
        cancelled: bool,
        touched: bool,
    },
}

/// Sent by the GUI to stop a running helper. Closing the pipe has the same
/// effect, so a crashed GUI also stops the helper.
pub const CANCEL: &str = "cancel";

/// Cancellation and progress reporting for one flash operation.
pub struct Control<'a> {
    pub cancel: &'a AtomicBool,
    pub emit: &'a dyn Fn(Event),
    /// Set immediately before the first write to the drive.
    pub touched: Cell<bool>,
}

impl<'a> Control<'a> {
    pub fn new(cancel: &'a AtomicBool, emit: &'a dyn Fn(Event)) -> Self {
        Self { cancel, emit, touched: Cell::new(false) }
    }

    pub fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
    }

    pub fn log(&self, text: impl Into<String>) {
        (self.emit)(Event::Log(text.into()));
    }

    pub fn phase(&self, phase: Phase) {
        (self.emit)(Event::Phase(phase));
    }

    pub fn progress(&self, done: u64, total: u64) {
        (self.emit)(Event::Progress { done, total });
    }
}
