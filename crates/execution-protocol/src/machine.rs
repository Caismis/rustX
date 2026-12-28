//! Machine admission, Session context routing and ordinary directory RPCs.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::process::{ProcessOperationKey, ServerIncarnation};
use crate::{ClientInstanceId, ClientRequest, EnvironmentId, Generation, SessionId};

/// Only canonical lowercase `UUIDv4` names can identify upload batch directories.
#[must_use]
pub fn valid_upload_batch_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| {
        id.get_version_num() == 4
            && id.get_variant() == uuid::Variant::RFC4122
            && id.hyphenated().to_string() == value
    })
}

/// Identity of the authenticated machine pair, independent of Session admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineAdmission {
    /// Negotiated execution protocol revision.
    pub version: u16,
    /// Incarnation used for operation keys on this connection.
    pub server_incarnation: ServerIncarnation,
    /// Logical execution environment of this Client.
    pub environment: EnvironmentId,
    /// Physical Client instance.
    pub instance: ClientInstanceId,
    /// Machine binding generation used in pairing and recovery.
    pub generation: Generation,
}

impl MachineAdmission {
    /// Derive the Session admission on this machine pair.
    #[must_use]
    pub fn session(
        &self,
        session: SessionId,
        generation: Generation,
        workspace: PathBuf,
    ) -> crate::Admission {
        crate::Admission {
            version: self.version,
            server_incarnation: self.server_incarnation,
            environment: self.environment.clone(),
            instance: self.instance.clone(),
            session,
            generation,
            workspace,
        }
    }
}

/// Client-local paths captured at startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachinePaths {
    /// Startup working directory.
    pub cwd: PathBuf,
    /// Explicit HOME in the Client's namespace.
    pub home: PathBuf,
    /// Platform roots offered for navigation.
    pub roots: Vec<PathBuf>,
    /// Physical path to the User resource tree.
    pub user_root: PathBuf,
}

/// One generation of a Session's execution context on this Client.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextId {
    /// Session owning the context.
    pub session: SessionId,
    /// Generation assigned by the Server for this Session.
    pub generation: Generation,
}

impl From<&crate::Admission> for ContextId {
    fn from(admission: &crate::Admission) -> Self {
        Self {
            session: admission.session.clone(),
            generation: admission.generation,
        }
    }
}

impl From<&ProcessOperationKey> for ContextId {
    fn from(key: &ProcessOperationKey) -> Self {
        Self {
            session: key.session.clone(),
            generation: key.generation,
        }
    }
}

/// The retained identity of a registered directory in the Client's filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryIdentity {
    /// Device number.
    pub device: crate::DecimalU64,
    /// Inode number.
    pub inode: crate::DecimalU64,
}

/// The canonical Client path and physical identity captured during registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedDirectory {
    /// Absolute directory path with aliases resolved on the Client.
    pub path: PathBuf,
    /// Identity of the directory at registration time.
    pub identity: DirectoryIdentity,
}

/// One request on the machine data lane. Delegated relays carry only `ClientRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
#[allow(
    clippy::large_enum_variant,
    reason = "Session operations dominate this lane and fit in one bounded stack value"
)]
pub enum MachineRequest {
    /// Client-owned managed directory operation.
    Workspace(WorkspaceOperation),
    /// Pair liveness check.
    Ping,
    /// An ordinary directory listing on the Client's filesystem.
    ListDirectory {
        /// Absolute path on the Client.
        path: PathBuf,
        /// Case-insensitive literal substring to match against directory names.
        filter: Option<String>,
        /// Opaque continuation for this absolute path and filter.
        cursor: Option<String>,
    },
    /// A non-recursive directory creation on the Client's filesystem.
    CreateDirectory {
        /// Absolute parent path on the Client.
        parent: PathBuf,
        /// Single directory name.
        name: String,
    },
    /// Resolve a directory alias and capture its identity for registration.
    ResolveDirectory {
        /// Absolute path supplied to registration.
        path: PathBuf,
    },
    /// Open one Session context at an existing physical workspace root.
    /// New contexts use strictly increasing generations across the machine pair.
    OpenContext {
        /// Context to admit.
        context: ContextId,
        /// Absolute physical directory on the Client.
        workspace: PathBuf,
        /// Registration identity, when the Server has one.
        expected: Option<DirectoryIdentity>,
    },
    /// Select an existing context after the Server reestablishes a data lane.
    ResumeContext {
        /// Retained context to select.
        context: ContextId,
        /// Absolute physical directory recorded on the Server.
        workspace: PathBuf,
    },
    /// Remove an owned upload batch at a previously verified Workspace.
    RemoveUploadBatch {
        /// Physical directory and captured identity from the durable upload claim.
        workspace: ResolvedDirectory,
        /// Canonical `UUIDv4` directory name under .agents/uploads.
        batch_id: String,
    },
    /// Close a Session context and settle its resources.
    CloseContext {
        /// Context to close.
        context: ContextId,
    },
    /// Scope a request to an already admitted Session.
    Session {
        /// Context owning the request and any referenced resources.
        context: ContextId,
        /// Operation to execute.
        request: ClientRequest,
    },
}

