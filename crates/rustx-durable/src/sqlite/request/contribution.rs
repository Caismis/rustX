//! Contribution emissions and pending carryover.

use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::canonical::ledger::load_message_tx;
use crate::sqlite::journal::find_event_by_id;
use crate::sqlite::request::snapshot::read_request_snapshot_tx;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{decode, nonnegative, storage};
use crate::{ContributionEmissionRecord, ConversationStoreError};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_publication::PublicationAudit;
use rustx_types::events::types::{
    RuntimeEvent, RuntimeEventEnvelope, contribution_emission_event_id,
};
use rustx_types::message::types::{ContributionEmission, MessageBlock};
use rustx_types::runtime::identity::{MessageId, PublicationStreamId};
use std::collections::BTreeSet;

pub fn validate_contribution_emission_shape(
    emission: &ContributionEmission,
) -> Result<(), ConversationStoreError> {
    emission
        .validate()
        .map_err(ConversationStoreError::InvalidReference)
}

fn is_permission_reminder(
    contribution: &rustx_types::context::contribution::ContributionStart,
) -> bool {
    contribution.producer
        == rustx_types::runtime::identity::ContextContributorIdentity::Native(
            rustx_types::runtime::identity::NativeContextContributor::PermissionReminder,
        )
        && contribution.metadata == rustx_types::message::types::ContextKind::NativeEnvironment
        && contribution.presentation.is_none()
        && contribution.emissions.is_empty()
}

fn validate_permission_reminder(
    snapshot: &RequestSnapshot,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    let text = rustx_types::runtime::permission::reminder::permission_reminder_text(
        snapshot.permission_mode,
    );
    let content = rustx_types::context::assembly::permission_reminder_content(&text);
    if !matches!(message, MessageBlock::User(user)
        if user.source == rustx_types::message::types::UserSource::Runtime && user.content == content)
    {
        return Err(ConversationStoreError::InvalidReference(
            "retry context is not the native permission reminder".to_owned(),
        ));
    }
    Ok(())
}

/// Validates the exact status message/emission binding before a start chooses
/// its fresh or idempotent path. This is the construction boundary that keeps
/// a free-standing emission vector from entering durable storage.
pub fn validate_contribution_start(
    snapshot: &RequestSnapshot,
    context: &[MessageBlock],
) -> Result<(), ConversationStoreError> {
    let mut ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for contribution in &snapshot.contributions {
        if !ids.insert(&contribution.message_id) {
            return Err(ConversationStoreError::InvalidReference(
                "duplicate accepted contribution identity".to_owned(),
            ));
        }
        if !snapshot
            .context_generation
            .contributors
            .iter()
            .any(|generation| generation.identity == contribution.producer)
        {
            return Err(ConversationStoreError::InvalidReference(
                "contribution producer is absent from the accepted generation".to_owned(),
            ));
        }
        for emission in &contribution.emissions {
            validate_contribution_emission_shape(emission)?;
            if !keys.insert((&contribution.producer, &emission.key)) {
                return Err(ConversationStoreError::InvalidReference(
                    "duplicate producer-scoped contribution key".to_owned(),
                ));
            }
        }
        let message = context
            .iter()
            .find(|message| message.id() == &contribution.message_id);
        if snapshot.identity.retry_number == 0 || message.is_some() {
            let message = message.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "accepted contribution has no canonical context".to_owned(),
                )
            })?;
            crate::contribution::validate_contribution_message(contribution, message)?;
            if snapshot.identity.retry_number != 0 {
                if !is_permission_reminder(contribution) {
                    return Err(ConversationStoreError::InvalidReference(
                        "retry may introduce only a native permission reminder".to_owned(),
                    ));
                }
                validate_permission_reminder(snapshot, message)?;
            }
        }
    }
    if context.iter().any(|message| !ids.contains(message.id())) {
        return Err(ConversationStoreError::InvalidReference(
            "canonical context has no accepted contribution record".to_owned(),
        ));
    }
    if snapshot.identity.retry_number != 0 && context.len() > 1 {
        return Err(ConversationStoreError::InvalidReference(
            "retry may stage only one native permission reminder".to_owned(),
        ));
    }
    Ok(())
}

