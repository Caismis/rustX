use crate::app_server::protocol::{
    ErrorData, MessageSearchHighlight, MessageSearchHit, RpcError, SessionSearchMessagesParams,
    SessionSearchMessagesResult,
};
use crate::app_server::rpc_error::{domain, rpc_error};
use crate::local_runtime::search::{
    ConversationSearchIndex, CrossSessionSearchScope, IndexRevision, LineageVisibility,
    QueryPolicy, RankingMode, SearchError, SearchExcerpt, SearchHit, SearchQueryRequest,
    SearchScope,
};
use crate::local_runtime::session::CatalogLiveIndex;
use crate::runtime::recall_cursor::{decode_cursor, encode_cursor};

#[derive(serde::Serialize, serde::Deserialize)]
struct Cursor {
    binding: String,
    revision: IndexRevision,
    offset: usize,
}

fn stale() -> RpcError {
    rpc_error(-32602, "stale search cursor", None)
}

fn failed() -> RpcError {
    domain(ErrorData::OperationFailed)
}

fn highlights(excerpt: &SearchExcerpt) -> Vec<MessageSearchHighlight> {
    let utf16 = |byte| excerpt.text[..byte].encode_utf16().count();
    excerpt
        .highlights
        .iter()
        .map(|span| MessageSearchHighlight {
            start: utf16(span.start),
            end: utf16(span.end),
        })
        .collect()
}

pub(super) fn search(
    index: &ConversationSearchIndex,
    params: SessionSearchMessagesParams,
) -> Result<SessionSearchMessagesResult, RpcError> {
    let query = params.query.trim();
    let limit = params.limit.unwrap_or(20);
    if !(1..=256).contains(&query.chars().count()) || !(1..=32).contains(&limit) {
        return Err(rpc_error(
            -32602,
            "expected 1–256 query characters and limit 1–32",
            None,
        ));
    }
    let indexing_before_search = index.indexing();
    let catalog = index.live_catalog_snapshot();
    let mut sessions = Vec::new();
    let mut sources = Vec::new();
    let mut cursor_binding = blake3::Hasher::new();
    cursor_binding.update(b"session/searchMessages/strict-bm25/v1");
    cursor_binding.update(&[u8::from(params.include_tools)]);
    cursor_binding.update(query.as_bytes());
    for id in catalog.ordered_live_session_ids() {
        if index.is_session_fenced(id) {
            continue;
        }
        let Some((active, _, nodes)) = catalog.session_active_lineage_info(id) else {
            continue;
        };
        let (_, _, generation) = catalog.search_metadata(id).ok_or_else(stale)?;
        cursor_binding
            .update(&serde_json::to_vec(&(id, active, generation, nodes)).map_err(|_| failed())?);
        sessions.push(id.clone());
        sources.extend(nodes.keys().cloned().map(|cid| (id.clone(), cid)));
    }
    let binding = cursor_binding.finalize().to_hex().to_string();
    let mut offset = 0;
    let mut expected_revision = None;
    if let Some(token) = params.cursor {
        let cursor: Cursor =
            decode_cursor(&token, "session/searchMessages").map_err(|_| stale())?;
        if cursor.binding != binding {
            return Err(stale());
        }
        offset = cursor.offset;
        expected_revision = Some(cursor.revision);
    }
    let page = index
        .search(SearchQueryRequest {
            query: query.to_owned(),
            policy: QueryPolicy::Strict,
            ranking: RankingMode::StrictBm25,
            scope: SearchScope::Sessions(CrossSessionSearchScope {
                authorized_sessions: sessions,
                navigable_sources: Some(sources),
                include_tools: params.include_tools,
                roles: None,
                since_ms: None,
                until_ms: None,
            }),
            offset,
            limit,
            expected_revision,
            include_month_buckets: false,
        })
        .map_err(|err| match err {
            SearchError::StaleRevision { .. } => stale(),
            SearchError::Unavailable(_) if offset > 0 => stale(),
            SearchError::InvalidQuery(_) | SearchError::QueryTooLarge { .. } => {
                rpc_error(-32602, "invalid search query", None)
            }
            _ => failed(),
        })?;
    let hits = page
        .hits
        .into_iter()
        .map(|hit| project_hit(index, &catalog, hit))
        .collect::<Result<Vec<_>, _>>()?;
    let next_cursor = page
        .has_more
        .then(|| {
            encode_cursor(&Cursor {
                binding,
                offset: offset + hits.len(),
                revision: page.revision,
            })
        })
        .transpose()
        .map_err(|_| failed())?;
    Ok(SessionSearchMessagesResult {
        hits,
        next_cursor,
        indexing: indexing_before_search || index.indexing(),
    })
}

