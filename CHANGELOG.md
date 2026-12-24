# Changelog

## 2.0.3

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
