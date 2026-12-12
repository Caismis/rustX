//! Composed immutable lineage Trace reads. A fork freezes its parent identity,
//! canonical prefix and journal frontier. Replaying those edges from the exact
//! selected node authorizes every page, detail and source without retaining a
//! chain of open stores. Catalog publication ordinals are unique across Sessions
//! and strictly decrease towards the root, so deletion cannot renumber a cursor.

use super::{SessionController, SessionError, SessionId, SessionNodeId, SessionReadAccess};
use crate::durable::observation::ObservationReadCut;
use crate::durable::store::LineageRequest;
use crate::durable::{ProjectionStore, RequestStore, SqliteConversationStore};
use crate::observation::cut::CheckpointReadCut;
use crate::observation::metadata::MetadataFragment;
use crate::observation::trace::{TraceCursor, TracePage};
use crate::runtime::identity::ConversationId;
use crate::runtime_client::RuntimeClientError;
use crate::runtime_client::trace::TraceProjection;
use std::sync::Arc;

const LINKS_PER_PAGE: usize = 256;

// The high word is the immutable source ordinal, the low word the local
// journal position. Zero in the low word continues *after* an exhausted node.
// Native cursors have no high word. Decimal strings stay exact on the wire.
fn composed(ordinal: u64, sequence: u64) -> TraceCursor {
    TraceCursor(format!(
        "trace:{}",
        (u128::from(ordinal) << 64) | u128::from(sequence)
    ))
}

fn decode(cursor: &str) -> Result<(u64, u64), SessionError> {
    let value = cursor
        .strip_prefix("trace:")
        .and_then(|s| s.parse::<u128>().ok())
        .ok_or_else(invalid_cursor)?;
    let local = u64::try_from(value & u128::from(u64::MAX)).expect("low word");
    if local > i64::MAX as u64 {
        return Err(invalid_cursor());
    }
    Ok((u64::try_from(value >> 64).expect("high word"), local))
}

#[derive(Clone)]
struct Ancestor {
    session: SessionId,
    node: SessionNodeId,
    child_ordinal: u64,
    retained: u64,
    journal: u64,
    bound: u64,
}

struct Link {
    ordinal: u64,
    conversation: ConversationId,
    // Only a terminal (new or cloned) node needs a store read for its seed.
    retained: Option<u64>,
    earlier: Option<Ancestor>,
}

struct Segment {
    access: SessionReadAccess,
    bound: u64,
    journal_through: u64,
}

fn open_store(
    access: &SessionReadAccess,
) -> Result<crate::durable::SqliteConversationStore, SessionError> {
    Ok(crate::durable::SqliteConversationStore::open_existing(
        access.conversation_id.clone(),
        &access.database_path,
    )
    .map_err(SessionError::Store)?
    .with_lifecycle(access.allocation.clone()))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, SessionError> + Send + 'static,
) -> Result<T, SessionError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| SessionError::Catalog {
            detail: error.to_string(),
        })?
}

impl Ancestor {
    async fn segment(
        &self,
        controller: &SessionController,
        retained: Option<u64>,
    ) -> Result<Option<Segment>, SessionError> {
        if retained
            .is_some_and(|seed| self.bound < seed || (self.bound == seed && self.journal == 0))
        {
            return Ok(None);
        }
        let access = controller
            .acquire_read(&self.session, Some(&self.node))
            .await?;
        let mut bound = self.bound;
        let mut journal_through = self.journal;
        let narrow = bound < self.retained;
        blocking(move || {
            let seed = match retained {
                Some(seed) => seed,
                None => open_store(&access)?
                    .lineage_seed_count()
                    .map_err(SessionError::Store)?,
            };
            if bound < seed {
                return Ok(None);
            }
            if narrow {
                let cut = open_store(&access)?
                    .observation_prefix_cut(bound)
                    .map_err(SessionError::Store)?;
                bound = cut.ledger_through;
                journal_through = journal_through.min(cut.read.journal);
            }
            Ok((bound > seed || journal_through > 0).then_some(Segment {
                access,
                bound,
                journal_through,
            }))
        })
        .await
    }
}

fn history_cut(native: &ObservationReadCut) -> CheckpointReadCut {
    CheckpointReadCut {
        canonical_foreground: None,
        collection_cuts: MetadataFragment::default(),
        conversation_id: native.read.conversation_id.clone(),
        activation_id: None,
        revision: 0,
        through: native.read.journal,
        source_cut: Some(native.clone()),
        domain_revisions: MetadataFragment::default(),
    }
}

/// Present a committed prefix cut to a client. The retained data frontiers
/// are historical; only the mutable-body epoch belongs to the native head and
/// is refreshed whenever the cut is validated for a read.
fn presented_prefix(native: &ObservationReadCut) -> ObservationReadCut {
    let mut cut = native.clone();
    cut.read.mutation_revision = 0;
    cut
}

