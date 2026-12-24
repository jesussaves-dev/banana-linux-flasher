//! The elevated helper: the only code that runs with administrator rights.
//!
//! It accepts one request, treats it as untrusted, and exits. It never uses
//! the network, starts another program or writes to anything but the drive.

use std::io::{BufRead, Read, Write};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::device::{Device, revalidate};
use crate::engine::{self, Target};
use crate::image::{Image, parse_hash};
use crate::protocol::{CANCEL, Control, Event, Phase, Request};
use crate::{Error, Result, platform};

/// Command-line switch that selects the helper role.
pub const FLAG: &str = "--privileged-write";

const MAX_REQUEST: u64 = 64 << 10;

/// The operating system as the helper sees it.
pub trait Backend {
    fn elevated(&self) -> bool;
    fn list(&self) -> Result<Vec<Device>>;
    /// Unmounts and locks the drive and opens it exclusively, checking that
    /// the opened drive is still `device`.
    fn open(&self, device: &Device) -> Result<Box<dyn Target>>;
}

pub struct System;

impl Backend for System {
    fn elevated(&self) -> bool {
        platform::is_elevated()
    }
    fn list(&self) -> Result<Vec<Device>> {
        platform::list_devices()
    }
    fn open(&self, device: &Device) -> Result<Box<dyn Target>> {
        Ok(Box::new(platform::open_drive(device)?))
    }
}

