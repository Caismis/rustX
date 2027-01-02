//! A [`Session`] binds operations to one conversation in a Session database.
//! Producers receive focused inbound and interaction audit capabilities.
//!
//! # Pending inbound linearization points
//!
//! 1. **Acceptance**: [`crate::Session::accept_inbound`] commits the sequence
//!    allocation, the pending record, and any correlation/idempotency state
//!    in one transaction. Success is reported only after that commit.
//! 2. **Adoption**: [`crate::Session::adopt_pending_batch`] atomically
//!    reads current rows through the watermark, appends them to the canonical
//!    Ledger/Surface, constructs their exact answer obligation, and removes
//!    pending records. Its committed receipt is the only post-claim payload.
//! 3. **Mutation**: exact pending edit/remove compare occurrence and revision
//!    inside a durable transaction ordered against adoption. Removal also
//!    retires the pending transcript reference; canonical history is immutable.
//!
//! Admission binds one output generation. While it is open the timer can
//! checkpoint a partial response. The ordinary completion transaction
//! accepts the message, records the outcome and retires pending chunks together.

#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod artifacts;
pub mod auxiliary;
pub mod background_facts;
pub mod compaction_coverage;
pub mod context_resources;
pub mod contribution;
pub mod history;
pub mod hooks;
pub mod inbound;
pub mod inbox;
pub mod lineage_remap;
pub mod model;
pub use model::snapshot::{CodeModeState, DirectDeclarations};
pub mod canonical;
pub mod claim;
pub mod error;
pub mod journal;
pub mod observation;
pub mod presentation;
pub mod preview;
pub mod process_death;
pub mod projection;
pub mod read_layout;
pub mod reading;
mod records;
pub mod recovery;
pub mod request;
pub mod scheduler;
pub mod script;
pub mod sqlite;
pub mod stream;
pub mod subagent_facts;
pub mod trace;
pub mod wait;
pub mod work;
pub mod workflow;
pub mod working_set;

pub use auxiliary::{
    AuxiliaryCallStartCommit, AuxiliaryRequestStartCommit, AuxiliaryRetryCommit,
    AuxiliarySettlementCommit, AuxiliaryWriteFailure,
};
pub use history::{
    CanonicalHistoryPage, CanonicalHistoryRecord, CanonicalHistoryTailPage, CompactionRetirement,
    ConversationHistoryScope, LineageSegment, PhysicalConversationLineage, PhysicalMessageRecord,
    PhysicalMessageScanPage, RetiredPartition, RetiredTailStatus,
};
pub use inbox::{
    AcceptedInbound, AdoptedBatch, ConversationInteractionAudit, GoalObservationReceipt,
    InboundDraft, PeerAnswer, PeerReceipt, PendingBatch, PendingInboundItem, PendingInboundRef,
    PendingMutationOutcome, PendingObservationReceipt, PendingSteerScope, canonical_block,
};
#[cfg(any(test, feature = "test-hooks"))]
pub use sqlite::conversation_store_opens_on_this_thread;
pub use sqlite::{Session, SessionReader, TurnStep, conversation_store_open_count};

pub use canonical::{
    CanonicalMessagePage, CanonicalObservationBatch, CanonicalRawToolArguments,
    DurableConversationHead, InspectionSeed, LineageSeed, NativeTodoObservation,
    SurfaceUserMessageBoundary, SurfaceUserMessageBoundaryPage, TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT,
    TRANSCRIPT_PAGE_LIMIT_MAX, TranscriptCommitReceipt, TranscriptEntry, TranscriptItem,
    TranscriptPage, TranscriptSnapshotCut, TranscriptTool,
};
pub use journal::{EventPage, PrivateAgentAuthority};

pub use error::StoreError;
pub use request::{
    ContributionEmissionLookup, ContributionEmissionRecord, ModelTurnStartCommit,
    RequestSnapshotPage, StatusObservationSource,
};
pub use stream::AbortedPublication;

pub mod response;
pub mod response_completed;

pub use canonical::{
    CodeModeStore, CodeModeStoreCommit, CodeModeStoreHistory, CommittedModelTurn,
    CommittedModelTurnBoundary, ModelTurnSettlement, TextOutcome, ToolOrder, ToolOutput, ToolRound,
    TurnOutcome,
};
