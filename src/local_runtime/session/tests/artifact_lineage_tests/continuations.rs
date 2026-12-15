use super::*;
use crate::local_runtime::session::{LineageSide, deletion::SessionDeleteResult};
use crate::runtime::identity::{AgentId, SubagentId};
use crate::tools::{capture, types::ManagedOutputContinuation};
use rustx_types::runtime::subagent::{ChildReport, ChildReportSource, ReportArchive, SubagentName};
use std::io::{Read, Write};

fn nested_copy(
    history: impl FnOnce(
        &std::path::Path,
        &ArtifactStore,
        &SqliteConversationStore,
    ) -> Vec<MessageBlock>,
) -> (TempDir, ArtifactStore, Vec<MessageBlock>) {
    let (root, mut catalog, _) = open_catalog();
    let (mut owner, mut session, _) = append_history(&catalog, &[]);
    let artifacts = ArtifactStore::new(
        owner.clone(),
        ArtifactStore::session_root(&catalog.database_path(&session)),
    )
    .unwrap();
    let mut messages = history(
        root.path(),
        &artifacts,
        &store_for(&catalog, &session, &owner),
    );
    messages.push(user("last", "next"));
    append_history(&catalog, &messages);
    drop(artifacts);
    for _ in 0..2 {
        let store = store_for(&catalog, &session, &owner);
        let cut = lineage_at(&store, &owner, store.load_head().unwrap().revision);
        let (fork, _) = catalog
            .prepare_fork_session(
                &state(),
                &cut,
                cut.messages.last().unwrap().id(),
                LineageSide::Before,
            )
            .unwrap();
        catalog
            .publish_session(&fork, SessionNodeOrigin::New)
            .unwrap();
        drop(store);
        let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&session) else {
            panic!("source deletion")
        };
        let work = catalog
            .commit_delete(&session, &preview.target_revision)
            .unwrap()
            .unwrap();
        assert!(matches!(
            catalog.finish_delete(&work.record, work.run()),
            SessionDeleteResult::Deleted { .. }
        ));
        drop(catalog);
        catalog = reopen_catalog(root.path());
        owner = fork.conversation_id;
        session = fork.session_id;
    }
    let copied = store_for(&catalog, &session, &owner)
        .load_canonical()
        .unwrap();
    let artifacts = ArtifactStore::new(
        owner,
        ArtifactStore::session_root(&catalog.database_path(&session)),
    )
    .unwrap();
    (root, artifacts, copied)
}

#[tokio::test]
async fn nested_fork_owns_complete_child_reports_after_deletion() {
    for size in [65 * 1024, 1024 * 1024] {
        let answer = "x".repeat(size - 4) + "tail";
        let path = std::path::Path::new("/absent/rx-0123456789abcdef/r-0123456789abcdef.txt");
        let (_root, store, _) = nested_copy(|root, source, parent| {
            let artifact_id = source.create_artifact().unwrap();
            let mut writer = source.open_writer(&artifact_id).unwrap();
            writer.write_all(answer.as_bytes()).unwrap();
            writer.finish().unwrap();
            let report = ChildReport {
                source: ChildReportSource::new(
                    AttemptId::new("attempt"),
                    MessageId::new("answer"),
                    &answer,
                ),
                archive: Some(ReportArchive {
                    artifact_id,
                    client_path: Some(path.into()),
                    reader: crate::capabilities::selection::SourceExposure::Disabled,
                }),
            };
            let id = super::super::deletion_tests::child(root, parent, 1, false);
            let child = SubagentId::for_conversation(parent.conversation_id(), 1);
            let agent = AgentId::new(format!("agent-{id}"));
            let now = Utc::now();
            let notice = crate::durable::subagent_facts::terminal_notice(
                &rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
                source.conversation_id(),
                &child,
                &SubagentName::parse("explore").unwrap(),
                Some(&report),
                now,
            );
            let (draft, event) = crate::durable::subagent_facts::terminal_publication(
                source.conversation_id(),
                &child,
                &agent,
                crate::events::types::SubagentTerminalState::Succeeded,
                vec![text(
                    &answer[..rustx_types::runtime::subagent::REPORT_INLINE_BYTES],
                )],
                Some(report),
                true,
                now,
            );
            let (_, accepted, _) = parent
                .accept_subagent_terminal(Some(notice), draft, event)
                .unwrap();
            parent
                .adopt_pending_batch(accepted.sequence, Some(AttemptId::new("adopt")))
                .unwrap();
            vec![user("boundary", "continue")]
        });
        assert_output(&store, path, answer.as_bytes(), true).await;
    }
}

