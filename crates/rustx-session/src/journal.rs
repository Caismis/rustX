//! Event Journal.

use rustx_events::types::RuntimeEventEnvelope;

/// Builds the ownership fact for the Job handle the store allocates.
pub type BackgroundOwnership =
    Box<dyn FnOnce(rustx_identity::JobId) -> RuntimeEventEnvelope + Send>;

/// A page of durable Event Journal envelopes.
#[derive(Debug, Clone, PartialEq)]
pub struct EventPage {
    /// Events in stable conversation sequence order.
    pub events: Vec<RuntimeEventEnvelope>,
    /// The last event sequence in this page, when non-empty.
    pub next_sequence: Option<u64>,
}

/// The Event Journal domain of the conversation Store: validated execution
/// facts, private Agent authority captured with its admission, and bounded
/// Journal reads for presentation consumers.
/// Private executable authority and every captured credential share one row.
/// This type is never included in `RuntimeEvent`, projections or archives.
///
/// The authority document itself is opaque to the journal: its schema is owned
/// by the runtime that composed it, while the journal owns atomic persistence
/// of the document together with the credential escrow of that admission.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateAgentAuthority {
    /// The complete serialized authority document produced by the owner.
    pub authority: serde_json::Value,
    /// Process credentials escrowed alongside the admission.
    pub credentials: Vec<(String, String)>,
}
