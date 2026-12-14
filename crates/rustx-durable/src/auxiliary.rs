//! Typed semantic-transition results for auxiliary model Calls.
//!
//! The Store owns the transitions. These receipts expose committed Journal
//! facts and bounded audit projections without introducing an executor,
//! scheduler, or retry policy.

use crate::ConversationStoreError;
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::model::auxiliary::{
    AuxiliaryCallAudit, AuxiliaryCommitDisposition, AuxiliaryRequestAudit,
};
use rustx_types::runtime::identity::{AuxiliaryCallId, EventId, RequestId};

/// Native-only permission to bind an automatic Title admission to its exact source.
/// Public for Store implementations; construction remains with the native Session owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuxiliaryTitleSourceBinding {
    pub conversation_id: rustx_types::runtime::identity::ConversationId,
    pub message_id: rustx_types::runtime::identity::MessageId,
    pub position: u64,
    pub text: String,
}
impl AuxiliaryTitleSourceBinding {
    #[must_use]
    pub fn new(source: &crate::store::canonical::FirstHumanSource) -> Option<Self> {
        (source.local && source.text.is_some()).then(|| Self {
            conversation_id: source.conversation_id.clone(),
            message_id: source.message_id.clone(),
            position: source.position,
            text: source.text.clone().expect("usable source text"),
        })
    }
}

/// Receipt of one durable auxiliary Call start.
#[derive(Debug, Clone, PartialEq)]
pub struct AuxiliaryCallStartCommit {
    pub disposition: AuxiliaryCommitDisposition,
    pub call: AuxiliaryCallAudit,
    pub event: RuntimeEventEnvelope,
}

/// Receipt of one durable auxiliary physical-request start.
#[derive(Debug, Clone, PartialEq)]
pub struct AuxiliaryRequestStartCommit {
    pub disposition: AuxiliaryCommitDisposition,
    pub request: AuxiliaryRequestAudit,
    pub event: RuntimeEventEnvelope,
}

/// Receipt of one atomic request-terminal and Call settlement.
#[derive(Debug, Clone, PartialEq)]
pub struct AuxiliarySettlementCommit {
    pub disposition: AuxiliaryCommitDisposition,
    pub request: Option<AuxiliaryRequestAudit>,
    pub call: AuxiliaryCallAudit,
    pub request_terminal: Option<RuntimeEventEnvelope>,
    pub call_settled: RuntimeEventEnvelope,
}

/// Receipt of an atomic failed request and scheduled retry; the Call stays active.
#[derive(Debug, Clone, PartialEq)]
pub struct AuxiliaryRetryCommit {
    pub disposition: AuxiliaryCommitDisposition,
    pub request: AuxiliaryRequestAudit,
    pub request_terminal: RuntimeEventEnvelope,
    pub retry_scheduled: RuntimeEventEnvelope,
}

/// Typed outcome of an auxiliary semantic write.
#[derive(Debug)]
pub enum AuxiliaryWriteFailure {
    /// Explicit rollback or SQLite-proven auto-rollback completed, or no write began.
    /// This establishes transaction certainty only; `error` retains its cause.
    KnownNotCommitted { error: ConversationStoreError },
    /// Commit or rollback failed; the physical transaction outcome is unknown.
    Unknown { error: ConversationStoreError },
}

impl AuxiliaryWriteFailure {
    #[must_use]
    pub fn known(error: ConversationStoreError) -> Self {
        Self::KnownNotCommitted { error }
    }

    #[must_use]
    pub fn unknown(error: ConversationStoreError) -> Self {
        Self::Unknown { error }
    }

    /// Returns the underlying Store error without changing commit evidence.
    #[must_use]
    pub fn error(&self) -> &ConversationStoreError {
        match self {
            Self::KnownNotCommitted { error } | Self::Unknown { error } => error,
        }
    }
}

