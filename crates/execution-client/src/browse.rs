//! Physical directory operations that need only the machine connection.

use std::{
    fs, io,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use rustx_execution_protocol::machine::{
    BrowseDirectory, BrowseEntry, DirectoryError, DirectoryIdentity, MAX_BROWSE_ENTRIES,
    ResolvedDirectory,
};
use rustx_execution_protocol::transport::{EncodedRecord, MAX_RECORD_BYTES, encode_record};
use rustx_execution_protocol::{ClientReply, is_normalized_absolute_path};
use sha2::{Digest, Sha256};

// Leave space for the Product Host JSON envelope, including a maximum-width request ID.
const MAX_BROWSE_RECORD_BYTES: usize = MAX_RECORD_BYTES - 64;

fn order(entry: &BrowseEntry) -> (bool, &str) {
    (entry.hidden, &entry.name)
}

fn keep_prefix(entries: &mut Vec<BrowseEntry>) {
    if entries.len() > MAX_BROWSE_ENTRIES {
        entries.select_nth_unstable_by(MAX_BROWSE_ENTRIES, |a, b| order(a).cmp(&order(b)));
        entries.truncate(MAX_BROWSE_ENTRIES);
    }
}

pub(super) fn absolute(path: &Path) -> bool {
    is_normalized_absolute_path(path) && !path.as_os_str().as_encoded_bytes().contains(&0)
}

fn directory_error(error: &io::Error) -> DirectoryError {
    match error.kind() {
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => DirectoryError::Invalid,
        io::ErrorKind::NotFound => DirectoryError::NotFound,
        io::ErrorKind::NotADirectory => DirectoryError::NotADirectory,
        io::ErrorKind::AlreadyExists => DirectoryError::AlreadyExists,
        io::ErrorKind::PermissionDenied => DirectoryError::PermissionDenied,
        _ => DirectoryError::Unavailable,
    }
}

fn revision(path: &Path) -> Result<[u64; 4], DirectoryError> {
    let meta = fs::metadata(path).map_err(|error| directory_error(&error))?;
    Ok([
        meta.dev(),
        meta.ino(),
        meta.ctime().cast_unsigned(),
        meta.ctime_nsec().cast_unsigned(),
    ])
}

fn continuation(digest: &Sha256, name: &str) -> String {
    format!("{:x}:{name}", digest.clone().chain_update(name).finalize())
}

fn list(
    path: PathBuf,
    home: &Path,
    filter: Option<&str>,
    cursor: Option<&str>,
) -> Result<(BrowseDirectory, Sha256), DirectoryError> {
    if !absolute(&path) {
        return Err(DirectoryError::Invalid);
    }
    let filter = filter
        .filter(|filter| !filter.is_empty())
        .map(str::to_lowercase);
    let before = revision(&path)?;
    let after = match cursor {
        Some(token) => {
            let (_, name) = token.split_once(':').ok_or(DirectoryError::Invalid)?;
            Some((name.starts_with('.'), name))
        }
        None => None,
    };
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(filter.as_deref().unwrap_or_default());
    for value in before {
        digest.update(value.to_le_bytes());
    }
    // Directory iteration order is unspecified. Include matching symlink targets
    // entering or leaving the listing even when the parent timestamp is unchanged.
    let mut matches = [0_u8; 32];
    let mut entries = Vec::new();
    let mut remaining = 0;
    let mut hidden_count = 0;
    for item in fs::read_dir(&path).map_err(|error| directory_error(&error))? {
        let item = item.map_err(|error| directory_error(&error))?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if filter
            .as_ref()
            .is_some_and(|wanted| !name.to_lowercase().contains(wanted))
        {
            continue;
        }
        let kind = item.file_type().map_err(|error| directory_error(&error))?;
        let symlink = kind.is_symlink();
        if !(kind.is_dir()
            || symlink && fs::metadata(item.path()).is_ok_and(|target| target.is_dir()))
        {
            continue;
        }
        let hidden = name.starts_with('.');
        let hash = Sha256::new()
            .chain_update([u8::from(symlink)])
            .chain_update(&name)
            .finalize();
        for (byte, value) in matches.iter_mut().zip(hash) {
            *byte ^= value;
        }
        hidden_count += usize::from(hidden);
        let entry = BrowseEntry {
            name,
            hidden,
            symlink,
        };
        if after.is_some_and(|last| order(&entry) <= last) {
            continue;
        }
        remaining += 1;
        entries.push(entry);
        if entries.len() == 2 * MAX_BROWSE_ENTRIES {
            keep_prefix(&mut entries);
        }
    }
    keep_prefix(&mut entries);
    entries.sort_unstable_by(|a, b| order(a).cmp(&order(b)));
    digest.update(matches);
    if before != revision(&path)?
        || after.is_some_and(|(_, name)| Some(continuation(&digest, name).as_str()) != cursor)
    {
        return Err(DirectoryError::Changed);
    }
    let next_cursor = entries
        .last()
        .filter(|_| entries.len() < remaining)
        .map(|entry| continuation(&digest, &entry.name));
    let mut breadcrumbs: Vec<_> = path.ancestors().map(Path::to_owned).collect();
    breadcrumbs.reverse();
    Ok((
        BrowseDirectory {
            path,
            home: home.to_owned(),
            breadcrumbs,
            entries,
            hidden_count,
            next_cursor,
        },
        digest,
    ))
}

pub(super) fn list_record(
    path: PathBuf,
    home: &Path,
    filter: Option<&str>,
    cursor: Option<&str>,
) -> io::Result<EncodedRecord> {
    let (page, digest) = match list(path, home, filter, cursor) {
        Ok(result) => result,
        Err(error) => return encode_record(&ClientReply::DirectoryError(error)),
    };
    let mut listing = ClientReply::DirectoryListed(page);
    while let ClientReply::DirectoryListed(page) = &listing {
        match encode_record(&listing) {
            Ok(record) if record.as_bytes().len() <= MAX_BROWSE_RECORD_BYTES => return Ok(record),
            _ if page.entries.len() <= 1 => break,
            _ => {
                let ClientReply::DirectoryListed(page) = &mut listing else {
                    unreachable!()
                };
                page.entries.truncate(page.entries.len() / 2);
                page.next_cursor = page
                    .entries
                    .last()
                    .map(|entry| continuation(&digest, &entry.name));
            }
        }
    }
    encode_record(&ClientReply::DirectoryError(DirectoryError::Unavailable))
}

pub(super) fn resolve(path: &Path) -> ClientReply {
    fn resolve_directory(path: &Path) -> Result<ResolvedDirectory, DirectoryError> {
        if !absolute(path) {
            return Err(DirectoryError::Invalid);
        }
        let path = path
            .canonicalize()
            .map_err(|error| directory_error(&error))?;
        let metadata = fs::symlink_metadata(&path).map_err(|error| directory_error(&error))?;
        if !metadata.is_dir() {
            return Err(DirectoryError::NotADirectory);
        }
        Ok(ResolvedDirectory {
            path,
            identity: DirectoryIdentity {
                device: metadata.dev().into(),
                inode: metadata.ino().into(),
            },
        })
    }
    resolve_directory(path).map_or_else(ClientReply::DirectoryError, ClientReply::DirectoryResolved)
}

pub(super) fn create(parent: &Path, name: &str) -> ClientReply {
    if !absolute(parent)
        || name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(|ch| ch == '\0' || std::path::is_separator(ch))
    {
        return ClientReply::DirectoryError(DirectoryError::Invalid);
    }
    let path = parent.join(name);
    match fs::create_dir(&path) {
        Ok(()) => ClientReply::DirectoryCreated { path },
        Err(error) => ClientReply::DirectoryError(directory_error(&error)),
    }
}
