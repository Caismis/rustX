use std::io::{Read, Seek, Write};
use std::sync::Arc;

pub const RESIDENT_BYTES: usize = 16_384;

#[derive(Debug)]
pub enum Bytes {
    Writing(Vec<u8>),
    Resident(Arc<[u8]>),
    Disk(Option<std::fs::File>),
}
impl Default for Bytes {
    fn default() -> Self {
        Self::Writing(Vec::new())
    }
}

pub fn directory(directory: &mut Option<tempfile::TempDir>) -> std::io::Result<&tempfile::TempDir> {
    if directory.is_none() {
        *directory = Some(tempfile::tempdir()?);
    }
    Ok(directory.as_ref().expect("Source directory initialized"))
}

impl Bytes {
    pub fn write(
        &mut self,
        input: &[u8],
        directory: &mut Option<tempfile::TempDir>,
    ) -> std::io::Result<usize> {
        let input = &input[..input.len().min(65_536)];
        match self {
            Self::Writing(bytes) if input.len() <= RESIDENT_BYTES - bytes.len() => {
                if !input.is_empty() && bytes.capacity() == 0 {
                    bytes.reserve_exact(RESIDENT_BYTES);
                }
                bytes.extend_from_slice(input);
                Ok(input.len())
            }
            Self::Writing(bytes) => {
                let directory = self::directory(directory)?;
                let mut file = std::fs::File::options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(directory.path().join("bytes"))?;
                file.write_all(bytes)?;
                #[cfg(test)]
                if !bytes.is_empty() {
                    record_write();
                }
                let count = file.write(input)?;
                #[cfg(any(test, feature = "test-hooks"))]
                record_write();
                *self = Self::Disk(Some(file));
                Ok(count)
            }
            Self::Disk(Some(file)) => {
                let count = file.write(input)?;
                #[cfg(any(test, feature = "test-hooks"))]
                record_write();
                Ok(count)
            }
            Self::Resident(_) | Self::Disk(None) => Err(std::io::Error::other("source sealed")),
        }
    }

    pub fn seal(&mut self) {
        match self {
            Self::Writing(bytes) => *self = Self::Resident(std::mem::take(bytes).into()),
            Self::Disk(file) => *file = None,
            Self::Resident(_) => {}
        }
    }

    pub fn reader(&self, directory: Option<&tempfile::TempDir>) -> std::io::Result<Reader> {
        match self {
            Self::Writing(bytes) => Ok(Reader::Memory(std::io::Cursor::new(Arc::from(
                bytes.as_slice(),
            )))),
            Self::Resident(bytes) => Ok(Reader::Memory(std::io::Cursor::new(bytes.clone()))),
            Self::Disk(handle) => {
                let file = match handle {
                    Some(file) => file.try_clone()?,
                    None => std::fs::File::open(
                        directory
                            .ok_or_else(|| std::io::Error::other("Source directory unavailable"))?
                            .path()
                            .join("bytes"),
                    )?,
                };
                #[cfg(test)]
                super::FILE_WORK.with(|work| {
                    let (writes, opens) = work.get();
                    work.set((writes, opens + 1));
                });
                Ok(Reader::File(file))
            }
        }
    }
}

#[cfg(any(test, feature = "test-hooks"))]
fn record_write() {
    super::FILE_WORK.with(|work| {
        let (writes, opens) = work.get();
        work.set((writes + 1, opens));
    });
}

pub enum Reader {
    Memory(std::io::Cursor<Arc<[u8]>>),
    File(std::fs::File),
}
impl Reader {
    pub fn read_exact_at(&self, output: &mut [u8], start: u64) -> std::io::Result<()> {
        match self {
            Self::Memory(cursor) => {
                let start = usize::try_from(start).map_err(|_| {
                    std::io::Error::other("Source offset exceeds platform capacity")
                })?;
                let end = start
                    .checked_add(output.len())
                    .ok_or_else(|| std::io::Error::other("Source range overflow"))?;
                let bytes = cursor
                    .get_ref()
                    .get(start..end)
                    .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
                output.copy_from_slice(bytes);
                Ok(())
            }
            Self::File(file) => {
                use std::os::unix::fs::FileExt as _;
                file.read_exact_at(output, start)
            }
        }
    }
}
impl Read for Reader {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Memory(cursor) => cursor.read(output),
            Self::File(file) => file.read(output),
        }
    }
}
impl Seek for Reader {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Memory(cursor) => cursor.seek(position),
            Self::File(file) => file.seek(position),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(crate::property_runs::Tier::Pure.config())]
        #[test]
        fn spill_and_reopen_preserve_each_byte(
            size in prop_oneof![16_382_usize..=16_386, 0_usize..=131_073],
            widths in prop::collection::vec(1_usize..=80_000, 1..8),
            pattern in prop::collection::vec(any::<u8>(), 1..64),
        ) {
            let expected: Vec<_> = pattern.into_iter().cycle().take(size).collect();
            let mut carrier = Bytes::default();
            let mut directory = None;
            let mut written = 0;
            for width in widths.into_iter().cycle() {
                if written == size { break; }
                let end = size.min(written + width);
                let n = carrier.write(&expected[written..end], &mut directory).unwrap();
                prop_assert!((1..=width.min(65_536)).contains(&n));
                written += n;
                prop_assert_eq!(directory.is_some(), written > 16_384);
            }
            carrier.seal();
            prop_assert!(carrier.write(b"late", &mut directory).is_err());
            let mut reader = carrier.reader(directory.as_ref()).unwrap();
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            prop_assert_eq!(&bytes, &expected);
            let start = size.saturating_sub(17);
            let mut tail = vec![0; size - start];
            carrier.reader(directory.as_ref()).unwrap().read_exact_at(&mut tail, start as u64).unwrap();
            prop_assert_eq!(&tail, &expected[start..]);
            prop_assert_eq!(reader.read_exact_at(&mut [0], size as u64).unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
        }
    }
}
