//! macOS: the I/O Registry for finding disks, `/dev/rdiskN` for writing.

use std::ffi::{CStr, c_char};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, FileTypeExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::Duration;

use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, ConcreteType,
};
use objc2_io_kit::{
    IOIteratorIsValid, IOIteratorNext, IOObjectConformsTo, IOObjectRelease,
    IORegistryEntryCreateCFProperty, IORegistryEntryGetParentIterator,
    IORegistryEntryGetRegistryEntryID, IORegistryEntrySearchCFProperty,
    IOServiceGetMatchingServices, IOServiceMatching, kIORegistryIterateParents,
    kIORegistryIterateRecursively,
};

use super::media::{Media, Mount, Snapshot};
use super::unix::{check, cstring, ioctl, ioctl_none};
use crate::device::Device;
use crate::engine::Target;
use crate::{Error, Result};

// <sys/disk.h>
const DKIOCEJECT: libc::c_ulong = 0x2000_6415;
const DKIOCSYNCHRONIZECACHE: libc::c_ulong = 0x2000_6416;
const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x4008_6419;
const DKIOCISWRITABLE: libc::c_ulong = 0x4004_641D;

/// An I/O Registry object, released on drop.
struct Object(libc::mach_port_t);

impl Drop for Object {
    fn drop(&mut self) {
        IOObjectRelease(self.0);
    }
}

/// `io_name_t`: a C string in a fixed array.
fn io_name(text: &str) -> [c_char; 128] {
    let mut name = [0; 128];
    for (to, from) in name.iter_mut().zip(text.bytes()) {
        *to = from as c_char;
    }
    name
}

fn kernel(code: libc::kern_return_t) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(io::Error::other(format!("I/O Kit error {code:#x}"))) }
}

impl Object {
    fn id(&self) -> io::Result<u64> {
        let mut id = 0;
        // SAFETY: the object is alive and `id` is valid for writing.
        kernel(unsafe { IORegistryEntryGetRegistryEntryID(self.0, &mut id) })?;
        Ok(id)
    }

    fn is_media(&self) -> bool {
        // SAFETY: the object is alive and the name terminated.
        unsafe { IOObjectConformsTo(self.0, &mut io_name("IOMedia")) }
    }

    fn property<T: ConcreteType>(&self, key: &str) -> Option<CFRetained<T>> {
        // SAFETY: the object is alive; the result's type is checked.
        unsafe { IORegistryEntryCreateCFProperty(self.0, Some(&CFString::from_str(key)), None, 0) }
            .and_then(|value| value.downcast().ok())
    }

    fn flag(&self, key: &str) -> Option<bool> {
        self.property::<CFBoolean>(key).map(|v| v.as_bool())
    }

    /// Finds a dictionary on this object or the nearest one above it.
    fn inherited(&self, key: &str) -> Option<CFRetained<CFDictionary>> {
        // SAFETY: the object is alive, the name terminated, the type checked.
        unsafe {
            IORegistryEntrySearchCFProperty(
                self.0,
                &mut io_name("IOService"),
                Some(&CFString::from_str(key)),
                None,
                kIORegistryIterateRecursively | kIORegistryIterateParents,
            )
        }
        .and_then(|value| value.downcast().ok())
    }

    /// Adds the IDs of all media this object is stored on.
    fn collect_parents(&self, found: &mut Vec<u64>) -> io::Result<()> {
        let mut iterator = 0;
        // SAFETY: the object is alive, the name terminated.
        kernel(unsafe {
            IORegistryEntryGetParentIterator(self.0, &mut io_name("IOService"), &mut iterator)
        })?;
        for parent in objects(Object(iterator))? {
            if parent.is_media() {
                let id = parent.id()?;
                if !found.contains(&id) {
                    found.push(id);
                }
            }
            parent.collect_parents(found)?;
        }
        Ok(())
    }

    fn media(&self) -> io::Result<Media> {
        let missing = |key| io::Error::other(format!("a disk does not report \"{key}\""));
        let protocol = self.inherited("Protocol Characteristics");
        let device = self.inherited("Device Characteristics");
        let bus = text(protocol.as_deref(), "Physical Interconnect");
        let location = text(protocol.as_deref(), "Physical Interconnect Location");
        let mut parents = Vec::new();
        self.collect_parents(&mut parents)?;
        Ok(Media {
            id: self.id()?,
            name: self
                .property::<CFString>("BSD Name")
                .ok_or_else(|| missing("BSD Name"))?
                .to_string(),
            whole: self.flag("Whole").ok_or_else(|| missing("Whole"))?,
            size: self
                .property::<CFNumber>("Size")
                .and_then(|n| n.as_i64())
                .and_then(|n| u64::try_from(n).ok())
                .ok_or_else(|| missing("Size"))?,
            removable: self.flag("Removable") == Some(true)
                || self.flag("Ejectable") == Some(true)
                || location == "External",
            image: bus == "Virtual Interface",
            model: format!(
                "{} {}",
                text(device.as_deref(), "Vendor Name"),
                text(device.as_deref(), "Product Name")
            )
            .trim()
            .to_owned(),
            serial: text(device.as_deref(), "Serial Number"),
            bus: if bus == "Secure Digital" { "SD".into() } else { bus },
            parents,
        })
    }
}

