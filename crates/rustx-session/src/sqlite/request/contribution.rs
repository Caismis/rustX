//! Contribution emissions and pending carryover.

use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::canonical::ledger::load_message_tx;
use crate::sqlite::journal::find_event_by_id;
use crate::sqlite::request::snapshot::read_request_snapshot_tx;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::storage;
use crate::{ContributionEmissionRecord, StoreError};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope, contribution_emission_event_id};
use rustx_identity::MessageId;
use rustx_transcript::message::types::{ContributionEmission, MessageBlock};
use std::collections::BTreeSet;

pub fn validate_contribution_emission_shape(
    emission: &ContributionEmission,
) -> Result<(), StoreError> {
    emission.validate().map_err(StoreError::InvalidReference)
}

fn is_permission_reminder(
    contribution: &rustx_model::context::contribution::ContributionStart,
) -> bool {
    contribution.producer
        == rustx_identity::ContextContributorIdentity::Native(
            rustx_identity::NativeContextContributor::PermissionReminder,
        )
        && contribution.metadata == rustx_transcript::message::types::ContextKind::NativeEnvironment
        && contribution.presentation.is_none()
        && contribution.emissions.is_empty()
}

fn is_restored_status(
    snapshot: &RequestSnapshot,
    contribution: &rustx_model::context::contribution::ContributionStart,
) -> bool {
    use rustx_model::context::contribution::ContributionPresentation;
    use rustx_transcript::context::status::{
        AgentStatusSectionData, TODO_STATUS_EMISSION_KEY, TimeReminderReason, TodoReminderReason,
    };
    use rustx_transcript::message::types::AgentStatusModuleId;

    let Some(metadata) = contribution.metadata.agent_status_metadata() else {
        return false;
    };
    let Some(ContributionPresentation::AgentStatus(status)) = &contribution.presentation else {
        return false;
    };
    let todo = status
        .sections
        .iter()
        .find_map(|section| match &section.data {
            AgentStatusSectionData::Todo { presentation, .. } => Some(ContributionEmission {
                key: TODO_STATUS_EMISSION_KEY.to_owned(),
                fingerprint: presentation.fingerprint(),
            }),
            _ => None,
        });
    metadata.compaction_generation() == snapshot.history_cut.activation.0
        && !metadata.modules().contains(&AgentStatusModuleId::CodeMode)
        && (!metadata.modules().contains(&AgentStatusModuleId::Time)
            || metadata
                .time_reasons()
                .contains(&TimeReminderReason::AfterCompaction))
        && metadata
            .todo_reason()
            .is_none_or(|reason| reason == TodoReminderReason::Restore)
        && contribution.emissions == todo.as_slice()
}

fn validate_permission_reminder(
    snapshot: &RequestSnapshot,
    message: &MessageBlock,
) -> Result<(), StoreError> {
    let text = rustx_transcript::runtime::permission::reminder::permission_reminder_text(
        snapshot.permission_mode,
    );
    let content = rustx_transcript::context::assembly::permission_reminder_content(&text);
    if !matches!(message, MessageBlock::User(user)
        if user.source == rustx_transcript::message::types::UserSource::Runtime && user.content == content)
    {
        return Err(StoreError::InvalidReference(
            "retry context is not the native permission reminder".to_owned(),
        ));
    }
    Ok(())
}

