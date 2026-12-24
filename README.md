# 🍌 BananaLinux Flasher

[![Rust](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/rust.yml/badge.svg)](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/rust.yml)
[![Tests](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/tests.yml/badge.svg)](https://github.com/jesussaves-dev/banana-linux-flasher/actions/workflows/tests.yml)

A small desktop app for Windows and Linux that puts
[BananaLinux](https://github.com/Bananalinux/BananaLinux) or
[Banana-Pocket](https://github.com/jesussaves-dev/Banana-Pocket) on a microSD
card for the **Anbernic RG DS**, **Anbernic RG DS Plus** and **Retroid Pocket
Classic**.

It downloads the newest release from GitHub, checks it, writes it to the card
and reads the card back to make sure everything arrived.

![BananaLinux Flasher](docs/screenshot.png)

## Download

Get the file for your system from the
[latest release](https://github.com/jesussaves-dev/banana-linux-flasher/releases/latest).
There is nothing to install.

### Windows

Download **`BananaLinuxFlasher.exe`** and double-click it. Don't start it as
Administrator; Windows asks for permission when you start a flash.

> **Version 3 has not been tested with a real card on Windows yet**, only with a
> virtual disk. If you try it, please
> [tell us how it went](https://github.com/jesussaves-dev/banana-linux-flasher/issues).

The program is not code-signed, so SmartScreen may show a notice. Compare your
download (`Get-FileHash BananaLinuxFlasher.exe`) with `SHA256SUMS` in the
release, then choose **More info → Run anyway**. If your antivirus reports the
file, please don't override it: open an issue with the exact detection name.

### Linux

Download **`BananaLinuxFlasher-<version>-x86_64.AppImage`**, then:

```bash
chmod +x BananaLinuxFlasher-*-x86_64.AppImage
./BananaLinuxFlasher-*-x86_64.AppImage
```

It needs a 64-bit PC, a desktop session, `sudo` and glibc 2.39 or newer (for
example Ubuntu 24.04). The app asks for your `sudo` password when you start a
flash.

### macOS

There is no macOS version of 3.0 yet. Run the older
[Python version](#python-version) from source.

## Use

1. Choose your handheld.
2. Insert the microSD card, press **Refresh** and select the card. Check its
   size.
3. Press **Download & Flash** and confirm. **Everything on the card is erased.**
4. Wait until the app says that it is finished, then remove the card.

## Safety

- Drives your system is using are refused. If the app cannot tell whether a drive
  is in use, it refuses that one too.
- A drive that is not removable needs an extra confirmation.
- The drive is checked again right before it is erased. If it changed, nothing
  is written.
- An image is written only if it matches the checksum published with it.
- After writing, the whole image is read back and compared.
- If a flash is cancelled or fails, the card is left unbootable. Flash it again.

## Troubleshooting

| Problem | What to do |
| --- | --- |
| The card is not listed | Re-insert it and press **Refresh**. Close programs that use the card, and unmount it if it is mounted outside `/media` or `/run/media`. |
| No release is found or the download fails | GitHub may be unreachable or limiting requests. Wait a few minutes and try again. |
| Windows asks to format the card | Choose **Cancel**. Windows cannot read the Linux partitions, which is normal. |
| Windows: you declined the permission prompt | Press **Download & Flash** again and choose **Yes**. |
| Linux: *Permission denied* when starting | Run the `chmod +x` command above. |
| Linux: the AppImage fails with a FUSE error | Start it with `--appimage-extract-and-run`. |
| Linux: `sudo` rejects your password | Your account may not be allowed to use `sudo`. |
| The window is too small or too large | Set the `BANANA_UI_SCALE` environment variable, for example to `1.5`. |

## Building

You need `rustup`, a C compiler and `jq`. On Windows, use Git Bash.

```bash
scripts/build_rust.sh        # writes dist-rust/BananaLinuxFlasher
cd rust && cargo test
```

[docs/rust-rewrite.md](docs/rust-rewrite.md) describes the design, the AppImage
build, what has been tested and how releases are made. Changes are listed in
[CHANGELOG.md](CHANGELOG.md).

## Python version

The Python version came before 3.0 and runs from source on macOS, Linux and
Windows. It does not read the card back after writing. It needs Python 3.9 or
newer with Tkinter and no other packages:

| System | Installing Tkinter |
| --- | --- |
| macOS (Homebrew) | `brew install python-tk` |
| Debian / Ubuntu | `sudo apt install python3-tk` |
| Fedora | `sudo dnf install python3-tkinter` |
| Arch / Manjaro | `sudo pacman -S tk` |
| Windows | Included with [python.org](https://www.python.org/downloads/) builds |

```bash
git clone https://github.com/jesussaves-dev/banana-linux-flasher.git
cd banana-linux-flasher
python3 flash_banana.py
python3 -m unittest discover -s tests    # tests
```

## License

Copyright (C) 2026 the BananaLinux Flasher authors

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. It comes without any warranty. See [LICENSE](LICENSE).

The fonts in `docs/fonts/` keep their own licenses, which are next to them.

This tool is unaffiliated with Anbernic and Retroid.

## Support

If you'd like to support the project, you can buy me a coffee on Ko-fi:

**[https://ko-fi.com/jesussavesai](https://ko-fi.com/jesussavesai)**

And honestly -- paid or free, it all means a lot to me. A donation, a star, a bug report, or just using what I make: thank you. ❤️