/// Reads a string from a dictionary; empty if there is none.
fn text(dictionary: Option<&CFDictionary>, key: &str) -> String {
    let key = CFString::from_str(key);
    dictionary
        .and_then(|d| {
            // SAFETY: I/O Registry dictionaries have CFString keys and
            // CoreFoundation values, which live as long as the dictionary.
            unsafe { d.value((&raw const *key).cast()).cast::<CFType>().as_ref() }
        })
        .and_then(|value| value.downcast_ref::<CFString>())
        .map(|value| value.to_string().trim().to_owned())
        .unwrap_or_default()
}

/// Everything an iterator yields; an error if the registry changed meanwhile.
fn objects(iterator: Object) -> io::Result<Vec<Object>> {
    let mut found = Vec::new();
    loop {
        match IOIteratorNext(iterator.0) {
            0 if IOIteratorIsValid(iterator.0) => return Ok(found),
            0 => return Err(io::Error::other("the drives changed while they were listed")),
            object => found.push(Object(object)),
        }
    }
}

fn read_media() -> io::Result<Vec<Media>> {
    let mut iterator = 0;
    // SAFETY: the class name is terminated; the dictionary is consumed by the
    // second call, which stores an iterator that is then ours.
    unsafe {
        let matching = IOServiceMatching(c"IOMedia".as_ptr())
            .ok_or_else(|| io::Error::other("cannot search for disks"))?;
        let matching = CFRetained::cast_unchecked::<CFDictionary>(matching);
        kernel(IOServiceGetMatchingServices(0, Some(matching), &mut iterator))?;
    }
    objects(Object(iterator))?.iter().map(Object::media).collect()
}

