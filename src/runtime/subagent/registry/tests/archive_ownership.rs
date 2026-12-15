//! Real registry prepare/commit + durable catalog/SQLite + decoded archive.
//! The staged child uses the registry's existing real-process/control seam.
use super::*;
use crate::durable::CanonicalStore;
use crate::local_runtime::session::SessionCatalog;
use crate::runtime::identity::{MessageId, SessionId};
use crate::runtime::subagent::process::StagedChild;
use crate::session_archive::{SessionArchiveCut, SessionArchiveProducer};
use std::io::Read;
use tokio_util::sync::CancellationToken;

struct ArchivePlane {
    plane: TestPlane,
    root: tempfile::TempDir,
    catalog: SessionCatalog,
    session: SessionId,
}
impl ArchivePlane {
    fn new() -> Self {
        let (root, catalog, _) = crate::local_runtime::session::tests::open_catalog();
        let session = catalog.list_page(None, 0, 1).unwrap().sessions[0]
            .id
            .clone();
        let conversation = catalog.lineage(&session, None).unwrap().0.conversation_id;
        let mut plane = plane(1);
        plane.store = Arc::new(
            crate::durable::SqliteConversationStore::open(
                conversation.clone(),
                &catalog.database_path(&session),
            )
            .unwrap(),
        );
        plane.conversation_id = conversation.clone();
        plane.runtime_root = root.path().to_path_buf();
        let mut config = plane.registry.config.clone();
        config.conversation_id = conversation;
        config.mailbox = ConversationInboundMailbox::over_store(plane.store.clone());
        config.spawn.session_id = session.clone();
        config.spawn.product_root =
            crate::runtime::local_storage::ProductRoot::existing(root.path()).unwrap();
        plane.registry = SubagentRegistry::new(config);
        Self {
            plane,
            root,
            catalog,
            session,
        }
    }

    fn database(&self) -> std::path::PathBuf {
        self.catalog.database_path(&self.session)
    }

    fn allocation(&self, conversation: &ConversationId) -> std::path::PathBuf {
        self.catalog.allocation_path(&self.session, conversation)
    }

    async fn prepare(&self) -> (PreparedSubagent, ScriptedChild) {
        self.prepare_spec(&start_spec("archive ownership ordering"))
            .await
    }

    async fn prepare_spec(&self, spec: &SubagentStartSpec) -> (PreparedSubagent, ScriptedChild) {
        let child = stage_exit0(&self.plane);
        let prepared = self
            .plane
            .registry
            .prepare(spec, &CancellationSignal::new())
            .await
            .unwrap();
        // The scripted staged process stands in for Ready; materialize the
        // durable child store that real child startup creates before Ready.
        // No ownership event is forged: only registry.commit can publish it.
        let path = self.database();
        let allocation = self.allocation(&prepared.child_conversation_id);
        std::fs::create_dir_all(&allocation).unwrap();
        crate::durable::SqliteConversationStore::open(
            prepared.child_conversation_id.clone(),
            &path,
        )
        .unwrap()
        .initialize(&[])
        .unwrap();
        assert_eq!(
            self.plane.registry.all_snapshots(),
            [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
        );
        assert!(!events(&self.plane).iter().any(|event| matches!(
            event,
            crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
        )));
        (prepared, child)
    }

    async fn finish(&self, accepted: &SubagentAccepted, child: ScriptedChild) {
        child
            .complete(ChildResultStatus::Succeeded, Some("done"))
            .await;
        self.plane
            .registry
            .wait_until_settled(&accepted.subagent_id)
            .await
            .unwrap();
    }
}

async fn assert_archive_membership(cut: SessionArchiveCut, child: &ConversationId, included: bool) {
    let mut stream = cut.stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.recv().await {
        bytes.extend(chunk.unwrap());
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut files = BTreeMap::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).unwrap();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        assert!(files.insert(entry.name().to_owned(), text).is_none());
    }
    let manifest: serde_json::Value = serde_json::from_str(&files["manifest.json"]).unwrap();
    let conversations = manifest["conversations"].as_array().unwrap();
    let count = conversations
        .iter()
        .filter(|c| c["conversation_id"] == child.as_str())
        .count();
    assert_eq!(count, usize::from(included));
    // Membership is a manifest fact: the archive exports the child Conversation
    // exactly when its durable ownership commit precedes the cut.
    assert_eq!(
        files.contains_key(&format!("sessions/{child}/messages.jsonl")),
        included
    );
    for parent in conversations {
        let id = parent["conversation_id"].as_str().unwrap();
        let frontier = parent["frontiers"]["messages"].as_i64().unwrap();
        let lines = files[&format!("sessions/{id}/messages.jsonl")]
            .lines()
            .count();
        assert!(i64::try_from(lines).unwrap() <= frontier);
    }
}

