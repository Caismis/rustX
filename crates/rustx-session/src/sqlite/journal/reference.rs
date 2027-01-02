//! Durable reference validation of Journal facts against their owners.

use super::{AUTHORITY_KIND, find_event_by_id, load_user_notification_tx};
use crate::sqlite::auxiliary;
use crate::sqlite::canonical::ledger::{
    active_owner, canonical_generation_owner, load_message_tx, validate_tool_dependency,
};
use crate::sqlite::request::reconstruct_request_start_reference;
use crate::sqlite::{decode, storage};
use crate::{InboundDraft, StoreError};
use rusqlite::{Transaction, params};
use rustx_events::interaction::{
    InteractionSubject, interaction_arguments_digest, validate_interaction_settlement,
    validate_interaction_subject,
};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AgentId, AttemptId, ConversationId, InteractionId, TurnId};
use rustx_model::snapshot::{ModelRequestOwner, RequestIdentity};
use rustx_transcript::message::types::{
    AssistantContentBlock, InboundKind, MessageBlock, UserContentBlock, UserSource,
};

/// The attempt and turn envelope one interaction audit fact is pinned to.
///
/// An interaction is always owned by exactly one model turn of exactly one
/// attempt, so an audit fact with no attempt or no turn could neither be
/// compared to its partner nor resolved to a durable generation — and an
/// unpinnable fact is not a pinned fact.
pub fn require_interaction_envelope<'a>(
    envelope: &'a RuntimeEventEnvelope,
    interaction_id: &InteractionId,
) -> Result<(&'a AttemptId, &'a TurnId), StoreError> {
    let (Some(attempt_id), Some(turn_id)) = (&envelope.attempt_id, &envelope.turn_id) else {
        return Err(StoreError::InvalidReference(format!(
            "interaction {interaction_id} audit facts must carry their owning attempt and turn"
        )));
    };
    Ok((attempt_id, turn_id))
}

#[must_use]
pub fn native_approval_key(id: &rustx_transcript::tools::types::ToolInvocationId) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(serde_json::to_vec(id).expect("invocation identity"));
    format!("native-approval:{digest:x}")
}

