//! Issue #63 — durable pending inbound inbox: backend-independent conformance
//! and deterministic crash/transaction regressions over the `SQLite` backend.
//!
//! Every test here speaks to the public `rustx::durable` domain operations
//! (`accept_inbound`, `select_pending_batch`, `adopt_pending_batch`,
//! `load_pending`, `load_canonical`) so a future M11 `PostgreSQL` backend can
//! share the same observable contract. Durability regressions reopen a
//! file-backed store across an explicit drop, which is the exact "process
//! died here" boundary — no sleeps and no timing assumptions participate.

use chrono::{DateTime, TimeZone, Utc};
use rustx::conversation::SurfaceOp;
use rustx::durable::{
    AcceptedInbound, ConversationStoreError, InboundDraft, LineageSeed, SqliteConversationStore,
};
use rustx::durable::{CanonicalStore, InboxStore, JournalStore, ProjectionStore};
use rustx::message::content::TextBlock;
use rustx::message::types::{
    AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock, ToolMessageBlock,
    UserContentBlock, UserSource,
};
use rustx::runtime::identity::{AgentId, ConversationId, MessageId, ToolCallId, ToolId};
use rustx::tools::types::{ToolExecutionResult, ToolExecutionStatus};
use std::sync::Arc;
use tempfile::tempdir;

fn fixed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0)
        .single()
        .expect("valid fixed time")
}

fn text_blocks(text: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: text.to_owned(),
    })]
}

fn human(text: &str) -> InboundDraft {
    InboundDraft {
        message_id: None,
        source: UserSource::Human,
        kind: InboundKind::Message,
        content: text_blocks(text),
        timestamp: fixed_time(),
        correlation: None,
    }
}

fn runtime(text: &str) -> InboundDraft {
    InboundDraft {
        source: UserSource::Runtime,
        ..human(text)
    }
}

fn agent(text: &str) -> InboundDraft {
    InboundDraft {
        source: UserSource::Agent {
            agent_id: AgentId::new("agent-b"),
        },
        ..human(text)
    }
}

/// Opens a file-backed store at a fresh temp path and returns it with the
/// path retained so the same file can be reopened.
fn file_store() -> (SqliteConversationStore, std::path::PathBuf) {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("open store");
    // Leak the temp dir so the file survives this scope; tests reopen it.
    std::mem::forget(dir);
    (store, path)
}

/// Accepted Human, Runtime, and Agent inbound each survive an immediate
/// reopen (process death) before any adoption, with their exact identity,
/// sequence, provenance, and timestamp intact.
#[test]
fn accepted_inbound_survives_reopen_before_adoption() {
    let (store, path) = file_store();
    let drafts = [human("hi"), runtime("notice"), agent("from agent")];
    let mut accepted: Vec<AcceptedInbound> = Vec::new();
    for draft in &drafts {
        accepted.push(store.accept_inbound(draft.clone()).expect("accept"));
    }
    assert_eq!(
        accepted
            .iter()
            .map(|a| a.sequence.get())
            .collect::<Vec<_>>(),
        vec![1, 2, 3],
        "one sequence domain, strict order"
    );
    drop(store);

    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen store");
    let pending = reopened.load_pending().expect("load pending");
    assert_eq!(pending.len(), 3);
    assert_eq!(pending[0].message_id, accepted[0].message_id);
    assert_eq!(pending[0].sequence, accepted[0].sequence);
    assert_eq!(pending[0].message.source, UserSource::Human);
    assert_eq!(pending[1].message.source, UserSource::Runtime);
    assert_eq!(
        pending[2].message.source,
        UserSource::Agent {
            agent_id: AgentId::new("agent-b"),
        }
    );
    for item in &pending {
        assert_eq!(
            item.message.timestamp,
            Some(fixed_time()),
            "the persisted producer timestamp is preserved"
        );
    }
    assert!(
        reopened
            .load_canonical()
            .expect("load canonical")
            .is_empty(),
        "no canonical adoption happened before the crash"
    );
    let _ = path;
}

/// Mixed provenance shares one durable per-conversation sequence domain and
/// the committed order remains stable after reopening the store.
#[test]
fn mixed_provenance_uses_one_durable_sequence_domain() {
    let (store, path) = file_store();
    store.accept_inbound(human("a")).expect("human");
    store.accept_inbound(runtime("b")).expect("runtime");
    store.accept_inbound(agent("c")).expect("agent");
    drop(store);

    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    let pending = reopened.load_pending().expect("load");
    assert_eq!(
        pending.iter().map(|i| i.sequence.get()).collect::<Vec<_>>(),
        vec![1, 2, 3],
        "committed order is stable across reopen"
    );
    assert_eq!(
        pending[0].message_id.as_str(),
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-1"
    );
    assert_eq!(
        pending[1].message_id.as_str(),
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-2"
    );
    assert_eq!(
        pending[2].message_id.as_str(),
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-3"
    );
    let _ = path;
}