async fn assert_waiting<F: std::future::Future>(future: std::pin::Pin<&mut F>) {
    let mut future = future;
    std::future::poll_fn(|cx| {
        assert!(
            future.as_mut().poll(cx).is_pending(),
            "ownership commit must wait behind the snapshot"
        );
        std::task::Poll::Ready(())
    })
    .await;
}

#[tokio::test]
async fn archive_wins_before_live_subagent_ownership_commit() {
    let fixture = ArchivePlane::new();
    let (prepared, child) = fixture.prepare().await;
    let child_id = prepared.child_conversation_id.clone();
    let (frozen, reached) = tokio::sync::oneshot::channel();
    let (release, proceed) = std::sync::mpsc::channel();
    let root = fixture.root.path().to_path_buf();
    let session = fixture.session.clone();
    let capture = tokio::task::spawn_blocking(move || {
        SessionArchiveProducer::prepare_inner(&root, &session, &CancellationToken::new(), || {
            frozen.send(()).unwrap();
            proceed.recv().unwrap();
        })
        .unwrap()
    });
    reached.await.unwrap(); // Shared ownership enumeration finished; no cut yet.
    let cancellation = CancellationSignal::new();
    let mut committing = Box::pin(fixture.plane.registry.commit(prepared, &cancellation));
    assert_waiting(committing.as_mut()).await;
    assert_eq!(
        fixture.plane.registry.all_snapshots(),
        [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
    ); // No registry lock held while waiting.
    assert!(!events(&fixture.plane).iter().any(|event| matches!(
        event,
        crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
    )));
    release.send(()).unwrap();
    let cut = capture.await.unwrap();
    // Holding an unconsumed archive cannot delay runtime ownership. The cut has
    // released product/SQLite barriers before this commit is allowed to finish.
    let SubagentStartOutcome::Accepted(accepted) = committing.await.unwrap() else {
        panic!("export must not reject execution")
    };
    assert!(events(&fixture.plane).iter().any(|event| matches!(event,
        crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { child_conversation_id, .. } if child_conversation_id == &child_id)));
    assert_archive_membership(cut, &child_id, false).await;
    fixture.finish(&accepted, child).await;
}

#[tokio::test]
async fn live_subagent_ownership_commit_wins_before_archive() {
    let fixture = ArchivePlane::new();
    let (prepared, child) = fixture.prepare().await;
    let child_id = prepared.child_conversation_id.clone();
    let SubagentStartOutcome::Accepted(accepted) = fixture
        .plane
        .registry
        .commit(prepared, &CancellationSignal::new())
        .await
        .unwrap()
    else {
        panic!("accepted")
    };
    let cut = SessionArchiveProducer::prepare(
        fixture.root.path(),
        &fixture.session,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_archive_membership(cut, &child_id, true).await;
    fixture.finish(&accepted, child).await;
}

#[tokio::test]
async fn cancelled_subagent_waiting_for_ownership_admission_rolls_back_without_publication() {
    let fixture = ArchivePlane::new();
    let (prepared, _child) = fixture.prepare().await;
    let freeze = fixture
        .plane
        .registry
        .config
        .spawn
        .product_root
        .freeze_ownership()
        .unwrap();
    let cancellation = CancellationSignal::new();
    let mut committing = Box::pin(fixture.plane.registry.commit(prepared, &cancellation));
    assert_waiting(committing.as_mut()).await;
    cancellation.cancel();
    drop(freeze);
    assert!(matches!(
        committing.await.unwrap(),
        SubagentStartOutcome::RolledBack
    ));
    assert_eq!(
        fixture.plane.registry.all_snapshots(),
        [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
    );
    assert!(!events(&fixture.plane).iter().any(|event| matches!(
        event,
        crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
    )));
}

#[tokio::test]
async fn ownership_admission_rechecks_capacity_drain_and_durability() {
    for reason in ["capacity", "drain", "durability"] {
        let fixture = ArchivePlane::new();
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        fixture
            .plane
            .registry
            .config
            .mailbox
            .bind_inactive(&lifecycle);
        assert!(lifecycle.activate());
        let durability = Arc::new(DurabilityGate::new());
        fixture
            .plane
            .registry
            .install_durability_gate(durability.clone());
        let (prepared, _child) = fixture.prepare().await;
        let product = &fixture.plane.registry.config.spawn.product_root;
        let freeze = product.freeze_ownership().unwrap();
        let cancellation = CancellationSignal::new();
        let mut committing = Box::pin(fixture.plane.registry.commit(prepared, &cancellation));
        assert_waiting(committing.as_mut()).await;
        // Each operation takes the real competing runtime mutex. None can be
        // held by an ownership admission that is waiting behind inspection.
        match reason {
            "capacity" => fixture.plane.registry.state.lock().unwrap().max_active = 0,
            "drain" => assert!(lifecycle.begin_drain()),
            "durability" => {
                durability.commit_failure(
                    crate::runtime::types::DurableOperation::AdoptPendingBatch,
                    "failed before admission".into(),
                );
            }
            _ => unreachable!(),
        }
        drop(freeze);
        let failure = committing.await.unwrap_err();
        assert!(matches!(
            (reason, failure),
            ("capacity", SubagentStartError::CapacityExceeded { .. })
                | ("drain", SubagentStartError::ConversationInactive)
                | ("durability", SubagentStartError::DurabilityFailed { .. })
        ));
        assert_eq!(
            fixture.plane.registry.all_snapshots(),
            [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
        );
        assert!(!events(&fixture.plane).iter().any(|event| matches!(
            event,
            crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
        )));
        let _released = product.freeze_ownership().unwrap();
    }
}

/// Unlike `stage_exit0`, this seam cannot bypass the production allocator.
/// It substitutes a controlled process only after identity/incarnation creation.
fn production_allocation_peer(
    fixture: &ArchivePlane,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Receiver<ScriptedChild>,
) {
    let (entered, reached) = tokio::sync::oneshot::channel();
    let (created, child) = tokio::sync::oneshot::channel();
    let product = fixture.plane.registry.config.spawn.product_root.clone();
    fixture
        .plane
        .registry
        .state
        .lock()
        .unwrap()
        .allocation_test_hook = Some(AllocationTestHook {
        entered,
        stage: Box::new(move |runtime_root| {
            // The production allocator, not this peer, created both directories.
            // No ownership admission survives into process staging/Ready.
            let snapshot = product.freeze_ownership().unwrap();
            drop(snapshot);
            let (control, peer) = tokio::net::UnixStream::pair().unwrap();
            let (observation, _observation_peer) = tokio::net::UnixStream::pair().unwrap();
            let process = tokio::process::Command::new("sh")
                .args(["-c", "true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap();
            let pid = process.id().unwrap();
            assert!(created.send(ScriptedChild { peer, pid }).is_ok());
            StagedChild::for_allocated_test(process, control, observation, runtime_root)
        }),
    });
    (reached, child)
}

#[tokio::test]
async fn rolled_back_owned_child_is_retired_from_the_session() {
    let fixture = ArchivePlane::new();
    let (_allocation_reached, _child) = production_allocation_peer(&fixture);
    let registry = &fixture.plane.registry;
    let prepared = registry
        .prepare(
            &start_spec("rollback owned child"),
            &CancellationSignal::new(),
        )
        .await
        .unwrap();
    let child_id = prepared.child_conversation_id.clone();
    let parent_id = &fixture.plane.conversation_id;
    let mut journal_fact = super::super::super::ownership_event(
        &registry.config.agent_id,
        parent_id,
        &prepared.subagent_id,
        &prepared.child_agent_id,
        &child_id,
        Some(&rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap()),
        &prepared.origin,
        &prepared.agent,
        &prepared.definition_digest,
        &prepared.profile_digest,
        crate::events::types::SubagentOwnershipKind::Normal,
        &prepared.workspace,
        registry.config.clock.now(),
    );
    let crate::events::types::RuntimeEvent::SubagentOwnershipCommitted {
        admitted_authority, ..
    } = &mut journal_fact.event
    else {
        unreachable!()
    };
    *admitted_authority = Some(prepared.child_agent_id.clone());
    {
        let admission = registry
            .config
            .spawn
            .product_root
            .ownership_mutation()
            .unwrap();
        registry
            .config
            .mailbox
            .commit_subagent_ownership(&admission, journal_fact, Some(&prepared.authority))
            .unwrap();
    }
    let before = fixture.plane.store.session_conversations().unwrap();
    assert!(before.iter().any(|row| row.id == child_id
        && row.parent.as_ref() == Some(parent_id)
        && row.agent.as_ref() == Some(&prepared.child_agent_id)));

    prepared.staged.rollback().await.unwrap();

    let after = fixture.plane.store.session_conversations().unwrap();
    assert!(
        after.iter().all(|row| row.id != child_id),
        "rolled-back child is still live"
    );
    assert!(after.iter().any(|row| &row.id == parent_id));
}

#[tokio::test]
async fn archive_wins_before_production_child_reservation() {
    let fixture = ArchivePlane::new();
    let (allocation_reached, child) = production_allocation_peer(&fixture);
    assert!(
        fixture
            .plane
            .registry
            .state
            .lock()
            .unwrap()
            .staged_overrides
            .is_empty()
    );
    let (frozen, reached) = tokio::sync::oneshot::channel();
    let (release, proceed) = std::sync::mpsc::channel();
    let root = fixture.root.path().to_path_buf();
    let session = fixture.session.clone();
    let capture = tokio::task::spawn_blocking(move || {
        SessionArchiveProducer::prepare_inner(&root, &session, &CancellationToken::new(), || {
            frozen.send(()).unwrap();
            proceed.recv().unwrap();
        })
        .unwrap()
    });
    reached.await.unwrap();
    let spec = start_spec("production reservation behind archive");
    let cancellation = CancellationSignal::new();
    let mut preparing = Box::pin(fixture.plane.registry.prepare(&spec, &cancellation));
    // Poll reaches the real allocator's contested admission, not a staged override.
    assert_waiting(preparing.as_mut()).await;
    allocation_reached.await.unwrap();
    assert_waiting(preparing.as_mut()).await;
    assert_eq!(
        fixture.plane.registry.all_snapshots(),
        [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
    );
    release.send(()).unwrap();
    let cut = capture.await.unwrap();
    let prepared = preparing
        .await
        .expect("inspection cannot fail runtime reservation");
    let child_id = prepared.child_conversation_id.clone();
    assert!(fixture.allocation(&child_id).is_dir());
    assert!(
        crate::durable::SqliteConversationStore::open_existing(
            child_id.clone(),
            &fixture.database()
        )
        .is_err(),
        "reservation does not fabricate child history"
    );
    assert!(!events(&fixture.plane).iter().any(|event| matches!(
        event,
        crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
    )));
    assert_archive_membership(cut, &child_id, false).await;
    let SubagentStartOutcome::Accepted(accepted) = fixture
        .plane
        .registry
        .commit(prepared, &cancellation)
        .await
        .unwrap()
    else {
        panic!("accepted")
    };
    assert!(events(&fixture.plane).iter().any(|event| matches!(event,
        crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { child_conversation_id, .. }
        if child_conversation_id == &child_id)));
    fixture.finish(&accepted, child.await.unwrap()).await;
}

#[tokio::test]
async fn cancelled_production_reservation_wait_creates_no_child_allocation() {
    let fixture = ArchivePlane::new();
    let (reached, child) = production_allocation_peer(&fixture);
    let product = &fixture.plane.registry.config.spawn.product_root;
    let conversations = product
        .root()
        .join("sessions")
        .join(fixture.session.as_str())
        .join("conversations");
    let before = std::fs::read_dir(&conversations).unwrap().count();
    let snapshot = product.freeze_ownership().unwrap();
    let spec = start_spec("cancel pending allocation");
    let cancellation = CancellationSignal::new();
    let mut preparing = Box::pin(fixture.plane.registry.prepare(&spec, &cancellation));
    assert_waiting(preparing.as_mut()).await;
    reached.await.unwrap();
    cancellation.cancel();
    drop(snapshot);
    assert!(matches!(
        preparing.await,
        Err(SubagentStartError::Cancelled)
    ));
    assert!(child.await.is_err(), "no process was staged");
    assert_eq!(std::fs::read_dir(conversations).unwrap().count(), before);
    assert_eq!(
        fixture.plane.registry.all_snapshots(),
        [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
    );
    assert!(!events(&fixture.plane).iter().any(|event| matches!(
        event,
        crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
    )));
    let _released = product.freeze_ownership().unwrap();
}

/// The real registry commit is the only authority to resolve history. The
/// physical child is held at its control channel while reads run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_report_survives_child_shutdown_and_parent_reopen() {
    use crate::runtime::subagent::{REPORT_INLINE_BYTES, ipc, report};
    use crate::tools::ArtifactStore;
    let mut fixture = ArchivePlane::new();
    let execution = crate::session_execution_support::ExecutionFixture::new(
        &fixture.plane.registry.config.workspace,
    );
    fixture.plane.registry = fixture
        .plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let (mut prepared, mut child) = fixture.prepare().await;
    prepared.report_reader = crate::capabilities::selection::SourceExposure::Direct;
    let SubagentStartOutcome::Accepted(accepted) = fixture
        .plane
        .registry
        .commit(prepared, &CancellationSignal::new())
        .await
        .unwrap()
    else {
        panic!("accepted")
    };
    child.accept_delegate().await;
    // Number the lines so the model's repetition detector sees distinct output.
    // The crab straddles the inline preview boundary.
    let mut answer = String::with_capacity(REPORT_INLINE_BYTES + 32);
    for line in 0..REPORT_INLINE_BYTES / 16 {
        use std::fmt::Write as _;
        writeln!(answer, "report {line:08}").unwrap();
    }
    assert_eq!(answer.pop(), Some('\n'));
    answer.push_str("🦀final conclusion");
    let database = fixture.database();
    let frame = crate::local_runtime::subagent_child::tests::answer_activation_at(
        &fixture.plane.dir,
        &database,
        accepted.child_conversation_id.clone(),
        &answer,
    )
    .await;
    assert_eq!(frame.status, ChildResultStatus::Succeeded);
    assert!(frame.content.is_none());
    let source = frame.report.clone().unwrap();
    assert!(source.matches(&answer));
    ipc::write_child_frame(&mut child.peer, &ChildFrame::Result(frame))
        .await
        .unwrap();
    drop(child);
    let settled = fixture
        .plane
        .registry
        .wait_until_settled(&accepted.subagent_id)
        .await
        .unwrap();
    assert_eq!(settled.state, SubagentState::Succeeded);
    let root = fixture.plane.registry.agent_artifact_root();
    let owner = fixture.plane.conversation_id.clone();
    let ArchivePlane {
        root: _keep_session,
        plane,
        catalog,
        ..
    } = fixture;
    drop(plane);
    drop(catalog);
    let parent = crate::durable::SqliteConversationStore::open(owner.clone(), &database).unwrap();
    let journal = parent.read_events(None, 1024).unwrap();
    let reports: Vec<_> = journal
        .events
        .iter()
        .filter_map(|event| match &event.event {
            crate::events::types::RuntimeEvent::SubagentTerminalPublished {
                subagent_id,
                report,
                state: SubagentTerminalState::Succeeded,
                ..
            } if *subagent_id == accepted.subagent_id => report.as_ref(),
            _ => None,
        })
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].source, source);
    assert_report_delivery(
        &parent,
        &owner,
        execution,
        &accepted.child_agent_id,
        reports[0],
        &answer,
    )
    .await;
    let artifacts = ArtifactStore::new(owner, &root).unwrap();
    let id = &reports[0].archive.as_ref().unwrap().artifact_id;
    assert_eq!(artifacts.read_bounded(id).unwrap(), answer.as_bytes());
    let child_store =
        crate::durable::SqliteConversationStore::open(accepted.child_conversation_id, &database)
            .unwrap();
    assert_eq!(report::resolve(&child_store, &source).unwrap(), answer);
    let mut stale = source;
    stale.message_id = MessageId::new("different-message");
    assert!(report::resolve(&child_store, &stale).is_err());
}

async fn assert_report_delivery(
    parent: &crate::durable::SqliteConversationStore,
    owner: &ConversationId,
    execution: crate::session_execution_support::ExecutionFixture,
    child_agent_id: &AgentId,
    report: &rustx_types::runtime::subagent::ChildReport,
    answer: &str,
) {
    use crate::durable::ConversationInboundCapability;
    use crate::message::types::{UserContentBlock, UserSource};
    use crate::runtime::subagent::REPORT_INLINE_BYTES;

    let archive = report.archive.as_ref().unwrap();
    let id = &archive.artifact_id;
    let pending = parent.select_pending_batch().unwrap().unwrap();
    assert_eq!(pending.items.len(), 2);
    let notice = &pending.items[0].message;
    assert_eq!(notice.source, UserSource::Runtime);
    let [UserContentBlock::Text(text)] = &notice.content[..] else {
        panic!("missing report notice")
    };
    assert!(text.text.contains(&report.source.sha256));
    assert!(!text.text.contains(id.as_str()));
    let args = text
        .text
        .split_once("read(")
        .unwrap()
        .1
        .rsplit_once(").")
        .unwrap()
        .0;
    let args: serde_json::Value = serde_json::from_str(args).unwrap();
    let path = args["path"].as_str().unwrap();
    assert_eq!(
        archive.client_path.as_deref().unwrap(),
        std::path::Path::new(path)
    );
    let locator = rustx_execution_protocol::save::Locator::parse(path).unwrap();
    let conversation =
        rustx_execution_protocol::save::ConversationId::parse(owner.as_str()).unwrap();
    let mut offset = args["offset"].as_u64().unwrap();
    let cancel = crate::runtime::ExecutionCancellation::detached(
        CancellationSignal::new(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    let mut pages = Vec::new();
    loop {
        let page = execution
            .scope
            .read_saved_output(
                locator.clone(),
                conversation.clone(),
                offset,
                args["limit"].as_u64(),
                &cancel,
            )
            .await
            .unwrap();
        assert!(page.shown_lines > 0);
        pages.push(page.text);
        if page.end == rustx_confined_fs::PageEnd::Complete {
            break;
        }
        offset += u64::from(page.shown_lines);
    }
    assert!(pages.len() > 1);
    assert_eq!(pages.join("\n"), answer);
    execution.settle().await;
    let preview = &pending.items[1].message;
    assert!(
        matches!(&preview.source, UserSource::Agent { agent_id } if agent_id == child_agent_id)
    );
    assert!(
        matches!(&preview.content[..], [UserContentBlock::Text(text)] if text.text == answer[..REPORT_INLINE_BYTES - 1])
    );
}

#[tokio::test]
async fn child_transcript_requires_exact_committed_parent_ownership_and_survives_terminal() {
    use crate::message::TextBlock;
    use crate::message::types::{
        InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    use crate::runtime::subagent::SubagentTranscriptError;
    let fixture = ArchivePlane::new();
    let (prepared, child) = fixture.prepare().await;
    let id = prepared.subagent_id.clone();
    let conversation = prepared.child_conversation_id.clone();
    let path = fixture.database();
    let store = crate::durable::SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    for index in 0..5 {
        store
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: MessageId::new(format!("child-input-{index}")),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: format!("delegation {index}"),
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }))
            .unwrap();
    }
    let expected = store.load_transcript_page(None, 2).unwrap();
    assert!(matches!(
        fixture.plane.registry.transcript_store(&id),
        Err(SubagentTranscriptError::Unknown(_))
    ));
    let SubagentStartOutcome::Accepted(accepted) = fixture
        .plane
        .registry
        .commit(prepared, &CancellationSignal::new())
        .await
        .unwrap()
    else {
        panic!("accepted")
    };
    let unrelated = plane(1);
    assert!(matches!(
        unrelated.registry.transcript_store(&id),
        Err(SubagentTranscriptError::Unknown(_))
    ));
    // A real valid Conversation identity cannot substitute for the native SubagentId.
    assert!(matches!(
        fixture
            .plane
            .registry
            .transcript_store(&SubagentId::new(conversation.as_str())),
        Err(SubagentTranscriptError::Unknown(_))
    ));
    let reader = fixture.plane.registry.transcript_store(&id).unwrap();
    assert_eq!(reader.conversation_id(), &conversation);
    assert_eq!(reader.load_transcript_page(None, 2).unwrap(), expected);
    let older = reader
        .load_transcript_page(expected.next_cursor, 2)
        .unwrap();
    assert_eq!(older.entries.len(), 2);
    assert!(older.entries.last().unwrap().cursor < expected.entries.first().unwrap().cursor);
    assert!(
        reader
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: MessageId::new("forbidden-write"),
                content: vec![],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }))
            .is_err(),
        "the resolved SQLite handle is physically read-only"
    );
    drop(reader);
    fixture.finish(&accepted, child).await;
    let terminal = fixture.plane.registry.transcript_store(&id).unwrap();
    assert_eq!(
        terminal.load_transcript_page(None, 2).unwrap(),
        expected,
        "lifecycle settlement cannot manufacture child history"
    );
    assert_eq!(
        fixture
            .catalog
            .list_page(None, 0, 32)
            .unwrap()
            .sessions
            .len(),
        1
    );
    drop(terminal);
    drop(store);
    let allocation = fixture.allocation(&conversation);
    std::fs::remove_dir_all(&allocation).unwrap();
    assert!(matches!(
        fixture.plane.registry.transcript_store(&id),
        Err(SubagentTranscriptError::Unavailable(_))
    ));
    assert!(
        !allocation.exists(),
        "inspection never recreates an allocation"
    );
    assert!(path.is_file(), "the Session file is shared");
}

#[tokio::test]
async fn failed_and_cancelled_children_keep_exact_transcript_authority() {
    use crate::message::{
        TextBlock,
        types::{InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource},
    };
    for cancelled in [false, true] {
        let fixture = ArchivePlane::new();
        let spec = start_spec("retained history");
        let (prepared, child) = fixture.prepare_spec(&spec).await;
        let id = prepared.subagent_id.clone();
        let path = fixture.database();
        let store = crate::durable::SqliteConversationStore::open(
            prepared.child_conversation_id.clone(),
            &path,
        )
        .unwrap();
        store
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: MessageId::new("retained-input"),
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "Retained canonical history".into(),
                })],
            }))
            .unwrap();
        let before = store.load_transcript_page(None, 32).unwrap();
        let SubagentStartOutcome::Accepted(_) = fixture
            .plane
            .registry
            .commit(prepared, &CancellationSignal::new())
            .await
            .unwrap()
        else {
            panic!("accepted")
        };
        let workspace = fixture.plane.registry.snapshot(&id).unwrap().workspace;
        std::fs::write(workspace.join("keep.txt"), "shared work").unwrap();
        if cancelled {
            fixture
                .plane
                .registry
                .cancel(&id, CancellationReason::UserRequested)
                .unwrap();
            child
                .cancelled_after_delegation(ChildResultStatus::Cancelled, None)
                .await;
        } else {
            child.complete(ChildResultStatus::Failed, None).await;
        }
        let terminal = fixture
            .plane
            .registry
            .wait_until_settled(&id)
            .await
            .unwrap();
        assert_eq!(
            terminal.state,
            if cancelled {
                SubagentState::Cancelled
            } else {
                SubagentState::Failed
            }
        );
        assert!(
            workspace.join("keep.txt").exists(),
            "failure and cancellation never roll back shared workspace effects"
        );
        assert_eq!(
            fixture
                .plane
                .registry
                .transcript_store(&id)
                .unwrap()
                .load_transcript_page(None, 32)
                .unwrap(),
            before
        );
    }
}
