//! Conditional directory publication for small, editable tool packages.
use super::super::{
    PERMISSIONS_FILE, PackageDirectory, REQUIREMENTS_FILE, SERVER_FILE, hex_digest,
};
use nix::fcntl::{Flock, FlockArg};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

pub(super) type Files = BTreeMap<String, String>;
const MAX_BYTES: usize = 128 * 1024;
const MAX_FILES: usize = 64;
fn valid(file: &str) -> bool {
    matches!(file, PERMISSIONS_FILE | REQUIREMENTS_FILE)
        || file.strip_suffix(".py").is_some_and(|s| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}
fn read(dir: &PackageDirectory) -> io::Result<Files> {
    let mut files = Files::new();
    let mut remaining = MAX_BYTES;
    for path in dir.names(MAX_FILES)? {
        let name = path
            .to_str()
            .filter(|n| valid(n))
            .ok_or_else(|| io::Error::other("Open this package in an external editor"))?;
        let mut text = String::new();
        dir.file(&path)?
            .take(remaining as u64 + 1)
            .read_to_string(&mut text)?;
        remaining = remaining
            .checked_sub(text.len())
            .ok_or(io::ErrorKind::FileTooLarge)?;
        files.insert(name.to_string(), text);
    }
    dir.verify()?;
    Ok(files)
}
pub(super) fn load(path: &Path) -> io::Result<Files> {
    read(&PackageDirectory::open(path)?)
}
pub(super) fn revision(files: &Files) -> String {
    let mut hash = Sha256::new();
    for (path, source) in files {
        for field in [path, source] {
            hash.update((field.len() as u64).to_be_bytes());
            hash.update(field.as_bytes());
        }
    }
    hex_digest(&hash.finalize())
}

fn child(parent: &PackageDirectory, name: &str) -> io::Result<PackageDirectory> {
    match fs::mkdirat(parent.descriptor(), name, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(e) => return Err(e.into()),
    }
    parent.child(name.as_ref())
}
pub(super) fn ensure_user_root(root: &Path) -> io::Result<()> {
    if let Some(home) = root.parent()
        && root.file_name().is_some_and(|name| name == "rustx")
    {
        child(&PackageDirectory::open(home)?, "rustx")?;
    }
    Ok(())
}

fn stage(
    dir: &PackageDirectory,
    files: &Files,
    previous: Option<&PackageDirectory>,
) -> io::Result<()> {
    if files.len() > MAX_FILES
        || !files.contains_key(SERVER_FILE)
        || !files.contains_key(REQUIREMENTS_FILE)
        || files.iter().any(|(key, v)| !valid(key) || v.contains('\0'))
        || files.values().map(String::len).sum::<usize>() > MAX_BYTES
    {
        return Err(io::Error::other("Invalid or oversized Python package"));
    }
    for (key, value) in files {
        let mut mode = Mode::RUSR | Mode::WUSR;
        if let Some(package) = previous {
            match fs::statat(
                package.descriptor(),
                key.as_str(),
                AtFlags::SYMLINK_NOFOLLOW,
            ) {
                Ok(stat) => mode |= Mode::from_raw_mode(stat.st_mode) & Mode::XUSR,
                Err(rustix::io::Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let fd = fs::openat(
            dir.descriptor(),
            key.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        )?;
        let mut out = File::from(fd);
        out.write_all(value.as_bytes())?;
        out.sync_all()?;
    }
    Ok(())
}

pub(super) fn publish(
    root: &Path,
    name: &str,
    expected: Option<&str>,
    new: Option<&Files>,
) -> io::Result<()> {
    let base = PackageDirectory::open(
        root.parent()
            .and_then(Path::parent)
            .ok_or(io::ErrorKind::InvalidInput)?,
    )?;
    let agents = child(&base, ".agents")?;
    let tools = child(&agents, "tools")?;
    let fd = tools.descriptor();
    let _collection = Flock::lock(fd.try_clone()?, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, error)| io::Error::from(error))?;
    let stale = || io::Error::other("Python package changed. Reload before saving.");
    let old = expected
        .map(|rev| {
            let files = read(&tools.child(name.as_ref())?)?;
            if revision(&files) != rev {
                return Err(stale());
            }
            Ok(files)
        })
        .transpose()?;
    if new == old.as_ref() {
        return Ok(());
    }
    let tmp = format!(
        ".python-{}",
        rustx_execution_protocol::process::OperationId::new().as_u128()
    );
    let parent = agents.descriptor();
    fs::mkdirat(parent, tmp.as_str(), Mode::RWXU)?;
    let staged = agents.child(tmp.as_ref())?;
    let result = (|| {
        if let Some(files) = new {
            let previous = old
                .as_ref()
                .map(|_| tools.child(name.as_ref()))
                .transpose()?;
            stage(&staged, files, previous.as_ref())?;
        }
        staged.verify()?;
        tools.verify()?;
        if let Some(previous) = &old
            && read(&tools.child(name.as_ref())?)? != *previous
        {
            return Err(stale());
        }
        if new.is_none() {
            fs::unlinkat(parent, tmp.as_str(), AtFlags::REMOVEDIR)?;
            fs::renameat_with(fd, name, parent, tmp.as_str(), RenameFlags::NOREPLACE)?;
        } else {
            fs::renameat_with(
                parent,
                tmp.as_str(),
                fd,
                name,
                if old.is_some() {
                    RenameFlags::EXCHANGE
                } else {
                    RenameFlags::NOREPLACE
                },
            )?;
        }
        Ok(())
    })();
    // Never recursively remove unknown contents or follow a replaced path.
    if let Ok(retired) = agents.child(tmp.as_ref()) {
        let discard = if result.is_ok() { old.as_ref() } else { new };
        if let Some(files) = discard
            && (result.is_err() || read(&retired).as_ref().ok() == Some(files))
        {
            for key in files.keys().filter(|key| valid(key)) {
                let _ = fs::unlinkat(retired.descriptor(), key.as_str(), AtFlags::empty());
            }
        }
        let _ = fs::unlinkat(parent, tmp.as_str(), AtFlags::REMOVEDIR);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn sample() -> Files {
        Files::from([
            (SERVER_FILE.into(), "print(1)".into()),
            (REQUIREMENTS_FILE.into(), String::new()),
        ])
    }

    #[test]
    fn editor_revisions_cover_create_edit_conflict_and_delete() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".agents/tools");
        let path = root.join("demo");
        let first = sample();
        publish(&root, "demo", None, Some(&first)).unwrap();
        assert_eq!(load(&path).unwrap(), first);
        let revision1 = revision(&first);
        assert!(publish(&root, "demo", None, Some(&first)).is_err());
        let mut second = first;
        second.insert("metrics.py".into(), "n = 1".into());
        publish(&root, "demo", Some(&revision1), Some(&second)).unwrap();
        assert!(publish(&root, "demo", Some(&revision1), None).is_err());
        assert!(publish(&root, "demo", Some(&revision1), Some(&sample())).is_err());
        assert_eq!(load(&path).unwrap(), second);
        publish(&root, "demo", Some(&revision(&second)), None).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn editor_never_replaces_foreign_files_or_follows_links() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".agents/tools");
        let mut files = sample();
        let original = revision(&files);
        files.insert("../escape.py".into(), "x".into());
        assert!(publish(&root, "demo", None, Some(&files)).is_err());
        assert!(!root.join("demo").exists());
        publish(&root, "demo", None, Some(&sample())).unwrap();
        let target = home.path().join("secret");
        std::fs::write(&target, "secret").unwrap();
        symlink(&target, root.join("demo/extra.py")).unwrap();
        assert!(load(&root.join("demo")).is_err());
        assert!(publish(&root, "demo", Some(&original), None).is_err());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "secret");
        symlink(home.path(), root.join("alias")).unwrap();
        assert!(publish(&root, "alias", Some(&original), Some(&sample())).is_err());
    }

    #[test]
    fn preserve_executable_helper() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".agents/tools");
        let mut first = Files::from([
            (SERVER_FILE.into(), "pass".into()),
            (REQUIREMENTS_FILE.into(), String::new()),
            (
                "helper.py".into(),
                "#!/usr/bin/env python3\nprint(1)".into(),
            ),
        ]);
        publish(&root, "demo", None, Some(&first)).unwrap();
        let helper = root.join("demo/helper.py");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let before = revision(&load(&root.join("demo")).unwrap());
        first.insert(SERVER_FILE.into(), "print(2)".into());
        publish(&root, "demo", Some(&before), Some(&first)).unwrap();
        assert_eq!(
            std::fs::metadata(helper).unwrap().permissions().mode() & 0o100,
            0o100
        );
    }
}
