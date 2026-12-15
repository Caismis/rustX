//! Bounded historical reads of a Session's committed lineage: history
//! windows, trace observations, checkpoint pages, content and statistics.
//!
//! Every read is fenced by the native observation cut of the selected node,
//! so a client cut never reaches past what the Store committed.
use super::AppServerConnection;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError};
use crate::app_server::rpc_error::{client_error, domain, manager_error, session_error};
use crate::runtime_client::types::RuntimeClientError;

impl AppServerConnection {
    /// Serve one admitted historical read.
    #[allow(clippy::too_many_lines)] // One arm per historical read.
    pub(super) async fn history(&self, method: Method) -> Result<MethodResult, RpcError> {
        let query = if let Method::SessionTraceSearch { query, .. } = &method {
            if query.len() > 1024 || query.trim().is_empty() {
                return Err(domain(ErrorData::InvalidParams));
            }
            Some(query.clone())
        } else {
            None
        };
        match method {
            Method::SessionMessageBoundary {
                session_id,
                node_id,
                boundary,
            } => {
                use crate::observation::content::CanonicalContentLocator;
                let valid = match &boundary {
                    CanonicalContentLocator::ByMessageId { message_id } => {
                        message_id.as_str().len() <= 256
                    }
                    CanonicalContentLocator::ByLedgerPosition { position } => {
                        (1..=9_007_199_254_740_991).contains(position)
                    }
                };
                if !valid {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let boundary = self
                    .sessions
                    .message_boundary(&session_id, node_id, boundary)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionMessageBoundary { boundary })
            }
            Method::SessionMessageVersions {
                session_id,
                node_id,
                offset,
                limit,
            } => {
                if limit == 0 || limit > 32 || offset > 9_007_199_254_740_991 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let page = self
                    .sessions
                    .message_versions(session_id, node_id, offset, limit)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionMessageVersions { page })
            }
            Method::SessionHistory {
                session_id,
                node_id,
                at,
                limit,
            } => {
                if limit == 0 || limit > 32 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (node_id, upper) = self
                    .history_trace_cut(&session_id, node_id.as_ref(), None)
                    .await?;
                let at = history_anchor(at, upper.as_ref())?;
                let (conversation_id, window) = self
                    .sessions
                    .read_history(&session_id, Some(&node_id), at, limit)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionHistory {
                    conversation_id,
                    window,
                })
            }
            Method::SessionTraceHistory {
                session_id,
                node_id,
                before,
                limit,
            }
            | Method::SessionTraceSearch {
                session_id,
                node_id,
                before,
                limit,
                query: _,
            } => {
                if limit == 0 || limit > crate::runtime_client::trace::TRACE_PAGE_LIMIT {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (conversation_id, page) = self
                    .sessions
                    .read_lineage_trace(&session_id, node_id.as_ref(), before, limit, query)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionTraceHistory {
                    conversation_id,
                    page,
                })
            }
            Method::SessionTraceHistoryDetail {
                session_id,
                node_id,
                record_id,
            } => {
                if record_id.len() > 256 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                if let Some((conversation_id, page)) = self
                    .sessions
                    .read_lineage_trace_detail(&session_id, node_id.as_ref(), &record_id)
                    .await
                    .map_err(session_error)?
                {
                    return Ok(MethodResult::SessionTraceHistoryDetail {
                        conversation_id,
                        page: page.map_err(client_error)?,
                    });
                }
                let selected = match node_id {
                    Some(node_id) => node_id,
                    None => {
                        self.sessions
                            .read_session_summary(&session_id)
                            .await
                            .map_err(session_error)?
                            .active_node
                    }
                };
                let _ = self
                    .sessions
                    .observe_node(&session_id, &selected)
                    .await
                    .map_err(session_error)?;
                let (conversation_id, page) = self
                    .sessions
                    .read_trace_observation(&session_id, Some(&selected), move |store| {
                        let cut = crate::runtime_client::trace_observation::history_cut(store)?;
                        crate::runtime_client::trace_observation::history_detail(
                            store, &cut, &record_id,
                        )
                    })
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionTraceHistoryDetail {
                    conversation_id,
                    page: page.map_err(client_error)?,
                })
            }
            Method::SessionTracePage {
                session_id,
                node_id,
                cut,
                domain: collection,
                offset,
                limit,
            } => {
                if limit == 0 || limit > 32 || offset > 9_007_199_254_740_991 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let mut page = self
                    .read_history_field(
                        &session_id,
                        node_id.as_ref(),
                        &cut,
                        move |store, store_cut| {
                            crate::runtime_client::trace_observation::history_page(
                                store,
                                store_cut,
                                &collection,
                                offset,
                                limit,
                            )
                        },
                    )
                    .await?;
                page.read_cut = cut;
                Ok(MethodResult::CheckpointPage { page })
            }
            Method::SessionTraceValueRead {
                session_id,
                node_id,
                cut,
                domain: collection,
                item_offset,
                path,
                offset,
                max_bytes,
            } => {
                if path.len() > 32
                    || max_bytes == 0
                    || max_bytes > 65_536
                    || offset > 9_007_199_254_740_991
                    || item_offset > 9_007_199_254_740_991
                {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let mut chunk = self
                    .read_history_field(
                        &session_id,
                        node_id.as_ref(),
                        &cut,
                        move |store, store_cut| {
                            crate::runtime_client::trace_observation::history_value_read(
                                store,
                                store_cut,
                                &collection,
                                item_offset,
                                &path,
                                (offset, max_bytes),
                            )
                        },
                    )
                    .await?;
                chunk.cut = cut;
                Ok(MethodResult::CheckpointValueChunk { chunk })
            }
            Method::SessionTraceContentRead {
                session_id,
                node_id,
                cut,
                content_ref,
                offset,
                max_bytes,
            } => {
                self.history_content_read(
                    session_id,
                    node_id,
                    cut,
                    content_ref,
                    (offset, max_bytes),
                )
                .await
            }
            Method::SessionWorkflowRunSnapshotHeader {
                session_id,
                node_id,
                cut,
                run_id,
            } => {
                let resolved = self
                    .resolve_history_run_snapshot(&session_id, node_id.as_ref(), cut, run_id)
                    .await?;
                Ok(MethodResult::WorkflowRunSnapshotHeader {
                    header: resolved.map(|(header, _)| header),
                })
            }
            Method::SessionWorkflowTraceNode {
                session_id,
                node_id,
                cut,
                instance,
            } => {
                let node = self
                    .read_history_field(
                        &session_id,
                        node_id.as_ref(),
                        &cut,
                        move |store, store_cut| {
                            crate::runtime_client::trace_observation::history_workflow_node(
                                store, store_cut, &instance,
                            )
                        },
                    )
                    .await?;
                Ok(MethodResult::WorkflowTraceNode { node })
            }
            Method::SessionWorkflowRunSnapshotChunk {
                session_id,
                node_id,
                cut,
                run_id,
                offset,
                limit,
            } => {
                if limit == 0
                    || limit > crate::runtime::workflow::WORKFLOW_SNAPSHOT_CHUNK_BYTES
                    || offset > 9_007_199_254_740_991
                {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let Some((_, wire_bytes)) = self
                    .resolve_history_run_snapshot(&session_id, node_id.as_ref(), cut, run_id)
                    .await?
                else {
                    return Ok(MethodResult::WorkflowRunSnapshotChunk { chunk: None });
                };
                let chunk = crate::app_server::workflow_documents::WorkflowDocuments::slice_run_snapshot_chunk(
                    &wire_bytes,
                    offset,
                    limit,
                )?;
                Ok(MethodResult::WorkflowRunSnapshotChunk { chunk: Some(chunk) })
            }
            Method::SessionHistoryContentRead {
                session_id,
                node_id,
                cut,
                content_ref,
                offset,
                max_bytes,
            } => {
                let (node_id, cut) = self
                    .entry_history_source(&session_id, node_id.as_ref(), cut)
                    .await?;
                return self
                    .history_content_read(
                        session_id,
                        Some(node_id),
                        cut,
                        content_ref,
                        (offset, max_bytes),
                    )
                    .await;
            }
            Method::SessionHistoryPage {
                session_id,
                node_id,
                cut,
                domain: collection,
                offset,
                limit,
            } => {
                if limit == 0
                    || limit > 32
                    || offset > 9_007_199_254_740_991
                    || collection.len() > 1024
                {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (node_id, evidence) = self
                    .entry_history_source(&session_id, node_id.as_ref(), cut)
                    .await?;
                let (_, page) = self
                    .sessions
                    .read_trace_observation(&session_id, Some(&node_id), move |store| {
                        crate::runtime_client::trace_observation::validate_history_cut(
                            store, &evidence,
                        )?;
                        crate::runtime_client::history_observation::page(
                            store,
                            &evidence,
                            &collection,
                            offset,
                            limit,
                        )
                    })
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::CheckpointPage {
                    page: page.map_err(client_error)?,
                })
            }
            Method::SessionHistoryValueRead {
                session_id,
                node_id,
                cut,
                domain: collection,
                item_offset,
                path,
                offset,
                max_bytes,
            } => {
                if path.len() > 32
                    || path.iter().any(|field| field.len() > 256)
                    || collection.len() > 1024
                    || max_bytes == 0
                    || max_bytes > 65_536
                    || offset > 9_007_199_254_740_991
                    || item_offset > 9_007_199_254_740_991
                {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (node_id, evidence) = self
                    .entry_history_source(&session_id, node_id.as_ref(), cut)
                    .await?;
                let (_, chunk) = self
                    .sessions
                    .read_trace_observation(&session_id, Some(&node_id), move |store| {
                        crate::runtime_client::trace_observation::validate_history_cut(
                            store, &evidence,
                        )?;
                        crate::runtime_client::history_observation::value_read(
                            store,
                            &evidence,
                            &collection,
                            item_offset,
                            &path,
                            (offset, max_bytes),
                        )
                    })
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::CheckpointValueChunk {
                    chunk: chunk.map_err(client_error)?,
                })
            }
            Method::SessionStatistics {
                session_id,
                node_id,
            } => {
                let reading = self
                    .sessions
                    .read_statistics(&session_id, node_id.as_ref())
                    .await
                    .map_err(session_error)?
                    .map_err(client_error)?;
                Ok(MethodResult::SessionStatistics {
                    conversation_id: reading.conversation_id,
                    statistics: reading.statistics,
                    occupancy: reading.occupancy,
                    read_cut: reading.read_cut,
                })
            }
            Method::SessionEditorRead {
                locator,
                block_index,
                offset,
                max_bytes,
            } => {
                crate::app_server::editor_read::read(
                    self.sessions.clone(),
                    locator,
                    block_index,
                    offset,
                    max_bytes,
                )
                .await
            }
            Method::SessionNodeOriginHistory {
                session_id,
                node_id,
                limit,
            } => {
                if limit == 0 || limit > 32 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (_destination, origin) = self
                    .sessions
                    .acquire_read_origin(&session_id, &node_id)
                    .await
                    .map_err(session_error)?;
                let (_, upper) = self
                    .history_trace_cut(&origin.source_session, Some(&origin.source_node), None)
                    .await?;
                let at = history_anchor(
                    crate::durable::reading::ConversationWindowAt::Canonical {
                        locator: origin.source_locator,
                        cut: None,
                    },
                    upper.as_ref(),
                )?;
                let (conversation_id, window) = self
                    .sessions
                    .read_history(&origin.source_session, Some(&origin.source_node), at, limit)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionHistory {
                    conversation_id,
                    window,
                })
            }
            // `Family::of` routes only historical reads here.
            _ => Err(domain(ErrorData::OperationFailed)),
        }
    }

    async fn entry_history_source(
        &self,
        session: &crate::local_runtime::session::SessionId,
        node: Option<&crate::local_runtime::session::SessionNodeId>,
        cut: crate::durable::reading::EntryReadCut,
    ) -> Result<
        (
            crate::local_runtime::session::SessionNodeId,
            crate::observation::cut::CheckpointReadCut,
        ),
        RpcError,
    > {
        let (node, upper) = self.history_trace_cut(session, node, None).await?;
        let upper = upper
            .map(|cut| {
                cut.source_cut
                    .ok_or_else(|| domain(ErrorData::ReadCutExpired))
            })
            .transpose()?;
        let (_, source) = self
            .sessions
            .read_trace_observation(session, Some(&node), move |store| {
                store
                    .observation_entry_cut(&cut)
                    .map_err(RuntimeClientError::observation_store_error)
            })
            .await
            .map_err(session_error)?;
        let source = source.map_err(client_error)?;
        if upper.is_some_and(|upper| !source.read.reconstructible_from(&upper.read)) {
            return Err(domain(ErrorData::ReadCutExpired));
        }
        Ok((node, history_checkpoint_cut(source)))
    }

    async fn history_content_read(
        &self,
        session_id: crate::local_runtime::session::SessionId,
        node_id: Option<crate::local_runtime::session::SessionNodeId>,
        cut: crate::observation::cut::CheckpointReadCut,
        content_ref: crate::observation::content::ContentRef,
        range: (u64, u32),
    ) -> Result<MethodResult, RpcError> {
        let (offset, max_bytes) = range;
        if offset > 9_007_199_254_740_991
            || max_bytes == 0
            || max_bytes > 65_536
            || matches!(
                content_ref.source,
                crate::observation::content::ContentSource::LivePublicationPrefix { .. }
            )
        {
            return Err(domain(ErrorData::InvalidParams));
        }
        let chunk = self
            .read_history_field(
                &session_id,
                node_id.as_ref(),
                &cut,
                move |store, store_cut| {
                    crate::runtime_client::trace_observation::with_immutable_history_cut(
                        store,
                        store_cut,
                        |effective| {
                            let source = effective
                                .source_cut
                                .as_ref()
                                .ok_or(RuntimeClientError::ReadCutExpired)?;
                            store
                                .validate_content_source_cut(&content_ref, source)
                                .map_err(|error| match error {
                                    crate::durable::ConversationStoreError::ObservationCutExpired => {
                                        RuntimeClientError::ReadCutExpired
                                    }
                                    _ => RuntimeClientError::ContentSourceUnavailable,
                                })?;
                            store
                                .content_read(&content_ref, offset, max_bytes)
                                .map_err(RuntimeClientError::content_read_error)
                        },
                    )
                },
            )
            .await?;
        Ok(MethodResult::ContentChunk { chunk })
    }

    async fn read_history_field<T: Send + 'static>(
        &self,
        session: &crate::local_runtime::session::SessionId,
        node: Option<&crate::local_runtime::session::SessionNodeId>,
        cut: &crate::observation::cut::CheckpointReadCut,
        read: impl Fn(
            &dyn crate::durable::ConversationStore,
            &crate::observation::cut::CheckpointReadCut,
        ) -> Result<T, RuntimeClientError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        let (session, node, store_cut) = self.history_field_source(session, node, cut).await?;
        let inherited = store_cut.conversation_id != cut.conversation_id;
        let (_, result) = self.sessions.read_trace_observation(&session, Some(&node), move |store| {
            if inherited {
                crate::local_runtime::session_controller::SessionController::read_at_lineage_prefix(
                    store, &store_cut, |cut| read(store, cut),
                )
            } else {
                read(store, &store_cut)
            }
        }).await.map_err(session_error)?;
        result.map_err(client_error)
    }

    /// Resolve the store-owning `(session, node)` and the effective cut for one
    /// bounded historical field read. A `source_cut` naming another
    /// conversation inside the Session's committed lineage routes to its
    /// owning ancestor segment; the physical cut is rebuilt so native store
    /// validation stays exact. Ordinary reads keep the client's cut.
    async fn history_field_source(
        &self,
        session: &crate::local_runtime::session::SessionId,
        node: Option<&crate::local_runtime::session::SessionNodeId>,
        cut: &crate::observation::cut::CheckpointReadCut,
    ) -> Result<
        (
            crate::local_runtime::session::SessionId,
            crate::local_runtime::session::SessionNodeId,
            crate::observation::cut::CheckpointReadCut,
        ),
        RpcError,
    > {
        let selected = match node {
            Some(node) => node.clone(),
            None => {
                self.sessions
                    .read_session_summary(session)
                    .await
                    .map_err(session_error)?
                    .active_node
            }
        };
        let observed = self
            .sessions
            .observe_node(session, &selected)
            .await
            .map_err(session_error)?;
        if cut.conversation_id != observed.conversation_id || cut.activation_id.is_some() {
            return Err(domain(ErrorData::ReadCutExpired));
        }
        let foreign = cut
            .source_cut
            .as_ref()
            .is_some_and(|source| source.read.conversation_id != observed.conversation_id);
        if !foreign {
            return Ok((session.clone(), selected, cut.clone()));
        }
        if cut.revision != 0 {
            return Err(domain(ErrorData::ReadCutExpired));
        }
        let source = cut
            .source_cut
            .as_ref()
            .filter(|source| cut.through == source.read.journal)
            .ok_or_else(|| domain(ErrorData::ReadCutExpired))?;
        let Some((source_session, source_node, source_cut)) = self
            .sessions
            .lineage_trace_source(session, Some(&selected), source)
            .await
            .map_err(session_error)?
        else {
            return Err(domain(ErrorData::ReadCutExpired));
        };
        // Read through the freshly derived owning prefix, not the client copy:
        // ownership, data frontiers and bounds are revalidated at this head.
        let store_cut = crate::observation::cut::CheckpointReadCut {
            canonical_foreground: None,
            collection_cuts: crate::observation::metadata::MetadataFragment::default(),
            conversation_id: source_cut.read.conversation_id.clone(),
            activation_id: None,
            revision: 0,
            through: source_cut.read.journal,
            source_cut: Some(source_cut),
            domain_revisions: crate::observation::metadata::MetadataFragment::default(),
        };
        Ok((source_session, source_node, store_cut))
    }

    async fn history_trace_cut(
        &self,
        session: &crate::local_runtime::session::SessionId,
        node: Option<&crate::local_runtime::session::SessionNodeId>,
        requested: Option<&crate::observation::cut::CheckpointReadCut>,
    ) -> Result<
        (
            crate::local_runtime::session::SessionNodeId,
            Option<crate::observation::cut::CheckpointReadCut>,
        ),
        RpcError,
    > {
        let selected = match node {
            Some(node) => node.clone(),
            None => {
                self.sessions
                    .read_session_summary(session)
                    .await
                    .map_err(session_error)?
                    .active_node
            }
        };
        let node = self
            .sessions
            .observe_node(session, &selected)
            .await
            .map_err(session_error)?;
        if requested.is_some_and(|cut| {
            cut.conversation_id != node.conversation_id || cut.activation_id.is_some()
        }) {
            return Err(domain(ErrorData::ReadCutExpired));
        }
        let manager = self.host.manager().clone();
        let upper = tokio::task::spawn_blocking(move || {
            manager.history_observation_cut(&node.conversation_id)
        })
        .await
        .map_err(|_| domain(ErrorData::OperationFailed))?
        .map_err(manager_error)?;
        if let (Some(requested), Some(upper)) = (requested, &upper) {
            let source = requested
                .source_cut
                .as_ref()
                .ok_or_else(|| domain(ErrorData::ReadCutExpired))?;
            let native = upper
                .source_cut
                .as_ref()
                .ok_or_else(|| domain(ErrorData::ReadCutExpired))?;
            if requested.through > upper.through
                || requested.revision > upper.revision
                || !source.read.reconstructible_from(&native.read)
                || source.inherited_through > native.inherited_through
            {
                return Err(domain(ErrorData::ReadCutExpired));
            }
        }
        Ok((selected, upper))
    }

    async fn resolve_history_run_snapshot(
        &self,
        session_id: &crate::local_runtime::session::SessionId,
        node_id: Option<&crate::local_runtime::session::SessionNodeId>,
        cut: crate::observation::cut::CheckpointReadCut,
        run_id: crate::runtime::workflow::WorkflowRunId,
    ) -> Result<
        Option<(
            crate::runtime::workflow::WorkflowRunSnapshotHeader,
            std::sync::Arc<Vec<u8>>,
        )>,
        RpcError,
    > {
        let header_run = run_id.clone();
        let Some(db_header) = self
            .read_history_field(session_id, node_id, &cut, move |store, store_cut| {
                crate::runtime_client::trace_observation::history_workflow_run_snapshot_header(
                    store,
                    store_cut,
                    &header_run,
                )
            })
            .await?
        else {
            return Ok(None);
        };
        if let Some(hit) = self
            .workflow_documents
            .get_cached_run_snapshot(&db_header)?
        {
            return Ok(Some(hit));
        }
        let Some((header, document)) = self
            .read_history_field(session_id, node_id, &cut, move |store, store_cut| {
                crate::runtime_client::trace_observation::history_workflow_run_snapshot_document(
                    store, store_cut, &run_id,
                )
            })
            .await?
        else {
            return Ok(None);
        };
        self.workflow_documents
            .put_run_snapshot(header, &document)
            .map(Some)
    }
}