fn bash_history(source: &ArtifactStore, output: &[u8], complete: bool) -> Vec<MessageBlock> {
    let locator = std::path::PathBuf::from("/absent/rx-aaaaaaaaaaaaaaaa/e-bbbbbbbbbbbbbbbb.output");
    let mut publication = capture::Publication::start(source.clone()).unwrap();
    publication.append(output).unwrap();
    publication.finish(&locator, None, complete).unwrap();
    let mut history = source_history();
    let MessageBlock::Assistant(assistant) = &mut history[1] else {
        panic!()
    };
    let AssistantContentBlock::ToolCall(call) = &mut assistant.content[1] else {
        panic!()
    };
    call.name = "bash".into();
    call.tool_id = ToolId::new("tool-bash");
    let MessageBlock::Tool(tool) = &mut history[2] else {
        panic!()
    };
    tool.tool_id = ToolId::new("tool-bash");
    std::sync::Arc::make_mut(&mut tool.result).managed_output = Some(Box::new(if complete {
        ManagedOutputContinuation::Complete { locator }
    } else {
        ManagedOutputContinuation::Partial {
            locator,
            diagnostic: "interrupted".into(),
        }
    }));
    history
}

#[test]
fn interrupted_bash_copy_never_publishes_a_partial_fork() {
    let (_root, catalog, _) = open_catalog();
    let (owner, session, _) = append_history(&catalog, &[]);
    let source = ArtifactStore::new(
        owner.clone(),
        ArtifactStore::session_root(&catalog.database_path(&session)),
    )
    .unwrap();
    let output = vec![b'b'; 1024 * 1024];
    append_history(&catalog, &bash_history(&source, &output, true));
    let store = store_for(&catalog, &session, &owner);
    let cut = lineage_at(&store, &owner, store.load_head().unwrap().revision);
    let file = fs::read_dir(source.root())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "bin"))
        .unwrap();
    let mut damaged = output.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&file, damaged).unwrap();
    let before = super::integrity_tests::allocation_paths(&catalog.root);
    let prepare = || {
        catalog.prepare_fork_session(
            &state(),
            &cut,
            &MessageId::new("source-user-c"),
            LineageSide::Before,
        )
    };
    assert!(!prepare().unwrap_err().committed());
    assert_eq!(
        super::integrity_tests::allocation_paths(&catalog.root),
        before
    );
    assert_eq!(catalog.list_page(None, 0, 32).unwrap().sessions.len(), 1);
    fs::write(file, output).unwrap();
    prepare().unwrap();
}

#[tokio::test]
async fn nested_fork_owns_bash_capture_after_deletion() {
    let output = vec![b'b'; 1024 * 1024];
    for complete in [true, false] {
        let (_root, store, messages) =
            nested_copy(|_, source, _| bash_history(source, &output, complete));
        let MessageBlock::Tool(tool) = &messages[2] else {
            panic!()
        };
        let locator = match tool.result.managed_output.as_deref() {
            Some(ManagedOutputContinuation::Complete { locator }) if complete => locator,
            Some(ManagedOutputContinuation::Partial { locator, .. }) if !complete => locator,
            _ => panic!("lost capture extent"),
        };
        assert_output(&store, locator, &output, complete).await;
    }
}

async fn assert_output(
    store: &ArtifactStore,
    locator: &std::path::Path,
    output: &[u8],
    complete: bool,
) {
    let cancellation = crate::runtime::ExecutionCancellation::detached(
        crate::runtime::CancellationSignal::new(),
        crate::runtime::CancellationReason::UserRequested,
    );
    let mut reader = capture::open(store, locator, &cancellation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reader.complete, complete);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, output);
}