fn read_mounts() -> io::Result<Vec<Mount>> {
    // SAFETY: a null buffer asks for the number of mounts.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    check(count)?;
    // Room for mounts that appear between the calls.
    let room = count as usize + 16;
    let mut entries: Vec<libc::statfs> = Vec::with_capacity(room);
    let bytes = (room * size_of::<libc::statfs>()) as libc::c_int;
    // SAFETY: the buffer has room for `bytes` bytes.
    let count = unsafe { libc::getfsstat(entries.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    check(count)?;
    if count as usize >= room {
        return Err(io::Error::other("the mounted volumes changed while they were listed"));
    }
    // SAFETY: the kernel filled this many entries.
    unsafe { entries.set_len(count as usize) };
    Ok(entries
        .iter()
        .map(|entry| {
            // SAFETY: the kernel terminates both strings.
            let (source, point) = unsafe {
                (
                    CStr::from_ptr(entry.f_mntfromname.as_ptr()),
                    CStr::from_ptr(entry.f_mntonname.as_ptr()),
                )
            };
            Mount {
                source: source.to_string_lossy().into_owned(),
                point: PathBuf::from(std::ffi::OsStr::from_bytes(point.to_bytes())),
            }
        })
        .collect())
}

fn snapshot() -> Result<Snapshot> {
    // Disks appear and disappear while they are being listed.
    let media = patiently(4, read_media).map_err(|e| Error::io("Cannot list the drives", e))?;
    let mounts = read_mounts().map_err(|e| Error::io("Cannot list the mounted volumes", e))?;
    Ok(Snapshot { media, mounts })
}

fn patiently<T>(tries: u32, mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 1..tries {
        if let Ok(value) = step() {
            return Ok(value);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    step()
}

pub fn list_devices() -> Result<Vec<Device>> {
    snapshot()?.devices(false)
}

pub struct Drive {
    file: File,
    capacity: u64,
}

pub fn open_drive(device: &Device) -> Result<Drive> {
    let gone = || {
        Error::msg(format!("{} is no longer the selected drive. Nothing was written.", device.path))
    };
    let name = device
        .path
        .strip_prefix("/dev/disk")
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| Error::msg(format!("{} is not a drive.", device.path)))?;
    let id = device.sequence.ok_or_else(gone)?;

    for point in snapshot()?.mounts_on(id)? {
        let target = cstring(&point).map_err(|e| Error::io("Invalid mount point", e))?;
        // SAFETY: `target` is a valid C string.
        patiently(20, || check(unsafe { libc::unmount(target.as_ptr(), 0) })).map_err(|e| {
            Error::io(
                format!(
                    "Cannot unmount {}. Close programs that use the card. Nothing was written",
                    point.display()
                ),
                e,
            )
        })?;
    }

    let failed = |e| Error::io(format!("Cannot open {} for writing", device.path), e);
    // The kernel refuses to open a disk for writing while a volume on it is
    // mounted; O_EXLOCK also keeps others from opening it afterwards.
    let file = patiently(20, || {
        File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_EXLOCK | libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(format!("/dev/rdisk{name}"))
    })
    .map_err(failed)?;

    let (mut block, mut blocks, mut writable) = (0u32, 0u64, 0u32);
    // SAFETY: the argument types are those documented for these requests.
    unsafe {
        ioctl(&file, DKIOCGETBLOCKSIZE, &mut block).map_err(failed)?;
        ioctl(&file, DKIOCGETBLOCKCOUNT, &mut blocks).map_err(failed)?;
        ioctl(&file, DKIOCISWRITABLE, &mut writable).map_err(failed)?;
    }
    // The open disk keeps its name, so the registry now describes this handle.
    let now = snapshot()?.devices(true)?;
    let now = now.iter().find(|d| d.path == device.path).ok_or_else(gone)?;
    if !file.metadata().map_err(failed)?.file_type().is_char_device()
        || now.sequence != Some(id)
        || now.size != device.size
        || u64::from(block).checked_mul(blocks) != Some(device.size)
    {
        return Err(gone());
    }
    if let Some(reason) = &now.protected {
        return Err(Error::msg(format!(
            "{} cannot be flashed: {reason}. Nothing was written.",
            device.path
        )));
    }
    if writable == 0 {
        return Err(Error::msg("The card is write-protected. Nothing was written."));
    }
    Ok(Drive { file, capacity: device.size })
}

impl Target for Drive {
    fn capacity(&self) -> u64 {
        self.capacity
    }
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.file.write_all_at(data, offset)
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.file.read_exact_at(buf, offset)
    }
    /// Not `sync_all`, whose F_FULLFSYNC is meant for files, not disks.
    fn sync(&mut self) -> io::Result<()> {
        // SAFETY: the descriptor is open.
        check(unsafe { libc::fsync(self.file.as_raw_fd()) })?;
        match ioctl_none(&self.file, DKIOCSYNCHRONIZECACHE) {
            // The disk has no cache.
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::ENOTTY)) => Ok(()),
            other => other,
        }
    }
    /// Raw disks are not cached by the system.
    fn drop_caches(&mut self) -> io::Result<()> {
        self.sync()
    }
    fn finish(&mut self) -> io::Result<()> {
        ioctl_none(&self.file, DKIOCEJECT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_startup_disk_is_found_and_protected() {
        let devices = snapshot().unwrap().devices(true).unwrap();
        let system = |d: &&Device| d.protected.as_ref().is_some_and(|r| r.contains("system"));
        assert_eq!(devices.iter().filter(system).count(), 1, "{devices:?}");
    }

    /// CI only, as root: `BANANA_TEST_DEVICE` names a disposable RAM disk,
    /// as made by `hdiutil attach -nomount ram://131072`.
    #[test]
    #[ignore = "erases the drive named in BANANA_TEST_DEVICE"]
    fn flashes_a_ram_disk() {
        use crate::image::{CHUNK, Image, hash, tests as image_tests};
        use crate::protocol::Control;

        let path = std::env::var("BANANA_TEST_DEVICE").expect("BANANA_TEST_DEVICE");
        let before = snapshot().unwrap();
        let media = before.media.iter().find(|m| format!("/dev/{}", m.name) == path);
        assert!(media.expect("listed").image, "only disk images are accepted");
        let devices = before.devices(true).unwrap();
        let device = devices.into_iter().find(|d| d.path == path).unwrap();

        let raw = image_tests::sample(5 * CHUNK + 1234);
        let packed = image_tests::gz(&raw);
        let file = image_tests::file(&packed);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Control::new(&cancel, &|_| {});
        let mut image = Image::open(&file).unwrap();
        let manifest = image.preflight(&hash(&packed), device.size, &ctl).unwrap();

        let mut other = device.clone();
        other.sequence = other.sequence.map(|s| s + 1);
        assert!(open_drive(&other).is_err());
        let mut drive = open_drive(&device).unwrap();
        crate::engine::flash(&mut drive, &mut image, &manifest, &ctl).unwrap();
        let mut back = vec![0; raw.len().next_multiple_of(4096)];
        drive.read_at(0, &mut back).unwrap();
        assert!(back[..raw.len()] == raw);
        drive.finish().unwrap();
    }
}