/// A retry can extend only the emission-free native reminder lane. Previously
/// accepted refreshes authenticate against the preceding immutable request;
/// a new refresh additionally requires a newly activated checkpoint.
fn verify_native_reminder_retry_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    contribution: &rustx_types::context::contribution::ContributionStart,
    pending: Option<&MessageBlock>,
    preceding: &mut Option<super::snapshot::StoredRequestMetadata>,
) -> Result<(), ConversationStoreError> {
    if !is_permission_reminder(contribution) {
        return Err(ConversationStoreError::InvalidReference(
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
                ConversationStoreError::InvalidReference(
                    "reminder refresh has no preceding started request".to_owned(),
                )
            })?;
        if started.is_none() {
            return Err(ConversationStoreError::InvalidReference(
                "reminder refresh has no preceding started request".to_owned(),
            ));
        }
        *preceding = Some(previous);
    }
    let previous = preceding.as_ref().expect("preceding request loaded");
    if previous.context_generation.id != snapshot.context_generation.id {
        return Err(ConversationStoreError::InvalidReference(
            "reminder refresh changed its logical context generation".to_owned(),
        ));
    }
    if let Some(message) = pending {
        validate_permission_reminder(snapshot, message)?;
        if previous
            .contributions
            .iter()
            .any(|entry| entry.message_id == contribution.message_id)
            || snapshot.history_cut.checkpoint_id.is_none()
            || previous.history_cut.checkpoint_id == snapshot.history_cut.checkpoint_id
        {
            return Err(ConversationStoreError::InvalidReference(
                "new permission reminder requires a newly activated checkpoint".to_owned(),
            ));
        }
    } else if !previous.contributions.contains(contribution) {
        return Err(ConversationStoreError::InvalidReference(
            "retry changed its frozen native reminder".to_owned(),
        ));
    }
    Ok(())
}

pub fn verify_frozen_contributions_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    context: &[MessageBlock],
) -> Result<(), ConversationStoreError> {
    let visible = |id: &MessageId| {
        snapshot.input.iter().any(|item| match item {
            rustx_types::model::projected::FrozenModelInput::Original(reference) => {
                &reference.message_id == id
            }
            rustx_types::model::projected::FrozenModelInput::Derived(derived) => {
                derived
                    .sources
                    .iter()
                    .any(|source| &source.message_id == id)
                    && !derived.transformations.is_empty()
                    && derived.transformations.iter().all(|t| {
                        matches!(
                            t,
                            rustx_types::model::projected::SemanticTransformation::ImageDowngrade
                                | rustx_types::model::projected::SemanticTransformation::UploadRendering
                        )
                    })
            }
            rustx_types::model::projected::FrozenModelInput::RequestOnly(_) => false,
        })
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
        if !visible(&contribution.message_id) {
            return Err(ConversationStoreError::InvalidReference(
                "frozen contribution is absent from exact typed request".to_owned(),
            ));
        }
        // The original snapshot is immutable even if a newer head for this
        // producer/key exists. A retry verifies its own logical-step receipt.
        let mut origin = snapshot.identity.clone();
        origin.retry_number = 0;
        let (original, started, _) = read_request_snapshot_tx(transaction, &origin.request_id())?
            .ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "retry has no original accepted contribution state".to_owned(),
            )
        })?;
        if started.is_none() {
            return Err(ConversationStoreError::InvalidReference(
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
            return Err(ConversationStoreError::InvalidReference(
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
                ConversationStoreError::InvalidReference(
                    "frozen contribution has no committed receipt".to_owned(),
                )
            })?;
            if !matches!(&event.event, RuntimeEvent::ContextContributionEmitted { producer, message_id, emission: committed, .. } if producer == &contribution.producer && message_id == &contribution.message_id && committed == emission)
            {
                return Err(ConversationStoreError::InvalidReference(
                    "frozen contribution receipt disagrees".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

pub fn verify_contribution_start_tx(
    transaction: &Transaction<'_>,
    context: &[MessageBlock],
    snapshot: &RequestSnapshot,
    started: &RuntimeEventEnvelope,
) -> Result<Vec<RuntimeEventEnvelope>, ConversationStoreError> {
    validate_contribution_start(snapshot, context)?;
    if snapshot.identity.retry_number != 0 {
        verify_frozen_contributions_tx(transaction, snapshot, context)?;
        return Ok(Vec::new());
    }
    let mut events = Vec::new();
    let mut sequence = started.sequence;
    for contribution in &snapshot.contributions {
        for emission in &contribution.emissions {
            let event_id = contribution_emission_event_id(
                &snapshot.request_id,
                &contribution.producer,
                emission,
            );
            let event = find_event_by_id(transaction, &event_id)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "committed contribution lacks receipt".to_owned(),
                )
            })?;
            sequence = sequence
                .checked_add(1)
                .ok_or_else(|| storage("contribution sequence overflow"))?;
            let RuntimeEvent::ContextContributionEmitted {
                producer,
                request_id,
                message_id,
                emission: committed,
                ..
            } = &event.event
            else {
                return Err(ConversationStoreError::InvalidReference(
                    "contribution receipt has wrong event kind".to_owned(),
                ));
            };
            if producer != &contribution.producer
                || request_id != &snapshot.request_id
                || message_id != &contribution.message_id
                || committed != emission
                || event.sequence != sequence
                || event.conversation_id != started.conversation_id
                || event.attempt_id != started.attempt_id
                || event.turn_id != started.turn_id
                || event.timestamp != started.timestamp
            {
                return Err(ConversationStoreError::InvalidReference(
                    "contribution receipt disagrees with startup".to_owned(),
                ));
            }
            events.push(event);
        }
    }
    Ok(events)
}

pub fn read_logical_step_progress_tx(
    transaction: &Transaction<'_>,
) -> Result<u64, ConversationStoreError> {
    let value: i64 = transaction
        .query_row_cached(
            "SELECT logical_step_sequence FROM rustx_store WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("Todo progress transaction lookup: {error}"),
            )
        })?;
    nonnegative(value, "Todo progress sequence")
}

pub fn read_contribution_head(
    connection: &Connection,
    producer: &rustx_types::runtime::identity::ContextContributorIdentity,
    key: &str,
) -> Result<Option<ContributionEmissionRecord>, ConversationStoreError> {
    let json: Option<String> = connection
        .query_row_cached(
            "SELECT event_json FROM events
             WHERE event_kind='context_contribution_emitted'
               AND json_extract(event_json,'$.event.producer')=?1
               AND json_extract(event_json,'$.event.emission.key')=?2
             ORDER BY sequence DESC LIMIT 1",
            params![producer.durable_key(), key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let Some(json) = json else { return Ok(None) };
    let envelope: RuntimeEventEnvelope = decode(&json, "contribution emission")?;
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

pub fn validate_carryover_snapshot(
    snapshot: &RequestSnapshot,
) -> Result<(), ConversationStoreError> {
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
                return Err(ConversationStoreError::InvalidReference(format!(
                    "request snapshot {} carryover representation disagrees with its source",
                    snapshot.request_id
                )));
            }
            Ok(())
        }
        _ => Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {} has an incomplete frozen carryover tuple",
            snapshot.request_id
        ))),
    }
}