fn project_hit(
    index: &ConversationSearchIndex,
    catalog: &CatalogLiveIndex,
    hit: SearchHit,
) -> Result<MessageSearchHit, RpcError> {
    let target = index
        .resolve_source_hit(&hit.session_id, &hit.source_conversation_id, hit.entry_id)
        .map_err(|_| failed())?
        .ok_or_else(stale)?;
    let (node_id, conversation_id) = match target.visibility {
        LineageVisibility::ActiveLocal {
            node_id,
            conversation_id,
        }
        | LineageVisibility::ActiveInherited {
            active_node_id: node_id,
            active_conversation_id: conversation_id,
            ..
        }
        | LineageVisibility::InactiveBranch {
            source_node_id: Some(node_id),
            source_conversation_id: conversation_id,
        } => (node_id, conversation_id),
        LineageVisibility::InactiveBranch {
            source_node_id: None,
            ..
        } => return Err(stale()),
    };
    let current = index.live_catalog_snapshot();
    let (title, workspace, generation) =
        current.search_metadata(&hit.session_id).ok_or_else(stale)?;
    if !index.is_session_live(&hit.session_id)
        || catalog
            .search_metadata(&hit.session_id)
            .map(|(_, _, generation)| generation)
            != Some(generation)
    {
        return Err(stale());
    }
    Ok(MessageSearchHit {
        session_id: hit.session_id,
        source_conversation_id: hit.source_conversation_id,
        message_id: hit.message_id,
        ordinal: hit.message_ordinal,
        node_id,
        conversation_id,
        anchor_message_id: hit.anchor_message_id,
        tool_occurrence: hit.tool_occurrence.map(|t| t.block_index.get()),
        role: hit.role,
        timestamp: hit.committed_at_ms,
        title: title.into(),
        workspace: workspace.into(),
        highlights: highlights(&hit.excerpt),
        snippet: hit.excerpt.text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_runtime::search::{
        BackfillBatchConfig,
        sync_tests::{append_to, branch_before_position, settings, user_msg},
    };
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    use crate::local_runtime::session_controller::SessionController;
    use rustx_durable::conversation_store_opens_on_this_thread;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn message_search_keeps_tool_result_identity_and_exact_owner_block() {
        let root = tempfile::tempdir().unwrap();
        let sessions = SessionController::open(root.path()).unwrap();
        let session = sessions
            .create_session(settings(root.path()))
            .await
            .unwrap()
            .session;
        crate::local_runtime::search::sync_tests::append_tool_failure(&sessions, &session).await;
        let index = sessions.search_index();
        index
            .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
            .unwrap();
        let params: SessionSearchMessagesParams =
            serde_json::from_str(r#"{"query":"toolmarker"}"#).unwrap();
        assert_eq!(search(&index, params.clone()).unwrap().hits, []);
        let page = search(
            &index,
            SessionSearchMessagesParams {
                include_tools: true,
                ..params
            },
        )
        .unwrap();
        assert_eq!(page.hits.len(), 1);
        let hit = &page.hits[0];
        assert_eq!(hit.message_id.as_str(), "result");
        assert_eq!(hit.anchor_message_id.as_str(), "owner");
        assert_eq!(hit.tool_occurrence, Some(1));
    }

    #[tokio::test]
    async fn persisted_message_search_refreshes_visibility_and_rejects_stale_pages() {
        let root = tempfile::tempdir().unwrap();
        let sessions = SessionController::open(root.path()).unwrap();
        let session = sessions
            .create_session(settings(root.path()))
            .await
            .unwrap()
            .session;
        let index = sessions.search_index();
        let request = |query: &str, limit, cursor| {
            search(
                &index,
                SessionSearchMessagesParams {
                    query: query.to_owned(),
                    limit,
                    include_tools: false,
                    cursor,
                },
            )
        };
        let update = || {
            index
                .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
                .unwrap()
        };
        assert!(request("needle", None, None).unwrap().indexing);
        for (id, text) in [("first", "😀中文 needle"), ("suffix", "later needle")] {
            append_to(&sessions, &session, user_msg(id, text)).await;
        }
        update();
        let first = || {
            request(" needle ", Some(1), None)
                .unwrap()
                .next_cursor
                .unwrap()
        };
        let cursor = first();
        assert_eq!(
            request("other", None, Some(cursor.clone()))
                .unwrap_err()
                .message,
            "stale search cursor"
        );
        assert!(request("needle", None, Some(format!("{cursor}a"))).is_err());
        assert_eq!(
            request("needle", None, Some(cursor.clone()))
                .unwrap()
                .hits
                .len(),
            1
        );
        let branch = branch_before_position(&sessions, &session, 2).await;
        assert!(request("needle", None, Some(cursor)).is_err());
        let cursor = first();
        append_to(&sessions, &branch, user_msg("third", "more needle")).await;
        update();
        assert!(request("needle", None, Some(cursor)).is_err());
        sessions
            .rename_session(&session.id, "Renamed")
            .await
            .unwrap();
        let before = conversation_store_opens_on_this_thread();
        let page = request("needle", None, None).unwrap();
        assert!(!page.indexing);
        assert_eq!(page.hits.len(), 3);
        for hit in &page.hits {
            assert_eq!(hit.title, "Renamed");
            let expected = if hit.message_id.as_str() == "suffix" {
                &session
            } else {
                &branch
            };
            assert_eq!(hit.node_id, expected.active_node);
            assert_eq!(hit.conversation_id, expected.active_conversation_id);
        }
        let cjk = request("中文", None, None).unwrap().hits.remove(0);
        assert_eq!(cjk.source_conversation_id, session.active_conversation_id);
        assert_eq!(
            cjk.highlights,
            vec![MessageSearchHighlight { start: 2, end: 4 }]
        );
        assert_eq!(conversation_store_opens_on_this_thread(), before);
        assert_eq!(request("needle absent", None, None).unwrap().hits, []);
        let SessionDeleteResult::Preview { preview } = sessions.delete_preview(&session.id).await
        else {
            panic!()
        };
        sessions
            .delete_session(&session.id, &preview.target_revision)
            .await
            .unwrap();
        assert_eq!(request("needle", None, None).unwrap().hits, []);
    }
}