/// Verifies that one Approval audit subject describes the canonical `ToolCall`
/// it names **in the generation its own envelope names** (Issue #109).
///
/// The subject is deliberately bounded: it names the call and tool identity by
/// value and pins the exact arguments by digest rather than copying them,
/// because the canonical `ToolCall` in the Message Ledger already holds those
/// arguments by value. That economy is only honest if the durable authority
/// checks the correspondence, and the correspondence is only meaningful if it
/// includes the generation. Content equality alone is not ownership: two turns
/// of one attempt, or two attempts of one conversation, can hold canonical
/// calls that compare equal in every field the subject carries.
///
/// The proof therefore composes the two ownerships the durable model already
/// retains, and never falls back to a conversation-global bare `call_id`:
///
/// ```text
/// retained canonical publication generation   (attempt, turn) -> message_id
///                     +
/// active canonical Surface ownership          message_id is still canonical
///                     =
/// the exact canonical Assistant ToolCall this approval may describe
/// ```
///
/// Every Agent Approval reaches this with a publication owner: the Agent Loop
/// commits an Assistant message through `commit_canonical_publication` and
/// refuses to commit one at all without an open stream, so a canonical
/// `ToolCall` without a frozen `(attempt, turn, message_id)` owner cannot occur
/// on the approval path. There is deliberately no lenient fallback for a state
/// the runtime cannot produce and no database can already contain.
/// Workflow subjects instead pin exact prepared invocation facts in this
/// interaction transaction, without consulting observational native events.
pub fn validate_approval_subject_against_canonical(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    interaction_id: &InteractionId,
    attempt_id: &AttemptId,
    turn_id: &TurnId,
    subject: &InteractionSubject,
) -> Result<(), StoreError> {
    let InteractionSubject::Approval {
        invocation_id,
        tool_id,
        tool_name,
        arguments_digest,
        ..
    } = subject
    else {
        return Ok(());
    };
    let call_id = match invocation_id {
        rustx_transcript::tools::types::ToolInvocationId::Agent { call_id } => call_id,
        rustx_transcript::tools::types::ToolInvocationId::Workflow { node, .. } => {
            if node.block.run.origin.attempt_id() != Some(attempt_id)
                || node.block.run.conversation_id != *conversation_id
            {
                return Err(StoreError::InvalidReference(
                    "approval attempt differs from native invocation owner".into(),
                ));
            }
            return validate_native_approval_uniqueness(transaction, invocation_id);
        }
        rustx_transcript::tools::types::ToolInvocationId::Programmatic {
            attempt_id: parent_attempt,
            parent,
            ..
        } => {
            let invalid_parent = || {
                StoreError::InvalidReference(
                "programmatic approval lacks its canonical parent occurrence in this attempt and turn".into(),
            )
            };
            let owner = &parent.assistant_message_id;
            if parent_attempt != attempt_id || !active_owner(transaction, owner)? {
                return Err(invalid_parent());
            }
            let MessageBlock::Assistant(assistant) = load_message_tx(transaction, owner)? else {
                return Err(invalid_parent());
            };
            let Some(AssistantContentBlock::ToolCall(call)) =
                assistant.content.get(parent.block_index.get() as usize)
            else {
                return Err(invalid_parent());
            };
            if canonical_generation_owner(transaction, &call.id, attempt_id, turn_id)?.as_ref()
                != Some(owner)
            {
                return Err(invalid_parent());
            }
            return validate_native_approval_uniqueness(transaction, invocation_id);
        }
    };
    let Some(owner) = canonical_generation_owner(transaction, call_id, attempt_id, turn_id)? else {
        return Err(StoreError::InvalidReference(format!(
            "interaction {interaction_id} approves tool call {call_id}, which attempt {attempt_id} turn {turn_id} never canonically proposed"
        )));
    };
    if !active_owner(transaction, &owner)? {
        return Err(StoreError::InvalidReference(format!(
            "interaction {interaction_id} approves tool call {call_id}, whose canonical owner {owner} is no longer on the active Surface"
        )));
    }
    let MessageBlock::Assistant(assistant) = load_message_tx(transaction, &owner)? else {
        return Err(StoreError::InvalidReference(format!(
            "the canonical owner {owner} of tool call {call_id} is not an Assistant message"
        )));
    };
    let Some(call) = assistant.content.iter().find_map(|block| match block {
        AssistantContentBlock::ToolCall(call) if call.id == *call_id => Some(call),
        _ => None,
    }) else {
        return Err(StoreError::InvalidReference(format!(
            "the canonical owner {owner} of tool call {call_id} does not contain that call"
        )));
    };
    if call.tool_id != *tool_id {
        return Err(StoreError::InvalidReference(format!(
            "interaction {interaction_id} names tool id {tool_id} for call {call_id}, but the canonical ToolCall froze {}",
            call.tool_id
        )));
    }
    if call.name != *tool_name {
        return Err(StoreError::InvalidReference(format!(
            "interaction {interaction_id} names tool {tool_name} for call {call_id}, but the canonical ToolCall froze {}",
            call.name
        )));
    }
    let canonical = interaction_arguments_digest(&call.arguments);
    if canonical != *arguments_digest {
        return Err(StoreError::InvalidReference(format!(
            "interaction {interaction_id} pins arguments digest {arguments_digest} for call {call_id}, but the canonical ToolCall arguments digest to {canonical}"
        )));
    }
    Ok(())
}

fn validate_native_approval_uniqueness(
    transaction: &Transaction<'_>,
    invocation_id: &rustx_transcript::tools::types::ToolInvocationId,
) -> Result<(), StoreError> {
    if super::terminal_sequence(transaction, &native_approval_key(invocation_id))?.is_some() {
        return Err(StoreError::InvalidReference(
            "native invocation already has a pinned approval subject".into(),
        ));
    }
    Ok(())
}

/// Resolves the authoritative child identity and workspace binding from the one durable
/// ownership opening fact of a subagent lifecycle.
///
/// Terminal callers restate `child_agent_id` so the compound event remains
/// self-describing, but that repeated field is not authority. The ownership
/// fact has one deterministic event identity
/// ([`subagent_ownership_event_id`](crate::subagent_facts::subagent_ownership_event_id)),
/// so the authoritative child identity resolves through the unique
/// `event_id` index in bounded time instead of scanning the event journal.
/// The embedded `SubagentId` is revalidated defensively: the located fact
/// must actually belong to the requested child before its `child_agent_id`
/// is trusted as provenance authority. Duplicate ownership facts are
/// already rejected at commit time by the ownership uniqueness
/// probe, so a deterministic lookup cannot miss a second opening fact.
pub fn find_subagent_ownership(
    transaction: &Transaction<'_>,
    subagent_id: &rustx_identity::SubagentId,
) -> Result<
    (
        AgentId,
        std::path::PathBuf,
        rustx_events::types::SubagentOwnershipKind,
        rustx_events::runtime::subagent::AgentActivationOrigin,
    ),
    StoreError,
