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
//! Recovery closes any live generations left without canonical acceptance.

// Workspace-internal crates: error and panic conditions are documented in
// prose rather than `# Errors`/`# Panics` sections, and blanket must_use on
// internal APIs adds noise without callers.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod coalescer;
pub mod frame;

pub use coalescer::{CoalescePolicy, PublicationCoalescer};
pub use frame::{
    PublicationFrame, PublicationFrameReceipt, PublicationPayload, PublicationSettlement,
    PublicationStreamRecord, PublicationStreamStart,
};