/// A safe boundary freezes a finite watermark: an item accepted after the
/// selection is excluded from the selected batch and belongs to the next one.
#[test]
fn finite_watermark_excludes_post_watermark_arrivals() {
    let store = Arc::new(
        SqliteConversationStore::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory"),
    );
    store.accept_inbound(human("A")).expect("A");
    store.accept_inbound(human("B")).expect("B");
    let batch = store
        .select_pending_batch()
        .expect("select")
        .expect("batch");
    assert_eq!(batch.watermark.get(), 2);
    // A post-watermark arrival.
    store.accept_inbound(runtime("C")).expect("C");
    // The selected batch is frozen: adoption through its watermark adopts
    // exactly A and B, never C.
    let adopted = store
        .adopt_pending_batch(batch.watermark, None)
        .expect("adopt");
    assert_eq!(adopted.items.len(), 2);
    let remaining = store
        .select_pending_batch()
        .expect("select")
        .expect("remaining");
    assert_eq!(remaining.watermark.get(), 3);
    assert_eq!(remaining.items.len(), 1);
    assert_eq!(
        remaining.items[0].message_id.as_str(),
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-3"
    );
}

/// Crash before adoption leaves the item pending; crash after adoption leaves
/// it canonical exactly once and never re-adoptable.
#[test]
fn adoption_is_atomic_and_exactly_once_across_reopen() {
    let (store, path) = file_store();
    store.accept_inbound(human("one")).expect("accept");
    store.accept_inbound(human("two")).expect("accept");
    let batch = store
        .select_pending_batch()
        .expect("select")
        .expect("batch");
    let adopted = store
        .adopt_pending_batch(batch.watermark, None)
        .expect("adopt");
    assert_eq!(adopted.items.len(), 2);
    drop(store);

    // Crash after the adoption commit: canonical owns both messages exactly
    // once and they are no longer independently re-adoptable.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    assert!(
        reopened.load_pending().expect("load pending").is_empty(),
        "no pending record survives adoption"
    );
    let canonical = reopened.load_canonical().expect("load canonical");
    assert_eq!(canonical.len(), 2);
    assert_eq!(
        canonical
            .iter()
            .map(rustx::conversation::message_id_of)
            .collect::<Vec<_>>(),
        vec![
            MessageId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-1"),
            MessageId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-2"),
        ],
        "each adopted inbound is a distinct canonical message in sequence order"
    );
    // Adopting the same watermark again finds nothing pending.
    let again = reopened
        .adopt_pending_batch(rustx::runtime::inbound::InboundSequence::new(2), None)
        .expect("adopt again");
    assert!(
        again.items.is_empty(),
        "an adopted item can never re-enter adoption"
    );
    let _ = path;
}

/// A producer retry with the same committed correlation is exactly-once: it
/// returns the same acceptance (even after adoption) and never allocates a
/// second semantic delivery.
#[test]
fn producer_correlation_retry_is_exactly_once() {
    let store = Arc::new(
        SqliteConversationStore::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory"),
    );
    let draft = InboundDraft {
        message_id: Some(MessageId::new("background-exec_1-terminal")),
        source: UserSource::Runtime,
        kind: InboundKind::Message,
        content: text_blocks("settled"),
        timestamp: fixed_time(),
        correlation: Some("background-terminal:exec_1".to_owned()),
    };
    let first = store.accept_inbound(draft.clone()).expect("accept");
    assert_eq!(first.sequence.get(), 1);
    let retry = store.accept_inbound(draft).expect("retry");
    assert_eq!(retry.sequence, first.sequence);
    assert_eq!(retry.message_id, first.message_id);
    assert!(retry.retried);
    assert_eq!(store.load_pending().expect("load").len(), 1);

    // Adopt, then retry again: the retry still resolves to the same
    // acceptance and produces no new pending/canonical delivery.
    store
        .adopt_pending_batch(first.sequence, None)
        .expect("adopt");
    let after_adopt = store
        .accept_inbound(InboundDraft {
            message_id: Some(MessageId::new("background-exec_1-terminal")),
            source: UserSource::Runtime,
            kind: InboundKind::Message,
            content: text_blocks("settled"),
            timestamp: fixed_time(),
            correlation: Some("background-terminal:exec_1".to_owned()),
        })
        .expect("retry after adoption");
    assert_eq!(after_adopt.sequence, first.sequence);
    assert!(after_adopt.retried);
    assert!(
        store.load_pending().expect("load").is_empty(),
        "no duplicate pending delivery is manufactured"
    );
    assert_eq!(
        store.load_canonical().expect("load").len(),
        1,
        "the canonical delivery stays exactly-once"
    );
}

/// A failed acceptance returns no success and leaves no visible pending item
/// or consumed sequence.
#[test]
fn failed_acceptance_leaves_nothing() {
    let store = Arc::new(
        SqliteConversationStore::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory"),
    );
    // Empty content is rejected before any durable work.
    let empty = InboundDraft {
        content: Vec::new(),
        ..human("empty")
    };
    assert!(matches!(
        store.accept_inbound(empty),
        Err(ConversationStoreError::EmptyContent)
    ));
    // A producer-supplied duplicate message id is rejected and consumes
    // nothing.
    store.accept_inbound(human("ok")).expect("ok");
    let duplicate = InboundDraft {
        message_id: Some(MessageId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-1",
        )),
        ..human("duplicate")
    };
    assert!(matches!(
        store.accept_inbound(duplicate),
        Err(ConversationStoreError::DuplicateMessageId(_))
    ));
    assert_eq!(store.load_pending().expect("load").len(), 1);
    let next = store.accept_inbound(human("next")).expect("next");
    assert_eq!(
        next.sequence.get(),
        2,
        "no sequence was consumed by failures"
    );
}

