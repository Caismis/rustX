//! Activation identities are consumed privately before executable publication.
//! A namespace lock excludes recovery throughout initialization; atomic rename
//! publishes the complete authority. Private abandoned identities remain consumed.
//! Published authority is installed before admission and always needs exact proof.
//!
//! The parent acquires an exclusive open-file-description lock before Reserved
//! and passes a duplicate to the child on fd 2. Closing the parent's descriptor
//! never unlocks a surviving child's copy. The child takes its CLOEXEC copy
//! before composition and redirects stderr back to diagnostics. Recovery must
//! acquire that same inode, then consume explicit Unstarted or Quiescent state;
//! neither a missing file nor process disappearance is evidence.
//!
//! The lease inode itself is the list of allocations awaiting a durable claim.
//! Before Reserved/ownership it lives under the Session's pending directory.
//! After the journal commit a rename installs the same inode beside its receipt.
//! The inherited descriptor and the child's receipt path never move together.
//!
//! Evidence lives outside the disposable incarnation directory and is retained
//! until Session deletion. In particular physical cleanup cannot destroy it
//! before terminal/rollback durability acknowledges the proof.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::ipc::SubagentChildSpec;
use crate::runtime::identity::{ConversationId, SessionId, SubagentId};
use crate::runtime::local_storage::ProductRoot;

const LEASE: &str = "physical-owner";
const RECEIPT: &str = "physical-settlement.json";
const EVIDENCE: &str = "physical-settlement";
const RETIRED_CONTINUATIONS: &str = "continuations";
const ALLOCATION_OWNER: &str = ".allocation-owner";
const PRIVATE: &str = ".pending-";
const ABANDONED: &str = ".abandoned-";

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AllocationBoundary {
    Created,
    LeaseCreated,
    Initialized,
    Published,
}

fn allocation_lock(directory: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join(ALLOCATION_OWNER))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Unstarted,
    Running,
    Quiescent,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    activation: SubagentId,
    conversation: ConversationId,
    phase: Phase,
}

#[derive(Debug)]
struct PhysicalLease {
    // Do not use an RAII wrapper that calls LOCK_UN in Drop: that would unlock
    // all inherited duplicates. File close releases flock only on the last
    // descriptor referring to this open file description (Unix flock).
    lock: File,
    path: PathBuf,
    activation: SubagentId,
    conversation: ConversationId,
}

impl PhysicalLease {
    fn publish(&self, phase: Phase) -> std::io::Result<()> {
        write_receipt(
            &self.path,
            &Receipt {
                activation: self.activation.clone(),
                conversation: self.conversation.clone(),
                phase,
            },
        )
    }
}

#[derive(Debug)]
pub(crate) struct ParentPhysicalLease(PhysicalLease);

#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub(crate) struct AllocationError {
    source: std::io::Error,
    pub(crate) consumed: bool,
}

impl ParentPhysicalLease {
    pub(crate) fn reserve(
        product: &ProductRoot,
        session: &SessionId,
        conversation: &ConversationId,
        activation: &SubagentId,
    ) -> Result<Self, AllocationError> {
        Self::reserve_inner(
            product,
            session,
            conversation,
            activation,
            #[cfg(test)]
            |_| Ok(()),
        )
    }

    fn reserve_inner(
        product: &ProductRoot,
        session: &SessionId,
        conversation: &ConversationId,
        activation: &SubagentId,
        #[cfg(test)] boundary: impl Fn(AllocationBoundary) -> std::io::Result<()>,
    ) -> Result<Self, AllocationError> {
        let mut consumed = false;
        Self::initialize(
            product,
            session,
            conversation,
            activation,
            &mut consumed,
            #[cfg(test)]
            boundary,
        )
        .map_err(|source| AllocationError { source, consumed })
    }