fn presented_prefix_cut(native: &ObservationReadCut) -> CheckpointReadCut {
    let mut cut = history_cut(native);
    cut.source_cut = Some(presented_prefix(native));
    cut
}

fn invalid_cursor() -> SessionError {
    SessionError::Catalog {
        detail: "invalid lineage Trace cursor".into(),
    }
}

impl SessionController {
    // Each edge is immutable. A missing separately owned source ends the walk,
    // and no other node can ever answer for its publication ordinal.
    async fn trace_link(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        child: Option<&Ancestor>,
    ) -> Result<Option<Link>, SessionError> {
        let catalog = self.catalog.lock().await;
        let observed = match catalog.observe_node(id, node) {
            Ok(observed) => observed,
            Err(SessionError::UnknownSession { .. } | SessionError::UnknownNode { .. })
                if child.is_some() =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if child.is_some_and(|edge| observed.ordinal >= edge.child_ordinal) {
            return Err(SessionError::Catalog {
                detail: "Cycle or reversed publication order in Trace lineage".into(),
            });
        }
        let fork = matches!(observed.origin,
            crate::local_runtime::session::observation::SessionNodeOriginObservation::Fork { ref source_session, ref source_node, .. }
            if (source_session == id && observed.parent.as_ref() == Some(source_node)) || (source_session != id && observed.parent.is_none()));
        let earlier = if fork {
            let read = catalog.read_origin(id, node)?;
            Some(Ancestor {
                session: read.source_session,
                node: read.source_node,
                child_ordinal: observed.ordinal,
                retained: read.source_retained,
                journal: read.source_journal_through,
                bound: child.map_or(read.source_retained, |edge| {
                    edge.bound.min(read.source_retained)
                }),
            })
        } else {
            None
        };
        Ok(Some(Link {
            ordinal: observed.ordinal,
            conversation: observed.conversation_id,
            retained: earlier.as_ref().map(|edge| edge.retained),
            earlier,
        }))
    }

    async fn selected_link(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
    ) -> Result<Link, SessionError> {
        self.trace_link(id, node, None)
            .await?
            .ok_or_else(invalid_cursor)
    }

    async fn preceding_request(
        &self,
        mut earlier: Option<Ancestor>,
    ) -> Result<Option<Arc<LineageRequest>>, SessionError> {
        let mut continuous = true;
        while let Some(edge) = earlier {
            let Some(link) = self
                .trace_link(&edge.session, &edge.node, Some(&edge))
                .await?
            else {
                break;
            };
            earlier = link.earlier;
            let Some(segment) = edge.segment(self, link.retained).await? else {
                continue;
            };
            let (request, still_continuous) = blocking(move || {
                let store = open_store(&segment.access)?;
                let cut = store
                    .observation_fork_cut(segment.bound, segment.journal_through)
                    .map_err(SessionError::Store)?;
                let through = cut.read.journal;
                let activation_at = |journal| {
                    store
                        .projection_at_journal_cut(journal)
                        .map(|head| {
                            head.map_or_else(Default::default, |head| head.activation.activation)
                        })
                        .map_err(SessionError::Store)
                };
                let active = activation_at(through)?;
                let Some(header) = store
                    .lineage_previous_request(through)
                    .map_err(SessionError::Store)?
                else {
                    return Ok((None, continuous && active == activation_at(0)?));
                };
                let permission_mode = if let Some(id) = &header.request_id
                    && continuous
                {
                    let state = store
                        .load_request_permission_state(id)
                        .map_err(SessionError::Store)?;
                    (state.projection_activation == active).then_some(state.permission_mode)
                } else {
                    None
                };
                Ok((
                    Some(Arc::new(LineageRequest {
                        store: Arc::new(store),
                        header,
                        through,
                        permission_mode,
                    })),
                    continuous,
                ))
            })
            .await?;
            if request.is_some() {
                return Ok(request);
            }
            continuous = still_continuous;
        }
        Ok(None)
    }

    pub(crate) async fn lineage_request(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
    ) -> Option<Arc<LineageRequest>> {
        let request = async {
            let selected = self.selected_link(id, node).await?;
            self.preceding_request(selected.earlier).await
        };
        // Lineage evidence only enriches presentation; it never gates execution.
        request.await.unwrap_or_else(|error| {
            tracing::warn!(session = %id, node = %node, %error, "Lineage request unavailable");
            None
        })
    }

    // Seeking replays only catalog metadata. No allocations or databases for
    // skipped nodes survive the step; the same proof routes details and fields.
    async fn find_ancestor(
        &self,
        mut earlier: Option<Ancestor>,
        matches: impl Fn(&Link) -> bool,
    ) -> Result<Option<(Ancestor, Link)>, SessionError> {
        while let Some(edge) = earlier {
            let Some(link) = self
                .trace_link(&edge.session, &edge.node, Some(&edge))
                .await?
            else {
                break;
            };
            if matches(&link) {
                return Ok(Some((edge, link)));
            }
            earlier = link.earlier;
        }
        Ok(None)
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) async fn read_lineage_trace(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        before: Option<TraceCursor>,
        limit: usize,
        query: Option<String>,
    ) -> Result<(ConversationId, TracePage), SessionError> {
        let node = self.catalog.lock().await.lineage(id, node)?.0.id;
        let selected = self.selected_link(id, &node).await?;
        let read =
            move |projection: &TraceProjection<'_>, before: Option<&TraceCursor>| match &query {
                Some(query) => projection.search(query, before, limit),
                None => projection.page(before, limit),
            };
        let Some(first) = selected.earlier else {
            return self
                .read_trace(id, Some(&node), move |projection| {
                    read(&projection, before.as_ref())
                })
                .await;
        };
        let (ordinal, mut local) = before
            .as_ref()
            .map(|cursor| decode(&cursor.0))
            .transpose()?
            .unwrap_or_default();
        let access = self.acquire_read(id, Some(&node)).await?;
        let selected_position = ordinal == selected.ordinal;
        let read_selected = ordinal == 0 || (selected_position && local != 0);
        let before = if selected_position {
            Some(TraceCursor::at(local))
        } else {
            before
        };
        let previous = if read_selected {
            self.preceding_request(Some(first.clone())).await?
        } else {
            None
        };
        let local_read = read.clone();
        let (cut, page) = blocking(move || {
            let store = open_store(&access)?.with_lineage_request(previous);
            let projection = TraceProjection::new(&store).map_err(SessionError::Store)?;
            let cut = projection.history_cut().map_err(SessionError::Store)?;
            let page = read_selected
                .then(|| local_read(&projection, before.as_ref()))
                .transpose()
                .map_err(SessionError::Store)?;
            Ok((cut, page))
        })
        .await?;
        if let Some(mut page) = page
            && !page.records.is_empty()
        {
            // Keep native IDs for live detail ownership but order the selected
            // suffix after every ancestor in the composed history.
            for record in &mut page.records {
                record.position = composed(
                    selected.ordinal,
                    record.position.sequence().map_err(|_| invalid_cursor())?,
                );
            }
            let next = page
                .next_cursor
                .as_ref()
                .map(TraceCursor::sequence)
                .transpose()
                .map_err(|_| invalid_cursor())?
                .unwrap_or(0);
            page.next_cursor = Some(composed(selected.ordinal, next));
            crate::runtime_client::trace::ensure_page_bound(&page).map_err(SessionError::Store)?;
            return Ok((selected.conversation, page));
        }
        let mut earlier = if ordinal == 0 || selected_position {
            local = 0;
            Some(first)
        } else {
            let (edge, link) = self
                .find_ancestor(Some(first), |link| link.ordinal == ordinal)
                .await?
                .ok_or_else(invalid_cursor)?;
            if local == 0 { link.earlier } else { Some(edge) }
        };
        let mut empty = TracePage {
            read_cut: Some(cut.clone()),
            ..TracePage::default()
        };
        for _ in 0..LINKS_PER_PAGE {
            let Some(edge) = earlier else { break };
            let Some(link) = self
                .trace_link(&edge.session, &edge.node, Some(&edge))
                .await?
            else {
                empty.next_cursor = None;
                break;
            };
            earlier = link.earlier;
            empty.next_cursor = earlier.as_ref().map(|_| composed(link.ordinal, 0));
            let before = (local != 0).then(|| TraceCursor::at(local));
            local = 0;
            let Some(segment) = edge.segment(self, link.retained).await? else {
                continue;
            };
            let previous = self.preceding_request(earlier.clone()).await?;
            let read = read.clone();
            let (mut page, mut owner) = blocking(move || {
                let store = open_store(&segment.access)?.with_lineage_request(previous);
                let native = store
                    .observation_fork_cut(segment.bound, segment.journal_through)
                    .map_err(SessionError::Store)?;
                let projection =
                    TraceProjection::at_cut(&store, &native).map_err(SessionError::Store)?;
                let page = read(&projection, before.as_ref()).map_err(SessionError::Store)?;
                Ok((page, presented_prefix_cut(&native)))
            })
            .await?;
            if page.records.is_empty() {
                continue;
            }
            owner.conversation_id = selected.conversation.clone();
            page.read_cut = Some(cut);
            page.next_cursor = match page.next_cursor {
                Some(next) => Some(composed(
                    link.ordinal,
                    next.sequence().map_err(|_| invalid_cursor())?,
                )),
                None => empty.next_cursor,
            };
            for record in &mut page.records {
                record.position = composed(
                    link.ordinal,
                    record.position.sequence().map_err(|_| invalid_cursor())?,
                );
                record.id.clone_from(&record.position.0);
                page.record_cuts.insert(record.id.clone(), owner.clone());
            }
            crate::runtime_client::trace::ensure_page_bound(&page).map_err(SessionError::Store)?;
            return Ok((selected.conversation, page));
        }
        Ok((selected.conversation, empty))
    }

