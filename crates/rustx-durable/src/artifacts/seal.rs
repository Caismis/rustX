//! Native settled-artifact evidence, retained by the original reservation owner.
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read as _, Seek as _};
use std::os::unix::fs::FileExt as _;

pub const CHUNK: usize = 65_536;
const CHUNK_U64: u64 = 65_536;
const HEADER_BYTES: usize = 64;
const HEADER: u64 = 64;
const MAGIC: &[u8; 8] = b"RTXART01";
const DOMAIN: &[u8] = b"rustx-artifact-seal-v1\0";

pub struct Seal {
    pub length: u64,
    count: u64,
    digest: [u8; 32],
    verified_pages: std::sync::OnceLock<Vec<[u8; 32]>>,
}

fn invalid() -> io::Error {
    io::Error::other("artifact settlement evidence unavailable")
}
fn count(length: u64) -> u64 {
    length.div_ceil(CHUNK_U64)
}
fn manifest_hash(length: u64, count: u64) -> Sha256 {
    let mut digest = Sha256::new();
    digest.update(DOMAIN);
    digest.update(length.to_le_bytes());
    digest.update(count.to_le_bytes());
    digest
}

pub(super) enum Expected<'a> {
    Native,
    Copy(&'a Seal),
    Capture { length: u64, sha256: [u8; 32] },
}