    fn initialize(
        product: &ProductRoot,
        session: &SessionId,
        conversation: &ConversationId,
        activation: &SubagentId,
        consumed: &mut bool,
        #[cfg(test)] boundary: impl Fn(AllocationBoundary) -> std::io::Result<()>,
    ) -> std::io::Result<Self> {
        let path = evidence_path(product, session, conversation, activation)?;
        let parent = path.parent().expect("activation evidence parent");
        std::fs::create_dir_all(parent)?;
        let allocation = allocation_lock(parent)?;
        allocation.lock()?;
        let pending = parent.join(format!("{PRIVATE}{}", activation.as_str()));
        let abandoned = parent.join(format!("{ABANDONED}{}", activation.as_str()));
        if path.try_exists()? || abandoned.try_exists()? || pending.try_exists()? {
            *consumed = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "activation identity consumed",
            ));
        }
        let leases = pending_directory(product, session)?;
        std::fs::create_dir_all(&leases)?;
        std::fs::create_dir(&pending)?;
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(pending_lease(&leases, conversation, activation))?;
        *consumed = true;
        #[cfg(test)]
        boundary(AllocationBoundary::Created)?;
        // No executable can be published until this inode and its directory
        // entry are durable. The ancestor loop also persists the Session entry.
        file.try_lock()?;
        file.sync_all()?;
        File::open(&leases)?.sync_all()?;
        for directory in parent.ancestors() {
            File::open(directory)?.sync_all()?;
            if directory == product.root() {
                break;
            }
        }
        #[cfg(test)]
        boundary(AllocationBoundary::LeaseCreated)?;
        let mut owner = Self(PhysicalLease {
            lock: file,
            path: pending.clone(),
            activation: activation.clone(),
            conversation: conversation.clone(),
        });
        // This whole directory is still private. Its rename below publishes
        // the fsynced initial receipt, so no second receipt rename is needed.
        let mut initial = File::create_new(pending.join(RECEIPT))?;
        initial.write_all(&serde_json::to_vec(&Receipt {
            activation: activation.clone(),
            conversation: conversation.clone(),
            phase: Phase::Unstarted,
        })?)?;
        initial.sync_all()?;
        File::open(&pending)?.sync_all()?;
        #[cfg(test)]
        boundary(AllocationBoundary::Initialized)?;
        std::fs::rename(&pending, &path)?;
        owner.0.path.clone_from(&path);
        File::open(parent)?.sync_all()?;
        #[cfg(test)]
        boundary(AllocationBoundary::Published)?;
        Ok(owner)
    }

    #[cfg(test)]
    pub(crate) fn reserve_at_boundaries(
        product: &ProductRoot,
        session: &SessionId,
        conversation: &ConversationId,
        activation: &SubagentId,
        boundary: impl Fn(AllocationBoundary) -> std::io::Result<()>,
    ) -> Result<Self, AllocationError> {
        Self::reserve_inner(product, session, conversation, activation, boundary)
    }

    pub(crate) fn inherited_file(&self) -> std::io::Result<File> {
        self.0.lock.try_clone()
    }

    #[cfg(test)]
    pub(crate) fn duplicate_lock_for_test(&self) -> std::io::Result<File> {
        self.0.lock.try_clone()
    }

    pub(crate) fn publish_quiescent(&self) -> std::io::Result<()> {
        self.0.publish(Phase::Quiescent)
    }
}

pub(crate) struct ChildPhysicalLease(PhysicalLease);

impl ChildPhysicalLease {
    pub(crate) fn acquire(spec: &SubagentChildSpec) -> std::io::Result<Self> {
        let product = ProductRoot::existing(&spec.product_root)?;
        let path = evidence_path(
            &product,
            &spec.session_id,
            &spec.child_conversation_id,
            &spec.subagent_id,
        )?;
        let inherited = File::from(std::io::stderr().as_fd().try_clone_to_owned()?);
        let staged = pending_lease(
            &pending_directory(&product, &spec.session_id)?,
            &spec.child_conversation_id,
            &spec.subagent_id,
        );
        let expected = lease_at(&staged, &path)?.metadata()?;
        let actual = inherited.metadata()?;
        if expected.dev() != actual.dev() || expected.ino() != actual.ino() {
            return Err(std::io::Error::other(
                "child physical authority descriptor mismatch",
            ));
        }
        let diagnostics = OpenOptions::new()
            .create(true)
            .append(true)
            .open(spec.runtime_root()?.join("diagnostics.log"))?;
        nix::unistd::dup2_stderr(&diagnostics).map_err(std::io::Error::other)?;
        Self::acquire_inherited(
            path,
            inherited,
            spec.subagent_id.clone(),
            spec.child_conversation_id.clone(),
        )
    }