/// The maximum combined number of visible and hidden entries in a listing.
pub const MAX_BROWSE_ENTRIES: usize = 1_000;

/// One directory or symlink to a directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowseEntry {
    /// The immediate child name.
    pub name: String,
    /// Whether the name starts with a dot.
    pub hidden: bool,
    /// Whether this entry links to its target directory.
    pub symlink: bool,
}

/// One sorted page of a filtered directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowseDirectory {
    /// Physical folder selected for a new managed workspace.
    pub identity: DirectoryIdentity,
    /// The absolute requested path.
    pub path: PathBuf,
    /// The Client's explicit HOME.
    pub home: PathBuf,
    /// Absolute ancestors from the platform root through `path`.
    pub breadcrumbs: Vec<PathBuf>,
    /// Direct children that matched the filter, up to the count and frame bounds.
    pub entries: Vec<BrowseEntry>,
    /// All hidden directories matching the filter, including omitted entries.
    pub hidden_count: usize,
    /// Resume after the last returned name, absent on the final page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Stable error codes for ordinary directory operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "kebab-case")]
pub enum DirectoryError {
    /// The listing changed during or between page reads.
    #[error("directory changed, restart browsing")]
    Changed,
    /// The path or name is invalid.
    #[error("invalid directory path or name")]
    Invalid,
    /// The requested directory or an ancestor does not exist.
    #[error("directory not found")]
    NotFound,
    /// A path component is not a directory.
    #[error("path is not a directory")]
    NotADirectory,
    /// A file, directory or link is already at the requested name.
    #[error("entry already exists")]
    AlreadyExists,
    /// The OS denied the operation.
    #[error("directory access denied")]
    PermissionDenied,
    /// The OS could not complete the operation or the reply did not fit.
    #[error("directory operation unavailable")]
    Unavailable,
}

/// Operations on a Client-owned managed Workspace. Only the Client chooses paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum WorkspaceOperation {
    /// Read the exact authored resources for review.
    Inspect { source: ResolvedDirectory },
    /// Populate a private sibling of a reserved destination.
    Stage {
        parent: Option<ResolvedDirectory>,
        id: String,
        source: Option<ResolvedDirectory>,
        digest: String,
    },
    /// Atomically expose a previously staged directory.
    Publish {
        parent: Option<ResolvedDirectory>,
        source: Option<ResolvedDirectory>,
        id: String,
        identity: DirectoryIdentity,
        digest: String,
    },
    /// Remove only a selected, physically verified managed instance.
    Delete {
        parent: PathBuf,
        id: String,
        identity: DirectoryIdentity,
    },
}

/// Successful machine result. Configuration is private to native validation.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceResult {
    /// Existing User sources, without their contents.
    pub user_sources: Vec<String>,
    /// Excluded Python tool directories.
    pub python_omitted: bool,
    /// Inspected, staged or published location.
    pub directory: Option<ResolvedDirectory>,
    /// Relative paths included in the reviewed manifest.
    pub files: Vec<String>,
    /// Digest of paths, executable bits and bytes. Empty for blank creation.
    pub digest: String,
    /// Authored rustx.toml, never merged with User settings.
    pub config: Option<String>,
}

/// Only reserved canonical `UUIDv7` names may address managed instances.
#[must_use]
pub fn valid_workspace_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| {
        id.get_version_num() == 7
            && id.get_variant() == uuid::Variant::RFC4122
            && id.hyphenated().to_string() == value
    })
}
