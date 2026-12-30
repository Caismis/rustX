use super::{
    child,
    harness::{CONVERSATION, LIVENESS, Lab},
};
use crate::boundary_suites::common::{FixtureServer, HeaderGate, sse_fixture};
use crate::events::types::{AgentActivationAdmissionPhase, RuntimeEvent, SubagentTerminalState};
use crate::runtime::identity::{ConversationId, SubagentId};

async fn start_provider_across_restarts(
    lab: &Lab,
    gate: Option<std::sync::Arc<HeaderGate>>,
) -> FixtureServer {
    let provider = FixtureServer::start(move |_, _| {
        let reply = sse_fixture("openai_chat", "subagent_child_answer.sse");
        match &gate {
            Some(gate) => reply.with_header_gate(gate.clone()),
            None => reply,
        }
    })
    .await;
    let config = lab.root().join("rustx.toml");
    let mut document: serde_json::Value =
        crate::toml_authoring::parse(&std::fs::read(&config).unwrap()).unwrap();
    document["providers"]["fixture"]["base_url"] = serde_json::json!(provider.url("/v1"));
    crate::launch_fixture::write_document(&config, &toml::to_string_pretty(&document).unwrap());
    provider
}

async fn assert_session_deletion_completes(lab: &Lab) {
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    let mut catalog = lab.catalog();
    let session =
        crate::runtime::identity::SessionId::new("ses_0199c989-03a0-7000-8000-000000000001");
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&session) else {
        panic!("proven physical settlement must permit ordinary Session deletion");
    };
    let work = catalog
        .commit_delete(&session, &preview.target_revision)
        .unwrap()
        .unwrap();
    let record = work.record.clone();
    let cleanup = work.settle().await;
    let outcome = catalog.finish_delete(&record, cleanup);
    assert!(
        matches!(outcome, SessionDeleteResult::Deleted { session_id } if session_id == session)
    );
    assert!(!lab.database().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn clean_native_settlement_survives_parent_death_before_terminal_commit() {
    let lab = Lab::new();
    let provider = start_provider_across_restarts(&lab, None).await;
    let mut parent = lab.spawn(
        child::REAL_SUBAGENT_SETTLED,
        Some("after:subagent_physical_settlement"),
    );
    parent.wait_reached("after:subagent_physical_settlement");
    parent.sigkill();
    let durable = lab.durable();
    let owned = durable
        .journal()
        .into_iter()
        .find_map(|e| match e.event {
            RuntimeEvent::SubagentOwnershipCommitted {
                subagent_id,
                child_agent_id,
                child_conversation_id,
                ..
            } => Some((subagent_id, child_agent_id, child_conversation_id)),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        durable.count_events(|e| matches!(e, RuntimeEvent::SubagentTerminalPublished { .. })),
        0
    );
    let mut reopened = lab.spawn(child::REOPEN_SUBAGENT_SETTLEMENT, None);
    let identity = reopened.wait_note_prefixed("physical-agent:");
    assert_eq!(
        identity,
        format!("physical-agent:{}:{}:{}", owned.1, owned.2, owned.0)
    );
    reopened.wait_note("physical-reopened:idle:shutdown-ok");
    reopened.sigkill();
    assert_eq!(durable.count_events(|e| matches!(e, RuntimeEvent::SubagentTerminalPublished { subagent_id, state: SubagentTerminalState::Interrupted, physical_settlement_proven: false, .. } if *subagent_id == owned.0)), 1);
    assert_eq!(durable.count_events(|e| matches!(e, RuntimeEvent::SubagentPhysicalSettlementProven { subagent_id, .. } if *subagent_id == owned.0)), 1);
    assert_eq!(
        durable.count_events(|e| matches!(
            e,
            RuntimeEvent::SubagentTerminalPublished {
                state: SubagentTerminalState::Succeeded,
                ..
            }
        )),
        0,
        "physical proof cannot fabricate the unpublished logical answer"
    );
    let report = crate::durable::subagent_facts::terminal_message_id(&owned.0);
    assert_eq!(
        durable
            .canonical()
            .iter()
            .filter(|message| message.id() == &report)
            .count(),
        1
    );
    let before = durable.journal().len();
    let mut twice = lab.spawn(child::REOPEN_SUBAGENT_SETTLEMENT, None);
    twice.wait_note("physical-reopened:idle:shutdown-ok");
    twice.sigkill();
    let after = durable.journal();
    assert_eq!(
        after.len(),
        before,
        "unexpected replay: {:?}",
        &after[before..]
    );
    drop(durable);
    assert_eq!(provider.attempt_count(), 1);
    assert_session_deletion_completes(&lab).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn clean_native_settlement_survives_abandoned_parent_terminal_publication() {
    let lab = Lab::new();
    let answer_gate = HeaderGate::new();
    let provider = start_provider_across_restarts(&lab, Some(answer_gate.clone())).await;
    let mut parent = lab.spawn(child::REAL_SUBAGENT_PUBLICATION_FAILURE, None);
    parent.wait_note("physical-publication-pending");
    tokio::time::timeout(LIVENESS, answer_gate.wait_entered())
        .await
        .expect("child provider request");
    let database = rusqlite::Connection::open(lab.database()).unwrap();
    database.execute_batch("CREATE TRIGGER reject_subagent_terminal BEFORE INSERT ON entries WHEN json_extract(NEW.event_json, '$.event.type') = 'subagent_terminal_published' BEGIN SELECT RAISE(FAIL, 'test terminal publication unavailable'); END;").unwrap();
    answer_gate.release();
    let identity = parent.wait_note_prefixed("physical-publication-failed:");
    database
        .execute_batch("DROP TRIGGER reject_subagent_terminal;")
        .unwrap();
    drop(database);
    parent.sigkill();
    let durable = lab.durable();
    assert_eq!(
        durable.count_events(|e| matches!(e, RuntimeEvent::SubagentTerminalPublished { .. })),
        0
    );
    let mut reopened = lab.spawn(child::REOPEN_SUBAGENT_SETTLEMENT, None);
    assert_eq!(
        reopened.wait_note_prefixed("physical-agent:"),
        identity.replace("physical-publication-failed:", "physical-agent:")
    );
    reopened.wait_note("physical-reopened:idle:shutdown-ok");
    reopened.sigkill();
    assert_eq!(
        durable
            .count_events(|e| matches!(e, RuntimeEvent::SubagentPhysicalSettlementProven { .. })),
        1
    );
    assert_eq!(
        durable.count_events(|e| matches!(
            e,
            RuntimeEvent::SubagentTerminalPublished {
                state: SubagentTerminalState::Interrupted,
                ..
            }
        )),
        1
    );
    drop(durable);
    assert_eq!(provider.attempt_count(), 1);
    assert_session_deletion_completes(&lab).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn reserved_crash_prefixes_recover_exact_identity_without_reuse() {
    for (gate, nth, reserved_committed) in [
        ("before:event:agent_activation_admission", 1, false),
        ("after:event:agent_activation_admission", 1, true),
        ("after:subagent_staged", 2, true),
    ] {
        let lab = Lab::new();
        let provider = start_provider_across_restarts(&lab, None).await;
        let mut parent = lab.spawn_nth(child::REAL_SUBAGENT_RESUME, Some(gate), nth);
        let prior = parent.wait_note_prefixed("physical-agent:");
        assert_eq!(provider.attempt_count(), 1);
        parent.resume();
        parent.wait_reached(gate);
        parent.sigkill();
        let durable = lab.durable();
        let reserved = SubagentId::for_conversation(&ConversationId::new(CONVERSATION), 2);
        assert_eq!(durable.count_events(|e| matches!(e, RuntimeEvent::AgentActivationAdmission { activation_id, phase: AgentActivationAdmissionPhase::Reserved, .. } if *activation_id == reserved)), usize::from(reserved_committed));
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::SubagentOwnershipCommitted { .. })),
            1,
            "the crash precedes second ownership commit at {gate}"
        );
        let mut reopened = lab.spawn(child::REOPEN_SUBAGENT_RESUME, None);
        assert_eq!(reopened.wait_note_prefixed("physical-agent:"), prior);
        assert_eq!(provider.attempt_count(), 1, "no replay before resume");
        reopened.resume();
        let resumed = reopened.wait_note_prefixed("physical-resumed:");
        let next = SubagentId::for_conversation(&ConversationId::new(CONVERSATION), 3);
        assert!(
            resumed.ends_with(&format!(":{next}")),
            "consumed activation 2 cannot be reused even before Reserved: {resumed}"
        );
        reopened.wait_note("physical-reopened:idle:shutdown-ok");
        reopened.sigkill();
        assert_eq!(durable.count_events(|e| matches!(e, RuntimeEvent::AgentActivationAdmission { activation_id, phase: AgentActivationAdmissionPhase::RolledBack { physical_settlement_proven: true }, .. } if *activation_id == reserved)), usize::from(reserved_committed));
        assert_eq!(durable.count_events(|e| matches!(e, RuntimeEvent::SubagentOwnershipCommitted { subagent_id, .. } if *subagent_id == reserved)), 0);
    }
}