    fn acquire_inherited(
        path: PathBuf,
        lock: File,
        activation: SubagentId,
        conversation: ConversationId,
    ) -> std::io::Result<Self> {
        let receipt = read_receipt(&path.join(RECEIPT))?
            .ok_or_else(|| std::io::Error::other("missing physical authority"))?;
        if receipt.activation != activation
            || receipt.conversation != conversation
            || receipt.phase != Phase::Unstarted
        {
            return Err(std::io::Error::other("physical authority is not unstarted"));
        }
        let owner = Self(PhysicalLease {
            lock,
            path,
            activation,
            conversation,
        });
        owner.0.publish(Phase::Running)?;
        Ok(owner)
    }

    #[cfg(test)]
    pub(crate) fn acquire_from_parent(
        parent: &ParentPhysicalLease,
        activation: &SubagentId,
        conversation: &ConversationId,
    ) -> std::io::Result<Self> {
        Self::acquire_inherited(
            parent.0.path.clone(),
            parent.inherited_file()?,
            activation.clone(),
            conversation.clone(),
        )
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        path: PathBuf,
        activation: SubagentId,
        conversation: ConversationId,
    ) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(path.join(LEASE))?;
        file.try_lock()?;
        let owner = Self(PhysicalLease {
            lock: file,
            path,
            activation,
            conversation,
        });
        owner.0.publish(Phase::Running)?;
        Ok(owner)
    }

    pub(crate) fn publish_quiescent(&self) -> std::io::Result<()> {
        self.0.publish(Phase::Quiescent)
    }
}

/// Retains the exclusive inode until the durable fact consumes the proof.
#[derive(Debug)]
pub(crate) struct RecoveredPhysicalProof {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "held only for its kernel lock lifetime")
    )]
    lock: File,
}

#[cfg(test)]
impl RecoveredPhysicalProof {
    pub(crate) fn duplicate_for_test(&self) -> std::io::Result<Self> {
        Ok(Self {
            lock: self.lock.try_clone()?,
        })
    }
}

pub(crate) fn prove(
    product: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    activation: &SubagentId,
) -> std::io::Result<Option<RecoveredPhysicalProof>> {
    prove_with_lock(product, session, conversation, activation, ProofLock::Try)
}

#[derive(Clone, Copy)]
enum ProofLock {
    Try,
    #[cfg(test)]
    AwaitRelease,
}

#[cfg(test)]
pub(crate) fn prove_after_release(
    product: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    activation: &SubagentId,
) -> std::io::Result<Option<RecoveredPhysicalProof>> {
    prove_with_lock(
        product,
        session,
        conversation,
        activation,
        ProofLock::AwaitRelease,
    )
}

fn prove_with_lock(
    product: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    activation: &SubagentId,
    locking: ProofLock,
) -> std::io::Result<Option<RecoveredPhysicalProof>> {
    let path = evidence_path(product, session, conversation, activation)?;
    let parent = path.parent().expect("activation evidence parent");
    if !parent.try_exists()? {
        return Ok(None);
    }
    let allocation = allocation_lock(parent)?;
    match locking {
        #[cfg(test)]
        ProofLock::AwaitRelease => allocation.lock()?,
        ProofLock::Try => match allocation.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        },
    }
    if !path.try_exists()? {
        let pending = parent.join(format!("{PRIVATE}{}", activation.as_str()));
        let abandoned = parent.join(format!("{ABANDONED}{}", activation.as_str()));
        if pending.try_exists()? {
            std::fs::rename(pending, &abandoned)?;
        } else if !abandoned.try_exists()? {
            return Ok(None);
        }
        File::open(parent)?.sync_all()?;
        return Ok(Some(RecoveredPhysicalProof { lock: allocation }));
    }
    if path.join(RETIRED_CONTINUATIONS).try_exists()? {
        // Parent-owned helper lifetimes belonged to the retired Git workspace
        // manager. Their absence of a current owner is never proof.
        return Err(std::io::Error::other(
            "physical allocation carries retired parent continuation authority",
        ));
    }
    let staged = pending_lease(
        &pending_directory(product, session)?,
        conversation,
        activation,
    );
    prove_at(&path, &staged, conversation, activation, locking)
}