impl core::fmt::Display for AuxiliaryWriteFailure {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::KnownNotCommitted { error } => {
                write!(formatter, "auxiliary write did not commit: {error}")
            }
            Self::Unknown { error } => {
                write!(
                    formatter,
                    "auxiliary write commit outcome is unknown: {error}"
                )
            }
        }
    }
}

impl std::error::Error for AuxiliaryWriteFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error())
    }
}

/// Constructs an uncommitted auxiliary terminal with the canonical event identity.
///
/// Reuse the returned envelope unchanged for write retry or exact confirmation.
/// The Store still validates ownership, evidence and atomic settlement; this
/// constructor does not authorize execution or commit anything.
///
/// # Errors
/// Rejects Agent-owned terminals and nonterminal events.
pub fn auxiliary_settlement_envelope(
    conversation_id: rustx_types::runtime::identity::ConversationId,
    timestamp: chrono::DateTime<chrono::Utc>,
    event: rustx_types::events::types::RuntimeEvent,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    let event_id = settlement_event_id(&event)?;
    Ok(RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id,
        sequence: 0,
        conversation_id,
        attempt_id: None,
        turn_id: None,
        timestamp,
        event,
    })
}

pub fn settlement_event_id(
    event: &rustx_types::events::types::RuntimeEvent,
) -> Result<rustx_types::runtime::identity::EventId, ConversationStoreError> {
    use crate::model::snapshot::ModelRequestOwner;
    use rustx_types::events::types::RuntimeEvent;
    let value = match event {
        RuntimeEvent::ModelRequestCompleted {
            owner: ModelRequestOwner::Auxiliary { .. },
            request_id,
            ..
        } => request_terminal_event_id(request_id, true),
        RuntimeEvent::ModelRequestFailed {
            owner: ModelRequestOwner::Auxiliary { .. },
            request_id,
            ..
        } => request_terminal_event_id(request_id, false),
        RuntimeEvent::AuxiliaryCallSettled { call_id, .. } => call_settled_event_id(call_id),
        RuntimeEvent::AuxiliaryRetryScheduled { request_id, .. } => retry_event_id(request_id),
        _ => {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary settlement requires an auxiliary request or Call terminal".into(),
            ));
        }
    };
    Ok(value)
}

#[must_use]
pub fn request_terminal_event_id(request_id: &RequestId, completed: bool) -> EventId {
    EventId::new(format!(
        "auxiliary-request-{}:{request_id}",
        if completed { "completed" } else { "failed" }
    ))
}

#[must_use]
pub fn call_settled_event_id(call_id: &AuxiliaryCallId) -> EventId {
    EventId::new(format!("auxiliary-call-settled:{call_id}"))
}

#[must_use]
pub fn retry_event_id(request_id: &RequestId) -> EventId {
    EventId::new(format!("auxiliary-retry-scheduled:{request_id}"))
}

/// Validate bounded, ordered source evidence. Offsets address a runtime
/// rendering, not canonical Ledger JSON; the Store does not reproduce it.
pub fn validate_compaction_ranges(
    ranges: &[rustx_types::model::auxiliary::AuxiliarySourceRange],
) -> Result<(), ConversationStoreError> {
    let limits = crate::context_resources::ResourceLimits::default();
    if ranges.is_empty() {
        return Err(ConversationStoreError::InvalidReference(
            "compaction source ranges must contain at least one occurrence".into(),
        ));
    }
    let mut previous = None;
    for range in ranges {
        if range.byte_start > range.byte_end
            || range.byte_end as usize > limits.record_bytes
            || (range.byte_start == range.byte_end && range.byte_start != 0)
            || previous
                .is_some_and(|index: u32| index.checked_add(1) != Some(range.projection_index))
            || (previous.is_some() && range.byte_start != 0)
        {
            return Err(ConversationStoreError::InvalidReference(
                "invalid or unordered compaction projected source ranges".into(),
            ));
        }
        previous = Some(range.projection_index);
    }
    Ok(())
}

