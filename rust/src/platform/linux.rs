//! Linux: sysfs, `/proc/self/mountinfo`, `/proc/swaps` and block ioctls.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::unix::{check, cstring, ioctl, ioctl_none};
use crate::device::{self, Device};
use crate::engine::Target;
use crate::{Error, Result};

// From <linux/fs.h>; the same on every architecture the flasher is built for.
const BLKROGET: libc::c_ulong = 0x125E;
const BLKRRPART: libc::c_ulong = 0x125F;
const BLKFLSBUF: libc::c_ulong = 0x1261;
const BLKGETSIZE64: libc::c_ulong = 0x8008_1272;
const BLKGETDISKSEQ: libc::c_ulong = 0x8008_1280;

/// Desktop environments mount cards here. Anything mounted elsewhere was
/// mounted by the system or on purpose and is left alone.
const USER_MOUNTS: [&str; 2] = ["/media/", "/run/media/"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mount {
    number: String,
    point: PathBuf,
    kind: String,
    source: String,
}

/// Undoes the octal escapes (`\040` for a space) of the proc files.
fn unescape(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes.get(i + 1..i + 4).filter(|d| {
            bytes[i] == b'\\' && d[0] <= b'3' && d.iter().all(|c| (b'0'..=b'7').contains(c))
        });
        if let Some(d) = octal {
            out.push((d[0] - b'0') << 6 | (d[1] - b'0') << 3 | (d[2] - b'0'));
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn parse_mounts(text: &str) -> Result<Vec<Mount>> {
    text.lines()
        .map(|line| {
            let parse = || {
                let (left, right) = line.split_once(" - ")?;
                let mut left = left.split(' ').skip(2);
                let mut right = right.split(' ');
                Some(Mount {
                    number: left.next()?.into(),
                    point: OsString::from_vec(unescape(left.nth(1)?)).into(),
                    kind: right.next()?.into(),
                    source: String::from_utf8_lossy(&unescape(right.next()?)).into_owned(),
                })
            };
            parse().ok_or_else(|| Error::msg(format!("Unknown line in the mount table: {line}")))
        })
        .collect()
}

/// A snapshot of the block devices and everything that uses them.
struct Snapshot {
    sys: PathBuf,
    mounts: Vec<Mount>,
    swaps: String,
    /// Maps `/dev/...` to a kernel device name; replaced in tests.
    resolve: fn(&str) -> Option<String>,
}

fn kernel_name(source: &str) -> Option<String> {
    Some(fs::canonicalize(source).ok()?.file_name()?.to_str()?.to_owned())
}

fn read_text(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| Error::io(format!("Cannot read {}", path.display()), e))
}

/// Reads a sysfs attribute; `None` only if it does not exist.
fn attribute(path: PathBuf) -> Result<Option<String>> {
    match fs::read(&path) {
        Ok(data) => Ok(Some(String::from_utf8_lossy(&data).trim().to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(format!("Cannot read {}", path.display()), e)),
    }
}

/// Like [`attribute`] for descriptive text, which some drivers refuse to give.
fn label(path: PathBuf) -> String {
    attribute(path).ok().flatten().unwrap_or_default()
}

/// Names in a directory; empty if it does not exist.
fn names(path: &Path) -> Result<Vec<String>> {
    let failed = |e| Error::io(format!("Cannot list {}", path.display()), e);
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
    };
    entries
        .map(|entry| Ok(entry.map_err(failed)?.file_name().to_string_lossy().into_owned()))
        .collect()
}

impl Snapshot {
    fn take() -> Result<Self> {
        Ok(Self {
            sys: "/sys".into(),
            mounts: parse_mounts(&read_text(Path::new("/proc/self/mountinfo"))?)?,
            swaps: attribute("/proc/swaps".into())?.unwrap_or_default(),
            resolve: kernel_name,
        })
    }

    /// The physical disks below a block device: the parent of a partition, and
    /// every member of a device-mapper or RAID device.
    fn disks_of(&self, name: &str) -> Result<BTreeSet<String>> {
        let mut disks = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut todo = vec![name.to_owned()];
        while let Some(name) = todo.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let link = self.sys.join("class/block").join(&name);
            let dir = fs::canonicalize(&link)
                .map_err(|e| Error::io(format!("Cannot resolve {}", link.display()), e))?;
            if dir.join("partition").exists() {
                let parent = dir.parent().and_then(Path::file_name).and_then(|n| n.to_str());
                todo.push(parent.ok_or_else(|| Error::msg("Unexpected sysfs layout"))?.into());
                continue;
            }
            let below = names(&dir.join("slaves"))?;
            if below.is_empty() {
                disks.insert(name);
            }
            todo.extend(below);
        }
        Ok(disks)
    }

    /// The disks of a mount. `None`: it may be on a disk, but not on one that
    /// can be determined. Virtual filesystems have an empty set.
    fn disks_of_mount(&self, mount: &Mount) -> Result<Option<BTreeSet<String>>> {
        if !mount.number.starts_with("0:") {
            let link = self.sys.join("dev/block").join(&mount.number);
            let Ok(dir) = fs::canonicalize(&link) else { return Ok(None) };
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
            return self.disks_of(&name.unwrap_or_default()).map(Some);
        }
        if mount.kind == "zfs" {
            return Ok(None);
        }
        // Btrfs and bcachefs have no device number of their own.
        if !mount.source.starts_with("/dev/")
            || mount.kind.starts_with("fuse.")
            || mount.kind == "fuse"
        {
            return Ok(Some(BTreeSet::new()));
        }
        let mut disks = BTreeSet::new();
        for source in mount.source.split(':') {
            match (self.resolve)(source) {
                Some(name) if self.sys.join("class/block").join(&name).exists() => {
                    disks.extend(self.disks_of(&name)?)
                }
                _ => return Ok(None),
            }
        }
        Ok(Some(disks))
    }

    fn mounts_on(&self, disk: &str) -> Result<Vec<&Mount>> {
        let mut found = Vec::new();
        for mount in &self.mounts {
            if self.disks_of_mount(mount)?.is_some_and(|disks| disks.contains(disk)) {
                found.push(mount);
            }
        }
        Ok(found)
    }

    /// Reasons to protect disks, and whether some use could not be located.
    fn protections(&self) -> Result<(BTreeMap<String, String>, bool)> {
        let mut reasons = BTreeMap::new();
        let mut unknown = false;
        let mut root_found = false;
        for mount in &self.mounts {
            let Some(disks) = self.disks_of_mount(mount)? else {
                unknown = true;
                continue;
            };
            let is_root = mount.point == Path::new("/");
            root_found |= is_root && !disks.is_empty();
            let by_user =
                USER_MOUNTS.iter().any(|dir| mount.point.to_string_lossy().starts_with(dir));
            for disk in disks {
                if is_root {
                    reasons.insert(disk, "it holds the running system".to_owned());
                } else if !by_user {
                    reasons
                        .entry(disk)
                        .or_insert_with(|| format!("it is mounted at {}", mount.point.display()));
                }
            }
        }
        for line in self.swaps.lines().skip(1) {
            let mut fields = line.split_whitespace();
            let (Some(path), Some(kind)) = (fields.next(), fields.next()) else { continue };
            if kind != "partition" {
                continue;
            }
            let path = String::from_utf8_lossy(&unescape(path)).into_owned();
            match (self.resolve)(&path) {
                Some(name) => {
                    for disk in self.disks_of(&name)? {
                        reasons.entry(disk).or_insert_with(|| "it is used as swap space".into());
                    }
                }
                None => unknown = true,
            }
        }
        // The mount table names only one member of a multi-device btrfs.
        for uuid in names(&self.sys.join("fs/btrfs"))? {
            let members = names(&self.sys.join("fs/btrfs").join(uuid).join("devices"))?;
            if members.len() > 1 {
                for member in members {
                    for disk in self.disks_of(&member)? {
                        reasons
                            .entry(disk)
                            .or_insert_with(|| "it is part of a btrfs volume".into());
                    }
                }
            }
        }
        Ok((reasons, unknown || !root_found))
    }

    fn devices(&self) -> Result<Vec<Device>> {
        let (reasons, unknown) = self.protections()?;
        let mut devices = Vec::new();
        let block = self.sys.join("block");
        let all = names(&block)?;
        if all.is_empty() {
            return Err(Error::msg("The system does not list any drives in /sys/block."));
        }
        for name in all {
            let dir = fs::canonicalize(block.join(&name))
                .map_err(|e| Error::io(format!("Cannot inspect {name}"), e))?;
            let special = name.starts_with("sr")
                || name.starts_with("fd")
                || name.starts_with("nbd")
                || (name.starts_with("mmcblk")
                    && (name.contains("boot") || name.contains("rpmb") || name.contains("gp")));
            // Loop, RAM and mapped devices have no `device`.
            if special
                || !dir.join("device").exists()
                || attribute(dir.join("hidden"))?.as_deref() == Some("1")
            {
                continue;
            }
            let sectors: u64 = attribute(dir.join("size"))?
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| Error::msg(format!("Cannot read the size of {name}.")))?;
            if sectors == 0 {
                continue; // Card reader without a card.
            }
            let device = dir.join("device");
            let place = dir.to_string_lossy();
            let sd_card = label(device.join("type")) == "SD";
            let bus = if place.contains("/usb") {
                "USB"
            } else if place.contains("/mmc_host/") {
                if sd_card { "SD" } else { "eMMC" }
            } else if name.starts_with("nvme") {
                "NVMe"
            } else if place.contains("/ata") {
                "SATA"
            } else {
                "other"
            };
            let removable = bus == "USB"
                || bus == "SD"
                || attribute(dir.join("removable"))?.as_deref() == Some("1");
            let model = match label(device.join("model")) {
                text if text.is_empty() => label(device.join("name")),
                text => format!("{} {text}", label(device.join("vendor"))).trim().to_owned(),
            };

            let mut protected = reasons.get(&name).cloned();
            let mut holders = names(&dir.join("holders"))?;
            for part in names(&dir)? {
                if dir.join(&part).join("partition").exists() {
                    holders.extend(names(&dir.join(&part).join("holders"))?);
                }
            }
            if protected.is_none() && !holders.is_empty() {
                protected = Some(format!("it is in use by {}", holders.join(", ")));
            }
            if protected.is_none() && !removable {
                if unknown {
                    protected = Some("the system disk could not be determined".into());
                } else if let Some(mount) = self.mounts_on(&name)?.first() {
                    protected = Some(format!("it is mounted at {}", mount.point.display()));
                }
            }
            if protected.is_none() && attribute(dir.join("ro"))?.as_deref() == Some("1") {
                protected = Some("it is write-protected".into());
            }

            devices.push(Device {
                path: format!("/dev/{name}"),
                size: sectors * 512,
                model,
                serial: serial(&dir),
                bus: bus.into(),
                removable,
                sequence: attribute(dir.join("diskseq"))?.and_then(|s| s.parse().ok()),
                protected,
            });
        }
        device::sort(&mut devices);
        Ok(devices)
    }
}

