# Changelog

## 3.0.0

The flasher has been rewritten as a native program for Windows and Linux. It is
smaller, starts faster and checks the whole card after writing.

**Tested so far:** on Linux, a card for the RG DS Plus was written with a USB
card reader and started on the handheld. On Windows, the program has only been
tested with a virtual disk, **not yet with a real card**. If you use it on
Windows, please report how it went, with your Windows version and card reader.

New:

- The whole image is read back from the card and compared before success is
  reported.
- An interrupted card is left unbootable, so it cannot be mistaken for a good
  one.
- The checksum is checked again with administrator rights, right before writing.
  Images without a published checksum are refused.
- More drives are protected: disks used through LVM, LUKS, RAID, btrfs, ZFS,
  loop devices, Storage Spaces and dynamic disks. If the use of a drive cannot
  be determined, it is refused.
- No system tools such as `diskpart` or `dd` are started as administrator.
- The window needs no OpenGL and no graphics driver.
- The project is now licensed under GPL-3.0-or-later.

Good to know:

- Flashing includes the check of the card, so it can take longer than before.
- The Windows program is not code-signed. SmartScreen or an antivirus may warn
  about it. Microsoft Defender found nothing in it during the build; other
  scanners have not been checked.
- There is no macOS version of 3.0.0. On a Mac, run the Python version from
  source as before.

## 2.0.3 (not published)

These changes apply to the Python version, which can be run from source.

**Antivirus reports.** Several engines, including Microsoft Defender
(`Trojan:Win32/Wacatac.B!ml`), report the 2.0.2 Windows executable. We checked
it: the published file matches what CI built, the program inside it matches the
public source, and the bundled Python and Microsoft files are genuine and
signed. We found no sign of tampering. We cannot promise that no antivirus will
report 2.0.3, because the executable is still not code-signed.

Safety:

- Windows: the app no longer guesses which drive Windows runs from. If it
  cannot tell, it offers no drive at all. If the boot partition is on another
  drive, that drive is protected too when Windows reports it.
- Windows: the elevated helper checks the drive again right before erasing it.
- macOS: the startup disk is protected even when it is an external drive.
- A drive is preselected only when exactly one removable or USB drive is
  connected. Choosing an internal drive shows an extra warning.
- Windows: a card that does not confirm the final write is now reported as a
  failed flash instead of a success.

Changes:

- Windows: drives and settings are read directly from Windows. The app no
  longer starts PowerShell.
- Windows: system tools are started by their full path, so a file of the same
  name in the Downloads folder is never run as Administrator.
- RG DS and RG DS Plus images now come from `Bananalinux/BananaLinux`.
- The Python build tools and AppImage tools are pinned by hash. The Windows
  executable flashes a virtual disk and is scanned with Microsoft Defender
  before a release is drafted.
- Releases include a `SHA256SUMS` file.