/// Validate the status message and emission binding before inserting the start.
pub fn validate_contribution_start(
    snapshot: &RequestSnapshot,
    context: &[MessageBlock],
) -> Result<(), StoreError> {
    let mut ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut staged_producers = BTreeSet::new();
    for contribution in &snapshot.contributions {
        if !ids.insert(&contribution.message_id) {
            return Err(StoreError::InvalidReference(
                "duplicate accepted contribution identity".to_owned(),
            ));
        }
        if !snapshot
            .context_generation
            .contributors
            .iter()
            .any(|generation| generation.identity == contribution.producer)
        {
            return Err(StoreError::InvalidReference(
                "contribution producer is absent from the accepted generation".to_owned(),
            ));
        }
        for emission in &contribution.emissions {
            validate_contribution_emission_shape(emission)?;
            if !keys.insert((&contribution.producer, &emission.key)) {
                return Err(StoreError::InvalidReference(
                    "duplicate producer-scoped contribution key".to_owned(),
                ));
            }
        }
        let message = context
            .iter()
            .find(|message| message.id() == &contribution.message_id);
        if snapshot.identity.retry_number == 0 || message.is_some() {
            let message = message.ok_or_else(|| {
                StoreError::InvalidReference(
                    "accepted contribution has no canonical context".to_owned(),
                )
            })?;
            crate::contribution::validate_contribution_message(contribution, message)?;
            if snapshot.identity.retry_number != 0 {
                if !staged_producers.insert(&contribution.producer) {
                    return Err(StoreError::InvalidReference(
                        "duplicate retry reminder".to_owned(),
                    ));
                }
                if is_permission_reminder(contribution) {
                    validate_permission_reminder(snapshot, message)?;
                } else if !is_restored_status(snapshot, contribution) {
                    return Err(StoreError::InvalidReference(
                        "retry may introduce only native replacement-window reminders".to_owned(),
                    ));
                }
            }
        }
    }
    if context.iter().any(|message| !ids.contains(message.id())) {
        return Err(StoreError::InvalidReference(
            "canonical context has no accepted contribution record".to_owned(),
        ));
    }
    Ok(())
}

fn verify_native_reminder_retry_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    contribution: &rustx_model::context::contribution::ContributionStart,
    pending: Option<&MessageBlock>,
    preceding: &mut Option<super::snapshot::StoredRequestMetadata>,
) -> Result<(), StoreError> {
    if !is_permission_reminder(contribution) && !is_restored_status(snapshot, contribution) {
        return Err(StoreError::InvalidReference(
            "retry changed its frozen accepted contribution".to_owned(),
        ));
    }
    if preceding.is_none() {
        let mut identity = snapshot.identity.clone();
        identity.retry_number = identity
            .retry_number
            .checked_sub(1)
            .ok_or_else(|| storage("reminder refresh requires a retry"))?;
        let (previous, started, _) = read_request_snapshot_tx(transaction, &identity.request_id())?
            .ok_or_else(|| {
                StoreError::InvalidReference(
                    "reminder refresh has no preceding started request".to_owned(),
                )
            })?;
        if started.is_none() {
            return Err(StoreError::InvalidReference(
                "reminder refresh has no preceding started request".to_owned(),
            ));
        }
        *preceding = Some(previous);
    }
    let previous = preceding.as_ref().expect("preceding request loaded");
    if previous.context_generation.id != snapshot.context_generation.id {
        return Err(StoreError::InvalidReference(
            "reminder refresh changed its logical context generation".to_owned(),
        ));
    }
    if pending.is_some() {
        if previous
            .contributions
            .iter()
            .any(|entry| entry.message_id == contribution.message_id)
            || previous.history_cut.activation >= snapshot.history_cut.activation
            || snapshot.history_cut.checkpoint_id.is_none()
            || previous.history_cut.checkpoint_id == snapshot.history_cut.checkpoint_id
        {
            return Err(StoreError::InvalidReference(
                "new native reminder requires a newly activated checkpoint".to_owned(),
            ));
        }
    } else if !previous.contributions.contains(contribution) {
        return Err(StoreError::InvalidReference(
            "retry changed its frozen native reminder".to_owned(),
        ));
    }
    Ok(())
}

