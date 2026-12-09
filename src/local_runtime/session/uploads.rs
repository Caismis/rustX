//! Session-owned mutable workspace uploads. A durable allocation claim precedes
//! all filesystem mutations. Complete bytes and directory entries are synced
//! before the ready registry commit; only that commit permits a usable receipt.
use super::{SessionCatalog, SessionError, SessionId};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::message::content::UploadedFileRef;
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(test)]
use nix::fcntl::{OFlag, open, openat};
#[cfg(test)]
use nix::sys::stat::{Mode, mkdirat};
#[cfg(test)]
use nix::unistd::{UnlinkatFlags, unlinkat};
use rustx_execution_protocol::{DecimalU64, MAX_RAW_CHUNK_BYTES, TreeMutation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
#[cfg(test)]
use std::io::Write as _;
use std::io::{self, Read as _};
#[cfg(test)]
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// Bytes are transport-independent; clients never choose a destination path.
#[derive(Debug)]
pub struct UploadFile {
    pub name: String,
    pub data: UploadData,
}
/// Upload bytes are either already owned by a native caller or streamed into an
/// anonymous carrier file. The latter keeps browser uploads bounded in memory;
/// dropping a refused/truncated carrier closes and removes its scratch storage.
#[derive(Debug)]
pub enum UploadData {
    Bytes(Vec<u8>),
    File { file: File, size: usize },
}
impl From<Vec<u8>> for UploadData {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}
impl UploadData {
    #[must_use]
    pub fn size(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::File { size, .. } => *size,
        }
    }
    #[cfg(test)]
    fn write_to(&self, output: &mut File) -> io::Result<()> {
        match self {
            Self::Bytes(bytes) => output.write_all(bytes),
            Self::File { file, size } => {
                let copied = io::copy(&mut &*file, output)?;
                if copied != *size as u64 {
                    return Err(invalid("upload length mismatch"));
                }
                Ok(())
            }
        }
    }
}
/// Transport flow control, independent of image and control-frame limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadPolicy {
    pub max_concurrent_transfers: usize,
    pub max_chunk_bytes: usize,
}
pub const UPLOAD_POLICY: UploadPolicy = UploadPolicy {
    max_concurrent_transfers: 2,
    max_chunk_bytes: 64 * 1024,
};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadMetadata {
    pub name: String,
    pub size: usize,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum UploadOutcome {
    Absent,
    Unresolved,
    Failed,
    Ready { files: Vec<UploadedFile> },
}
/// Validate metadata before opening a carrier. Generic workspace files have no
/// product count/size cap, matching DSH; framing and checked sizes stay native.
/// # Errors
/// Rejects empty selections, unsafe/duplicate names and arithmetic overflow.
pub fn validate_metadata(files: &[UploadMetadata]) -> io::Result<()> {
    if files.is_empty() {
        return Err(invalid("upload selection must not be empty"));
    }
    let mut total = 0usize;
    let mut names = BTreeSet::new();
    for file in files {
        validate_name(&file.name)?;
        if !names.insert(&file.name) {
            return Err(invalid("duplicate upload name"));
        }
        total = total
            .checked_add(file.size)
            .ok_or_else(|| invalid("upload size overflow"))?;
    }
    Ok(())
}
/// Opaque client correlation, never a filesystem path or receipt.
/// # Errors
/// Requires a fixed lowercase hexadecimal identity.
pub fn validate_operation(operation: &str) -> io::Result<()> {
    if operation.len() != 32
        || !operation
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(invalid("invalid upload operation identity"));
    }
    Ok(())
}
/// A server-issued capability, scoped to exactly one Session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadReceipt {
    pub session_id: SessionId,
    pub batch_id: String,
    pub token: String,
}
/// Clients author text and reference completed server receipts only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UserInputBlock {
    Text(crate::message::content::TextBlock),
    Upload(UploadReceipt),
}