fn tool_block(id: &str) -> MessageBlock {
    MessageBlock::Tool(ToolMessageBlock {
        occurrence: rustx::message::types::ToolCallOccurrenceRef::new(
            rustx::runtime::identity::MessageId::new("assistant-1"),
            rustx::message::types::ContentBlockIndex::new(0),
        ),
        id: MessageId::new(id),
        tool_call_id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-a"),
        result: ToolExecutionResult {
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: Vec::new(),
            duration_ms: 1,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }
        .into(),
    })
}

/// Issue #63 store identity (Finding 4): the durable database binds itself to
/// one `ConversationId` on first creation and rejects a reopen under a
/// different identity without mutating the existing data.
#[test]
fn store_identity_binds_on_create_and_rejects_a_mismatched_reopen() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");
    // First open binds the database to conv-A.
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_9daa9c30-9f88-76a8-833e-4cfe6b80c7ae"),
        &path,
    )
    .expect("open");
    store.accept_inbound(human("hi")).expect("accept");
    drop(store);
    // Reopen as conv-A succeeds with the original data intact.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_9daa9c30-9f88-76a8-833e-4cfe6b80c7ae"),
        &path,
    )
    .expect("reopen");
    assert_eq!(reopened.load_pending().expect("load").len(), 1);
    drop(reopened);
    // Reopen as conv-B is a typed failure.
    let mismatch = SqliteConversationStore::open(
        ConversationId::new("conv_530bdfb5-8243-79aa-8d17-20f3da5355fc"),
        &path,
    );
    assert!(matches!(
        mismatch,
        Err(ConversationStoreError::ConversationIdMismatch { stored, requested })
            if stored == ConversationId::new("conv_9daa9c30-9f88-76a8-833e-4cfe6b80c7ae") && requested == ConversationId::new("conv_530bdfb5-8243-79aa-8d17-20f3da5355fc")
    ));
    // No mutation: conv-A still owns its accepted pending item.
    let again = SqliteConversationStore::open(
        ConversationId::new("conv_9daa9c30-9f88-76a8-833e-4cfe6b80c7ae"),
        &path,
    )
    .expect("reopen A");
    assert_eq!(
        again.load_pending().expect("load").len(),
        1,
        "the rejected open mutated nothing"
    );
}

/// Issue #63 canonical adoption (Finding 2): the durable Message Ledger is a
/// complete ordered prefix — it preserves Assistant and Tool facts that occur
/// between two inbound adoption commits, not a filtered subsequence.
#[test]
fn canonical_ledger_preserves_intervening_assistant_and_tool_facts_across_reopen() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("open");
    // Initial canonical prefix.
    store
        .initialize(&[MessageBlock::User(
            rustx::message::types::UserMessageBlock {
                id: MessageId::new("msg-user-0"),
                content: text_blocks("start"),
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            },
        )])
        .expect("seed");
    // Inbound batch 1.
    store.accept_inbound(human("A")).expect("accept A");
    store
        .adopt_pending_batch(rustx::runtime::inbound::InboundSequence::new(1), None)
        .expect("adopt A");
    // Intervening canonical facts (assistant + tool) between the two
    // inbound adoptions, appended through the canonical durability seam.
    store
        .append_canonical(&MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("assistant-1"),
            content: vec![AssistantContentBlock::ToolCall(
                rustx::tools::types::ToolCall {
                    id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                    name: "alpha".into(),
                    arguments: serde_json::json!({}),
                },
            )],
        }))
        .expect("assistant");
    store.append_canonical(&tool_block("tool-1")).expect("tool");
    // Inbound batch 2.
    store.accept_inbound(human("B")).expect("accept B");
    store
        .adopt_pending_batch(rustx::runtime::inbound::InboundSequence::new(2), None)
        .expect("adopt B");
    drop(store);

    // Reopen: the durable ledger is the complete ordered prefix, never a
    // filtered subsequence.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    let canonical = reopened.load_canonical().expect("load canonical");
    let ids: Vec<String> = canonical
        .iter()
        .map(|block| rustx::conversation::message_id_of(block).into_string())
        .collect();
    assert_eq!(
        ids,
        vec![
            "msg-user-0",
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-1",
            "assistant-1",
            "tool-1",
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-inbound-2",
        ],
        "the durable ledger is the exact canonical ordering"
    );
    assert!(
        reopened.load_pending().expect("load pending").is_empty(),
        "both inbound batches were adopted exactly once"
    );
}

/// Issue #63 (seed identity): reopening an existing durable conversation
/// verifies that the re-supplied bootstrap initial messages equal the
/// persisted initial prefix instead of silently ignoring a mismatch.
#[test]
fn initialize_verifies_the_initial_history() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");
    let initial = [MessageBlock::User(
        rustx::message::types::UserMessageBlock {
            id: MessageId::new("msg-user-0"),
            content: text_blocks("start"),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        },
    )];
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("open");
    store.initialize(&initial).expect("seed");
    drop(store);

    // A matching re-supply is accepted.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    reopened.initialize(&initial).expect("matching seed");
    drop(reopened);

    // A mismatched re-supply is a typed failure, not a silent ignore.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    let mismatch = reopened.initialize(&[MessageBlock::User(
        rustx::message::types::UserMessageBlock {
            id: MessageId::new("msg-user-OTHER"),
            content: text_blocks("different"),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        },
    )]);
    assert!(matches!(
        mismatch,
        Err(ConversationStoreError::InitialHistoryMismatch)
    ));
}