> {
    let event_id = crate::subagent_facts::subagent_ownership_event_id(subagent_id);
    let envelope = find_event_by_id(transaction, &event_id)?.ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "subagent terminal has no durable ownership fact for {subagent_id}"
        ))
    })?;
    match envelope.event {
        RuntimeEvent::SubagentOwnershipCommitted {
            subagent_id: embedded,
            child_agent_id,
            ownership,
            workspace,
            origin,
            ..
        } if embedded == *subagent_id => Ok((child_agent_id, workspace, ownership, origin)),
        RuntimeEvent::SubagentOwnershipCommitted {
            subagent_id: embedded,
            ..
        } => Err(StoreError::InvalidReference(format!(
            "subagent ownership event {event_id} belongs to {embedded}, not {subagent_id}"
        ))),
        _ => Err(StoreError::InvalidReference(format!(
            "the subagent ownership event {event_id} is not the typed ownership fact"
        ))),
    }
}

fn validate_report_delivery(
    state: rustx_events::types::SubagentTerminalState,
    report: Option<&rustx_events::runtime::subagent::ChildReport>,
    content: &[UserContentBlock],
) -> Result<(), StoreError> {
    use rustx_events::runtime::subagent::REPORT_INLINE_BYTES;
    let success = state == rustx_events::types::SubagentTerminalState::Succeeded;
    let valid = match (success, report, content) {
        (false, None, _) => !content
            .iter()
            .any(|block| matches!(block, UserContentBlock::RuntimeArchive(_))),
        (true, Some(report), [UserContentBlock::Text(block), tail @ ..]) => {
            let guidance = crate::subagent_facts::archive_guidance(report);
            if tail != guidance.as_slice() {
                return Err(StoreError::InvalidReference(
                    "invalid child archive continuation".into(),
                ));
            }
            let source = &report.source;
            let len = block.text.len();
            !source.attempt_id.as_str().is_empty()
                && !source.message_id.as_str().is_empty()
                && if let Some(archive) = &report.archive {
                    !archive.artifact_id.as_str().is_empty()
                        && archive
                            .client_path
                            .as_ref()
                            .is_none_or(|path| path.is_absolute())
                        && source.bytes > REPORT_INLINE_BYTES as u64
                        && source.sha256.len() == 64
                        && source.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                        && (REPORT_INLINE_BYTES - 3..=REPORT_INLINE_BYTES).contains(&len)
                } else {
                    len > 0 && len <= REPORT_INLINE_BYTES && source.matches(&block.text)
                }
        }
        _ => false,
    };
    if !valid {
        return Err(StoreError::InvalidReference(
            "invalid child report identity or delivery extent".into(),
        ));
    }
    Ok(())
}

pub fn validate_subagent_terminal_publication(
    transaction: &Transaction<'_>,
    report: &InboundDraft,
    event: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    let RuntimeEvent::SubagentTerminalPublished {
        subagent_id,
        child_agent_id,
        message_id,
        report: delivery,
        state,
        ..
    } = &event.event
    else {
        return Err(StoreError::InvalidReference(
            "subagent terminal acceptance requires a subagent terminal fact".to_owned(),
        ));
    };
    if event.attempt_id.is_some() || event.turn_id.is_some() {
        return Err(StoreError::InvalidReference(
            "subagent terminal publication must not carry an attempt or turn envelope".to_owned(),
        ));
    }
    let canonical_event_id = crate::subagent_facts::terminal_event_id(subagent_id);
    if !event.event_id.as_str().is_empty() && event.event_id != canonical_event_id {
        return Err(StoreError::InvalidReference(format!(
            "subagent terminal event identity {} does not match the canonical identity {canonical_event_id}",
            event.event_id
        )));
    }
    let (committed_child_agent_id, _workspace, ownership, _) =
        find_subagent_ownership(transaction, subagent_id)?;
    if ownership != rustx_events::types::SubagentOwnershipKind::Normal {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} Workflow ownership cannot use parent terminal publication"
        )));
    }
    if committed_child_agent_id != *child_agent_id {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} terminal claims child agent {child_agent_id}, but durable ownership committed {committed_child_agent_id}"
        )));
    }
    let canonical_report_id = crate::subagent_facts::terminal_message_id(subagent_id);
    if *message_id != canonical_report_id {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} terminal references {message_id}, not its canonical report message {canonical_report_id}"
        )));
    }
    if report.message_id.as_ref() != Some(&canonical_report_id) {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} terminal report identity is not the canonical {canonical_report_id}"
        )));
    }
    if report.correlation.as_deref()
        != Some(crate::subagent_facts::terminal_correlation(subagent_id).as_str())
    {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} terminal report does not carry the canonical producer correlation"
        )));
    }
    if report.kind != rustx_transcript::message::types::ProducerTrigger::Actionable.inbound_kind() {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} terminal report has an ineligible inbound kind"
        )));
    }
    let success = matches!(state, rustx_events::types::SubagentTerminalState::Succeeded);
    validate_report_delivery(*state, delivery.as_ref(), &report.content)?;
    let provenance_ok = if success {
        report.source
            == UserSource::Agent {
                agent_id: child_agent_id.clone(),
            }
    } else {
        report.source == UserSource::Runtime
    };
    if !provenance_ok {
        return Err(StoreError::InvalidReference(format!(
            "subagent {subagent_id} terminal report provenance does not match its terminal state"
        )));
    }
    Ok(())
}