/// A successful ordered file allocation. Paths are a presentation of ownership,
/// never input authority or canonical message identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadedFile {
    pub receipt: UploadReceipt,
    pub file: UploadedFileRef,
    pub path: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadRegistry {
    pub allocations: BTreeMap<String, UploadAllocation>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadAllocation {
    pub operation_id: Option<String>,
    pub failed: bool,
    pub workspace: PathBuf,
    pub files: Vec<UploadEntry>,
    pub ready: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadEntry {
    pub admitted_bytes: usize,
    pub name: String,
    pub token: String,
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
/// Reject path-shaped and nonportable filenames rather than renaming them.
/// # Errors
/// Rejects separators, reserved names, control characters and invalid basenames.
pub fn validate_name(name: &str) -> io::Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if name.is_empty()
        || name.len() > 255
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
    {
        return Err(invalid("upload name must be one safe basename"));
    }
    Ok(())
}
fn validate_workspace(workspace: &Path) -> io::Result<()> {
    if !workspace.is_absolute() {
        return Err(invalid("upload workspace must be absolute"));
    }
    let mut previous = None;
    for component in workspace.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                if previous == Some(OsStr::new(".agents")) && name == "uploads" {
                    return Err(invalid(
                        "upload allocations cannot nest inside upload storage",
                    ));
                }
                previous = Some(name);
            }
            _ => return Err(invalid("unsafe upload workspace component")),
        }
    }
    Ok(())
}
fn identity() -> io::Result<String> {
    use std::fmt::Write;
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().fold(String::with_capacity(32), |mut s, b| {
        write!(s, "{b:02x}").expect("string write");
        s
    }))
}
fn valid_identity(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}
#[cfg(test)]
fn directory_at(parent: &File, name: &OsStr) -> io::Result<File> {
    Ok(File::from(openat(
        parent,
        name,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?))
}
#[cfg(test)]
fn stable_directory(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(invalid("workspace must be absolute"));
    }
    let mut current = File::from(open(
        Path::new("/"),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?);
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => current = directory_at(&current, name)?,
            _ => return Err(invalid("unsafe workspace component")),
        }
    }
    Ok(current)
}
#[cfg(test)]
fn ensure_directory(parent: &File, name: &str) -> io::Result<File> {
    match mkdirat(parent, name, Mode::from_bits_truncate(0o700)) {
        Ok(()) | Err(nix::errno::Errno::EEXIST) => {}
        Err(e) => return Err(e.into()),
    }
    let child = directory_at(parent, OsStr::new(name))?;
    child.sync_all()?;
    parent.sync_all()?;
    Ok(child)
}
#[cfg(test)]
fn session_directory(workspace: &Path, session: &SessionId, create: bool) -> io::Result<File> {
    super::catalog_commit::validate_id(session.as_str(), "upload Session")
        .map_err(io::Error::other)?;
    let mut current = stable_directory(workspace)?;
    for name in [".agents", "uploads", session.as_str()] {
        current = if create {
            ensure_directory(&current, name)?
        } else {
            directory_at(&current, OsStr::new(name))?
        };
    }
    Ok(current)
}
fn file_path(workspace: &Path, session: &SessionId, batch: &str, name: &str) -> PathBuf {
    workspace
        .join(".agents/uploads")
        .join(session.as_str())
        .join(batch)
        .join(name)
}
fn client_session_directory(session: &SessionId) -> PathBuf {
    Path::new(".agents/uploads").join(session.as_str())
}

fn create_client_batch(
    endpoint: &LocalExecutionEndpoint,
    session: &SessionId,
    batch: &str,
) -> io::Result<PathBuf> {
    let parent = client_session_directory(session);
    endpoint.mutate_upload_tree(&TreeMutation::CreateDirectory {
        path: parent.clone(),
        recursive: true,
    })?;
    let path = parent.join(batch);
    endpoint.mutate_upload_tree(&TreeMutation::CreateDirectory {
        path: path.clone(),
        recursive: false,
    })?;
    Ok(path)
}

fn write_client_chunk(
    endpoint: &LocalExecutionEndpoint,
    path: &Path,
    offset: u64,
    bytes: &[u8],
) -> io::Result<()> {
    endpoint.mutate_upload_tree(&TreeMutation::WriteUploadChunk {
        path: path.to_path_buf(),
        offset: DecimalU64::new(offset),
        data_base64: STANDARD.encode(bytes),
    })
}

pub(crate) fn cleanup_on_client(
    endpoint: &LocalExecutionEndpoint,
    session: &SessionId,
) -> io::Result<()> {
    endpoint.mutate_upload_tree(&TreeMutation::Remove {
        path: client_session_directory(session),
        recursive: true,
        force: true,
    })
}