/// Validate a single accepted fragment against the preceding durable or live progress.
/// # Errors
/// Rejects skipped, repeated or overflowing ordinals and discontinuous coverage.
pub fn validate_compaction_advance(
    previous_count: u32,
    previous: Option<&rustx_types::model::auxiliary::AuxiliarySourceManifest>,
    accepted_fragments: u32,
    manifest: &rustx_types::model::auxiliary::AuxiliarySourceManifest,
) -> Result<(), ConversationStoreError> {
    let first = &manifest.first;
    let last = &manifest.last;
    validate_compaction_ranges(std::slice::from_ref(first))?;
    validate_compaction_ranges(std::slice::from_ref(last))?;
    if first != last && (last.projection_index <= first.projection_index || last.byte_start != 0) {
        return Err(ConversationStoreError::InvalidReference(
            "invalid compaction manifest endpoints".into(),
        ));
    }
    if (previous_count == 0) != previous.is_none()
        || previous_count.checked_add(1) != Some(accepted_fragments)
    {
        return Err(ConversationStoreError::InvalidReference(
            "compaction accepted-fragment count must advance exactly once".into(),
        ));
    }
    let contiguous = match previous.map(|manifest| &manifest.last) {
        None => first.projection_index == 0 && first.byte_start == 0,
        Some(last) if first.projection_index == last.projection_index => {
            last.byte_end > last.byte_start
                && first.byte_start == last.byte_end
                && first.byte_end > first.byte_start
        }
        Some(last) => {
            last.projection_index.checked_add(1) == Some(first.projection_index)
                && first.byte_start == 0
        }
    };
    if !contiguous {
        return Err(ConversationStoreError::InvalidReference(
            "compaction progress must advance through contiguous source ranges".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod compaction_range_tests {
    use super::*;
    use rustx_types::model::auxiliary::{AuxiliarySourceRange, AuxiliarySourceRole};

    fn range(index: u32, start: u32, end: u32) -> AuxiliarySourceRange {
        AuxiliarySourceRange {
            projection_index: index,
            role: AuxiliarySourceRole::User,
            byte_start: start,
            byte_end: end,
        }
    }

    #[test]
    fn compaction_ordinals_end_at_u32_max_without_wrapping_or_repeating() {
        use rustx_types::model::auxiliary::AuxiliarySourceManifest;
        let prior = AuxiliarySourceManifest::new(&[range(0, 0, 1)]);
        let next = AuxiliarySourceManifest::new(&[range(0, 1, 2)]).unwrap();
        assert!(validate_compaction_advance(u32::MAX - 1, prior.as_ref(), u32::MAX, &next).is_ok());
        for invalid in [0, 1, u32::MAX] {
            assert!(validate_compaction_advance(u32::MAX, prior.as_ref(), invalid, &next).is_err());
        }
        assert!(validate_compaction_advance(256, prior.as_ref(), 257, &next).is_ok());
        for invalid in [range(0, 0, 2), range(0, 2, 3), range(2, 0, 1)] {
            assert!(
                validate_compaction_advance(
                    256,
                    prior.as_ref(),
                    257,
                    &AuxiliarySourceManifest::new(&[invalid]).unwrap()
                )
                .is_err()
            );
        }
    }

    #[test]
    fn bounded_ranges_require_order_and_valid_offsets() {
        assert!(validate_compaction_ranges(&[range(3, 4, 9), range(4, 0, 10)]).is_ok());
        assert!(validate_compaction_ranges(&[range(0, 0, 0)]).is_ok());
        assert!(
            validate_compaction_ranges(&(0..1025).map(|i| range(i, 0, 1)).collect::<Vec<_>>())
                .is_ok()
        );
        for invalid in [
            vec![],
            vec![range(0, 3, 2)],
            vec![range(0, 1, 1)],
            vec![range(1, 0, 1), range(1, 0, 1)],
            vec![range(1, 0, 1), range(3, 0, 1)],
            vec![range(0, 0, 1), range(1, 1, 2)],
            vec![range(0, 0, 1_048_577)],
        ] {
            assert!(validate_compaction_ranges(&invalid).is_err());
        }
    }
}