fn validate_agent_invocation(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
    origin: &rustx_events::runtime::subagent::AgentActivationOrigin,
) -> Result<(), StoreError> {
    use rustx_transcript::tools::types::ToolInvocationId;
    match origin.invocation_id() {
        None => Ok(()),
        Some(ToolInvocationId::Agent { call_id }) => {
            validate_tool_dependency(transaction, None, call_id, envelope, None, true)
        }
        Some(ToolInvocationId::Programmatic {
            attempt_id, parent, ..
        }) => {
            let invalid = || {
                StoreError::InvalidReference(
                "programmatic Agent invocation lacks its canonical parent occurrence in this attempt".into(),
            )
            };
            let owner = &parent.assistant_message_id;
            let commit = crate::sqlite::canonical::tools::assistant_commit(transaction, owner)?
                .ok_or_else(invalid)?;
            if commit.attempt_id.as_ref() != Some(attempt_id) || !active_owner(transaction, owner)?
            {
                return Err(invalid());
            }
            let MessageBlock::Assistant(assistant) = load_message_tx(transaction, owner)? else {
                return Err(invalid());
            };
            crate::sqlite::canonical::tools::call_at(&assistant, parent.block_index)
                .map_err(|_| invalid())?;
            Ok(())
        }
        Some(ToolInvocationId::Workflow { .. }) => Err(StoreError::InvalidReference(
            "Workflow Agent ownership requires its native Workflow origin".into(),
        )),
    }
}