/// Handles one request from `input`, reporting to `output`. Returns whether
/// the drive was written and verified.
pub fn serve(
    mut input: impl BufRead + Send + 'static,
    output: impl Write,
    backend: &dyn Backend,
) -> bool {
    let cancel = Arc::new(AtomicBool::new(false));
    let output = Mutex::new(output);
    let emit = |event: Event| {
        let mut line = serde_json::to_vec(&event).expect("events serialize");
        line.push(b'\n');
        let mut output = output.lock().expect("no panics while writing");
        if output.write_all(&line).and_then(|()| output.flush()).is_err() {
            // Nobody is listening any more: stop instead of writing unattended.
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let ctl = Control::new(&cancel, &emit);
    let result = (|| {
        if !backend.elevated() {
            return Err(Error::msg("The write helper has no administrator rights."));
        }
        emit(Event::Ready);
        let request = read_request(&mut input)?;
        let flag = Arc::clone(&cancel);
        std::thread::spawn(move || {
            // Only "cancel" is ever sent; anything else, or the end of the
            // pipe, means that the GUI is gone or broken.
            let mut line = String::new();
            let _ = input.take(CANCEL.len() as u64 + 1).read_line(&mut line);
            flag.store(true, Ordering::Relaxed);
        });
        execute(&request, &ctl, backend)
    })();
    let done = result.is_ok();
    emit(match result {
        Ok(written) => Event::Done { written },
        Err(err) => Event::Failed {
            cancelled: err == Error::Cancelled,
            message: err.to_string(),
            touched: ctl.touched.get(),
        },
    });
    done
}

fn read_request(input: &mut impl BufRead) -> Result<Request> {
    let mut line = String::new();
    input
        .take(MAX_REQUEST)
        .read_line(&mut line)
        .map_err(|e| Error::io("Cannot read the request", e))?;
    if line.is_empty() {
        return Err(Error::Cancelled);
    }
    if !line.ends_with('\n') {
        return Err(Error::msg("The request is incomplete."));
    }
    serde_json::from_str(&line).map_err(|e| Error::msg(format!("Invalid request: {e}")))
}

fn execute(request: &Request, ctl: &Control, backend: &dyn Backend) -> Result<u64> {
    let expected = parse_hash(&request.sha256)
        .ok_or_else(|| Error::msg("The request has no valid SHA-256. Nothing was written."))?;
    let check = || {
        let listing = backend.list()?;
        revalidate(&request.device, &listing, request.allow_fixed).cloned()
    };

    ctl.phase(Phase::Check);
    let device = check()?;
    ctl.log(format!("Target: {}", device.describe()));
    let mut image = Image::open(&request.image)?;
    let manifest = image.preflight(&expected, device.size, ctl)?;
    ctl.log("Image checksum and contents verified.");

    // The check above takes a while; the card may have been exchanged.
    let device = check()?;
    ctl.check()?;
    let mut target = backend.open(&device)?;
    if target.capacity() != device.size {
        return Err(Error::msg("The drive changed its size. Nothing was written."));
    }
    engine::flash(&mut *target, &mut image, &manifest, ctl)?;
    if let Err(err) = target.finish() {
        ctl.log(format!("The system did not reload the card ({err}); reinsert it to see it."));
    }
    Ok(manifest.raw_len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::card;
    use crate::engine::tests::{Fault, Memory};
    use crate::image::hash;
    use crate::image::tests::{file, gz, sample};
    use std::cell::{Cell, RefCell};
    use std::io::{BufReader, Cursor};
    use std::rc::Rc;

    struct Shared(Rc<RefCell<Memory>>);

    impl Target for Shared {
        fn capacity(&self) -> u64 {
            self.0.borrow().capacity()
        }
        fn write_at(&mut self, offset: u64, data: &[u8]) -> std::io::Result<()> {
            self.0.borrow_mut().write_at(offset, data)
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.0.borrow_mut().read_at(offset, buf)
        }
        fn sync(&mut self) -> std::io::Result<()> {
            self.0.borrow_mut().sync()
        }
        fn drop_caches(&mut self) -> std::io::Result<()> {
            self.0.borrow_mut().drop_caches()
        }
        fn finish(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Fake {
        elevated: bool,
        /// Results of successive listings; the last one repeats.
        listings: Vec<Result<Vec<Device>>>,
        calls: Cell<usize>,
        opened: Cell<bool>,
        drive: Rc<RefCell<Memory>>,
    }

    impl Fake {
        fn new(listings: Vec<Result<Vec<Device>>>) -> Self {
            Self {
                elevated: true,
                listings,
                calls: Cell::new(0),
                opened: Cell::new(false),
                drive: Rc::new(RefCell::new(Memory::new(64 << 20, Fault::None))),
            }
        }
        fn untouched(&self) -> bool {
            !self.opened.get() && self.drive.borrow().writes.is_empty()
        }
    }

    impl Backend for Fake {
        fn elevated(&self) -> bool {
            self.elevated
        }
        fn list(&self) -> Result<Vec<Device>> {
            let n = self.calls.replace(self.calls.get() + 1);
            self.listings[n.min(self.listings.len() - 1)].clone()
        }
        fn open(&self, _: &Device) -> Result<Box<dyn Target>> {
            self.opened.set(true);
            Ok(Box::new(Shared(Rc::clone(&self.drive))))
        }
    }

    /// Delivers the request, then blocks like a GUI that stays connected.
    struct Open(Cursor<Vec<u8>>);

    impl Read for Open {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 => loop {
                    std::thread::park();
                },
                n => Ok(n),
            }
        }
    }

    fn events(out: &[u8]) -> Vec<Event> {
        out.split_inclusive(|b| *b == b'\n').map(|l| serde_json::from_slice(l).unwrap()).collect()
    }

    fn run(request: &Request, backend: &Fake) -> Vec<Event> {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        let mut out = Vec::new();
        serve(BufReader::new(Open(Cursor::new(line))), &mut out, backend);
        events(&out)
    }

    fn failure(events: &[Event]) -> (&str, bool) {
        match events.last() {
            Some(Event::Failed { message, touched, .. }) => (message, *touched),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn request(image: &std::path::Path, packed: &[u8]) -> Request {
        let sha256 = hash(packed).iter().map(|b| format!("{b:02x}")).collect();
        Request { image: image.into(), sha256, device: card(), allow_fixed: false }
    }

    #[test]
    fn flashes_the_requested_card() {
        let raw = sample(9_000_000);
        let packed = gz(&raw);
        let image = file(&packed);
        let backend = Fake::new(vec![Ok(vec![card()])]);
        let events = run(&request(&image, &packed), &backend);
        assert_eq!(events.first(), Some(&Event::Ready));
        assert_eq!(events.last(), Some(&Event::Done { written: raw.len() as u64 }));
        assert_eq!(backend.calls.get(), 2);
        assert_eq!(backend.drive.borrow().data[..raw.len()], raw);
    }

    #[test]
    fn refuses_before_opening_the_drive() {
        let packed = gz(&sample(100_000));
        let image = file(&packed);
        let good = request(&image, &packed);
        let mut system = card();
        system.protected = Some("system disk".into());
        let mut swapped = card();
        swapped.sequence = Some(99);
        let mut small = card();
        small.size = 8192;

        let mut wrong_hash = good.clone();
        wrong_hash.sha256 = "0".repeat(64);
        let mut no_hash = good.clone();
        no_hash.sha256.clear();
        let mut missing = good.clone();
        missing.image = "/nonexistent/image.gz".into();
        let mut too_small = good.clone();
        too_small.device = small.clone();

        let ok = || Ok(vec![card()]);
        for (request, listings, expected) in [
            (&good, vec![Ok(vec![system])], "protected"),
            (&good, vec![Ok(vec![swapped.clone()])], "changed since"),
            (&good, vec![ok(), Ok(vec![swapped])], "changed since"),
            (&good, vec![ok(), Ok(vec![])], "no longer connected"),
            (&good, vec![Err(Error::msg("listing failed"))], "listing failed"),
            (&good, vec![ok(), Err(Error::msg("listing failed"))], "listing failed"),
            (&wrong_hash, vec![ok()], "SHA-256 mismatch"),
            (&no_hash, vec![ok()], "no valid SHA-256"),
            (&missing, vec![ok()], "Cannot open the image"),
            (&too_small, vec![Ok(vec![small])], "does not fit"),
        ] {
            let backend = Fake::new(listings);
            let events = run(request, &backend);
            let (message, touched) = failure(&events);
            assert!(message.contains(expected), "{expected}: {message}");
            assert!(!touched && backend.untouched(), "{expected}");
        }
    }

    #[test]
    fn opened_drive_must_have_the_listed_size() {
        let packed = gz(&sample(100_000));
        let image = file(&packed);
        let backend = Fake::new(vec![Ok(vec![card()])]);
        *backend.drive.borrow_mut() = Memory::new(32 << 20, Fault::None);
        let events = run(&request(&image, &packed), &backend);
        assert!(failure(&events).0.contains("changed its size"));
        assert!(backend.drive.borrow().writes.is_empty());
    }

    #[test]
    fn refuses_without_elevation_or_a_valid_request() {
        let mut backend = Fake::new(vec![Ok(vec![card()])]);
        for input in ["", "{}\n", "not json\n", "{\"image\":\"x\"", "cancel\n"] {
            let mut out = Vec::new();
            assert!(!serve(Cursor::new(input), &mut out, &backend));
            assert!(matches!(events(&out).last(), Some(Event::Failed { touched: false, .. })));
        }
        backend.elevated = false;
        let mut out = Vec::new();
        assert!(!serve(Cursor::new(""), &mut out, &backend));
        assert!(!events(&out).contains(&Event::Ready));
        assert_eq!(backend.calls.get(), 0);
    }

    #[test]
    fn closing_the_pipe_never_reports_success_silently() {
        // The GUI disappears right after the request: either the flash is
        // cancelled or, if it won the race, completed; never half-done.
        let raw = sample(40 << 20);
        let packed = gz(&raw);
        let image = file(&packed);
        let mut line = serde_json::to_vec(&request(&image, &packed)).unwrap();
        line.push(b'\n');
        let backend = Fake::new(vec![Ok(vec![card()])]);
        let mut out = Vec::new();
        assert!(!serve(Cursor::new(line), &mut out, &backend));
        assert!(matches!(events(&out).last(), Some(Event::Failed { cancelled: true, .. })));
    }

    #[test]
    fn failure_after_writing_started_is_reported_as_such() {
        let packed = gz(&sample(9_000_000));
        let image = file(&packed);
        let backend = Fake::new(vec![Ok(vec![card()])]);
        backend.drive.borrow_mut().fault = Fault::Read(0);
        let events = run(&request(&image, &packed), &backend);
        assert!(failure(&events).1);
    }
}
