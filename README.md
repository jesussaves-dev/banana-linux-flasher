# 🍌 BananaLinux Flasher

[![Build Windows Executable](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/build-exe.yml/badge.svg)](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/build-exe.yml)
[![Build Linux AppImage](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/build-appimage.yml/badge.svg)](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/build-appimage.yml)
[![Tests](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/tests.yml/badge.svg)](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/tests.yml)

A small, dependency-free, cross-platform desktop app for flashing
[BananaLinux](https://github.com/Bananalinux/BananaLinux) and [Banana-Pocket](https://github.com/jesussaves-dev/Banana-Pocket) to a microSD card for the
**Anbernic RG DS**, **Anbernic RG DS Plus**, and **Retroid Pocket Classic**.

It downloads the newest release straight from GitHub, safely wipes the card's
partition table, and streams the decompressed disk image directly to the raw
device. No BalenaEtcher, no Rufus, no extra tooling.

![BananaLinux Flasher](docs/screenshot.png)

---

## ⬇️ Download for Windows (recommended)

**No Python required.** Grab the standalone `BananaLinuxFlasher.exe` from the
[latest GitHub Release](https://github.com/jesussaves-dev/banana-linux-flasher/releases/latest):

1. Open the **Assets** section and download **`BananaLinuxFlasher.exe`**.
2. Double-click it to run — **you do not need to run the whole app as
   Administrator.** The GUI runs as a normal user and only asks for elevation
   (a UAC prompt) at the moment you start a flash.
3. Pick your handheld, insert the microSD card, press **Refresh**, select the
   card, and press **Download & Flash**. Approve the UAC prompt when it
   appears.

The `.exe` is a single self-contained file — Tkinter, the networking stack and
the icon are all bundled, so there is nothing else to install. It is built for
you by [GitHub Actions](.github/workflows/build-exe.yml) on every `v*` tag.

> Windows may show a SmartScreen notice for this unsigned community build.
> Choose **More info → Run anyway**.
>
> **Antivirus warnings:** several engines, including Microsoft Defender
> (`Trojan:Win32/Wacatac.B!ml`), report the 2.0.2 executable. Our own check
> found no sign of tampering (see [CHANGELOG.md](CHANGELOG.md)), but the
> executable is not code-signed and may still be reported. Compare your
> download (`Get-FileHash BananaLinuxFlasher.exe`) with the release's
> `SHA256SUMS`. If your antivirus reports it, please don't override it: run
> from source (below) and open an issue with the exact detection name.

## ⬇️ Download for Linux (AppImage)

**No Python required.** Grab `BananaLinuxFlasher-<version>-x86_64.AppImage`
from the [latest GitHub Release](https://github.com/jesussaves-dev/banana-linux-flasher/releases/latest):

```bash
chmod +x BananaLinuxFlasher-*-x86_64.AppImage
./BananaLinuxFlasher-*-x86_64.AppImage
```

1. Open the **Assets** section and download the
   **`BananaLinuxFlasher-<version>-x86_64.AppImage`**, then run the two commands
   above (or right-click the file → **Properties → Permissions → Allow executing
   as a program** in your file manager, then double-click it).
2. Pick your handheld, insert the microSD card, press **Refresh**, and select
   the card.
3. Press **Download & Flash**, type your `sudo` password in the app's dialog,
   and confirm the warning.

The app asks for your `sudo` password in its own dialog when you start a flash
(raw device access needs root) and caches it for the duration of the run. It
relies on the standard tools `sudo`, `dd`, `lsblk`, `wipefs` and `findmnt`,
which are present on virtually every desktop distro. It is built by
[GitHub Actions](.github/workflows/build-appimage.yml) on every `v*` tag.

> A graphical desktop session is required (it's a Tk GUI). On a headless
> machine, run from source instead. macOS users: run from source (see below);
> no pre-built macOS binary is published.

---

## Features

**Polished Tkinter GUI**

* Dark header slab with a banana-amber accent and a single, cohesive colour theme
  shared by every control.
* Three numbered steps — *Choose your handheld → Select the target drive →
  Wipe and flash* — laid out as clean bordered cards.
* Platform-aware typography (picks SF Pro / Segoe UI / Inter / DejaVu Sans, and a
  matching monospace font for the log).
* Determinate progress bar that turns **green** on completion, plus an
  indeterminate sweep when the image size is unknown.
* Live status headline, a detail line showing bytes written, throughput and ETA.
* Built-in dark **activity log** with a matching scrollbar.
* Buttons and inputs disable themselves while a flash is running so you cannot
  start two operations at once.

**Dynamic GitHub release integration**

* Resolves the latest release and the correct asset for the selected model:
  * `banana-rgds-plus.img.gz` → Anbernic RG DS Plus ([Bananalinux/BananaLinux](https://github.com/Bananalinux/BananaLinux))
  * `banana-rgds.img.gz` → Anbernic RG DS ([Bananalinux/BananaLinux](https://github.com/Bananalinux/BananaLinux))
  * `banana-retroid-pocket-classic.img.gz` → Retroid Pocket Classic ([jesussaves-dev/Banana-Pocket](https://github.com/jesussaves-dev/Banana-Pocket))
* Queries `…/releases/latest` first, then falls back to the release list
  (newest non-draft first) so it keeps working for **pre-release-only** repos —
  which is currently the case for upstream Banana repos.
* Shows the resolved asset, release tag and download size before you commit.
* Streams the download with a progress bar and truncation detection.

**Safety first**

* Enumerates only physical drives and **never** offers the disk the OS boots
  from (Linux: root disk + any mounted disk; macOS: the startup disk and
  non-removable internal disks; Windows: the `%SystemDrive%` disk and the boot
  partition's disk). Protected devices are labelled and refused.
* Optional **SHA-256 verification** against the release's `SHA256SUMS-*.txt`.
  On mismatch the card is left untouched.
* A destructive-action confirmation dialog before anything is written.

**Per-platform wiping**

| Platform | Wipe step |
| --- | --- |
| Linux | `sudo wipefs -a <device>` + zero the first 10 MB with `dd` + `sync` |
| Windows | `diskpart` script (`select disk N` / `attributes disk clear readonly` / `clean`) |
| macOS | `diskutil unmountDisk force` + `eraseDisk` |

**Direct streaming flasher**

The `.img.gz` is decompressed on the fly and piped straight to the raw block
device — nothing is ever written to an intermediate uncompressed file:

* **Linux** — pipes into `sudo dd of=/dev/sdX bs=4M conv=fsync`
* **macOS** — pipes into `sudo dd of=/dev/rdiskX bs=4m conv=fsync`, then ejects
* **Windows** — writes chunks to `\\.\PhysicalDriveN` via `CreateFileW` /
  `WriteFile` / `FlushFileBuffers`, retrying transient failures at the exact
  byte offset. Before writing it enumerates every volume on the target disk
  (`FindFirstVolumeW` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`), locks and
  force-dismounts each one (`FSCTL_LOCK_VOLUME` / `FSCTL_DISMOUNT_VOLUME`), and
  holds those locks until the flash finishes. Automatic volume mounting
  (`mountvol /N`) and the Shell Hardware Detection service are also paused for
  the duration and restored afterwards, so Windows cannot grab the freshly
  written Linux partitions mid-flash. The whole write runs in an **elevated
  helper process** (see below) rather than requiring the GUI to be an
  Administrator.

---

## Running from source (developers)

> Most users should use the **pre-built Windows executable** at the top of this
> page. The following instructions are for development and for Linux/macOS use.

### Requirements

* **Python 3.9 or newer** with **Tkinter** (ships with the official installers on
  Windows and macOS).
* **Elevated rights** for the wipe + write steps:
  * Linux / macOS — your `sudo` password (prompted once, then cached and kept
    alive for the duration of the flash)
  * Windows — Administrator (the app offers to relaunch itself elevated)
* An internet connection to reach the GitHub API.
* No third-party Python packages. Only the standard library is used.

#### Installing Tkinter

| Platform | Command |
| --- | --- |
| Debian / Ubuntu | `sudo apt install python3-tk` |
| Fedora | `sudo dnf install python3-tkinter` |
| Arch / Manjaro | `sudo pacman -S tk` |
| macOS (Homebrew Python) | `brew install python-tk` |
| Windows | Included with [python.org](https://www.python.org/downloads/) builds |

### Setup and running

```bash
git clone https://github.com/jesussaves-dev/banana-linux-flasher.git
cd banana-linux-flasher
```

There is nothing to install beyond Python and Tkinter:

```bash
# Linux / macOS
python3 flash_banana.py

# Windows (run as Administrator, or accept the elevation prompt)
python flash_banana.py
```

Then:

1. Pick your handheld (RG DS Plus or RG DS).
2. Insert the microSD card, press **Refresh**, and select it.
3. Press **Download & Flash** and confirm the warning.

If you start the app as root/Administrator directly, the password prompt is
skipped.

---

## Testing (no Windows PC required)

The Windows flashing path can't run natively on Linux, but its logic is
covered by tests that replace the `kernel32` / `sc` / `mountvol`
boundary with in-memory fakes. This exercises the parts that actually break:
streaming offsets, short writes, retry-on-`ACCESS_DENIED`, and the
auto-mount guard's disable-then-always-restore contract.

```bash
python3 -m unittest discover -s tests -v
# or, if you have pytest:
python3 -m pytest tests -v
```

These run automatically on every push/PR via
[`.github/workflows/tests.yml`](.github/workflows/tests.yml).

> These tests validate the *logic*, not the real Win32 calls. The Windows build
> additionally flashes a virtual disk with the finished `.exe` and reads it back
> ([`tests/windows_vhd_flash.py`](tests/windows_vhd_flash.py)). Real card
> readers still need a real Windows machine with a spare card.

---

## Building the Windows executable

The standalone `BananaLinuxFlasher.exe` is produced from
[`BananaLinuxFlasher.spec`](BananaLinuxFlasher.spec) — a **one-file, no-console**
PyInstaller build that bundles Tkinter, the icon and the standard-library
networking modules.

Build it locally (on Windows) with:

```powershell
python -m pip install --require-hashes -r requirements-build.txt
pyinstaller --clean --noconfirm BananaLinuxFlasher.spec
```

The binary is written to `dist\BananaLinuxFlasher.exe`. CI builds it in
[`.github/workflows/build-exe.yml`](.github/workflows/build-exe.yml), additionally
compiling PyInstaller's bootloader from source, then starts the program, flashes a
virtual disk with it and scans it with Microsoft Defender.

Pushing a `v*` tag runs [`release.yml`](.github/workflows/release.yml): tests,
both builds, then a **draft** release with `SHA256SUMS`. A maintainer scans the
drafted files and publishes the release.

---

## Building the Linux AppImage

[`scripts/build_appimage.sh`](scripts/build_appimage.sh) builds the Linux binary
with PyInstaller, wraps it in an AppDir, and produces a portable AppImage with
[`appimagetool`](https://github.com/AppImage/appimagetool):

```bash
python3 -m pip install --require-hashes -r requirements-build.txt   # in a venv
./scripts/build_appimage.sh
```

The result is written to `dist/BananaLinuxFlasher-<version>-<arch>.AppImage`.
The same script is run by
[`.github/workflows/build-appimage.yml`](.github/workflows/build-appimage.yml)
on every `v*` tag. A pinned `appimagetool` is downloaded and checked against its
SHA-256, and the build uses `--appimage-extract-and-run`, so it works without
FUSE (containers and CI included).

---

## How it works

1. **Resolve** — the latest GitHub release is queried and the matching `.img.gz`
   for your model is selected.
2. **Download** — the image is streamed to a temporary folder with progress.
3. **Verify** — the SHA-256 checksum is compared against the published
   `SHA256SUMS` file (when available).
4. **Wipe** — the partition table and leading sectors are erased using the
   platform's native mechanism.
5. **Flash** — the gzip stream is decompressed and written directly to the raw
   device, with progress, throughput and ETA.
6. **Finish** — the drive is synced (and ejected on macOS) and a completion
   dialog appears. It is then safe to remove the card.

---

## On-demand elevation (Windows)

The GUI deliberately runs **unprivileged** — device enumeration and the image
download need no special rights, so there is no reason to run the whole app as
Administrator. Only the destructive step is elevated, and only when you ask for
it:

1. The unprivileged GUI downloads the image and verifies its checksum.
2. When you press **Download & Flash**, it writes a small JSON *request* (image
   path, target drive index, and the paths of the status/result files) into its
   private temp directory.
3. It checks `ctypes.windll.shell32.IsUserAnAdmin()`. If already elevated, the
   write runs in-process. Otherwise it launches
   `flash_banana.py --privileged-write <request>` through `ShellExecuteExW` with
   the `"runas"` verb, which shows the UAC prompt. Running from a PyInstaller
   build, the same `.exe` is relaunched in helper mode.
4. The **helper** (a GUI-less process) re-checks that it is elevated, looks at
   the real drive again, refuses protected/system disks, changed drives and
   unexpected targets, then performs the wipe +
   volume locking + raw write. It appends newline-delimited JSON events
   (`status`, `progress`, `log`, `done`) to the status file and writes a final
   `result.json`.
5. The GUI polls the status file on the background thread, relaying progress to
   the Tk progress bar and log, and waits on the helper's process handle. A
   dismissed UAC prompt, a helper failure, or Cancel are all surfaced cleanly.
   Cancel drops a `cancel` marker file the helper watches, so it stops after
   the current block and restores automount / Shell Hardware Detection.

The hand-off uses files inside a per-user temp directory rather than an
inherited pipe, which keeps the worker independent of the parent's stdio
(a windowed `.exe` has no console) and makes progress resilient to the parent
being busy. The worker also re-validates the target, so a tampered request
cannot be pointed at the system disk.

---

## Troubleshooting

| Symptom | Cause / fix |
| --- | --- |
| *"No published release with assets was found"* | GitHub was unreachable or rate-limited. Wait a minute and retry. |
| Card does not appear in the list | Re-seat the reader, press **Refresh**; some USB readers only expose a device once media is inserted. |
| *"Refusing to flash the system disk"* | The selected drive is the OS/boot disk or holds mounted volumes — pick a different device. |
| *"Checksum mismatch"* | The download is corrupt or was tampered with. Nothing was written to the card; retry the download. |
| Windows: *"Could not open \\.\PhysicalDriveN"* | Another program is using the card, or the app is not elevated. Close Explorer windows and retry as Administrator. |
| Windows: *"You need to format the disk"* pop-up, followed by *"Write to \\.\PhysicalDriveN failed (Windows error 5)"* | Windows auto-mounted the new Linux partitions mid-write. The flasher now pauses automatic mounting and Shell Hardware Detection while writing, and retries transient `ACCESS_DENIED` errors, so this should no longer abort a flash. If it still occurs, dismiss the pop-up (never click **Format**) and retry. |
| Windows: *"Administrator rights are required … UAC prompt was dismissed"* | You declined the elevation prompt. Press **Download & Flash** again and choose **Yes** on the UAC dialog. |
| Windows: *"Could not start the elevated helper"* | The UAC elevation failed (group policy, disabled UAC, or a locked-down account). Try running the app from an Administrator account. |
| Windows: SmartScreen blocks the `.exe` | The release is unsigned. Choose **More info → Run anyway**, or run from source. |
| Windows: Defender / antivirus deletes or quarantines the `.exe` | Don't override it. Run from source instead, and open an issue with the detection name, the file's SHA-256 and your Windows version. See *Antivirus warnings* above. |
| Windows: write fails with *Windows error 87* at the very end | Fixed: the final partial chunk is now padded to a whole sector, which raw disk writes require. |
| Linux: AppImage won't start (*"Permission denied"*) | Make it executable first: `chmod +x BananaLinuxFlasher-*.AppImage`. |
| Linux: AppImage fails to mount (*FUSE* / *"dlopen"* error) | Run it without FUSE: `./BananaLinuxFlasher-*.AppImage --appimage-extract-and-run`. |
| Linux: *"Required tool not found: wipefs"* | Install `util-linux` (`sudo apt install util-linux`, `sudo dnf install util-linux`, …); `dd` ships with coreutils. |
| Linux: *"sudo rejected the password"* | Your account lacks `sudo` rights, or the password was mistyped. If you cannot use `sudo`, launch the app from a root shell. |
| macOS: card is busy | The tool unmounts the disk automatically; close any app (Finder, Disk Utility) holding it and retry. |
| Progress bar behaves oddly on huge images | Uncompressed images larger than 4 GiB exceed the gzip trailer value, so the bar switches to an indeterminate sweep. |

---

## Notes

* Writing an image **permanently destroys** everything already on the card.
  Double-check the selected device.
* This tool is unaffiliated with Anbernic or Retroid. BananaLinux and BananaOS are
  separate community projects; upstream releases are currently published as pre-releases.
* Windows and macOS code paths are implemented against the documented system APIs
  but are best verified on the real OS before trusting them with a card.

---

## License

Copyright (C) 2026 the BananaLinux Flasher authors

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. It comes without any warranty. See [LICENSE](LICENSE).

The fonts in `docs/fonts/` keep their own licenses, which are next to them.

---

## Support

If you'd like to support the project, you can buy me a coffee on Ko-fi:

**[https://ko-fi.com/jesussavesai](https://ko-fi.com/jesussavesai)**

And honestly -- paid or free, it all means a lot to me. A donation, a star, a bug report, or just using what I make: thank you. ❤️