fn prove_at(
    path: &Path,
    staged: &Path,
    conversation: &ConversationId,
    activation: &SubagentId,
    locking: ProofLock,
) -> std::io::Result<Option<RecoveredPhysicalProof>> {
    let file = match lease_at(staged, path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let await_release = match locking {
        ProofLock::Try => false,
        #[cfg(test)]
        ProofLock::AwaitRelease => true,
    };
    if await_release {
        file.lock()?;
    } else {
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
    let Some(mut receipt) = read_receipt(&path.join(RECEIPT))? else {
        return Ok(None);
    };
    if receipt.activation != *activation || receipt.conversation != *conversation {
        return Err(std::io::Error::other(
            "physical authority identity mismatch",
        ));
    }
    match receipt.phase {
        Phase::Running => return Ok(None),
        Phase::Unstarted => {
            receipt.phase = Phase::Quiescent;
            write_receipt(path, &receipt)?;
        }
        Phase::Quiescent => {}
    }
    Ok(Some(RecoveredPhysicalProof { lock: file }))
}

fn evidence_path(
    product: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    activation: &SubagentId,
) -> std::io::Result<PathBuf> {
    product.confined(
        &super::child_conversation_allocation_path(product.root(), session, conversation)
            .join(EVIDENCE)
            .join(activation.as_str()),
    )
}

fn pending_directory(product: &ProductRoot, session: &SessionId) -> std::io::Result<PathBuf> {
    product.confined(
        &product
            .root()
            .join("sessions")
            .join(session.as_str())
            .join("pending-children"),
    )
}

fn pending_lease(dir: &Path, conversation: &ConversationId, activation: &SubagentId) -> PathBuf {
    dir.join(format!("{conversation}@{activation}"))
}

// Only pending -> installed is possible. If the first open races the rename,
// the second sees the same inode at its destination. Never create a new lock.
fn lease_at(staged: &Path, path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    match options.open(staged) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            options.open(path.join(LEASE))
        }
        other => other,
    }
}

/// Called only once the journal names this activation, or after explicit
/// orphan proof and a durable ordinal reservation. A crash before this rename
/// leaves a discoverable inode that the next opener can finish installing.
pub(crate) fn install_lease(
    product: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    activation: &SubagentId,
) -> std::io::Result<()> {
    let from = pending_lease(
        &pending_directory(product, session)?,
        conversation,
        activation,
    );
    if !from.try_exists()? {
        return Ok(());
    }
    let mut path = evidence_path(product, session, conversation, activation)?;
    if !path.try_exists()? {
        path.set_file_name(format!("{ABANDONED}{activation}"));
    }
    std::fs::rename(from, path.join(LEASE))?;
    File::open(path)?.sync_all()
}

pub(crate) fn pending_allocations(
    product: &ProductRoot,
    session: &SessionId,
) -> std::io::Result<Vec<(SubagentId, ConversationId)>> {
    let entries = match std::fs::read_dir(pending_directory(product, session)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((conversation, activation)) = name.to_str().and_then(|s| s.split_once('@')) else {
            return Err(std::io::Error::other("invalid child lease identity"));
        };
        match entry.file_type() {
            Ok(kind) if kind.is_file() => {}
            // A different Conversation can finish publication during enumeration.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
            _ => return Err(std::io::Error::other("invalid child lease")),
        }
        ids.push((
            SubagentId::new(activation),
            ConversationId::new(conversation),
        ));
    }
    Ok(ids)
}

pub(crate) fn install_owned(
    spawn: &super::SubagentSpawnPlan,
    conversation: &ConversationId,
    activation: &SubagentId,
) {
    if let Err(error) = install_lease(
        &spawn.product_root,
        &spawn.session_id,
        conversation,
        activation,
    ) {
        tracing::warn!(%error, %activation,"pending child lease will be reconciled on next open");
    }
}

pub(crate) fn consumed_session_allocations(
    product: &ProductRoot,
    session: &SessionId,
) -> std::io::Result<Vec<(SubagentId, ConversationId)>> {
    let directory = product.confined(
        &product
            .root()
            .join("sessions")
            .join(session.as_str())
            .join("conversations"),
    )?;
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let conversation =
                ConversationId::new(entry.file_name().to_string_lossy().into_owned());
            ids.extend(
                consumed_activation_ids(product, session, &conversation)?
                    .into_iter()
                    .map(|activation| (activation, conversation.clone())),
            );
        }
    }
    Ok(ids)
}