/// A seeded lineage's parts land in their durable homes, history included.
///
/// `initialize_lineage` is the seam a Session clone/fork/tree uses, and its
/// whole reason for existing is that a conversation's canonical history, its
/// Surface projection, and the operations that produced that projection are
/// not the same set of facts. The seed below is a compacted source's shape —
/// a summary that is the *newest* Ledger row and the *only* active one, over
/// facts it retired — and the assertions are that the Ledger keeps all of
/// it, the Surface shows only what the history leaves active, the Surface
/// order is the history's rather than the Ledger's, and the seeded lineage
/// retains that history as its own.
#[test]
fn a_seeded_lineage_retains_projection_dependencies_after_source_deletion() {
    let user = |id: &str, text: &str| {
        MessageBlock::User(rustx::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: text_blocks(text),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    };
    let directory = tempdir().unwrap();
    let path = directory.path().join("source.sqlite");
    let source_id = ConversationId::generate();
    let source = SqliteConversationStore::open(source_id.clone(), &path).unwrap();
    let canonical = vec![
        user("retired-a", "A"),
        user("retired-b", "B"),
        user("live", "C"),
    ];
    source.initialize(&canonical).unwrap();
    let receipt = super::checkpoint(&source, "P1", 2, "earlier work, summarized");
    let destination_id = ConversationId::generate();
    let mut copied = receipt.checkpoint;
    copied.candidate.read_cut.conversation_id = destination_id.clone();
    copied.candidate.read_cut.journal = rustx::context::resources::JournalFrontier(0);
    copied.candidate.read_cut.transcript = rustx::durable::TranscriptCursor::new(0);
    copied.activation.destination_installation = Some(
        rustx::runtime::identity::LineageInstallationId::new("installation:copied"),
    );
    for item in &mut copied.candidate.items {
        match &mut item.message {
            rustx::context::checkpoint::CheckpointMessage::Original(reference) => {
                reference.conversation_id = destination_id.clone();
            }
            rustx::context::checkpoint::CheckpointMessage::Derived(derived) => {
                for reference in &mut derived.sources {
                    reference.conversation_id = destination_id.clone();
                }
            }
        }
    }
    copied.fingerprint = copied.candidate.fingerprint();
    let seed = LineageSeed::history(canonical.clone())
        .with_projections(vec![copied.clone()])
        .unwrap();
    let destination_path = directory.path().join("destination.sqlite");
    let destination =
        SqliteConversationStore::open(destination_id.clone(), &destination_path).unwrap();
    destination.initialize_lineage(&seed).unwrap();
    drop(source);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(destination.load_canonical().unwrap(), canonical);
    assert_eq!(
        destination.load_head().unwrap().active_message_ids,
        [MessageId::new("live")]
    );
    assert_eq!(destination.projection_head().unwrap().unwrap(), copied);
    assert_eq!(
        destination
            .projection_head()
            .unwrap()
            .unwrap()
            .activation
            .origin
            .conversation_id,
        source_id
    );
    destination.projected_history().unwrap();
    assert_eq!(
        destination.read_events(None, 64).unwrap().events,
        [] as [rustx::events::RuntimeEventEnvelope; 0]
    );
    drop(destination);
    let reopened = SqliteConversationStore::open(destination_id, &destination_path).unwrap();
    reopened.initialize(seed.canonical()).unwrap();
    assert_eq!(reopened.load_canonical().unwrap(), canonical);
    assert_eq!(reopened.projection_head().unwrap().unwrap(), copied);
    reopened.projected_history().unwrap();
}

/// A seeded Surface history that does not replay against its own Ledger is
/// refused. A store that accepted one would hold a retained operation log it
/// could never reconstruct.
#[test]
fn a_seeded_surface_history_must_replay_against_the_seeded_ledger() {
    let live = MessageBlock::User(rustx::message::types::UserMessageBlock {
        id: MessageId::new("msg-live"),
        content: text_blocks("C"),
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    });
    // An operation naming a fact the seeded Ledger does not carry.
    assert!(matches!(
        LineageSeed::replayed(
            vec![live.clone()],
            vec![SurfaceOp::Append {
                message_id: MessageId::new("msg-absent"),
            }]
        ),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    // A history that does not replay: the same message appended twice.
    assert!(matches!(
        LineageSeed::replayed(
            vec![live.clone()],
            vec![
                SurfaceOp::Append {
                    message_id: MessageId::new("msg-live"),
                },
                SurfaceOp::Append {
                    message_id: MessageId::new("msg-live"),
                },
            ]
        ),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert!(
        serde_json::from_value::<SurfaceOp>(
            serde_json::json!({"op":"replace","start":"a","end":"b","replacement":"summary"})
        )
        .is_err(),
        "Surface replacement is not an accepted durable operation"
    );
}

/// Replaying is necessary and not sufficient. `LineageSeed` is the public
/// durable authority a lineage copy is admitted through, so it has to refuse
/// every seed no sequence of durable transitions could have produced — not
/// only the ones that fail to project.
///
/// The pairing it enforces is the one the runtime commits: a canonical row
/// and the single Surface operation that introduces it are written in the
/// same transaction, so the Ledger in commit order *is* the identities the
/// history introduces in revision order. Both seeds below satisfy every
/// reference, replay cleanly to a well-formed Surface, and are still states
/// the store can never reach.
#[test]
fn a_seeded_lineage_must_introduce_its_ledger_in_ledger_order() {
    let user = |id: &str, text: &str| {
        MessageBlock::User(rustx::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: text_blocks(text),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    };

    // A Ledger ordered against its own history. Every reference resolves and
    // the replay yields [A, B], but the two rows were introduced in the
    // opposite order to the one the Ledger records, which no pair of commits
    // produces.
    assert!(
        matches!(
            LineageSeed::replayed(
                vec![user("msg-b", "B"), user("msg-a", "A")],
                vec![
                    SurfaceOp::Append {
                        message_id: MessageId::new("msg-a"),
                    },
                    SurfaceOp::Append {
                        message_id: MessageId::new("msg-b"),
                    },
                ]
            ),
            Err(ConversationStoreError::InvalidReference(_))
        ),
        "a seeded Ledger ordered against its own operation history is refused"
    );

    // A canonical row no operation introduces or retires. It replays fine —
    // the history never mentions it — and that is exactly the danger: it is
    // conversation state with no Surface provenance whatsoever, invisible to
    // the boundaries a later fork of this lineage reads, and fully visible to
    // everything that rebuilds from canonical history, the task list
    // included.
    assert!(
        matches!(
            LineageSeed::replayed(
                vec![user("msg-a", "A"), user("msg-orphan", "hidden")],
                vec![SurfaceOp::Append {
                    message_id: MessageId::new("msg-a"),
                }]
            ),
            Err(ConversationStoreError::InvalidReference(_))
        ),
        "a canonical row no Surface operation ever introduced is refused"
    );
}

/// Issue #63 bootstrap identity: the durable store records one immutable
/// bootstrap initial-history identity (exact message count + content
/// digest) at the first seed, and every reopen must re-supply an initial
/// history exactly equal to the original — never a shorter prefix, never
/// an empty replacement, never the same identities with changed content.
#[test]
fn initial_history_identity_is_exact() {
    let user = |id: &str, text: &str| {
        MessageBlock::User(rustx::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: text_blocks(text),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    };
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");
    let original = vec![user("msg-a", "A"), user("msg-b", "B")];

    // First bootstrap establishes the identity (and the seed rows).
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("open");
    store.initialize(&original).expect("first bootstrap");
    // Grow the durable Ledger beyond the bootstrap boundary, exactly as
    // live execution does (adopted inbound, assistant facts, ...).
    store.accept_inbound(human("C")).expect("accept C");
    store
        .adopt_pending_batch(rustx::runtime::inbound::InboundSequence::new(1), None)
        .expect("adopt C");
    drop(store);

    // Reopen with the exact original: accepted even though the Ledger has
    // grown past the bootstrap boundary.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    reopened
        .initialize(&original)
        .expect("the exact original initial history is accepted");

    // A shorter prefix is rejected: the boundary is not inferred from the
    // current Ledger.
    assert!(
        matches!(
            reopened.initialize(&original[..1]),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ),
        "a shorter prefix of the original bootstrap must be rejected"
    );
    // An empty replacement of a non-empty bootstrap is rejected.
    assert!(
        matches!(
            reopened.initialize(&[]),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ),
        "an empty replacement of a non-empty bootstrap must be rejected"
    );
    // The same identities with changed semantic content are rejected.
    assert!(
        matches!(
            reopened.initialize(&[user("msg-a", "changed"), user("msg-b", "B")]),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ),
        "changed content under the same identities must be rejected"
    );
    // A longer re-supply (original plus extra messages) is rejected.
    assert!(
        matches!(
            reopened.initialize(&[user("msg-a", "A"), user("msg-b", "B"), user("msg-c", "C")]),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ),
        "a superset of the original bootstrap must be rejected"
    );
    drop(reopened);
    // The exact original is still accepted after every rejected attempt:
    // a failed validation mutates nothing.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    reopened
        .initialize(&original)
        .expect("rejected validations never consume the identity");
}

/// Issue #63 bootstrap identity: an explicitly empty initial history is a
/// valid bootstrap, recorded distinctly from "never initialized" — a later
/// empty re-supply is accepted and a non-empty one is rejected.
#[test]
fn empty_initial_history_is_an_explicit_bootstrap_identity() {
    let user = |id: &str, text: &str| {
        MessageBlock::User(rustx::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: text_blocks(text),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    };
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");

    // First bootstrap with an explicitly empty initial history.
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("open");
    store
        .initialize(&[])
        .expect("an empty initial history is a valid bootstrap");
    drop(store);

    // Reopen: empty matches the recorded empty bootstrap exactly.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("reopen");
    reopened
        .initialize(&[])
        .expect("the recorded empty bootstrap accepts an empty re-supply");
    // A non-empty re-supply is rejected: "initialized empty" is not
    // "uninitialized".
    assert!(
        matches!(
            reopened.initialize(&[user("msg-a", "A")]),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ),
        "a non-empty re-supply over an empty bootstrap must be rejected"
    );
}

/// Issue #63 bootstrap identity: a canonical Ledger that exists without
/// its bootstrap identity fails closed — the initial-history boundary is
/// never guessed from the current Ledger content.
#[test]
fn ledger_without_bootstrap_identity_fails_closed() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("inbound.db");
    let store = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .expect("open");
    // Build canonical content without ever seeding (accepted + adopted
    // inbound appends to the Ledger directly).
    store.accept_inbound(human("A")).expect("accept A");
    store
        .adopt_pending_batch(rustx::runtime::inbound::InboundSequence::new(1), None)
        .expect("adopt A");
    assert_eq!(store.load_canonical().expect("load").len(), 1);

    // A first seed over an orphan Ledger cannot establish an exact
    // bootstrap boundary: it fails closed instead of guessing.
    assert!(
        matches!(
            store.initialize(&[]),
            Err(ConversationStoreError::Storage(_))
        ),
        "an orphan canonical Ledger fails closed"
    );
}

/// Issue #63 (correlation identity): reusing an idempotency key with a
/// conflicting semantic payload is a typed conflict, never a silent return of
/// the original acceptance.
#[test]
fn correlation_conflict_is_rejected_typed() {
    let store = Arc::new(
        SqliteConversationStore::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory"),
    );
    let base = InboundDraft {
        message_id: Some(MessageId::new("background-exec_1-terminal")),
        source: UserSource::Runtime,
        kind: InboundKind::Message,
        content: text_blocks("settled"),
        timestamp: fixed_time(),
        correlation: Some("background-terminal:exec_1".to_owned()),
    };
    store.accept_inbound(base.clone()).expect("accept");
    let conflict = store
        .accept_inbound(InboundDraft {
            content: text_blocks("different payload"),
            ..base.clone()
        })
        .expect_err("conflicting payload must be rejected");
    assert!(matches!(
        conflict,
        ConversationStoreError::CorrelationConflict { ref correlation } if correlation == "background-terminal:exec_1"
    ));
    // The original acceptance is unchanged.
    assert_eq!(store.load_pending().expect("load").len(), 1);
}

/// The remaining restart gate is structural: an incomplete tool turn fails
/// closed, while durable Surface compaction history is safe to reopen.
#[test]
fn recovery_safety_fails_closed_on_incomplete_or_compacted_prefixes() {
    use rustx::conversation::recovery_safety;
    let user = |id: &str| {
        MessageBlock::User(rustx::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: text_blocks("hi"),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: Some(fixed_time()),
        })
    };
    let assistant = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("assistant-1"),
        content: vec![AssistantContentBlock::ToolCall(
            rustx::tools::types::ToolCall {
                id: rustx::runtime::identity::ToolCallId::new("call-1"),
                tool_id: rustx::runtime::identity::ToolId::new("tool-a"),
                name: "alpha".to_owned(),
                arguments: serde_json::json!({}),
            },
        )],
    });
    let tool = tool_block("call-1");

    // Complete tool group is safe.
    recovery_safety(&[user("u0"), assistant.clone(), tool.clone()]).expect("complete is safe");

    // Incomplete tool tail fails closed.
    assert!(matches!(
        recovery_safety(&[user("u0"), assistant.clone()]),
        Err(rustx::conversation::RecoverySafetyError::IncompleteToolTurn { .. })
    ));

    assert!(serde_json::from_value::<MessageBlock>(serde_json::json!({"role":"user","id":"summary","source":"runtime","kind":{"compaction_summary":{}},"content":[]})).is_err());
}

// WEB-06: sequential claim/mutation outcomes and concurrent mutation CAS.
// Forced concurrent claim/mutation writer orders live in
// durable::sqlite::inbox::tests::pending_transaction; these public-contract tests
// require no test hooks. No mailbox, transport, or browser mutex is involved.
fn pending_ref(item: &AcceptedInbound) -> rustx::durable::PendingInboundRef {
    rustx::durable::PendingInboundRef {
        sequence: item.sequence,
        revision: 0,
    }
}

#[test]
fn mutation_edit_before_claim_uses_committed_content_and_exact_obligation() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, _) = file_store();
    let accepted = store.accept_inbound(human("old")).unwrap();
    let selection = store.select_pending_batch().unwrap().unwrap();
    assert!(matches!(
        store.edit_pending(&pending_ref(&accepted), "edited"),
        Ok(Outcome::Applied { .. })
    ));
    let receipt = store
        .adopt_pending_batch(selection.watermark, None)
        .unwrap();
    assert_eq!(receipt.items[0].message.content, text_blocks("edited"));
    assert_eq!(receipt.items[0].revision, 1);
    assert_eq!(
        store.load_canonical().unwrap(),
        vec![MessageBlock::User(receipt.items[0].message.clone())]
    );
    let events = store.read_events(None, 64).unwrap().events;
    assert!(events.iter().any(|event| matches!(&event.event, rustx::events::types::RuntimeEvent::InboundTurnAdopted { message_ids } if message_ids == &vec![accepted.message_id.clone()])));
}

#[test]
fn mutation_claim_before_edit_or_remove_is_permanently_stale() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, _) = file_store();
    let accepted = store.accept_inbound(human("original")).unwrap();
    store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let before = store.load_canonical().unwrap();
    assert_eq!(
        store.edit_pending(&pending_ref(&accepted), "replacement"),
        Ok(Outcome::NotPending)
    );
    assert_eq!(
        store.remove_pending(&pending_ref(&accepted)),
        Ok(Outcome::NotPending)
    );
    assert_eq!(store.load_canonical().unwrap(), before);
}

