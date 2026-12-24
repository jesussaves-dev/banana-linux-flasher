# Rust implementation: evaluation, design and qualification

Status: **development, not qualified, not released.** The Python program
(`flash_banana.py`) remains the released version. It stays in the repository,
with its tests, release workflow and history, until every item under
[Qualification](#qualification) is done.

The Rust version is for Linux and Windows. macOS is left for a later version;
until then, Mac users run the Python program from source. Commit `98a8a27` has
the last macOS code. It wrote and verified a RAM disk in CI, but was never used
with a card, and its window was never seen.

## Why

The rewrite is justified by the privileged path, not by antivirus results.
These are weaknesses of the Python version (2.0.3):

| Area | Python 2.0.3 | Rust |
| --- | --- | --- |
| After writing | Card is not read back | Whole image is read back and compared |
| Image check on Windows | Hash checked before elevation, not after | The elevated helper hashes what it reads |
| Talking to the elevated process (Windows) | Request and status files the user can write | Named pipe, checked process ID, one request |
| Drive check on Linux | In the unprivileged process, before `sudo` commands | In the elevated helper, before and after opening the drive |
| Failed lookups | Some are ignored (Linux mounts, Windows boot partition) | No drive is offered, or all are protected |
| Tools run as administrator | `diskpart`, `dd`, `umount` and others | None; system calls only |
| No published checksum | Warns and continues | Refuses |

Costs: about 6,700 lines instead of one Python file, and a larger dependency
tree for the window and TLS.

### Compared with the Python version

Measured on one Linux x64 computer. The Windows sizes are from the published
file and from CI; start and memory were not compared there.

| | Python | Rust |
| --- | --- | --- |
| Windows `.exe` | 12.4 MB (2.0.2) | 8.6 MB |
| Linux AppImage | 14.9 MB (2.0.2) | 5.3 MB |
| Time until the window is shown | 320–330 ms (2.0.2) | 45–60 ms |
| Memory (PSS) | 48 MB (2.0.2) | 17 MB |
| Write a 1 GiB image | 3.6 s (2.0.3) | 2.9 s |
| Check, write and read back | 4.0 s, without read-back (2.0.3) | 6.9 s |

The last two rows were written to a file in memory, so they show the cost of the
program and not the speed of a card. On a real card, reading back adds the time
the card needs to read the whole image.

The rewrite is not a way around antivirus detection. An unsigned new program
may be reported as well. See [Antivirus reports](#antivirus-reports).

## Design

One executable. The window runs as the normal user. To flash, it starts itself
again as a helper with administrator rights, which has no window, no network
access and no options besides one request.

```
window (user)                         helper (administrator)
download, check SHA-256
                 -- request: drive, image, SHA-256 -->
                                      list drives, compare every property
                                      hash and unpack the image, size check
                                      list and compare again
                                      unmount/lock, open exclusively, check again
                                      write, first block last
                                      read back and compare
                 <-- progress, result --
```

Rules the helper follows:

- **Drive.** Path, size, model, serial number, bus and, where the system has
  one, the connection sequence number must all be unchanged. A drive of the
  running system, or one whose use cannot be determined, is refused.
- **Image.** The file is hashed, then unpacked into a list of block hashes. That
  second read is hashed too and must match. Each block is compared with the list
  before it is written, so a file replaced in between fails.
- **Failure.** The first block is written last and wiped after an error, so an
  interrupted card does not look bootable. Only a completed read-back is
  reported as success.
- **Cancel.** The helper stops if the window closes, the pipe breaks or anything
  more is sent.

Source files, all in `rust/src/`:

| File | Content | Privileged |
| --- | --- | --- |
| `device.rs`, `image.rs`, `engine.rs`, `helper.rs`, `protocol.rs` | Checks, writing, verification | yes |
| `platform/` | Drive listing and opening per system | yes |
| `elevate/` | `sudo` with a pipe, or UAC with a named pipe | both sides |
| `net.rs`, `release.rs`, `worker.rs`, `gui/` | Downloads and window | no |

The helper is the same file as the window program, so the unused window code is
present in the elevated process. A second executable would avoid that, but
users would no longer download a single file. The privileged part builds and is
tested alone with `--no-default-features`.

### Which drives are protected

- **Linux:** disks behind `/`, mounts outside `/media` and `/run/media`, swap,
  LVM, LUKS, RAID, btrfs members, ZFS members and loop devices. If the disk of a
  mount cannot be found, all disks are protected, removable ones included.
  An imported ZFS pool counts as in use even if none of it is mounted.
- **Windows:** disks of the running and boot volume, volumes on several disks,
  storage pools, dynamic disks and volumes mounted in a folder. An internal disk
  is offered only if it is online and its partition table is readable and empty.
  A removable drive that is offline is refused.

An unprotected drive that is not removable needs an extra confirmation.

### Window

The window is drawn by the processor (`gui/raster.rs`) and handed to the system
as a finished picture. It needs no OpenGL and no graphics driver. On Linux the
picture matched the earlier OpenGL version, with less than half the memory.

## Independent review

Three reviewers examined the destructive operations by reading the source. None
of them used real hardware.

| Finding | Severity | Resolution |
| --- | --- | --- |
| The manifest was built from a second read of the image that was not compared with the hash (Linux) | High | Both come from checked reads; test added |
| Linux: a disk in use through a loop device was offered | High | Traced to the disk; unknown backing protects everything; tests added |
| Windows: a disk without a visible volume counted as unused | Medium | Partition table and offline state are checked; tests added |
| Windows: a USB disk mounted in a folder was offered | Medium | Protected; test added |
| Linux: ZFS members on USB were offered if the pool could not be located | Medium | Members are read from udev; otherwise everything is protected; tests added |
| Linux: `/boot` behind an idle automount was not seen | Medium | It is mounted first; if that fails, everything is protected; test added |
| Linux: volumes were unmounted before the drive was compared again | Low | One listing decides both; compared again after opening |
| Closing the window twice during cleanup leaves the downloaded image in the temporary folder | Low | Accepted, see limitations |

Two further reviews, also by reading the source, covered these fixes and the
later changes. They found:

| Finding | Severity | Resolution |
| --- | --- | --- |
| A shape to the right of the window ended the program | High | Fixed; test added |
| Linux: disks of an imported ZFS pool without mounts were offered | Low | Protected; tests added |
| Windows: a removable drive set offline was accepted | Low | Refused |
| Linux: a signal could end the helper before it cleaned up | Low | The helper ignores it and stops through its pipe |
| Windows: a library next to the program could be loaded | Low | Only the system folder is searched |
| Windows: progress stood still while the window was moved | Low | Fixed; not tested on Windows |

## Dependencies and licenses

`cargo-deny` checks advisories, licenses and sources (`rust/deny.toml`) and
passes. All third-party code is under permissive licenses; crates that also
offer GPL or LGPL are used under their other license. The window uses `egui`,
`winit` and `softbuffer`, downloads use `ureq` and `rustls`. The privileged part
needs 45 packages on Linux and 43 on Windows, including those used only for
building.

- `scripts/rust_notices.sh` writes `THIRD-PARTY-NOTICES.txt`, which has to be
  shipped with the program.
- `ring` contains assembled object files for Windows. They are pinned by
  `Cargo.lock` but not built from source.
- The project is under GPL-3.0-or-later (`LICENSE`), which permits combining it
  with these dependencies. The fonts keep their own licenses, see `docs/fonts/`.
- Where the artwork (`docs/banana.png`, `docs/banana-sprite.png`, the icon) was
  made is not recorded. The owner has to confirm that it may be licensed too.

## Building

```bash
scripts/build_rust.sh                 # dist-rust/BananaLinuxFlasher and notices
APP_DIR=$PWD/dist-rust scripts/build_appimage.sh 3.0.0-dev.1 $PWD/dist-rust
```

`rust/rust-toolchain.toml` pins the compiler and `Cargo.lock` every package.
Source paths and timestamps are kept out of the result. On Linux, two builds in
different folders with separate package caches were identical, and so were two
AppImages made from them. This has not been shown for Windows.

Tests, in `rust/`:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Two tests that erase a loop device or virtual disk, and one that uses the
network, are ignored unless requested. `.github/workflows/rust.yml` runs
everything on both systems, opens the window, compares two Linux builds,
scans the Windows program with Microsoft Defender and uploads files named
`*-unqualified`. It publishes nothing.

## Releasing

Releases still come from the Python `release.yml`. After qualification:

1. Set the version in `rust/Cargo.toml` and add the `CHANGELOG.md` entry.
2. Change `release.yml` to use the jobs of `rust.yml`, keep the comparison of
   tag, version and changelog, and add the notices to `SHA256SUMS` and the
   release.
3. Push the tag. The workflow creates a draft only.
4. Compare the draft files with a local build, scan them, then publish by hand.
5. Remove the Python program in a separate commit after that release.

## Qualification

Done with a real card:

- [x] Linux, USB reader (Genesys 05e3:0748), 16 GB card, build `5fbf0936…`: the
      BananaOS 0.8.1 image for the RG DS Plus was written and verified in 53
      seconds, started with the `sudo` password, and the card boots on the
      handheld

Done without a real card, on one Linux x64 computer and on GitHub's virtual
machines:

- [x] Unit tests on Linux and Windows
- [x] Flash and read back a loop device (Linux) and a virtual disk (Windows)
- [x] The window opens on both systems, on Windows without a graphics driver
- [x] Advisory, license and source check
- [x] Reproducible Linux build and AppImage
- [x] Independent review of the destructive operations and of the fixes
- [x] License chosen

Open. Each item blocks a release:

- [ ] Flash and boot a real card on Windows 10 and Windows 11 with a USB reader,
      and on Windows and Linux with a built-in one
- [ ] Remove the card while writing and while verifying; cancel; close the window
- [ ] Write-protected, full-size counterfeit and too small cards
- [ ] Exchange the card between selection and confirmation
- [ ] UAC accepted and refused; `sudo` with a wrong and a missing password, and
      from the AppImage
- [ ] The system disk is protected on real computers with LVM, LUKS, btrfs, ZFS,
      BitLocker, Storage Spaces and a USB startup disk
- [ ] The window works over Remote Desktop and on scaled Windows monitors
- [ ] Origin of the artwork confirmed by the owner
- [ ] Antivirus results of the final files recorded and reported to the vendors

## Known limitations

- A card replaced in the same reader by one of the same size may not be noticed
  on Windows if the reader reports its own name instead of the card's.
- The text field may keep the `sudo` password in memory until the program ends.
- On small screens Windows may place the lower edge of the window behind the task
  bar. The window can be moved, and its content scrolls.
- Closing the window a second time during cleanup ends the program at once; the
  downloaded image may stay in the temporary folder.
- TLS uses `ring`, which has no post-quantum key exchange. The downloads are
  public, so this affects no secret.

## Antivirus reports

The investigation of the Python executables continues separately and its evidence
is kept unchanged. Results so far:

| File | SHA-256 | Reported as |
| --- | --- | --- |
| 2.0.2 `.exe` | `feab79cace31c5a3904e03080e9bbf358a4ac2891d18e76758f845bb58d20816` | Microsoft: Trojan:Win32/Wacatac.B!ml; Bitdefender: Gen:Variant.Yogi.152421 |
| 2.0.3 candidate `.exe` | `33ca563e664a7510f395733e8bee5673d2d008b6c45bfb28e6c5d1d76a44eb5d` | Bitdefender: Gen:Variant.Yogi.152421 |

The prepared reports to
[Microsoft](https://www.microsoft.com/en-us/wdsi/filesubmission) and
[Bitdefender](https://www.bitdefender.com/consumer/support/answer/29358/) have
not been sent; that needs the owner.

CI scans every Rust `.exe` with Microsoft Defender, current signatures and cloud
lookup, after checking that a test file is detected. It reported nothing so far.
This says nothing about other scanners or later signatures, and no Rust file has
been sent to VirusTotal or a vendor. The program is not packed, obfuscated or
changed in any way to influence scanners. Code signing is the lasting
improvement for both versions.