fn history_checkpoint_cut(
    cut: crate::durable::observation::ObservationReadCut,
) -> crate::observation::cut::CheckpointReadCut {
    crate::observation::cut::CheckpointReadCut {
        canonical_foreground: None,
        conversation_id: cut.read.conversation_id.clone(),
        activation_id: None,
        revision: 0,
        through: cut.read.journal,
        source_cut: Some(cut),
        domain_revisions: crate::observation::metadata::MetadataFragment::default(),
        collection_cuts: crate::observation::metadata::MetadataFragment::default(),
    }
}

fn history_anchor(
    at: crate::durable::reading::ConversationWindowAt,
    upper: Option<&crate::observation::cut::CheckpointReadCut>,
) -> Result<crate::durable::reading::ConversationWindowAt, RpcError> {
    use crate::durable::reading::ConversationWindowAt as At;
    if matches!(&at, At::Canonical { locator: crate::observation::content::CanonicalContentLocator::ByMessageId { message_id }, .. } if message_id.as_str().len()>256)
    {
        return Err(domain(ErrorData::InvalidParams));
    }
    let Some(upper) = upper else { return Ok(at) };
    let cut = &upper
        .source_cut
        .as_ref()
        .ok_or_else(|| domain(ErrorData::ReadCutExpired))?
        .read;
    let check = |selected: &crate::durable::reading::ConversationReadCut| {
        if selected.reconstructible_from(cut) {
            Ok(())
        } else {
            Err(domain(ErrorData::ReadCutExpired))
        }
    };
    Ok(match at {
        At::Latest => At::Older {
            before: crate::durable::TranscriptCursor::new(
                cut.transcript
                    .checked_add(1)
                    .ok_or_else(|| domain(ErrorData::ReadCutExpired))?,
            ),
            cut: Some(cut.clone()),
        },
        At::Older { before, cut: None } => At::Older {
            before,
            cut: Some(cut.clone()),
        },
        At::Older {
            before,
            cut: Some(selected),
        } => {
            check(&selected)?;
            At::Older {
                before,
                cut: Some(selected),
            }
        }
        At::Canonical { locator, cut: None } => At::Canonical {
            locator,
            cut: Some(cut.clone()),
        },
        At::Canonical {
            locator,
            cut: Some(selected),
        } => {
            check(&selected)?;
            At::Canonical {
                locator,
                cut: Some(selected),
            }
        }
        At::Message { id, cut: None } => At::Message {
            id,
            cut: Some(cut.clone()),
        },
        At::Message {
            id,
            cut: Some(selected),
        } => {
            check(&selected)?;
            At::Message {
                id,
                cut: Some(selected),
            }
        }
        At::Newer {
            after,
            cut: selected,
        } => {
            check(&selected)?;
            At::Newer {
                after,
                cut: selected,
            }
        }
        At::Turn { id, cut: selected } => {
            check(&selected)?;
            At::Turn { id, cut: selected }
        }
        At::TurnOrdinal {
            ordinal,
            cut: selected,
        } => {
            check(&selected)?;
            At::TurnOrdinal {
                ordinal,
                cut: selected,
            }
        }
    })
}