pub fn consume_pending_carryover_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
) -> Result<(), ConversationStoreError> {
    let Some(source) = snapshot.unresolved_output_carryover_source.as_ref() else {
        return Ok(());
    };
    if snapshot.identity.retry_number != 0 {
        return Ok(());
    }
    let pending: Option<String> = transaction
        .query_row_cached(
            "SELECT pending_unresolved_output_stream_id FROM rustx_store WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("pending carryover consume probe: {error}"))
        })?;
    if pending.as_deref() != Some(source.as_str()) {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request {} attempted to consume pending carryover {}, but the durable pending source is {:?}",
            snapshot.request_id, source, pending
        )));
    }
    transaction
        .execute(
            "UPDATE rustx_store SET pending_unresolved_output_stream_id=NULL WHERE id=1",
            [],
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("consume pending carryover: {error}"))
        })?;
    Ok(())
}

pub fn validate_pending_carryover_source_tx(
    transaction: &Transaction<'_>,
    event: &RuntimeEventEnvelope,
    source: Option<&PublicationStreamId>,
) -> Result<(), ConversationStoreError> {
    let Some(source) = source else {
        return Ok(());
    };
    let Some(attempt_id) = event.attempt_id.as_ref() else {
        return Err(ConversationStoreError::InvalidReference(
            "pending carryover requires an attempt-scoped terminal event".to_owned(),
        ));
    };
    let Some(audit_json): Option<String> = transaction
        .query_row(
            "SELECT audit_json FROM publication_audits WHERE stream_id=?1",
            [source.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("pending carryover audit probe: {error}"))
        })?
    else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "pending carryover source {source} has no durable Publication Audit"
        )));
    };
    let audit: PublicationAudit = decode(&audit_json, "pending carryover audit")?;
    if audit.stream_id != *source || audit.attempt_id != *attempt_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "pending carryover source {source} does not belong to terminal attempt {attempt_id}"
        )));
    }
    if !matches!(
        audit.kind,
        rustx_publication::PublicationAuditKind::Incomplete
            | rustx_publication::PublicationAuditKind::Unaccepted
    ) || rustx_publication::render_unresolved_output_carryover(&audit).is_none()
    {
        return Err(ConversationStoreError::InvalidReference(format!(
            "pending carryover source {source} is not a meaningful unresolved Publication Audit"
        )));
    }
    Ok(())
}
