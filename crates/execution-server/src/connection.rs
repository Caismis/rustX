//! Typed data exchanges and validation on the admitted execution channel.

use super::*;
use rustx_execution_protocol::{TreeControl, TreeProgress};

pub(super) fn unknown_context() -> io::Error {
    read_error(ReadError::UnknownContext)
}

fn directory_error(error: DirectoryError) -> io::Error {
    let kind = match error {
        DirectoryError::Changed | DirectoryError::Unavailable => io::ErrorKind::Other,
        DirectoryError::Invalid => io::ErrorKind::InvalidInput,
        DirectoryError::NotFound => io::ErrorKind::NotFound,
        DirectoryError::NotADirectory => io::ErrorKind::NotADirectory,
        DirectoryError::AlreadyExists => io::ErrorKind::AlreadyExists,
        DirectoryError::PermissionDenied => io::ErrorKind::PermissionDenied,
    };
    io::Error::new(kind, error)
}

fn valid_installation_name(name: &str) -> bool {
    let path = Path::new(name);
    rustx_execution_protocol::skills::valid_package_path(path)
        && path.file_name() == Some(path.as_os_str())
}

/// One admitted local connection. Dropping it disconnects the binding.
///
/// The only flows are typed exchanges the Server initiates: [`ping`](Self::ping)
/// liveness and [`read_range`](Self::read_range), the one implemented physical
/// operation. There is no raw message path. A transport, protocol, or
/// unexpected-reply failure retires the stream: it is never reused while a
/// reply could still be outstanding, and later calls fail closed.
pub struct LocalConnection {
    pub(super) owner: Option<Arc<ConnectionOwner>>,
    pub(super) delegated_work: Option<delegation::DelegatedWork>,
    /// The data lane — the only dispatch channel.
    pub(super) channel: RecordChannel,
    /// The paired control lane's worker, stopped exactly once.
    pub(super) control: Option<ControlWorker>,
    pub(super) usable: bool,
    /// Whether the orderly transport close was already sent: `close`
    /// and `Drop` never send it twice.
    pub(super) closed: bool,
    pub(super) capabilities: BTreeSet<Capability>,
    pub(super) paths: Option<MachinePaths>,
    pub(super) user_root: PathBuf,
    pub(super) connection: ConnectionId,
    pub(super) machine_admission: Option<MachineAdmission>,
    pub(super) admission: Option<Admission>,
    pub(super) contexts: std::collections::HashMap<ContextId, Admission>,
}

/// A verified range reply from the Client.
///
/// The bytes were decoded and checked against the request bounds before
/// this value exists — the reply's own numbers are never trusted raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeRead {
    /// The returned bytes, already base64-decoded and bounded.
    pub bytes: Vec<u8>,
    /// The offset the bytes start at; equals the requested offset.
    pub offset: u64,
    /// The next offset to read, absent at end of file.
    pub next_offset: Option<u64>,
    /// The source-descriptor stamp of the file the bytes came from.
    pub metadata: FileStamp,
}

/// A bounded resource resolution and the paths that can invalidate it.
pub struct ResourceResolution {
    /// Verified physical target, if the Client found one.
    pub entry: Option<(PathBuf, EntryStamp)>,
    /// Workspace-relative watch dependencies.
    pub dependencies: Vec<PathBuf>,
}

/// A verified directory page reply from the Client.
///
/// Names, order, cursor, and every entry stamp were checked against the
/// request bounds before this value exists — the reply's own claims are
/// never trusted raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryListing {
    /// The revision the listing was verified under.
    pub revision: String,
    /// The page's entries in stable name order.
    pub entries: Vec<PageEntry>,
    /// The index the next page starts at, absent at the end.
    pub next_offset: Option<u32>,
    /// Hidden entries charged to an opted-in Skill discovery page.
    pub skipped: u32,
}

/// The result of one bounded Client continuation query.
pub enum ContinuationPage {
    /// A checked logical-text page.
    Lines(LinesPage),
    /// A checked byte range of a saved output.
    Range(RangeRead),
    /// A checked search page.
    Search(SearchResult),
}

/// A verified logical-text page reply from the Client.
///
/// The page's shown text, line and byte accounting, end reason, and
/// source stamp were checked against the request and the scanner's
/// complete-line contract before this value exists — the reply's own
/// claims are never trusted raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinesPage {
    /// The shown text: the page's joined lines, bounded.
    pub text: String,
    /// The addressable line count of the whole source.
    pub total_lines: u64,
    /// The shown element count of this page.
    pub shown_lines: u32,
    /// Why the page ended.
    pub end: LineEnd,
    /// The source-descriptor stamp of the file the page came from.
    pub metadata: FileStamp,
}

/// A verified document page reply from the Client.
///
/// `source` stamps the physical document the page came from and
/// `logical_bytes` is the full decoded Markdown length — independent of
/// the compressed source's size. The page's shown text, line and byte
/// accounting, and end reason passed the same complete-line contract a
/// `Lines` reply answers to, so the reply's own claims are never trusted
/// raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPage {
    /// The source-descriptor stamp of the document the page came from.
    pub source: FileStamp,
    /// The byte length of the complete decoded Markdown text.
    pub logical_bytes: u64,
    /// The shown text: the page's joined lines, bounded.
    pub text: String,
    /// The addressable line count of the whole decoded text.
    pub total_lines: u64,
    /// The shown element count of this page.
    pub shown_lines: u32,
    /// Why the page ended.
    pub end: LineEnd,
}

/// A verified bounded-search reply from the Client.
///
/// `body` is the selected record text — newline-joined records only,
/// never notices — and `matches` the primary record count. The reply's
/// own bounds and accounting were checked against the request before
/// this value exists; record display bytes are never parsed back for
/// authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// Preview records, at most `MAX_TEXT_BYTES` joined bytes.
    pub body: String,
    /// Selected primary records, including those outside the preview.
    pub matches: u64,
    /// At least one more match was excluded past the requested bound.
    pub hit_limit: bool,
    /// The joined preview could not fit another record.
    pub byte_limit: bool,
    /// At least one grep record was shortened for display.
    pub short_lines: bool,
    /// Verified Client publication outcome for a clipped preview.
    pub full_output: Option<rustx_execution_protocol::SearchOutput>,
    /// Why an incomplete scan stopped, including an empty prefix.
    pub incomplete: Option<rustx_execution_protocol::SearchIncomplete>,
}

/// Result of cleaning uploads at the Workspace identity recorded by the Server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadBatchCleanup {
    /// The owned allocation is durably absent.
    Complete,
    /// The Client found a different Workspace identity and left it untouched.
    WorkspaceReplaced,
}

/// This watch no longer covers its path and retains its native cleanup slot.
#[derive(Debug)]
pub struct WatchRetiring;

impl std::fmt::Display for WatchRetiring {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("watch cleanup is pending")
    }
}

impl std::error::Error for WatchRetiring {}

/// This MCP request was refused before it could reach the Execution Client.
#[derive(Debug)]
pub struct UnsentMcpExchange(io::Error);

impl std::fmt::Display for UnsentMcpExchange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for UnsentMcpExchange {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

enum ExchangeFailure {
    Refused(io::Error),
    Unknown(io::Error),
}

impl LocalConnection {
    /// The Session context selected for scoped operations.
    #[must_use]
    pub fn admission(&self) -> Option<&Admission> {
        self.admission.as_ref()
    }

    /// The authenticated physical pair's identity.
    #[must_use]
    pub fn machine_admission(&self) -> Option<&MachineAdmission> {
        self.machine_admission.as_ref()
    }

    /// Client-local startup paths reported by the authenticated machine.
    #[must_use]
    pub fn machine_paths(&self) -> Option<&MachinePaths> {
        self.paths.as_ref()
    }

    /// Admits a Session and selects it for subsequent scoped operations.
    /// Re-selecting an already open context never changes its workspace.
    ///
    /// # Errors
    /// Returns the physical workspace error, a closed-context refusal, or an exchange failure.
    pub fn open_context(
        &mut self,
        context: ContextId,
        workspace: PathBuf,
        expected: Option<DirectoryIdentity>,
    ) -> io::Result<&Admission> {
        self.bind_machine_context(
            &MachineRequest::OpenContext {
                context: context.clone(),
                workspace: workspace.clone(),
                expected,
            },
            context,
            workspace,
        )
    }

    /// Selects a context still retained by the Client after data-lane recovery.
    ///
    /// # Errors
    /// Returns an error if the context is gone, the directory has changed, or the exchange fails.
    pub fn resume_context(&mut self, context: ContextId, workspace: PathBuf) -> io::Result<()> {
        self.bind_machine_context(
            &MachineRequest::ResumeContext {
                context: context.clone(),
                workspace: workspace.clone(),
            },
            context,
            workspace,
        )
        .map(|_| ())
    }