pub fn verify_frozen_contributions_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    context: &[MessageBlock],
) -> Result<(), StoreError> {
    let visible = |id: &MessageId| -> Result<bool, StoreError> {
        use rustx_model::projected::{FrozenModelInput, SemanticTransformation};
        for item in &snapshot.input {
            match item {
                FrozenModelInput::Original(reference) if &reference.message_id == id => {
                    return Ok(true);
                }
                FrozenModelInput::Derived(derived)
                    if !derived.transformations.is_empty()
                        && derived.transformations.iter().all(|t| {
                            matches!(
                                t,
                                SemanticTransformation::ImageDowngrade
                                    | SemanticTransformation::UploadRendering
                                    | SemanticTransformation::CodeModeReset
                            )
                        })
                        && derived
                            .sources
                            .find(|source| &source.message_id == id)
                            .map_err(|error| StoreError::InvalidReference(error.to_string()))?
                            .is_some() =>
                {
                    return Ok(true);
                }
                _ => {}
            }
        }
        Ok(false)
    };
    let mut preceding = None;
    for contribution in &snapshot.contributions {
        let pending = context
            .iter()
            .find(|message| message.id() == &contribution.message_id);
        if let Some(message) = pending {
            crate::contribution::validate_contribution_message(contribution, message)?;
        } else {
            crate::contribution::validate_contribution_message(
                contribution,
                &load_message_tx(transaction, &contribution.message_id)?,
            )?;
        }
        if !visible(&contribution.message_id)? {
            return Err(StoreError::InvalidReference(
                "frozen contribution is absent from exact typed request".to_owned(),
            ));
        }
        let mut origin = snapshot.identity.clone();
        origin.retry_number = 0;
        let (original, started, _) = read_request_snapshot_tx(transaction, &origin.request_id())?
            .ok_or_else(|| {
            StoreError::InvalidReference(
                "retry has no original accepted contribution state".to_owned(),
            )
        })?;
        if started.is_none() {
            return Err(StoreError::InvalidReference(
                "retry has no started original contribution state".to_owned(),
            ));
        }
        if !original.contributions.contains(contribution) {
            verify_native_reminder_retry_tx(
                transaction,
                snapshot,
                contribution,
                pending,
                &mut preceding,
            )?;
            continue;
        }
        if pending.is_some() {
            return Err(StoreError::InvalidReference(
                "retry must not recommit an accepted contribution".to_owned(),
            ));
        }
        for emission in &contribution.emissions {
            let event_id = contribution_emission_event_id(
                &origin.request_id(),
                &contribution.producer,
                emission,
            );
            let event = find_event_by_id(transaction, &event_id)?.ok_or_else(|| {
                StoreError::InvalidReference(
                    "frozen contribution has no committed receipt".to_owned(),
                )
            })?;
            if !matches!(&event.event, RuntimeEvent::ContextContributionEmitted { producer, message_id, emission: committed, .. } if producer == &contribution.producer && message_id == &contribution.message_id && committed == emission)
            {
                return Err(StoreError::InvalidReference(
                    "frozen contribution receipt disagrees".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

pub fn read_contribution_head(
    connection: &Connection,
    producer: &rustx_identity::ContextContributorIdentity,
    key: &str,
) -> Result<Option<ContributionEmissionRecord>, StoreError> {
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let envelope: Option<RuntimeEventEnvelope> = connection
        .query_row_cached(
            "SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json
             FROM entries INDEXED BY entries_kind
             WHERE conversation_id=rustx_conversation_row() AND kind_code=23
               AND json_extract(event_json,'$.producer')=?1
               AND json_extract(event_json,'$.emission.key')=?2
             ORDER BY wire_sequence DESC LIMIT 1",
            params![producer.durable_key(), key],
            |row| Ok(crate::sqlite::event_envelope::decode_row(row, 0, &conv_key)),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .transpose()?;
    let Some(envelope) = envelope else { return Ok(None) };
    let RuntimeEvent::ContextContributionEmitted {
        producer,
        request_id,
        message_id,
        emission,
        logical_step_origin,
    } = envelope.event
    else {
        return Err(storage("unexpected contribution event kind"));
    };
    Ok(Some(ContributionEmissionRecord {
        producer,
        key: emission.key,
        fingerprint: emission.fingerprint,
        emitted_at: envelope.timestamp,
        request_id,
        canonical_message_id: message_id,
        logical_step_origin,
        event_sequence: envelope.sequence,
    }))
}

pub fn validate_carryover_snapshot(snapshot: &RequestSnapshot) -> Result<(), StoreError> {
    match (
        &snapshot.unresolved_output_carryover_source,
        &snapshot.unresolved_output_carryover,
        &snapshot.unresolved_output_carryover_anchor,
    ) {
        (None, None, None) => Ok(()),
        (Some(source), representation, Some(_)) => {
            if let Some(representation) = representation
                && representation.source_stream_id != *source
            {
                return Err(StoreError::InvalidReference(format!(
                    "request snapshot {} carryover representation disagrees with its source",
                    snapshot.request_id
                )));
            }
            Ok(())
        }
        _ => Err(StoreError::InvalidReference(format!(
            "request snapshot {} has an incomplete frozen carryover tuple",
            snapshot.request_id
        ))),
    }
}