/// The serial number of the disk or of the USB device it belongs to.
fn serial(dir: &Path) -> String {
    let device = fs::canonicalize(dir.join("device")).unwrap_or_default();
    device
        .ancestors()
        .take(6)
        .map(|d| label(d.join("serial")))
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| label(dir.join("wwid")))
}

pub fn list_devices() -> Result<Vec<Device>> {
    Snapshot::take()?.devices()
}

/// Mount points to release, innermost first.
fn unmount_order(mounts: &[&Mount]) -> Vec<PathBuf> {
    let mut points: Vec<_> = mounts.iter().map(|m| m.point.clone()).collect();
    points.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    points
}

/// Calls `step` until it succeeds, for about `tries` quarter seconds.
fn patiently(tries: u32, mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for _ in 1..tries {
        if step().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    step()
}

pub struct Drive {
    file: File,
    capacity: u64,
}

pub fn open_drive(device: &Device) -> Result<Drive> {
    let path = Path::new(&device.path);
    let name = device
        .path
        .strip_prefix("/dev/")
        .filter(|n| !n.is_empty() && !n.contains('/'))
        .ok_or_else(|| Error::msg(format!("{} is not a drive.", device.path)))?;

    for point in unmount_order(&Snapshot::take()?.mounts_on(name)?) {
        let target = cstring(&point).map_err(|e| Error::io("Invalid mount point", e))?;
        // SAFETY: `target` is a valid C string.
        patiently(4, || check(unsafe { libc::umount2(target.as_ptr(), libc::UMOUNT_NOFOLLOW) }))
            .map_err(|e| {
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
    // O_EXCL makes the kernel refuse a disk of which any part is mounted, used
    // as swap or claimed by RAID or LVM, even if the checks above missed it.
    let file = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_EXCL | libc::O_NOFOLLOW)
        .open(path)
        .map_err(failed)?;
    // Keeps udev from probing the disk while it is being written.
    // SAFETY: the descriptor is open.
    patiently(20, || {
        check(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) })
    })
    .map_err(|e| Error::io(format!("{} is in use", device.path), e))?;

    let meta = file.metadata().map_err(failed)?;
    let (major, minor) = (libc::major(meta.rdev()), libc::minor(meta.rdev()));
    let node = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).map_err(failed)?;
    let mut capacity = 0u64;
    let mut read_only: libc::c_int = 0;
    // SAFETY: the argument types are those documented for these requests.
    unsafe {
        ioctl(&file, BLKGETSIZE64, &mut capacity).map_err(failed)?;
        ioctl(&file, BLKROGET, &mut read_only).map_err(failed)?;
    }
    if !meta.file_type().is_block_device()
        || node.file_name().is_none_or(|n| n != name)
        || capacity != device.size
    {
        return Err(Error::msg(format!(
            "{} is no longer the selected drive. Nothing was written.",
            device.path
        )));
    }
    if let Some(expected) = device.sequence {
        let mut sequence = 0u64;
        // SAFETY: BLKGETDISKSEQ stores a u64.
        unsafe { ioctl(&file, BLKGETDISKSEQ, &mut sequence) }.map_err(failed)?;
        if sequence != expected {
            return Err(Error::msg("The card was exchanged. Nothing was written."));
        }
    }
    if read_only != 0 {
        return Err(Error::msg("The card is write-protected. Nothing was written."));
    }
    Ok(Drive { file, capacity })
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
    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }
    fn drop_caches(&mut self) -> io::Result<()> {
        self.file.sync_all()?;
        ioctl_none(&self.file, BLKFLSBUF)?;
        // SAFETY: the descriptor is open.
        match unsafe { libc::posix_fadvise(self.file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) }
        {
            0 => Ok(()),
            code => Err(io::Error::from_raw_os_error(code)),
        }
    }
    fn finish(&mut self) -> io::Result<()> {
        ioctl_none(&self.file, BLKRRPART)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A fake sysfs tree.
    struct Sys(tempfile::TempDir);

    impl Sys {
        fn new() -> Self {
            let sys = Self(tempfile::tempdir().unwrap());
            for dir in ["block", "class/block", "dev/block"] {
                fs::create_dir_all(sys.0.path().join(dir)).unwrap();
            }
            sys
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// Adds a disk below `bus` with numbered partitions.
        fn disk(&self, bus: &str, name: &str, number: &str, parts: &[(&str, &str)]) -> String {
            let dir = format!("devices/{bus}/block/{name}");
            self.write(&format!("{dir}/size"), "131072\n");
            self.write(&format!("{dir}/removable"), "0\n");
            self.write(&format!("{dir}/ro"), "0\n");
            self.write(&format!("{dir}/diskseq"), "7\n");
            self.write(&format!("{dir}/device/model"), "Model \n");
            self.link(&dir, name, number);
            symlink(self.0.path().join(&dir), self.0.path().join("block").join(name)).unwrap();
            for (part, number) in parts {
                self.write(&format!("{dir}/{part}/partition"), "1\n");
                self.link(&format!("{dir}/{part}"), part, number);
            }
            dir
        }

        /// Adds a device-mapper device on top of `below`.
        fn mapped(&self, name: &str, number: &str, below: &[&str]) {
            let dir = format!("devices/virtual/block/{name}");
            self.write(&format!("{dir}/size"), "1000\n");
            for slave in below {
                self.write(&format!("{dir}/slaves/{slave}"), "");
            }
            self.link(&dir, name, number);
            symlink(self.0.path().join(&dir), self.0.path().join("block").join(name)).unwrap();
        }

        fn link(&self, dir: &str, name: &str, number: &str) {
            let root = self.0.path();
            symlink(root.join(dir), root.join("class/block").join(name)).unwrap();
            symlink(root.join(dir), root.join("dev/block").join(number)).unwrap();
        }

        fn snapshot(&self, mounts: &[(&str, &str, &str, &str)], swaps: &str) -> Snapshot {
            let text: String = mounts
                .iter()
                .map(|(number, point, kind, source)| {
                    format!("30 1 {number} / {point} rw,relatime shared:1 - {kind} {source} rw\n")
                })
                .collect();
            Snapshot {
                sys: self.0.path().into(),
                mounts: parse_mounts(&text).unwrap(),
                swaps: format!("Filename Type Size Used Priority\n{swaps}"),
                resolve: |source| Some(source.rsplit('/').next()?.to_owned()),
            }
        }
    }

    const ROOT: (&str, &str, &str, &str) = ("8:2", "/", "ext4", "/dev/sda2");

    /// An internal disk with the system, and a USB card reader.
    fn usual() -> Sys {
        let sys = Sys::new();
        sys.disk("pci/ata1", "sda", "8:0", &[("sda1", "8:1"), ("sda2", "8:2")]);
        sys.disk("pci/usb1/1-1", "sdb", "8:16", &[("sdb1", "8:17"), ("sdb2", "8:18")]);
        sys
    }

    fn reason(snapshot: &Snapshot, name: &str) -> Option<String> {
        let path = format!("/dev/{name}");
        let devices = snapshot.devices().unwrap();
        devices.into_iter().find(|d| d.path == path).expect(name).protected
    }

    #[test]
    fn card_is_offered_and_system_disk_protected() {
        let sys = usual();
        let snapshot = sys.snapshot(
            &[
                ROOT,
                ("0:5", "/dev", "devtmpfs", "dev"),
                ("8:17", "/run/media/tom/CARD", "vfat", "/dev/sdb1"),
            ],
            "",
        );
        assert_eq!(reason(&snapshot, "sda").unwrap(), "it holds the running system");
        assert_eq!(reason(&snapshot, "sdb"), None);
        let devices = snapshot.devices().unwrap();
        assert_eq!(devices[0].path, "/dev/sdb");
        assert_eq!((devices[0].size, devices[0].sequence), (64 << 20, Some(7)));
        assert!(devices[0].removable && !devices[1].removable);
    }

    #[test]
    fn mounts_elsewhere_and_swap_protect_even_a_card() {
        let sys = usual();
        for point in ["/boot", "/mnt/card", "/home", "/mediafiles"] {
            let snapshot = sys.snapshot(&[ROOT, ("8:17", point, "vfat", "/dev/sdb1")], "");
            assert!(reason(&snapshot, "sdb").unwrap().contains(point));
        }
        let snapshot = sys.snapshot(&[ROOT], "/dev/sdb2 partition 100 0 -2\n");
        assert!(reason(&snapshot, "sdb").unwrap().contains("swap"));
    }

    #[test]
    fn system_on_encrypted_lvm_is_traced_to_every_disk() {
        let sys = usual();
        sys.disk("pci/nvme0", "nvme0n1", "259:0", &[("nvme0n1p1", "259:1")]);
        sys.mapped("dm-0", "253:0", &["sda2"]);
        sys.mapped("dm-1", "253:1", &["dm-0", "nvme0n1p1"]);
        let snapshot = sys.snapshot(&[("253:1", "/", "ext4", "/dev/mapper/vg-root")], "");
        assert!(reason(&snapshot, "sda").unwrap().contains("running system"));
        assert!(reason(&snapshot, "nvme0n1").unwrap().contains("running system"));
        assert_eq!(reason(&snapshot, "sdb"), None);
        assert!(!snapshot.devices().unwrap().iter().any(|d| d.path.contains("dm-")));
    }

    #[test]
    fn btrfs_root_and_all_its_members_are_protected() {
        let sys = usual();
        sys.disk("pci/ata2", "sdc", "8:32", &[("sdc1", "8:33")]);
        sys.write("fs/btrfs/uuid/devices/sda2", "");
        sys.write("fs/btrfs/uuid/devices/sdc1", "");
        fs::create_dir_all(sys.0.path().join("fs/btrfs/features")).unwrap();
        let snapshot = sys.snapshot(&[("0:30", "/", "btrfs", "/dev/sda2")], "");
        assert!(reason(&snapshot, "sda").unwrap().contains("running system"));
        assert!(reason(&snapshot, "sdc").unwrap().contains("btrfs"));
        assert_eq!(reason(&snapshot, "sdb"), None);
    }

    #[test]
    fn unknown_root_protects_every_fixed_disk() {
        let sys = usual();
        for root in [
            ("0:30", "/", "zfs", "tank/root"),
            ("0:31", "/", "overlay", "overlay"),
            ("9:9", "/", "ext4", "/dev/root"),
        ] {
            let snapshot = sys.snapshot(&[root], "");
            assert!(reason(&snapshot, "sda").unwrap().contains("could not be determined"));
        }
        let known_root_unknown_other = sys.snapshot(&[ROOT, ("0:40", "/tank", "zfs", "tank")], "");
        sys.disk("pci/ata3", "sdd", "8:48", &[]);
        assert!(reason(&known_root_unknown_other, "sdd").unwrap().contains("determined"));
    }

    #[test]
    fn fixed_disk_in_use_is_protected() {
        let sys = usual();
        sys.disk("pci/ata2", "sdc", "8:32", &[("sdc1", "8:33")]);
        let snapshot = sys.snapshot(&[ROOT, ("8:33", "/media/tom/Data", "ext4", "/dev/sdc1")], "");
        assert!(reason(&snapshot, "sdc").unwrap().contains("/media/tom/Data"));
        assert_eq!(reason(&sys.snapshot(&[ROOT], ""), "sdc"), None);
        sys.write("devices/pci/ata2/block/sdc/sdc1/holders/md0", "");
        assert!(reason(&sys.snapshot(&[ROOT], ""), "sdc").unwrap().contains("md0"));
    }

    #[test]
    fn sd_cards_are_removable_and_emmc_is_not() {
        let sys = usual();
        let sd = sys.disk("pci/mmc_host/mmc0", "mmcblk0", "179:0", &[]);
        sys.write(&format!("{sd}/device/type"), "SD\n");
        let emmc = sys.disk("pci/mmc_host/mmc1", "mmcblk1", "179:8", &[]);
        sys.write(&format!("{emmc}/device/type"), "MMC\n");
        sys.disk("pci/mmc_host/mmc1", "mmcblk1boot0", "179:16", &[]);
        let empty = sys.disk("pci/usb1/1-2", "sde", "8:64", &[]);
        sys.write(&format!("{empty}/size"), "0\n");
        let locked = sys.disk("pci/usb1/1-3", "sdf", "8:80", &[]);
        sys.write(&format!("{locked}/ro"), "1\n");

        let snapshot = sys.snapshot(&[ROOT], "");
        let devices = snapshot.devices().unwrap();
        let find = |name: &str| devices.iter().find(|d| d.path == format!("/dev/{name}"));
        assert!(find("mmcblk0").unwrap().removable);
        assert!(!find("mmcblk1").unwrap().removable);
        assert!(find("mmcblk1boot0").is_none() && find("sde").is_none());
        assert!(find("sdf").unwrap().protected.as_ref().unwrap().contains("write-protected"));
    }

    #[test]
    fn unreadable_information_is_an_error() {
        let sys = usual();
        sys.write("devices/pci/usb1/1-1/block/sdb/size", "?");
        assert!(sys.snapshot(&[ROOT], "").devices().is_err());
        assert!(parse_mounts("garbage\n").is_err());
        assert!(Sys::new().snapshot(&[], "").devices().is_err());
    }

    #[test]
    fn mount_points_are_unescaped_and_released_innermost_first() {
        let sys = usual();
        let snapshot = sys.snapshot(
            &[
                ROOT,
                ("8:17", "/media/a\\040card", "vfat", "/dev/sdb1"),
                ("8:18", "/media/a\\040card/inner", "ext4", "/dev/sdb2"),
            ],
            "",
        );
        assert_eq!(
            unmount_order(&snapshot.mounts_on("sdb").unwrap()),
            [PathBuf::from("/media/a card/inner"), PathBuf::from("/media/a card")]
        );
        assert_eq!(unescape("a\\134\\01"), b"a\\\\01");
    }

    #[test]
    fn this_computer_protects_its_own_root() {
        // Uses the real system, read-only. Containers may hide the root disk;
        // then every fixed disk has to be protected.
        let snapshot = Snapshot::take().unwrap();
        let (reasons, unknown) = snapshot.protections().unwrap();
        assert!(unknown || reasons.values().any(|r| r.contains("running system")));
    }

    #[test]
    fn regular_files_are_not_drives() {
        for path in ["/etc/passwd", "/dev/", "/dev/disk/by-id/x", "/dev/null"] {
            let mut device = crate::device::tests::card();
            device.path = path.into();
            assert!(open_drive(&device).is_err(), "{path}");
        }
    }

    /// CI only, as root: `BANANA_TEST_DEVICE` names a disposable loop device.
    #[test]
    #[ignore = "erases the drive named in BANANA_TEST_DEVICE"]
    fn flashes_a_loop_device() {
        use crate::image::{CHUNK, Image, hash, tests as image_tests};
        use crate::protocol::Control;

        let path = std::env::var("BANANA_TEST_DEVICE").expect("BANANA_TEST_DEVICE");
        let name = path.strip_prefix("/dev/").unwrap();
        assert!(name.starts_with("loop"), "only loop devices are accepted");
        let dir = Path::new("/sys/block").join(name);
        let read = |file: &str| attribute(dir.join(file)).unwrap().unwrap().parse::<u64>().unwrap();
        let mut device = crate::device::tests::card();
        device.size = read("size") * 512;
        device.sequence = Some(read("diskseq"));
        device.path = path.clone();

        let raw = image_tests::sample(5 * CHUNK + 1234);
        let packed = image_tests::gz(&raw);
        let file = image_tests::file(&packed);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Control::new(&cancel, &|_| {});
        let mut image = Image::open(&file).unwrap();
        let manifest = image.preflight(&hash(&packed), device.size, &ctl).unwrap();

        let mut swapped = device.clone();
        swapped.sequence = device.sequence.map(|s| s + 1);
        assert!(open_drive(&swapped).is_err());

        let mut drive = open_drive(&device).unwrap();
        assert!(open_drive(&device).is_err(), "a second exclusive open must fail");
        crate::engine::flash(&mut drive, &mut image, &manifest, &ctl).unwrap();
        drop(drive);
        let mut back = vec![0; raw.len()];
        File::open(&path).unwrap().read_exact_at(&mut back, 0).unwrap();
        assert!(back == raw);
    }
}
