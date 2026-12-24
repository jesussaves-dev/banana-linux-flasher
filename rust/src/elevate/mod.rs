//! Starts the elevated helper and talks to it.

use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::protocol::{CANCEL, Event, Request};
use crate::{Error, Result};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

/// Whether the helper is started before the download. sudo asks for the
/// password in our window and may forget it during a long download, so the
/// helper starts first and waits. The UAC prompt belongs to the write itself.
pub const START_FIRST: bool = cfg!(unix);

pub enum Access {
    Granted(Helper),
    PasswordNeeded,
    PasswordRejected,
}

/// Starts the helper with administrator rights. Blocks while the system asks
/// the user.
pub fn start(password: Option<&str>) -> Result<Access> {
    system::start(password)
}

/// Runs the helper side. `args` are the arguments after the helper flag.
pub fn helper_main(args: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    system::helper_main(args)
}

/// Why a write did not complete.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    pub cancelled: bool,
    /// The drive may have been modified.
    pub touched: bool,
}

/// A running helper that has not received its request yet. Dropping it closes
/// the pipe, which makes the helper exit.
pub struct Helper {
    // Declared first: the pipe must close before the process is waited for.
    input: Box<dyn Write + Send>,
    events: Receiver<Event>,
    /// Held to be waited for on drop.
    _process: system::Process,
}

impl Helper {
    /// Waits until the helper reports that it runs with elevated rights.
    fn attach(
        input: impl Write + Send + 'static,
        output: impl BufRead + Send + 'static,
        mut process: system::Process,
    ) -> Result<Self> {
        let events = read_events(output);
        match events.recv() {
            Ok(Event::Ready) => Ok(Self { input: Box::new(input), events, _process: process }),
            Ok(Event::Failed { message, .. }) => Err(Error::Message(message)),
            Ok(_) => Err(Error::msg("The write helper answered unexpectedly.")),
            Err(_) => {
                drop(input);
                Err(Error::msg(format!("The write helper did not start. {}", process.explain())))
            }
        }
    }

    /// Lets the helper check, write and verify. Returns the bytes written.
    pub fn flash(
        mut self,
        request: &Request,
        cancel: &AtomicBool,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<u64, Failure> {
        converse(&mut self.input, &self.events, request, cancel, on_event)
    }
}

fn read_events(output: impl BufRead + Send + 'static) -> Receiver<Event> {
    let (send, events) = channel();
    std::thread::spawn(move || {
        for line in output.lines() {
            let Some(event) = line.ok().and_then(|l| serde_json::from_str(&l).ok()) else {
                break;
            };
            if send.send(event).is_err() {
                break;
            }
        }
    });
    events
}

fn converse(
    input: &mut dyn Write,
    events: &Receiver<Event>,
    request: &Request,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(Event),
) -> Result<u64, Failure> {
    const PATIENCE: Duration = Duration::from_secs(20);

    let mut line = serde_json::to_vec(request).expect("requests serialize");
    line.push(b'\n');
    // If this fails the helper has ended; its last event says why.
    let _ = input.write_all(&line).and_then(|()| input.flush());

    let mut cancelled: Option<Instant> = None;
    let mut reminded = false;
    loop {
        if cancelled.is_none() && cancel.load(Ordering::Relaxed) {
            // The helper is asked to stop, never killed: it still has to clear
            // the partition table so that the card is not half-written.
            let _ = writeln!(input, "{CANCEL}").and_then(|()| input.flush());
            cancelled = Some(Instant::now());
        }
        if !reminded && cancelled.is_some_and(|since| since.elapsed() > PATIENCE) {
            on_event(Event::Log("Still waiting for the drive to finish its last write ...".into()));
            reminded = true;
        }
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Done { written }) => return Ok(written),
            Ok(Event::Failed { message, cancelled, touched }) => {
                return Err(Failure { message, cancelled, touched });
            }
            Ok(event) => on_event(event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Failure {
                    message: "The write helper stopped without reporting a result.".into(),
                    cancelled: false,
                    touched: true,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::card;
    use std::io::{BufReader, Cursor};
    use std::sync::{Arc, Mutex};

    fn request() -> Request {
        Request {
            image: "image.gz".into(),
            sha256: "0".repeat(64),
            device: card(),
            allow_fixed: false,
        }
    }

    /// Answers with a fixed output, whatever it is asked.
    fn scripted(output: &str) -> (Result<u64, Failure>, Vec<Event>) {
        let mut seen = Vec::new();
        let events = read_events(Cursor::new(output.to_owned()));
        let result =
            converse(&mut Vec::new(), &events, &request(), &AtomicBool::new(false), &mut |e| {
                seen.push(e)
            });
        (result, seen)
    }

    #[test]
    fn result_and_progress_are_relayed() {
        let (result, seen) =
            scripted("{\"Progress\":{\"done\":1,\"total\":2}}\n{\"Done\":{\"written\":2}}\n");
        assert_eq!(result, Ok(2));
        assert_eq!(seen, [Event::Progress { done: 1, total: 2 }]);
    }

    #[test]
    fn missing_or_damaged_results_are_never_success() {
        for output in [
            "",
            "{\"Log\":\"x\"}\n",
            "{\"Done\":{\"written\"",
            "garbage\n{\"Done\":{\"written\":2}}\n",
        ] {
            let failure = scripted(output).0.unwrap_err();
            assert!(failure.touched && !failure.cancelled, "{output}");
        }
    }

    #[test]
    fn cancel_is_sent_once_and_the_answer_awaited() {
        #[derive(Clone, Default)]
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(data)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (reader, mut writer) = std::io::pipe().unwrap();
        let events = read_events(BufReader::new(reader));
        let sink = Sink::default();
        let sent = sink.clone();
        let helper = std::thread::spawn(move || {
            while !sent.0.lock().unwrap().ends_with(b"cancel\n") {
                std::thread::sleep(Duration::from_millis(5));
            }
            // A slow helper is waited for, not given up on.
            std::thread::sleep(Duration::from_millis(350));
            let line = r#"{"Failed":{"message":"Cancelled.","cancelled":true,"touched":true}}"#;
            writeln!(writer, "{line}").unwrap();
        });
        let failure =
            converse(&mut sink.clone(), &events, &request(), &AtomicBool::new(true), &mut |_| {})
                .unwrap_err();
        helper.join().unwrap();
        assert!(failure.cancelled && failure.touched);
        let sent = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        assert_eq!(sent.matches("cancel\n").count(), 1);
        assert!(serde_json::from_str::<Request>(sent.lines().next().unwrap()).is_ok());
    }
}
