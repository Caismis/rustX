//! Session-owned mutable workspace uploads. A durable allocation claim precedes
//! all filesystem mutations. Complete bytes and directory entries are synced
//! before the ready registry commit; only that commit permits a usable receipt.
use super::{SessionCatalog, SessionError, SessionId};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::message::content::UploadedFileRef;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustx_execution_protocol::{
    DecimalU64, EnvironmentId, MAX_RAW_CHUNK_BYTES, TreeMutation, machine::DirectoryIdentity,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _};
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
    #[serde(deserialize_with = "super::catalog_file::upload_allocations")]
    pub allocations: BTreeMap<String, UploadAllocation>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadAllocation {
    pub operation_id: Option<String>,
    pub failed: bool,
    pub workspace: UploadWorkspace,
    pub files: Vec<UploadEntry>,
    pub ready: bool,
}
/// Physical cleanup authority captured from the Session's admitted Client context.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadWorkspace {
    pub(crate) environment_id: EnvironmentId,
    pub(crate) path: PathBuf,
    pub(crate) identity: DirectoryIdentity,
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
pub(super) fn validate_workspace(workspace: &Path) -> io::Result<()> {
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

pub(crate) type UploadStamps = Vec<(PathBuf, rustx_confined_fs::FileMetadata)>;

pub(crate) fn verify_stamps(
    endpoint: &LocalExecutionEndpoint,
    stamps: UploadStamps,
) -> io::Result<()> {
    for (path, stamp) in stamps {
        if endpoint.upload_metadata(&path)? != stamp {
            return Err(invalid("upload changed before commit"));
        }
    }
    Ok(())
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
            validate_workspace(&allocation.workspace.path)?;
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
    pub(crate) fn roots(&self) -> Vec<UploadWorkspace> {
        self.allocations
            .values()
            .map(|a| a.workspace.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub(crate) fn claim(
        &mut self,
        workspace: UploadWorkspace,
        files: &[UploadFile],
    ) -> io::Result<String> {
        validate_workspace(&workspace.path)?;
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
    ) -> io::Result<UploadStamps> {
        let allocation = &self.allocations[batch];
        if endpoint.upload_workspace()? != allocation.workspace
            || allocation.files.len() != files.len()
        {
            return Err(invalid(
                "upload execution context does not match allocation",
            ));
        }
        #[cfg(test)]
        tests::materialize_checkpoint("allocation claim")?;
        let directory = create_client_batch(endpoint, session, batch)?;
        #[cfg(test)]
        tests::materialize_checkpoint("batch directory")?;
        let mut stamps = Vec::with_capacity(files.len());
        let mut buffer = vec![0_u8; MAX_RAW_CHUNK_BYTES];
        for (entry, file) in allocation.files.iter().zip(files) {
            if entry.name != file.name {
                return Err(invalid("upload allocation mismatch"));
            }
            let path = directory.join(&entry.name);
            #[cfg(test)]
            tests::materialize_checkpoint("file write")?;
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
            stamps.push((path, observed));
        }
        #[cfg(test)]
        tests::materialize_checkpoint("after Client writes")?;
        Ok(stamps)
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
    ) -> io::Result<Option<PathBuf>> {
        let Some(allocation) = self.allocations.get(&reference.batch_id) else {
            return Ok(None);
        };
        if !allocation.ready {
            return Err(invalid("upload allocation is not ready"));
        }
        if !allocation.files.iter().any(|e| e.name == reference.name) {
            return Err(invalid("unknown uploaded file"));
        }
        Ok(Some(file_path(
            &allocation.workspace.path,
            session,
            &reference.batch_id,
            &reference.name,
        )))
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
                    if self.resolve(session, reference)?.is_none() {
                        return Ok(UserInputBlock::Text(crate::message::content::TextBlock {
                            text: "[attachment unavailable]".into(),
                        }));
                    }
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
                    .ok_or_else(|| invalid("unknown upload allocation"))?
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

impl SessionCatalog {
    pub(crate) fn editor_upload_receipt(
        &self,
        session_id: &SessionId,
        block: &crate::message::types::UserContentBlock,
    ) -> Result<Option<UploadReceipt>, SessionError> {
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
            Some(UserInputBlock::Upload(receipt)) => Ok(Some(receipt)),
            Some(UserInputBlock::Text(_)) => Ok(None),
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
        workspace: &UploadWorkspace,
        references: &[UploadedFileRef],
    ) -> io::Result<Self> {
        validate_workspace(&workspace.path)?;
        let mut result = Self::default();
        for reference in references {
            if self.resolve(source, reference)?.is_none() {
                continue;
            }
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
                    workspace: workspace.clone(),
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
    ) -> io::Result<(Self, UploadStamps)> {
        let workspace = endpoint.upload_workspace()?;
        let mut stamps = Vec::new();
        let mut result = self.plan_copy(source, &workspace, references)?;
        for (batch, allocation) in &mut result.allocations {
            if self.allocations[batch].workspace != workspace {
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
                stamps.push((path, observed));
            }
            allocation.ready = true;
        }
        Ok((result, stamps))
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
                        .map(|path| {
                            path.into_os_string()
                                .into_string()
                                .map_err(|_| "upload path is not UTF-8")
                        })
                        .transpose()?,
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
    pub(super) fn discard_private_session_id(&self, id: &SessionId) -> Result<(), SessionError> {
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
        workspaces: &[UploadWorkspace],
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
    ) -> Result<&[UploadWorkspace], SessionError> {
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
        workspace: UploadWorkspace,
    ) -> Result<(), SessionError> {
        validate_workspace(&workspace.path).map_err(|e| SessionError::Catalog {
            detail: e.to_string(),
        })?;
        let mut next = self.document.clone();
        let roots = next
            .upload_preparations
            .get_mut(id)
            .ok_or_else(|| SessionError::Catalog {
                detail: "missing private preparation authority".into(),
            })?;
        if !roots.contains(&workspace) {
            roots.push(workspace);
        }
        self.commit(next)
    }
    /// Root admission can settle claims before the first Client-side allocation.
    pub(crate) fn recover_empty_upload_preparations(&mut self) -> Result<(), SessionError> {
        for id in self.pending_upload_preparations() {
            if self.upload_preparation_roots(&id)?.is_empty() {
                self.cleanup_upload_preparation(&id)?;
                self.finish_upload_preparation(&id)?;
            }
        }
        Ok(())
    }
}

pub(super) fn validate_preparations(document: &super::CatalogDocument) -> Result<(), SessionError> {
    for (id, roots) in &document.upload_preparations {
        super::catalog_commit::validate_id(id.as_str(), "prepared upload Session")?;
        if document.sessions.contains_key(id)
            || document.deletions.contains_key(id)
            || roots
                .iter()
                .any(|root| validate_workspace(&root.path).is_err())
        {
            return Err(SessionError::Catalog {
                detail: "invalid upload preparation authority".into(),
            });
        }
    }
    Ok(())
}