    pub(crate) fn read_at_lineage_prefix<T>(
        store: &SqliteConversationStore,
        cut: &CheckpointReadCut,
        read: impl Fn(&CheckpointReadCut) -> Result<T, RuntimeClientError>,
    ) -> Result<T, RuntimeClientError> {
        match read(cut) {
            Err(RuntimeClientError::ReadCutExpired) => {
                let source = cut
                    .source_cut
                    .as_ref()
                    .ok_or(RuntimeClientError::ReadCutExpired)?;
                let current = store
                    .observation_fork_cut(source.ledger_through, source.read.journal)
                    .map_err(RuntimeClientError::observation_store_error)?;
                if presented_prefix(source) != presented_prefix(&current) {
                    return Err(RuntimeClientError::ReadCutExpired);
                }
                read(&history_cut(&current))
            }
            result => result,
        }
    }

    /// A composed identity is valid only on the selected immutable fork chain.
    pub(crate) async fn read_lineage_trace_detail(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        record_id: &str,
    ) -> Result<
        Option<(
            ConversationId,
            Result<crate::runtime_client::checkpoint::CheckpointPage, RuntimeClientError>,
        )>,
        SessionError,
    > {
        let (ordinal, local) = decode(record_id)?;
        if ordinal == 0 {
            return Ok(None);
        }
        if local == 0 {
            return Err(invalid_cursor());
        }
        let node_id = self.catalog.lock().await.lineage(id, node)?.0.id;
        let selected = self.selected_link(id, &node_id).await?;
        let (edge, link) = self
            .find_ancestor(selected.earlier, |link| link.ordinal == ordinal)
            .await?
            .ok_or_else(invalid_cursor)?;
        let segment = edge
            .segment(self, link.retained)
            .await?
            .ok_or_else(invalid_cursor)?;
        let previous = self.preceding_request(link.earlier).await?;
        let self_conversation = selected.conversation;
        let page = blocking(move || {
            let store = open_store(&segment.access)?.with_lineage_request(previous);
            let native = store
                .observation_fork_cut(segment.bound, segment.journal_through)
                .map_err(SessionError::Store)?;
            Ok(Self::read_at_lineage_prefix(
                &store,
                &history_cut(&native),
                |cut| {
                    crate::runtime_client::trace_observation::history_detail(
                        &store,
                        cut,
                        &format!("trace:{local}"),
                    )
                },
            ))
        })
        .await?;
        let page = match page {
            Ok(mut page) => {
                // Present the selected node's conversation as the read owner;
                // the nested `source_cut` keeps the physical owning
                // conversation and immutable bounded data, while the mutable
                // epoch stays presentation-only.
                page.read_cut.conversation_id = self_conversation.clone();
                page.read_cut.source_cut = page.read_cut.source_cut.as_ref().map(presented_prefix);
                Ok(page)
            }
            Err(error) => Err(error),
        };
        Ok(Some((self_conversation, page)))
    }

