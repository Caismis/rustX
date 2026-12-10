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

// Leave space for the Product Host JSON envelope, including a maximum-width request ID.
const MAX_BROWSE_RECORD_BYTES: usize = MAX_RECORD_BYTES - 64;

fn keep_prefix(entries: &mut Vec<BrowseEntry>) {
    if entries.len() > MAX_BROWSE_ENTRIES {
        entries.select_nth_unstable_by(MAX_BROWSE_ENTRIES, |a, b| a.name.cmp(&b.name));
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
    // Scan every match for the hidden count and maintain independent prefixes
    // so hidden entries never displace a visible directory.
    let mut visible = Vec::new();
    let mut hidden_entries = Vec::new();
    let mut visible_count = 0;
    let mut hidden_count = 0;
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
        let hidden = name.starts_with('.');
        let (entries, count) = if hidden {
            (&mut hidden_entries, &mut hidden_count)
        } else {
            (&mut visible, &mut visible_count)
        };
        *count += 1;
        entries.push(BrowseEntry {
            name,
            hidden,
            symlink,
        });
        if entries.len() == 2 * MAX_BROWSE_ENTRIES {
            keep_prefix(entries);
        }
    }
    for entries in [&mut visible, &mut hidden_entries] {
        keep_prefix(entries);
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    }
    hidden_entries.truncate(MAX_BROWSE_ENTRIES - visible.len());
    let truncated = visible.len() < visible_count || hidden_entries.len() < hidden_count;
    visible.append(&mut hidden_entries);
    let mut breadcrumbs: Vec<_> = path.ancestors().map(Path::to_owned).collect();
    breadcrumbs.reverse();
    Ok(BrowseDirectory {
        path,
        home: home.to_owned(),
        breadcrumbs,
        entries: visible,
        hidden_count,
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
            Ok(record) if record.as_bytes().len() <= MAX_BROWSE_RECORD_BYTES => return Ok(record),
            _ if page.entries.is_empty() => break,
            _ => {
                let ClientReply::DirectoryListed(page) = &mut listing else {
                    unreachable!()
                };
                page.truncated = true;
                let visible = page.entries.partition_point(|entry| !entry.hidden);
                let hidden = page.entries.len() - visible;
                let limit = if hidden == 0 {
                    visible / 2
                } else {
                    visible + hidden / 2
                };
                page.entries.truncate(limit);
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
