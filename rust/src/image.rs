//! The gzip-compressed disk image.
//!
//! [`Image::preflight`] authenticates the compressed file and records the hash
//! of every raw chunk. The engine compares each chunk with that record before
//! writing it, so a file that changes afterwards is noticed in time. The
//! record is made from bytes which were authenticated themselves: the file
//! belongs to the unprivileged user and may change between two reads.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use flate2::bufread::MultiGzDecoder;
use sha2::{Digest, Sha256};

use crate::protocol::Control;
use crate::{Error, Result, human_size, platform};

/// Unit of reading, writing and verifying.
pub const CHUNK: usize = 4 << 20;
/// Writes are padded to this size; it is a multiple of every sector size in use.
pub const BLOCK: usize = 4096;

pub type Hash = [u8; 32];

pub fn hash(data: &[u8]) -> Hash {
    Sha256::digest(data).into()
}

/// Parses a SHA-256 written as 64 hexadecimal digits.
pub fn parse_hash(text: &str) -> Option<Hash> {
    let digits = text.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(digits.as_chunks::<2>().0) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        *byte = (high << 4 | low) as u8;
    }
    Some(out)
}

/// The verified contents of an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub raw_len: u64,
    /// Hash of every [`CHUNK`]; the last one covers its zero padding too.
    pub chunks: Vec<Hash>,
}

impl Manifest {
    /// Bytes that end up on the drive, including the padding.
    pub fn padded_len(&self) -> u64 {
        self.raw_len.next_multiple_of(BLOCK as u64)
    }
}

pub struct Image {
    file: File,
}

impl Image {
    pub fn open(path: &Path) -> Result<Self> {
        let what = || format!("Cannot open the image {}", path.display());
        let file = platform::open_image(path).map_err(|e| Error::io(what(), e))?;
        let meta = file.metadata().map_err(|e| Error::io(what(), e))?;
        if !meta.is_file() {
            return Err(Error::msg(format!("{} is not a regular file.", path.display())));
        }
        Ok(Self { file })
    }

    /// Checks the published SHA-256 and that the whole image decompresses and
    /// fits into `capacity`. Nothing is written.
    pub fn preflight(&mut self, expected: &Hash, capacity: u64, ctl: &Control) -> Result<Manifest> {
        let total = self.file.metadata().map_err(read_error)?.len();
        self.rewind()?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0; CHUNK];
        let mut done = 0;
        loop {
            ctl.check()?;
            let n = fill(&mut self.file, &mut buf).map_err(read_error)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            done += n as u64;
            ctl.progress(done / 2, total);
        }
        let actual: Hash = hasher.finalize().into();
        if actual != *expected {
            return Err(Error::msg(
                "SHA-256 mismatch: the image is damaged or was changed. Nothing was written.",
            ));
        }

        self.rewind()?;
        let mut source = Hashed { file: &self.file, hasher: Sha256::new() };
        let mut raw = Raw::new(&mut source);
        let mut manifest = Manifest { raw_len: 0, chunks: Vec::new() };
        loop {
            ctl.check()?;
            let n = raw.next(&mut buf)?;
            if n == 0 {
                break;
            }
            if !manifest.raw_len.is_multiple_of(CHUNK as u64) {
                unreachable!("only the last chunk may be short");
            }
            manifest.raw_len += n as u64;
            manifest.chunks.push(hash(&buf[..n.next_multiple_of(BLOCK)]));
            if manifest.padded_len() > capacity {
                return Err(Error::msg(format!(
                    "The image does not fit: it needs more than the {} this drive holds. \
                     Nothing was written.",
                    human_size(capacity)
                )));
            }
            let read = (&self.file).stream_position().map_err(read_error)?;
            ctl.progress(done / 2 + read / 2, total);
        }
        let actual: Hash = source.hasher.finalize().into();
        if actual != *expected {
            return Err(Error::msg(
                "The image changed while it was being checked. Nothing was written.",
            ));
        }
        if manifest.raw_len == 0 {
            return Err(Error::msg("The image is empty. Nothing was written."));
        }
        Ok(manifest)
    }

    /// Decompresses the image again from the start.
    pub fn raw(&mut self) -> Result<Raw<&File>> {
        self.rewind()?;
        Ok(Raw::new(&self.file))
    }

    fn rewind(&mut self) -> Result<()> {
        self.file.seek(SeekFrom::Start(0)).map_err(read_error)?;
        Ok(())
    }
}

/// Hashes the compressed data the decompressor receives.
struct Hashed<'a> {
    file: &'a File,
    hasher: Sha256,
}

impl Read for Hashed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}

/// Decompressed image data.
pub struct Raw<R: Read>(MultiGzDecoder<BufReader<R>>);

