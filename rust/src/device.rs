//! The target drive and the rules that decide whether it may be erased.

use serde::{Deserialize, Serialize};

use crate::{Error, Result, human_size};

/// One physical drive, as reported by the operating system.
///
/// The whole value is the drive's identity: the elevated helper lists the
/// drives again and refuses to continue unless an equal one is still there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// Path of the whole disk: `/dev/sdb`, `/dev/disk4`, `\\.\PhysicalDrive3`.
    pub path: String,
    pub size: u64,
    pub model: String,
    pub serial: String,
    pub bus: String,
    /// Removable medium, USB drive or SD slot.
    pub removable: bool,
    /// Number the kernel gives this insertion of the medium (Linux `diskseq`,
    /// macOS registry entry ID). `None` where the system has no such number.
    pub sequence: Option<u64>,
    /// Why this drive must never be written. `None` means it is allowed.
    pub protected: Option<String>,
}

impl Device {
    pub fn describe(&self) -> String {
        let model = if self.model.is_empty() { "Unknown drive" } else { &self.model };
        format!("{} · {} · {} ({})", self.path, human_size(self.size), model, self.bus)
    }
}

/// Finds `wanted` in a fresh drive listing and checks that it may be erased.
pub fn revalidate<'a>(
    wanted: &Device,
    listing: &'a [Device],
    allow_fixed: bool,
) -> Result<&'a Device> {
    let mut matches = listing.iter().filter(|d| d.path == wanted.path);
    let found = match (matches.next(), matches.next()) {
        (Some(found), None) => found,
        (None, _) => {
            return Err(Error::msg(format!(
                "{} is no longer connected. Nothing was written.",
                wanted.path
            )));
        }
        _ => {
            return Err(Error::msg(format!(
                "{} is listed more than once. Nothing was written.",
                wanted.path
            )));
        }
    };
    if let Some(reason) = &found.protected {
        return Err(Error::msg(format!(
            "{} is protected: {reason}. Nothing was written.",
            found.path
        )));
    }
    if wanted.protected.is_some() || found != wanted {
        return Err(Error::msg(format!(
            "The drive at {} changed since it was selected (was: {}; now: {}). \
             Nothing was written. Press Refresh and select it again.",
            wanted.path,
            wanted.describe(),
            found.describe()
        )));
    }
    if !found.removable && !allow_fixed {
        return Err(Error::msg(format!(
            "{} is not a removable drive and was not explicitly confirmed. \
             Nothing was written.",
            found.path
        )));
    }
    Ok(found)
}

/// Sorts writable removable drives first and protected drives last.
pub fn sort(devices: &mut [Device]) {
    devices.sort_by(|a, b| {
        (a.protected.is_some(), !a.removable)
            .cmp(&(b.protected.is_some(), !b.removable))
            .then_with(|| a.path.len().cmp(&b.path.len()))
            .then_with(|| a.path.cmp(&b.path))
    });
}

/// The drive to preselect: only when there is exactly one candidate.
pub fn preselect(devices: &[Device]) -> Option<usize> {
    let mut candidates = devices
        .iter()
        .enumerate()
        .filter(|(_, d)| d.removable && d.protected.is_none())
        .map(|(i, _)| i);
    match (candidates.next(), candidates.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn card() -> Device {
        Device {
            path: "/dev/sdb".into(),
            size: 64 << 20,
            model: "Card Reader".into(),
            serial: "1234".into(),
            bus: "USB".into(),
            removable: true,
            sequence: Some(7),
            protected: None,
        }
    }

    #[test]
    fn same_card_passes() {
        assert!(revalidate(&card(), &[card()], false).is_ok());
    }

    #[test]
    fn any_identity_change_is_refused() {
        let changes: [fn(&mut Device); 6] = [
            |d| d.size += 512,
            |d| d.model = "Other".into(),
            |d| d.serial = "9".into(),
            |d| d.sequence = Some(8),
            |d| d.sequence = None,
            |d| d.bus = "ATA".into(),
        ];
        for change in changes {
            let mut now = card();
            change(&mut now);
            let err = revalidate(&card(), &[now], true).unwrap_err().to_string();
            assert!(err.contains("changed since it was selected"), "{err}");
        }
    }

    #[test]
    fn removed_duplicate_and_protected_drives_are_refused() {
        assert!(revalidate(&card(), &[], true).is_err());
        assert!(revalidate(&card(), &[card(), card()], true).is_err());
        let mut now = card();
        now.protected = Some("system disk".into());
        assert!(revalidate(&card(), &[now.clone()], true).is_err());
        // Selecting a protected drive never becomes valid later.
        assert!(revalidate(&now, &[card()], true).is_err());
    }

    #[test]
    fn fixed_drive_needs_explicit_confirmation() {
        let mut fixed = card();
        fixed.removable = false;
        assert!(revalidate(&fixed, &[fixed.clone()], false).is_err());
        assert!(revalidate(&fixed, &[fixed.clone()], true).is_ok());
    }

    #[test]
    fn preselects_only_a_single_safe_candidate() {
        let mut fixed = card();
        fixed.removable = false;
        let mut system = card();
        system.protected = Some("system disk".into());
        assert_eq!(preselect(&[fixed.clone(), card(), system.clone()]), Some(1));
        assert_eq!(preselect(&[card(), card()]), None);
        assert_eq!(preselect(&[fixed.clone(), system.clone()]), None);

        let mut listing = [system.clone(), fixed.clone(), card()];
        sort(&mut listing);
        assert_eq!(listing, [card(), fixed, system]);
    }
}