#[test]
fn mutation_remove_after_selection_excludes_obligation_and_transcript() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, _) = file_store();
    let removed = store.accept_inbound(human("remove")).unwrap();
    let retained = store.accept_inbound(human("retain")).unwrap();
    let selection = store.select_pending_batch().unwrap().unwrap();
    assert!(matches!(
        store.remove_pending(&pending_ref(&removed)),
        Ok(Outcome::Applied { .. })
    ));
    let receipt = store
        .adopt_pending_batch(selection.watermark, None)
        .unwrap();
    assert_eq!(receipt.items.len(), 1);
    assert_eq!(receipt.items[0].message_id, retained.message_id);
    let events = store.read_events(None, 64).unwrap().events;
    assert!(events.iter().any(|event| matches!(&event.event, rustx::events::types::RuntimeEvent::InboundTurnAdopted { message_ids } if message_ids == &vec![retained.message_id.clone()])));
    let page = store.load_transcript_page(None, 64).unwrap();
    assert!(!format!("{page:?}").contains(removed.message_id.as_str()));
}

#[test]
fn mutation_remove_entire_selection_claims_nothing_and_creates_no_obligation() {
    let (store, _) = file_store();
    let accepted = store.accept_inbound(human("remove")).unwrap();
    let selection = store.select_pending_batch().unwrap().unwrap();
    store.remove_pending(&pending_ref(&accepted)).unwrap();
    assert_eq!(
        store
            .adopt_pending_batch(selection.watermark, None)
            .unwrap()
            .items,
        [] as [rustx::durable::PendingInboundItem; 0]
    );
    assert_eq!(
        store.read_events(None, 64).unwrap().events,
        [] as [rustx::events::RuntimeEventEnvelope; 0]
    );
    assert_eq!(
        store.load_canonical().unwrap(),
        [] as [rustx::message::MessageBlock; 0]
    );
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [rustx::durable::PendingInboundItem; 0]
    );
    assert_eq!(
        store.load_transcript_page(None, 64).unwrap().entries,
        [] as [rustx::durable::TranscriptEntry; 0]
    );
}