impl<R: Read> Raw<R> {
    fn new(source: R) -> Self {
        Self(MultiGzDecoder::new(BufReader::with_capacity(256 << 10, source)))
    }

    /// Reads the next chunk and zeroes the padding after a short one.
    /// Returns the number of image bytes; 0 at the end.
    pub fn next(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n =
            fill(&mut self.0, buf).map_err(|e| Error::io("The image cannot be decompressed", e))?;
        let padded = n.next_multiple_of(BLOCK);
        buf[n..padded].fill(0);
        Ok(n)
    }
}

fn read_error(err: io::Error) -> Error {
    Error::io("Cannot read the image", err)
}

/// Reads until `buf` is full or the source ends.
fn fill(source: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match source.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(read) => n += read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    pub(crate) fn gz(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    /// Repeatable data that differs between chunks.
    pub(crate) fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i / 7 + i / CHUNK * 31 + 1) as u8).collect()
    }

    pub(crate) fn file(data: &[u8]) -> tempfile::TempPath {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(data).unwrap();
        file.flush().unwrap();
        file.into_temp_path()
    }

    fn check(data: &[u8], expected: &Hash, capacity: u64) -> Result<Manifest> {
        let file = file(data);
        let cancel = AtomicBool::new(false);
        Image::open(&file)?.preflight(expected, capacity, &Control::new(&cancel, &|_| {}))
    }

    #[test]
    fn records_length_and_padded_chunks() {
        let raw = sample(CHUNK + 1000);
        let packed = gz(&raw);
        let manifest = check(&packed, &hash(&packed), 1 << 30).unwrap();
        assert_eq!(manifest.raw_len, raw.len() as u64);
        assert_eq!(manifest.padded_len(), (CHUNK + BLOCK) as u64);
        let mut tail = raw[CHUNK..].to_vec();
        tail.resize(BLOCK, 0);
        assert_eq!(manifest.chunks, [hash(&raw[..CHUNK]), hash(&tail)]);
    }

    #[test]
    fn reads_every_gzip_member() {
        let raw = sample(20_000);
        let packed = [gz(&raw[..9_000]), gz(&raw[9_000..])].concat();
        let manifest = check(&packed, &hash(&packed), 1 << 30).unwrap();
        assert_eq!(manifest.raw_len, raw.len() as u64);
    }

    #[test]
    fn refuses_damaged_images() {
        let packed = gz(&sample(50_000));
        let mut flipped = packed.clone();
        flipped[100] ^= 1;
        assert!(
            check(&flipped, &hash(&packed), 1 << 30).unwrap_err().to_string().contains("SHA-256")
        );
        // Correct checksum, but truncated, with trailing garbage, or not gzip.
        let short = &packed[..packed.len() - 5];
        assert!(check(short, &hash(short), 1 << 30).is_err());
        let long = [&packed[..], b"garbage"].concat();
        assert!(check(&long, &hash(&long), 1 << 30).is_err());
        assert!(check(b"plain", &hash(b"plain"), 1 << 30).is_err());
        let empty = gz(b"");
        assert!(check(&empty, &hash(&empty), 1 << 30).unwrap_err().to_string().contains("empty"));
    }

    /// Windows prevents this with the share mode of the open file.
    #[cfg(unix)]
    #[test]
    fn refuses_an_image_replaced_between_the_two_reads() {
        let packed = gz(&sample(50_000));
        let path = file(&packed);
        let swap = |_| std::fs::write(&path, gz(&[7; 50_000])).unwrap();
        let cancel = AtomicBool::new(false);
        let ctl = Control::new(&cancel, &swap);
        let err =
            Image::open(&path).unwrap().preflight(&hash(&packed), u64::MAX, &ctl).unwrap_err();
        assert!(err.to_string().contains("changed while"), "{err}");
    }

    #[test]
    fn image_must_fit_including_padding() {
        let packed = gz(&sample(BLOCK + 1));
        assert!(check(&packed, &hash(&packed), 2 * BLOCK as u64).is_ok());
        let err = check(&packed, &hash(&packed), 2 * BLOCK as u64 - 512).unwrap_err();
        assert!(err.to_string().contains("does not fit"), "{err}");
    }

    #[test]
    fn hash_text_is_strict() {
        let text = "ab".repeat(32);
        assert_eq!(parse_hash(&text), Some([0xab; 32]));
        assert_eq!(parse_hash(&text.to_uppercase()), Some([0xab; 32]));
        assert_eq!(parse_hash(&text[1..]), None);
        assert_eq!(parse_hash(&format!("+{}", &text[1..])), None);
        assert_eq!(parse_hash(""), None);
    }
}
