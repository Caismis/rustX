//! Force both claim/mutation orders through the real Session writer. A probe
//! holds the first transaction while the second batch reaches the writer queue.

use crate::sqlite::*;
use crate::{CanonicalStore, InboxStore, JournalStore};
use crate::{InboundDraft, TranscriptItem};
use chrono::TimeZone;
use chrono::Utc;
use rustx_types::events::types::RuntimeEvent;
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{InboundKind, MessageBlock, UserContentBlock, UserSource};
use rustx_types::runtime::identity::ConversationId;
use std::sync::Arc;

use std::path::Path;

use crate::inbound::InboundSequence;

use crate::PendingInboundItem;

use crate::{PendingInboundRef, PendingMutationOutcome};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum Operation {
    Edit,
    Remove,
    Claim,
}

pub enum Outcome {
    Mutation(PendingMutationOutcome),
    Claimed(Vec<PendingInboundItem>),
}

impl Operation {
    fn probe(self, store: &SqliteConversationStore, probe: impl FnOnce() + Send + 'static) {
        let slot = match self {
            Self::Edit | Self::Remove => &store.pending_mutation_transaction_probe,
            Self::Claim => &store.pending_adoption_transaction_probe,
        };
        *slot.lock().unwrap() = Some(Box::new(probe));
    }

    fn run(
        self,
        store: &SqliteConversationStore,
        expected: &PendingInboundRef,
        watermark: InboundSequence,
    ) -> Outcome {
        match self {
            Self::Edit => Outcome::Mutation(store.edit_pending(expected, "edited").unwrap()),
            Self::Remove => Outcome::Mutation(store.remove_pending(expected).unwrap()),
            Self::Claim => {
                Outcome::Claimed(store.adopt_pending_batch(watermark, None).unwrap().items)
            }
        }
    }
}

pub fn force_writer_order(
    first: Arc<SqliteConversationStore>,
    second: Arc<SqliteConversationStore>,
    first_operation: Operation,
    second_operation: Operation,
    expected: PendingInboundRef,
    watermark: InboundSequence,
) -> (Outcome, Outcome) {
    assert!(!Arc::ptr_eq(&first.conn, &second.conn));
    let (acquired, owner_acquired) = mpsc::channel();
    let (release, owner_release) = mpsc::channel();
    first_operation.probe(&first, move || {
        acquired.send(()).unwrap();
        owner_release.recv().unwrap();
    });
    let first_expected = expected.clone();
    let owner = std::thread::spawn(move || first_operation.run(&first, &first_expected, watermark));
    let guard = Duration::from_secs(20);
    owner_acquired.recv_timeout(guard).unwrap();

    let (enqueued, queued) = mpsc::channel();
    let (entered, body) = mpsc::channel();
    second_operation.probe(&second, move || entered.send(()).unwrap());
    let contender = std::thread::spawn(move || {
        writer::ENQUEUED.set(Some(Box::new(move || enqueued.send(()).unwrap())));
        second_operation.run(&second, &expected, watermark)
    });
    queued.recv_timeout(guard).unwrap();
    assert_eq!(body.try_recv(), Err(mpsc::TryRecvError::Empty));
    release.send(()).unwrap();
    let first_outcome = owner.join().unwrap();
    body.recv_timeout(guard).unwrap();
    (first_outcome, contender.join().unwrap())
}

pub fn draft(text: &str) -> InboundDraft {
    InboundDraft {
        message_id: None,
        source: UserSource::Human,
        kind: InboundKind::Message,
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        timestamp: Utc.with_ymd_and_hms(2026, 9, 16, 12, 0, 0).unwrap(),
        correlation: None,
    }
}