#[test]
fn mutation_competing_edits_have_one_cas_winner_across_connections() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, path) = file_store();
    let accepted = store.accept_inbound(human("old")).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let threads: Vec<_> = ["A", "B"]
        .into_iter()
        .map(|text| {
            let store = SqliteConversationStore::open(
                ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
                &path,
            )
            .unwrap();
            let barrier = barrier.clone();
            let expected = pending_ref(&accepted);
            std::thread::spawn(move || {
                barrier.wait();
                store.edit_pending(&expected, text).unwrap()
            })
        })
        .collect();
    barrier.wait();
    let outcomes: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(result, Outcome::Applied { .. }))
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| **result == Outcome::Conflict)
            .count(),
        1
    );
    assert_eq!(store.load_pending().unwrap()[0].revision, 1);
}

#[test]
fn mutation_edit_remove_and_duplicate_remove_obey_cas_order() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    for edit_first in [true, false] {
        let (store, _) = file_store();
        let accepted = store.accept_inbound(human("old")).unwrap();
        let expected = pending_ref(&accepted);
        if edit_first {
            assert!(matches!(
                store.edit_pending(&expected, "edited"),
                Ok(Outcome::Applied { .. })
            ));
            assert_eq!(store.remove_pending(&expected), Ok(Outcome::Conflict));
            let updated = rustx::durable::PendingInboundRef {
                revision: 1,
                ..expected.clone()
            };
            assert!(matches!(
                store.remove_pending(&updated),
                Ok(Outcome::Applied { .. })
            ));
        } else {
            assert!(matches!(
                store.remove_pending(&expected),
                Ok(Outcome::Applied { .. })
            ));
            assert_eq!(
                store.edit_pending(&expected, "edited"),
                Ok(Outcome::NotPending)
            );
        }
        assert_eq!(store.remove_pending(&expected), Ok(Outcome::NotPending));
        let later = store
            .accept_inbound(InboundDraft {
                message_id: Some(accepted.message_id.clone()),
                ..human("later")
            })
            .unwrap();
        assert!(later.sequence > expected.sequence);
        assert_eq!(
            store.edit_pending(&expected, "stale"),
            Ok(Outcome::NotPending)
        );
        assert_eq!(store.load_pending().unwrap()[0].message, later.message);
    }
}