    fn bind_machine_context(
        &mut self,
        request: &MachineRequest,
        context: ContextId,
        workspace: PathBuf,
    ) -> io::Result<&Admission> {
        let machine = self
            .machine_admission
            .as_ref()
            .ok_or(io::ErrorKind::Unsupported)?;
        let admission = machine.session(context.session.clone(), context.generation, workspace);
        match self.exchange_machine(request)? {
            ClientReply::ContextOpened => {
                self.contexts.insert(context, admission.clone());
                Ok(self.admission.insert(admission))
            }
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Selects a previously admitted context for subsequent scoped operations.
    ///
    /// # Errors
    /// Returns an error if this pair has no such admitted context.
    pub fn select_context(&mut self, context: &ContextId) -> io::Result<()> {
        self.admission = Some(
            self.contexts
                .get(context)
                .cloned()
                .ok_or_else(unknown_context)?,
        );
        Ok(())
    }

    /// Closes a context and confirms physical settlement independently of the machine pair.
    ///
    /// # Errors
    /// Returns an error for an unknown context, unconfirmed settlement or exchange failure.
    pub fn close_context(&mut self, context: &ContextId) -> io::Result<()> {
        self.contexts.remove(context);
        if self
            .admission
            .as_ref()
            .is_some_and(|admission| ContextId::from(admission) == *context)
        {
            self.admission = None;
        }
        match self.exchange_machine(&MachineRequest::CloseContext {
            context: context.clone(),
        })? {
            ClientReply::ContextClosed => Ok(()),
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Lists a directory on the authenticated Client without a Session.
    ///
    /// # Errors
    /// Returns a typed directory error or an exchange failure.
    pub fn list_directory(
        &mut self,
        path: &Path,
        filter: Option<&str>,
        cursor: Option<&str>,
    ) -> io::Result<BrowseDirectory> {
        match self.exchange_machine(&MachineRequest::ListDirectory {
            path: path.to_owned(),
            filter: filter.map(str::to_owned),
            cursor: cursor.map(str::to_owned),
        })? {
            ClientReply::DirectoryListed(listing)
                if listing.path.as_os_str() == path.as_os_str()
                    && self
                        .paths
                        .as_ref()
                        .is_some_and(|paths| listing.home == paths.home)
                    && listing.entries.len()
                        <= rustx_execution_protocol::machine::MAX_BROWSE_ENTRIES =>
            {
                Ok(listing)
            }
            ClientReply::DirectoryError(error) => Err(directory_error(error)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Creates one directory on the authenticated Client without a Session.
    ///
    /// # Errors
    /// Returns a typed directory error or an exchange failure. The operation is never retried.
    pub fn create_directory(&mut self, parent: &Path, name: &str) -> io::Result<PathBuf> {
        match self.exchange_machine(&MachineRequest::CreateDirectory {
            parent: parent.to_owned(),
            name: name.to_owned(),
        })? {
            ClientReply::DirectoryCreated { path }
                if path.as_os_str() == parent.join(name).as_os_str() =>
            {
                Ok(path)
            }
            ClientReply::DirectoryError(error) => Err(directory_error(error)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Resolve an absolute Client directory and capture its device and inode.
    ///
    /// # Errors
    /// Returns the physical directory error or a failed machine exchange.
    pub fn resolve_directory(
        &mut self,
        path: &Path,
    ) -> io::Result<rustx_execution_protocol::machine::ResolvedDirectory> {
        match self.exchange_machine(&MachineRequest::ResolveDirectory {
            path: path.to_owned(),
        })? {
            ClientReply::DirectoryResolved(directory)
                if is_normalized_absolute_path(&directory.path) =>
            {
                Ok(directory)
            }
            ClientReply::DirectoryError(error) => Err(directory_error(error)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Removes an owned upload batch from the captured physical Workspace.
    ///
    /// # Errors
    /// Returns an error if the Client cannot settle the cleanup.
    pub fn remove_upload_batch(
        &mut self,
        workspace: rustx_execution_protocol::machine::ResolvedDirectory,
        batch_id: String,
    ) -> io::Result<UploadBatchCleanup> {
        if !self.supports(Capability::TreeMutations) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match self.tree_exchange(
            &MachineRequest::RemoveUploadBatch {
                workspace,
                batch_id,
            },
            || Ok(()),
            |_, _| {},
        )? {
            ClientReply::TreeMutated(_) => Ok(UploadBatchCleanup::Complete),
            ClientReply::UploadCleanupWorkspaceReplaced => {
                Ok(UploadBatchCleanup::WorkspaceReplaced)
            }
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    fn exchange_machine(&mut self, request: &MachineRequest) -> io::Result<ClientReply> {
        if self.machine_admission.is_none() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let encoded = encode_record(request)?;
        self.gate()?;
        let deadline = Some(Instant::now() + PAGE_REQUEST_TIMEOUT);
        self.channel
            .send(&encoded, deadline)
            .and_then(|()| self.channel.receive(deadline))
            .map_err(|error| self.retire(error))
    }

    /// The User resource base as seen by this admitted peer.
    #[must_use]
    pub fn user_root(&self) -> &Path {
        &self.user_root
    }

    /// Whether this peer advertised a capability at admission.
    #[must_use]
    pub fn supports(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Whether this data lane still belongs to the current authenticated pair.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.usable
            && !self.closed
            && self
                .owner
                .as_ref()
                .is_none_or(|owner| owner.is_live(&self.connection))
    }

    /// The server-generated identity of this connection.
    #[must_use]
    pub fn connection_id(&self) -> &ConnectionId {
        &self.connection
    }

    /// The permission gate, linearized under the binding mutex before any
    /// request byte is written: dispatch proceeds only while this exact
    /// connection is still the live one. A revocation or detach that wins
    /// the mutex first denies the exchange — no request is ever sent.
    fn gate(&self) -> io::Result<()> {
        if !self.usable {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "connection retired after a protocol or transport failure",
            ));
        }
        let Some(owner) = &self.owner else {
            return if self.closed {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(())
            };
        };
        if owner.permits_dispatch(&self.connection) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "binding is not live on this connection",
            ))
        }
    }

    /// Orderly teardown: the transport's graceful close — a real
    /// RFC 6455 Close frame sent and flushed under the teardown budget,
    /// or the Unix stream's `shutdown(2)` — then the binding's live
    /// record disconnects and the channel is shut down. There is no
    /// wait for the peer's answering Close. Unlike `retire` the
    /// connection is not marked failed: a later dispatch still meets
    /// the binding's typed `PermissionDenied` denial, never a bare
    /// retired-connection error. Idempotent: an already orderly-closed
    /// connection only disconnects and shuts down.
    pub fn close(&mut self) {
        if self.usable && !self.closed {
            // Announce intentional shutdown to a Client that otherwise
            // treats a transport close as a possibly recoverable loss.
            let started = Instant::now();
            let cutoff = started + ORDERLY_CLOSE_BUDGET;
            if self.is_current()
                && self
                    .owner
                    .as_ref()
                    .is_some_and(|owner| !owner.revocation_confirmed())
                && let Some(control) = self.control()
            {
                let revoke_budget = ORDERLY_CLOSE_BUDGET
                    .saturating_sub(rustx_execution_protocol::transport::CONTROL_POLL_INTERVAL);
                let _ = control.request_revoke_by(started + revoke_budget);
            }
            self.closed = true;
            let _ = self.channel.close_graceful(Some(cutoff));
        }
        if let Some(control) = self.control.take() {
            control.stop();
        }
        if let Some(owner) = &self.owner {
            owner.disconnect(&self.connection, false).shutdown();
        }
        self.channel.shutdown();
    }

    /// The paired control lane's cloneable command handle — `None`
    /// after teardown takes the worker.
    #[must_use]
    pub fn control(&self) -> Option<ControlHandle> {
        self.control.as_ref().map(|control| {
            let mut handle = control.handle.clone();
            handle.context = self.admission().map(ContextId::from);
            handle
        })
    }

    /// Marks the stream unusable, disconnects the binding, and shuts the
    /// socket down: after a protocol violation, truncation, or unexpected
    /// reply the peer's response accounting is unknowable, so the
    /// connection is torn down and never used again.
    pub(super) fn retire(&mut self, error: io::Error) -> io::Error {
        self.usable = false;
        if let Some(control) = self.control.take() {
            control.stop();
        }
        if let Some(owner) = &self.owner {
            owner
                .disconnect(
                    &self.connection,
                    rustx_execution_protocol::transport::recoverable_lane_loss(&error),
                )
                .shutdown();
        }
        self.channel.shutdown();
        error
    }

    /// Tears the connection down without a protocol verdict: the binding
    /// is disconnected and the socket shut, so the Client's drop clears
    /// every ticketed preparation it still holds. This is the fail-closed
    /// answer when a cleanup abort cannot reach the peer — the Session
    /// honestly loses execution rather than stranding bounded
    /// preparations while advertising a healthy binding.
    pub fn disconnect(&mut self) {
        let _ = self.retire(io::Error::other(
            "connection retired to clear stranded preparations",
        ));
    }

    /// Sends exactly one typed request and consumes its one typed reply.
    /// The request is encoded before the gate so an unencodable request
    /// fails without touching the binding or the wire; any transport
    /// failure after the gate retires the connection.
    pub(super) fn exchange(&mut self, request: &ClientRequest) -> io::Result<ClientReply> {
        self.exchange_admitted(request, None, || Ok(()), || ())
    }

    /// `exchange` with an optional absolute deadline and the caller's
    /// acceptance gate. The request is encoded and the binding's live
    /// check passes before `admit` runs: a refused admission — a
    /// cancelled caller — returns its error before a single request byte
    /// is written and never retires the connection. `sent` runs once the
    /// whole request frame is on the wire, before the reply is read.
    /// With `deadline`, the write and the read share one channel armed to
    /// the same absolute `Instant`; a timeout, partial reply, or any
    /// transport failure after admission retires the connection — the
    /// reply accounting is then unknowable, so there are no retries.
    pub(super) fn exchange_admitted(
        &mut self,
        request: &ClientRequest,
        deadline: Option<Instant>,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<ClientReply> {
        self.exchange_classified(request, deadline, admit, sent)
            .map_err(|failure| match failure {
                ExchangeFailure::Refused(error) | ExchangeFailure::Unknown(error) => error,
            })
    }

    fn exchange_classified(
        &mut self,
        request: &ClientRequest,
        deadline: Option<Instant>,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> Result<ClientReply, ExchangeFailure> {
        let (encoded, deadline) = self
            .encode_exchange(request, deadline)
            .map_err(ExchangeFailure::Refused)?;
        self.gate().map_err(ExchangeFailure::Refused)?;
        admit().map_err(ExchangeFailure::Refused)?;
        if let Some(work) = &self.delegated_work {
            work.admit(request).map_err(ExchangeFailure::Refused)?;
        }
        self.exchange_encoded(&encoded, deadline, sent)
            .map_err(|failure| match failure {
                ExchangeFailure::Unknown(error) => ExchangeFailure::Unknown(self.retire(error)),
                refusal @ ExchangeFailure::Refused(_) => refusal,
            })
    }

    /// Resolve a compact log through the parent that published it.
    ///
    /// # Errors
    /// Refuses non-delegated connections and logs belonging to another child.
    pub fn delegated_bash_output(
        &mut self,
        path: std::path::PathBuf,
        deadline: Instant,
    ) -> io::Result<Option<(rustx_execution_protocol::process::OperationId, String)>> {
        if self.owner.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let query = encode_record(&delegation::DataRequest::BashOutput(path))?;
        let reply: Result<_, delegation::Refusal> = self
            .channel
            .send(&query, Some(deadline))
            .and_then(|()| self.channel.receive(Some(deadline)))
            .map_err(|error| self.retire(error))?;
        reply.map_err(Into::into)
    }

    fn encode_exchange(
        &self,
        request: &ClientRequest,
        deadline: Option<Instant>,
    ) -> io::Result<(EncodedRecord, Option<Instant>)> {
        if self.owner.is_some() {
            let request = match request {
                ClientRequest::Ping => MachineRequest::Ping,
                request => MachineRequest::Session {
                    context: ContextId::from(self.admission().ok_or_else(unknown_context)?),
                    request: request.clone(),
                },
            };
            return Ok((encode_record(&request)?, deadline));
        }
        let deadline = deadline.unwrap_or_else(|| Instant::now() + PAGE_REQUEST_TIMEOUT);
        let remaining_ms = u32::try_from(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .unwrap_or(u32::MAX);
        let encoded = encode_record(&delegation::DataRequest::Client {
            request: Box::new(request.clone()),
            remaining_seconds: rustx_execution_protocol::Seconds::from_millis(remaining_ms.into()),
        })?;
        Ok((encoded, Some(deadline)))
    }

    fn exchange_encoded(
        &mut self,
        encoded: &EncodedRecord,
        deadline: Option<Instant>,
        sent: impl FnOnce(),
    ) -> Result<ClientReply, ExchangeFailure> {
        self.channel
            .send(encoded, deadline)
            .map_err(ExchangeFailure::Unknown)?;
        sent();
        if self.owner.is_some() {
            return self
                .channel
                .receive(deadline)
                .map_err(ExchangeFailure::Unknown)
                .and_then(|reply| match reply {
                    ClientReply::Error {
                        kind: ReadError::UnknownContext,
                    } => Err(ExchangeFailure::Refused(unknown_context())),
                    reply => Ok(reply),
                });
        }
        let reply_deadline = deadline.map(|limit| limit + delegation::DATA_REPLY_BUDGET);
        match self
            .channel
            .receive(reply_deadline)
            .map_err(ExchangeFailure::Unknown)?
        {
            delegation::DataReply::Client(reply) => Ok(*reply),
            delegation::DataReply::Rejected(error) => Err(ExchangeFailure::Refused(error.into())),
            delegation::DataReply::Unknown(error) => Err(ExchangeFailure::Unknown(error.into())),
        }
    }

    /// A liveness round-trip: `Ping` is answered by `Pong`.
    ///
    /// # Errors
    ///
    /// Returns an error when the binding no longer owns this connection, the
    /// exchange fails, or the reply is not a `Pong`; failures retire the
    /// stream.
    pub fn ping(&mut self) -> io::Result<()> {
        match self.exchange(&ClientRequest::Ping)? {
            ClientReply::Pong => Ok(()),
            _ => Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected reply to ping",
            ))),
        }
    }

    /// Query the fixed Client User Skill root or one package's `SKILL.md`.
    ///
    /// # Errors
    /// Returns an error for an invalid inquiry, unsupported Client, lost
    /// connection, or a reply that does not match the inquiry.
    pub fn user_skills_until(
        &mut self,
        request: &rustx_execution_protocol::skills::Request,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::skills::Reply> {
        use rustx_execution_protocol::skills::{
            Reply, Request, valid_identity_packages, valid_package_path, valid_probe_name,
            valid_standalone_names,
        };
        if !self.supports(Capability::UserSkills) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match request {
            Request::Root { probe: Some(name) } if !valid_probe_name(name) => {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Request::Collection { probe: Some(name) } if !valid_probe_name(name) => {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Request::Packages { packages } if !valid_identity_packages(packages) => {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Request::Standalone { names } if !valid_standalone_names(names) => {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Request::Digest { package } if !valid_package_path(package) => {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Request::Root { .. }
            | Request::RootIdentity
            | Request::Collection { .. }
            | Request::Packages { .. }
            | Request::Standalone { .. }
            | Request::Digest { .. } => {}
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        let response = self.exchange_admitted(
            &ClientRequest::UserSkills(request.clone()),
            Some(deadline),
            || Ok(()),
            || (),
        )?;
        match (request, response) {
            (
                Request::Root { probe },
                ClientReply::UserSkills(Reply::Root {
                    path,
                    probe: evidence,
                }),
            ) if is_normalized_absolute_path(&path) && (probe.is_some() || evidence.is_none()) => {
                Ok(Reply::Root {
                    path,
                    probe: evidence,
                })
            }
            (
                Request::RootIdentity,
                ClientReply::UserSkills(Reply::RootIdentity { path, identity }),
            ) if is_normalized_absolute_path(&path) => Ok(Reply::RootIdentity { path, identity }),
            (
                Request::Collection { probe },
                ClientReply::UserSkills(Reply::Collection {
                    path,
                    identity,
                    probe: evidence,
                }),
            ) if is_normalized_absolute_path(&path) && (probe.is_some() || evidence.is_none()) => {
                Ok(Reply::Collection {
                    path,
                    identity,
                    probe: evidence,
                })
            }
            (
                Request::Packages { packages },
                ClientReply::UserSkills(Reply::Packages {
                    packages: identities,
                }),
            ) if packages.len() == identities.len() => Ok(Reply::Packages {
                packages: identities,
            }),
            (
                Request::Standalone { names },
                ClientReply::UserSkills(Reply::Standalone { identities }),
            ) if names.len() == identities.len() => Ok(Reply::Standalone { identities }),
            (Request::Digest { .. }, ClientReply::UserSkills(reply @ Reply::Digest { .. })) => {
                Ok(reply)
            }
            (_, ClientReply::Error { kind }) => Err(read_error(kind)),
            _ => Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected User Skill inquiry reply",
            ))),
        }
    }

    /// Send one bounded, stateful User Skill transfer record. A transport
    /// failure after dispatch has an unknown outcome and must never be
    /// replayed as an ordinary failed save.
    ///
    /// # Errors
    /// Returns an error if dispatch is refused, the peer fails, or the reply
    /// does not correspond to the sent record.
    pub fn user_skill_transfer_until(
        &mut self,
        request: &rustx_execution_protocol::skills::Request,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::skills::Reply> {
        self.package_transfer_until(
            rustx_execution_protocol::skills::PackageCollection::Skill,
            request,
            deadline,
        )
    }

    /// Send a bounded operation to the admitted Skill or plugin transfer owner.
    ///
    /// # Errors
    /// Returns refusal, typed Client errors, or an unknown dispatched outcome.
    #[allow(
        clippy::too_many_lines,
        reason = "validates one complete package wire exchange"
    )]
    pub fn package_transfer_until(
        &mut self,
        collection: rustx_execution_protocol::skills::PackageCollection,
        request: &rustx_execution_protocol::skills::Request,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::skills::Reply> {
        use rustx_execution_protocol::skills::{
            MAX_SKILL_CHUNK_BYTES, PackageCollection, Reply, Request, valid_cache_id,
            valid_entry_batch, valid_package_path,
        };
        let (capability, record) = match collection {
            PackageCollection::Skill => (
                Capability::UserSkills,
                ClientRequest::UserSkills(request.clone()),
            ),
            PackageCollection::Plugin => (
                Capability::PluginPackages,
                ClientRequest::PluginPackages(request.clone()),
            ),
        };
        if self.owner.is_none() || !self.supports(capability) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let valid = match request {
            Request::BeginSync { authority } => valid_cache_id(authority),
            Request::BeginPackage { version } | Request::Retain { version } => {
                valid_cache_id(version)
            }
            Request::Entries { entries } => valid_entry_batch(entries),
            Request::BeginFile { path, .. } => valid_package_path(path),
            Request::Chunk { data_base64, .. } => {
                data_base64.len() <= MAX_SKILL_CHUNK_BYTES.div_ceil(3) * 4
            }
            Request::CaptureWorkspace {
                installation,
                workspace_authority,
            } => {
                collection == PackageCollection::Plugin
                    && valid_cache_id(workspace_authority)
                    && valid_package_path(Path::new(installation))
                    && Path::new(installation).file_name() == Some(installation.as_ref())
            }
            Request::BeginPluginInstallation {
                workspace_authority,
            } => collection == PackageCollection::Plugin && valid_cache_id(workspace_authority),
            Request::CapturePluginImport {
                relative_directory,
                workspace_authority,
            } => {
                collection == PackageCollection::Plugin
                    && valid_cache_id(workspace_authority)
                    && valid_package_path(relative_directory)
            }
            Request::PublishPluginInstallation {
                binding,
                workspace_authority,
                manifest_digest,
                denied_paths,
            } => {
                collection == PackageCollection::Plugin
                    && valid_installation_name(binding)
                    && valid_cache_id(workspace_authority)
                    && valid_cache_id(manifest_digest)
                    && rustx_execution_protocol::skills::valid_plugin_denials(denied_paths)
            }
            Request::RemovePluginInstallation {
                binding,
                workspace_authority,
                installation_revision: manifest_digest,
            } => {
                collection == PackageCollection::Plugin
                    && valid_installation_name(binding)
                    && valid_cache_id(workspace_authority)
                    && valid_cache_id(manifest_digest)
            }
            Request::WorkspacePluginFileMode {
                path,
                workspace_authority,
                revision,
            } => {
                collection == PackageCollection::Plugin
                    && valid_package_path(path)
                    && valid_cache_id(workspace_authority)
                    && valid_cache_id(revision)
            }
            Request::PublishPlugin {
                name,
                version,
                denied_paths,
            } => {
                collection == PackageCollection::Plugin
                    && rustx_execution_protocol::skills::valid_plugin_denials(denied_paths)
                    && name.len() <= 1024
                    && version
                        .as_ref()
                        .is_none_or(|version| version.len() <= 1024 * 1024)
            }
            Request::Publish => collection == PackageCollection::Skill,
            Request::EndFile
            | Request::AbortPackage
            | Request::EndSync { .. }
            | Request::ReleaseLease { .. } => true,
            Request::Root { .. }
            | Request::RootIdentity
            | Request::Collection { .. }
            | Request::Packages { .. }
            | Request::Standalone { .. }
            | Request::Digest { .. } => false,
        };
        if !valid {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let response = self
            .exchange_classified(&record, Some(deadline), || Ok(()), || ())
            .map_err(|failure| match failure {
                ExchangeFailure::Refused(error) => error,
                // Releasing a known lease is safe to repeat after lane recovery.
                ExchangeFailure::Unknown(error)
                    if matches!(request, Request::ReleaseLease { .. }) =>
                {
                    error
                }
                ExchangeFailure::Unknown(_) => io::Error::other(WriteOutcomeUnknown),
            })?;
        let response = match response {
            ClientReply::PluginPackages(reply) if collection == PackageCollection::Plugin => {
                ClientReply::UserSkills(reply)
            }
            ClientReply::UserSkills(_) if collection == PackageCollection::Plugin => {
                let _ = self.retire(io::ErrorKind::InvalidData.into());
                return Err(io::Error::other(WriteOutcomeUnknown));
            }
            response => response,
        };
        let matched = match (request, &response) {
            (
                Request::Retain { .. },
                ClientReply::UserSkills(Reply::Retained {
                    package,
                    bytes,
                    denied_paths,
                }),
            ) => {
                valid_package_path(package)
                    && bytes.get() <= rustx_execution_protocol::skills::MAX_SKILL_BYTES
                    && (collection == PackageCollection::Plugin || denied_paths.is_empty())
                    && rustx_execution_protocol::skills::valid_plugin_denials(denied_paths)
            }
            (
                Request::CaptureWorkspace { .. } | Request::CapturePluginImport { .. },
                ClientReply::UserSkills(Reply::PluginCaptured { denied_paths }),
            ) => rustx_execution_protocol::skills::valid_plugin_denials(denied_paths),
            (
                Request::Publish | Request::PublishPlugin { .. },
                ClientReply::UserSkills(Reply::Published { package }),
            ) => valid_package_path(package),
            (
                Request::BeginSync { .. } | Request::BeginPluginInstallation { .. },
                ClientReply::UserSkills(Reply::SyncStarted | Reply::Busy),
            )
            | (
                Request::BeginPackage { .. }
                | Request::Entries { .. }
                | Request::BeginFile { .. }
                | Request::Chunk { .. }
                | Request::EndFile
                | Request::AbortPackage,
                ClientReply::UserSkills(Reply::Accepted),
            )
            | (
                Request::BeginPackage { .. } | Request::Publish | Request::PublishPlugin { .. },
                ClientReply::UserSkills(Reply::VersionExists),
            )
            | (Request::EndSync { .. }, ClientReply::UserSkills(Reply::SyncEnded))
            | (
                Request::PublishPluginInstallation { .. }
                | Request::RemovePluginInstallation { .. },
                ClientReply::UserSkills(Reply::PluginInstallationChanged),
            )
            | (
                Request::WorkspacePluginFileMode { .. },
                ClientReply::UserSkills(Reply::PluginFileMode { .. }),
            )
            | (Request::ReleaseLease { .. }, ClientReply::UserSkills(Reply::LeaseReleased))
            | (_, ClientReply::Error { .. }) => true,
            _ => false,
        };
        if !matched {
            let _ = self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected User Skill transfer reply",
            ));
            return Err(io::Error::other(WriteOutcomeUnknown));
        }
        match response {
            ClientReply::UserSkills(reply) => Ok(reply),
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => unreachable!("reply checked above"),
        }
    }

    fn plugin_read(
        &mut self,
        reference: &rustx_execution_protocol::skills::ClientPluginRef,
        request: rustx_execution_protocol::skills::PluginRead,
        deadline: Instant,
    ) -> io::Result<ClientReply> {
        if self.owner.is_none() || !self.supports(Capability::PluginPackages) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match self.exchange_admitted(
            &ClientRequest::ReadPluginPackage {
                reference: reference.clone(),
                request,
            },
            Some(deadline),
            || Ok(()),
            || (),
        )? {
            ClientReply::Error { kind } => Err(read_error(kind)),
            reply => Ok(reply),
        }
    }

    /// Read a verified marker stamp from a leased plugin package.
    ///
    /// # Errors
    /// Returns a typed read error or retires the connection on an invalid reply.
    pub fn plugin_metadata(
        &mut self,
        reference: &rustx_execution_protocol::skills::ClientPluginRef,
        path: &Path,
        deadline: Instant,
    ) -> io::Result<EntryStamp> {
        match self.plugin_read(
            reference,
            rustx_execution_protocol::skills::PluginRead::Metadata {
                path: path.to_owned(),
            },
            deadline,
        )? {
            ClientReply::Metadata { metadata } if stamp_violation(&metadata.stamp).is_none() => {
                Ok(metadata)
            }
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Read a verified directory page from a leased plugin package.
    ///
    /// # Errors
    /// Returns a typed read error or retires the connection on an invalid reply.
    pub fn plugin_directory(
        &mut self,
        reference: &rustx_execution_protocol::skills::ClientPluginRef,
        path: &Path,
        offset: u32,
        limit: u32,
        revision: Option<&str>,
        deadline: Instant,
    ) -> io::Result<DirectoryListing> {
        let reply = self.plugin_read(
            reference,
            rustx_execution_protocol::skills::PluginRead::Directory {
                path: path.to_owned(),
                offset,
                limit,
                revision: revision.map(str::to_owned),
            },
            deadline,
        )?;
        self.validate_directory(offset, limit, revision, false, &reply)
    }

    /// Read a verified file range from a leased plugin package.
    ///
    /// # Errors
    /// Returns a typed read error or retires the connection on an invalid reply.
    pub fn plugin_range(
        &mut self,
        reference: &rustx_execution_protocol::skills::ClientPluginRef,
        path: &Path,
        offset: u64,
        max_bytes: u32,
        revision: &str,
        deadline: Instant,
    ) -> io::Result<RangeRead> {
        let reply = self.plugin_read(
            reference,
            rustx_execution_protocol::skills::PluginRead::Range {
                path: path.to_owned(),
                offset: DecimalU64::new(offset),
                max_bytes,
                revision: Some(revision.to_owned()),
            },
            deadline,
        )?;
        self.validate_range(
            offset,
            usize::try_from(max_bytes).unwrap_or(usize::MAX),
            Some(revision),
            &reply,
        )
    }

    /// The one physical operation: a bounded, revision-checked range read of
    /// `relative_path` under the binding workspace.
    ///
    /// The peer must have advertised [`Capability::ReadRange`] at admission
    /// or the call is [`io::ErrorKind::Unsupported`] and no request is sent.
    /// `max_bytes` must be within `1..=`[`MAX_RAW_CHUNK_BYTES`]. The reply is
    /// trusted only after validation: the base64 must decode to at most
    /// `max_bytes` (its encoded length is checked before decoding), the
    /// offset must echo the request, the revision must be a 64-character
    /// lowercase hexadecimal stamp, a `next_offset` must continue the range
    /// exactly (and then the full bound was delivered), and a supplied
    /// `expected_revision` must match the returned revision. A violation
    /// retires the stream — it is never reused with a reply accounting that
    /// cannot be trusted.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the range
    /// capability, [`io::ErrorKind::InvalidInput`] for an out-of-range
    /// request, the [`ReadError`] the Client reported mapped onto an I/O
    /// error kind, or [`io::ErrorKind::InvalidData`] for a malformed or
    /// untruthful reply.
    pub fn read_range(
        &mut self,
        relative_path: &Path,
        offset: u64,
        max_bytes: u32,
        expected_revision: Option<&str>,
    ) -> io::Result<RangeRead> {
        self.read_range_admitted(
            relative_path,
            offset,
            max_bytes,
            expected_revision,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            || Ok(()),
            || (),
        )
    }

    /// `read_range` against a caller-armed absolute deadline and
    /// acceptance gate, under the same contract as
    /// [`read_lines_admitted`](Self::read_lines_admitted): one wire
    /// budget, an admission refusal that returns before any request byte
    /// without retiring, and a `sent` observation between the written
    /// frame and the reply.
    ///
    /// # Errors
    ///
    /// Returns the same kinds as [`read_range`](Self::read_range), plus
    /// the `admit` error verbatim and [`io::ErrorKind::TimedOut`] when
    /// the deadline lapses mid-exchange — which retires the connection.
    #[allow(clippy::too_many_arguments)] // one admitted exchange's full context
    pub fn read_range_admitted(
        &mut self,
        relative_path: &Path,
        offset: u64,
        max_bytes: u32,
        expected_revision: Option<&str>,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<RangeRead> {
        if !self.capabilities.contains(&Capability::ReadRange) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no range capability",
            ));
        }
        let bound = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        if !(1..=MAX_RAW_CHUNK_BYTES).contains(&bound) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "range read exceeds chunk limit",
            ));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadRange {
                relative_path: relative_path.to_path_buf(),
                offset: DecimalU64::new(offset),
                max_bytes,
                expected_revision: expected_revision.map(str::to_owned),
            },
            Some(deadline),
            admit,
            sent,
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.validate_range(offset, bound, expected_revision, &reply)
    }

    /// Read one Present chunk under the same stamp and range checks as a workspace read.
    ///
    /// # Errors
    /// Returns a dispatch failure, a Client refusal, or an invalid range reply.
    pub fn read_delivery_range(
        &mut self,
        source: rustx_execution_protocol::DeliverySource,
        offset: u64,
        expected_revision: Option<&str>,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<RangeRead> {
        if !self.supports(Capability::ReadRange) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadDeliveryRange {
                source,
                offset: DecimalU64::new(offset),
                expected_revision: expected_revision.map(str::to_owned),
            },
            Some(deadline),
            admit,
            || (),
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.validate_range(offset, MAX_RAW_CHUNK_BYTES, expected_revision, &reply)
    }

    /// One bounded whole-file fetch assembled from `ReadRange` chunks on
    /// this connection. `admit` is the caller's acceptance gate run after each
    /// request is encoded and the binding's live check passes, before
    /// that request's first byte; every chunk shares the one absolute
    /// `deadline`.
    ///
    /// The first chunk's stamp is pinned whole — `size`, `identity`,
    /// `revision`, `mtime` — and its `size` must not exceed `bound`
    /// before a single follow-up request is issued: an oversized source
    /// is an honest [`io::ErrorKind::FileTooLarge`] refusal that never
    /// retires the connection, exactly like a typed `Stale` or
    /// `conflict` from the peer. Every later request names the pinned
    /// revision; a reply stamped differently — or assembled bytes whose
    /// total contradicts the pinned size — means the peer cannot
    /// account for its answers, which retires the stream. At most
    /// `ceil(bound / MAX_RAW_CHUNK_BYTES)` requests are ever made for
    /// one call; there are no retries.
    ///
    /// # Errors
    ///
    /// Returns the same kinds as [`read_range`](Self::read_range), plus
    /// [`io::ErrorKind::FileTooLarge`] for a source larger than `bound`
    /// and the `admit` error verbatim.
    pub fn read_bounded_file(
        &mut self,
        relative_path: &Path,
        bound: u64,
        deadline: Instant,
        admit: impl Fn() -> io::Result<()>,
    ) -> io::Result<(Vec<u8>, FileStamp)> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let limit = usize::try_from(bound).unwrap_or(usize::MAX);
        let chunk_bound = u32::try_from(MAX_RAW_CHUNK_BYTES).unwrap_or(u32::MAX);
        let first =
            self.read_range_admitted(relative_path, 0, chunk_bound, None, deadline, &admit, || ())?;
        let stamp = first.metadata;
        let size = stamp.size.get();
        if size > bound {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "source exceeds the transfer bound",
            ));
        }
        let mut bytes = first.bytes;
        let mut next = first.next_offset;
        while let Some(offset) = next {
            let chunk = self
                .read_range_admitted(
                    relative_path,
                    offset,
                    chunk_bound,
                    Some(&stamp.revision),
                    deadline,
                    &admit,
                    || (),
                )
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        read_error(ReadError::Conflict)
                    } else {
                        error
                    }
                })?;
            if chunk.metadata != stamp {
                return Err(self.retire(violation("source stamp changed between chunks")));
            }
            if bytes.len() + chunk.bytes.len() > limit {
                return Err(self.retire(violation("chunks exceed the stamped bound")));
            }
            bytes.extend_from_slice(&chunk.bytes);
            next = chunk.next_offset;
        }
        if bytes.len() as u64 != size {
            return Err(self.retire(violation("chunks contradict the stamped size")));
        }
        Ok((bytes, stamp))
    }

    /// One managed-process exchange: the typed request is sent and its
    /// typed reply returned only after the exact key echo and the
    /// bounded wire shapes are verified — an `Output` page's encoded
    /// payload is length-checked against `MAX_PROCESS_DATA_BYTES`
    /// before the reply is trusted, and a reply answering any other key
    /// or shape retires the stream.
    ///
    /// The peer must have advertised [`Capability::Process`] at
    /// admission or the call is [`io::ErrorKind::Unsupported`] and no
    /// request is sent. Each call is one complete request/reply pair —
    /// the caller observes operation progress through successive
    /// `Query`/`OutputPage`/`InputReceipt` exchanges, so no exchange
    /// ever awaits a process lifetime.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// process capability, [`io::ErrorKind::InvalidData`] for a reply
    /// that fails the key echo or the bounded-shape checks — which
    /// retires the stream — or the transport's own errors. When the
    /// request may have reached the Client without a verified reply,
    /// the error carries [`ProcessOutcomeUnknown`].
    pub fn process(
        &mut self,
        request: &rustx_execution_protocol::process::ProcessRequest,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        self.process_until(request, Instant::now() + PAGE_REQUEST_TIMEOUT)
    }

    /// [`Self::process`] under one absolute `deadline` covering the wire
    /// exchange. A deadline already passed refuses before anything is sent.
    ///
    /// # Errors
    ///
    /// As [`Self::process`], plus [`io::ErrorKind::TimedOut`] for a deadline
    /// that passed before the request was sent.
    pub fn process_until(
        &mut self,
        request: &rustx_execution_protocol::process::ProcessRequest,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        self.process_admitted(request, deadline, || Ok(()))
    }

    /// One process exchange with a cancellation gate immediately before send.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::process_until`], or the gate's refusal.
    pub fn process_admitted(
        &mut self,
        request: &rustx_execution_protocol::process::ProcessRequest,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "process deadline passed before dispatch",
            ));
        }
        if !self.capabilities.contains(&Capability::Process) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no process capability",
            ));
        }
        if matches!(
            request,
            rustx_execution_protocol::process::ProcessRequest::RegisterAgentBash { .. }
                | rustx_execution_protocol::process::ProcessRequest::StageStdin { .. }
        ) && !self.capabilities.contains(&Capability::AgentBash)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no Agent Bash capability",
            ));
        }
        process_reply::validate_request(request)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let reply = self
            .exchange_classified(
                &ClientRequest::Process(request.clone()),
                Some(deadline),
                admit,
                || (),
            )
            .map_err(|failure| match failure {
                ExchangeFailure::Refused(error) => error,
                ExchangeFailure::Unknown(error) => ProcessOutcomeUnknown::wrap(error),
            })?;
        let verified = match reply {
            ClientReply::Process(reply) => process_reply::validate(request, &reply).map(|()| reply),
            _ => Err("unexpected reply to process request"),
        };
        verified.map_err(|message| {
            self.retire(ProcessOutcomeUnknown::wrap(io::Error::new(
                io::ErrorKind::InvalidData,
                message,
            )))
        })
    }

    /// Execute an optional output save over the existing admitted data lane.
    ///
    /// # Errors
    ///
    /// Capability, request-admission, transport or reply-integrity failure.
    pub fn save_by(
        &mut self,
        request: &rustx_execution_protocol::save::SaveRequest,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<rustx_execution_protocol::save::SaveReply> {
        use rustx_execution_protocol::save::{SaveReply, SaveRequest, decode_chunk};

        if !self.supports(Capability::ManagedOutput) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let reply = self.exchange_admitted(
            &ClientRequest::Save(request.clone()),
            Some(deadline),
            admit,
            || (),
        )?;
        let ClientReply::Save(reply) = reply else {
            return Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected save reply",
            )));
        };
        let valid = match (request, &reply) {
            (_, SaveReply::Published { key, locator, .. })
                if !locator.belongs_to(key.owner.operation) =>
            {
                false
            }
            (_, SaveReply::Refused { .. }) => true,
            (SaveRequest::Begin { owner, .. }, SaveReply::Begun { key }) => owner == &key.owner,
            (
                SaveRequest::Chunk {
                    key,
                    offset,
                    sequence,
                    data_base64,
                    ..
                },
                SaveReply::Chunked {
                    key: received,
                    sequence: echoed,
                    next_offset,
                    ..
                },
            ) => {
                key == received
                    && sequence == echoed
                    && decode_chunk(data_base64).is_ok_and(|data| {
                        offset.get().checked_add(data.len() as u64) == Some(next_offset.get())
                    })
            }
            (
                SaveRequest::Seal {
                    key,
                    length,
                    sha256,
                    extent,
                },
                SaveReply::Sealed {
                    key: received,
                    length: actual,
                    sha256: digest,
                    extent: saved,
                },
            )
            | (
                SaveRequest::Publish {
                    key,
                    length,
                    sha256,
                    extent,
                },
                SaveReply::Published {
                    key: received,
                    length: actual,
                    sha256: digest,
                    extent: saved,
                    ..
                },
            ) => (key, length, sha256, extent) == (received, actual, digest, saved),
            (SaveRequest::Abort { key }, SaveReply::Aborted { key: received, .. })
            | (SaveRequest::Probe { key }, SaveReply::Readability { key: received, .. }) => {
                key == received
            }
            _ => false,
        };
        if valid {
            Ok(reply)
        } else {
            Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "save reply contradicts its request",
            )))
        }
    }

    /// Exchanges one message with this binding's stdio MCP session.
    ///
    /// # Errors
    ///
    /// Missing capability, a pre-dispatch refusal, lost connection or
    /// contradictory operation identity.
    pub fn python_source_by(
        &mut self,
        request: &rustx_execution_protocol::mcp::PythonSourceRequest,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::mcp::PythonSourceReply> {
        self.python_source_admitted(request, deadline, || Ok(()))
    }

    /// Dispatches a Python source exchange after the caller's dispatch grant.
    ///
    /// # Errors
    /// Returns grant, transport, correlation and capability failures.
    pub fn python_source_admitted(
        &mut self,
        request: &rustx_execution_protocol::mcp::PythonSourceRequest,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<rustx_execution_protocol::mcp::PythonSourceReply> {
        if !self.supports(Capability::ManagedPython) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match self.exchange_admitted(
            &ClientRequest::PythonSource(request.clone()),
            Some(deadline),
            admit,
            || (),
        )? {
            ClientReply::PythonSource(reply) => Ok(reply),
            _ => Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid Python source reply",
            ))),
        }
    }

    /// Read only explicitly Client-granted names for one HTTP MCP source.
    ///
    /// `admit` runs on the connection immediately before writing the request,
    /// matching other bounded exchanges so a pre-wire refusal sends nothing and
    /// leaves the live connection intact.
    ///
    /// # Errors
    /// Returns an admission refusal, denial, transport failure, or invalid reply.
    pub fn mcp_environment(
        &mut self,
        request: &rustx_execution_protocol::mcp_environment::Request,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<std::collections::BTreeMap<String, String>> {
        use rustx_execution_protocol::mcp_environment::MAX_VALUE_BYTES;
        if !request.valid() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match self.exchange_admitted(
            &ClientRequest::McpEnvironment(request.clone()),
            Some(deadline),
            admit,
            || (),
        )? {
            ClientReply::McpEnvironment(reply) => {
                let total = reply
                    .values
                    .values()
                    .try_fold(0usize, |sum, value| sum.checked_add(value.len()));
                if reply
                    .values
                    .keys()
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>()
                    != request.names
                    || total.is_none_or(|bytes| bytes > MAX_VALUE_BYTES)
                    || reply
                        .values
                        .values()
                        .any(|value| value.is_empty() || value.contains('\0'))
                {
                    return Err(self.retire(io::ErrorKind::InvalidData.into()));
                }
                Ok(reply.values)
            }
            ClientReply::Error {
                kind: rustx_execution_protocol::ReadError::Denied,
            } => Err(io::ErrorKind::PermissionDenied.into()),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// One typed exchange on the admitted Client's stdio MCP session.
    ///
    /// # Errors
    /// Returns a physical refusal, transport failure, or expired deadline.
    pub fn mcp_by(
        &mut self,
        request: rustx_execution_protocol::mcp::Request,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<rustx_execution_protocol::mcp::Reply> {
        use rustx_execution_protocol::mcp::{
            Failure, MAX_STARTUP_STDERR_BYTES, Reply, Request, StartupStderr,
        };

        if !self.supports(Capability::StdioMcp) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let key = request.key().clone();
        let state = matches!(&request, Request::Open { .. } | Request::State { .. });
        let close = matches!(&request, Request::Close { .. });
        let send = matches!(&request, Request::Send { .. });
        let page = match &request {
            Request::Receive {
                sequence, offset, ..
            } => Some((*sequence, *offset)),
            _ => None,
        };
        let reply = self
            .exchange_classified(&ClientRequest::Mcp(request), Some(deadline), admit, || ())
            .map_err(|failure| match failure {
                ExchangeFailure::Refused(error) => {
                    io::Error::new(error.kind(), UnsentMcpExchange(error))
                }
                ExchangeFailure::Unknown(error) => error,
            })?;
        let valid_stderr = |stderr: &StartupStderr| match stderr {
            StartupStderr::Complete { text } => text.len() <= MAX_STARTUP_STDERR_BYTES,
            StartupStderr::Incomplete => true,
        };
        if let ClientReply::Mcp(response) = reply
            && response.key == key
            && match &response.reply {
                Reply::Failed(_) => true,
                Reply::Closed { stderr } => stderr
                    .as_ref()
                    .is_none_or(|stderr| close && valid_stderr(stderr)),
                Reply::StartupFailed { failure, stderr } => {
                    (state || close)
                        && matches!(
                            failure,
                            Failure::Spawn | Failure::InvalidRecord | Failure::Transport
                        )
                        && valid_stderr(stderr)
                }
                Reply::Opening | Reply::Ready => state,
                Reply::Closing => close || state,
                Reply::Queued => send,
                Reply::Pending => page.is_some(),
                Reply::Page {
                    sequence, offset, ..
                } => page == Some((*sequence, *offset)),
            }
        {
            return Ok(response.reply);
        }
        Err(self.retire(io::Error::new(
            io::ErrorKind::InvalidData,
            "stdio MCP reply contradicts its request",
        )))
    }

    /// Run one bounded Read or Grep over the authorized Client-owned continuation.
    ///
    /// # Errors
    ///
    /// Returns capability, cancellation, transport or typed read/search errors.
    pub fn inspect_output(
        &mut self,
        request: &ClientRequest,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ContinuationPage> {
        if let ClientRequest::SearchBashOutput { spec, .. }
        | ClientRequest::SearchSavedOutput { spec, .. } = request
            && !spec.is_valid()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let capability = match request {
            ClientRequest::ReadBashOutput { .. }
            | ClientRequest::ReadBashOutputRange { .. }
            | ClientRequest::SearchBashOutput {
                spec: SearchSpec::Grep { .. },
                ..
            } => Capability::AgentBash,
            ClientRequest::ReadSavedOutput { .. }
            | ClientRequest::ReadSavedOutputRange { .. }
            | ClientRequest::SearchSavedOutput {
                spec: SearchSpec::Grep { .. },
                ..
            } => Capability::ManagedOutput,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        if !self.supports(capability) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let reply = self.exchange_admitted(request, Some(deadline), admit, || ())?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        match request {
            ClientRequest::ReadBashOutput { offset, limit, .. }
            | ClientRequest::ReadSavedOutput { offset, limit, .. } => self
                .validate_lines(offset.get(), limit.map(DecimalU64::get), None, &reply)
                .map(ContinuationPage::Lines),
            ClientRequest::ReadBashOutputRange { offset, .. } => self
                .validate_range(
                    offset.get(),
                    rustx_execution_protocol::MAX_RAW_CHUNK_BYTES,
                    None,
                    &reply,
                )
                .map(ContinuationPage::Range),
            ClientRequest::ReadSavedOutputRange { offset, .. } => self
                .validate_range(
                    offset.get(),
                    rustx_execution_protocol::MAX_TEXT_BYTES,
                    None,
                    &reply,
                )
                .map(ContinuationPage::Range),
            ClientRequest::SearchBashOutput { spec, .. }
            | ClientRequest::SearchSavedOutput { spec, .. } => self
                .validate_search(spec, &reply)
                .map(ContinuationPage::Search),
            _ => unreachable!("Continuation exchange must name Read or Grep"),
        }
    }

    /// Verifies a `Range` reply against the request before trusting it. Any
    /// deviation means the peer cannot account for its answers honestly, so
    /// the connection is retired.
    fn validate_range(
        &mut self,
        offset: u64,
        bound: usize,
        expected_revision: Option<&str>,
        reply: &ClientReply,
    ) -> io::Result<RangeRead> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::Range {
            data_base64,
            offset: reply_offset,
            next_offset,
            metadata,
        } = reply
        else {
            return Err(self.retire(violation("unexpected reply to range read")));
        };
        // The encoding inflates by 4/3: anything longer cannot decode to
        // a permitted range, so it is refused before decoding.
        if data_base64.len() > bound.div_ceil(3) * 4 {
            return Err(self.retire(violation("range reply exceeds requested bound")));
        }
        let bytes = match base64::engine::general_purpose::STANDARD.decode(data_base64) {
            Ok(bytes) if bytes.len() <= bound => bytes,
            _ => return Err(self.retire(violation("range reply exceeds requested bound"))),
        };
        if reply_offset.get() != offset {
            return Err(self.retire(violation("range reply offset does not echo request")));
        }
        if let Some(reason) = stamp_violation(metadata) {
            return Err(self.retire(violation(reason)));
        }
        if let Some(expected) = expected_revision
            && metadata.revision != expected
        {
            return Err(self.retire(violation("range reply revision ignores expectation")));
        }
        let Ok(length) = u64::try_from(bytes.len()) else {
            return Err(self.retire(violation("range length")));
        };
        let Some(end) = offset.checked_add(length) else {
            return Err(self.retire(violation("range reply overflows the offset space")));
        };
        let size = metadata.size.get();
        if offset > size
            || end > size
            || (*next_offset).map(DecimalU64::get) != (end < size).then_some(end)
            || (end < size && bytes.len() != bound)
        {
            return Err(self.retire(violation("range reply contradicts file size")));
        }
        Ok(RangeRead {
            bytes,
            offset,
            next_offset: (*next_offset).map(DecimalU64::get),
            metadata: metadata.clone(),
        })
    }

    /// Run one bounded tree mutation, subject to the final pre-wire authorization.
    ///
    /// # Errors
    ///
    /// Returns a clean error when the capability is missing, authorization fails,
    /// or the Client proves no named change. After admission, a transport failure
    /// or an uncertain reply returns [`WriteOutcomeUnknown`].
    pub fn mutate_tree(
        &mut self,
        mutation: TreeMutation,
        authorize: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        self.mutate_tree_observed(mutation, authorize, |_, _| {})
    }

    /// Report verified progress, including the final reason on partial failure.
    /// Each renewal checks the same grant while the Client retains the original walk.
    ///
    /// # Errors
    /// As for [`Self::mutate_tree`]. A progress receipt never permits a blind retry.
    pub fn mutate_tree_observed(
        &mut self,
        mutation: TreeMutation,
        authorize: impl Fn() -> io::Result<()>,
        report: impl FnMut(TreeProgress, Option<ReadError>),
    ) -> io::Result<()> {
        if !self.supports(Capability::TreeMutations) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let request = MachineRequest::Session {
            context: ContextId::from(self.admission().ok_or_else(unknown_context)?),
            request: ClientRequest::MutateTree(mutation),
        };
        match self.tree_exchange(&request, authorize, report)? {
            ClientReply::TreeMutated(_) => Ok(()),
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::Error::other(WriteOutcomeUnknown))),
        }
    }

    fn tree_exchange(
        &mut self,
        request: &MachineRequest,
        authorize: impl Fn() -> io::Result<()>,
        mut report: impl FnMut(TreeProgress, Option<ReadError>),
    ) -> io::Result<ClientReply> {
        // Tree operations require the physical data lane. The delegated child
        // relay has no tree grant and cannot participate in this exchange.
        if self.machine_admission.is_none() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let encoded = encode_record(request)?;
        self.gate()?;
        authorize()?;
        let mut last = TreeProgress::ZERO;
        let mut denied = None;
        let mut deadline = Some(Instant::now() + PAGE_REQUEST_TIMEOUT);
        self.channel
            .send(&encoded, deadline)
            .map_err(|_| self.retire(io::Error::other(WriteOutcomeUnknown)))?;
        loop {
            let reply = self
                .channel
                .receive::<ClientReply>(deadline)
                .map_err(|_| self.retire(io::Error::other(WriteOutcomeUnknown)))?;
            let valid = |p: TreeProgress| {
                p.steps >= last.steps
                    && p.changes >= last.changes
                    && p.staged_bytes >= last.staged_bytes
            };
            match reply {
                ClientReply::TreeProgress(progress)
                    if denied.is_none() && valid(progress) && progress.steps > last.steps =>
                {
                    report(progress, None);
                    last = progress;
                    denied = self.gate().and_then(|()| authorize()).err();
                    let control = TreeControl {
                        steps: progress.steps,
                        proceed: denied.is_none(),
                    };
                    deadline = Some(Instant::now() + PAGE_REQUEST_TIMEOUT);
                    encode_record(&control)
                        .and_then(|record| self.channel.send(&record, deadline))
                        .map_err(|_| self.retire(io::Error::other(WriteOutcomeUnknown)))?;
                }
                ClientReply::TreeMutated(progress) if denied.is_none() && valid(progress) => {
                    report(progress, None);
                    return Ok(reply);
                }
                ClientReply::TreeOutcomeUnknown { progress, kind }
                    if valid(progress) && progress.changes.get() > 0 =>
                {
                    report(progress, Some(kind));
                    let error = io::Error::other(WriteOutcomeUnknown);
                    // Cleanup has its own durable retry owner and can resume by
                    // rechecking the exact registered workspace on this pair.
                    if matches!(request, MachineRequest::RemoveUploadBatch { .. }) {
                        return Err(error);
                    }
                    return Err(self.retire(error));
                }
                ClientReply::Error { .. } if last.changes.get() == 0 => {
                    return denied.map_or(Ok(reply), Err);
                }
                ClientReply::UploadCleanupWorkspaceReplaced
                    if matches!(request, MachineRequest::RemoveUploadBatch { .. })
                        && last == TreeProgress::ZERO =>
                {
                    return Ok(reply);
                }
                _ => return Err(self.retire(io::Error::other(WriteOutcomeUnknown))),
            }
        }
    }

    /// Register a descriptor watch under this Session's live binding.
    ///
    /// # Errors
    ///
    /// Refuses a missing capability, a pre-wire authorization denial or a
    /// typed physical refusal. An ambiguous registration retires the pair.
    pub fn register_watch(
        &mut self,
        id: WatchId,
        path: &Path,
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.capabilities.contains(&Capability::FileWatches) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let admitted = std::cell::Cell::new(false);
        let reply = self.exchange_admitted(
            &ClientRequest::Watch(WatchRequest::Register {
                id,
                path: path.to_path_buf(),
            }),
            Some(Instant::now() + PAGE_REQUEST_TIMEOUT),
            || {
                authorize()?;
                admitted.set(true);
                Ok(())
            },
            || (),
        );
        match reply {
            Ok(ClientReply::Watch(WatchReply::Registered { id: echoed })) if echoed == id => Ok(()),
            Ok(ClientReply::Watch(WatchReply::Refused { id: echoed, kind })) if echoed == id => {
                Err(read_error(kind))
            }
            Ok(_) => Err(self.retire(io::Error::other(WatchOutcomeUnknown))),
            Err(_) if admitted.get() => Err(io::Error::other(WatchOutcomeUnknown)),
            Err(error) => Err(error),
        }
    }

    /// Poll exactly one live native watcher for bounded, workspace-relative hints.
    ///
    /// # Errors
    ///
    /// The receipt must describe paths under the registered source. A malformed
    /// receipt or uncertain physical retirement retires the exact binding.
    pub fn poll_watch(&mut self, id: WatchId, source: &Path) -> io::Result<WatchChange> {
        let result = self.exchange_admitted(
            &ClientRequest::Watch(WatchRequest::Poll { id }),
            Some(Instant::now() + PAGE_REQUEST_TIMEOUT),
            || Ok(()),
            || (),
        )?;
        let notice = match result {
            ClientReply::Watch(WatchReply::Changed(notice)) if notice.id == id => notice,
            ClientReply::Watch(WatchReply::Retiring { id: echoed }) if echoed == id => {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, WatchRetiring));
            }
            ClientReply::Watch(WatchReply::Refused { id: echoed, kind }) if echoed == id => {
                return Err(read_error(kind));
            }
            _ => {
                return Err(self.retire(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "watch receipt did not prove a change or retirement",
                )));
            }
        };
        let valid = notice.changed_paths.len() <= MAX_WATCH_HINT_PATHS
            && (!notice.retired || notice.resync_required && notice.changed_paths.is_empty())
            && notice.changed_paths.iter().all(|path| {
                !path.is_absolute()
                    && path.starts_with(source)
                    && path.to_str().is_some_and(|path| {
                        !path.bytes().any(|byte| byte == 0)
                            && !path.split('/').any(|part| part == "." || part == "..")
                    })
            })
            && notice
                .changed_paths
                .iter()
                .map(|p| p.as_os_str().len().saturating_mul(6) + 8)
                .sum::<usize>()
                <= MAX_WATCH_HINT_BYTES;
        if valid {
            Ok(notice)
        } else {
            Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "watch change exceeded its bounds or authority",
            )))
        }
    }

    /// Synchronizes this Session's event-driven configuration watch set on the
    /// admitted Client. An empty `watches` slice unsubscribes and releases all
    /// native registrations for this Session.
    ///
    /// Returns `Ok(true)` when every requested path achieved native coverage, or
    /// `Ok(false)` when coverage is incomplete.
    ///
    /// # Errors
    ///
    /// Refuses a missing capability, invalid watch specifications, a pre-wire
    /// authorization denial, or a typed physical refusal. A malformed reply
    /// retires the pair.
    pub fn sync_config_watch(
        &mut self,
        watches: &[ConfigWatchSpec],
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<bool> {
        if !self.capabilities.contains(&Capability::FileWatches) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if watches.len() > MAX_CONFIG_WATCH_SPECS
            || !watches
                .iter()
                .all(|spec| valid_relative_watch_path(&spec.path))
        {
            return Err(invalid_input("invalid configuration watch specification"));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ConfigWatch(ConfigWatchRequest::Sync {
                watches: watches.to_vec(),
            }),
            Some(Instant::now() + PAGE_REQUEST_TIMEOUT),
            authorize,
            || (),
        )?;
        match reply {
            ClientReply::ConfigWatch(ConfigWatchReply::Synced { complete }) => Ok(complete),
            ClientReply::ConfigWatch(ConfigWatchReply::Refused { kind })
            | ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "configuration watch sync receipt was malformed",
            ))),
        }
    }

    /// Atomically drains coalesced configuration watch changes for this Session
    /// and rearms future control-lane wakeups on the Client.
    ///
    /// # Errors
    ///
    /// Refuses a missing capability or a typed physical refusal. A malformed or
    /// out-of-bounds batch retires the pair.
    pub fn drain_config_watch(&mut self) -> io::Result<ConfigWatchBatch> {
        if !self.capabilities.contains(&Capability::FileWatches) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ConfigWatch(ConfigWatchRequest::Drain),
            Some(Instant::now() + PAGE_REQUEST_TIMEOUT),
            || Ok(()),
            || (),
        )?;
        let batch = match reply {
            ClientReply::ConfigWatch(ConfigWatchReply::Drained(batch)) => batch,
            ClientReply::ConfigWatch(ConfigWatchReply::Refused { kind })
            | ClientReply::Error { kind } => return Err(read_error(kind)),
            _ => {
                return Err(self.retire(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "configuration watch drain receipt was malformed",
                )));
            }
        };
        let valid = batch.changed_paths.len() <= MAX_CONFIG_WATCH_PATHS
            && (!batch.resync_required || batch.changed_paths.is_empty())
            && (!batch.coverage_lost || batch.resync_required)
            && batch
                .changed_paths
                .iter()
                .all(|path| valid_relative_watch_path(path))
            && batch
                .changed_paths
                .iter()
                .map(|p| p.as_os_str().len().saturating_mul(6).saturating_add(8))
                .sum::<usize>()
                <= MAX_CONFIG_WATCH_BYTES;
        if valid {
            Ok(batch)
        } else {
            Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "configuration watch batch exceeded its bounds or authority",
            )))
        }
    }

    /// Schedules Workspace Python preparation on the admitted Client.
    ///
    /// # Errors
    ///
    /// Returns a capability, dispatch, or typed physical refusal.
    pub fn prepare_workspace_python(
        &mut self,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.capabilities.contains(&Capability::WorkspacePython) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match self.exchange_admitted(
            &ClientRequest::PrepareWorkspacePython,
            Some(deadline),
            admit,
            || (),
        )? {
            ClientReply::WorkspacePythonScheduled => Ok(()),
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Reads current readiness independently of the Session admission.
    ///
    /// # Errors
    ///
    /// Returns an unsupported capability or failed exchange.
    pub fn workspace_python_status(
        &mut self,
    ) -> io::Result<rustx_execution_protocol::WorkspacePythonStatus> {
        if !self.capabilities.contains(&Capability::WorkspacePython) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match self.exchange(&ClientRequest::WorkspacePythonStatus)? {
            ClientReply::WorkspacePythonStatus(status) => Ok(status),
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// Dispatch one bounded Workspace observation command on this binding.
    ///
    /// # Errors
    ///
    /// Returns a typed transport or admission refusal. A malformed reply
    /// retires the pair before its contents reach the caller.
    pub fn workspace_changes(
        &mut self,
        request: rustx_execution_protocol::changes::ChangeRequest,
        deadline: Instant,
        permit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<rustx_execution_protocol::changes::ChangeReply> {
        use rustx_execution_protocol::changes::{
            CHANGE_PAGE_BYTES, CHANGE_PAGE_FILES, ChangeReply, ChangeRequest, MAX_CHANGE_BYTES,
        };

        if !self.capabilities.contains(&Capability::WorkspaceChanges) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let admission = self.admission().ok_or_else(unknown_context)?;
        if request.key().incarnation != admission.server_incarnation
            || request.key().session != admission.session
            || request.key().instance != admission.instance
            || request.key().generation != admission.generation
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let request = ClientRequest::WorkspaceChanges(request);
        let reply = self.exchange_admitted(&request, Some(deadline), permit, || ())?;
        let ClientRequest::WorkspaceChanges(request) = &request else {
            unreachable!();
        };
        let ClientReply::WorkspaceChanges(reply) = reply else {
            return Err(self.retire(io::ErrorKind::InvalidData.into()));
        };
        let expected = match (request, &reply) {
            (_, ChangeReply::Unavailable)
            | (
                ChangeRequest::Begin { .. }
                | ChangeRequest::Capture { .. }
                | ChangeRequest::Finish { .. }
                | ChangeRequest::Compare { .. }
                | ChangeRequest::Release { .. },
                ChangeReply::Accepted,
            )
            | (ChangeRequest::Baseline { .. }, ChangeReply::BaselineReady | ChangeReply::Pending)
            | (ChangeRequest::Summary { .. }, ChangeReply::Summary(None))
            | (
                ChangeRequest::Summary { .. } | ChangeRequest::Comparison { .. },
                ChangeReply::Pending,
            ) => true,
            (ChangeRequest::Summary { offset, .. }, ChangeReply::Summary(Some(summary))) => {
                summary.offset == *offset
                    && (1..=CHANGE_PAGE_FILES).contains(&summary.files.len())
                    && match summary.previous_offset {
                        Some(previous) => {
                            previous < *offset && *offset - previous <= CHANGE_PAGE_FILES
                        }
                        None => *offset == 0,
                    }
                    && offset.checked_add(summary.files.len()).is_some_and(|end| {
                        end <= summary.total
                            && summary.next_offset == (end < summary.total).then_some(end)
                    })
                    && serde_json::to_vec(summary)
                        .is_ok_and(|bytes| bytes.len() <= CHANGE_PAGE_BYTES)
            }
            (
                ChangeRequest::Comparison { index, .. },
                ChangeReply::Comparison { index: echoed, .. },
            ) => index == echoed,
            _ => false,
        };
        if !expected
            || !serde_json::to_vec(&reply).is_ok_and(|encoded| encoded.len() <= MAX_CHANGE_BYTES)
        {
            return Err(self.retire(io::ErrorKind::InvalidData.into()));
        }
        Ok(reply)
    }

    /// The metadata query: `relative_path` names one entry under the
    /// binding workspace, stat'ed without following a final symlink.
    ///
    /// The peer must have advertised [`Capability::DirectoryMetadata`] at
    /// admission or the call is [`io::ErrorKind::Unsupported`] and no
    /// request is sent. The reply's stamp is trusted only after the shared
    /// `stamp_violation` validation; a malformed reply retires the
    /// stream.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// capability, the [`ReadError`] the Client reported mapped onto an
    /// I/O error kind, or [`io::ErrorKind::InvalidData`] for a malformed
    /// reply.
    pub fn entry_metadata(&mut self, relative_path: &Path) -> io::Result<EntryStamp> {
        self.entry_metadata_until(relative_path, Instant::now() + PAGE_REQUEST_TIMEOUT)
    }

    /// Query metadata under the caller's absolute deadline, which may also
    /// cover related bounded reads from this connection.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::entry_metadata`], and retires the
    /// connection if a sent request exceeds the deadline.
    pub fn entry_metadata_until(
        &mut self,
        relative_path: &Path,
        deadline: Instant,
    ) -> io::Result<EntryStamp> {
        if !self.capabilities.contains(&Capability::DirectoryMetadata) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no directory metadata capability",
            ));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::GetMetadata {
                relative_path: relative_path.to_path_buf(),
            },
            Some(deadline),
            || Ok(()),
            || (),
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::Metadata { metadata } = reply else {
            return Err(self.retire(violation("unexpected reply to metadata query")));
        };
        if let Some(reason) = stamp_violation(&metadata.stamp) {
            return Err(self.retire(violation(reason)));
        }
        Ok(metadata)
    }

    /// Resolves a Workspace resource within the admitted Client directory.
    ///
    /// # Errors
    /// Returns the Client's typed read error or retires the connection on an invalid reply.
    pub fn resolve_resource_entry_until(
        &mut self,
        relative_path: &Path,
        deadline: Instant,
    ) -> io::Result<ResourceResolution> {
        self.resolve_resource_in_root_until(relative_path, None, deadline)
    }

    /// Resolves a resource inside an optionally narrower Workspace plugin root.
    ///
    /// # Errors
    /// Returns the Client's typed read error or retires an invalid reply.
    pub fn resolve_resource_in_root_until(
        &mut self,
        relative_path: &Path,
        package_root: Option<&Path>,
        deadline: Instant,
    ) -> io::Result<ResourceResolution> {
        self.resolve_resource_until(
            relative_path,
            &ClientRequest::ResolveResourceEntry {
                relative_path: relative_path.to_path_buf(),
                package_root: package_root.map(Path::to_path_buf),
            },
            deadline,
        )
    }

    /// Resolves an entry inside an explicitly selected Client import directory.
    ///
    /// # Errors
    /// Returns the Client's typed read error or retires an invalid reply.
    pub fn resolve_plugin_import_entry_until(
        &mut self,
        relative_directory: &Path,
        relative_path: &Path,
        authority: &str,
        deadline: Instant,
    ) -> io::Result<ResourceResolution> {
        self.resolve_resource_until(
            relative_path,
            &ClientRequest::ResolvePluginImportEntry {
                relative_directory: relative_directory.to_path_buf(),
                relative_path: relative_path.to_path_buf(),
                workspace_authority: authority.into(),
            },
            deadline,
        )
    }

    fn resolve_resource_until(
        &mut self,
        relative_path: &Path,
        request: &ClientRequest,
        deadline: Instant,
    ) -> io::Result<ResourceResolution> {
        if !self.capabilities.contains(&Capability::DirectoryMetadata) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no directory metadata capability",
            ));
        }
        let valid_path = |path: &Path| {
            path.as_os_str().len() <= rustx_execution_protocol::MAX_RESOURCE_PATH_BYTES
                && path.components().all(|component| {
                    matches!(component, std::path::Component::Normal(name)
                            if !name.as_encoded_bytes().contains(&0))
                })
        };
        let valid_dependency = |path: &Path| !path.as_os_str().is_empty() && valid_path(path);
        let valid_links = |paths: &[PathBuf]| {
            paths.len() <= rustx_execution_protocol::MAX_RESOURCE_LINK_HOPS
                && paths.iter().all(|path| valid_dependency(path))
                && paths
                    .first()
                    .is_none_or(|first| relative_path.starts_with(first))
        };
        match self.exchange_admitted(request, Some(deadline), || Ok(()), || ())? {
            ClientReply::Error { kind } => Err(read_error(kind)),
            ClientReply::ResourceEntry {
                relative_path: resolved,
                metadata,
                link_paths,
            } if valid_path(&resolved)
                && metadata.kind != rustx_execution_protocol::EntryKind::Symlink
                && valid_links(&link_paths)
                && (!link_paths.is_empty() || resolved == relative_path) =>
            {
                if let Some(reason) = stamp_violation(&metadata.stamp) {
                    return Err(self.retire(io::Error::new(io::ErrorKind::InvalidData, reason)));
                }
                Ok(ResourceResolution {
                    entry: Some((resolved, metadata)),
                    dependencies: link_paths,
                })
            }
            ClientReply::ResourceUnavailable {
                mut link_paths,
                unresolved_path,
            } if valid_links(&link_paths)
                && unresolved_path.as_deref().is_none_or(|path| {
                    valid_dependency(path)
                        && (!link_paths.is_empty() || relative_path.starts_with(path))
                })
                && (!link_paths.is_empty() || unresolved_path.is_some()) =>
            {
                link_paths.extend(unresolved_path);
                Ok(ResourceResolution {
                    entry: None,
                    dependencies: link_paths,
                })
            }
            _ => Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid resource entry reply",
            ))),
        }
    }

    /// Read resource candidates in key order under one directory revision.
    /// A full page resumes strictly after its final name.
    ///
    /// # Errors
    /// Rejects stale revisions, invalid replies and non-advancing pages.
    pub fn resource_directory_page_until(
        &mut self,
        relative: &Path,
        extension: Option<&str>,
        after: Option<&str>,
        expected: Option<&str>,
        deadline: Instant,
    ) -> io::Result<DirectoryListing> {
        if !self.capabilities.contains(&Capability::DirectoryMetadata) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadResourceDirectory {
                relative_path: relative.to_path_buf(),
                extension: extension.map(str::to_owned),
                after: after.map(str::to_owned),
                expected_revision: expected.map(str::to_owned),
            },
            Some(deadline),
            || Ok(()),
            || (),
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        let limit =
            u32::try_from(MAX_DIRECTORY_PAGE_ENTRIES).map_err(|_| io::ErrorKind::InvalidInput)?;
        let page = self.validate_directory(0, limit, expected, extension.is_none(), &reply)?;
        if page.skipped != 0
            || page.next_offset.is_some()
            || page
                .entries
                .first()
                .is_some_and(|entry| after.is_some_and(|key| entry.name.as_str() <= key))
        {
            return Err(self.retire(io::ErrorKind::InvalidData.into()));
        }
        Ok(page)
    }

    /// Read one page of the Workspace plugin collection. Resume a full
    /// page with its final name and revision, without a cumulative offset.
    ///
    /// # Errors
    /// Rejects unsupported reads, stale revisions and invalid or repeated names.
    pub fn plugin_directory_page_until(
        &mut self,
        after: Option<&str>,
        expected: Option<&str>,
        deadline: Instant,
    ) -> io::Result<DirectoryListing> {
        if !self.capabilities.contains(&Capability::DirectoryMetadata) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadPluginDirectory {
                after: after.map(str::to_owned),
                expected_revision: expected.map(str::to_owned),
            },
            Some(deadline),
            || Ok(()),
            || (),
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        let limit =
            u32::try_from(MAX_DIRECTORY_PAGE_ENTRIES).map_err(|_| io::ErrorKind::InvalidInput)?;
        let page = self.validate_directory(0, limit, expected, false, &reply)?;
        if page.next_offset.is_some()
            || page
                .entries
                .first()
                .is_some_and(|first| after.is_some_and(|key| first.name.as_str() <= key))
        {
            return Err(self.retire(io::ErrorKind::InvalidData.into()));
        }
        Ok(page)
    }

    /// Reads the opaque physical Workspace plugin authority.
    ///
    /// # Errors
    /// Returns the Client's typed read error or retires an invalid reply.
    pub fn plugin_source_authority(&mut self, deadline: Instant) -> io::Result<String> {
        match self.exchange_admitted(
            &ClientRequest::PluginSourceAuthority,
            Some(deadline),
            || Ok(()),
            || (),
        )? {
            ClientReply::PluginSourceAuthority { authority }
                if authority.len() == 64
                    && authority
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
            {
                Ok(authority)
            }
            ClientReply::Error { kind } => Err(read_error(kind)),
            _ => Err(self.retire(io::ErrorKind::InvalidData.into())),
        }
    }

    /// One bounded, revision-checked directory page under the binding
    /// workspace.
    ///
    /// The peer must have advertised [`Capability::DirectoryMetadata`] at
    /// admission. Only a `limit` within `1..=`[`MAX_DIRECTORY_PAGE_ENTRIES`]
    /// is sent to the peer. The reply is trusted only after
    /// validation: at most `limit` entries, each name a single component
    /// of at most 255 bytes — never `/`, `.`, or `..` — in strictly
    /// increasing order, every stamp passing `stamp_violation`, the
    /// directory revision well-formed, and a `next_offset` cursor that
    /// equals exactly `offset + entries.len()`, may only continue a
    /// page that filled the requested `limit`, and must leave room to
    /// account for the next entry. A violation retires the stream.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// capability, [`io::ErrorKind::InvalidInput`] for out-of-range paging
    /// arguments, the [`ReadError`] the Client reported mapped onto an
    /// I/O error kind, or [`io::ErrorKind::InvalidData`] for a malformed
    /// or untruthful reply.
    pub fn directory_page(
        &mut self,
        relative_path: &Path,
        offset: u32,
        limit: u32,
        expected_revision: Option<&str>,
    ) -> io::Result<DirectoryListing> {
        self.directory_page_until(
            relative_path,
            offset,
            limit,
            expected_revision,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
        )
    }

    /// Reads one directory page using the absolute deadline of the source capture.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::directory_page`], including transport timeout.
    pub fn directory_page_until(
        &mut self,
        relative_path: &Path,
        offset: u32,
        limit: u32,
        expected_revision: Option<&str>,
        deadline: Instant,
    ) -> io::Result<DirectoryListing> {
        self.scan_directory(
            relative_path,
            offset,
            limit,
            expected_revision,
            deadline,
            false,
        )
    }

    /// Reads a discovery page, withholding hidden names and counting them toward the limit.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::directory_page_until`] for visible names.
    pub fn skill_directory_page_until(
        &mut self,
        relative_path: &Path,
        offset: u32,
        limit: u32,
        expected_revision: Option<&str>,
        deadline: Instant,
    ) -> io::Result<DirectoryListing> {
        self.scan_directory(
            relative_path,
            offset,
            limit,
            expected_revision,
            deadline,
            true,
        )
    }

    fn scan_directory(
        &mut self,
        relative_path: &Path,
        offset: u32,
        limit: u32,
        expected_revision: Option<&str>,
        deadline: Instant,
        skip_hidden: bool,
    ) -> io::Result<DirectoryListing> {
        if !self.capabilities.contains(&Capability::DirectoryMetadata) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no directory metadata capability",
            ));
        }
        if !(1..=u32::try_from(MAX_DIRECTORY_PAGE_ENTRIES).unwrap_or(u32::MAX)).contains(&limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid directory page request",
            ));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadDirectory {
                relative_path: relative_path.to_path_buf(),
                offset,
                limit,
                expected_revision: expected_revision.map(str::to_owned),
                skip_hidden,
            },
            Some(deadline),
            || Ok(()),
            || (),
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.validate_directory(offset, limit, expected_revision, skip_hidden, &reply)
    }

    /// Verifies a `Directory` reply against the request before trusting
    /// it — names, order, cursor, and every stamp. Any deviation means
    /// the peer cannot account for its answers honestly, so the
    /// connection is retired.
    fn validate_directory(
        &mut self,
        offset: u32,
        limit: u32,
        expected_revision: Option<&str>,
        skip_hidden: bool,
        reply: &ClientReply,
    ) -> io::Result<DirectoryListing> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::Directory {
            revision,
            entries,
            next_offset,
            skipped,
        } = reply
        else {
            return Err(self.retire(violation("unexpected reply to directory read")));
        };
        if !valid_revision(revision) {
            return Err(self.retire(violation("directory reply carries an invalid revision")));
        }
        let names = u32::try_from(entries.len()).unwrap_or(u32::MAX);
        let delivered = names.saturating_add(*skipped);
        if delivered > limit || (!skip_hidden && *skipped != 0) {
            return Err(self.retire(violation("directory reply exceeds requested page")));
        }
        let mut previous: Option<&str> = None;
        for entry in entries {
            let name = entry.name.as_str();
            // One normal component, verbatim: no `/`, never `.` or `..`,
            // no longer than a native name, never NUL — the one byte no
            // path API could ever carry. Every other byte — control
            // characters included — is ordinary literal name data the
            // Server never joins into a path it opens.
            if name.len() > 255
                || name.is_empty()
                || name.contains('/')
                || name.contains('\0')
                || name == "."
                || name == ".."
                || (skip_hidden && (name.starts_with('.') || name == "node_modules"))
            {
                return Err(self.retire(violation("directory reply carries an invalid entry name")));
            }
            if previous.is_some_and(|previous| previous >= name) {
                return Err(self.retire(violation("directory reply names are out of order")));
            }
            previous = Some(name);
            if let Some(reason) = stamp_violation(&entry.metadata.stamp) {
                return Err(self.retire(violation(reason)));
            }
        }
        let Some(cursor) = offset.checked_add(delivered) else {
            return Err(self.retire(violation("directory reply overflows the name space")));
        };
        // A continuation promises at least one more representable entry.
        match next_offset {
            Some(next) if delivered == limit && *next == cursor && cursor < u32::MAX => {}
            Some(_) => {
                return Err(self.retire(violation("directory reply cursor is inconsistent")));
            }
            None => {}
        }
        if let Some(expected) = expected_revision
            && revision != expected
        {
            return Err(self.retire(violation("directory reply revision ignores expectation")));
        }
        Ok(DirectoryListing {
            revision: revision.clone(),
            entries: entries.clone(),
            next_offset: *next_offset,
            skipped: *skipped,
        })
    }

    /// One bounded logical-text page of a workspace-relative or absolute
    /// Client path — the complete-line page contract the Read tool projects,
    /// scanned physically by the Client.
    ///
    /// The peer must have advertised [`Capability::ReadLines`] at
    /// admission or the call is [`io::ErrorKind::Unsupported`] and no
    /// request is sent. `offset` is 1-based and `limit`, when given, must
    /// be nonzero — both are enforced before anything crosses the wire.
    /// The reply is trusted only after validation: the stamp must pass
    /// `stamp_violation` and a supplied `expected_revision` must match,
    /// `total_lines` must be nonzero, `text` must stay within
    /// [`MAX_TEXT_BYTES`] and its `'\n'`-split must reproduce exactly
    /// `shown_lines` elements (never more than [`MAX_TEXT_LINES`]` + 1`),
    /// and `end` must agree with the request and the page's own numbers —
    /// `Complete` reaches the source end exactly, `RequestedLimit` shows
    /// precisely the requested bound with lines remaining, `LineLimit`
    /// and `ByteLimit` leave at least one more element, `FirstLineTooLarge`
    /// reports a first line beyond [`MAX_TEXT_BYTES`], and `OffsetPastEnd`
    /// addresses beyond the source. The page's accounting must also fit
    /// the stamped source size. Any deviation retires the stream — it is
    /// never reused with reply accounting that cannot be trusted.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// capability, [`io::ErrorKind::InvalidInput`] for a zero offset or
    /// limit, the [`ReadError`] the Client reported mapped onto an I/O
    /// error kind — [`ReadError::InvalidUtf8`] included, a semantic
    /// refusal that never retires a healthy connection — or
    /// [`io::ErrorKind::InvalidData`] for a malformed or untruthful
    /// reply.
    pub fn read_lines(
        &mut self,
        relative_path: &Path,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
    ) -> io::Result<LinesPage> {
        self.read_lines_admitted(
            relative_path,
            offset,
            limit,
            expected_revision,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            || Ok(()),
            || (),
        )
    }

    /// `read_lines` against a caller-armed absolute deadline and
    /// acceptance gate: `deadline` bounds the request write and the
    /// reply read on the wire as one budget, `admit` runs after the
    /// request is encoded and the binding's live check passes but before
    /// the first request byte — its error returns verbatim and never
    /// retires the connection — and `sent` runs once the full request
    /// frame is written, before the reply is read.
    ///
    /// # Errors
    ///
    /// Returns the same kinds as [`read_lines`](Self::read_lines), plus
    /// the `admit` error verbatim and [`io::ErrorKind::TimedOut`] when
    /// the deadline lapses mid-exchange — which retires the connection.
    #[allow(clippy::too_many_arguments)] // one admitted exchange's full context
    pub fn read_lines_admitted(
        &mut self,
        relative_path: &Path,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<LinesPage> {
        if !self.capabilities.contains(&Capability::ReadLines) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no lines capability",
            ));
        }
        if offset == 0 || limit == Some(0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid text page request",
            ));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadLines {
                relative_path: relative_path.to_path_buf(),
                offset: DecimalU64::new(offset),
                limit: limit.map(DecimalU64::new),
                expected_revision: expected_revision.map(str::to_owned),
            },
            Some(deadline),
            admit,
            sent,
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.validate_lines(offset, limit, expected_revision, &reply)
    }

    /// Verifies a `Lines` reply against the request and the scanner's
    /// complete-line contract before trusting it. Any deviation means
    /// the peer cannot account for its answers honestly, so the
    /// connection is retired.
    fn validate_lines(
        &mut self,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
        reply: &ClientReply,
    ) -> io::Result<LinesPage> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::Lines {
            metadata,
            text,
            total_lines,
            shown_lines,
            end,
        } = reply
        else {
            return Err(self.retire(violation("unexpected reply to lines read")));
        };
        if let Some(reason) = stamp_violation(metadata) {
            return Err(self.retire(violation(reason)));
        }
        if let Some(expected) = expected_revision
            && metadata.revision != expected
        {
            return Err(self.retire(violation("lines reply revision ignores expectation")));
        }
        let size = metadata.size.get();
        if let Some(reason) = page_accounting_violation(
            size,
            text,
            total_lines.get(),
            *shown_lines,
            end,
            offset,
            limit,
        ) {
            return Err(self.retire(violation(reason)));
        }
        Ok(LinesPage {
            text: text.clone(),
            total_lines: total_lines.get(),
            shown_lines: *shown_lines,
            end: *end,
            metadata: metadata.clone(),
        })
    }

    /// One bounded logical-text page of a whitelisted structured document
    /// at a workspace-relative or absolute Client path. The Client decodes it with
    /// the shared rustX parser policy and serves the complete-line
    /// projection of the decoded Markdown.
    ///
    /// The peer must have advertised [`Capability::DocumentPages`] at
    /// admission or the call is [`io::ErrorKind::Unsupported`] and no
    /// request is sent. `offset` is 1-based and `limit`, when given, must
    /// be nonzero — both are enforced before anything crosses the wire.
    /// The reply is trusted only after validation: `source` must pass
    /// `stamp_violation`, stay within [`MAX_DOCUMENT_SOURCE_BYTES`], and a
    /// supplied `expected_revision` must match; `logical_bytes` — the
    /// decoded Markdown length, independent of the compressed source's
    /// size — must stay within [`MAX_DOCUMENT_LOGICAL_BYTES`]; and the
    /// page must pass the shared complete-line accounting every `Lines`
    /// reply answers to. A violation retires the stream — it is never
    /// reused with reply accounting that cannot be trusted. A typed
    /// semantic refusal — an unsupported extension, an oversized source,
    /// a parser rejection, or a missing text layer — is a distinct
    /// [`ReadError`] that never retires a healthy connection.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// document capability, [`io::ErrorKind::InvalidInput`] for a zero
    /// offset or limit, the [`ReadError`] the Client reported mapped onto
    /// an I/O error kind, or [`io::ErrorKind::InvalidData`] for a
    /// malformed or untruthful reply.
    pub fn read_document(
        &mut self,
        relative_path: &Path,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
    ) -> io::Result<DocumentPage> {
        self.read_document_admitted(
            relative_path,
            offset,
            limit,
            expected_revision,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            || Ok(()),
            || (),
        )
    }

    /// `read_document` against a caller-armed absolute deadline and
    /// acceptance gate, under the same contract as
    /// [`read_lines_admitted`](Self::read_lines_admitted): one wire
    /// budget, an admission refusal that returns before any request byte
    /// without retiring, and a `sent` observation between the written
    /// frame and the reply.
    ///
    /// # Errors
    ///
    /// Returns the same kinds as [`read_document`](Self::read_document),
    /// plus the `admit` error verbatim and [`io::ErrorKind::TimedOut`]
    /// when the deadline lapses mid-exchange — which retires the
    /// connection.
    #[allow(clippy::too_many_arguments)] // one admitted exchange's full context
    pub fn read_document_admitted(
        &mut self,
        relative_path: &Path,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<DocumentPage> {
        if !self.capabilities.contains(&Capability::DocumentPages) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no document capability",
            ));
        }
        if offset == 0 || limit == Some(0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid document page request",
            ));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::ReadDocument {
                relative_path: relative_path.to_path_buf(),
                offset: DecimalU64::new(offset),
                limit: limit.map(DecimalU64::new),
                expected_revision: expected_revision.map(str::to_owned),
            },
            Some(deadline),
            admit,
            sent,
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.validate_document(offset, limit, expected_revision, &reply)
    }

    /// Verifies a `DocumentPage` reply against the request, the source
    /// and logical bounds, and the shared complete-line contract before
    /// trusting it. Any deviation means the peer cannot account for its
    /// answers honestly, so the connection is retired.
    fn validate_document(
        &mut self,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
        reply: &ClientReply,
    ) -> io::Result<DocumentPage> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::DocumentPage {
            source,
            logical_bytes,
            text,
            total_lines,
            shown_lines,
            end,
        } = reply
        else {
            return Err(self.retire(violation("unexpected reply to document read")));
        };
        if let Some(reason) = stamp_violation(source) {
            return Err(self.retire(violation(reason)));
        }
        if let Some(expected) = expected_revision
            && source.revision != expected
        {
            return Err(self.retire(violation("document reply revision ignores expectation")));
        }
        // The reply's own bounds are wire policy: a source the Client
        // could never have decoded and a projection larger than the
        // decoder's own cap are both untruthful on their face.
        let logical = logical_bytes.get();
        if source.size.get() > MAX_DOCUMENT_SOURCE_BYTES as u64
            || logical > MAX_DOCUMENT_LOGICAL_BYTES
        {
            return Err(self.retire(violation("document reply exceeds the document bounds")));
        }
        if let Some(reason) = page_accounting_violation(
            logical,
            text,
            total_lines.get(),
            *shown_lines,
            end,
            offset,
            limit,
        ) {
            return Err(self.retire(violation(reason)));
        }
        Ok(DocumentPage {
            source: source.clone(),
            logical_bytes: logical,
            text: text.clone(),
            total_lines: total_lines.get(),
            shown_lines: *shown_lines,
            end: *end,
        })
    }

    /// Search a workspace-relative or absolute Client path. Empty means the
    /// workspace root. Validate coverage, selection and publication separately
    /// before trusting the reply, without parsing any display bytes.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// search capability, [`io::ErrorKind::InvalidInput`] for an
    /// out-of-range spec, the [`ReadError`] the Client reported mapped
    /// onto an I/O error kind, or [`io::ErrorKind::InvalidData`] for a
    /// malformed or untruthful reply.
    pub fn search(&mut self, relative_root: &Path, spec: &SearchSpec) -> io::Result<SearchResult> {
        self.search_admitted(
            relative_root,
            spec,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            || Ok(()),
            || (),
        )
    }

    /// `search` against a caller-armed absolute deadline and acceptance
    /// gate, under the same contract as
    /// [`read_lines_admitted`](Self::read_lines_admitted): one wire
    /// budget, an admission refusal that returns before any request byte
    /// without retiring, and a `sent` observation between the written
    /// frame and the reply.
    ///
    /// # Errors
    ///
    /// Returns the same kinds as [`search`](Self::search), plus the
    /// `admit` error verbatim and [`io::ErrorKind::TimedOut`] when the
    /// deadline lapses mid-exchange — which retires the connection.
    pub fn search_admitted(
        &mut self,
        relative_root: &Path,
        spec: &SearchSpec,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<SearchResult> {
        if !self.capabilities.contains(&Capability::BoundedSearch) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no search capability",
            ));
        }
        if !spec.is_valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid search request",
            ));
        }
        let reply = self.exchange_admitted(
            &ClientRequest::Search {
                relative_root: relative_root.to_path_buf(),
                spec: spec.clone(),
            },
            Some(deadline),
            admit,
            sent,
        )?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.validate_search(spec, &reply)
    }

    /// A clipped preview can omit arbitrarily many selected matches. It can
    /// even be empty if the first record itself exceeds the byte budget.
    fn validate_search(
        &mut self,
        spec: &SearchSpec,
        reply: &ClientReply,
    ) -> io::Result<SearchResult> {
        use rustx_execution_protocol::{SearchOutput, is_normalized_absolute_path};
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::SearchPage {
            body,
            matches,
            hit_limit,
            byte_limit,
            short_lines,
            full_output,
            incomplete,
        } = reply
        else {
            return Err(self.retire(violation("unexpected reply to search")));
        };
        let matches = matches.get();
        let clipped = *byte_limit || *short_lines;
        let invalid_output = match full_output {
            Some(SearchOutput::Published { path, bytes }) => {
                !is_normalized_absolute_path(path)
                    || path.file_name().is_none()
                    || path.as_os_str().len() > rustx_execution_protocol::MAX_RESOURCE_PATH_BYTES
                    || bytes.get() < matches
                    || (*byte_limit && !*short_lines && bytes.get() <= MAX_TEXT_BYTES as u64)
            }
            Some(SearchOutput::Unavailable(_)) | None => false,
        };
        if body.len() > MAX_TEXT_BYTES
            || matches > spec.limit()
            || (!*byte_limit && matches > body.len() as u64)
            || (matches == 0 && (!body.is_empty() || clipped))
            || (*short_lines && !matches!(spec, SearchSpec::Grep { .. }))
            || (*hit_limit && matches != spec.limit())
            || full_output.is_some() != clipped
            || invalid_output
        {
            return Err(self.retire(violation("search reply accounting is impossible")));
        }
        Ok(SearchResult {
            body: body.clone(),
            matches,
            hit_limit: *hit_limit,
            byte_limit: *byte_limit,
            short_lines: *short_lines,
            full_output: full_output.clone(),
            incomplete: *incomplete,
        })
    }

    /// The conditional write: the workspace-relative or absolute Client path
    /// becomes exactly `bytes` when `expected_revision` still names the
    /// current file — or the target did not exist for `None`.
    ///
    /// The peer must have advertised [`Capability::ConditionalWrite`] at
    /// admission or the call is [`io::ErrorKind::Unsupported`] and no
    /// request is sent. The write has two phases on the same connection.
    /// A single or chunked preparation retains the target and stages
    /// the payload privately, then — after `authorize` has re-checked its
    /// caller's gate against the prepared original — one `CommitWrite`
    /// publishes it, or one `AbortWrite` removes the stage when the gate
    /// denies and still admits the frame.
    ///
    /// The replies are verified, never trusted: the ticket must be a
    /// nonzero scalar the same connection commits or aborts under, and
    /// the prepared `original` must satisfy exactly the expectation that
    /// was sent — `Some` stamp with the expected revision for a replace,
    /// `None` for a create-only target. A violation retires the stream.
    ///
    /// The phases have different failure contracts. Before the commit
    /// request's first byte, every failure is a clean pre-commit error:
    /// the staged object cannot have published. Once that first byte is
    /// written the publish crossing may already have happened, so a
    /// transport error, a malformed reply, or a mismatched ticket retires
    /// the connection and returns a [`WriteOutcomeUnknown`]-downcastable
    /// error instead of a denial — an authoritative re-read is required,
    /// never a retry. An explicit typed [`ClientReply::Error`] still
    /// propagates as a refused write, and an explicit
    /// [`ClientReply::CommitUnknown`] with the correct ticket reports the
    /// same unknowable outcome.
    ///
    /// `authorize` runs on the verified prepared original before the
    /// commit is dispatched — the caller's last gate, invoked with
    /// `Some(&original)` for a replace or `None` for a create-only
    /// target. A denial sends `AbortWrite` while the gate still admits
    /// it and never commits.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// write capability, the `authorize` error verbatim when its gate denies,
    /// a [`WriteOutcomeUnknown`] error once publication cannot be proven,
    /// or the typed exchange's own errors.
    pub fn write_file(
        &mut self,
        relative_path: &Path,
        bytes: &[u8],
        expected_revision: Option<&str>,
        authorize: impl FnOnce(Option<&FileStamp>) -> io::Result<()>,
    ) -> io::Result<FileStamp> {
        // One absolute deadline covers prepare, the authorization abort,
        // and commit — it is armed once and never rearmed between phases.
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        let expectation = match expected_revision {
            Some(revision) => WriteExpectation::Revision(revision.to_owned()),
            None => WriteExpectation::Absent,
        };
        let prepared = self.prepare_write(
            relative_path,
            &expectation,
            bytes,
            Some(deadline),
            &|| Ok(()),
            &|| (),
        )?;
        if let Err(error) = authorize(prepared.original.as_ref()) {
            // The gate denied before commit: remove the preparation while
            // the binding still admits the frame — under the same
            // absolute deadline — and never commit. The denial is still
            // what the caller sees.
            if self.gate().is_ok() {
                let _ = self.abort_prepared(&prepared, Some(deadline), &|| Ok(()), &|| ());
            }
            return Err(error);
        }
        self.commit_prepared(&prepared, Some(deadline), &|| Ok(()), &|| ())
    }

    /// The prepare half of a conditional write: validates the request,
    /// dispatches `PrepareWrite` — or `BeginWrite` plus `WriteChunk`
    /// exchanges for a payload over [`MAX_RAW_CHUNK_BYTES`] — and returns
    /// the opaque ticketed [`PreparedMutation`] whose `size` is the
    /// exact byte count the later `Written` receipt must match.
    ///
    /// `expectation` decides what the named leaf must be: `Current`
    /// retains whatever is present — the pre-authorization object an
    /// Agent prepares before its permission gate and never itself a
    /// permission to publish — `Absent` is create-only, and `Revision`
    /// requires the exact current stamp.
    ///
    /// `deadline`, when present, is the caller's already-armed absolute
    /// wire budget — it is never rearmed here.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] without the Client's write
    /// capability, [`io::ErrorKind::InvalidInput`] for a malformed
    /// expectation, the [`ReadError`] the Client reported
    /// mapped onto an I/O error kind, or
    /// [`io::ErrorKind::InvalidData`] for a malformed or untruthful reply.
    pub fn prepare_write(
        &mut self,
        relative_path: &Path,
        expectation: &WriteExpectation,
        bytes: &[u8],
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<PreparedMutation> {
        self.prepare_write_reader(
            relative_path,
            expectation,
            bytes,
            bytes.len() as u64,
            deadline,
            admit,
            sent,
        )
    }

    /// Prepare a write from exactly `len` bytes, buffering one raw frame at a time.
    ///
    /// # Errors
    ///
    /// In addition to [`prepare_write`](Self::prepare_write) errors, propagates
    /// reader errors and rejects premature EOF or trailing bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_write_reader(
        &mut self,
        relative_path: &Path,
        expectation: &WriteExpectation,
        mut reader: impl io::Read,
        len: u64,
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<PreparedMutation> {
        if !self.capabilities.contains(&Capability::ConditionalWrite) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no conditional write capability",
            ));
        }
        if let WriteExpectation::Revision(revision) = expectation
            && !valid_revision(revision)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected revision outside the bounded write policy",
            ));
        }
        let reply = if let Ok(size) = usize::try_from(len)
            && size <= MAX_RAW_CHUNK_BYTES
        {
            let mut bytes = vec![0; size];
            read_final_chunk(&mut reader, &mut bytes)?;
            self.exchange_admitted(
                &ClientRequest::PrepareWrite {
                    relative_path: relative_path.to_path_buf(),
                    expectation: expectation.clone(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
                deadline,
                admit,
                sent,
            )?
        } else {
            return self.prepare_chunked(
                relative_path,
                expectation,
                Upload::Write(&mut reader, len),
                deadline,
                admit,
                sent,
            );
        };
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        self.valid_prepared(reply, expectation, len)
    }

    /// One ticket and one absolute deadline for every chunk. A failed
    /// transfer can only be aborted, never committed or retried here.
    fn prepare_chunked(
        &mut self,
        relative_path: &Path,
        expectation: &WriteExpectation,
        mut upload: Upload<'_>,
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<PreparedMutation> {
        let begin = match upload {
            Upload::Write(_, len) => ClientRequest::BeginWrite {
                relative_path: relative_path.to_owned(),
                expectation: expectation.clone(),
                total: DecimalU64::new(len),
            },
            Upload::Edit(_) => ClientRequest::BeginEdit {
                relative_path: relative_path.to_owned(),
                expectation: expectation.clone(),
            },
        };
        let reply = self.exchange_admitted(&begin, deadline, admit, sent)?;
        if let ClientReply::Error { kind } = reply {
            return Err(read_error(kind));
        }
        let mut prepared = self.valid_prepared(reply, expectation, 0)?;
        if matches!(upload, Upload::Edit(_)) && prepared.original.is_none() {
            return Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "edit upload reported no retained original",
            )));
        }
        let ticket = prepared.ticket;
        let result = (|| {
            let mut offset = 0_u64;
            upload.send(|chunk| {
                let reply = self.exchange_admitted(
                    &ClientRequest::WriteChunk {
                        ticket,
                        offset: DecimalU64::new(offset),
                        data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                    },
                    deadline,
                    admit,
                    sent,
                )?;
                match reply {
                    ClientReply::WriteChunkReceived {
                        ticket: echoed,
                        offset: at,
                    } if echoed == ticket && at.get() == offset => {
                        offset += chunk.len() as u64;
                        Ok(())
                    }
                    ClientReply::Error { kind } => Err(read_error(kind)),
                    _ => Err(self.retire(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected reply to mutation chunk",
                    ))),
                }
            })?;
            match upload {
                Upload::Write(..) => prepared.size = offset,
                Upload::Edit(edits) => {
                    let reply = self.exchange_admitted(
                        &ClientRequest::FinishEdit {
                            ticket,
                            total: DecimalU64::new(offset),
                        },
                        deadline,
                        admit,
                        sent,
                    )?;
                    let edit = self.valid_edit_prepared(reply, expectation, edits)?;
                    if edit.ticket != ticket || edit.original != prepared.original {
                        return Err(self.retire(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "edit changed its retained ticket or original",
                        )));
                    }
                    prepared = edit;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            if self.gate().is_ok()
                && self
                    .abort_prepared(&prepared, deadline, &|| Ok(()), &|| ())
                    .is_err()
            {
                self.disconnect();
            }
            return Err(error);
        }
        Ok(prepared)
    }

    /// Validates one `WritePrepared`/`EditPrepared`-shaped reply into the
    /// opaque [`PreparedMutation`]: the ticket must be nonzero and the
    /// reported original must satisfy exactly the expectation that was
    /// sent — a valid stamp matching the revision for `Revision`, any
    /// valid stamp or `None` for `Current`, and `None` alone for
    /// `Absent`.
    fn valid_prepared(
        &mut self,
        reply: ClientReply,
        expectation: &WriteExpectation,
        size: u64,
    ) -> io::Result<PreparedMutation> {
        let (ticket, original) = self.verify_write_prepared(reply, expectation)?;
        Ok(PreparedMutation {
            ticket,
            original,
            size,
            connection: self.connection.clone(),
            context: self.admission().map(ContextId::from),
        })
    }

    pub(super) fn verify_write_prepared(
        &mut self,
        reply: ClientReply,
        expectation: &WriteExpectation,
    ) -> io::Result<(DecimalU64, Option<FileStamp>)> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let ClientReply::WritePrepared { ticket, original } = reply else {
            return Err(self.retire(violation("unexpected reply to write prepare")));
        };
        if ticket.get() == 0 {
            return Err(self.retire(violation("write reply carries a zero ticket")));
        }
        let holds = match (expectation, &original) {
            (WriteExpectation::Revision(expected), Some(original)) => {
                original.revision == *expected && stamp_violation(original).is_none()
            }
            (WriteExpectation::Current, Some(original)) => stamp_violation(original).is_none(),
            (WriteExpectation::Current | WriteExpectation::Absent, None) => true,
            (WriteExpectation::Revision(_), None) | (WriteExpectation::Absent, Some(_)) => false,
        };
        if !holds {
            return Err(self.retire(violation("write reply ignores the expected revision")));
        }
        Ok((ticket, original))
    }

    /// The commit half of [`prepare_write`](Self::prepare_write) and
    /// [`prepare_edit`](Self::prepare_edit): the caller's absolute
    /// deadline still applies and is never rearmed. `Written` is trusted
    /// only when its stamp is valid and its size equals `prepared.size`.
    ///
    /// # Errors
    ///
    /// Returns a [`WriteOutcomeUnknown`]-downcastable error once the
    /// outcome cannot be known, or the typed exchange's own errors.
    pub fn commit_prepared(
        &mut self,
        prepared: &PreparedMutation,
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<FileStamp> {
        self.check_prepared_context(prepared)?;
        self.commit_write(prepared.ticket, prepared.size, deadline, admit, sent)
    }

    fn check_prepared_context(&self, prepared: &PreparedMutation) -> io::Result<()> {
        if prepared.connection != self.connection
            || prepared.context != self.admission().map(ContextId::from)
        {
            return Err(invalid_input(
                "prepared mutation belongs to a different execution context",
            ));
        }
        Ok(())
    }

    /// The abort half: removes the ticketed preparation while the binding
    /// still admits the frame. A malformed abort reply retires the
    /// connection like any other protocol violation.
    ///
    /// # Errors
    ///
    /// Returns the typed exchange's own errors, or
    /// [`io::ErrorKind::InvalidData`] for a malformed reply.
    pub fn abort_prepared(
        &mut self,
        prepared: &PreparedMutation,
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<()> {
        self.check_prepared_context(prepared)?;
        match self.exchange_admitted(
            &ClientRequest::AbortWrite {
                ticket: prepared.ticket,
            },
            deadline,
            admit,
            sent,
        ) {
            Ok(ClientReply::WriteAborted { ticket: echoed }) if echoed == prepared.ticket => Ok(()),
            Ok(ClientReply::Error { kind }) => Err(read_error(kind)),
            Ok(_) => Err(self.retire(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected reply to write abort",
            ))),
            Err(error) => Err(error),
        }
    }

    /// One conditional edit: `PrepareEdit` retains the exact named
    /// original, applies the bounded text-edit algorithm on the Client,
    /// and stages the result privately; `authorize` then gates the
    /// publish against the verified original stamp before the existing
    /// `CommitWrite`/`AbortWrite` machinery commits or abandons it.
    ///
    /// The whole sequence shares one absolute [`PAGE_REQUEST_TIMEOUT`]
    /// deadline armed once — it covers the prepare exchange, the
    /// authorization window, and the commit or abort, and it is never
    /// rearmed. A safe pre-wire refusal — missing capability, an
    /// out-of-policy request, an `EditRefused` semantic failure, or the
    /// `authorize` denial followed by a well-formed abort — never
    /// retires the connection. Once `CommitWrite`'s first byte is on
    /// the wire the publish may have crossed: a transport failure, a
    /// malformed or mismatched receipt, and an explicit
    /// `CommitUnknown` alike retire the connection and surface
    /// [`WriteOutcomeUnknown`], never an ordinary retryable denial.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] when the peer lacks the
    /// edit capability, [`io::ErrorKind::InvalidInput`] for an invalid
    /// request, a [`RefusedEdit`]
    /// downcastable error carrying the typed [`EditRefusal`] when the
    /// Client refused semantically, the `authorize` error verbatim on
    /// denial, a [`WriteOutcomeUnknown`]-downcastable error once the
    /// publish outcome cannot be known, or
    /// [`io::ErrorKind::InvalidData`] for a malformed or untruthful
    /// reply.
    pub fn edit_file(
        &mut self,
        relative_path: &Path,
        expected_revision: &str,
        replacements: &[TextReplacement],
        authorize: impl FnOnce(&FileStamp) -> io::Result<()>,
    ) -> io::Result<FileStamp> {
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        let expectation = WriteExpectation::Revision(expected_revision.to_owned());
        let prepared = self.prepare_edit(
            relative_path,
            &expectation,
            replacements,
            Some(deadline),
            &|| Ok(()),
            &|| (),
        )?;
        let Some(original) = prepared.original.as_ref() else {
            // `prepare_edit` always validates `original: Some` — this is
            // unreachable for a healthy peer and must never panic.
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "edit prepare reported no original",
            ));
        };
        if let Err(error) = authorize(original) {
            // The gate denied before commit: remove the preparation
            // while the binding still admits the frame — under the same
            // absolute deadline — and never commit. The denial is still
            // what the caller sees.
            if self.gate().is_ok() {
                let _ = self.abort_prepared(&prepared, Some(deadline), &|| Ok(()), &|| ());
            }
            return Err(error);
        }
        self.commit_prepared(&prepared, Some(deadline), &|| Ok(()), &|| ())
    }

    /// The prepare half of a conditional edit: validates the request,
    /// sends it inline or in sequential chunks, and returns the ticketed
    /// [`PreparedMutation`] whose `size` is the promised published size.
    /// `expectation` must be `Revision` or `Current` — an edit always
    /// names an existing original, so `Absent` is malformed. A semantic
    /// `EditRefused` is shape-checked against the request and surfaces
    /// as a [`RefusedEdit`]-downcastable error that never retires a
    /// healthy connection.
    ///
    /// `deadline`, when present, is the caller's already-armed absolute
    /// wire budget — it is never rearmed here.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] without the Client's edit
    /// capability, [`io::ErrorKind::InvalidInput`] for an invalid batch
    /// or expectation, a [`RefusedEdit`]-downcastable
    /// error carrying the typed [`EditRefusal`], the [`ReadError`] the
    /// Client reported mapped onto an I/O error kind, or
    /// [`io::ErrorKind::InvalidData`] for a malformed or untruthful
    /// reply.
    pub fn prepare_edit(
        &mut self,
        relative_path: &Path,
        expectation: &WriteExpectation,
        replacements: &[TextReplacement],
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<PreparedMutation> {
        if !self.capabilities.contains(&Capability::ConditionalEdit) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer admitted no conditional edit capability",
            ));
        }
        rustx_execution_protocol::validate_edit_request(replacements)
            .map_err(|reason| io::Error::new(io::ErrorKind::InvalidInput, RefusedEdit(reason)))?;
        if matches!(expectation, WriteExpectation::Absent)
            || matches!(expectation, WriteExpectation::Revision(revision) if !valid_revision(revision))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "edit requires an existing target and a valid revision",
            ));
        }
        // Account for JSON escaping and per-entry overhead before cloning
        // inline arguments. Large lists stream directly from the caller.
        let inline = replacements
            .iter()
            .try_fold(MAX_RAW_CHUNK_BYTES, |remaining, edit| {
                let bytes = edit.old_text.len().checked_add(edit.new_text.len())?;
                remaining
                    .checked_sub(32)?
                    .checked_sub(bytes.checked_mul(6)?)
            });
        if inline.is_none() {
            return self.prepare_chunked(
                relative_path,
                expectation,
                Upload::Edit(replacements),
                deadline,
                admit,
                sent,
            );
        }
        let reply = self.exchange_admitted(
            &ClientRequest::PrepareEdit {
                relative_path: relative_path.to_path_buf(),
                expectation: expectation.clone(),
                replacements: replacements.to_vec(),
            },
            deadline,
            admit,
            sent,
        )?;
        self.valid_edit_prepared(reply, expectation, replacements)
    }

    pub(super) fn valid_edit_prepared(
        &mut self,
        reply: ClientReply,
        expectation: &WriteExpectation,
        replacements: &[TextReplacement],
    ) -> io::Result<PreparedMutation> {
        let violation = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        match reply {
            ClientReply::Error { kind } => return Err(read_error(kind)),
            // A semantic refusal is only plausible when its shape could
            // come from this request: every index names a replacement we
            // sent, an ambiguity reports at least two occurrences, an
            // overlap names two distinct edits, and an empty-edits refusal
            // can never answer a nonempty request.
            ClientReply::EditRefused { reason } => {
                if !valid_edit_refusal(&reason, replacements) {
                    return Err(self.retire(violation("edit refusal contradicts the request")));
                }
                return Err(io::Error::new(
                    edit_refusal_kind(&reason),
                    RefusedEdit(reason),
                ));
            }
            _ => {}
        }
        let ClientReply::EditPrepared {
            ticket,
            original,
            published_size,
        } = reply
        else {
            return Err(self.retire(violation("unexpected reply to edit prepare")));
        };
        if ticket.get() == 0 {
            return Err(self.retire(violation("edit reply carries a zero ticket")));
        }
        // An edit always names an existing original: its stamp must be
        // valid and — for `Revision` — carry exactly the required
        // revision; for `Current` any valid stamp is the original.
        let revision_holds = match expectation {
            WriteExpectation::Revision(expected) => original.revision == *expected,
            _ => true,
        };
        if !revision_holds || stamp_violation(&original).is_some() {
            return Err(self.retire(violation("edit reply ignores the expected revision")));
        }
        // Normalization never grows the source or new text, and restoring
        // CRLF adds at most one byte per LF. Reject an impossible receipt
        // independently of file size. No nonempty anchor matches an empty file.
        let possible = replacements
            .iter()
            .fold(original.size.get(), |bytes, edit| {
                bytes.saturating_add(edit.new_text.len() as u64)
            })
            .saturating_mul(2);
        if original.size.get() == 0 || published_size.get() > possible {
            return Err(self.retire(violation("impossible edit source or result size")));
        }
        Ok(PreparedMutation {
            ticket,
            original: Some(original),
            size: published_size.get(),
            connection: self.connection.clone(),
            context: self.admission().map(ContextId::from),
        })
    }

    /// The commit half of [`write_file`](Self::write_file): the request is
    /// encoded and gated before its first byte, so a denial there is still
    /// a clean pre-commit error. Once the first byte is written the publish
    /// crossing may already have happened — every later failure retires the
    /// connection and reports [`WriteOutcomeUnknown`], never a denial and
    /// never a retry. A `Written` receipt is trusted only when its stamp
    /// is valid *and* its size equals the exact byte count this connection
    /// submitted: a receipt describing different bytes cannot prove the
    /// publish, so the outcome stays unknown. `deadline`, when present,
    /// is the caller's already-armed absolute wire budget — it is never
    /// rearmed here.
    ///
    /// A correctly-ticketed `CommitUnknown` is valid *syntax* but never a
    /// safe ordinary outcome: the publish may have crossed, the ticket is
    /// consumed, and the peer's later accounting cannot be trusted — so
    /// it retires the connection like every other post-commit failure.
    pub(super) fn commit_write(
        &mut self,
        ticket: DecimalU64,
        expected_size: u64,
        deadline: Option<Instant>,
        admit: &impl Fn() -> io::Result<()>,
        sent: &impl Fn(),
    ) -> io::Result<FileStamp> {
        let (encoded, deadline) =
            self.encode_exchange(&ClientRequest::CommitWrite { ticket }, deadline)?;
        self.gate()?;
        admit()?;
        let outcome_unknown =
            |connection: &mut Self| connection.retire(io::Error::other(WriteOutcomeUnknown));
        let reply = match self.exchange_encoded(&encoded, deadline, sent) {
            Ok(reply) => reply,
            Err(ExchangeFailure::Refused(error)) => return Err(error),
            Err(ExchangeFailure::Unknown(_)) => return Err(outcome_unknown(self)),
        };
        match reply {
            // An explicit typed refusal means the Client never crossed:
            // it propagates as an ordinary pre-commit error.
            ClientReply::Error { kind } => Err(read_error(kind)),
            // The Client crossed but its later stages failed — the same
            // unknowable outcome as a lost acknowledgement. The ticket
            // is consumed and the publish may be durably visible, so the
            // connection retires rather than stay live on untrusted
            // accounting.
            ClientReply::CommitUnknown { ticket: echoed } if echoed == ticket => {
                Err(outcome_unknown(self))
            }
            // The control lane's cancellation won arbitration before the
            // publish crossed: the Client proved nothing was written —
            // a typed clean-cancel outcome, never an unknown one.
            ClientReply::WriteCancelled { ticket: echoed } if echoed == ticket => {
                Err(io::Error::new(io::ErrorKind::Interrupted, CommitCancelled))
            }
            ClientReply::Written {
                ticket: echoed,
                metadata,
            } if echoed == ticket => {
                if stamp_violation(&metadata).is_none() && metadata.size.get() == expected_size {
                    Ok(metadata)
                } else {
                    Err(outcome_unknown(self))
                }
            }
            _ => Err(outcome_unknown(self)),
        }
    }
}

