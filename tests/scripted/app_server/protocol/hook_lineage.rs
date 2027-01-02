use super::*;
use crate::local_runtime::session::{ForkPoint, ForkSource};
use crate::local_runtime::session::{LineageSide, SessionSnapshot};
use crate::local_runtime::session_controller::SessionController;
use crate::observation::trace::{TraceFieldKind, TraceFieldSource, TraceKind};
use base64::Engine as _;
use rustx_session::Session;
use rustx_session::hooks::{
    FrozenHook, HookClaimResult, HookInputAction, HookOccurrence, HookSubmission,
};
use rustx_transcript::hooks::{HookDecision, HookDisposition, HookOutcome, HookPhase};

fn rejection(store: &Session, label: &str) {
    let plan = HookOccurrence {
        key: format!("app-server:{label}"),
        phase: HookPhase::UserPromptSubmit,
        attempt_id: None,
        turn_id: None,
        phase_budget_seconds: rustx_execution_protocol::Seconds::from_millis(60_000),
        rules: vec![FrozenHook {
            document: None,
            document_revision: None,
            ledger_anchor: None,
            scoped_rule_id: format!("user:{label}"),
            source_revision: "r1".into(),
            authored_rule: serde_json::json!({}),
            target: serde_json::json!({}),
            deadline_seconds: rustx_execution_protocol::Seconds::from_millis(60_000),
            tool_call_id: None,
            input: serde_json::json!({"label":label,"padding":"x".repeat(16_384)}),
        }],
    };
    let now = chrono::Utc::now();
    store
        .reserve_hook_submission(
            &plan,
            &HookSubmission {
                correlation: plan.key.clone(),
                action: HookInputAction::Queue,
                content: input(label),
            },
            now,
        )
        .unwrap();
    let HookClaimResult::Claimed(claim) = store
        .claim_hook_run(&plan.key, 0, "fixture", now, 0)
        .unwrap()
    else {
        panic!("new gate")
    };
    store
        .record_hook_result(
            &claim.fence,
            &HookOutcome::Returned {
                reply: HookDecision::Deny {
                    reason: label.into(),
                },
            },
            1,
        )
        .unwrap();
    store
        .record_submission_decision(
            &plan.key,
            Some(label),
            &[(claim.fence, HookDisposition::Denied)],
        )
        .unwrap();
}

async fn after_tail(
    controller: &SessionController,
    session: &SessionSnapshot,
    store: &Session,
    tree: bool,
) -> SessionSnapshot {
    let messages = store.load_canonical().unwrap();
    let tail = rustx_session::working_set::message_id_of(messages.last().unwrap());
    let revision = store.message_append_revision(&tail).unwrap().unwrap();
    let boundary =
        rustx_observation::content::CanonicalContentLocator::ByMessageId { message_id: tail };
    if tree {
        controller
            .branch_at(
                &session.id,
                &session.active_node,
                revision,
                &boundary,
                LineageSide::After,
            )
            .await
    } else {
        controller
            .fork(
                uuid::Uuid::new_v4(),
                ForkSource {
                    session_id: session.id.clone(),
                    node_id: Some(session.active_node.clone()),
                    point: ForkPoint::Message {
                        numbered_title: false,
                        revision,
                        boundary,
                        side: LineageSide::After,
                    },
                },
            )
            .await
    }
    .unwrap()
    .session
}

async fn inspect(
    connection: &AppServerConnection,
    session: &SessionSnapshot,
) -> std::collections::BTreeSet<String> {
    let mut labels = std::collections::BTreeSet::new();
    let mut before = None;
    loop {
        let MethodResult::SessionTraceHistory { page, .. } = call(
            connection,
            5441,
            Method::SessionTraceHistory {
                session_id: session.id.clone(),
                node_id: Some(session.active_node.clone()),
                before,
                limit: 16,
            },
        )
        .await
        else {
            panic!("trace history")
        };
        for record in page.records.iter().filter(|r| r.kind == TraceKind::Hook) {
            let MethodResult::SessionTraceHistoryDetail { page: detail, .. } = call(
                connection,
                5442,
                Method::SessionTraceHistoryDetail {
                    session_id: session.id.clone(),
                    node_id: Some(session.active_node.clone()),
                    record_id: record.id.clone(),
                },
            )
            .await
            else {
                panic!("hook detail")
            };
            assert_eq!(detail.read_cut, page.record_cuts[&record.id]);
            let (domain, item_offset, path) = record
                .fields
                .iter()
                .find_map(|field| match field {
                    TraceFieldSource::Value {
                        field: TraceFieldKind::HookInput,
                        domain,
                        item_offset,
                        path,
                        ..
                    } => Some((domain.clone(), *item_offset, path.clone())),
                    _ => None,
                })
                .expect("input read authority");
            let MethodResult::CheckpointValueChunk { chunk } = call(
                connection,
                5443,
                Method::SessionTraceValueRead {
                    session_id: session.id.clone(),
                    node_id: Some(session.active_node.clone()),
                    cut: detail.read_cut,
                    domain,
                    item_offset,
                    path,
                    offset: 0,
                    max_bytes: 256,
                },
            )
            .await
            else {
                panic!("deferred hook field")
            };
            assert!(chunk.next_offset.is_some());
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap();
            let prefix = String::from_utf8(bytes).unwrap();
            let label = prefix
                .strip_prefix("{\"label\":\"")
                .unwrap()
                .split_once('"')
                .unwrap()
                .0;
            assert!(labels.insert(label.to_owned()));
        }
        before = page.next_cursor;
        if before.is_none() {
            break;
        }
    }
    labels
}

pub(super) async fn same_head_and_intermediate_cuts(
    controller: &SessionController,
    connection: &AppServerConnection,
    root: &SessionSnapshot,
    store: &Session,
) {
    rejection(store, "root-before");
    let early = after_tail(controller, root, store, true).await;
    rejection(store, "root-after");
    let late = after_tail(controller, root, store, false).await;
    let access = controller
        .acquire_session(&early.id, Some(&early.active_node))
        .await
        .unwrap();
    let intermediate =
        Session::open(early.active_conversation_id.clone(), &access.database_path).unwrap();
    rejection(&intermediate, "intermediate");
    let descendant = after_tail(controller, &early, &intermediate, false).await;
    drop(access);
    drop(intermediate);
    assert_eq!(
        inspect(connection, &late).await,
        ["root-before".to_string(), "root-after".to_string()].into()
    );
    assert_eq!(
        inspect(connection, &descendant).await,
        ["root-before".to_string(), "intermediate".to_string()].into()
    );
}
