//! Validate Summary generation references against local Call facts.

use super::{Connection, ConversationStoreError, journal_prefix};
use crate::context_resources::bounded_encoded_len;
use rustx_types::context::checkpoint::{CheckpointCandidate, SummaryGenerationRef};
use rustx_types::model::auxiliary::{
    AuxiliaryAuditCut, AuxiliaryBusinessSource, AuxiliaryCallAudit, AuxiliaryCallOutcome,
    AuxiliaryInputEvidence,
};
use rustx_types::runtime::identity::{AuxiliaryCallId, ConversationId};

fn invalid(message: &str) -> ConversationStoreError {
    ConversationStoreError::InvalidReference(message.into())
}

fn input_cut(
    input: &AuxiliaryInputEvidence,
) -> Option<&rustx_types::context::resources::ResourceReadCut> {
    match input {
        AuxiliaryInputEvidence::Historical { cut }
        | AuxiliaryInputEvidence::Compaction { cut, .. } => Some(cut),
        AuxiliaryInputEvidence::Temporary => None,
    }
}

fn summary_call(
    connection: &Connection,
    scope: &ConversationId,
    reference: &SummaryGenerationRef,
) -> Result<AuxiliaryCallAudit, ConversationStoreError> {
    if reference.conversation_id != *scope
        || reference.through_journal == 0
        || reference.through_journal > journal_prefix(connection)?
    {
        return Err(invalid("Summary reference is foreign or future"));
    }
    let call = super::auxiliary::call_audit_at_tx(
        connection,
        scope,
        &reference.call_id,
        AuxiliaryAuditCut {
            journal: reference.through_journal,
        },
    )?
    .ok_or_else(|| invalid("Summary Call is absent at its declared cut"))?;
    if call.purpose.as_str() != "summary" {
        return Err(invalid(
            "checkpoint generation dependency must name a Summary Call",
        ));
    }
    Ok(call)
}

pub(in crate::sqlite) fn validate_previous_summary(
    connection: &Connection,
    scope: &ConversationId,
    child_id: &AuxiliaryCallId,
    operation: &rustx_types::runtime::identity::CompactionOperationId,
    previous: &SummaryGenerationRef,
    cut: &rustx_types::context::resources::ResourceReadCut,
    frontier: u64,
) -> Result<(), ConversationStoreError> {
    if previous.conversation_id != *scope
        || previous.call_id == *child_id
        || previous.through_journal == 0
        || previous.through_journal > frontier
    {
        return Err(invalid(
            "previous Summary must be local and visible before this Call",
        ));
    }
    let call = summary_call(connection, scope, previous)?;
    if call.outcome != Some(AuxiliaryCallOutcome::Completed)
        || !input_cut(&call.input).is_some_and(|prior| {
            prior.conversation_id == cut.conversation_id
                && prior.ledger == cut.ledger
                && prior.transcript == cut.transcript
                && prior.projection_activation == cut.projection_activation
        })
        || !matches!(&call.business_source, AuxiliaryBusinessSource::Compaction { operation_id, .. } if operation_id == operation)
    {
        return Err(invalid(
            "previous Summary must be a completed Call of the same Compaction operation",
        ));
    }
    Ok(())
}

/// Read one completed operation-owned Summary at its exact visible cut.
pub(in crate::sqlite) fn progress_call(
    connection: &Connection,
    scope: &ConversationId,
    operation: &rustx_types::runtime::identity::CompactionOperationId,
    reference: &SummaryGenerationRef,
    remaining_records: &mut usize,
    remaining_bytes: &mut usize,
) -> Result<AuxiliaryCallAudit, ConversationStoreError> {
    let call = summary_call(connection, scope, reference)?;
    if call.outcome != Some(AuxiliaryCallOutcome::Completed)
        || !matches!(&call.business_source, AuxiliaryBusinessSource::Compaction { operation_id, .. } if operation_id == operation)
        || !matches!(call.input, AuxiliaryInputEvidence::Compaction { .. })
    {
        return Err(invalid(
            "compaction progress requires a completed operation-owned Summary with Compaction input",
        ));
    }
    *remaining_records = remaining_records.checked_sub(1).ok_or_else(|| {
        ConversationStoreError::ResourceBoundExceeded(
            "compaction progress calls exceed bound".into(),
        )
    })?;
    *remaining_bytes -= bounded_encoded_len(&call, *remaining_bytes)?;
    Ok(call)
}

pub fn validate_local_reference(
    connection: &Connection,
    scope: &ConversationId,
    candidate: &CheckpointCandidate,
    operation_id: &rustx_types::runtime::identity::CompactionOperationId,
) -> Result<(), ConversationStoreError> {
    let Some(reference) = &candidate.summary_generation else {
        return Ok(());
    };
    if reference.conversation_id != *scope {
        return Err(invalid(
            "new Summary generation dependency must name the local Conversation",
        ));
    }
    let authority = journal_prefix(connection)?;
    if reference.through_journal == 0 || reference.through_journal > authority {
        return Err(invalid(
            "new Summary generation dependency is outside current native authority",
        ));
    }
    let call = summary_call(connection, scope, reference)?;
    if call.outcome != Some(AuxiliaryCallOutcome::Completed) {
        return Err(invalid(
            "new Summary generation requires a successfully completed Call at its declared cut",
        ));
    }
    let input_cut = match &call.input {
        AuxiliaryInputEvidence::Historical { cut }
        | AuxiliaryInputEvidence::Compaction { cut, .. } => Some(cut),
        AuxiliaryInputEvidence::Temporary => None,
    };
    let input_matches_capture = input_cut.is_some_and(|cut| {
        &cut.conversation_id == scope
            && cut.ledger <= candidate.read_cut.ledger
            && cut.transcript <= candidate.read_cut.transcript
            && cut.projection_activation <= candidate.read_cut.projection_activation
    });
    if !input_matches_capture {
        return Err(invalid(
            "Summary generation input evidence does not match the checkpoint capture",
        ));
    }
    match &call.business_source {
        AuxiliaryBusinessSource::Compaction {
            operation_id: source,
            ..
        } if source == operation_id => {}
        AuxiliaryBusinessSource::Compaction { .. } => {
            return Err(invalid(
                "Summary generation business source disagrees with the compaction operation",
            ));
        }
        AuxiliaryBusinessSource::Independent
        | AuxiliaryBusinessSource::Business { .. }
        | AuxiliaryBusinessSource::Submission { .. }
        | AuxiliaryBusinessSource::HumanMessage { .. } => {
            return Err(invalid(
                "new Summary generation requires its owning Compaction operation",
            ));
        }
    }
    Ok(())
}

/// Installed inherited checkpoints carry their Summary body and origin.
/// Local references still resolve against the local Journal.
pub fn validate_installed_reference(
    connection: &Connection,
    scope: &ConversationId,
    candidate: &CheckpointCandidate,
) -> Result<(), ConversationStoreError> {
    if let Some(reference) = &candidate.summary_generation
        && reference.conversation_id == *scope
    {
        summary_call(connection, scope, reference)?;
    }
    Ok(())
}