// Check EOF before sending the final frame, including a zero-length write.
fn read_final_chunk(reader: &mut dyn io::Read, bytes: &mut [u8]) -> io::Result<()> {
    reader.read_exact(bytes)?;
    loop {
        match reader.read(&mut [0]) {
            Ok(0) => return Ok(()),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "write exceeds declared length",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

enum Upload<'a> {
    Write(&'a mut dyn io::Read, u64),
    Edit(&'a [TextReplacement]),
}

impl Upload<'_> {
    fn send(&mut self, mut send: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        match self {
            Self::Write(reader, len) => {
                let mut remaining = *len;
                let mut buffer = vec![0; MAX_RAW_CHUNK_BYTES];
                while remaining > MAX_RAW_CHUNK_BYTES as u64 {
                    reader.read_exact(&mut buffer)?;
                    send(&buffer)?;
                    remaining -= MAX_RAW_CHUNK_BYTES as u64;
                }
                let size = usize::try_from(remaining).map_err(io::Error::other)?;
                let last = &mut buffer[..size];
                read_final_chunk(*reader, last)?;
                send(last)
            }
            Self::Edit(edits) => {
                // serde writes fragments as small as one byte. Buffer only one
                // frame and never retry a failed send (including Interrupted).
                let mut sink = EditEncoder {
                    send,
                    buffer: Vec::with_capacity(MAX_RAW_CHUNK_BYTES),
                    error: None,
                };
                if let Err(error) = serde_json::to_writer(&mut sink, edits) {
                    return Err(sink.error.unwrap_or_else(|| io::Error::other(error)));
                }
                if !sink.buffer.is_empty() {
                    (sink.send)(&sink.buffer)?;
                }
                Ok(())
            }
        }
    }
}

struct EditEncoder<F> {
    send: F,
    buffer: Vec<u8>,
    error: Option<io::Error>,
}

impl<F: FnMut(&[u8]) -> io::Result<()>> io::Write for EditEncoder<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(MAX_RAW_CHUNK_BYTES - self.buffer.len());
        self.buffer.extend_from_slice(&bytes[..n]);
        if self.buffer.len() == MAX_RAW_CHUNK_BYTES {
            self.flush()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            if let Err(error) = (self.send)(&self.buffer) {
                self.error = Some(error);
                return Err(io::Error::other("edit transfer stopped"));
            }
            self.buffer.clear();
        }
        Ok(())
    }
}

/// One live ticketed mutation preparation on this connection: the
/// opaque handle [`LocalConnection::prepare_write`] and
/// [`LocalConnection::prepare_edit`] return, consumable exactly once by
/// [`commit_prepared`](LocalConnection::commit_prepared) or
/// [`abort_prepared`](LocalConnection::abort_prepared). `size` is the
/// byte count the `Written` receipt must match exactly.
#[derive(Debug, Clone)]
pub struct PreparedMutation {
    context: Option<ContextId>,
    /// The Client-issued ticket — never zero, never reused.
    pub ticket: DecimalU64,
    /// The prepared original: `Some` for a replace, `None` for a
    /// create-only target.
    pub original: Option<FileStamp>,
    /// The exact published byte count the commit receipt must carry.
    pub size: u64,
    /// The unique identity of the admitted connection the ticket belongs
    /// to. Tickets restart at 1 on every connection, so commit and abort
    /// check this before the wire: a `PreparedMutation` moved to a
    /// different `LocalConnection` is refused locally and never consumes
    /// another Session's same-numbered ticket.
    pub connection: ConnectionId,
}

/// The peer refused a conditional edit for one stable typed semantic
/// reason. Downcast the `io::Error` to recover the [`EditRefusal`];
/// nothing was staged and the connection stayed live.
#[derive(Debug)]
pub struct RefusedEdit(pub EditRefusal);

impl std::fmt::Display for RefusedEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "edit refused: {:?}", self.0)
    }
}

