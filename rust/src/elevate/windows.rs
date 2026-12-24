//! Windows: the helper is started through UAC. It cannot inherit our handles,
//! so it connects to two one-way named pipes that only accept this helper.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufReader};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_NOWAIT,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Threading::{GetProcessId, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::{Access, Helper};
use crate::platform::wide;
use crate::{Error, Result, helper};

const PREFIX: &str = r"\\.\pipe\banana-flasher-";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Process(OwnedHandle);

impl Process {
    pub fn explain(&mut self) -> String {
        "It ended before it was ready.".into()
    }

    fn ended_within(&self, time: Duration) -> bool {
        let time = time.as_millis() as u32;
        // SAFETY: the process handle is owned and open.
        let result = unsafe { WaitForSingleObject(self.0.as_raw_handle(), time) };
        result == WAIT_OBJECT_0
    }
}

pub fn start(_password: Option<&str>) -> Result<Access> {
    let what = "Cannot start the write helper";
    // Only has to be unused: the first-instance flag refuses a taken name, and
    // the client's process ID is checked below.
    let unique = RandomState::new().hash_one(Instant::now());
    let name = format!("{PREFIX}{}-{unique:016x}", std::process::id());
    let (requests, events) = (format!("{name}-requests"), format!("{name}-events"));
    let input = create(&requests).map_err(|e| Error::io(what, e))?;
    let output = create(&events).map_err(|e| Error::io(what, e))?;

    let program = std::env::current_exe().map_err(|e| Error::io(what, e))?;
    let process = run_as_administrator(
        program.as_os_str(),
        &format!("{} {requests} {events}", helper::FLAG),
    )?;
    connect(&input, &process).map_err(|e| Error::io(what, e))?;
    connect(&output, &process).map_err(|e| Error::io(what, e))?;
    Helper::attach(File::from(input), BufReader::new(File::from(output)), process)
        .map(Access::Granted)
}

fn create(name: &str) -> io::Result<OwnedHandle> {
    let name = wide(name);
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            // Duplex because `connect` may change the mode only of a pipe that
            // it can write to.
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 << 10,
            64 << 10,
            0,
            null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn run_as_administrator(program: &OsStr, arguments: &str) -> Result<Process> {
    let (verb, program, arguments) = (wide("runas"), wide(program), wide(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: program.as_ptr(),
        lpParameters: arguments.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(launch_error(io::Error::last_os_error()));
    }
    if info.hProcess.is_null() {
        return Err(Error::msg("Windows did not start the write helper."));
    }
    Ok(Process(unsafe { OwnedHandle::from_raw_handle(info.hProcess) }))
}

fn launch_error(err: io::Error) -> Error {
    if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
        Error::msg(
            "Administrator rights are required to write the card, but the request was \
             declined. Nothing was written.",
        )
    } else {
        Error::io("Cannot start the write helper", err)
    }
}

/// Waits for the helper, and only the helper, to open the pipe.
fn connect(pipe: &OwnedHandle, process: &Process) -> io::Result<()> {
    let raw = pipe.as_raw_handle();
    let started = Instant::now();
    loop {
        // In this mode only the error code tells whether a client is there.
        if unsafe { ConnectNamedPipe(raw, null_mut()) } == 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error().map(|code| code as u32) {
                Some(ERROR_PIPE_CONNECTED) => break,
                Some(ERROR_PIPE_LISTENING) => {}
                _ => return Err(err),
            }
        }
        if process.ended_within(Duration::from_millis(50)) {
            return Err(io::Error::other("it ended immediately"));
        }
        if started.elapsed() > CONNECT_TIMEOUT {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
    let mut client = 0;
    if unsafe { GetNamedPipeClientProcessId(raw, &mut client) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if client == 0 || client != unsafe { GetProcessId(process.0.as_raw_handle()) } {
        return Err(io::Error::other("another program connected in its place"));
    }
    let blocking = PIPE_READMODE_BYTE | PIPE_WAIT;
    if unsafe { SetNamedPipeHandleState(raw, &blocking, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn helper_main(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let mut open = |write: bool| {
        let name = args.next()?;
        // Never open anything but our own local pipes as administrator.
        let rest = name.to_str()?.strip_prefix(PREFIX)?;
        if !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        OpenOptions::new()
            .read(!write)
            .write(write)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(&name)
            .ok()
    };
    let (Some(input), Some(output)) = (open(false), open(true)) else {
        return ExitCode::from(2);
    };
    if helper::serve(BufReader::new(input), output, &helper::System) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    fn process(id: u32) -> Process {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let handle = unsafe { OpenProcess(access, 0, id) };
        assert!(!handle.is_null());
        Process(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn name(tag: &str) -> String {
        format!("{PREFIX}test-{}-{tag}", std::process::id())
    }

    #[test]
    fn declined_prompt_is_explained() {
        let err = launch_error(io::Error::from_raw_os_error(1223)).to_string();
        assert!(err.contains("declined") && err.contains("Nothing was written"));
    }

    #[test]
    fn expected_process_can_talk_over_the_pipe() {
        let name = name("ok");
        let pipe = create(&name).unwrap();
        assert!(create(&name).is_err(), "the name must be exclusive");
        let mut client = OpenOptions::new().write(true).open(&name).unwrap();
        connect(&pipe, &process(std::process::id())).unwrap();
        writeln!(client, "hello").unwrap();
        drop(client);
        let lines: Vec<_> = BufReader::new(File::from(pipe)).lines().map(Result::unwrap).collect();
        assert_eq!(lines, ["hello"]);
    }

    #[test]
    fn other_processes_are_refused() {
        let name = name("other");
        let pipe = create(&name).unwrap();
        let _client = OpenOptions::new().write(true).open(&name).unwrap();
        let mut other = std::process::Command::new("cmd")
            .args(["/c", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let err = connect(&pipe, &process(other.id())).unwrap_err().to_string();
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(err.contains("another program"), "{err}");
    }

    #[test]
    fn helper_opens_only_its_own_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        for bad in [
            victim.as_os_str(),
            OsStr::new(r"\\server\pipe\banana-flasher-x"),
            OsStr::new(r"\\.\pipe\banana-flasher-..\..\x"),
        ] {
            let code = helper_main([bad.to_owned(), bad.to_owned()].into_iter());
            assert_eq!(code, ExitCode::from(2));
        }
        assert!(!victim.exists());
    }
}