#[test]
fn mutation_response_loss_and_reopen_expose_exact_committed_outcome() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, path) = file_store();
    let edited = store.accept_inbound(human("old")).unwrap();
    let removed = store.accept_inbound(human("gone")).unwrap();
    // Commit, deliberately discard responses, then destroy process-local owners.
    let _ = store
        .edit_pending(&pending_ref(&edited), "durable")
        .unwrap();
    let _ = store.remove_pending(&pending_ref(&removed)).unwrap();
    drop(store);
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .unwrap();
    let pending = reopened.load_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message.content, text_blocks("durable"));
    assert_eq!(pending[0].revision, 1);
    assert_eq!(
        reopened.edit_pending(&pending_ref(&edited), "replay"),
        Ok(Outcome::Conflict)
    );
    assert_eq!(
        reopened.remove_pending(&pending_ref(&removed)),
        Ok(Outcome::NotPending)
    );
}

#[test]
fn mutation_failed_sql_transaction_changes_neither_payload_nor_revision() {
    let (store, path) = file_store();
    let accepted = store.accept_inbound(human("old")).unwrap();
    let connection = rusqlite::Connection::open(path).unwrap();
    connection.execute_batch("CREATE TRIGGER reject_pending_update AFTER UPDATE ON submissions WHEN OLD.channel='inbound' BEGIN SELECT RAISE(ABORT, 'test rollback'); END;").unwrap();
    assert!(
        store
            .edit_pending(&pending_ref(&accepted), "never committed")
            .is_err()
    );
    let pending = store.load_pending().unwrap();
    assert_eq!(pending[0].message, accepted.message);
    assert_eq!(pending[0].revision, 0);
}