impl std::error::Error for RefusedEdit {}

/// Whether one typed [`EditRefusal`] could honestly answer a request
/// carrying `replacements` edits — every index must name a sent
/// replacement and the shape must be plausible. A contradiction is a
/// protocol violation, not a refusal.
fn valid_edit_refusal(reason: &EditRefusal, replacements: &[TextReplacement]) -> bool {
    let in_range = |index: u32| (index as usize) < replacements.len();
    match *reason {
        // A pre-checked request is never empty and carries no empty
        // anchor: either refusal answering one is a contradiction.
        EditRefusal::EmptyEdits => replacements.is_empty(),
        EditRefusal::EmptyAnchor { index } => replacements
            .get(index as usize)
            .is_some_and(|edit| edit.old_text.is_empty()),
        EditRefusal::Missing { index } | EditRefusal::UnsafeNormalization { index } => {
            in_range(index)
        }
        EditRefusal::Ambiguous { index, occurrences } => in_range(index) && occurrences.get() >= 2,
        EditRefusal::Overlap { first, second } => {
            first != second && in_range(first) && in_range(second)
        }
        EditRefusal::NoChange | EditRefusal::FuzzyCapacity => true,
    }
}

/// The I/O error kind one [`EditRefusal`] maps onto — the typed reason
/// in [`RefusedEdit`] is authoritative; the kind only classifies.
fn edit_refusal_kind(reason: &EditRefusal) -> io::ErrorKind {
    match reason {
        EditRefusal::Missing { .. } => io::ErrorKind::NotFound,
        EditRefusal::FuzzyCapacity => io::ErrorKind::Other,
        _ => io::ErrorKind::InvalidInput,
    }
}

