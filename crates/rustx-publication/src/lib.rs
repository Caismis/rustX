//! Live model output and its durable settlement.
//!
//! [`PublicationCoalescer`] groups model deltas for watchers. Its oldest
//! buffered frame sets a 100 ms release deadline. Size and structural
//! boundaries can also release frames. Watchers can read released content
//! from memory while the request is open.
//!
//! The next Conversation write carries the held prefix. A one-second timer
//! checkpoints it if the generation stays open. Process death can therefore
//! discard output a watcher saw after the last checkpoint.
//!
//! On ordinary acceptance, one transaction records the provider outcome,
//! closes publication and commits the canonical Assistant message. It consumes
//! the held prefix directly. Accepted tool proposals can acquire a durable
//! execution start in that transaction when authorization is complete.
//!
//! Recovery can settle a checkpointed stream as a [`PublicationAudit`]. An
//! open stream produces an incomplete audit of its durable prefix. A stream
//! with a durable terminal and no canonical acceptance produces an unaccepted
//! audit. [`carryover`] defines when an eligible later request can include
//! content from an unresolved audit.

// Workspace-internal crates: error and panic conditions are documented in
// prose rather than `# Errors`/`# Panics` sections, and blanket must_use on
// internal APIs adds noise without callers.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod carryover;
pub mod coalescer;
pub mod frame;

pub use carryover::{
    MAX_CARRYOVER_TEXTUAL_BLOCK_BYTES, MAX_CARRYOVER_TOOL_ARGUMENT_BYTES,
    MAX_UNRESOLVED_OUTPUT_CARRYOVER_BYTES, render_unresolved_output_carryover,
    select_unresolved_output_source,
};
pub use coalescer::{CoalescePolicy, PublicationCoalescer};
pub use frame::{
    PublicationAudit, PublicationAuditBlock, PublicationAuditKind, PublicationFrame,
    PublicationFrameReceipt, PublicationPayload, PublicationSettlement, PublicationStreamRecord,
    PublicationStreamStart, consolidate_audit_content,
};
