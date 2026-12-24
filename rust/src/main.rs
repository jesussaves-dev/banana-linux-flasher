#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use bananalinux_flasher::{APP_NAME, VERSION, elevate, gui, helper};

fn main() -> ExitCode {
    // Never load libraries from the download folder or the search path.
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader as loader;
        // SAFETY: no pointers are passed. It fails only for invalid flags.
        unsafe { loader::SetDefaultDllDirectories(loader::LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
    // The helper role is decided before anything of the GUI is initialized.
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        None => gui::run(),
        Some(arg) if arg == helper::FLAG => elevate::helper_main(args),
        Some(arg) if arg == "--version" => {
            println!("{APP_NAME} {VERSION}");
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("Usage: BananaLinuxFlasher [--version]");
            ExitCode::from(2)
        }
    }
}