/// The commit outcome is unknowable: the `CommitWrite` request was
/// already written — or the Client already reported crossing — when the
/// reply could not be delivered, trusted, or finished.
///
/// The write may or may not have published. It is never a clean
/// pre-commit denial and must never be retried blindly: callers downcast
/// the `io::Error` to this marker, report an unknown outcome, and learn
/// the truth only from an authoritative re-read.
#[derive(Debug)]
pub struct WriteOutcomeUnknown;

impl std::fmt::Display for WriteOutcomeUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "write commit outcome unknown; authoritative reread required"
        )
    }
}

impl std::error::Error for WriteOutcomeUnknown {}

/// A process request may have reached the Client without a verified reply.
/// The exchange retires the connection. Callers must not replay the request.
#[derive(Debug)]
pub struct ProcessOutcomeUnknown(io::Error);

impl ProcessOutcomeUnknown {
    /// Whether this exchange error carries an unknown process outcome.
    #[must_use]
    pub fn is(error: &io::Error) -> bool {
        error
            .get_ref()
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<Self>)
    }

    fn wrap(error: io::Error) -> io::Error {
        let kind = match error.kind() {
            // These kinds signal a pre-dispatch refusal to process callers.
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => io::ErrorKind::Other,
            kind => kind,
        };
        io::Error::new(kind, Self(error))
    }
}