pub fn validate_agent_admission_reference(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    use rustx_events::types::AgentActivationAdmissionPhase;
    let (agent_id, activation_id, origin, phase) = match &envelope.event {
        RuntimeEvent::AgentActivationAdmission {
            agent_id,
            activation_id,
            origin,
            phase,
        } => (agent_id, activation_id, origin, Some(phase)),
        RuntimeEvent::SubagentOwnershipCommitted {
            child_agent_id,
            subagent_id,
            origin,
            admitted_authority: None,
            ownership: rustx_events::types::SubagentOwnershipKind::Normal,
            ..
        } => (child_agent_id, subagent_id, origin, None),
        _ => return Ok(()),
    };
    let invalid = || {
        StoreError::InvalidReference(
            "Agent activation admission must reference its durable Agent and exact reservation"
                .to_owned(),
        )
    };
    if activation_id
        .conversation_ordinal(&envelope.conversation_id)
        .is_none()
    {
        return Err(invalid());
    }
    if let Some(phase) = phase
        && envelope.event_id != crate::subagent_facts::admission_event_id(activation_id, phase)
    {
        return Err(invalid());
    }
    let admitted: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM documents WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind=?2 AND key=?3 AND seq=1)",
            params![
                envelope.conversation_id.as_str(),
                AUTHORITY_KIND,
                agent_id.as_str()
            ],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Agent admission authority: {error}"))
        })?;
    if !admitted {
        return Err(invalid());
    }
    if matches!(phase, Some(AgentActivationAdmissionPhase::Reserved)) {
        return validate_agent_invocation(transaction, envelope, origin);
    }
    let reserved_id = crate::subagent_facts::admission_event_id(
        activation_id,
        &AgentActivationAdmissionPhase::Reserved,
    );
    let reserved = find_event_by_id(transaction, &reserved_id)?.ok_or_else(invalid)?;
    if !matches!(reserved.event, RuntimeEvent::AgentActivationAdmission {
        agent_id: owner, activation_id: target, origin: admitted_origin,
        phase: AgentActivationAdmissionPhase::Reserved,
    } if owner == *agent_id && target == *activation_id && admitted_origin == *origin)
    {
        return Err(invalid());
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
pub(super) fn validate_append(
    transaction: &Transaction<'_>,
    history: Option<&crate::sqlite::ConnectionOwner>,
    envelope: &RuntimeEventEnvelope,
    pending: Option<&MessageBlock>,
) -> Result<(), StoreError> {
    match &envelope.event {
        RuntimeEvent::ContextContributionEmitted { .. } => {
            return Err(StoreError::InvalidReference(
                "only a request start can emit a contribution".into(),
            ));
        }
        RuntimeEvent::ModelRetryScheduled {
            failed_request_id,
            retry_number,
            ..
        } => {
            let invalid = || {
                StoreError::InvalidReference(format!(
                    "retry {retry_number} does not follow request {failed_request_id}"
                ))
            };
            let failed = RequestIdentity {
                attempt_id: envelope.attempt_id.clone().ok_or_else(invalid)?,
                turn: envelope.turn_id.clone().ok_or_else(invalid)?,
                retry_number: retry_number.checked_sub(1).ok_or_else(invalid)?,
            };
            if failed.request_id() != *failed_request_id {
                return Err(invalid());
            }
        }
        RuntimeEvent::ModelRequestCompleted {
            owner, request_id, ..
        }
        | RuntimeEvent::ModelRequestFailed {
            owner, request_id, ..
        } => match owner {
            ModelRequestOwner::Agent { identity } => {
                if envelope.attempt_id.as_ref() != Some(&identity.attempt_id)
                    || envelope.turn_id.as_ref() != Some(&identity.turn)
                    || identity.request_id() != *request_id
                {
                    return Err(StoreError::InvalidReference(format!(
                        "foreign model outcome for {request_id}"
                    )));
                }
            }
            ModelRequestOwner::Auxiliary { .. } => {
                auxiliary::validate_request_terminal_event_tx(transaction, envelope)?;
            }
        },
        RuntimeEvent::ToolCallRequested {
            tool_call_id,
            tool_id,
        }
        | RuntimeEvent::ToolExecutionStarted {
            tool_call_id,
            tool_id,
        }
        | RuntimeEvent::ToolExecutionProgress {
            tool_call_id,
            tool_id,
            ..
        }
        | RuntimeEvent::ToolExecutionDeadlineFired {
            tool_call_id,
            tool_id,
            ..
        }
        | RuntimeEvent::ToolExecutionCancellationRequested {
            tool_call_id,
            tool_id,
            ..
        }
        | RuntimeEvent::ToolExecutionSettlementObserved {
            tool_call_id,
            tool_id,
            ..
        }
        | RuntimeEvent::ToolExecutionSettlementControlFailed {
            tool_call_id,
            tool_id,
            ..
        }
        | RuntimeEvent::ToolExecutionCompleted {
            tool_call_id,
            tool_id,
            ..
        }
        | RuntimeEvent::ToolExecutionFailed {
            tool_call_id,
            tool_id,
            ..
        } => {
            validate_tool_dependency(
                transaction,
                history,
                tool_call_id,
                envelope,
                Some(tool_id),
                false,
            )?;
        }
        RuntimeEvent::BackgroundExecutionCommitted {
            invocation_id,
            tool_id,
            ..
        } => {
            if let Some(call_id) = invocation_id.canonical_call_id() {
                validate_tool_dependency(
                    transaction,
                    history,
                    call_id,
                    envelope,
                    Some(tool_id),
                    true,
                )?;
            }
        }
        RuntimeEvent::SubagentOwnershipCommitted {
            subagent_id,
            origin,
            workspace,
            ownership,
            task_name,
            ..
        } => {
            match (ownership, origin) {
                (rustx_events::types::SubagentOwnershipKind::Workflow,
                 rustx_events::runtime::subagent::AgentActivationOrigin::Workflow { node_id })
                    if node_id.block.run.conversation_id == envelope.conversation_id => {}
                (rustx_events::types::SubagentOwnershipKind::Normal,
                 rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool { .. }
                 | rustx_events::runtime::subagent::AgentActivationOrigin::MessageTool { .. }
                 | rustx_events::runtime::subagent::AgentActivationOrigin::ClientControl) => {}
                _ => return Err(StoreError::InvalidReference(
                    "subagent ownership kind and origin must agree and name the admitting Workflow Conversation".into(),
                )),
            }
            if task_name.is_some()
                != (*ownership == rustx_events::types::SubagentOwnershipKind::Normal)
            {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} must carry an Agent task name exactly when it owns a durable Agent"
                )));
            }
            if !workspace.is_absolute() {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} has a non-absolute execution workspace binding"
                )));
            }
            validate_agent_invocation(transaction, envelope, origin)?;
            let canonical = crate::subagent_facts::subagent_ownership_event_id(subagent_id);
            if envelope.event_id != canonical {
                return Err(StoreError::InvalidReference(format!(
                    "subagent ownership event identity {} does not match the canonical identity {canonical} for {subagent_id}",
                    envelope.event_id
                )));
            }
            if find_event_by_id(transaction, &canonical)?.is_some() {
                return Err(StoreError::TerminalViolation(format!(
                    "subagent {subagent_id} already has a durable ownership fact"
                )));
            }
        }
        RuntimeEvent::InteractionRequested {
            interaction_id,
            subject,
        } => {
            let canonical =
                rustx_events::runtime::interaction::interaction_requested_event_id(interaction_id);
            if envelope.event_id != canonical {
                return Err(StoreError::InvalidReference(format!(
                    "interaction requested event identity {} does not match the canonical identity {canonical} for {interaction_id}",
                    envelope.event_id
                )));
            }
            validate_interaction_subject(subject).map_err(|message| {
                StoreError::InvalidReference(format!(
                    "interaction {interaction_id} requested an unbounded subject: {message}"
                ))
            })?;
            if envelope.attempt_id.is_some() || envelope.turn_id.is_some() {
                let (attempt_id, turn_id) = require_interaction_envelope(envelope, interaction_id)?;
                let workflow_node = match subject {
                    InteractionSubject::Review { review } => Some(review.instance.as_ref()),
                    InteractionSubject::Questionnaire {
                        invocation_id:
                            rustx_transcript::tools::types::ToolInvocationId::Workflow { node, .. },
                        ..
                    } => Some(node.as_ref()),
                    _ => None,
                };
                if workflow_node.is_some_and(|node| {
                    node.block.run.conversation_id != envelope.conversation_id
                        || node.block.run.origin.attempt_id() != Some(attempt_id)
                }) {
                    return Err(StoreError::InvalidReference(
                        "interaction Workflow correlation differs from its owning envelope".into(),
                    ));
                }
                validate_approval_subject_against_canonical(
                    transaction,
                    &envelope.conversation_id,
                    interaction_id,
                    attempt_id,
                    turn_id,
                    subject,
                )?;
            } else {
                super::super::scheduled_workflow::validate_interaction_owner(
                    transaction,
                    &envelope.conversation_id,
                    interaction_id,
                    subject,
                    false,
                )?;
            }
            if find_event_by_id(transaction, &canonical)?.is_some() {
                return Err(StoreError::TerminalViolation(format!(
                    "interaction {interaction_id} already has a durable requested fact"
                )));
            }
        }
        RuntimeEvent::InteractionSettled {
            interaction_id,
            settlement,
        } => {
            let canonical =
                rustx_events::runtime::interaction::interaction_settled_event_id(interaction_id);
            if envelope.event_id != canonical {
                return Err(StoreError::InvalidReference(format!(
                    "interaction settled event identity {} does not match the canonical identity {canonical} for {interaction_id}",
                    envelope.event_id
                )));
            }
            let requested_id =
                rustx_events::runtime::interaction::interaction_requested_event_id(interaction_id);
            let requested = find_event_by_id(transaction, &requested_id)?.ok_or_else(|| {
                StoreError::InvalidReference(format!(
                    "interaction settlement has no durable requested fact for {interaction_id}"
                ))
            })?;
            let RuntimeEvent::InteractionRequested {
                interaction_id: embedded,
                subject,
            } = &requested.event
            else {
                return Err(StoreError::InvalidReference(format!(
                    "the interaction requested event {requested_id} is not the typed requested fact"
                )));
            };
            if embedded != interaction_id {
                return Err(StoreError::InvalidReference(format!(
                    "interaction requested event {requested_id} belongs to {embedded}, not {interaction_id}"
                )));
            }
            if envelope.attempt_id.is_some() || envelope.turn_id.is_some() {
                let _ = require_interaction_envelope(envelope, interaction_id)?;
            } else {
                super::super::scheduled_workflow::validate_interaction_owner(
                    transaction,
                    &envelope.conversation_id,
                    interaction_id,
                    subject,
                    true,
                )?;
            }
            if requested.attempt_id != envelope.attempt_id || requested.turn_id != envelope.turn_id
            {
                return Err(StoreError::InvalidReference(format!(
                    "interaction {interaction_id} settled under a foreign attempt or turn envelope"
                )));
            }
            validate_interaction_settlement(subject, settlement).map_err(|message| {
                StoreError::InvalidReference(format!(
                    "interaction {interaction_id} settlement is not one its requested subject could produce: {message}"
                ))
            })?;
        }
        RuntimeEvent::AssistantMessageCommitted { message_id, .. }
        | RuntimeEvent::ToolMessageCommitted { message_id, .. } => {
            let loaded;
            let message = if let Some(pending) = pending {
                pending
            } else {
                loaded = load_message_tx(transaction, message_id)?;
                &loaded
            };
            super::validate_canonical_event_for_message(message, &envelope.event)?;
            if let (MessageBlock::Tool(tool), Some(attempt), Some(turn)) =
                (message, &envelope.attempt_id, &envelope.turn_id)
                && let Some(owner) =
                    canonical_generation_owner(transaction, &tool.tool_call_id, attempt, turn)?
                && owner != tool.occurrence.assistant_message_id
            {
                return Err(StoreError::InvalidReference(
                    "Tool result event differs from its canonical Assistant occurrence".into(),
                ));
            }
        }
        RuntimeEvent::CompactionCompleted { .. } => {
            return Err(StoreError::InvalidReference(
                "compaction completion requires its atomic projection activation".into(),
            ));
        }
        RuntimeEvent::ModelRequestStarted { owner, .. } => match owner {
            ModelRequestOwner::Agent { .. } => {
                let _ = reconstruct_request_start_reference(transaction, envelope)?;
            }
            ModelRequestOwner::Auxiliary { .. } => {
                auxiliary::validate_request_start_event_tx(transaction, envelope)?;
            }
        },
        RuntimeEvent::AuxiliaryRetryScheduled { .. } => {
            auxiliary::validate_retry_event_tx(transaction, envelope)?;
        }
        RuntimeEvent::AuxiliaryCallStarted { .. } | RuntimeEvent::AuxiliaryCallSettled { .. } => {
            auxiliary::validate_call_event_tx(transaction, envelope)?;
        }
        RuntimeEvent::BackgroundTerminalPublished { message_id, .. } => {
            let notification = load_user_notification_tx(transaction, message_id, "background")?;
            if notification.source != UserSource::Runtime
                || !matches!(
                    notification.kind,
                    InboundKind::Message
                        | InboundKind::QueuedMessage
                        | InboundKind::RequiredResult
                        | InboundKind::Inject
                )
            {
                return Err(StoreError::InvalidReference(format!(
                    "background terminal fact references an ineligible notification {message_id}"
                )));
            }
        }
        RuntimeEvent::SubagentTerminalPublished {
            subagent_id,
            child_agent_id,
            message_id,
            report: delivery,
            state,
            ..
        } => {
            let expected_event_id = crate::subagent_facts::terminal_event_id(subagent_id);
            if envelope.event_id != expected_event_id {
                return Err(StoreError::InvalidReference(format!(
                    "subagent terminal event identity {} does not match the canonical identity {expected_event_id}",
                    envelope.event_id
                )));
            }
            if envelope.attempt_id.is_some() || envelope.turn_id.is_some() {
                return Err(StoreError::InvalidReference(
                    "subagent terminal publication must not carry an attempt or turn envelope"
                        .to_owned(),
                ));
            }
            if *message_id != crate::subagent_facts::terminal_message_id(subagent_id) {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} terminal references {message_id}, not its canonical report message {}",
                    crate::subagent_facts::terminal_message_id(subagent_id)
                )));
            }
            let (committed_child_agent_id, _workspace, ownership, _) =
                find_subagent_ownership(transaction, subagent_id)?;
            if ownership != rustx_events::types::SubagentOwnershipKind::Normal {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} Workflow ownership cannot use parent terminal publication"
                )));
            }
            if committed_child_agent_id != *child_agent_id {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} terminal claims child agent {child_agent_id}, but durable ownership committed {committed_child_agent_id}"
                )));
            }
            let publication = load_user_notification_tx(transaction, message_id, "subagent")?;
            validate_report_delivery(*state, delivery.as_ref(), &publication.content)?;
            let provenance_ok = match state {
                rustx_events::types::SubagentTerminalState::Succeeded => {
                    publication.source
                        == UserSource::Agent {
                            agent_id: child_agent_id.clone(),
                        }
                }
                rustx_events::types::SubagentTerminalState::Failed
                | rustx_events::types::SubagentTerminalState::TimedOut
                | rustx_events::types::SubagentTerminalState::LimitExceeded
                | rustx_events::types::SubagentTerminalState::Cancelled
                | rustx_events::types::SubagentTerminalState::Interrupted => {
                    publication.source == UserSource::Runtime
                }
            };
            if !provenance_ok
                || !matches!(
                    publication.kind,
                    InboundKind::Message | InboundKind::QueuedMessage
                )
            {
                return Err(StoreError::InvalidReference(format!(
                    "subagent terminal fact references an ineligible publication {message_id}"
                )));
            }
        }
        RuntimeEvent::SubagentPhysicalSettlementProven {
            subagent_id,
            child_agent_id,
        } => {
            if envelope.event_id != crate::subagent_facts::physical_settlement_event_id(subagent_id)
                || envelope.attempt_id.is_some()
                || envelope.turn_id.is_some()
            {
                return Err(StoreError::InvalidReference(
                    "invalid physical settlement proof identity".into(),
                ));
            }
            let (owner, _, ownership, _) = find_subagent_ownership(transaction, subagent_id)?;
            let terminal_id = match ownership {
                rustx_events::types::SubagentOwnershipKind::Normal => {
                    crate::subagent_facts::terminal_event_id(subagent_id)
                }
                rustx_events::types::SubagentOwnershipKind::Workflow => {
                    crate::subagent_facts::terminal_settlement_event_id(subagent_id)
                }
            };
            let terminal = super::find_event_json_by_id(
                transaction,
                terminal_id.as_str(),
                "physical settlement terminal lookup",
            )?;
            let terminal = terminal.ok_or_else(|| {
                StoreError::InvalidReference(
                    "physical settlement without terminal publication".into(),
                )
            })?;
            let terminal: RuntimeEventEnvelope = decode(&terminal, "physical settlement terminal")?;
            if owner != *child_agent_id
                || !matches!(
                    terminal.event,
                    RuntimeEvent::SubagentTerminalPublished {
                        physical_settlement_proven: false,
                        ..
                    } | RuntimeEvent::SubagentTerminalSettled {
                        physical_settlement_proven: false,
                        ..
                    }
                )
            {
                return Err(StoreError::InvalidReference(
                    "physical settlement does not name an unresolved terminal".into(),
                ));
            }
        }
        RuntimeEvent::SubagentTerminalSettled {
            subagent_id,
            child_agent_id,
            ..
        } => {
            let expected_event_id =
                crate::subagent_facts::terminal_settlement_event_id(subagent_id);
            if envelope.event_id != expected_event_id {
                return Err(StoreError::InvalidReference(format!(
                    "Workflow subagent terminal event identity {} does not match the canonical identity {expected_event_id}",
                    envelope.event_id
                )));
            }
            let (committed_child_agent_id, _workspace, ownership, _) =
                find_subagent_ownership(transaction, subagent_id)?;
            if ownership != rustx_events::types::SubagentOwnershipKind::Workflow {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} normal ownership cannot use Workflow terminal settlement"
                )));
            }
            if committed_child_agent_id != *child_agent_id {
                return Err(StoreError::InvalidReference(format!(
                    "Workflow subagent {subagent_id} terminal claims child agent {child_agent_id}, but durable ownership committed {committed_child_agent_id}"
                )));
            }
        }
        RuntimeEvent::WorkflowAgentOutputCommitted {
            subagent_id,
            workflow_id,
            run_id,
            node_id,
            output,
            ..
        } => {
            let expected_event_id = crate::subagent_facts::workflow_output_event_id(subagent_id);
            if envelope.event_id != expected_event_id {
                return Err(StoreError::InvalidReference(format!(
                    "Workflow output event identity {} does not match the canonical identity {expected_event_id}",
                    envelope.event_id
                )));
            }
            if node_id.node.is_empty()
                || node_id.node.len() > 64
                || !node_id.block.has_valid_nesting()
                || node_id
                    .block
                    .definition
                    .blocks
                    .iter()
                    .any(|key| key.is_empty() || key.len() > 64)
            {
                return Err(StoreError::InvalidReference(
                    "Workflow output event has an invalid node identity".to_owned(),
                ));
            }
            if &node_id.block.run != run_id || &node_id.block.definition.workflow_id != workflow_id
            {
                return Err(StoreError::InvalidReference(
                    "Workflow output run and definition disagree with its node identity".to_owned(),
                ));
            }
            let encoded = serde_json::to_vec(output)
                .map_err(|error| storage(format!("Workflow output event encoding: {error}")))?;
            if encoded.len() > rustx_transcript::runtime::workflow::MAX_VALUE_BYTES {
                return Err(StoreError::InvalidReference(
                    "Workflow output event exceeds the bounded value size".to_owned(),
                ));
            }
            let (_, _, ownership, origin) = find_subagent_ownership(transaction, subagent_id)?;
            if ownership != rustx_events::types::SubagentOwnershipKind::Workflow {
                return Err(StoreError::InvalidReference(format!(
                    "subagent {subagent_id} normal ownership cannot commit a Workflow output"
                )));
            }
            if !matches!(origin, rustx_events::runtime::subagent::AgentActivationOrigin::Workflow { node_id: owned } if owned.as_ref() == node_id)
            {
                return Err(StoreError::InvalidReference(
                    "Workflow output node differs from the committed child ownership origin"
                        .to_owned(),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
pub fn validate_event_reference(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    validate_append(transaction, None, envelope, None)
}
