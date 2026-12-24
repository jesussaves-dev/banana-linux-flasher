//! The background job: download, verify, and hand over to the helper.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::device::Device;
use crate::elevate::{self, Access, Failure, Helper};
use crate::image::parse_hash;
use crate::net::Client;
use crate::protocol::{Event, Phase, Request};
use crate::release::{Asset, Model};
use crate::{Error, Result, human_size};

pub struct Job {
    pub model: &'static Model,
    pub asset: Asset,
    pub device: Device,
    /// The user confirmed erasing a non-removable drive.
    pub allow_fixed: bool,
    pub keep_image: bool,
    /// Already running where [`elevate::START_FIRST`] is set.
    pub helper: Option<Helper>,
}

pub enum Update {
    Log(String),
    Status(&'static str),
    Progress { fraction: f32, detail: String },
    Finished(Result<Report, Failure>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub written: u64,
    pub elapsed: Duration,
}

pub fn spawn(
    job: Job,
    client: Arc<Client>,
    cancel: Arc<AtomicBool>,
    send: impl Fn(Update) + Send + 'static,
) {
    std::thread::spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(|| run(job, &client, &cancel, &send)));
        send(Update::Finished(result.unwrap_or_else(|_| {
            Err(Failure {
                message: "The flasher failed unexpectedly. The card may be incomplete.".into(),
                cancelled: false,
                touched: true,
            })
        })));
    });
}

impl From<Error> for Failure {
    /// Only for steps before the helper was asked to write.
    fn from(err: Error) -> Self {
        Self { cancelled: err == Error::Cancelled, message: err.to_string(), touched: false }
    }
}

fn run(
    job: Job,
    client: &Client,
    cancel: &AtomicBool,
    send: &dyn Fn(Update),
) -> Result<Report, Failure> {
    let log = |text: String| send(Update::Log(text));
    let dir = tempfile::Builder::new()
        .prefix("banana-flasher_")
        .tempdir()
        .map_err(|e| Error::io("Cannot create a temporary folder", e))?;
    let path = dir.path().join(job.model.asset);

    send(Update::Status("Downloading image ..."));
    log(format!(
        "Downloading {} ({}, {}) from {} ...",
        job.model.asset,
        job.asset.tag,
        human_size(job.asset.size),
        job.model.repo
    ));
    download(&job.asset, client, &path, cancel, send)?;
    log("Checksum OK.".into());

    let result = write(job.helper, &job.device, job.allow_fixed, &job.asset, &path, cancel, send);
    if job.keep_image {
        log(format!("The downloaded image was kept at {}", path.display()));
        let _ = dir.keep();
    }
    result
}

fn download(
    asset: &Asset,
    client: &Client,
    path: &Path,
    cancel: &AtomicBool,
    send: &dyn Fn(Update),
) -> Result<()> {
    // Closed at the end of this function: the helper refuses an image that
    // another program can still write.
    let mut file =
        std::fs::File::create_new(path).map_err(|e| Error::io("Cannot save the image", e))?;
    let mut meter = Meter::new("Downloading");
    let actual = client.download(&asset.url, asset.size, &mut file, cancel, &mut |done| {
        if let Some(update) = meter.update(done, asset.size) {
            send(update);
        }
    })?;
    if parse_hash(&asset.sha256) != Some(actual) {
        return Err(Error::msg(
            "The downloaded image does not match its published SHA-256 checksum. It is \
             damaged or was tampered with. The card was not modified.",
        ));
    }
    Ok(())
}

fn write(
    helper: Option<Helper>,
    device: &Device,
    allow_fixed: bool,
    asset: &Asset,
    image: &Path,
    cancel: &AtomicBool,
    send: &dyn Fn(Update),
) -> Result<Report, Failure> {
    let helper = match helper {
        Some(helper) => helper,
        None => {
            send(Update::Status("Waiting for administrator approval ..."));
            match elevate::start(None)? {
                Access::Granted(helper) => helper,
                Access::PasswordNeeded | Access::PasswordRejected => {
                    return Err(Error::msg("Administrator rights were not granted.").into());
                }
            }
        }
    };
    let request = Request {
        image: image.into(),
        sha256: asset.sha256.clone(),
        device: device.clone(),
        allow_fixed,
    };
    let started = Instant::now();
    let mut meter = Meter::new("Checking");
    let written = helper.flash(&request, cancel, &mut |event| match event {
        Event::Log(text) => send(Update::Log(text)),
        Event::Phase(phase) => {
            let (status, label) = match phase {
                Phase::Check => ("Checking image and drive ...", "Checking"),
                Phase::Erase => ("Wiping target drive ...", "Wiping"),
                Phase::Write => ("Flashing image ...", "Flashing"),
                Phase::Verify => ("Verifying the card ...", "Verifying"),
            };
            send(Update::Status(status));
            send(Update::Progress { fraction: 0.0, detail: String::new() });
            meter = Meter::new(label);
        }
        Event::Progress { done, total } => {
            if let Some(update) = meter.update(done, total) {
                send(update);
            }
        }
        Event::Ready | Event::Done { .. } | Event::Failed { .. } => {}
    })?;
    Ok(Report { written, elapsed: started.elapsed() })
}

/// Turns byte counts into at most ten progress updates per second.
struct Meter {
    label: &'static str,
    started: Instant,
    last: Option<Instant>,
}

impl Meter {
    fn new(label: &'static str) -> Self {
        Self { label, started: Instant::now(), last: None }
    }

    fn update(&mut self, done: u64, total: u64) -> Option<Update> {
        let now = Instant::now();
        if done < total && self.last.is_some_and(|t| now - t < Duration::from_millis(100)) {
            return None;
        }
        self.last = Some(now);
        let fraction = if total == 0 { 0.0 } else { (done as f64 / total as f64) as f32 };
        let detail = describe(self.label, done, total, now - self.started);
        Some(Update::Progress { fraction, detail })
    }
}

fn describe(label: &str, done: u64, total: u64, elapsed: Duration) -> String {
    let mut text = format!("{label} — {} / {}", human_size(done), human_size(total));
    let speed = done as f64 / elapsed.as_secs_f64().max(0.001);
    if elapsed >= Duration::from_secs(1) && done > 0 {
        let left = Duration::from_secs_f64(total.saturating_sub(done) as f64 / speed);
        text += &format!("  @  {}/s  —  {} left", human_size(speed as u64), duration(left));
    }
    text
}

pub fn duration(time: Duration) -> String {
    let seconds = time.as_secs_f64().round() as u64;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_shows_speed_and_time_left() {
        let text = describe("Flashing", 10 << 20, 40 << 20, Duration::from_secs(2));
        assert_eq!(text, "Flashing — 10.0 MiB / 40.0 MiB  @  5.0 MiB/s  —  6s left");
        let text = describe("Flashing", 0, 1 << 20, Duration::from_secs(5));
        assert_eq!(text, "Flashing — 0 B / 1.0 MiB");
    }

    #[test]
    fn durations_are_readable() {
        let show = |s| duration(Duration::from_secs(s));
        assert_eq!(
            (show(59), show(61), show(3660)),
            ("59s".into(), "1m 01s".into(), "1h 01m".into())
        );
    }
}