#[test]
fn mutation_exact_identity_isolates_conversations_and_edits_text_blocks() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, _) = file_store();
    let other = SqliteConversationStore::in_memory(ConversationId::new(
        "conv_d9298a10-d1b0-7358-87dc-4bd85dac641b",
    ))
    .unwrap();
    // The reference is an occurrence inside the Store's authority, not a
    // cross-conversation bearer token. Advance A with a genuine removed
    // occurrence so its selected sequence is absent from B's native inbox.
    let prior = store.accept_inbound(human("prior A occurrence")).unwrap();
    assert!(matches!(
        store.remove_pending(&pending_ref(&prior)),
        Ok(Outcome::Applied { .. })
    ));
    let accepted = store.accept_inbound(human("A")).unwrap();
    let other_accepted = other.accept_inbound(human("B")).unwrap();
    assert_ne!(accepted.sequence, other_accepted.sequence);
    assert_eq!(
        other.remove_pending(&pending_ref(&accepted)),
        Ok(Outcome::NotPending)
    );
    assert_eq!(
        other.load_pending().unwrap()[0].message,
        other_accepted.message
    );
    assert_eq!(store.load_pending().unwrap()[0].message, accepted.message);
    let blocks = store
        .accept_inbound(InboundDraft {
            content: [text_blocks("first"), text_blocks("second")].concat(),
            ..human("unused")
        })
        .unwrap();
    assert!(matches!(
        store.edit_pending(&pending_ref(&blocks), "replacement"),
        Ok(Outcome::Applied { .. })
    ));
    let pending = store.load_pending().unwrap();
    assert_eq!(pending[1].sequence, blocks.sequence);
    assert_eq!(pending[1].message_id, blocks.message_id);
    assert_eq!(pending[1].revision, 1);
    assert_eq!(pending[1].message.content, text_blocks("replacement"));
    let notification = store
        .accept_inbound(runtime("background finished"))
        .unwrap();
    assert_eq!(
        store.remove_pending(&pending_ref(&notification)),
        Ok(Outcome::InvalidItem)
    );
    assert!(matches!(
        other.remove_pending(&pending_ref(&other_accepted)),
        Ok(Outcome::Applied { .. })
    ));
    assert_eq!(
        other.load_pending().unwrap(),
        [] as [rustx::durable::PendingInboundItem; 0]
    );
    assert_eq!(store.load_pending().unwrap()[0].message, accepted.message);
}

#[test]
fn mutation_concurrent_edit_remove_and_two_removes_have_one_winner() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    for edit in [true, false] {
        let (store, path) = file_store();
        let accepted = store.accept_inbound(human("old")).unwrap();
        let other = SqliteConversationStore::open(
            ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            &path,
        )
        .unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let contender = {
            let barrier = barrier.clone();
            let expected = pending_ref(&accepted);
            std::thread::spawn(move || {
                barrier.wait();
                if edit {
                    other.edit_pending(&expected, "edited")
                } else {
                    other.remove_pending(&expected)
                }
                .unwrap()
            })
        };
        barrier.wait();
        let first = store.remove_pending(&pending_ref(&accepted)).unwrap();
        let second = contender.join().unwrap();
        assert_eq!(
            [&first, &second]
                .into_iter()
                .filter(|result| matches!(result, Outcome::Applied { .. }))
                .count(),
            1
        );
        assert!(matches!(
            first,
            Outcome::Applied { .. } | Outcome::Conflict | Outcome::NotPending
        ));
        assert!(matches!(
            second,
            Outcome::Applied { .. } | Outcome::NotPending
        ));
    }
}

#[test]
fn mutation_uploaded_reference_is_never_flattened_by_text_edit() {
    use rustx::durable::PendingMutationOutcome as Outcome;
    let (store, _) = file_store();
    let mut draft = human("keep upload");
    draft.content.push(UserContentBlock::UploadedFile(
        rustx::message::content::UploadedFileRef {
            batch_id: "session-owned-batch".into(),
            name: "report.pdf".into(),
        },
    ));
    let accepted = store.accept_inbound(draft).unwrap();
    assert_eq!(
        store.edit_pending(&pending_ref(&accepted), "unsafe"),
        Ok(Outcome::InvalidItem)
    );
    assert_eq!(store.load_pending().unwrap()[0].message, accepted.message);
}
