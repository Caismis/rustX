//! Session-owned mutable workspace uploads. A durable allocation claim precedes
//! all filesystem mutations. Complete bytes and directory entries are synced
//! before the ready registry commit; only that commit permits a usable receipt.
use super::{SessionCatalog, SessionError, SessionId};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::message::content::UploadedFileRef;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustx_execution_protocol::{
    DecimalU64, EnvironmentId, MAX_RAW_CHUNK_BYTES, TreeMutation,
    machine::{DirectoryIdentity, valid_upload_batch_id},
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
/// Rejects empty selections and arithmetic overflow.
pub fn validate_metadata(files: &[UploadMetadata]) -> io::Result<()> {
    if files.is_empty() {
        return Err(invalid("upload selection must not be empty"));
    }
    let mut total = 0usize;
    for file in files {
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
    pub name: String,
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
    pub state: UploadState,
    pub workspace: UploadWorkspace,
    pub files: Vec<UploadEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum UploadState {
    Claimed,
    Writing,
    Ready,
    Failed { owns_directory: bool },
}

impl UploadState {
    pub(crate) fn owns_directory(self) -> bool {
        matches!(
            self,
            Self::Writing
                | Self::Ready
                | Self::Failed {
                    owns_directory: true
                }
        )
    }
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
impl UploadEntry {
    fn receipt(&self, session: &SessionId, batch: &str) -> UploadReceipt {
        UploadReceipt {
            session_id: session.clone(),
            batch_id: batch.into(),
            token: self.token.clone(),
            name: self.name.clone(),
        }
    }
}

impl UploadAllocation {
    fn path(&self, batch: &str, entry: &UploadEntry) -> io::Result<String> {
        file_path(&self.workspace.path, batch, &entry.name)
            .into_os_string()
            .into_string()
            .map_err(|_| invalid("workspace is not UTF-8"))
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
const MAX_NAME_BYTES: usize = 255;

fn leaf_name(label: &str) -> String {
    let leaf = label.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = leaf
        .chars()
        .filter(|c| !c.is_ascii_control())
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let whitespace = |c: char| c.is_whitespace() || c == '\u{feff}';
    let trim_end = |c| c == '.' || whitespace(c);
    let clean = clean
        .trim_start_matches(whitespace)
        .trim_end_matches(trim_end);
    let bounded = &clean[..clean.floor_char_boundary(MAX_NAME_BYTES)];
    let name = bounded.trim_end_matches(trim_end);
    if name.is_empty() {
        return "file".into();
    }
    // A long suffix can hide a device stem until the byte limit removes it.
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
    {
        let prefix = &name[..name.floor_char_boundary(MAX_NAME_BYTES - 1)];
        return format!("_{}", prefix.trim_end_matches(trim_end));
    }
    name.to_owned()
}

fn collision_key(name: &str) -> String {
    use caseless::Caseless as _;
    use unicode_normalization::UnicodeNormalization as _;

    name.nfd().default_case_fold().nfd().collect()
}

fn unique_name(label: &str, names: &mut BTreeSet<String>) -> String {
    let name = leaf_name(label);
    if names.insert(collision_key(&name)) {
        return name;
    }
    let (stem, extension) = name
        .rfind('.')
        .filter(|&i| i > 0)
        .map_or((name.as_str(), ""), |i| name.split_at(i));
    for index in 2_usize.. {
        let suffix = format!("_{index}");
        let budget = MAX_NAME_BYTES - suffix.len();
        let extension = &extension[..extension.floor_char_boundary(budget)];
        let stem = &stem[..stem.floor_char_boundary(budget - extension.len())];
        let candidate = leaf_name(&format!("{stem}{suffix}{extension}"));
        if names.insert(collision_key(&candidate)) {
            return candidate;
        }
    }
    unreachable!("more names than addressable memory")
}

fn validate_name(name: &str) -> io::Result<()> {
    if leaf_name(name) != name {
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
fn file_path(workspace: &Path, batch: &str, name: &str) -> PathBuf {
    workspace.join(".agents/uploads").join(batch).join(name)
}

pub(crate) fn create_client_batch(
    endpoint: &LocalExecutionEndpoint,
    batch: &str,
) -> io::Result<()> {
    #[cfg(test)]
    tests::materialize_checkpoint("allocation claim")?;
    let parent = PathBuf::from(".agents/uploads");
    endpoint.mutate_upload_tree(&TreeMutation::CreateDirectory {
        path: parent.clone(),
        recursive: true,
    })?;
    let path = parent.join(batch);
    endpoint.mutate_upload_tree(&TreeMutation::CreateDirectory {
        path,
        recursive: false,
    })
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
        Ok(match allocation.state {
            UploadState::Ready => UploadOutcome::Ready {
                files: self.receipts(session, batch)?,
            },
            UploadState::Failed { .. } => UploadOutcome::Failed,
            UploadState::Claimed | UploadState::Writing => UploadOutcome::Unresolved,
        })
    }
    pub(crate) fn validate(&self) -> io::Result<()> {
        let mut operations = BTreeSet::new();
        for (batch, allocation) in &self.allocations {
            if let Some(operation) = &allocation.operation_id {
                validate_operation(operation)?;
                if !operations.insert(operation) {
                    return Err(invalid("invalid upload operation state"));
                }
            }
            validate_workspace(&allocation.workspace.path)?;
            if !valid_upload_batch_id(batch)
                || allocation.files.is_empty()
                || allocation.state != UploadState::Ready && allocation.operation_id.is_none()
            {
                return Err(invalid("invalid owned upload allocation"));
            }
            let mut names = BTreeSet::new();
            let mut admitted_bytes = 0usize;
            for file in &allocation.files {
                admitted_bytes = admitted_bytes
                    .checked_add(file.admitted_bytes)
                    .ok_or_else(|| invalid("invalid admitted upload transfer size"))?;
                validate_name(&file.name)?;
                if !valid_identity(&file.token) || !names.insert(collision_key(&file.name)) {
                    return Err(invalid("invalid owned upload entry"));
                }
            }
        }
        Ok(())
    }
    fn claim(
        &mut self,
        operation: String,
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
                Ok(UploadEntry {
                    name: unique_name(&file.name, &mut names),
                    admitted_bytes: file.data.size(),
                    token: identity()?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let batch = uuid::Uuid::new_v4().to_string();
        if self.allocations.contains_key(&batch) {
            return Err(invalid("upload allocation collision"));
        }
        self.allocations.insert(
            batch.clone(),
            UploadAllocation {
                operation_id: Some(operation),
                state: UploadState::Claimed,
                workspace,
                files: entries,
            },
        );
        Ok(batch)
    }
    pub(crate) fn materialize_on_client(
        &self,
        endpoint: &LocalExecutionEndpoint,
        batch: &str,
        files: Vec<UploadFile>,
    ) -> io::Result<UploadStamps> {
        let allocation = &self.allocations[batch];
        if allocation.state != UploadState::Writing
            || endpoint.upload_workspace()? != allocation.workspace
            || allocation.files.len() != files.len()
        {
            return Err(invalid(
                "upload execution context does not match allocation",
            ));
        }
        let directory = Path::new(".agents/uploads").join(batch);
        #[cfg(test)]
        tests::materialize_checkpoint("batch directory")?;
        let mut stamps = Vec::with_capacity(files.len());
        let mut buffer = vec![0_u8; MAX_RAW_CHUNK_BYTES];
        for (entry, file) in allocation.files.iter().zip(files) {
            if entry.admitted_bytes != file.data.size() {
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

    pub(crate) fn receipt_content(
        &self,
        session: &SessionId,
        receipts: &[UploadReceipt],
    ) -> io::Result<Vec<crate::message::types::UserContentBlock>> {
        let mut total = 0usize;
        receipts
            .iter()
            .map(|receipt| {
                if &receipt.session_id != session {
                    return Err(invalid("upload receipt belongs to another Session"));
                }
                let reference = UploadedFileRef {
                    batch_id: receipt.batch_id.clone(),
                    name: receipt.name.clone(),
                };
                let (_, entry) = self.lookup(&reference)?;
                if entry.token != receipt.token {
                    return Err(invalid("unknown upload receipt"));
                }
                total = total
                    .checked_add(entry.admitted_bytes)
                    .ok_or_else(|| invalid("user input upload size overflow"))?;
                Ok(crate::message::types::UserContentBlock::UploadedFile(
                    reference,
                ))
            })
            .collect()
    }
    fn lookup(&self, reference: &UploadedFileRef) -> io::Result<(&UploadAllocation, &UploadEntry)> {
        let allocation = self
            .allocations
            .get(&reference.batch_id)
            .filter(|a| a.state == UploadState::Ready)
            .ok_or_else(|| invalid("unknown or unready upload batch"))?;
        let entry = allocation
            .files
            .iter()
            .find(|e| e.name == reference.name)
            .ok_or_else(|| invalid("unknown uploaded file"))?;
        Ok((allocation, entry))
    }
    fn resolve(&self, reference: &UploadedFileRef) -> io::Result<String> {
        let (allocation, entry) = self.lookup(reference)?;
        allocation.path(&reference.batch_id, entry)
    }
    fn editor_receipt(
        &self,
        session: &SessionId,
        reference: &UploadedFileRef,
    ) -> io::Result<UploadReceipt> {
        let (_, entry) = self.lookup(reference)?;
        Ok(entry.receipt(session, &reference.batch_id))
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
                UserContentBlock::UploadedFile(reference) => self
                    .editor_receipt(session, reference)
                    .map(UserInputBlock::Upload),
                _ => Err(invalid("unsupported editor content")),
            })
            .collect()
    }
    pub(crate) fn receipts(
        &self,
        session: &SessionId,
        batch: &str,
    ) -> io::Result<Vec<UploadedFile>> {
        let allocation = self
            .allocations
            .get(batch)
            .filter(|a| a.state == UploadState::Ready)
            .ok_or_else(|| invalid("upload is not committed"))?;
        allocation
            .files
            .iter()
            .map(|entry| {
                let receipt = entry.receipt(session, batch);
                let file = UploadedFileRef {
                    batch_id: batch.into(),
                    name: entry.name.clone(),
                };
                let path = allocation.path(batch, entry)?;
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
        reference: &UploadedFileRef,
    ) -> Result<UploadReceipt, SessionError> {
        let session =
            self.document
                .sessions
                .get(session_id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: session_id.clone(),
                })?;
        session
            .uploads
            .editor_receipt(session_id, reference)
            .map_err(|error| SessionError::Catalog {
                detail: error.to_string(),
            })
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
    pub(crate) fn claim_upload(
        &mut self,
        session: &SessionId,
        workspace: UploadWorkspace,
        operation: String,
        files: &[UploadFile],
    ) -> Result<(UploadRegistry, String), SessionError> {
        let mut registry = self.upload_registry(session)?;
        let fail = |e: io::Error| SessionError::Catalog {
            detail: e.to_string(),
        };
        if registry.outcome(session, &operation).map_err(fail)? != UploadOutcome::Absent {
            return Err(SessionError::Catalog {
                detail: "upload operation already claimed; read its status".into(),
            });
        }
        let batch = registry.claim(operation, workspace, files).map_err(fail)?;
        let allocation = &registry.allocations[&batch];
        if self.document.sessions.values().any(|s| {
            s.uploads
                .allocations
                .get(&batch)
                .is_some_and(|a| a.workspace == allocation.workspace)
        }) {
            return Err(fail(invalid("upload allocation collision")));
        }
        self.commit_uploads(session, registry.clone())?;
        Ok((registry, batch))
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
    pub(crate) fn inherit<'a>(
        &self,
        references: impl IntoIterator<Item = &'a UploadedFileRef>,
    ) -> io::Result<Self> {
        let mut result = Self::default();
        for reference in references {
            let (original, entry) = self.lookup(reference)?;
            let allocation = result
                .allocations
                .entry(reference.batch_id.clone())
                .or_insert_with(|| UploadAllocation {
                    operation_id: None,
                    state: UploadState::Ready,
                    workspace: original.workspace.clone(),
                    files: Vec::new(),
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
                    .resolve(reference)
                    .map_err(|e| e.to_string())?;
                Ok(crate::model::uploads::ResolvedUpload {
                    file: reference.clone(),
                    path,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(crate::model::uploads::UploadProjection { files })
    }
}

#[cfg(test)]
pub(crate) mod tests;
