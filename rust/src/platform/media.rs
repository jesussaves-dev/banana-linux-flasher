//! Decides, from the media and mounts macOS reports, which disks may be
//! offered. Free of system calls, so that it is tested on every platform.

use std::path::{Path, PathBuf};

use crate::device::{self, Device};
use crate::{Error, Result};

/// One IOMedia object: a disk, a partition, or a disk made by APFS or RAID.
#[derive(Debug, Clone, Default)]
pub struct Media {
    /// IORegistry entry ID; never reused until the next restart.
    pub id: u64,
    /// "disk4s1"
    pub name: String,
    pub whole: bool,
    pub size: u64,
    pub removable: bool,
    /// A disk image or RAM disk.
    pub image: bool,
    pub model: String,
    pub serial: String,
    pub bus: String,
    /// IDs of all media this one is stored on, directly or not.
    pub parents: Vec<u64>,
}

pub struct Mount {
    /// "/dev/disk4s1"; anything else for network and virtual file systems.
    pub source: String,
    pub point: PathBuf,
}

pub struct Snapshot {
    pub media: Vec<Media>,
    pub mounts: Vec<Mount>,
}

impl Snapshot {
    /// The physical media a mount is stored on, itself included.
    fn backing(&self, mount: &Mount) -> Result<Vec<u64>> {
        let Some(name) = mount.source.strip_prefix("/dev/") else { return Ok(Vec::new()) };
        let media = self.media.iter().find(|m| m.name == name).ok_or_else(|| {
            Error::msg(format!(
                "Cannot determine the drive of {}, so no drive is offered.",
                mount.point.display()
            ))
        })?;
        Ok(media.parents.iter().copied().chain([media.id]).collect())
    }

    /// Mount points stored on `disk`, the most deeply nested first.
    pub fn mounts_on(&self, disk: u64) -> Result<Vec<PathBuf>> {
        let mut points = Vec::new();
        for mount in &self.mounts {
            if self.backing(mount)?.contains(&disk) {
                points.push(mount.point.clone());
            }
        }
        points.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        Ok(points)
    }

    fn protection(&self, disk: &Media) -> Result<Option<String>> {
        let points = self.mounts_on(disk.id)?;
        if points.iter().any(|p| p == Path::new("/")) {
            return Ok(Some("it holds the running system".into()));
        }
        // starts_with compares whole components; "/Volumes" itself is refused.
        let is_card = |p: &&PathBuf| p.starts_with("/Volumes") && p.components().count() > 2;
        if let Some(point) = points.iter().find(|p| !is_card(p)) {
            return Ok(Some(format!("it is in use at {}", point.display())));
        }
        Ok((!disk.removable && !disk.image).then(|| "it is an internal drive".into()))
    }

    /// Physical disks, and disk images if `images`.
    pub fn devices(&self, images: bool) -> Result<Vec<Device>> {
        let root = self.mounts.iter().find(|m| m.point == Path::new("/"));
        if root.map(|m| self.backing(m)).transpose()?.is_none_or(|b| b.is_empty()) {
            return Err(Error::msg(
                "Cannot determine which drive macOS runs from, so no drive is offered.",
            ));
        }
        let mut devices = Vec::new();
        let disks = self.media.iter().filter(|m| m.whole && m.parents.is_empty() && m.size > 0);
        for disk in disks.filter(|m| images || !m.image) {
            devices.push(Device {
                path: format!("/dev/{}", disk.name),
                size: disk.size,
                model: disk.model.clone(),
                serial: disk.serial.clone(),
                bus: disk.bus.clone(),
                removable: disk.removable,
                sequence: Some(disk.id),
                protected: self.protection(disk)?,
            });
        }
        device::sort(&mut devices);
        Ok(devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(id: u64, name: &str, parents: &[u64], removable: bool) -> Media {
        Media {
            id,
            name: name.into(),
            whole: !name[4..].contains('s'),
            size: 1 << 30,
            removable,
            parents: parents.into(),
            ..Media::default()
        }
    }

    fn mount(source: &str, point: &str) -> Mount {
        Mount { source: source.into(), point: point.into() }
    }

    /// An internal disk with an APFS container, and a card.
    fn mac() -> Snapshot {
        Snapshot {
            media: vec![
                media(1, "disk0", &[], false),
                media(2, "disk0s2", &[1], false),
                media(3, "disk3", &[2, 1], false),
                media(4, "disk3s1", &[3, 2, 1], false),
                media(5, "disk4", &[], true),
                media(6, "disk4s1", &[5], true),
            ],
            mounts: vec![
                mount("/dev/disk3s1", "/"),
                mount("devfs", "/dev"),
                mount("/dev/disk4s1", "/Volumes/CARD"),
            ],
        }
    }

    fn reasons(snapshot: &Snapshot) -> Vec<(String, Option<String>)> {
        snapshot.devices(false).unwrap().into_iter().map(|d| (d.path, d.protected)).collect()
    }

    #[test]
    fn startup_disk_is_protected_through_its_apfs_container() {
        assert_eq!(
            reasons(&mac()),
            [
                ("/dev/disk4".into(), None),
                ("/dev/disk0".into(), Some("it holds the running system".into())),
            ]
        );
    }

    #[test]
    fn system_on_an_external_disk_is_protected() {
        let mut mac = mac();
        mac.mounts[0].source = "/dev/disk4s1".into();
        mac.mounts.pop();
        let reasons = reasons(&mac);
        assert!(reasons.iter().all(|(_, reason)| reason.is_some()), "{reasons:?}");
    }

    #[test]
    fn mounts_outside_volumes_protect() {
        for point in ["/Users/me", "/Volumes", "/VolumesX/CARD"] {
            let mut mac = mac();
            mac.mounts[2].point = point.into();
            assert!(reasons(&mac).iter().all(|(_, reason)| reason.is_some()), "{point}");
        }
    }

    #[test]
    fn unknown_mounts_or_root_offer_nothing() {
        let mut unknown = mac();
        unknown.mounts.push(mount("/dev/disk9s1", "/Volumes/X"));
        assert!(unknown.devices(false).is_err());
        let mut no_root = mac();
        no_root.mounts.remove(0);
        assert!(no_root.devices(false).is_err());
        let mut strange_root = mac();
        strange_root.mounts[0].source = "server:/root".into();
        assert!(strange_root.devices(false).is_err());
    }

    #[test]
    fn images_and_empty_readers_are_hidden() {
        let mut mac = mac();
        mac.media.push(Media { image: true, ..media(7, "disk5", &[], true) });
        mac.media.push(Media { size: 0, ..media(8, "disk6", &[], true) });
        assert_eq!(mac.devices(false).unwrap().len(), 2);
        assert_eq!(mac.devices(true).unwrap().len(), 3);
    }

    #[test]
    fn nested_mounts_come_first() {
        let mut mac = mac();
        mac.mounts.push(mount("/dev/disk4s1", "/Volumes/CARD/inner"));
        let points = mac.mounts_on(5).unwrap();
        assert_eq!(points, [Path::new("/Volumes/CARD/inner"), Path::new("/Volumes/CARD")]);
    }
}