    /// Resolve a historical read cut whose `source_cut` names a different
    /// conversation inside this Session's lineage to its owning segment.
    /// Returns the segment's `(session, node, physical prefix cut)`; `None`
    /// means the cut is not the exact committed prefix of a selected ancestor.
    /// # Errors
    /// Unknown identities and storage failures are explicit.
    pub(crate) async fn lineage_trace_source(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        source: &ObservationReadCut,
    ) -> Result<Option<(SessionId, SessionNodeId, ObservationReadCut)>, SessionError> {
        let node_id = {
            let catalog = self.catalog.lock().await;
            catalog.lineage(id, node)?.0.id
        };
        let selected = self.selected_link(id, &node_id).await?;
        let Some((edge, link)) = self
            .find_ancestor(selected.earlier, |link| {
                link.conversation == source.read.conversation_id
            })
            .await?
        else {
            return Ok(None);
        };
        let Some(segment) = edge.segment(self, link.retained).await? else {
            return Ok(None);
        };
        let requested = source.clone();
        blocking(move || {
            let store = open_store(&segment.access)?;
            let upper = store
                .observation_fork_cut(segment.bound, segment.journal_through)
                .map_err(SessionError::Store)?;
            Ok(
                (presented_prefix(&requested) == presented_prefix(&upper)).then_some((
                    edge.session,
                    edge.node,
                    upper,
                )),
            )
        })
        .await
    }
}
