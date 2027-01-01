//! Finite catalog observation. Immutable metadata remains in the native catalog;
//! byte reads slice the retained original string without cloning a whole Node.
use super::projection::validate_page_limit;
use super::{
    LineageSide, SessionCatalog, SessionError, SessionId, SessionNodeId, SessionNodeOrigin,
};
use base64::Engine as _;
use rustx_session::working_set::SurfaceRevision;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use {
    crate::runtime::identity::{ConversationId, MessageId},
    rustx_observation::content::CanonicalContentLocator,
};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionNodeObservation {
    pub ordinal: u64,
    pub id: SessionNodeId,
    pub parent: Option<SessionNodeId>,
    pub conversation_id: ConversationId,
    pub origin: SessionNodeOriginObservation,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionNodeOriginObservation {
    New,
    ProjectionFork {
        source_session: SessionId,
        source_node: SessionNodeId,
        source_surface_revision: SurfaceRevision,
    },
    Fork {
        source_session: SessionId,
        source_node: SessionNodeId,
        source_surface_revision: SurfaceRevision,
        source_message: Option<MessageId>,
        source_message_ref: Option<SessionNodeValueRef>,
        side: LineageSide,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionNodeValueRef {
    pub session_id: SessionId,
    pub node_id: SessionNodeId,
    pub ordinal: u64,
    pub field: SessionNodeValueField,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub readable_end: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionNodeValueField {
    OriginSourceMessage,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionNodeValueChunk {
    pub reference: SessionNodeValueRef,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub offset: u64,
    pub bytes_base64: String,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub readable_end: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub next_offset: Option<u64>,
}
/// One historical native Surface boundary, with a finite immutable canonical locator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionUserMessageBoundaryObservation {
    pub surface_revision: SurfaceRevision,
    pub locator: rustx_observation::content::CanonicalContentLocator,
    pub message: Option<rustx_transcript::message::types::UserMessageBlock>,
    pub block_count: u64,
    pub content: Vec<crate::observation::cut::ContentBinding>,
    pub collections: Vec<crate::observation::cut::CollectionFrontier>,
}

/// Exact coordinates of a human message in a particular Session node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionMessageVersion {
    pub node_id: SessionNodeId,
    pub conversation_id: ConversationId,
    /// Inline identity when it fits the native 256-byte locator budget.
    pub message_id: Option<MessageId>,
    pub surface_revision: SurfaceRevision,
    pub boundary: CanonicalContentLocator,
}

/// A version pager for a prompt present in the requested lineage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionMessageVersionFamily {
    pub current: SessionMessageVersion,
    pub current_index: usize,
    pub total: usize,
    pub previous: Option<SessionMessageVersion>,
    pub next: Option<SessionMessageVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionMessageVersionsPage {
    pub versions: Vec<SessionMessageVersionFamily>,
    pub next_offset: Option<usize>,
}

pub(crate) struct MessageVersionCut {
    pub(crate) source_node: SessionNodeId,
    pub(crate) source_position: u64,
    pub(crate) source_retained: u64,
    pub(crate) source_message: MessageId,
    pub(crate) side: LineageSide,
    pub(crate) ordinal: u64,
}

impl MessageVersionCut {
    pub(crate) fn retained_through(&self) -> u64 {
        self.source_retained
    }
}

impl SessionCatalog {
    pub(crate) fn message_version_cuts(
        &self,
        session_id: &SessionId,
    ) -> BTreeMap<SessionNodeId, MessageVersionCut> {
        self.document.sessions[session_id]
            .tree
            .nodes
            .values()
            .filter_map(|node| {
                let SessionNodeOrigin::Fork {
                    source_session,
                    source_node,
                    source_message,
                    source_locator: CanonicalContentLocator::ByLedgerPosition { position },
                    source_retained,
                    side,
                    ..
                } = &node.origin
                else {
                    return None;
                };
                (*position > 0
                    && source_session == session_id
                    && node.parent.as_ref() == Some(source_node))
                .then(|| {
                    (
                        node.id.clone(),
                        MessageVersionCut {
                            source_node: source_node.clone(),
                            source_position: *position,
                            source_retained: *source_retained,
                            source_message: source_message.clone(),
                            side: *side,
                            ordinal: node.ordinal,
                        },
                    )
                })
            })
            .collect()
    }

    pub(crate) fn observe_node(
        &self,
        session_id: &SessionId,
        node_id: &SessionNodeId,
    ) -> Result<SessionNodeObservation, SessionError> {
        let (node, _) = self.selected_lineage(session_id, Some(node_id))?;
        let origin = match &node.origin {
            SessionNodeOrigin::New => SessionNodeOriginObservation::New,
            SessionNodeOrigin::ProjectionFork {
                source_session,
                source_node,
                source_surface_revision,
            } => SessionNodeOriginObservation::ProjectionFork {
                source_session: source_session.clone(),
                source_node: source_node.clone(),
                source_surface_revision: *source_surface_revision,
            },
            SessionNodeOrigin::Fork {
                source_session,
                source_node,
                source_surface_revision,
                source_message,
                side,
                ..
            } => {
                let inline = source_message.as_str().len() <= 256;
                SessionNodeOriginObservation::Fork {
                    source_session: source_session.clone(),
                    source_node: source_node.clone(),
                    source_surface_revision: *source_surface_revision,
                    source_message: inline.then(|| source_message.clone()),
                    source_message_ref: (!inline).then(|| SessionNodeValueRef {
                        session_id: session_id.clone(),
                        node_id: node_id.clone(),
                        ordinal: node.ordinal,
                        field: SessionNodeValueField::OriginSourceMessage,
                        readable_end: source_message.as_str().len() as u64,
                    }),
                    side: *side,
                }
            }
        };
        Ok(SessionNodeObservation {
            ordinal: node.ordinal,
            id: node.id.clone(),
            parent: node.parent.clone(),
            conversation_id: node.conversation_id.clone(),
            origin,
        })
    }
    pub(crate) fn observe_tree(
        &self,
        session_id: &SessionId,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<SessionNodeObservation>, Option<usize>), SessionError> {
        validate_page_limit(limit, super::SESSION_TREE_PAGE_LIMIT)?;
        self.snapshot(session_id)?;
        let nodes = self.node_observation_index.get(session_id).ok_or_else(|| {
            SessionError::UnknownSession {
                session_id: session_id.clone(),
            }
        })?;
        let end = offset.saturating_add(limit).min(nodes.len());
        let result = nodes
            .get(offset..end)
            .unwrap_or_default()
            .iter()
            .map(|id| self.observe_node(session_id, id))
            .collect::<Result<Vec<_>, _>>()?;
        let next = (end < nodes.len()).then_some(end);
        Ok((result, next))
    }
    pub(crate) fn node_value_read(
        &self,
        reference: &SessionNodeValueRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<SessionNodeValueChunk, SessionError> {
        let invalid = || SessionError::Catalog {
            detail: "invalid immutable node value range".into(),
        };
        if max_bytes == 0
            || max_bytes > 65_536
            || offset > 9_007_199_254_740_991
            || reference.readable_end > 9_007_199_254_740_991
            || offset
                .checked_add(u64::from(max_bytes))
                .is_none_or(|end| end > 9_007_199_254_740_991)
        {
            return Err(invalid());
        }
        let (node, _) = self.selected_lineage(&reference.session_id, Some(&reference.node_id))?;
        let SessionNodeOrigin::Fork { source_message, .. } = &node.origin else {
            return Err(invalid());
        };
        let bytes = source_message.as_str().as_bytes();
        if reference.ordinal != node.ordinal
            || reference.readable_end != bytes.len() as u64
            || offset > reference.readable_end
        {
            return Err(invalid());
        }
        let start = usize::try_from(offset).map_err(|_| invalid())?;
        let end = start.saturating_add(max_bytes as usize).min(bytes.len());
        Ok(SessionNodeValueChunk {
            reference: reference.clone(),
            offset,
            bytes_base64: base64::engine::general_purpose::STANDARD.encode(&bytes[start..end]),
            readable_end: reference.readable_end,
            next_offset: (end < bytes.len()).then_some(end as u64),
        })
    }
}

pub(super) fn node_index(
    document: &super::CatalogDocument,
) -> std::collections::BTreeMap<SessionId, Vec<SessionNodeId>> {
    document
        .sessions
        .iter()
        .map(|(id, session)| {
            let mut nodes: Vec<_> = session.tree.nodes.values().collect();
            nodes.sort_by_key(|node| node.ordinal);
            (
                id.clone(),
                nodes.into_iter().map(|node| node.id.clone()).collect(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn trace_crosses_256_empty_forks_and_routes_the_original_detail_and_cut() {
        use crate::local_runtime::session_controller::SessionController;
        use crate::runtime::identity::{AttemptId, EventId};
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use rustx_session::Session;
        let (root, catalog, _) = super::super::tests::open_catalog();
        let id = catalog.document.sessions.keys().next().unwrap().clone();
        let (source, settings) = catalog.lineage(&id, None).unwrap();
        drop(catalog);
        let controller = SessionController::open(root.path()).unwrap();
        let selected = controller.create_session(settings).await.unwrap().session;
        let access = controller.acquire_session(&id, None).await.unwrap();
        let store = Session::open(source.conversation_id.clone(), &access.database_path).unwrap();
        let attempt = AttemptId::new("ancestor");
        store
            .append_fixture_event(RuntimeEventEnvelope {
                event_id: EventId::new("ancestor-start"),
                sequence: 0,
                conversation_id: source.conversation_id.clone(),
                attempt_id: Some(attempt.clone()),
                turn_id: None,
                tool_occurrence: None,
                observation: None,
                timestamp: chrono::Utc::now(),
                event: RuntimeEvent::AttemptStarted {
                    attempt_id: attempt,
                },
            })
            .unwrap();
        drop(store);
        drop(access);
        let mut catalog = controller.catalog.lock().await;
        let session = catalog.document.sessions.get_mut(&selected.id).unwrap();
        let mut child = session.tree.nodes[&selected.active_node].clone();
        let mut parent = source.id.clone();
        for ordinal in 2..=258 {
            let mut node = child.clone();
            if ordinal < 258 {
                node.id = SessionNodeId::generate();
                node.conversation_id = ConversationId::generate();
            }
            node.ordinal = ordinal;
            node.parent = (ordinal > 2).then(|| parent.clone());
            node.origin = SessionNodeOrigin::Fork {
                source_session: if ordinal == 2 {
                    id.clone()
                } else {
                    selected.id.clone()
                },
                source_node: parent,
                source_retained: 0,
                source_journal_through: u64::from(ordinal == 2),
                source_locator: CanonicalContentLocator::ByLedgerPosition { position: 1 },
                source_surface_revision: SurfaceRevision::INITIAL,
                source_message: MessageId::new("boundary"),
                side: LineageSide::Before,
            };
            parent = node.id.clone();
            session.tree.nodes.insert(node.id.clone(), node);
        }
        drop(catalog);
        let (_, first) = controller
            .read_lineage_trace(&selected.id, None, None, 1, None)
            .await
            .unwrap();
        assert_eq!(first.records.len(), 0);
        let cursor = first.next_cursor.expect("continue across the empty window");
        let (_, page) = controller
            .read_lineage_trace(&selected.id, None, Some(cursor), 1, None)
            .await
            .unwrap();
        assert_eq!(page.records.len(), 1);
        assert!(page.next_cursor.is_none());
        let record = &page.records[0];
        let (_, detail) = controller
            .read_lineage_trace_detail(&selected.id, None, &record.id)
            .await
            .unwrap()
            .unwrap();
        let cut = detail.unwrap().read_cut;
        assert_eq!(cut, page.record_cuts[&record.id]);
        let (owner, node, _) = controller
            .lineage_trace_source(&selected.id, None, cut.source_cut.as_ref().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((owner, node), (id, source.id));
        child.parent = Some(child.id.clone());
        let mut catalog = controller.catalog.lock().await;
        let node = catalog
            .document
            .sessions
            .get_mut(&selected.id)
            .unwrap()
            .tree
            .nodes
            .get_mut(&child.id)
            .unwrap();
        node.parent = child.parent;
        let SessionNodeOrigin::Fork { source_node, .. } = &mut node.origin else {
            unreachable!()
        };
        *source_node = child.id;
        drop(catalog);
        assert!(
            matches!(controller.read_lineage_trace(&selected.id, None, None, 1, None).await,
            Err(SessionError::Catalog { detail }) if detail.contains("Cycle"))
        );
    }

    #[tokio::test]
    async fn exact_tool_location_crosses_more_than_one_page_of_empty_forks() {
        use crate::local_runtime::session_controller::{SessionController, TraceFilter};
        use crate::session_view::trace::{TRACE_PAGE_LIMIT, TraceToolLocator};
        use rustx_session::Session;

        let (root, catalog, _) = super::super::tests::open_catalog();
        let id = catalog.document.sessions.keys().next().unwrap().clone();
        let (source, _) = catalog.lineage(&id, None).unwrap();
        drop(catalog);
        let controller = SessionController::open(root.path()).unwrap();
        let access = controller.acquire_session(&id, None).await.unwrap();
        let store = Session::open(source.conversation_id.clone(), &access.database_path).unwrap();
        rustx_session::sqlite::append_completed_turns(&store, 0, 2, true);
        let messages = store.load_canonical().unwrap();
        let revision = store.load_head().unwrap().revision;
        drop((store, access));
        let selected = controller
            .fork_session(uuid::Uuid::new_v4(), &id, None, revision, messages[4].id())
            .await
            .unwrap()
            .session;
        let mut catalog = controller.catalog.lock().await;
        let session = catalog.document.sessions.get_mut(&selected.id).unwrap();
        let child = session.tree.nodes[&selected.active_node].clone();
        let mut parent = source.id.clone();
        for ordinal in 2..=258 {
            let mut node = child.clone();
            if ordinal < 258 {
                node.id = SessionNodeId::generate();
                node.conversation_id = ConversationId::generate();
            }
            node.ordinal = ordinal;
            if ordinal > 2 {
                node.parent = Some(parent.clone());
                let SessionNodeOrigin::Fork {
                    source_session,
                    source_node,
                    source_journal_through,
                    ..
                } = &mut node.origin
                else {
                    unreachable!()
                };
                source_session.clone_from(&selected.id);
                *source_node = parent;
                *source_journal_through = 0;
            }
            parent = node.id.clone();
            session.tree.nodes.insert(node.id.clone(), node);
        }
        drop(catalog);

        let locator = TraceToolLocator {
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: CanonicalContentLocator::ByLedgerPosition { position: 2 },
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            },
            call_id: None,
            tool_id: None,
        };
        let (_, page) = controller
            .read_lineage_trace(
                &selected.id,
                None,
                None,
                TRACE_PAGE_LIMIT,
                Some(TraceFilter::Tool(locator)),
            )
            .await
            .unwrap();
        let tool = page.records.last().expect("original execution");
        assert!(tool.tool.is_some());
        let cut = &page.record_cuts[&tool.id];
        assert_eq!(cut.conversation_id, selected.active_conversation_id);
        assert_eq!(
            cut.source_cut.as_ref().unwrap().read.conversation_id,
            source.conversation_id
        );
    }

    #[test]
    fn t13_t15_catalog_node_headers_and_immutable_range_reads_are_bounded() {
        use rustx_observation::content::CanonicalContentLocator;
        let (root, catalog, _) = super::super::tests::open_catalog();
        let session_id = catalog.document.sessions.keys().next().unwrap().clone();
        let source_node = catalog.document.sessions[&session_id]
            .tree
            .active_node
            .clone();
        let mut next = catalog.document.clone();
        let original = "é\\\"".repeat(300_000);
        let session = next.sessions.get_mut(&session_id).unwrap();
        for index in 0_u64..65 {
            let ordinal = next.next_node_ordinal;
            next.next_node_ordinal += 1;
            let suffix = format!("00000000-0000-7000-8000-{:012x}", 1000 + index);
            let id = SessionNodeId::new(format!("node_{suffix}"));
            let conversation_id = ConversationId::new(format!("conv_{suffix}"));
            session.tree.nodes.insert(
                id.clone(),
                super::super::SessionNode {
                    start_hooks: false,
                    name: None,
                    archived: false,
                    dynamic_tools: Vec::new(),
                    ordinal,
                    id,
                    parent: Some(source_node.clone()),
                    conversation_id,
                    origin: SessionNodeOrigin::Fork {
                        source_journal_through: 0,
                        source_retained: index,
                        source_session: session_id.clone(),
                        source_node: source_node.clone(),
                        source_surface_revision: SurfaceRevision::INITIAL,
                        source_message: MessageId::new(if index == 0 {
                            original.clone()
                        } else {
                            "x".repeat(70_000)
                        }),
                        source_locator: CanonicalContentLocator::ByLedgerPosition {
                            position: index + 1,
                        },
                        side: LineageSide::Before,
                    },
                },
            );
        }
        session.tree.revision += 1;
        session
            .install_tree(&catalog.database_path(&session_id))
            .unwrap();
        drop(catalog);
        let catalog = SessionCatalog::open_existing(root.path()).unwrap().unwrap();
        std::fs::rename(&catalog.path, catalog.path.with_extension("parked")).unwrap();
        assert_catalog_pages(&catalog, &session_id);
        let node_id = SessionNodeId::new("node_00000000-0000-7000-8000-0000000003e8");
        let node = catalog.observe_node(&session_id, &node_id).unwrap();
        let SessionNodeOriginObservation::Fork {
            source_message_ref: Some(reference),
            ..
        } = node.origin
        else {
            panic!("finite source locator")
        };
        let (mut offset, mut bytes) = (0, Vec::new());
        loop {
            let chunk = catalog.node_value_read(&reference, offset, 65_535).unwrap();
            let value = base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap();
            assert!(value.len() <= 65_535);
            assert_ne!(value, [] as [u8; 0]);
            bytes.extend(value);
            let Some(next) = chunk.next_offset else { break };
            assert!(next > offset);
            offset = next;
        }
        assert_eq!(bytes, original.as_bytes());
        let mut forged = reference.clone();
        forged.ordinal += 1;
        assert!(catalog.node_value_read(&forged, 0, 1).is_err());
        forged = reference.clone();
        forged.readable_end += 1;
        assert!(catalog.node_value_read(&forged, 0, 1).is_err());
        assert!(
            catalog
                .node_value_read(&reference, reference.readable_end + 1, 1)
                .is_err()
        );
    }

    fn assert_catalog_pages(catalog: &SessionCatalog, session_id: &SessionId) {
        let (mut offset, mut count) = (0, 0);
        loop {
            let (nodes, next) = catalog.observe_tree(session_id, offset, 32).unwrap();
            assert!(nodes.len() <= 32);
            assert!(serde_json::to_vec(&nodes).unwrap().len() < 65_536);
            assert!(nodes.iter().all(|node| !matches!(
                &node.origin,
                SessionNodeOriginObservation::Fork {
                    source_message: Some(_),
                    ..
                }
            )));
            count += nodes.len();
            let Some(next) = next else { break };
            assert!(next > offset);
            offset = next;
        }
        assert_eq!(count, 66);
    }
}