impl std::fmt::Display for ProcessOutcomeUnknown {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "process request outcome unknown: {}", self.0)
    }
}

impl std::error::Error for ProcessOutcomeUnknown {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// The peer did not confirm the physical watch registration outcome.
#[derive(Debug)]
pub struct WatchOutcomeUnknown;

impl std::fmt::Display for WatchOutcomeUnknown {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the Client did not confirm watch registration")
    }
}

impl std::error::Error for WatchOutcomeUnknown {}

/// The commit was arbitrated cancelled on the independent control lane
/// before the Client's publish crossing: the typed `WriteCancelled`
/// reply proves nothing named by the ticket was written. Downcast the
/// `io::Error` to this marker to distinguish a proven clean cancel —
/// reportable as an ordinary cancellation — from
/// [`WriteOutcomeUnknown`], which never shares that claim.
#[derive(Debug)]
pub struct CommitCancelled;

impl std::fmt::Display for CommitCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "write commit cancelled before publish")
    }
}

impl std::error::Error for CommitCancelled {}

/// The shared content-revision check: a SHA-256 stamp is exactly 64
/// lowercase hexadecimal characters, nothing else.
fn valid_revision(revision: &str) -> bool {
    revision.len() == 64
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The shared source-stamp validator every verified reply passes: the
/// revision is a well-formed stamp and the identity is the confined
/// `dev:ino` layout — two canonical decimal halves under the u64 pair
/// bound. Anything else means the peer cannot account for its answers
/// honestly.
fn stamp_violation(stamp: &FileStamp) -> Option<&'static str> {
    if !valid_revision(&stamp.revision) {
        return Some("reply carries an invalid revision");
    }
    if stamp.identity.len() > 41
        || !stamp.identity.split_once(':').is_some_and(|(dev, ino)| {
            [dev, ino]
                .into_iter()
                .all(|part| part.parse::<DecimalU64>().is_ok())
        })
    {
        return Some("reply carries an invalid identity");
    }
    None
}

