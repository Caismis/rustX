//! Server-owned, descriptor-relative storage. No paths from an Execution Client.
use super::{Grant, Outcome, Result, Saved};
use rustix::fs::{self, AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

const NAME: &str = "mcp-auth.json";
const TEMP: &str = ".mcp-auth.tmp";
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const SAFE: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Records {
    entries: BTreeMap<String, Saved>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bearers: BTreeMap<String, String>,
    // No secrets. A late callback must not undo a disconnect in another process.
    revisions: BTreeMap<String, String>,
}

struct Directory(File);

fn check(file: &File, directory: bool, private: bool) -> io::Result<()> {
    let m = file.metadata()?;
    let permissions = m.mode() & 0o7777;
    let mode = if directory { 0o700 } else { 0o600 };
    if m.uid() != nix::unistd::Uid::effective().as_raw()
        || (if directory {
            !m.is_dir()
        } else {
            !m.is_file() || m.nlink() != 1
        })
        || (private && permissions != mode)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

impl Directory {
    fn open(home: &Path) -> io::Result<Self> {
        if !home.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = SAFE | OFlags::DIRECTORY | OFlags::RDONLY;
        let mut dir = File::from(fs::open(home, flags, Mode::empty())?);
        check(&dir, true, false)?;
        // Only credentials is private. Keep the product directory's normal umask.
        for (part, mode) in [
            ("rustx", Mode::from_raw_mode(0o777)),
            ("credentials", Mode::RWXU),
        ] {
            match fs::mkdirat(&dir, part, mode) {
                Ok(()) => dir.sync_all()?,
                Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            dir = File::from(fs::openat(&dir, part, flags, Mode::empty())?);
            check(&dir, true, part == "credentials")?;
        }
        let dir = Self(dir);
        // Only the document writer may own the staging file. If it died
        // before rename, remove its private copy on the next open.
        match dir.file(TEMP, OFlags::RDONLY) {
            Ok(_) => {
                let _lock = dir.lock(".mcp-auth.lock")?;
                match fs::unlinkat(&dir.0, TEMP, AtFlags::empty()) {
                    Ok(()) => dir.0.sync_all()?,
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(dir)
    }
    fn file(&self, name: &str, flags: OFlags) -> io::Result<File> {
        let file = File::from(fs::openat(
            &self.0,
            name,
            SAFE | flags,
            Mode::RUSR | Mode::WUSR,
        )?);
        check(&file, false, true)?;
        Ok(file)
    }
    fn lock(&self, name: &str) -> io::Result<File> {
        let file = self.file(name, OFlags::CREATE | OFlags::RDWR)?;
        file.lock()?;
        Ok(file)
    }
    fn read(&self) -> Result<Records> {
        let file = match self.file(NAME, OFlags::RDONLY) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Records::default()),
            Err(_) => return Err(Outcome::StorageUnavailable),
        };
        let mut data = vec![];
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|_| Outcome::StorageUnavailable)?;
        if data.len() as u64 > MAX_BYTES {
            return Err(Outcome::StorageCorrupt);
        }
        serde_json::from_slice(&data).map_err(|_| Outcome::StorageCorrupt)
    }
    fn write(&self, data: &Records) -> io::Result<()> {
        let bytes = serde_json::to_vec(data)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }

        let mut file = self.file(TEMP, OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY)?;
        let mut write = || -> io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::renameat(&self.0, TEMP, &self.0, NAME)?;
            self.0.sync_all()
        };
        let result = write();
        if result.is_err() {
            let _ = fs::unlinkat(&self.0, TEMP, AtFlags::empty());
        }
        result
    }
}

// One byte of the SHA-256 account key selects a stable lock stripe. Bound the
// file count without ever unlinking a lock another process may have opened.
// Only refreshes sharing a stripe contend across a network exchange.
pub(super) struct Account {
    dir: Directory,
    key: String,
    _lock: File,
    pub(super) revision: Option<String>,
}

impl Grant {
    fn open_account(&self) -> io::Result<Account> {
        let dir = Directory::open(&self.home)?;
        let lock = dir.file(
            &format!(".mcp-auth-{}.lock", &self.key[..2]),
            OFlags::CREATE | OFlags::RDWR,
        )?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Account {
            dir,
            key: self.key.clone(),
            _lock: lock,
            revision: None,
        })
    }

    pub(super) async fn account(&self) -> Result<Account> {
        loop {
            let grant = self.clone();
            match tokio::task::spawn_blocking(move || grant.open_account())
                .await
                .map_err(|_| Outcome::Failed)?
            {
                Ok(account) => return Ok(account),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(_) => return Err(Outcome::StorageUnavailable),
            }
        }
    }
    pub(super) async fn pending_scopes(&self) -> Result<Option<Vec<String>>> {
        let grant = self.clone();
        tokio::task::spawn_blocking(move || {
            let dir = Directory::open(&grant.home).map_err(|_| Outcome::StorageUnavailable)?;
            Ok(dir
                .read()?
                .entries
                .remove(&grant.key)
                .map(|saved| saved.requested))
        })
        .await
        .map_err(|_| Outcome::Failed)?
    }
    // Give even a first sign-in a nonempty version. Removing it invalidates
    // every in-flight callback, including after the same definition is recreated.
    pub(super) async fn reserve(&self) -> Result<(String, Option<Saved>)> {
        let grant = self.clone();
        tokio::task::spawn_blocking(move || {
            let dir = Directory::open(&grant.home).map_err(|_| Outcome::StorageUnavailable)?;
            let _lock = dir
                .lock(".mcp-auth.lock")
                .map_err(|_| Outcome::StorageUnavailable)?;
            let mut records = dir.read()?;
            if let Some(revision) = records.revisions.get(&grant.key) {
                return Ok((revision.clone(), records.entries.remove(&grant.key)));
            }
            let revision = uuid::Uuid::new_v4().to_string();
            records.revisions.insert(grant.key, revision.clone());
            dir.write(&records)
                .map_err(|_| Outcome::StorageWriteFailed)?;
            Ok((revision, None))
        })
        .await
        .map_err(|_| Outcome::Failed)?
    }

    pub(crate) fn save_bearer(&self, token: String) -> Result<()> {
        let dir = Directory::open(&self.home).map_err(|_| Outcome::StorageUnavailable)?;
        let _lock = dir
            .lock(".mcp-auth.lock")
            .map_err(|_| Outcome::StorageUnavailable)?;
        let mut records = dir.read()?;
        if records.bearers.insert(self.key.clone(), token).is_some() {
            return Err(Outcome::Expired);
        }
        dir.write(&records).map_err(|_| Outcome::StorageWriteFailed)
    }

    pub(super) async fn bearer_token(&self) -> Result<String> {
        let grant = self.clone();
        tokio::task::spawn_blocking(move || {
            let dir = Directory::open(&grant.home).map_err(|_| Outcome::StorageUnavailable)?;
            dir.read()?
                .bearers
                .remove(&grant.key)
                .ok_or(Outcome::Disconnected)
        })
        .await
        .map_err(|_| Outcome::Failed)?
    }

    pub(crate) fn retire(&self) -> Result<()> {
        // Configuration publication can hold the application lock. Never take
        // a refresh stripe here: a provider may be blocked on network I/O.
        let dir = Directory::open(&self.home).map_err(|_| Outcome::StorageUnavailable)?;
        let _lock = dir
            .lock(".mcp-auth.lock")
            .map_err(|_| Outcome::StorageUnavailable)?;
        let mut records = dir.read()?;
        if self.stored_bearer {
            if records.bearers.remove(&self.key).is_none() {
                return Ok(());
            }
            return dir.write(&records).map_err(|_| Outcome::StorageWriteFailed);
        }
        let revision = records.revisions.remove(&self.key);
        if records.entries.remove(&self.key).is_none() && revision.is_none() {
            return Ok(());
        }
        dir.write(&records).map_err(|_| Outcome::StorageWriteFailed)
    }
}
impl Account {
    pub(super) async fn load(mut self) -> Result<(Self, Option<Saved>)> {
        tokio::task::spawn_blocking(move || {
            let mut records = self.dir.read()?;
            let saved = records.entries.remove(&self.key);
            self.revision = records.revisions.remove(&self.key);
            if saved.is_some() && self.revision.is_none() {
                return Err(Outcome::StorageCorrupt);
            }
            Ok((self, saved))
        })
        .await
        .map_err(|_| Outcome::Failed)?
    }

    pub(super) async fn commit(self, saved: Option<Saved>, rotate: bool) -> Result<()> {
        tokio::task::spawn_blocking(move || self.publish(saved, rotate))
            .await
            .map_err(|_| Outcome::Failed)?
    }
    fn publish(self, saved: Option<Saved>, rotate: bool) -> Result<()> {
        let _lock = self
            .dir
            .lock(".mcp-auth.lock")
            .map_err(|_| Outcome::StorageUnavailable)?;
        let mut records = self.dir.read()?;
        // Retirement may have removed or replaced this grant during refresh.
        // Compare under the document lock, in the same transaction as the write.
        if records.revisions.get(&self.key) != self.revision.as_ref() {
            return Err(Outcome::Expired);
        }
        if let Some(value) = saved {
            if rotate {
                records
                    .revisions
                    .insert(self.key.clone(), uuid::Uuid::new_v4().to_string());
            }
            records.entries.insert(self.key, value);
        } else {
            records.entries.remove(&self.key);
            records.revisions.remove(&self.key);
        }
        self.dir
            .write(&records)
            .map_err(|_| Outcome::StorageWriteFailed)
    }
}
