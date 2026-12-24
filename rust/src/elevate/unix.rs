//! Linux and macOS: the helper runs through sudo and talks over its standard
//! input and output.

use std::ffi::OsString;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};

use super::{Access, Helper};
use crate::{Error, Result, helper, platform};

/// sudo is not looked up in `PATH`: the program that receives the password
/// must not depend on the environment.
const SUDO: [&str; 3] = ["/usr/bin/sudo", "/bin/sudo", "/run/wrappers/bin/sudo"];

pub struct Process {
    child: Child,
    /// Copy of the program for root, see [`program`].
    _copy: Option<tempfile::TempDir>,
}

impl Process {
    /// What the ended helper wrote to its error output.
    pub fn explain(&mut self) -> String {
        let mut text = String::new();
        if let Some(stderr) = &mut self.child.stderr {
            let _ = stderr.take(4096).read_to_string(&mut text);
        }
        text.trim().into()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.wait();
    }
}

pub fn start(password: Option<&str>) -> Result<Access> {
    let (program, copy) = program()?;
    let mut command = if platform::is_elevated() {
        Command::new(program)
    } else {
        let sudo = SUDO.map(Path::new).into_iter().find(|p| p.exists()).ok_or_else(|| {
            Error::msg("sudo is not installed. Start the flasher as root instead.")
        })?;
        if let Some(password) = password
            && !validate(sudo, password)?
        {
            return Ok(Access::PasswordRejected);
        }
        if !cached(sudo)? {
            return if password.is_none() {
                Ok(Access::PasswordNeeded)
            } else {
                Err(Error::msg(
                    "sudo accepted the password but does not remember it. \
                     Start the flasher as root instead.",
                ))
            };
        }
        let mut command = Command::new(sudo);
        command.arg("-n").arg("--").arg(program);
        command
    };
    let mut child = command
        .arg(helper::FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::io("Cannot start the write helper", e))?;
    let input = child.stdin.take().expect("stdin is piped");
    let output = child.stdout.take().expect("stdout is piped");
    let process = Process { child, _copy: copy };
    Helper::attach(input, BufReader::new(output), process).map(Access::Granted)
}

/// The program to run as root. An AppImage is mounted for its user only, so
/// root needs a copy.
fn program() -> Result<(PathBuf, Option<tempfile::TempDir>)> {
    let what = "Cannot prepare the write helper";
    let program = std::env::current_exe().map_err(|e| Error::io(what, e))?;
    if std::env::var_os("APPIMAGE").is_none() {
        return Ok((program, None));
    }
    let dir = tempfile::Builder::new()
        .prefix("banana-flasher-helper_")
        .tempdir()
        .map_err(|e| Error::io(what, e))?;
    let copy = dir.path().join("BananaLinuxFlasher");
    std::fs::copy(program, &copy).map_err(|e| Error::io(what, e))?;
    Ok((copy, Some(dir)))
}

fn cached(sudo: &Path) -> Result<bool> {
    Command::new(sudo)
        .args(["-n", "-v"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .map_err(|e| Error::io("Cannot run sudo", e))
}

fn validate(sudo: &Path, password: &str) -> Result<bool> {
    let failed = |e| Error::io("Cannot run sudo", e);
    let mut child = Command::new(sudo)
        .args(["-S", "-p", "", "-v"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    // Closing the input afterwards makes sudo give up instead of asking again.
    // A failed write means that sudo has ended; its status tells the result.
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(format!("{password}\n").as_bytes());
    }
    child.wait().map(|status| status.success()).map_err(failed)
}

const ENDING_SIGNALS: [i32; 4] = [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM];

fn ignore_signals() {
    for signal in ENDING_SIGNALS {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
}

pub fn helper_main(_: impl Iterator<Item = OsString>) -> ExitCode {
    // Ending at once would leave a half-written card that looks usable. When
    // the GUI ends, its pipe closes, which cancels and clears the card.
    ignore_signals();
    let done = helper::serve(BufReader::new(std::io::stdin()), std::io::stdout(), &helper::System);
    if done { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in for sudo that accepts one password.
    fn fake_sudo(dir: &Path) -> PathBuf {
        let path = dir.join("sudo");
        let script = "#!/bin/sh\n[ \"$*\" = '-S -p  -v' ] || exit 9\n\
                      while read -r line; do [ \"$line\" = 'pa ss' ] && exit 0; done\nexit 1\n";
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn signals_do_not_end_the_helper() {
        ignore_signals();
        for signal in ENDING_SIGNALS {
            // SAFETY: ends the test run unless the signal is ignored.
            unsafe {
                libc::raise(signal);
                libc::signal(signal, libc::SIG_DFL);
            }
        }
    }

    #[test]
    fn password_is_passed_on_and_a_wrong_one_does_not_hang() {
        let dir = tempfile::tempdir().unwrap();
        let sudo = fake_sudo(dir.path());
        assert!(validate(&sudo, "pa ss").unwrap());
        assert!(!validate(&sudo, "wrong").unwrap());
        assert!(validate(&dir.path().join("missing"), "x").is_err());
    }
}
