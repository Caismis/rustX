//! Bounded historical reads of a Session's committed lineage: history
//! windows, trace observations, checkpoint pages, content and statistics.
//!
//! Every read is fenced by the native observation cut of the selected node,
//! so a client cut never reaches past what the Store committed.
use super::AppServerConnection;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError};
use crate::app_server::rpc_error::{client_error, domain, manager_error, session_error};
use crate::local_runtime::session::{SessionId, SessionNodeId};
use crate::local_runtime::session_controller::TraceFilter;
use crate::observation::cut::ViewSources;
use crate::session_view::history_observation;
use crate::session_view::types::ViewError;
use rustx_session::SessionReader;
use rustx_session::observation::ObservationReadCut;
use rustx_session::reading::ConversationWindowAt as At;

use crate::session_view::history_observation::HistoryDemand;

impl AppServerConnection {
    #[allow(clippy::too_many_lines)]
    pub(super) async fn history(&self, method: Method) -> Result<MethodResult, RpcError> {
        let query = if let Method::SessionTraceSearch { query, .. } = &method {
            if query.len() > 1024 || query.trim().is_empty() {
                return Err(domain(ErrorData::InvalidParams));
            }
            Some(TraceFilter::Search(query.clone()))
        } else {
            None
        };
        match method {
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
            Method::ConversationTurns {
                session_id,
                node_id,
                offset,
                limit,
            } => {
                if !(1..=64).contains(&limit)
                    || offset.is_some_and(|value| value as u64 > 9_007_199_254_740_991)
                {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (node, upper) = self
                    .history_bound(&session_id, node_id.as_ref(), HistoryDemand::Cut)
                    .await?;
                let (_, page) = self
                    .sessions
                    .read_history(
                        Some(self.host.manager()),
                        self.history_reader.clone(),
                        &session_id,
                        &node,
                        move |store| {
                            store.observation_turns(
                                upper.as_ref().map(|bound| &bound.cut.read),
                                offset.map(|value| value as u64),
                                limit,
                            )
                        },
                    )
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::ConversationTurns { page })
            }
            Method::SessionHistory {
                statistics,
                session_id,
                node_id,
                at,
                limit,
            } => {
                if limit == 0 || limit > 32 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let demand = if matches!(at, At::Latest) {
                    HistoryDemand::Latest(limit)
                } else {
                    HistoryDemand::Cut
                };
                let (node_id, upper) = self
                    .history_bound(&session_id, node_id.as_ref(), demand)
                    .await?;
                if matches!(at, At::Latest)
                    && let Some(window) = upper
                        .as_ref()
                        .and_then(|bound| bound.latest(limit, statistics))
                {
                    return Ok(MethodResult::SessionHistory {
                        conversation_id: window.cut.conversation_id.clone(),
                        window,
                    });
                }
                let initial = matches!(at, At::Latest | At::Message { cut: None, .. });
                let statuses = upper
                    .as_ref()
                    .filter(|_| initial)
                    .map(|history| history.statuses.clone());
                let at = history_anchor(at, upper.map(|history| history.cut))?;
                let (conversation_id, window) = self
                    .sessions
                    .read_history(
                        Some(self.host.manager()),
                        self.history_reader.clone(),
                        &session_id,
                        &node_id,
                        move |store| {
                            let mut window =
                                history_observation::window(store, &at, limit, statistics)?;
                            if let Some(statuses) = statuses {
                                window.statuses = crate::observation::capture::Capture::new(0)
                                    .page("statuses", &statuses);
                            }
                            Ok(window)
                        },
                    )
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
                if limit == 0 || limit > crate::session_view::trace::TRACE_PAGE_LIMIT {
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
            Method::SessionTraceHistoryLocateTool {
                session_id,
                node_id,
                locator,
            } => {
                let (_, page) = self
                    .sessions
                    .read_lineage_trace(
                        &session_id,
                        Some(&node_id),
                        None,
                        crate::session_view::trace::TRACE_PAGE_LIMIT,
                        Some(TraceFilter::Tool(locator)),
                    )
                    .await
                    .map_err(session_error)?;
                let location =
                    page.records
                        .last()
                        .map(|record| record.id.clone())
                        .map(|record_id| crate::session_view::trace::TraceToolLocation {
                            record_id,
                            page,
                        });
                Ok(MethodResult::TraceToolLocation { location })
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
                let (conversation_id, page) = self
                    .sessions
                    .read_trace_observation(
                        self.history_reader.clone(),
                        &session_id,
                        node_id.as_ref(),
                        true,
                        move |store| {
                            let cut = crate::session_view::trace_observation::history_cut(store)?;
                            crate::session_view::trace_observation::history_detail(
                                store, &cut, &record_id,
                            )
                        },
                    )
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
                        crate::session_view::trace_observation::needs_predecessor(&collection),
                        move |store, store_cut| {
                            crate::session_view::trace_observation::history_page(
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
                        crate::session_view::trace_observation::needs_predecessor(&collection),
                        move |store, store_cut| {
                            crate::session_view::trace_observation::history_value_read(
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
                validate_content_read(&content_ref, offset, max_bytes)?;
                let chunk = self
                    .read_history_field(
                        &session_id,
                        node_id.as_ref(),
                        &cut,
                        false,
                        move |store, cut| {
                            let source =
                                cut.source_cut.as_ref().ok_or(ViewError::ReadCutExpired)?;
                            store
                                .content_read_at(&content_ref, source, offset, max_bytes)
                                .map_err(ViewError::content_read_error)
                        },
                    )
                    .await?;
                Ok(MethodResult::ContentChunk { chunk })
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
                        false,
                        move |store, store_cut| {
                            crate::session_view::trace_observation::history_workflow_node(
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
                validate_content_read(&content_ref, offset, max_bytes)?;
                let chunk = self
                    .read_entry(&session_id, node_id.as_ref(), move |store, upper| {
                        store
                            .content_read_entry(&cut, upper, &content_ref, offset, max_bytes)
                            .map_err(ViewError::content_read_error)
                    })
                    .await?;
                Ok(MethodResult::ContentChunk { chunk })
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
                let page = self
                    .read_entry(&session_id, node_id.as_ref(), move |store, upper| {
                        let entry = entry_source(store, &cut, upper)?;
                        history_observation::page(store, &entry, &collection, offset, limit)
                    })
                    .await?;
                Ok(MethodResult::CheckpointPage { page })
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
                let chunk = self
                    .read_entry(&session_id, node_id.as_ref(), move |store, upper| {
                        let entry = entry_source(store, &cut, upper)?;
                        history_observation::value_read(
                            store,
                            &entry,
                            &collection,
                            item_offset,
                            &path,
                            (offset, max_bytes),
                        )
                    })
                    .await?;
                Ok(MethodResult::CheckpointValueChunk { chunk })
            }
            Method::SessionStatistics {
                session_id,
                node_id,
            } => {
                let (node, conversation) = self
                    .sessions
                    .history_target(&session_id, node_id.as_ref())
                    .await
                    .map_err(session_error)?;
                // Statistics have their own durable frontier even while a runtime loads.
                let upper = match self
                    .published_history(conversation, HistoryDemand::Statistics)
                    .await
                {
                    Err(error) if error.data == Some(ErrorData::StaleRuntime) => None,
                    result => result?,
                };
                if let Some(history) = upper
                    && history.transcript.source_cut.as_ref() == Some(&history.cut)
                    && let Some(statistics) = history.transcript.statistics.owned()
                {
                    return Ok(MethodResult::SessionStatistics {
                        conversation_id: history.cut.read.conversation_id.clone(),
                        statistics,
                        occupancy: history.context.occupancy.clone(),
                        read_cut: ViewSources::history(history.cut),
                    });
                }
                let reading = self
                    .sessions
                    .read_statistics(self.history_reader.clone(), &session_id, Some(&node))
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
                    .history_bound(
                        &origin.source_session,
                        Some(&origin.source_node),
                        HistoryDemand::Cut,
                    )
                    .await?;
                let at = history_anchor(
                    At::Canonical {
                        locator: origin.source_locator,
                        cut: None,
                    },
                    upper.map(|history| history.cut),
                )?;
                let (conversation_id, window) = self
                    .sessions
                    .read_history(
                        Some(self.host.manager()),
                        self.history_reader.clone(),
                        &origin.source_session,
                        &origin.source_node,
                        move |store| history_observation::window(store, &at, limit, false),
                    )
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::SessionHistory {
                    conversation_id,
                    window,
                })
            }
            _ => Err(domain(ErrorData::OperationFailed)),
        }
    }

    async fn read_entry<T: Send + 'static>(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
        read: impl FnOnce(&SessionReader, Option<&ObservationReadCut>) -> Result<T, ViewError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        let (node, upper) = self
            .history_bound(session, node, HistoryDemand::Cut)
            .await?;
        let (_, result) = self
            .sessions
            .read_trace_observation(
                self.history_reader.clone(),
                session,
                Some(&node),
                false,
                move |store| read(store, upper.as_ref().map(|history| &history.cut)),
            )
            .await
            .map_err(session_error)?;
        result.map_err(client_error)
    }

    async fn read_history_field<T: Send + 'static>(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
        cut: &ViewSources,
        needs_predecessor: bool,
        read: impl FnOnce(&rustx_session::SessionReader, &ViewSources) -> Result<T, ViewError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        let (session, node, store_cut) = self.history_field_source(session, node, cut).await?;
        let (_, result) = self
            .sessions
            .read_trace_observation(
                self.history_reader.clone(),
                &session,
                Some(&node),
                needs_predecessor,
                move |store| read(store, &store_cut),
            )
            .await
            .map_err(session_error)?;
        result.map_err(client_error)
    }

    async fn history_field_source(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
        cut: &ViewSources,
    ) -> Result<(SessionId, SessionNodeId, ViewSources), RpcError> {
        let (selected, conversation) = self
            .sessions
            .history_target(session, node)
            .await
            .map_err(session_error)?;
        if cut.conversation_id != conversation || cut.activation_id.is_some() {
            return Err(domain(ErrorData::ReadCutExpired));
        }
        let source = cut
            .source_cut
            .as_ref()
            .filter(|source| cut.through == source.read.journal)
            .ok_or_else(|| domain(ErrorData::ReadCutExpired))?;
        if source.read.conversation_id == conversation {
            return Ok((session.clone(), selected, cut.clone()));
        }
        let Some((source_session, source_node, source_cut)) = self
            .sessions
            .lineage_trace_source(session, Some(&selected), source)
            .await
            .map_err(session_error)?
        else {
            return Err(domain(ErrorData::ReadCutExpired));
        };
        let store_cut = ViewSources::history(source_cut);
        Ok((source_session, source_node, store_cut))
    }

    async fn history_bound(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
        demand: HistoryDemand,
    ) -> Result<(SessionNodeId, Option<history_observation::PublishedHistory>), RpcError> {
        let (selected, conversation) = self
            .sessions
            .history_target(session, node)
            .await
            .map_err(session_error)?;
        Ok((
            selected,
            self.published_history(conversation, demand).await?,
        ))
    }

    async fn published_history(
        &self,
        conversation: crate::runtime::identity::ConversationId,
        demand: HistoryDemand,
    ) -> Result<Option<history_observation::PublishedHistory>, RpcError> {
        let manager = self.host.manager().clone();
        tokio::task::spawn_blocking(move || manager.published_history(&conversation, demand))
            .await
            .map_err(|_| domain(ErrorData::OperationFailed))?
            .map_err(manager_error)
    }

    async fn resolve_history_run_snapshot(
        &self,
        session_id: &SessionId,
        node_id: Option<&SessionNodeId>,
        cut: ViewSources,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<
        Option<(
            crate::runtime::workflow::WorkflowRunSnapshotHeader,
            std::sync::Arc<Vec<u8>>,
        )>,
        RpcError,
    > {
        let header_run = run_id.clone();
        let Some(db_header) = self
            .read_history_field(session_id, node_id, &cut, false, move |store, store_cut| {
                crate::session_view::trace_observation::history_workflow_run_snapshot_header(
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
            .read_history_field(session_id, node_id, &cut, false, move |store, store_cut| {
                crate::session_view::trace_observation::history_workflow_run_snapshot_document(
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

fn entry_source(
    store: &SessionReader,
    cut: &rustx_session::reading::EntryReadCut,
    upper: Option<&ObservationReadCut>,
) -> Result<ViewSources, ViewError> {
    store
        .observation_entry_cut(cut, upper)
        .map(ViewSources::history)
        .map_err(ViewError::observation_store_error)
}

fn validate_content_read(
    reference: &rustx_observation::content::ContentRef,
    offset: u64,
    max_bytes: u32,
) -> Result<(), RpcError> {
    if offset > 9_007_199_254_740_991
        || max_bytes == 0
        || max_bytes > 65_536
        || matches!(
            reference.source,
            rustx_observation::content::ContentSource::LivePublicationPrefix { .. }
        )
    {
        return Err(domain(ErrorData::InvalidParams));
    }
    Ok(())
}

fn history_anchor(mut at: At, upper: Option<ObservationReadCut>) -> Result<At, RpcError> {
    use rustx_observation::content::CanonicalContentLocator;
    if let At::Canonical {
        locator: CanonicalContentLocator::ByMessageId { message_id },
        ..
    } = &at
        && message_id.as_str().len() > 256
    {
        return Err(domain(ErrorData::InvalidParams));
    }
    let Some(bound) = upper else { return Ok(at) };
    let selected = match &mut at {
        At::Latest => {
            let before = bound
                .read
                .transcript
                .checked_add(1)
                .ok_or_else(|| domain(ErrorData::ReadCutExpired))?;
            return Ok(At::Older {
                before: rustx_transcript::durable::canonical::TranscriptCursor::new(before),
                cut: Some(bound.read),
            });
        }
        At::Older { cut, .. } | At::Canonical { cut, .. } | At::Message { cut, .. } => {
            let Some(selected) = cut else {
                *cut = Some(bound.read);
                return Ok(at);
            };
            selected
        }
        At::Newer { cut, .. } | At::Turn { cut, .. } | At::TurnOrdinal { cut, .. } => cut,
    };
    if !selected.committed_within(&bound.read) {
        return Err(domain(ErrorData::ReadCutExpired));
    }
    Ok(at)
}