impl UploadRegistry {
    pub(crate) fn outcome(
        &self,
        session: &SessionId,
        operation: &str,
    ) -> io::Result<UploadOutcome> {
        validate_operation(operation)?;
        let Some((batch, allocation)) = self
            .allocations
            .iter()
            .find(|(_, a)| a.operation_id.as_deref() == Some(operation))
        else {
            return Ok(UploadOutcome::Absent);
        };
        if allocation.ready {
            Ok(UploadOutcome::Ready {
                files: self.receipts(session, batch)?,
            })
        } else if allocation.failed {
            Ok(UploadOutcome::Failed)
        } else {
            Ok(UploadOutcome::Unresolved)
        }
    }
    pub(crate) fn validate(&self) -> io::Result<()> {
        let mut operations = BTreeSet::new();
        for (batch, allocation) in &self.allocations {
            if let Some(operation) = &allocation.operation_id {
                validate_operation(operation)?;
                if !operations.insert(operation) || allocation.ready && allocation.failed {
                    return Err(invalid("invalid upload operation state"));
                }
            }
            validate_workspace(&allocation.workspace)?;
            if !valid_identity(batch) || allocation.files.is_empty() {
                return Err(invalid("invalid owned upload allocation"));
            }
            let mut names = BTreeSet::new();
            let mut admitted_bytes = 0usize;
            for file in &allocation.files {
                admitted_bytes = admitted_bytes
                    .checked_add(file.admitted_bytes)
                    .ok_or_else(|| invalid("invalid admitted upload transfer size"))?;
                validate_name(&file.name)?;
                if !valid_identity(&file.token) || !names.insert(&file.name) {
                    return Err(invalid("invalid owned upload entry"));
                }
            }
        }
        Ok(())
    }
    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        self.allocations
            .values()
            .map(|a| a.workspace.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub(crate) fn claim(&mut self, workspace: PathBuf, files: &[UploadFile]) -> io::Result<String> {
        validate_workspace(&workspace)?;
        if files.is_empty() {
            return Err(invalid("upload batch must not be empty"));
        }
        let mut names = BTreeSet::new();
        let entries = files
            .iter()
            .map(|file| {
                validate_name(&file.name)?;
                if !names.insert(&file.name) {
                    return Err(invalid("duplicate upload basename"));
                }
                Ok(UploadEntry {
                    name: file.name.clone(),
                    admitted_bytes: file.data.size(),
                    token: identity()?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let batch = identity()?;
        if self.allocations.contains_key(&batch) {
            return Err(invalid("upload allocation collision"));
        }
        self.allocations.insert(
            batch.clone(),
            UploadAllocation {
                operation_id: None,
                failed: false,
                workspace,
                files: entries,
                ready: false,
            },
        );
        Ok(batch)
    }
    pub(crate) fn materialize_on_client(
        &self,
        endpoint: &LocalExecutionEndpoint,
        session: &SessionId,
        batch: &str,
        files: Vec<UploadFile>,
    ) -> io::Result<()> {
        let allocation = &self.allocations[batch];
        if endpoint.workspace() != allocation.workspace || allocation.files.len() != files.len() {
            return Err(invalid(
                "upload execution context does not match allocation",
            ));
        }
        let directory = create_client_batch(endpoint, session, batch)?;
        let mut buffer = vec![0_u8; MAX_RAW_CHUNK_BYTES];
        for (entry, file) in allocation.files.iter().zip(files) {
            if entry.name != file.name {
                return Err(invalid("upload allocation mismatch"));
            }
            let path = directory.join(&entry.name);
            match file.data {
                UploadData::Bytes(bytes) if !bytes.is_empty() => {
                    let mut offset = 0;
                    for chunk in bytes.chunks(MAX_RAW_CHUNK_BYTES) {
                        write_client_chunk(endpoint, &path, offset, chunk)?;
                        offset += chunk.len() as u64;
                    }
                }
                UploadData::Bytes(_) => write_client_chunk(endpoint, &path, 0, &[])?,
                UploadData::File { mut file, size } => {
                    let mut offset = 0;
                    loop {
                        let count = file.read(&mut buffer)?;
                        if offset + count > size {
                            return Err(invalid("upload length mismatch"));
                        }
                        if count != 0 || offset == 0 {
                            write_client_chunk(endpoint, &path, offset as u64, &buffer[..count])?;
                        }
                        offset += count;
                        if count == 0 {
                            if offset != size {
                                return Err(invalid("upload length mismatch"));
                            }
                            break;
                        }
                    }
                }
            }
            let observed = endpoint.upload_metadata(&path)?;
            if !observed.is_file || observed.size != entry.admitted_bytes as u64 {
                return Err(invalid("upload changed before commit"));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn materialize(
        &self,
        session: &SessionId,
        batch: &str,
        files: &[UploadFile],
    ) -> io::Result<()> {
        let allocation = self
            .allocations
            .get(batch)
            .ok_or_else(|| invalid("unclaimed upload"))?;
        if allocation.files.len() != files.len() {
            return Err(invalid("upload batch length mismatch"));
        }
        #[cfg(test)]
        tests::materialize_checkpoint("allocation claim")?;
        let root = session_directory(&allocation.workspace, session, true)?;
        // Exclusive batch creation: never adopt or overwrite existing residue.
        mkdirat(&root, batch, Mode::from_bits_truncate(0o700))?;
        root.sync_all()?;
        #[cfg(test)]
        tests::materialize_checkpoint("batch directory")?;
        let directory = directory_at(&root, OsStr::new(batch))?;
        for (entry, input) in allocation.files.iter().zip(files) {
            if entry.name != input.name {
                return Err(invalid("upload allocation mismatch"));
            }
            let mut output = File::from(openat(
                &directory,
                entry.name.as_str(),
                OFlag::O_WRONLY
                    | OFlag::O_CREAT
                    | OFlag::O_EXCL
                    | OFlag::O_NOFOLLOW
                    | OFlag::O_CLOEXEC,
                Mode::from_bits_truncate(0o600),
            )?);
            #[cfg(test)]
            tests::materialize_checkpoint("file write")?;
            input.data.write_to(&mut output)?;
            #[cfg(test)]
            tests::materialize_checkpoint("file sync")?;
            output.sync_all()?;
        }
        #[cfg(test)]
        tests::materialize_checkpoint("directory sync")?;
        directory.sync_all()?;
        root.sync_all()?;
        // Re-open the declared path before readiness: an ancestor swap must not
        // turn an fd-relative write into a fabricated model-usable receipt.
        let reopened = session_directory(&allocation.workspace, session, false)?;
        let reopened = directory_at(&reopened, OsStr::new(batch))?;
        let expected = directory.metadata()?;
        let actual = reopened.metadata()?;
        if (expected.dev(), expected.ino()) != (actual.dev(), actual.ino()) {
            return Err(invalid("upload path changed during materialization"));
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn verify_materialized(&self, session: &SessionId, batch: &str) -> io::Result<()> {
        let allocation = self
            .allocations
            .get(batch)
            .ok_or_else(|| invalid("unclaimed upload"))?;
        let root = session_directory(&allocation.workspace, session, false)?;
        let directory = directory_at(&root, OsStr::new(batch))?;
        for entry in &allocation.files {
            let file = File::from(openat(
                &directory,
                entry.name.as_str(),
                OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
                Mode::empty(),
            )?);
            if !file.metadata()?.is_file() {
                return Err(invalid("upload is not a regular file"));
            }
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn verify_all_materialized(&self, session: &SessionId) -> io::Result<()> {
        for batch in self.allocations.keys() {
            self.verify_materialized(session, batch)?;
        }
        Ok(())
    }
    pub(crate) fn receipt_ref(
        &self,
        session: &SessionId,
        receipt: &UploadReceipt,
    ) -> io::Result<UploadedFileRef> {
        if &receipt.session_id != session {
            return Err(invalid("upload receipt belongs to another Session"));
        }
        let allocation = self
            .allocations
            .get(&receipt.batch_id)
            .filter(|a| a.ready)
            .ok_or_else(|| invalid("upload is not committed"))?;
        let entry = allocation
            .files
            .iter()
            .find(|f| f.token == receipt.token)
            .ok_or_else(|| invalid("unknown upload receipt"))?;
        Ok(UploadedFileRef {
            batch_id: receipt.batch_id.clone(),
            name: entry.name.clone(),
        })
    }
    pub(crate) fn receipt_content(
        &self,
        session: &SessionId,
        receipts: &[UploadReceipt],
    ) -> io::Result<Vec<crate::message::types::UserContentBlock>> {
        let mut total = 0usize;
        receipts
            .iter()
            .map(|receipt| {
                let reference = self.receipt_ref(session, receipt)?;
                let entry = self.allocations[&receipt.batch_id]
                    .files
                    .iter()
                    .find(|f| f.token == receipt.token)
                    .expect("validated receipt");
                total = total
                    .checked_add(entry.admitted_bytes)
                    .ok_or_else(|| invalid("user input upload size overflow"))?;
                Ok(crate::message::types::UserContentBlock::UploadedFile(
                    reference,
                ))
            })
            .collect()
    }
    pub(crate) fn resolve(
        &self,
        session: &SessionId,
        reference: &UploadedFileRef,
    ) -> io::Result<PathBuf> {
        let allocation = self
            .allocations
            .get(&reference.batch_id)
            .filter(|a| a.ready)
            .ok_or_else(|| invalid("unknown upload allocation"))?;
        if !allocation.files.iter().any(|e| e.name == reference.name) {
            return Err(invalid("unknown uploaded file"));
        }
        Ok(file_path(
            &allocation.workspace,
            session,
            &reference.batch_id,
            &reference.name,
        ))
    }
    pub(crate) fn editor_input(
        &self,
        session: &SessionId,
        content: &[crate::message::types::UserContentBlock],
    ) -> io::Result<Vec<UserInputBlock>> {
        use crate::message::types::UserContentBlock;
        content
            .iter()
            .map(|block| match block {
                UserContentBlock::Text(text) => Ok(UserInputBlock::Text(text.clone())),
                UserContentBlock::UploadedFile(reference) => {
                    self.resolve(session, reference)?;
                    let entry = self.allocations[&reference.batch_id]
                        .files
                        .iter()
                        .find(|e| e.name == reference.name)
                        .expect("resolved upload");
                    Ok(UserInputBlock::Upload(UploadReceipt {
                        session_id: session.clone(),
                        batch_id: reference.batch_id.clone(),
                        token: entry.token.clone(),
                    }))
                }
                _ => Err(invalid("unsupported editor content")),
            })
            .collect()
    }
    pub(crate) fn receipts(
        &self,
        session: &SessionId,
        batch: &str,
    ) -> io::Result<Vec<UploadedFile>> {
        let allocation = &self.allocations[batch];
        allocation
            .files
            .iter()
            .map(|entry| {
                let receipt = UploadReceipt {
                    session_id: session.clone(),
                    batch_id: batch.into(),
                    token: entry.token.clone(),
                };
                let file = self.receipt_ref(session, &receipt)?;
                let path = self
                    .resolve(session, &file)?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| invalid("workspace is not UTF-8"))?;
                Ok(UploadedFile {
                    receipt,
                    file,
                    path,
                })
            })
            .collect()
    }
}
/// Remove only an identity-derived Session allocation, through directory handles.
/// Symlinks within a root are unlinked, never traversed; ancestor symlinks fail closed.
#[cfg(test)]
pub(crate) fn cleanup(workspace: &Path, session: &SessionId) -> io::Result<()> {
    if !workspace.is_absolute() {
        return Err(invalid("cleanup workspace must be absolute"));
    }
    super::catalog_commit::validate_id(session.as_str(), "upload Session")
        .map_err(io::Error::other)?;
    // Missing residue still needs a barrier before deletion can be declared
    // durable. Walk to the nearest existing parent without following links.
    let mut current = File::from(open(
        Path::new("/"),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?);
    for component in workspace.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => match directory_at(&current, name) {
                Ok(child) => current = child,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return current.sync_all(),
                Err(e) => return Err(e),
            },
            _ => return Err(invalid("unsafe cleanup workspace")),
        }
    }
    for name in [".agents", "uploads"] {
        match directory_at(&current, OsStr::new(name)) {
            Ok(child) => current = child,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return current.sync_all(),
            Err(e) => return Err(e),
        }
    }
    let owned = match directory_at(&current, OsStr::new(session.as_str())) {
        Ok(owned) => owned,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return current.sync_all(),
        Err(e) => return Err(e),
    };
    remove_contents(&owned)?;
    match unlinkat(&current, session.as_str(), UnlinkatFlags::RemoveDir) {
        Ok(()) | Err(nix::errno::Errno::ENOENT) => {}
        Err(e) => return Err(e.into()),
    }
    current.sync_all()
}

#[cfg(test)]
fn remove_contents(directory: &File) -> io::Result<()> {
    let mut entries = nix::dir::Dir::from_fd(directory.try_clone()?.into())?;
    let names = entries
        .iter()
        .map(|e| e.map(|e| e.file_name().to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    for name in names {
        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            continue;
        }
        let name = OsStr::from_bytes(name.as_bytes());
        match directory_at(directory, name) {
            Ok(child) => {
                remove_contents(&child)?;
                unlinkat(directory, name, UnlinkatFlags::RemoveDir)?;
            }
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTDIR | libc::ELOOP)) => {
                unlinkat(directory, name, UnlinkatFlags::NoRemoveDir)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    directory.sync_all()
}
#[cfg(test)]
use std::os::unix::ffi::OsStrExt;

impl SessionCatalog {
    pub(crate) fn editor_upload_receipt(
        &self,
        session_id: &SessionId,
        block: &crate::message::types::UserContentBlock,
    ) -> Result<UploadReceipt, SessionError> {
        let session =
            self.document
                .sessions
                .get(session_id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: session_id.clone(),
                })?;
        let content = session
            .uploads
            .editor_input(session_id, std::slice::from_ref(block))
            .map_err(|error| SessionError::Catalog {
                detail: error.to_string(),
            })?;
        match content.into_iter().next() {
            Some(UserInputBlock::Upload(receipt)) => Ok(receipt),
            _ => Err(SessionError::Catalog {
                detail: "editor block is not an upload".into(),
            }),
        }
    }
    pub(crate) fn upload_registry(
        &self,
        session: &SessionId,
    ) -> Result<UploadRegistry, SessionError> {
        self.document
            .sessions
            .get(session)
            .map(|s| s.uploads.clone())
            .ok_or_else(|| SessionError::Catalog {
                detail: "upload Session is unavailable".into(),
            })
    }
    pub(crate) fn commit_uploads(
        &mut self,
        session: &SessionId,
        registry: UploadRegistry,
    ) -> Result<(), SessionError> {
        registry.validate().map_err(|e| SessionError::Catalog {
            detail: e.to_string(),
        })?;
        let mut next = self.document.clone();
        next.sessions
            .get_mut(session)
            .ok_or_else(|| SessionError::Catalog {
                detail: "upload Session is unavailable".into(),
            })?
            .uploads = registry;
        self.commit(next)
    }
}

impl UploadRegistry {
    /// Copy only canonical facts present in the prepared historical cut.
    fn plan_copy(
        &self,
        source: &SessionId,
        workspace: &Path,
        references: &[UploadedFileRef],
    ) -> io::Result<Self> {
        validate_workspace(workspace)?;
        let mut result = Self::default();
        for reference in references {
            self.resolve(source, reference)?;
            let original = &self.allocations[&reference.batch_id];
            let entry = original
                .files
                .iter()
                .find(|e| e.name == reference.name)
                .expect("resolved entry");
            let allocation = result
                .allocations
                .entry(reference.batch_id.clone())
                .or_insert_with(|| UploadAllocation {
                    operation_id: None,
                    failed: false,
                    workspace: workspace.to_path_buf(),
                    files: Vec::new(),
                    ready: false,
                });
            if !allocation.files.iter().any(|e| e.name == entry.name) {
                allocation.files.push(UploadEntry {
                    name: entry.name.clone(),
                    admitted_bytes: entry.admitted_bytes,
                    token: identity()?,
                });
            }
        }
        Ok(result)
    }

    pub(crate) fn copy_required_on_client(
        &self,
        endpoint: &LocalExecutionEndpoint,
        source: &SessionId,
        destination: &SessionId,
        references: &[UploadedFileRef],
    ) -> io::Result<Self> {
        let mut result = self.plan_copy(source, endpoint.workspace(), references)?;
        for (batch, allocation) in &mut result.allocations {
            if self.allocations[batch].workspace != endpoint.workspace() {
                return Err(invalid(
                    "source upload does not belong to the execution context",
                ));
            }
            let directory = create_client_batch(endpoint, destination, batch)?;
            for entry in &mut allocation.files {
                let original = client_session_directory(source)
                    .join(batch)
                    .join(&entry.name);
                let path = directory.join(&entry.name);
                let mut offset = 0;
                let mut stamp = None::<rustx_execution_protocol::FileStamp>;
                loop {
                    let range = endpoint.read_range(
                        &original,
                        offset,
                        UPLOAD_POLICY
                            .max_chunk_bytes
                            .try_into()
                            .expect("bounded chunk"),
                        stamp.as_ref().map(|stamp| stamp.revision.as_str()),
                    )?;
                    let expected = stamp.get_or_insert_with(|| range.metadata.clone());
                    if *expected != range.metadata {
                        return Err(invalid("source upload changed during copy"));
                    }
                    write_client_chunk(endpoint, &path, offset, &range.bytes)?;
                    offset += range.bytes.len() as u64;
                    if range.next_offset.is_none() {
                        if offset != expected.size.get() {
                            return Err(invalid("copied upload length mismatch"));
                        }
                        break;
                    }
                }
                let observed = endpoint.upload_metadata(&path)?;
                if !observed.is_file || observed.size != offset {
                    return Err(invalid("copied upload changed before commit"));
                }
                entry.admitted_bytes = usize::try_from(offset).map_err(io::Error::other)?;
            }
            allocation.ready = true;
        }
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn copy_required(
        &self,
        source: &SessionId,
        destination: &SessionId,
        workspace: &Path,
        references: &[UploadedFileRef],
    ) -> io::Result<Self> {
        let mut result = self.plan_copy(source, workspace, references)?;
        let copy = || -> io::Result<()> {
            if result.allocations.is_empty() {
                return Ok(());
            }
            let destination_root = session_directory(workspace, destination, true)?;
            for (batch, allocation) in &result.allocations {
                let original = &self.allocations[batch];
                let source_root = session_directory(&original.workspace, source, false)?;
                let source_batch = directory_at(&source_root, OsStr::new(batch))?;
                mkdirat(
                    &destination_root,
                    batch.as_str(),
                    Mode::from_bits_truncate(0o700),
                )?;
                destination_root.sync_all()?;
                let destination_batch = directory_at(&destination_root, OsStr::new(batch))?;
                for entry in &allocation.files {
                    let mut input = File::from(openat(
                        &source_batch,
                        entry.name.as_str(),
                        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
                        Mode::empty(),
                    )?);
                    if !input.metadata()?.is_file() {
                        return Err(invalid("required upload is not a regular file"));
                    }
                    let mut output = File::from(openat(
                        &destination_batch,
                        entry.name.as_str(),
                        OFlag::O_WRONLY
                            | OFlag::O_CREAT
                            | OFlag::O_EXCL
                            | OFlag::O_NOFOLLOW
                            | OFlag::O_CLOEXEC,
                        Mode::from_bits_truncate(0o600),
                    )?);
                    io::copy(&mut input, &mut output)?;
                    output.sync_all()?;
                }
                destination_batch.sync_all()?;
            }
            destination_root.sync_all()
        };
        copy()?;
        for allocation in result.allocations.values_mut() {
            allocation.ready = true;
        }
        Ok(result)
    }
}

/// Read-only resolution capability. The durable Session catalog owns lifetime;
/// cloning or dropping a runtime resolver never allocates or removes uploads.
#[derive(Debug, Clone)]
pub(crate) struct SessionUploadResolver {
    catalog: PathBuf,
    conversation: Option<crate::runtime::identity::ConversationId>,
    session: Option<SessionId>,
}
impl SessionUploadResolver {
    pub(crate) fn for_session(root: &Path, session: SessionId) -> Self {
        Self {
            catalog: root.join("sessions/catalog.json"),
            conversation: None,
            session: Some(session),
        }
    }
    pub(crate) fn new(root: &Path, conversation: crate::runtime::identity::ConversationId) -> Self {
        Self {
            catalog: root.join("sessions/catalog.json"),
            conversation: Some(conversation),
            session: None,
        }
    }
}
impl crate::model::uploads::UploadProjectionResolver for SessionUploadResolver {
    fn resolve(
        &self,
        messages: &[crate::model::input::ModelInputMessage],
    ) -> Result<crate::model::uploads::UploadProjection, String> {
        use crate::message::types::UserContentBlock;
        let references = messages
            .iter()
            .filter_map(|m| match m.view() {
                crate::model::projected::ModelMessageView::User(content) => Some(content),
                _ => None,
            })
            .flat_map(|content| content.iter())
            .filter_map(|b| match b {
                UserContentBlock::UploadedFile(f) => Some(f),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if references.is_empty() {
            return Ok(crate::model::uploads::UploadProjection::default());
        }
        let document: super::CatalogDocument =
            serde_json::from_reader(File::open(&self.catalog).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let session = document
            .sessions
            .values()
            .find(|s| {
                if let Some(id) = &self.session {
                    return &s.id == id;
                }
                s.nodes
                    .values()
                    .any(|n| Some(&n.conversation_id) == self.conversation.as_ref())
            })
            .ok_or("upload Session is unavailable")?;
        session.uploads.validate().map_err(|e| e.to_string())?;
        let files = references
            .into_iter()
            .map(|reference| {
                let path = session
                    .uploads
                    .resolve(&session.id, reference)
                    .map_err(|e| e.to_string())?;
                Ok(crate::model::uploads::ResolvedUpload {
                    file: reference.clone(),
                    path: path
                        .into_os_string()
                        .into_string()
                        .map_err(|_| "upload path is not UTF-8")?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(crate::model::uploads::UploadProjection { files })
    }
}

impl SessionCatalog {
    pub(crate) fn discard_prepared_session(
        &self,
        prepared: &super::PreparedLineage,
    ) -> Result<(), SessionError> {
        self.discard_private_session_id(&prepared.session_id)
    }
    pub(crate) fn discard_prepared_node(
        &self,
        prepared: &super::PreparedLineage,
    ) -> Result<(), SessionError> {
        let session = self
            .document
            .sessions
            .get(&prepared.session_id)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: prepared.session_id.clone(),
            })?;
        if session
            .nodes
            .values()
            .any(|n| n.conversation_id == prepared.conversation_id)
        {
            return Err(SessionError::Catalog {
                detail: "cannot discard a published node".into(),
            });
        }
        let database = self
            .product
            .confined(&prepared.database_path)
            .map_err(|error| SessionError::Catalog {
                detail: error.to_string(),
            })?;
        crate::durable::SqliteConversationStore::retire_unowned_conversation(
            &database,
            &prepared.conversation_id,
        )
        .map_err(SessionError::Store)?;
        let directory = self
            .product
            .confined(&prepared.allocation_path)
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })?;
        match std::fs::remove_dir_all(&directory) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(SessionError::Catalog {
                    detail: e.to_string(),
                });
            }
        }
        File::open(directory.parent().expect("conversations root"))
            .and_then(|f| f.sync_all())
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })
    }
    fn discard_private_session_id(&self, id: &SessionId) -> Result<(), SessionError> {
        if self.document.sessions.contains_key(id) {
            return Err(SessionError::Catalog {
                detail: "cannot discard a published Session".into(),
            });
        }
        let path = self
            .product
            .confined(&self.root.join(id.as_str()))
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })?;
        match std::fs::remove_dir_all(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(SessionError::Catalog {
                    detail: e.to_string(),
                });
            }
        }
        File::open(&self.root)
            .and_then(|f| f.sync_all())
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })
    }
}
#[cfg(test)]
pub(crate) mod tests;

impl SessionCatalog {
    pub(crate) fn claim_upload_preparation(
        &mut self,
        id: &SessionId,
        workspaces: &[PathBuf],
    ) -> Result<(), SessionError> {
        if self.document.sessions.contains_key(id)
            || self.document.upload_preparations.contains_key(id)
        {
            return Err(SessionError::Catalog {
                detail: "upload copy destination is already allocated".into(),
            });
        }
        let mut next = self.document.clone();
        next.upload_preparations
            .insert(id.clone(), workspaces.to_vec());
        self.commit(next)
    }
    pub(crate) fn finish_upload_preparation(&mut self, id: &SessionId) -> Result<(), SessionError> {
        if !self.document.upload_preparations.contains_key(id) {
            return Ok(());
        }
        let mut next = self.document.clone();
        next.upload_preparations.remove(id);
        self.commit(next)
    }
    /// Frozen workspace roots and the identity-derived private Session allocation
    /// form one cleanup workset. No metadata is consumed by this operation.
    pub(crate) fn upload_preparation_roots(
        &self,
        id: &SessionId,
    ) -> Result<&[PathBuf], SessionError> {
        self.document
            .upload_preparations
            .get(id)
            .map(Vec::as_slice)
            .ok_or_else(|| SessionError::Catalog {
                detail: "missing private preparation authority".into(),
            })
    }

    pub(crate) fn pending_upload_preparations(&self) -> Vec<SessionId> {
        self.document.upload_preparations.keys().cloned().collect()
    }

    pub(crate) fn cleanup_upload_preparation(&self, id: &SessionId) -> Result<(), SessionError> {
        #[cfg(test)]
        if self
            .preparation_cleanup_fault
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(SessionError::Catalog {
                detail: "injected private upload cleanup failure".into(),
            });
        }
        self.discard_private_session_id(id)
    }
    pub(crate) fn claim_upload_workspace(
        &mut self,
        id: &SessionId,
        workspace: &Path,
    ) -> Result<(), SessionError> {
        validate_workspace(workspace).map_err(|e| SessionError::Catalog {
            detail: e.to_string(),
        })?;
        let mut next = self.document.clone();
        let roots = next
            .upload_preparations
            .get_mut(id)
            .ok_or_else(|| SessionError::Catalog {
                detail: "missing private preparation authority".into(),
            })?;
        if !roots.contains(&workspace.to_path_buf()) {
            roots.push(workspace.to_path_buf());
        }
        self.commit(next)
    }
    /// Root admission retries exactly the frozen workset. Only successful cleanup
    /// permits the durable claim to be consumed.
    pub(crate) fn recover_upload_preparations(&mut self) -> Result<(), SessionError> {
        for id in self.pending_upload_preparations() {
            let roots = self.upload_preparation_roots(&id)?;
            // Physical Workspace cleanup resumes once an execution manager can reach the Client.
            #[cfg(not(test))]
            if !roots.is_empty() {
                continue;
            }
            #[cfg(test)]
            for workspace in roots {
                cleanup(workspace, &id).map_err(|e| SessionError::Catalog {
                    detail: e.to_string(),
                })?;
            }
            self.cleanup_upload_preparation(&id)?;
            self.finish_upload_preparation(&id)?;
        }
        Ok(())
    }
}

pub(super) fn validate_preparations(document: &super::CatalogDocument) -> Result<(), SessionError> {
    for (id, roots) in &document.upload_preparations {
        super::catalog_commit::validate_id(id.as_str(), "prepared upload Session")?;
        if document.sessions.contains_key(id)
            || document.deletions.contains_key(id)
            || roots.iter().any(|root| {
                !root.is_absolute()
                    || root.components().any(|c| {
                        !matches!(
                            c,
                            std::path::Component::RootDir | std::path::Component::Normal(_)
                        )
                    })
            })
        {
            return Err(SessionError::Catalog {
                detail: "invalid upload preparation authority".into(),
            });
        }
    }
    Ok(())
}