/// The shared complete-line page accounting a `Lines` or `DocumentPage`
/// reply answers to: the page's own numbers must be internally consistent
/// and must agree with the request's `offset`/`limit` and the source's
/// `logical_bytes` (the stamped source size for a `Lines` page, the
/// decoded Markdown length for a `DocumentPage`). Returns the violation
/// message — never `Ok` data — because an inconsistent reply means the
/// peer cannot account for its answers honestly.
fn page_accounting_violation(
    logical_bytes: u64,
    text: &str,
    total: u64,
    shown_lines: u32,
    end: &LineEnd,
    offset: u64,
    limit: Option<u64>,
) -> Option<&'static str> {
    let shown = u64::from(shown_lines);
    let shown_limit = u64::try_from(MAX_TEXT_LINES + 1).unwrap_or(u64::MAX);
    let line_limit = u64::try_from(MAX_TEXT_LINES).unwrap_or(u64::MAX);
    let byte_limit = u64::try_from(MAX_TEXT_BYTES).unwrap_or(u64::MAX);
    let text_bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
    if total == 0
        || shown > shown_limit
        || shown > total
        || text.len() > MAX_TEXT_BYTES
        || total - 1 > logical_bytes
        || text_bytes > logical_bytes
    {
        return Some("lines reply accounting is impossible");
    }
    // The shown text is the shown elements joined by `\n`: `shown` zero
    // is a diagnostic-only page that must carry no bytes, and a nonempty
    // page must reproduce exactly `shown` split elements — every one of
    // the `total - shown` unshown source delimiters must then fit inside
    // the logical length too.
    if shown == 0 {
        if !text.is_empty() {
            return Some("lines reply shown count is inconsistent");
        }
    } else {
        if text.split('\n').count() as u64 != shown {
            return Some("lines reply shown count is inconsistent");
        }
        let minimal = text_bytes.saturating_add(total - shown);
        if minimal > logical_bytes {
            return Some("lines reply contradicts the stamped size");
        }
        // The `line_limit + 1` shape exists only for a page that retained
        // the trailing empty element — text then ends in a newline and
        // the page completed or hit its requested bound, never a budget
        // stop.
        if shown == shown_limit
            && !(text.ends_with('\n') && matches!(end, LineEnd::Complete | LineEnd::RequestedLimit))
        {
            return Some("lines reply shown count is inconsistent");
        }
    }
    // `end` must agree with the request and the page's own numbers:
    // `remaining` is the elements the offset can still address, `selected`
    // what the window asked for — both derived without overflow. A budget
    // stop must leave the window unconsumed.
    let remaining = total.saturating_sub(offset.saturating_sub(1));
    let selected = limit.unwrap_or(u64::MAX).min(remaining);
    let valid_end = match end {
        LineEnd::Complete => shown > 0 && shown == remaining && shown == selected,
        LineEnd::RequestedLimit => shown > 0 && shown == selected && selected < remaining,
        LineEnd::LineLimit => shown == line_limit && shown < selected,
        LineEnd::ByteLimit => shown > 0 && shown <= line_limit && shown < selected,
        LineEnd::FirstLineTooLarge { bytes } => {
            shown == 0
                && remaining > 0
                && bytes.get() > byte_limit
                && bytes.get() <= logical_bytes - (total - 1)
        }
        LineEnd::OffsetPastEnd => shown == 0 && remaining == 0,
    };
    if !valid_end {
        return Some("lines reply end reason is inconsistent");
    }
    // A complete page from the first line is the whole logical source:
    // its joined text must reproduce the logical length exactly.
    if *end == LineEnd::Complete && offset == 1 && text_bytes != logical_bytes {
        return Some("lines reply contradicts the stamped size");
    }
    None
}