pub fn claim_mutation_race(mutation: Operation, claim_first: bool, retain_another: bool) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pending.db");
    let first = Arc::new(
        SqliteConversationStore::open(
            ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9"),
            &path,
        )
        .unwrap(),
    );
    let second = Arc::new(
        SqliteConversationStore::open(
            ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9"),
            &path,
        )
        .unwrap(),
    );
    let accepted = first.accept_inbound(draft("original")).unwrap();
    if retain_another {
        first.accept_inbound(draft("retained")).unwrap();
    }
    // Deliberately retain the pre-mutation selection: only its finite watermark
    // is passed to claim. It must never supply post-commit content or membership.
    let selected = first.select_pending_batch().unwrap().unwrap();
    let expected = PendingInboundRef {
        sequence: accepted.sequence,

        revision: 0,
    };
    let (first_operation, second_operation) = if claim_first {
        (Operation::Claim, mutation)
    } else {
        (mutation, Operation::Claim)
    };
    let (first_outcome, second_outcome) = force_writer_order(
        first.clone(),
        second.clone(),
        first_operation,
        second_operation,
        expected,
        selected.watermark,
    );
    let (claim, mutation_outcome) = if claim_first {
        (first_outcome, second_outcome)
    } else {
        (second_outcome, first_outcome)
    };
    let Outcome::Claimed(receipt) = claim else {
        panic!("claim receipt")
    };
    let Outcome::Mutation(outcome) = mutation_outcome else {
        panic!("mutation outcome")
    };
    if claim_first {
        assert_eq!(outcome, PendingMutationOutcome::NotPending);
    } else {
        assert!(
            matches!(outcome, PendingMutationOutcome::Applied { read_cut, .. } if read_cut.mutation_revision == 1)
        );
    }

    let mut expected_receipt = selected.items.clone();
    if !claim_first {
        match mutation {
            Operation::Edit => {
                expected_receipt[0].message.content = draft("edited").content;
                expected_receipt[0].revision = 1;
            }
            Operation::Remove => {
                expected_receipt.remove(0);
            }
            Operation::Claim => unreachable!(),
        }
    }
    for item in &mut expected_receipt {
        assert!(item.transcript_cursor.is_none());
        item.transcript_cursor = Some(
            first
                .message_transcript_cursor(&item.message_id)
                .unwrap()
                .unwrap(),
        );
    }
    // Full equality covers occurrence identity, order, content, revision, cursor
    // and correlation; the old selected payload cannot leak into the receipt.
    assert_eq!(receipt, expected_receipt);
    assert_claim_read_models(&first, &second, &receipt, &path);
}

pub fn assert_claim_read_models(
    first: &SqliteConversationStore,
    second: &SqliteConversationStore,
    receipt: &[PendingInboundItem],
    path: &Path,
) {
    let canonical: Vec<_> = receipt
        .iter()
        .map(|item| MessageBlock::User(item.message.clone()))
        .collect();
    let ids: Vec<_> = receipt.iter().map(|item| item.message_id.clone()).collect();
    assert_eq!(first.load_canonical().unwrap(), canonical);
    let head = first.load_head().unwrap();
    assert_eq!(head.active_message_ids, ids);
    assert_eq!(
        first.load_surface_snapshot(head.revision).unwrap(),
        canonical
    );
    let obligations: Vec<_> = first
        .read_events(None, 64)
        .unwrap()
        .events
        .into_iter()
        .map(|event| {
            let RuntimeEvent::InboundTurnAdopted { message_ids } = event.event else {
                panic!("unexpected journal event")
            };
            message_ids
        })
        .collect();
    assert_eq!(obligations, if ids.is_empty() { vec![] } else { vec![ids] });
    assert_eq!(
        first.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
    assert_eq!(
        second.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
    let transcript = first.load_transcript_page(None, 64).unwrap();
    assert_eq!(transcript.entries.len(), receipt.len());
    for (index, (entry, item)) in transcript.entries.iter().zip(receipt).enumerate() {
        assert_eq!(item.transcript_cursor, Some(entry.cursor));
        assert_eq!(entry.cursor.get(), index as u64 + 1);
        assert_eq!(
            first.message_transcript_cursor(&item.message_id).unwrap(),
            Some(entry.cursor)
        );
        assert_eq!(
            entry.item,
            TranscriptItem::Message {
                message: MessageBlock::User(item.message.clone())
            }
        );
    }
    // Reopen to assert only committed facts survived; stale remove did not
    // delete canonical transcript state, successful remove left no phantom row.
    let reopened = SqliteConversationStore::open(
        ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9"),
        path,
    )
    .unwrap();
    assert_eq!(reopened.load_canonical().unwrap(), canonical);
    assert_eq!(reopened.load_transcript_page(None, 64).unwrap(), transcript);
    assert_eq!(
        reopened.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
}

#[test]
fn sqlite_writer_edit_wins_before_claim() {
    claim_mutation_race(Operation::Edit, false, false);
}

#[test]
fn sqlite_writer_claim_wins_before_edit() {
    claim_mutation_race(Operation::Edit, true, false);
}

#[test]
fn sqlite_writer_remove_wins_before_claim() {
    claim_mutation_race(Operation::Remove, false, false);
}

#[test]
fn sqlite_writer_remove_wins_before_claim_with_retained_occurrence() {
    claim_mutation_race(Operation::Remove, false, true);
}

#[test]
fn sqlite_writer_claim_wins_before_remove() {
    claim_mutation_race(Operation::Remove, true, false);
}
