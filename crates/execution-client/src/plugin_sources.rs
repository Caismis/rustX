use super::{ClientReply, PackageDirectory, ReadError, read_error, resolve_resource_entry};
use rustx_confined_fs::{Expectation, WriteTarget};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    path::{Component, Path},
};

const AUTHORITY_FILE: &str = ".rustx-skill-authority";

pub(super) fn directory_page(
    workspace: &PackageDirectory,
    after: Option<&str>,
    expected: Option<&str>,
) -> io::Result<ClientReply> {
    let path = Path::new(".agents/plugins");
    // Only an absent collection is an empty first page. Once opened, a
    // disappearing child or ancestor invalidates the entire observation.
    let changed = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            io::ErrorKind::AlreadyExists.into()
        }
        _ => error,
    };
    let root = match workspace.descend(path) {
        Err(error) if expected.is_some() => return Err(changed(error)),
        result => result?,
    };
    let before = root.entry_metadata(Path::new("")).map_err(changed)?;
    if expected.is_some_and(|revision| revision != before.revision) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let names = root
        .names_after(after, super::MAX_DIRECTORY_PAGE_ENTRIES)
        .map_err(changed)?;
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        let metadata = root.entry_metadata(Path::new(&name)).map_err(changed)?;
        entries.push(super::PageEntry {
            name,
            metadata: super::stamp(&metadata),
        });
    }
    root.verify().map_err(changed)?;
    if before != workspace.entry_metadata(path).map_err(changed)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(ClientReply::Directory {
        entries,
        revision: before.revision,
        next_offset: None,
        skipped: 0,
    })
}

pub(super) fn resolve_entry(
    workspace_root: &PackageDirectory,
    workspace: &Path,
    package: &Path,
    relative_path: &Path,
) -> ClientReply {
    let valid = package.strip_prefix(".agents/plugins").is_ok_and(|slot| {
        let mut parts = slot.components();
        matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none()
    });
    if !valid {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    match workspace_root.descend(package) {
        Ok(root) => resolve_resource_entry(&root, &workspace.join(package), relative_path),
        Err(error) => ClientReply::Error {
            kind: read_error(&error),
        },
    }
}

pub(super) fn authority(workspace_root: &PackageDirectory, workspace: &Path) -> io::Result<String> {
    let home = super::client_home_directory()
        .ok_or(io::ErrorKind::NotFound)?
        .canonicalize()?;
    let standing = PackageDirectory::open(&home)?;
    let mut local = [0; 32];
    let read = |local: &mut [u8; 32]| {
        let mut file = standing.file(Path::new(AUTHORITY_FILE))?;
        if file.metadata()?.len() != 32 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        file.read_exact(local)
    };
    match read(&mut local) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            getrandom::fill(&mut local).map_err(io::Error::other)?;
            let publish = || {
                WriteTarget::prepare(
                    standing.child(OsStr::new("."))?,
                    OsStr::new(AUTHORITY_FILE),
                    Vec::new(),
                    Expectation::Absent,
                )?
                .stage(|file| file.write_all(&local))?
                .publish()?
                .finish()
            };
            match publish() {
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => read(&mut local)?,
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    }
    let identity = workspace_root.entry_metadata(Path::new(""))?.identity;
    let mut digest = Sha256::new();
    digest.update(b"rustx workspace plugin authority v1\0");
    digest.update(local);
    digest.update((workspace.as_os_str().len() as u64).to_be_bytes());
    digest.update(workspace.as_os_str().as_encoded_bytes());
    digest.update(identity);
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn plugin_scale_directory_keyset_resumes_and_fences_membership_changes() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path().canonicalize().unwrap();
        let path = workspace.join(".agents/plugins");
        fs::create_dir_all(&path).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();
        let expected: Vec<_> = (0..257).map(|index| format!("plugin-{index:03}")).collect();
        for name in expected.iter().rev() {
            fs::create_dir(path.join(name)).unwrap();
        }
        let mut names = Vec::<String>::new();
        let mut observed = None;
        for count in [128, 128, 1] {
            let ClientReply::Directory {
                entries, revision, ..
            } = directory_page(&root, names.last().map(String::as_str), observed.as_deref())
                .unwrap()
            else {
                panic!("missing plugin page")
            };
            assert_eq!(entries.len(), count);
            names.extend(entries.into_iter().map(|entry| entry.name));
            observed = Some(revision);
        }
        assert_eq!(names, expected);
        fs::rename(&path, workspace.join("previous")).unwrap();
        assert_eq!(
            directory_page(&root, Some(&names[127]), observed.as_deref())
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        fs::create_dir(&path).unwrap();
        assert_eq!(
            directory_page(&root, Some(&names[127]), observed.as_deref())
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn plug641_p1_workspace_client_resolves_only_within_the_installation() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path().canonicalize().unwrap();
        let slot = Path::new(".agents/plugins/CAD installation");
        let package = workspace.join(slot);
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("manifest.json"), "contained").unwrap();
        fs::write(workspace.join("outside.json"), "outside the package").unwrap();
        let marker = Path::new("plugin.json");
        symlink("manifest.json", package.join(marker)).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();
        assert!(matches!(
            resolve_entry(&root, &workspace, slot, marker),
            ClientReply::ResourceEntry { relative_path, link_paths, .. }
                if relative_path == Path::new("manifest.json") && link_paths == [marker]
        ));
        fs::remove_file(package.join(marker)).unwrap();
        symlink(workspace.join("outside.json"), package.join(marker)).unwrap();
        assert!(matches!(
            resolve_entry(&root, &workspace, slot, marker),
            ClientReply::ResourceUnavailable { link_paths, unresolved_path: None }
                if link_paths == [marker]
        ));
        assert!(matches!(
            resolve_entry(&root, &workspace, Path::new(".agents"), marker),
            ClientReply::Error {
                kind: ReadError::Invalid
            }
        ));
    }
}
