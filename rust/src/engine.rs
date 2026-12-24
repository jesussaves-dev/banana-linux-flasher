//! Erasing, writing and verifying a drive that is already opened exclusively.

use std::io;

use crate::image::{BLOCK, CHUNK, Image, Manifest, hash};
use crate::protocol::{Control, Phase};
use crate::{Error, Result, human_size};

/// Cleared at the start of the drive: partition tables, filesystem and RAID
/// signatures of whatever was there before.
const WIPE_HEAD: u64 = 10 << 20;
/// Cleared at the end of the drive: the backup GPT.
const WIPE_TAIL: u64 = 1 << 20;
/// Written data is flushed this often, so that progress stays honest and
/// cancelling does not wait for gigabytes of cached writes.
const SYNC_EVERY: u64 = 64 << 20;

/// An exclusively opened drive. Offsets and lengths are sector-aligned.
pub trait Target {
    fn capacity(&self) -> u64;
    /// Writes all of `data` or fails.
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()>;
    /// Fills all of `buf` or fails.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn sync(&mut self) -> io::Result<()>;
    /// Makes the following reads come from the drive, not from memory.
    fn drop_caches(&mut self) -> io::Result<()>;
    /// Lets the system notice the new partitions. Runs after verification; a
    /// failure is only worth a note.
    fn finish(&mut self) -> io::Result<()>;
}

/// Replaces the contents of `target` with `image` and reads everything back.
///
/// The first chunk holds the partition table and is written last. After a
/// failure it is cleared again, so an incomplete card never looks usable.
pub fn flash(
    target: &mut dyn Target,
    image: &mut Image,
    manifest: &Manifest,
    ctl: &Control,
) -> Result<()> {
    if manifest.chunks.is_empty() || manifest.padded_len() > target.capacity() {
        return Err(Error::msg(format!(
            "The image does not fit on this drive ({}). Nothing was written.",
            human_size(target.capacity())
        )));
    }
    ctl.check()?;

    ctl.touched.set(true);
    let result = erase(target, ctl)
        .and_then(|()| write(target, image, manifest, ctl))
        .and_then(|()| verify(target, manifest, ctl));
    if result.is_err() {
        let head = WIPE_TAIL.min(target.capacity());
        if zero(target, 0, head).and_then(|()| target.sync()).is_err() {
            ctl.log("The partition table of the incomplete card could not be cleared.");
        }
    }
    result
}

fn zero(target: &mut dyn Target, from: u64, to: u64) -> io::Result<()> {
    let zeros = vec![0; WIPE_TAIL as usize];
    let mut offset = from;
    while offset < to {
        let len = (to - offset).min(zeros.len() as u64);
        target.write_at(offset, &zeros[..len as usize])?;
        offset += len;
    }
    Ok(())
}

fn erase(target: &mut dyn Target, ctl: &Control) -> Result<()> {
    ctl.phase(Phase::Erase);
    let capacity = target.capacity();
    let tail = capacity.saturating_sub(WIPE_TAIL) / BLOCK as u64 * BLOCK as u64;
    zero(target, 0, WIPE_HEAD.min(capacity))
        .and_then(|()| zero(target, tail, capacity))
        .and_then(|()| target.sync())
        .map_err(|e| Error::io("Erasing the old partition table failed", e))
}

fn write(
    target: &mut dyn Target,
    image: &mut Image,
    manifest: &Manifest,
    ctl: &Control,
) -> Result<()> {
    ctl.phase(Phase::Write);
    let total = manifest.padded_len();
    let at = |offset: u64| format!("Writing failed at {}", human_size(offset));
    let mut raw = image.raw()?;
    let mut buf = vec![0; CHUNK];
    let mut first = Vec::new();
    let mut offset = 0;
    let mut synced = 0;
    for expected in &manifest.chunks {
        ctl.check()?;
        let n = raw.next(&mut buf)?.next_multiple_of(BLOCK);
        if n as u64 != (total - offset).min(CHUNK as u64) || hash(&buf[..n]) != *expected {
            return Err(changed());
        }
        if offset == 0 {
            first = buf[..n].to_vec();
        } else {
            target.write_at(offset, &buf[..n]).map_err(|e| Error::io(at(offset), e))?;
        }
        offset += n as u64;
        if offset - synced >= SYNC_EVERY {
            target.sync().map_err(|e| Error::io(at(offset), e))?;
            synced = offset;
        }
        ctl.progress(offset, total);
    }
    if raw.next(&mut buf)? != 0 {
        return Err(changed());
    }
    target.sync().map_err(|e| Error::io(at(offset), e))?;
    ctl.check()?;
    target
        .write_at(0, &first)
        .and_then(|()| target.sync())
        .map_err(|e| Error::io("Writing the partition table failed", e))
}

