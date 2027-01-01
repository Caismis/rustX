use super::{
    SessionController, SessionError, SessionId, SessionNode, SessionNodeId, SessionSnapshot,
    SessionTransitionResult,
};

use crate::runtime::driver::SessionDriver;

use super::super::session::{BranchWrite, ForkPoint, ForkSource, LineageSide};
use crate::runtime::identity::MessageId;
use rustx_observation::content::CanonicalContentLocator;
use rustx_session::working_set::SurfaceRevision;
use uuid::Uuid;

struct BranchSubmission {
    ownership_generation: String,
    correlation: String,
    replacement: Option<String>,
    hooks: Option<SessionDriver>,
}

impl SessionController {
    pub(crate) async fn check_branch_source(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        ownership_generation: &str,
    ) -> Result<crate::runtime::identity::ConversationId, SessionError> {
        let catalog = self.catalog.lock().await;
        catalog.require_unbound(id)?;
        catalog
            .check_branch_source(id, node, ownership_generation)
            .cloned()
    }

    /// Read the exact immutable node under the catalog lock. The existing native
    /// node map owns identity and provenance; no runtime or store is opened.
    /// # Errors
    /// Unknown/deleting Session and unknown Node fail explicitly.
    pub async fn read_node(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
    ) -> Result<SessionNode, SessionError> {
        self.catalog
            .lock()
            .await
            .lineage(id, Some(node))
            .map(|(node, _)| node)
    }
    /// Read a bounded graph page without loading a runtime.
    /// # Errors
    /// Unknown Session or invalid page bounds fail explicitly.
    pub async fn tree(
        &self,
        id: &SessionId,
        offset: usize,
        limit: usize,
    ) -> Result<super::super::session::SessionNodePage, SessionError> {
        self.catalog.lock().await.node_page(id, offset, limit)
    }
    /// Read finite immutable catalog metadata without opening a Runtime or Store.
    /// # Errors
    /// Unknown or deleting Sessions and unknown Nodes are rejected.
    pub async fn observe_node(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
    ) -> Result<super::super::session::observation::SessionNodeObservation, SessionError> {
        self.catalog.lock().await.observe_node(id, node)
    }
    /// Read a finite native tree page.
    /// # Errors
    /// Unknown Sessions and invalid page limits are rejected.
    pub async fn observe_tree(
        &self,
        id: &SessionId,
        offset: usize,
        limit: usize,
    ) -> Result<
        (
            Vec<super::super::session::observation::SessionNodeObservation>,
            Option<usize>,
        ),
        SessionError,
    > {
        self.catalog.lock().await.observe_tree(id, offset, limit)
    }
    /// Slice at most 64 KiB from a retained immutable catalog value.
    /// # Errors
    /// Unknown identities, changed immutable evidence and invalid ranges are rejected.
    pub async fn node_value_read(
        &self,
        reference: &super::super::session::observation::SessionNodeValueRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<super::super::session::observation::SessionNodeValueChunk, SessionError> {
        self.catalog
            .lock()
            .await
            .node_value_read(reference, offset, max_bytes)
    }
    /// Select the current node inside an explicitly addressed Session graph.
    /// # Errors
    /// Unknown Session/node and catalog visibility failures remain explicit.
    pub async fn set_current_node(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
    ) -> Result<SessionSnapshot, SessionError> {
        self.catalog.lock().await.set_current_node(id, Some(node))
    }
    /// Branch immediately before an ordinary user message.
    /// # Errors
    /// Rejects unavailable nodes, invalid boundaries and publication failures.
    pub async fn branch_session_node(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        revision: SurfaceRevision,
        boundary: &MessageId,
    ) -> Result<SessionTransitionResult, SessionError> {
        self.branch_at(
            id,
            node,
            revision,
            &CanonicalContentLocator::ByMessageId {
                message_id: boundary.clone(),
            },
            LineageSide::Before,
        )
        .await
    }

    pub(crate) async fn branch_at(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        revision: SurfaceRevision,
        locator: &CanonicalContentLocator,
        side: LineageSide,
    ) -> Result<SessionTransitionResult, SessionError> {
        let _preparation = self.preparation.lock().await;
        let access = self.acquire_session(id, Some(node)).await?;
        let store = reader(&access)?;
        let boundary = resolve(&store, revision, locator, side)?;
        self.create_branch(&access, &store, revision, &boundary, side, None)
            .await
            .map(|(result, _)| result)
    }

    /// Copy a session at an ordinary user message into an independent graph.
    /// # Errors
    /// Rejects invalid cuts and unavailable sources or destinations.
    pub async fn fork_session(
        &self,
        operation: Uuid,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        revision: SurfaceRevision,
        boundary: &MessageId,
    ) -> Result<SessionTransitionResult, SessionError> {
        self.fork(
            operation,
            ForkSource {
                session_id: id.clone(),
                node_id: node.cloned(),
                point: ForkPoint::Message {
                    numbered_title: false,
                    revision,
                    boundary: CanonicalContentLocator::ByMessageId {
                        message_id: boundary.clone(),
                    },
                    side: LineageSide::Before,
                },
            },
        )
        .await
    }

    pub(crate) async fn fork_receipt(
        &self,
        operation: Uuid,
        id: &SessionId,
    ) -> Result<Option<SessionTransitionResult>, SessionError> {
        self.catalog
            .lock()
            .await
            .fork_receipt(operation, id)
            .map(|receipt| receipt.map(recovered))
    }

    pub(crate) async fn fork(
        &self,
        operation: Uuid,
        request: ForkSource,
    ) -> Result<SessionTransitionResult, SessionError> {
        let _preparation = self.preparation.lock().await;
        if let Some(receipt) =
            self.catalog
                .lock()
                .await
                .lookup_fork(operation, &request.session_id, Some(&request))?
        {
            return Ok(recovered(receipt));
        }
        let access = self
            .acquire_session(&request.session_id, request.node_id.as_ref())
            .await?;
        let store = reader(&access)?;
        let (source, boundary, side) = match &request.point {
            ForkPoint::Projection { ledger, activation } => (
                store
                    .read_projection_lineage_cut(*ledger, *activation)
                    .map_err(SessionError::Store)?,
                None,
                LineageSide::Before,
            ),
            ForkPoint::Message {
                numbered_title: _,
                revision,
                boundary: locator,
                side,
            } => {
                let boundary = resolve(&store, *revision, locator, *side)?;
                let after = *side == LineageSide::After;
                let source = store
                    .read_message_lineage_cut(*revision, &boundary, after)
                    .map_err(SessionError::Store)?;
                if after
                    && !source
                        .completed_responses
                        .iter()
                        .any(|r| r.closing_message_id == boundary)
                {
                    return Err(SessionError::UnknownBoundary {
                        message_id: boundary,
                    });
                }
                (source, Some(boundary), *side)
            }
        };
        self.copy_admitted_lineage(
            operation,
            request,
            &access,
            &source,
            boundary.as_ref(),
            side,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn submit_branch(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        ownership_generation: String,
        revision: Option<SurfaceRevision>,
        locator: &CanonicalContentLocator,
        correlation: String,
        replacement: Option<String>,
        hooks: Option<SessionDriver>,
    ) -> Result<(SessionTransitionResult, rustx_session::AcceptedInbound), SessionError> {
        let _preparation = self.preparation.lock().await;
        let access = self.acquire_session(id, Some(node)).await?;
        let store = reader(&access)?;
        let (revision, boundary) = if let Some(revision) = revision {
            (
                revision,
                resolve(&store, revision, locator, LineageSide::Before)?,
            )
        } else {
            let boundary = store
                .ordinary_human_boundary(locator)
                .map_err(SessionError::Store)?
                .ok_or_else(|| SessionError::Seed {
                    detail: "Missing human message boundary".into(),
                })?;
            (boundary.surface_revision, boundary.message_id)
        };
        let (result, receipt) = self
            .create_branch(
                &access,
                &store,
                revision,
                &boundary,
                LineageSide::Before,
                Some(BranchSubmission {
                    ownership_generation,
                    correlation,
                    replacement,
                    hooks,
                }),
            )
            .await?;
        Ok((
            result,
            receipt.expect("submitted branch has an accepted input"),
        ))
    }

    pub(crate) async fn branch_receipt(
        &self,
        id: &SessionId,
        correlation: &str,
    ) -> Result<
        Option<(
            SessionSnapshot,
            MessageId,
            crate::runtime::inbound::InboundSequence,
        )>,
        SessionError,
    > {
        let _preparation = self.preparation.lock().await;
        let access = self.acquire_session(id, None).await?;
        let store = rustx_session::SessionReader::open(
            access.node.conversation_id.clone(),
            &access.database_path,
        )
        .map_err(SessionError::Store)?;
        let Some((child, message, sequence)) = store
            .branch_child(correlation)
            .map_err(SessionError::Store)?
        else {
            return Ok(None);
        };
        let (node, _) = self.catalog.lock().await.conversation_lineage(id, &child)?;
        let mut snapshot = access.session;
        snapshot.active_node = node.id;
        snapshot.active_conversation_id = child;
        Ok(Some((snapshot, message, sequence)))
    }

    async fn create_branch(
        &self,
        access: &super::SessionAccess,
        store: &rustx_session::SessionReader,
        revision: rustx_session::working_set::SurfaceRevision,
        boundary: &MessageId,
        side: LineageSide,
        submission: Option<BranchSubmission>,
    ) -> Result<
        (
            SessionTransitionResult,
            Option<rustx_session::AcceptedInbound>,
        ),
        SessionError,
    > {
        let id = &access.session.id;
        let source = store
            .read_branch_anchor(revision, boundary, side == LineageSide::After)
            .map_err(SessionError::Store)?;
        let snapshot = self.catalog.lock().await.clone();
        #[cfg(test)]
        {
            let gate = self.copy_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                tokio::task::spawn_blocking(move || gate.enter())
                    .await
                    .unwrap();
            }
        }
        let (draft, hooks, generation) = match submission {
            None => (None, None, None),
            Some(BranchSubmission {
                ownership_generation,
                correlation,
                replacement,
                hooks,
            }) => {
                snapshot.check_branch_source(id, &access.node.id, &ownership_generation)?;
                let draft = super::SessionCatalog::branch_draft(&source, correlation, replacement)?;
                (Some(draft), hooks, Some(ownership_generation))
            }
        };
        let (prepared, editor) = snapshot.prepare_branch(id, &access.settings, &source, side)?;
        let reserved = if let Some(runtime) = hooks {
            let reserve = async {
                let input = draft.as_ref().expect("hook belongs to a submission");
                let key = input.correlation.clone().expect("branch operation");
                rustx_session::Session::commit_branch(
                    &prepared.database_path,
                    &prepared.conversation_id,
                    &source,
                    rustx_session::sqlite::tree::BranchCommit::Reserve(key),
                )
                .map_err(SessionError::Store)?;
                let child = std::sync::Arc::new(
                    rustx_session::Session::open_bound_existing(
                        prepared.conversation_id.clone(),
                        &prepared.database_path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                    )
                    .map_err(SessionError::Store)?,
                );
                runtime
                    .vet_branch(child.clone(), input)
                    .await
                    .map_err(|error| SessionError::Seed {
                        detail: error.to_string(),
                    })?;
                Ok(child)
            }
            .await;
            match reserve {
                Ok(child) => Some(child),
                Err(error) => return Err(self.discard_failed_copy(&prepared, true, error).await),
            }
        } else {
            None
        };
        let origin = super::super::session::SessionNodeOrigin::Fork {
            source_session: id.clone(),
            source_node: access.node.id.clone(),
            source_surface_revision: revision,
            source_message: boundary.clone(),
            source_journal_through: source.source_journal_through,
            source_retained: source.retained,
            source_locator: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: source.position,
            },
            side,
        };
        let write = match reserved {
            Some(child) => BranchWrite::Reserved {
                child,
                input: draft,
            },
            None => BranchWrite::New {
                anchor: Box::new(source),
                input: draft,
            },
        };
        self.publish_copy(
            &snapshot,
            id,
            &access.node,
            prepared,
            Some(editor),
            origin,
            Some((write, generation)),
        )
        .await
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    async fn copy_admitted_lineage(
        &self,
        operation: Uuid,
        request: ForkSource,
        access: &super::SessionAccess,
        source: &super::super::session::LineageReadCut,
        boundary: Option<&MessageId>,
        side: LineageSide,
    ) -> Result<SessionTransitionResult, SessionError> {
        let snapshot = self.catalog.lock().await.clone();
        snapshot.recover_private_sessions()?;
        let id = &access.session.id;
        let node = &access.node;
        let settings = &access.settings;
        let revision = source.surface_revision;
        #[cfg(test)]
        {
            let gate = self.copy_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                tokio::task::spawn_blocking(move || gate.enter())
                    .await
                    .unwrap();
            }
        }
        let (prepared, editor_content, origin) = if let Some(message) = boundary {
            let index = source
                .canonical
                .iter()
                .rposition(|entry| entry.id() == message)
                .ok_or_else(|| SessionError::UnknownBoundary {
                    message_id: message.clone(),
                })?;
            let source_locator =
                rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                    position: index as u64 + 1,
                };
            let retained = index + usize::from(side == LineageSide::After);
            let (prepared, editor) =
                snapshot.prepare_fork_session(settings, source, message, side)?;
            (
                prepared,
                Some(editor),
                super::super::session::SessionNodeOrigin::Fork {
                    source_session: id.clone(),
                    source_node: node.id.clone(),
                    source_surface_revision: revision,
                    source_message: message.clone(),
                    source_journal_through: source.source_journal_through,
                    source_retained: source.whole_prefix(retained) as u64,
                    source_locator,
                    side,
                },
            )
        } else {
            (
                snapshot.prepare_projection_fork(settings, source)?,
                None,
                super::super::session::SessionNodeOrigin::ProjectionFork {
                    source_session: id.clone(),
                    source_node: node.id.clone(),
                    source_surface_revision: revision,
                },
            )
        };
        let prepared = prepared.with_fork(operation, request);
        self.publish_copy(&snapshot, id, node, prepared, editor_content, origin, None)
            .await
            .map(|(result, _)| result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn publish_copy(
        &self,
        snapshot: &super::SessionCatalog,
        id: &SessionId,
        node: &SessionNode,
        mut prepared: super::super::session::PreparedLineage,
        editor_content: Option<Vec<rustx_transcript::message::types::UserContentBlock>>,
        origin: super::super::session::SessionNodeOrigin,
        write: Option<(BranchWrite, Option<String>)>,
    ) -> Result<
        (
            SessionTransitionResult,
            Option<rustx_session::AcceptedInbound>,
        ),
        SessionError,
    > {
        let tree = write.is_some();
        prepared.dynamic_tools.clone_from(&node.dynamic_tools);
        if !tree {
            prepared.workspace_id = snapshot.workspace_id(id);
            if let Err(error) = snapshot.copy_saved_label(id, &mut prepared) {
                return Err(self.discard_failed_copy(&prepared, false, error).await);
            }
        }
        let editor_result = (|| {
            let source_registry;
            let registry = if tree {
                source_registry = snapshot.upload_registry(id)?;
                &source_registry
            } else {
                &prepared.uploads
            };
            editor_content
                .as_ref()
                .map(|content| {
                    registry
                        .editor_input(&prepared.session_id, content)
                        .map_err(upload_error)
                })
                .transpose()
        })();
        let editor_content = match editor_result {
            Ok(editor) => editor,
            Err(error) => return Err(self.discard_failed_copy(&prepared, tree, error).await),
        };
        #[cfg(test)]
        {
            let gate = self.copy_publication_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                tokio::task::spawn_blocking(move || gate.enter())
                    .await
                    .unwrap();
            }
        }
        let mut catalog = self.catalog.lock().await;
        let result = match write {
            Some((branch, generation)) => catalog.commit_node(
                id,
                &prepared,
                node.id.clone(),
                origin,
                generation.as_deref(),
                branch,
            ),
            None => catalog
                .publish_session(&prepared, origin)
                .map(|session| (session, None)),
        };
        let (session, receipt, diagnostic) = match result {
            Ok((session, receipt)) => (session, receipt, None),
            Err(error) if error.committed() => (
                catalog.snapshot(if tree { id } else { &prepared.session_id })?,
                None,
                Some(error.to_string()),
            ),
            Err(error) => {
                drop(catalog);
                return Err(self.discard_failed_copy(&prepared, tree, error).await);
            }
        };
        drop(catalog);
        self.search_index
            .notify_committed(session.id.clone(), session.active_conversation_id.clone());
        Ok((
            SessionTransitionResult {
                session,
                editor_content,
                durability_diagnostic: diagnostic,
            },
            receipt,
        ))
    }
    async fn discard_failed_copy(
        &self,
        prepared: &super::super::session::PreparedLineage,
        tree: bool,
        operation: SessionError,
    ) -> SessionError {
        let snapshot = self.catalog.lock().await.clone();
        let cleanup = if tree {
            snapshot.discard_prepared_node(prepared)
        } else {
            snapshot.discard_prepared_session(prepared)
        };
        match cleanup {
            Ok(()) => operation,
            Err(cleanup) => SessionError::PreparationCleanupPending {
                operation: Box::new(operation),
                cleanup: Box::new(cleanup),
            },
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
fn upload_error(error: std::io::Error) -> SessionError {
    SessionError::Catalog {
        detail: error.to_string(),
    }
}

fn recovered(session: SessionSnapshot) -> SessionTransitionResult {
    SessionTransitionResult {
        session,
        editor_content: None,
        durability_diagnostic: None,
    }
}

fn reader(access: &super::SessionAccess) -> Result<rustx_session::SessionReader, SessionError> {
    rustx_session::SessionReader::open(access.node.conversation_id.clone(), &access.database_path)
        .map_err(SessionError::Store)
}

fn resolve(
    store: &rustx_session::SessionReader,
    revision: SurfaceRevision,
    locator: &CanonicalContentLocator,
    side: LineageSide,
) -> Result<MessageId, SessionError> {
    match side {
        LineageSide::Before => store.surface_boundary_message_id(revision, locator),
        LineageSide::After => store.response_boundary_message_id(revision, locator),
    }
    .map_err(SessionError::Store)
}
