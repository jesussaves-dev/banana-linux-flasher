//! Windows: storage control codes on drive and volume handles.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NO_MORE_FILES, ERROR_NOT_READY,
    ERROR_NOT_SUPPORTED, ERROR_SEM_TIMEOUT, ERROR_WRITE_PROTECT, GENERIC_READ, GENERIC_WRITE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeAta, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeNvme, BusTypeRAID, BusTypeSata,
    BusTypeScsi, BusTypeSd, BusTypeSpaces, BusTypeUsb, BusTypeVirtual,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW,
    FindNextVolumeW, FindVolumeClose,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
    IOCTL_DISK_IS_WRITABLE, IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::device::{self, Device};
use crate::engine::Target;
use crate::{Error, Result};

const DRIVE: &str = r"\\.\PhysicalDrive";
const MAX_DRIVES: u32 = 128;
/// Missing in windows-sys: CTL_CODE(IOCTL_VOLUME_BASE, 0, METHOD_BUFFERED, FILE_ANY_ACCESS).
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
/// Device type of disks in STORAGE_DEVICE_NUMBER.
const FILE_DEVICE_DISK: u32 = 7;
/// How often one write is repeated, half a second apart.
const WRITE_RETRIES: u32 = 8;

pub(crate) fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn from_wide(text: &[u16]) -> String {
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

/// An open file cannot be changed or replaced while this handle exists.
pub fn open_image(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

pub fn is_elevated() -> bool {
    let mut token = null_mut();
    // SAFETY: the pseudo handle is always valid; `token` receives a handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    // SAFETY: the call succeeded, so the handle is ours to close.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0;
    // SAFETY: the buffer is a TOKEN_ELEVATION of the size given.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

fn open(path: &str, access: u32) -> io::Result<File> {
    OpenOptions::new().access_mode(access).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(path)
}

/// Sends a control code and returns the bytes it answers with.
fn control(file: &File, code: u32, input: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = [0u64; 512]; // Aligned for every structure used here.
    let mut returned = 0;
    // SAFETY: both buffers are valid for the lengths given, and the handle is
    // synchronous, so nothing is written after the call returns.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            if input.is_empty() { null() } else { input.as_ptr().cast() },
            input.len() as u32,
            out.as_mut_ptr().cast(),
            size_of_val(&out) as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = out.iter().flat_map(|word| word.to_ne_bytes());
    Ok(bytes.take(returned as usize).collect())
}

fn is_code(err: &io::Error, codes: &[u32]) -> bool {
    err.raw_os_error().is_some_and(|code| codes.contains(&(code as u32)))
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

/// Drive numbers in a VOLUME_DISK_EXTENTS.
fn parse_extents(data: &[u8]) -> Option<BTreeSet<u32>> {
    let count = u32_at(data, 0)? as usize;
    (0..count).map(|i| u32_at(data, i.checked_mul(24)?.checked_add(8)?)).collect()
}

fn volume_disks(volume: &File) -> io::Result<BTreeSet<u32>> {
    let data = control(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[])?;
    parse_extents(&data).ok_or_else(|| io::Error::other("malformed volume extents"))
}

/// What a drive says about itself; the part of [`Device`] that is its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    size: u64,
    model: String,
    serial: String,
    bus: &'static str,
    removable: bool,
}

/// Interprets a STORAGE_DEVICE_DESCRIPTOR.
fn parse_descriptor(data: &[u8], size: u64) -> Option<Identity> {
    let text = |field: usize| {
        let offset = u32_at(data, field)? as usize;
        let tail = if offset == 0 { &[] } else { data.get(offset..).unwrap_or_default() };
        let end = tail.iter().position(|b| *b == 0).unwrap_or(tail.len());
        Some(String::from_utf8_lossy(&tail[..end]).trim().to_owned())
    };
    let bus = u32_at(data, 28)? as i32;
    #[allow(non_upper_case_globals)]
    let name = match bus {
        BusTypeUsb => "USB",
        BusTypeSd => "SD",
        BusTypeMmc => "eMMC",
        BusTypeNvme => "NVMe",
        BusTypeSata => "SATA",
        BusTypeAta => "ATA",
        BusTypeScsi => "SCSI",
        BusTypeRAID => "RAID",
        BusTypeSpaces => "Storage Spaces",
        BusTypeVirtual | BusTypeFileBackedVirtual => "virtual",
        _ => "other",
    };
    Some(Identity {
        size,
        model: format!("{} {}", text(12)?, text(16)?).trim().to_owned(),
        serial: text(24)?,
        bus: name,
        removable: data[10] != 0 || matches!(name, "USB" | "SD"),
    })
}

/// `None` for an empty card reader.
fn identify(drive: &File) -> io::Result<Option<Identity>> {
    let malformed = || io::Error::other("malformed drive information");
    // DISK_GEOMETRY_EX holds the size after a DISK_GEOMETRY of 24 bytes.
    let geometry = control(drive, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[])?;
    let size = geometry.get(24..32).ok_or_else(malformed)?;
    let size = u64::from_le_bytes(size.try_into().expect("8 bytes"));
    if size == 0 {
        return Ok(None);
    }
    // STORAGE_PROPERTY_QUERY: StorageDeviceProperty, PropertyStandardQuery.
    let descriptor = control(drive, IOCTL_STORAGE_QUERY_PROPERTY, &[0; 12])?;
    parse_descriptor(&descriptor, size).map(Some).ok_or_else(malformed)
}

/// Names of all volumes, without the trailing backslash that would open the
/// root directory instead of the volume.
fn volume_names() -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is valid for the length given.
    let find = unsafe { FindFirstVolumeW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if find == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let end = loop {
        names.push(from_wide(&buffer).trim_end_matches('\\').to_owned());
        // SAFETY: `find` is open and the buffer valid for the length given.
        if unsafe { FindNextVolumeW(find, buffer.as_mut_ptr(), buffer.len() as u32) } == 0 {
            break io::Error::last_os_error();
        }
    };
    // SAFETY: `find` is open and not used again.
    unsafe { FindVolumeClose(find) };
    if is_code(&end, &[ERROR_NO_MORE_FILES]) { Ok(names) } else { Err(end) }
}

/// The disks of a volume; empty for optical drives and empty card readers.
fn disks_of(name: &str) -> Result<BTreeSet<u32>> {
    /// The volume disappeared, or its reader is empty.
    const GONE: [u32; 4] = [2, 3, 1112, ERROR_NOT_READY];
    const NOT_ON_DISK: [u32; 2] = [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED];
    match open(name, 0).and_then(|volume| volume_disks(&volume)) {
        Ok(disks) => Ok(disks),
        Err(e) if is_code(&e, &GONE) || is_code(&e, &NOT_ON_DISK) => Ok(BTreeSet::new()),
        Err(e) => Err(Error::io(format!("Cannot determine the drive of {name}"), e)),
    }
}

/// Drives that hold Windows or the partition it boots from. Any doubt is an
/// error: a wrong answer would offer the system disk for erasing.
fn system_disks() -> Result<BTreeSet<u32>> {
    let failed =
        |e| Error::io("Cannot determine which drive Windows runs from, so no drive is offered", e);
    let locate = |path: &str| {
        let disks = open(path, 0).and_then(|v| volume_disks(&v)).map_err(failed)?;
        if disks.is_empty() { Err(failed(io::Error::other("no drive"))) } else { Ok(disks) }
    };

    let mut buffer = [0u16; 512];
    // SAFETY: the buffer is valid for the length given.
    let len = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    let windows = from_wide(&buffer);
    let letter = windows.get(..2).filter(|l| len != 0 && l.ends_with(':'));
    let letter = letter.ok_or_else(|| failed(io::Error::other("no drive letter")))?;
    let mut disks = locate(&format!(r"\\.\{letter}"))?;

    let mut buffer = [0u16; 512];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the strings are terminated and `size` is the buffer's length.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(r"SYSTEM\Setup").as_ptr(),
            wide("SystemPartition").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(failed(io::Error::from_raw_os_error(status as i32)));
    }
    disks.extend(locate(&format!(r"\\?\GLOBALROOT{}", from_wide(&buffer)))?);
    Ok(disks)
}

/// Why `number` must not be written, given the drives of every volume.
fn protection(
    number: u32,
    removable: bool,
    system: &BTreeSet<u32>,
    volumes: &BTreeMap<String, BTreeSet<u32>>,
) -> Option<String> {
    if system.contains(&number) {
        return Some("it holds the running system".into());
    }
    let mut own = volumes.values().filter(|disks| disks.contains(&number)).peekable();
    if own.peek().is_some() && !removable {
        return Some("it is an internal drive with existing volumes".into());
    }
    own.any(|disks| disks.len() > 1).then(|| "it is part of a volume on several drives".into())
}

fn volumes() -> Result<BTreeMap<String, BTreeSet<u32>>> {
    let names = volume_names().map_err(|e| Error::io("Cannot list the volumes", e))?;
    names.into_iter().map(|name| disks_of(&name).map(|disks| (name, disks))).collect()
}

pub fn list_devices() -> Result<Vec<Device>> {
    let system = system_disks()?;
    let volumes = volumes()?;
    let mut devices = Vec::new();
    for number in 0..MAX_DRIVES {
        let path = format!("{DRIVE}{number}");
        // A drive that cannot be examined is not offered.
        let Ok(Some(drive)) = open(&path, 0).and_then(|file| identify(&file)) else { continue };
        devices.push(Device {
            path,
            size: drive.size,
            model: drive.model,
            serial: drive.serial,
            bus: drive.bus.into(),
            removable: drive.removable,
            sequence: None,
            protected: protection(number, drive.removable, &system, &volumes),
        });
    }
    device::sort(&mut devices);
    Ok(devices)
}

fn drive_number(path: &str) -> Option<u32> {
    let number: u32 = path.strip_prefix(DRIVE)?.parse().ok()?;
    // Rejects spellings like "+3" and "03".
    (number < MAX_DRIVES && path == format!("{DRIVE}{number}")).then_some(number)
}

/// The volumes of one drive, locked and dismounted while this value exists.
struct Locks {
    number: u32,
    held: BTreeMap<String, File>,
}

impl Locks {
    /// Locks volumes that are not held yet.
    fn extend(&mut self) -> Result<()> {
        let names = volume_names().map_err(|e| Error::io("Cannot list the volumes", e))?;
        for name in names {
            if self.held.contains_key(&name) || !disks_of(&name)?.contains(&self.number) {
                continue;
            }
            let busy = |e| {
                Error::io(
                    format!(
                        "A volume on the card is in use and could not be locked ({name}). Close \
                         Explorer windows and programs that use the card, then try again"
                    ),
                    e,
                )
            };
            let volume = open(&name, GENERIC_READ | GENERIC_WRITE).map_err(busy)?;
            let mut tries = 20;
            while let Err(e) = control(&volume, FSCTL_LOCK_VOLUME, &[]) {
                tries -= 1;
                if tries == 0 {
                    return Err(busy(e));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            control(&volume, FSCTL_DISMOUNT_VOLUME, &[]).map_err(busy)?;
            self.held.insert(name, volume);
        }
        Ok(())
    }
}

pub struct Drive {
    // Declared first: the drive is closed before its volumes are unlocked.
    file: File,
    locks: Locks,
    capacity: u64,
}

pub fn open_drive(device: &Device) -> Result<Drive> {
    let number = drive_number(&device.path)
        .ok_or_else(|| Error::msg(format!("{} is not a drive.", device.path)))?;
    let failed = |e| Error::io(format!("Cannot open {} for writing", device.path), e);
    let file = open(&device.path, GENERIC_READ | GENERIC_WRITE).map_err(failed)?;

    let mut locks = Locks { number, held: BTreeMap::new() };
    locks.extend()?;

    // Everything below asks the handle that will be written to.
    let answer = control(&file, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[]).map_err(failed)?;
    let same_number =
        u32_at(&answer, 0) == Some(FILE_DEVICE_DISK) && u32_at(&answer, 4) == Some(number);
    let expected = |now: &Identity| {
        now.size == device.size
            && now.model == device.model
            && now.serial == device.serial
            && now.bus == device.bus
            && now.removable == device.removable
    };
    if !same_number || !identify(&file).map_err(failed)?.as_ref().is_some_and(expected) {
        return Err(Error::msg(format!(
            "{} is no longer the selected drive. Nothing was written.",
            device.path
        )));
    }
    if system_disks()?.contains(&number) {
        return Err(Error::msg("This drive holds the running system. Nothing was written."));
    }
    match control(&file, IOCTL_DISK_IS_WRITABLE, &[]) {
        Err(e) if is_code(&e, &[ERROR_WRITE_PROTECT]) => {
            return Err(Error::msg("The card is write-protected. Nothing was written."));
        }
        other => other.map_err(failed)?,
    };
    Ok(Drive { file, locks, capacity: device.size })
}

/// Performs one transfer completely, repeating it after errors that pass:
/// a volume that Windows mounted again (`relock` handles it) and timeouts.
/// "Not ready" is not among them, because it can mean that the card was
/// taken out.
fn transfer(
    len: usize,
    mut step: impl FnMut(usize) -> io::Result<usize>,
    mut relock: impl FnMut() -> io::Result<()>,
    pause: Duration,
) -> io::Result<()> {
    let mut done = 0;
    let mut retries = WRITE_RETRIES;
    while done < len {
        match step(done) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                done += n;
                retries = WRITE_RETRIES;
            }
            Err(e) if retries > 0 && is_code(&e, &[ERROR_ACCESS_DENIED, ERROR_SEM_TIMEOUT]) => {
                retries -= 1;
                if is_code(&e, &[ERROR_ACCESS_DENIED]) {
                    relock()?;
                }
                std::thread::sleep(pause);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Some drives have no cache and refuse to flush it.
fn flushed(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if is_code(&e, &[ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED]) => Ok(()),
        other => other,
    }
}

const PAUSE: Duration = Duration::from_millis(500);

impl Target for Drive {
    fn capacity(&self) -> u64 {
        self.capacity
    }
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        let (file, locks) = (&self.file, &mut self.locks);
        transfer(
            data.len(),
            |done| file.seek_write(&data[done..], offset + done as u64),
            || locks.extend().map_err(|e| io::Error::other(e.to_string())),
            PAUSE,
        )
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let file = &self.file;
        let len = buf.len();
        transfer(
            len,
            |done| match file.seek_read(&mut buf[done..], offset + done as u64)? {
                0 => Err(io::ErrorKind::UnexpectedEof.into()),
                n => Ok(n),
            },
            || Ok(()),
            PAUSE,
        )
    }
    fn sync(&mut self) -> io::Result<()> {
        flushed(self.file.sync_all())
    }
    /// Reads from a physical drive handle never pass through the file cache.
    fn drop_caches(&mut self) -> io::Result<()> {
        self.sync()
    }
    fn finish(&mut self) -> io::Result<()> {
        self.locks.held.clear();
        control(&self.file, IOCTL_DISK_UPDATE_PROPERTIES, &[]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(code: u32) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }

    fn set(numbers: &[u32]) -> BTreeSet<u32> {
        numbers.iter().copied().collect()
    }

    #[test]
    fn extents_name_every_disk_of_a_spanned_volume() {
        let mut data = vec![0; 8 + 48];
        data[0] = 2;
        data[8] = 1;
        data[8 + 24] = 4;
        assert_eq!(parse_extents(&data), Some(set(&[1, 4])));
        assert_eq!(parse_extents(&data[..30]), None);
        assert_eq!(parse_extents(&[]), None);
    }

    #[test]
    fn descriptor_is_parsed() {
        let mut data = vec![0; 40];
        data[10] = 1;
        data[12] = 40;
        data[16] = 46;
        data[28] = 7;
        data.extend(b"ACME \0Reader\0");
        let drive = parse_descriptor(&data, 5).unwrap();
        assert_eq!((drive.model.as_str(), drive.serial.as_str()), ("ACME Reader", ""));
        assert_eq!((drive.bus, drive.removable, drive.size), ("USB", true, 5));
        assert_eq!(parse_descriptor(&data[..20], 5), None);
    }

    #[test]
    fn system_spanned_and_internal_drives_are_protected() {
        let volumes = BTreeMap::from([
            ("c".to_owned(), set(&[0])),
            ("d".to_owned(), set(&[2])),
            ("span".to_owned(), set(&[3, 4])),
            ("card".to_owned(), set(&[5])),
        ]);
        let system = set(&[0, 1]);
        let reason = |n, removable| protection(n, removable, &system, &volumes);
        assert!(reason(0, false).unwrap().contains("system"));
        assert!(reason(1, true).unwrap().contains("system"));
        assert!(reason(2, false).unwrap().contains("internal"));
        assert!(reason(3, true).unwrap().contains("several"));
        assert!(reason(4, true).unwrap().contains("several"));
        assert_eq!(reason(5, true), None);
        assert_eq!(reason(6, false), None);
    }

    #[test]
    fn only_canonical_drive_paths_are_accepted() {
        assert_eq!(drive_number(r"\\.\PhysicalDrive3"), Some(3));
        for path in [
            r"\\.\PhysicalDrive",
            r"\\.\PhysicalDrive03",
            r"\\.\PhysicalDrive+3",
            r"\\.\PhysicalDrive999",
            r"\\.\C:",
            r"C:\PhysicalDrive3",
        ] {
            assert_eq!(drive_number(path), None, "{path}");
        }
    }

    #[test]
    fn short_writes_and_passing_errors_are_continued() {
        let mut log = Vec::new();
        let mut locked = 0;
        let mut denied = true;
        transfer(
            10,
            |done| {
                log.push(done);
                if done == 4 && std::mem::take(&mut denied) {
                    Err(code(ERROR_ACCESS_DENIED))
                } else {
                    Ok(4.min(10 - done))
                }
            },
            || {
                locked += 1;
                Ok(())
            },
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!((log, locked), (vec![0, 4, 4, 8], 1));
    }

    #[test]
    fn lasting_errors_end_the_write() {
        let count = |error: u32| {
            let mut calls = 0;
            let result = transfer(
                1,
                |_| {
                    calls += 1;
                    Err(code(error))
                },
                || Ok(()),
                Duration::ZERO,
            );
            assert_eq!(result.unwrap_err().raw_os_error(), Some(error as i32));
            calls
        };
        assert_eq!(count(ERROR_SEM_TIMEOUT), WRITE_RETRIES + 1);
        assert_eq!(count(ERROR_NOT_READY), 1);
        assert_eq!(count(1117), 1);
        assert!(transfer(1, |_| Ok(0), || Ok(()), Duration::ZERO).is_err());
        let relock_fails = || Err(io::Error::other("in use"));
        assert!(
            transfer(1, |_| Err(code(ERROR_ACCESS_DENIED)), relock_fails, Duration::ZERO).is_err()
        );
    }

    #[test]
    fn only_a_missing_cache_excuses_a_failed_flush() {
        assert!(flushed(Err(code(ERROR_INVALID_FUNCTION))).is_ok());
        assert!(flushed(Err(code(ERROR_NOT_SUPPORTED))).is_ok());
        assert!(flushed(Err(code(1117))).is_err());
    }

    /// CI only, elevated: `BANANA_TEST_DEVICE` names a disposable blank VHDX.
    #[test]
    #[ignore = "erases the drive named in BANANA_TEST_DEVICE"]
    fn flashes_a_virtual_disk() {
        use crate::image::{CHUNK, Image, hash, tests as image_tests};
        use crate::protocol::Control;

        let path = std::env::var("BANANA_TEST_DEVICE").expect("BANANA_TEST_DEVICE");
        let devices = list_devices().unwrap();
        assert!(devices.iter().any(|d| d.protected.as_ref().is_some_and(|r| r.contains("system"))));
        let device = devices.into_iter().find(|d| d.path == path).expect("listed");
        assert_eq!(device.bus, "virtual", "only virtual disks are accepted");
        assert_eq!(device.protected, None);

        let raw = image_tests::sample(5 * CHUNK + 1234);
        let packed = image_tests::gz(&raw);
        let file = image_tests::file(&packed);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Control::new(&cancel, &|_| {});
        let mut image = Image::open(&file).unwrap();
        let manifest = image.preflight(&hash(&packed), device.size, &ctl).unwrap();

        let mut other = device.clone();
        other.size += 512;
        assert!(open_drive(&other).is_err());
        let mut drive = open_drive(&device).unwrap();
        crate::engine::flash(&mut drive, &mut image, &manifest, &ctl).unwrap();
        let mut back = vec![0; raw.len().next_multiple_of(4096)];
        drive.read_at(0, &mut back).unwrap();
        assert!(back[..raw.len()] == raw);
        drive.finish().unwrap();
    }
}