fn changed() -> Error {
    Error::msg("The image file changed while it was being written.")
}

fn verify(target: &mut dyn Target, manifest: &Manifest, ctl: &Control) -> Result<()> {
    ctl.phase(Phase::Verify);
    target.drop_caches().map_err(|e| Error::io("Verification could not bypass the cache", e))?;
    let total = manifest.padded_len();
    let mut buf = vec![0; CHUNK];
    let mut offset = 0;
    for expected in &manifest.chunks {
        ctl.check()?;
        let n = (total - offset).min(CHUNK as u64) as usize;
        target
            .read_at(offset, &mut buf[..n])
            .map_err(|e| Error::io(format!("Reading back failed at {}", human_size(offset)), e))?;
        if hash(&buf[..n]) != *expected {
            return Err(Error::msg(format!(
                "Verification failed near {}: the card returned different data than was \
                 written. It is probably worn out or counterfeit; use another one.",
                human_size(offset)
            )));
        }
        offset += n as u64;
        ctl.progress(offset, total);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::image::tests::{file, gz, sample};
    use crate::protocol::Event;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) enum Fault {
        None,
        /// Writes at or past this offset fail.
        Write(u64),
        /// Only the write at exactly this offset fails.
        WriteAt(u64),
        /// Every sync after this many succeeded fails.
        Sync(usize),
        Read(u64),
        /// Writes past this offset are silently lost (counterfeit card).
        Lost(u64),
        DropCaches,
    }

    /// A drive in memory that records where it was written.
    pub(crate) struct Memory {
        pub data: Vec<u8>,
        pub writes: Vec<u64>,
        pub fault: Fault,
        syncs: usize,
    }

    impl Memory {
        pub(crate) fn new(size: usize, fault: Fault) -> Self {
            Self { data: vec![0xEE; size], writes: Vec::new(), fault, syncs: 0 }
        }
    }

    impl Target for Memory {
        fn capacity(&self) -> u64 {
            self.data.len() as u64
        }
        fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
            assert_eq!(offset % 512, 0);
            assert_eq!(data.len() % 512, 0);
            match self.fault {
                Fault::Write(at) if offset >= at => return Err(io::Error::other("I/O error")),
                Fault::WriteAt(at) if offset == at => return Err(io::Error::other("I/O error")),
                Fault::Lost(at) if offset >= at => return Ok(()),
                _ => {}
            }
            self.writes.push(offset);
            self.data[offset as usize..][..data.len()].copy_from_slice(data);
            Ok(())
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            if matches!(self.fault, Fault::Read(at) if offset >= at) {
                return Err(io::Error::other("I/O error"));
            }
            buf.copy_from_slice(&self.data[offset as usize..][..buf.len()]);
            Ok(())
        }
        fn sync(&mut self) -> io::Result<()> {
            self.syncs += 1;
            match self.fault {
                Fault::Sync(good) if self.syncs > good => Err(io::Error::other("flush failed")),
                _ => Ok(()),
            }
        }
        fn drop_caches(&mut self) -> io::Result<()> {
            match self.fault {
                Fault::DropCaches => Err(io::Error::other("unsupported")),
                _ => Ok(()),
            }
        }
        fn finish(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    const CARD: usize = 32 << 20;

    fn run(raw: &[u8], drive: &mut Memory) -> (Result<()>, bool) {
        let packed = gz(raw);
        let file = file(&packed);
        let cancel = AtomicBool::new(false);
        let ctl = Control::new(&cancel, &|_| {});
        let mut image = Image::open(&file).unwrap();
        let manifest = image.preflight(&hash(&packed), u64::MAX, &ctl).unwrap();
        (flash(drive, &mut image, &manifest, &ctl), ctl.touched.get())
    }

    fn header_is_blank(drive: &Memory) -> bool {
        drive.data[..WIPE_TAIL as usize].iter().all(|b| *b == 0)
    }

    #[test]
    fn writes_exact_image_with_the_partition_table_last() {
        let raw = sample(3 * CHUNK + 700);
        let mut drive = Memory::new(CARD, Fault::None);
        run(&raw, &mut drive).0.unwrap();
        assert_eq!(drive.data[..raw.len()], raw);
        assert!(drive.data[raw.len()..][..BLOCK - 700].iter().all(|b| *b == 0));
        assert_eq!(drive.writes.last(), Some(&0));
        // The backup GPT is gone; the untouched middle proves nothing else was.
        assert!(drive.data[CARD - WIPE_TAIL as usize..].iter().all(|b| *b == 0));
        assert_eq!(drive.data[CARD - WIPE_TAIL as usize - 1], 0xEE);
    }

    #[test]
    fn image_may_fill_the_drive_exactly() {
        let raw = sample(2 * CHUNK);
        let mut drive = Memory::new(raw.len(), Fault::None);
        run(&raw, &mut drive).0.unwrap();
        assert_eq!(drive.data, raw);
    }

    #[test]
    fn oversized_image_touches_nothing() {
        let mut drive = Memory::new(CHUNK, Fault::None);
        let (result, touched) = run(&sample(CHUNK + 1), &mut drive);
        assert!(result.unwrap_err().to_string().contains("does not fit"));
        assert!(!touched);
        assert!(drive.writes.is_empty());
    }

    #[test]
    fn every_fault_fails_and_clears_the_header() {
        // Long enough that the last chunk lies outside the wiped areas.
        let raw = sample(4 * CHUNK);
        for (fault, message) in [
            (Fault::Write(2 * CHUNK as u64), "Erasing"),
            (Fault::WriteAt(3 * CHUNK as u64), "Writing failed at 12"),
            (Fault::Sync(0), "Erasing"),
            (Fault::Sync(1), "Writing failed"),
            (Fault::Sync(2), "partition table failed"),
            (Fault::Read(CHUNK as u64), "Reading back"),
            (Fault::Lost(2 * CHUNK as u64), "counterfeit"),
            (Fault::DropCaches, "bypass the cache"),
        ] {
            let mut drive = Memory::new(CARD, fault);
            let (result, touched) = run(&raw, &mut drive);
            let err = result.unwrap_err().to_string();
            assert!(err.contains(message), "{fault:?}: {err}");
            assert!(touched);
            assert!(header_is_blank(&drive), "{fault:?}");
        }
    }

    #[test]
    fn cancelling_stops_and_clears_the_header() {
        let raw = sample(4 * CHUNK);
        let packed = gz(&raw);
        for stop_in in [Phase::Write, Phase::Verify] {
            let file = file(&packed);
            let cancel = AtomicBool::new(false);
            let phase = RefCell::new(Phase::Check);
            let emit = |event| match event {
                Event::Phase(p) => *phase.borrow_mut() = p,
                Event::Progress { .. } if *phase.borrow() == stop_in => {
                    cancel.store(true, Ordering::Relaxed)
                }
                _ => {}
            };
            let ctl = Control::new(&cancel, &emit);
            let mut image = Image::open(&file).unwrap();
            let manifest = image.preflight(&hash(&packed), u64::MAX, &ctl).unwrap();
            let mut drive = Memory::new(CARD, Fault::None);
            assert_eq!(flash(&mut drive, &mut image, &manifest, &ctl), Err(Error::Cancelled));
            assert!(header_is_blank(&drive), "{stop_in:?}");
        }
    }

    #[test]
    fn image_changed_after_the_check_is_never_completed() {
        let raw = sample(3 * CHUNK);
        let packed = gz(&raw);
        let path = file(&packed);
        let cancel = AtomicBool::new(false);
        let ctl = Control::new(&cancel, &|_| {});
        let mut image = Image::open(&path).unwrap();
        let manifest = image.preflight(&hash(&packed), u64::MAX, &ctl).unwrap();
        for swapped in [vec![7; raw.len()], sample(3 * CHUNK + 1), sample(2 * CHUNK)] {
            let swap = std::fs::write(&path, gz(&swapped));
            if cfg!(windows) {
                // The share mode of the open image already prevents this.
                assert!(swap.is_err());
                return;
            }
            swap.unwrap();
            let mut drive = Memory::new(CARD, Fault::None);
            let err = flash(&mut drive, &mut image, &manifest, &ctl).unwrap_err();
            assert!(err.to_string().contains("changed while"), "{err}");
            assert!(header_is_blank(&drive));
        }
    }
}
