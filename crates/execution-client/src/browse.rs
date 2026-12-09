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
use rustx_execution_protocol::transport::{EncodedRecord, encode_record};
use rustx_execution_protocol::{ClientReply, is_normalized_absolute_path};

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

fn list(
    path: PathBuf,
    home: &Path,
    filter: Option<&str>,
) -> Result<BrowseDirectory, DirectoryError> {
    if !absolute(&path) {
        return Err(DirectoryError::Invalid);
    }
    let filter = filter
        .filter(|filter| !filter.is_empty())
        .map(str::to_lowercase);
    let mut entries = Vec::new();
    let mut truncated = false;
    for item in fs::read_dir(&path).map_err(|error| directory_error(&error))? {
        let Ok(item) = item else { continue };
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if filter
            .as_ref()
            .is_some_and(|wanted| !name.to_lowercase().contains(wanted))
        {
            continue;
        }
        let Ok(kind) = item.file_type() else { continue };
        let symlink = kind.is_symlink();
        if !(kind.is_dir()
            || symlink && fs::metadata(item.path()).is_ok_and(|target| target.is_dir()))
        {
            continue;
        }
        entries.push(BrowseEntry {
            hidden: name.starts_with('.'),
            name,
            symlink,
        });
        if entries.len() == 2 * MAX_BROWSE_ENTRIES {
            // Keep only the sorted prefix's candidates between batches, while
            // still scanning the whole directory for late names and matches.
            entries.select_nth_unstable(MAX_BROWSE_ENTRIES);
            entries.truncate(MAX_BROWSE_ENTRIES);
            truncated = true;
        }
    }
    entries.sort_unstable();
    truncated |= entries.len() > MAX_BROWSE_ENTRIES;
    entries.truncate(MAX_BROWSE_ENTRIES);
    let mut breadcrumbs: Vec<_> = path.ancestors().map(Path::to_owned).collect();
    breadcrumbs.reverse();
    Ok(BrowseDirectory {
        path,
        home: home.to_owned(),
        breadcrumbs,
        entries,
        truncated,
    })
}

pub(super) fn list_record(
    path: PathBuf,
    home: &Path,
    filter: Option<&str>,
) -> io::Result<EncodedRecord> {
    let mut listing = match list(path, home, filter) {
        Ok(listing) => ClientReply::DirectoryListed(listing),
        Err(error) => return encode_record(&ClientReply::DirectoryError(error)),
    };
    while let ClientReply::DirectoryListed(page) = &listing {
        match encode_record(&listing) {
            Ok(record) => return Ok(record),
            Err(_) if page.entries.is_empty() => break,
            Err(_) => {
                let ClientReply::DirectoryListed(page) = &mut listing else {
                    unreachable!()
                };
                page.truncated = true;
                page.entries.truncate(page.entries.len() / 2);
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
        || name.contains(['/', '\\', '\0'])
    {
        return ClientReply::DirectoryError(DirectoryError::Invalid);
    }
    let path = parent.join(name);
    match fs::create_dir(&path) {
        Ok(()) => ClientReply::DirectoryCreated { path },
        Err(error) => ClientReply::DirectoryError(directory_error(&error)),
    }
}