/// Activation names in this durable allocation namespace are consumed even if
/// the parent died before Reserved reached `SQLite`. The registry reseeds from
/// these positive facts, never from an absent process or receipt.
pub(crate) fn consumed_activation_ids(
    product: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
) -> std::io::Result<Vec<SubagentId>> {
    let allocation =
        super::child_conversation_allocation_path(product.root(), session, conversation);
    let directory = product.confined(&allocation.join(EVIDENCE))?;
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let identity = name
                .strip_prefix(PRIVATE)
                .or_else(|| name.strip_prefix(ABANDONED))
                .unwrap_or(&name);
            ids.push(SubagentId::new(identity));
        }
    }
    Ok(ids)
}

fn write_receipt(path: &Path, receipt: &Receipt) -> std::io::Result<()> {
    let temporary = path.join("physical-settlement.pending");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec(receipt)?)?;
    file.sync_all()?;
    std::fs::rename(temporary, path.join(RECEIPT))?;
    File::open(path)?.sync_all()
}

fn read_receipt(path: &Path) -> std::io::Result<Option<Receipt>> {
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() || metadata.len() > 4096 => {
            return Err(std::io::Error::other("invalid physical settlement receipt"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod inheritance_tests {
    use super::*;
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    fn identities() -> (SessionId, ConversationId, SubagentId) {
        (
            SessionId::new("ses_01900000-0000-7000-8000-000000000001"),
            ConversationId::new("conv_01900000-0000-7000-8000-000000000002"),
            SubagentId::new("activation:1"),
        )
    }

    #[test]
    fn live_private_initializer_excludes_recovery_at_every_publication_boundary() {
        for boundary in [
            AllocationBoundary::Created,
            AllocationBoundary::LeaseCreated,
            AllocationBoundary::Initialized,
            AllocationBoundary::Published,
        ] {
            let directory = tempfile::tempdir().unwrap();
            let product = ProductRoot::create(directory.path()).unwrap();
            let (session, conversation, activation) = identities();
            let owner = ParentPhysicalLease::reserve_at_boundaries(
                &product,
                &session,
                &conversation,
                &activation,
                |at| {
                    if at == boundary {
                        assert!(prove(&product, &session, &conversation, &activation)?.is_none());
                        assert_eq!(
                            consumed_activation_ids(&product, &session, &conversation)?,
                            vec![activation.clone()]
                        );
                    }
                    Ok(())
                },
            )
            .unwrap();
            assert!(
                prove(&product, &session, &conversation, &activation)
                    .unwrap()
                    .is_none()
            );
            drop(owner);
            assert!(
                prove_after_release(&product, &session, &conversation, &activation)
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn published_initialization_error_never_excuses_missing_or_corrupt_evidence() {
        for damage in [LEASE, RECEIPT, "corrupt", "mismatched"] {
            let directory = tempfile::tempdir().unwrap();
            let product = ProductRoot::create(directory.path()).unwrap();
            let (session, conversation, activation) = identities();
            let path = evidence_path(&product, &session, &conversation, &activation).unwrap();
            assert!(
                ParentPhysicalLease::reserve_at_boundaries(
                    &product,
                    &session,
                    &conversation,
                    &activation,
                    |at| {
                        if at != AllocationBoundary::Published {
                            return Ok(());
                        }
                        match damage {
                            LEASE => std::fs::remove_file(pending_lease(
                                &pending_directory(&product, &session)?,
                                &conversation,
                                &activation,
                            ))?,
                            RECEIPT => std::fs::remove_file(path.join(damage))?,
                            "corrupt" => std::fs::write(path.join(RECEIPT), b"invalid")?,
                            _ => write_receipt(
                                &path,
                                &Receipt {
                                    activation: SubagentId::new("wrong"),
                                    conversation: conversation.clone(),
                                    phase: Phase::Unstarted,
                                },
                            )?,
                        }
                        Err(std::io::Error::other("error after publication"))
                    }
                )
                .is_err()
            );
            assert!(!matches!(
                prove_after_release(&product, &session, &conversation, &activation),
                Ok(Some(_))
            ));
            assert!(
                ParentPhysicalLease::reserve(&product, &session, &conversation, &activation)
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn unstarted_authority_excludes_recovery_until_inherited_child_descriptor_closes() {
        let directory = tempfile::tempdir().unwrap();
        let product = ProductRoot::create(directory.path()).unwrap();
        let (session, conversation, activation) = identities();
        let parent =
            ParentPhysicalLease::reserve(&product, &session, &conversation, &activation).unwrap();
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "printf 'inherited\\n'; read release"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(parent.inherited_file().unwrap()))
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(
            lines.next_line().await.unwrap().as_deref(),
            Some("inherited")
        );
        drop(parent);
        assert!(
            prove(&product, &session, &conversation, &activation)
                .unwrap()
                .is_none()
        );
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"release\n")
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success());
        let proof = prove_after_release(&product, &session, &conversation, &activation)
            .unwrap()
            .unwrap();
        let path = evidence_path(&product, &session, &conversation, &activation).unwrap();
        assert_eq!(
            read_receipt(&path.join(RECEIPT)).unwrap().unwrap().phase,
            Phase::Quiescent
        );
        drop(proof);
        let conversation_root = path.parent().unwrap().parent().unwrap();
        let incarnation = conversation_root.join("incarnation-disposable");
        std::fs::create_dir(&incarnation).unwrap();
        std::fs::remove_dir(&incarnation).unwrap();
        assert!(
            prove_after_release(&product, &session, &conversation, &activation)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            consumed_activation_ids(&product, &session, &conversation).unwrap(),
            vec![activation.clone()]
        );
        assert!(
            ParentPhysicalLease::reserve(&product, &session, &conversation, &activation).is_err()
        );
    }

    #[test]
    fn moving_a_live_lease_preserves_inherited_and_quiescent_proof() {
        for before_receive in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let product = ProductRoot::create(directory.path()).unwrap();
            let (session, conversation, activation) = identities();
            let parent =
                ParentPhysicalLease::reserve(&product, &session, &conversation, &activation)
                    .unwrap();
            let path = evidence_path(&product, &session, &conversation, &activation).unwrap();
            let staged = pending_lease(
                &pending_directory(&product, &session).unwrap(),
                &conversation,
                &activation,
            );
            let original = parent.inherited_file().unwrap().metadata().unwrap();
            let install = || install_lease(&product, &session, &conversation, &activation).unwrap();
            let same_inode = || {
                let now = lease_at(&staged, &path).unwrap().metadata().unwrap();
                assert_eq!((now.dev(), now.ino()), (original.dev(), original.ino()));
            };
            assert_eq!(
                pending_allocations(&product, &session).unwrap(),
                vec![(activation.clone(), conversation.clone())]
            );
            same_inode();
            if before_receive {
                install();
            }
            same_inode();
            let child =
                ChildPhysicalLease::acquire_from_parent(&parent, &activation, &conversation)
                    .unwrap();
            drop(parent);
            if !before_receive {
                install();
            }
            same_inode();
            assert_eq!(pending_allocations(&product, &session).unwrap(), []);
            assert!(
                prove(&product, &session, &conversation, &activation)
                    .unwrap()
                    .is_none()
            );
            child.publish_quiescent().unwrap();
            assert!(
                prove(&product, &session, &conversation, &activation)
                    .unwrap()
                    .is_none()
            );
            drop(child);
            assert!(
                prove_after_release(&product, &session, &conversation, &activation)
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn released_running_authority_is_never_mistaken_for_a_quiescent_receipt() {
        let directory = tempfile::tempdir().unwrap();
        let product = ProductRoot::create(directory.path()).unwrap();
        let (session, conversation, activation) = identities();
        assert!(
            prove(&product, &session, &conversation, &activation)
                .unwrap()
                .is_none()
        );
        let parent =
            ParentPhysicalLease::reserve(&product, &session, &conversation, &activation).unwrap();
        let path = evidence_path(&product, &session, &conversation, &activation).unwrap();
        let child = ChildPhysicalLease::acquire_inherited(
            path.clone(),
            parent.inherited_file().unwrap(),
            activation.clone(),
            conversation.clone(),
        )
        .unwrap();
        drop(parent);
        drop(child);
        assert!(
            prove(&product, &session, &conversation, &activation)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            read_receipt(&path.join(RECEIPT)).unwrap().unwrap().phase,
            Phase::Running
        );
    }
}