/// The stable physical-read refusal carried inside an `io::Error`.
///
/// A typed exchange reports a peer's `ReadError` by wrapping the code
/// here so the caller can downcast `io::Error::get_ref` to
/// [`PhysicalError`] and render an exact diagnostic — never by parsing
/// message text. The display is the same stable static description; no
/// raw path, parser message, or payload ever rides inside it.
#[derive(Debug)]
pub struct PhysicalError(pub ReadError);

impl PhysicalError {
    /// The stable static description of the wrapped code.
    fn message(&self) -> &'static str {
        match self.0 {
            ReadError::Invalid => "physical request invalid",
            ReadError::Denied => "physical access denied",
            ReadError::NotFound => "physical path not found",
            ReadError::Conflict => "physical revision conflict",
            ReadError::InvalidUtf8 => "physical source is not UTF-8",
            ReadError::UnsupportedDocument => "not a supported document source",
            ReadError::DocumentTooLarge => "document exceeds the source bound",
            ReadError::DocumentDecodeFailed => "document decode failed",
            ReadError::NoTextLayer => "document has no extractable text layer",
            ReadError::SearchBudgetExceeded => "search exceeded a bounded budget",
            ReadError::SearchNeedsDirectory => "search root is not a directory",
            ReadError::DirectoryEntryLimit => "directory page exceeds the cursor range",
            ReadError::SkillTooLarge => {
                "User Skill exceeds a sync or cache bound; exclude it with .ignore"
            }
            ReadError::Unavailable => "physical operation unavailable",
            ReadError::UnknownContext => "execution context is unknown or closed",
            ReadError::SkillCollectionUnavailable => "official User Skill collection unavailable",
            ReadError::Busy => "physical target or preparation capacity is busy",
        }
    }
}

impl std::fmt::Display for PhysicalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PhysicalError {}

/// Maps a stable [`ReadError`] wire code onto an I/O error kind. No raw
/// path or payload crosses here — only the kind, with the code preserved
/// downcastable inside the error.
fn read_error(kind: ReadError) -> io::Error {
    let error_kind = match kind {
        ReadError::Denied => io::ErrorKind::PermissionDenied,
        ReadError::NotFound => io::ErrorKind::NotFound,
        ReadError::Conflict => io::ErrorKind::AlreadyExists,
        ReadError::InvalidUtf8 | ReadError::DocumentDecodeFailed | ReadError::NoTextLayer => {
            io::ErrorKind::InvalidData
        }
        ReadError::UnsupportedDocument => io::ErrorKind::Unsupported,
        ReadError::DocumentTooLarge | ReadError::DirectoryEntryLimit | ReadError::SkillTooLarge => {
            io::ErrorKind::FileTooLarge
        }
        ReadError::SearchBudgetExceeded => io::ErrorKind::QuotaExceeded,
        ReadError::Invalid | ReadError::SearchNeedsDirectory => io::ErrorKind::InvalidInput,
        ReadError::Unavailable | ReadError::SkillCollectionUnavailable => io::ErrorKind::Other,
        ReadError::UnknownContext => io::ErrorKind::NotConnected,
        ReadError::Busy => io::ErrorKind::ResourceBusy,
    };
    io::Error::new(error_kind, PhysicalError(kind))
}

fn valid_relative_watch_path(path: &Path) -> bool {
    !path.is_absolute()
        && path.as_os_str().len() <= 4096
        && path.to_str().is_some_and(|path| {
            !path.bytes().any(|byte| byte == 0)
                && !path.split('/').any(|part| part == "." || part == "..")
        })
}

/// The small absolute budget a still-healthy connection gets to send its
/// WebSocket Close frame at orderly teardown — long enough for loopback,
/// short enough that a dead peer cannot stall `Drop`.
const ORDERLY_CLOSE_BUDGET: Duration = Duration::from_secs(1);

impl Drop for LocalConnection {
    /// Orderly teardown sends the transport's graceful close first — a
    /// WebSocket peer reads a real RFC 6455 Close frame, not a bare TCP
    /// reset — then detaches the binding. Failure paths (`retire`,
    /// `disconnect`, `revoke`) already shut the channel down abruptly
    /// and never take this path: a forced close must not masquerade as a
    /// clean finish.
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod physical_error_tests {
    use super::*;

    #[test]
    fn unavailable_skill_collection_has_a_distinct_typed_diagnostic() {
        let error = read_error(ReadError::SkillCollectionUnavailable);
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            error.to_string(),
            "official User Skill collection unavailable"
        );
        assert_eq!(
            error
                .get_ref()
                .unwrap()
                .downcast_ref::<PhysicalError>()
                .unwrap()
                .0,
            ReadError::SkillCollectionUnavailable
        );
    }
}