pub(super) fn settle(
    file: &mut File,
    reservation: &File,
    root: &std::path::Path,
    expected: &Expected<'_>,
) -> io::Result<[u8; 32]> {
    let length = file.metadata()?.len();
    let mut capture = match expected {
        Expected::Capture {
            length: source,
            sha256,
        } if *source == length => Some((Sha256::new(), *sha256)),
        Expected::Capture { .. } => return Err(invalid()),
        _ => None,
    };
    let count = count(length);
    let manifest_length = count
        .checked_mul(32)
        .and_then(|n| n.checked_add(HEADER))
        .ok_or_else(invalid)?;
    file.sync_all()?;
    reservation.set_len(HEADER)?;
    reservation.write_all_at(&[0; HEADER_BYTES], 0)?;
    file.seek(io::SeekFrom::Start(0))?;
    let mut buffer = vec![0; CHUNK];
    let mut offset = 0;
    let mut aggregate = manifest_hash(length, count);
    while offset < length {
        let size = usize::try_from((length - offset).min(CHUNK_U64)).map_err(|_| invalid())?;
        file.read_exact(&mut buffer[..size])?;
        if let Some((hash, _)) = &mut capture {
            hash.update(&buffer[..size]);
        }
        let digest = Sha256::digest(&buffer[..size]);
        reservation.write_all_at(&digest, HEADER + offset / CHUNK_U64 * 32)?;
        aggregate.update(digest);
        offset += u64::try_from(size).map_err(|_| invalid())?;
    }
    let mut extra = [0];
    if file.read(&mut extra)? != 0
        || file.metadata()?.len() != length
        || reservation.metadata()?.len() != manifest_length
    {
        return Err(invalid());
    }
    let digest: [u8; 32] = aggregate.finalize().into();
    if let Expected::Copy(original) = expected
        && (original.length != length || original.count != count || original.digest != digest)
    {
        return Err(invalid());
    }
    if let Some((hash, source)) = capture
        && <[u8; 32]>::from(hash.finalize()) != source
    {
        return Err(invalid());
    }
    reservation.sync_all()?;
    File::open(root)?.sync_all()?;
    #[cfg(test)]
    super::integrity_tests::before_seal_header(root)?;
    let mut header = [0; HEADER_BYTES];
    header[..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(&length.to_le_bytes());
    header[16..24].copy_from_slice(&count.to_le_bytes());
    header[24..56].copy_from_slice(&digest);
    reservation.write_all_at(&header, 0)?;
    reservation.sync_all()?;
    Ok(digest)
}

impl Seal {
    /// Digest of the length, chunk count and ordered SHA-256 chunk digests.
    #[must_use]
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    pub(super) fn verify_range_chunk(
        &self,
        reservation: &File,
        offset: u64,
        bytes: &[u8],
    ) -> io::Result<()> {
        if offset >= self.length
            || !offset.is_multiple_of(CHUNK_U64)
            || bytes.len() as u64 != (self.length - offset).min(CHUNK_U64)
        {
            return Err(invalid());
        }
        let expected = Sha256::digest(bytes);
        let position = offset / CHUNK_U64 * 32;
        let mut aggregate = manifest_hash(self.length, self.count);
        let mut buffer = vec![0; CHUNK];
        let mut start = 0;
        let length = self.count * 32;
        if let Some(pages) = self.verified_pages.get() {
            let page = position / CHUNK_U64;
            let start = page * CHUNK_U64;
            let size = usize::try_from((length - start).min(CHUNK_U64)).map_err(|_| invalid())?;
            let index = usize::try_from(position - start).map_err(|_| invalid())?;
            reservation.read_exact_at(&mut buffer[..size], HEADER + start)?;
            if Sha256::digest(&buffer[..size])[..] != pages[page as usize]
                || buffer[index..index + 32] != expected[..]
            {
                return Err(invalid());
            }
            return Ok(());
        }
        let mut pages = Vec::new();
        while start < length {
            let size = usize::try_from((length - start).min(CHUNK_U64)).map_err(|_| invalid())?;
            reservation.read_exact_at(&mut buffer[..size], HEADER + start)?;
            if (start..start + size as u64).contains(&position) {
                let index = usize::try_from(position - start).map_err(|_| invalid())?;
                if buffer[index..index + 32] != expected[..] {
                    return Err(invalid());
                }
            }
            pages.push(Sha256::digest(&buffer[..size]).into());
            aggregate.update(&buffer[..size]);
            start += size as u64;
        }
        if aggregate.finalize()[..] != self.digest {
            return Err(invalid());
        }
        let _ = self.verified_pages.set(pages);
        Ok(())
    }

    pub fn read(reservation: &File, length: u64) -> io::Result<Self> {
        if !reservation.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut header = [0; HEADER_BYTES];
        reservation.read_exact_at(&mut header, 0)?;
        if &header[..8] != MAGIC || header[56..].iter().any(|b| *b != 0) {
            return Err(invalid());
        }
        let sealed_length = u64::from_le_bytes(header[8..16].try_into().map_err(|_| invalid())?);
        let chunks = u64::from_le_bytes(header[16..24].try_into().map_err(|_| invalid())?);
        let expected = chunks
            .checked_mul(32)
            .and_then(|n| n.checked_add(HEADER))
            .ok_or_else(invalid)?;
        if sealed_length != length
            || chunks != count(length)
            || expected != reservation.metadata()?.len()
        {
            return Err(invalid());
        }
        Ok(Self {
            length,
            count: chunks,
            verified_pages: std::sync::OnceLock::new(),
            digest: header[24..56].try_into().map_err(|_| invalid())?,
        })
    }
    pub fn verify(
        &self,
        reservation: &File,
        verification: &mut Verification,
        offset: u64,
        bytes: &[u8],
    ) -> io::Result<[u8; 32]> {
        if offset != verification.next {
            return Err(invalid());
        }
        if offset >= self.length
            || !offset.is_multiple_of(CHUNK_U64)
            || u64::try_from(bytes.len()).map_err(|_| invalid())?
                != (self.length - offset).min(CHUNK_U64)
        {
            return Err(invalid());
        }
        let mut expected = [0; 32];
        let position = (offset / CHUNK_U64)
            .checked_mul(32)
            .and_then(|n| n.checked_add(HEADER))
            .ok_or_else(invalid)?;
        reservation.read_exact_at(&mut expected, position)?;
        let actual: [u8; 32] = Sha256::digest(bytes).into();
        if actual != expected {
            return Err(invalid());
        }
        verification.aggregate.update(expected);
        verification.next = offset
            .checked_add(u64::try_from(bytes.len()).map_err(|_| invalid())?)
            .ok_or_else(invalid)?;
        Ok(expected)
    }
    #[must_use]
    pub fn verification(&self) -> Verification {
        Verification {
            aggregate: manifest_hash(self.length, self.count),
            next: 0,
        }
    }
    pub fn check_complete(&self, verification: Verification) -> io::Result<()> {
        if verification.next != self.length {
            return Err(invalid());
        }
        let actual: [u8; 32] = verification.aggregate.finalize().into();
        if actual != self.digest {
            return Err(invalid());
        }
        Ok(())
    }
}

/// One sequential native-artifact verification; callers cannot skip/reorder chunks.
pub struct Verification {
    aggregate: Sha256,
    next: u64,
}
