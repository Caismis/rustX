//! Workflow receipts share the target conversation's native writer and SQLite transaction.
use super::{SqliteConversationStore, decode, encode, storage};
use crate::ConversationStoreError;
use crate::scheduler::{ScheduleBinding, ScheduleTriggerId, content::WorkflowDescriptor};
use crate::workflow::scheduled::{
    MAX_SCHEDULED_WORKFLOW_VALUE_BYTES, PinnedScheduledWorkflow,
    lifecycle::{
        ClaimedScheduledWorkflow, QuiescenceSource, ScheduledEffectKind, ScheduledEffectOwner,
        ScheduledWorkflowEffect, ScheduledWorkflowHead, ScheduledWorkflowOutcome,
        ScheduledWorkflowOwnerRetirement, ScheduledWorkflowQuiescence, ScheduledWorkflowRecovery,
        ScheduledWorkflowSettlement, ScheduledWorkflowStart, ScheduledWorkflowStartId,
        ScheduledWorkflowState, bounded_reason,
    },
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction, params};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::runtime::identity::ConversationId;
use rustx_types::runtime::workflow::{WorkflowNodeInstance, WorkflowRunId, WorkflowRunOrigin};
use sha2::{Digest, Sha256};

#[allow(clippy::needless_pass_by_value)] // Owned map_err adapter.
fn sql(e: rusqlite::Error) -> ConversationStoreError {
    storage(format!("scheduled Workflow: {e}"))
}
pub const START_KIND: &str = "scheduled_start_seconds";
pub const EFFECT_KIND: &str = "scheduled_effect";
const MANIFEST_KIND: &str = "scheduled-manifest";
const PAYLOAD_KIND: &str = "scheduled-payload";
/// The id range of one start's effects: every id starts with `{start}/` while
/// `{start}0` is the first id after that range because `'/' < '0'`.
fn effect_range(start: &ScheduledWorkflowStartId) -> (String, String) {
    let start = start.as_str();
    (format!("{start}/"), format!("{start}0"))
}
/// One effect is keyed by its start and its node, so begin, update and
/// recovery all read it with one primary-key probe.
fn effect_id(start: &ScheduledWorkflowStartId, node_key: &str) -> String {
    format!("{}/{node_key}", start.as_str())
}
/// The fixed-width sortable due key of one effect ordinal, which is how
/// recovery pages a start's effects in admission order.
fn ordinal_key(ordinal: u64) -> String {
    format!("{ordinal:020}")
}
fn ordinal_of_key(key: &str) -> Result<u64, ConversationStoreError> {
    key.parse()
        .map_err(|_| storage("invalid scheduled effect ordinal"))
}

/// The task status of one start from its durable state.
fn status(state: &ScheduledWorkflowState) -> &'static str {
    match state {
        ScheduledWorkflowState::Accepted { .. } => crate::records::tasks::PENDING,
        ScheduledWorkflowState::Claimed { .. } => crate::records::tasks::RUNNING,
        ScheduledWorkflowState::Settled { .. } => crate::records::tasks::TERMINAL,
    }
}

/// The due column of one start: its acceptance instant while it is open, so
/// the open FIFO order is `(accepted_at, id)`, and its settlement instant once
/// it is terminal, so retention can order the settled starts. Pruning clears
/// the column, which is how a settled start stops being retention-eligible.
fn due_at(head: &ScheduledWorkflowHead) -> String {
    match &head.state {
        ScheduledWorkflowState::Accepted { .. } | ScheduledWorkflowState::Claimed { .. } => {
            crate::records::tasks::instant(head.accepted_at)
        }
        ScheduledWorkflowState::Settled { settled_at, .. } => {
            crate::records::tasks::instant(*settled_at)
        }
    }
}

/// The payload's base revision: the exact contract and arguments text, kept
/// as they were admitted.
#[derive(serde::Serialize, serde::Deserialize)]
struct Payload {
    contract: WorkflowDescriptor,
    arguments: Box<serde_json::value::RawValue>,
}

/// Read the head of one start, checking its stored size and identity. The task
/// row's status is the index of the head's state, so the two must agree.
pub fn head(
    c: &Connection,
    id: &ScheduledWorkflowStartId,
) -> Result<Option<ScheduledWorkflowHead>, ConversationStoreError> {
    let Some(task) =
        crate::records::tasks::read_task(c, &conversation_of(c)?, START_KIND, id.as_str())?
    else {
        return Ok(None);
    };
    decode_head(&task, id)
}

/// Decode one start task's record as its head.
fn decode_head(
    task: &crate::records::tasks::Task,
    id: &ScheduledWorkflowStartId,
) -> Result<Option<ScheduledWorkflowHead>, ConversationStoreError> {
    if task.record.len() > 16384 {
        return Err(storage("scheduled header exceeds native bound"));
    }
    let h: ScheduledWorkflowHead = decode(&task.record, "scheduled start header")?;
    if &h.id != id
        || ScheduledWorkflowStartId::for_trigger(&h.trigger_id) != h.id
        || h.run_id.invocation != 1
        || status(&h.state) != task.status
        || h.run_id.conversation_id != h.binding.conversation_id
        || !matches!(&h.run_id.origin,WorkflowRunOrigin::Scheduled{start_id} if start_id==id)
    {
        return Err(storage("scheduled header identity or state index differs"));
    }
    Ok(Some(h))
}

/// Decode one start task row as its head, without knowing its id beforehand.
pub fn head_of(
    task: &crate::records::tasks::Task,
) -> Result<ScheduledWorkflowHead, ConversationStoreError> {
    let id = ScheduledWorkflowStartId::try_from(task.id.clone()).map_err(storage)?;
    decode_head(task, &id)?.ok_or_else(|| storage("pending scheduled identity disappeared"))
}

/// The conversation whose store owns this connection.
fn conversation_of(c: &Connection) -> Result<ConversationId, ConversationStoreError> {
    Ok(ConversationId::new(
        c.query_row("SELECT rustx_conversation()", [], |row| {
            row.get::<_, String>(0)
        })
        .map_err(sql)?,
    ))
}

fn save(tx: &Connection, h: &ScheduledWorkflowHead) -> Result<(), ConversationStoreError> {
    let conversation = &h.binding.conversation_id;
    let json = encode(h, "scheduled start header")?;
    if json.len() > 16384 {
        return Err(ConversationStoreError::ResourceBoundExceeded(
            "scheduled start header".into(),
        ));
    }
    crate::records::tasks::put_task(
        tx,
        conversation,
        START_KIND,
        h.id.as_str(),
        status(&h.state),
        Some(&due_at(h)),
        h,
    )?;
    // Settlement changes outstanding Scheduler capacity, even after the definition was pruned.
    super::schedule::advance_generation(tx, conversation)?;
    if let ScheduledWorkflowState::Settled { settled_at, .. } = &h.state {
        super::schedule::prune(tx, conversation, *settled_at)?;
    }
    Ok(())
}
pub fn accept_tx(
    tx: &Transaction<'_>,
    conversation: &ConversationId,
    binding: &ScheduleBinding,
    trigger: ScheduleTriggerId,
    contract: &PinnedScheduledWorkflow,
    arguments: &serde_json::Value,
    now: DateTime<Utc>,
) -> Result<ScheduledWorkflowHead, ConversationStoreError> {
    if &binding.conversation_id != conversation {
        return Err(ConversationStoreError::InvalidReference(
            "scheduled start binding mismatch".into(),
        ));
    }
    let args_json = encode(arguments, "scheduled Workflow arguments")?;
    if args_json.len() > MAX_SCHEDULED_WORKFLOW_VALUE_BYTES {
        return Err(ConversationStoreError::ResourceBoundExceeded(
            "scheduled Workflow contract or arguments".into(),
        ));
    }
    let id = ScheduledWorkflowStartId::for_trigger(&trigger);
    let h = ScheduledWorkflowHead {
        run_id: WorkflowRunId {
            conversation_id: binding.conversation_id.clone(),
            origin: WorkflowRunOrigin::Scheduled {
                start_id: id.clone(),
            },
            invocation: 1,
        },
        id,
        trigger_id: trigger,
        binding: binding.clone(),
        accepted_at: now,
        state: ScheduledWorkflowState::Accepted {
            waiting: None,
            retry_after: None,
        },
        cancellation_requested_at: None,
        recovery_blocked: None,
        native_quiescence_proven: false,
        result_digest: None,
    };
    // An admission retry may recover the receipt, but must never reset a Claim.
    crate::records::tasks::create_task(
        tx,
        conversation,
        START_KIND,
        h.id.as_str(),
        status(&h.state),
        Some(&due_at(&h)),
        &h,
    )?;
    let (descriptor, manifest) =
        WorkflowDescriptor::freeze(contract).map_err(|e| storage(e.to_string()))?;
    let mut remaining = manifest.as_str();
    while !remaining.is_empty() {
        let (part, rest) = remaining.split_at(remaining.floor_char_boundary(32 * 1024));
        let page = encode(&part, "manifest page")?;
        if remaining.len() == manifest.len() {
            crate::records::documents::create_document_base(
                tx,
                conversation.as_str(),
                MANIFEST_KIND,
                h.id.as_str(),
                None,
                &page,
            )?;
        } else {
            crate::records::documents::append_document_revision(
                tx,
                conversation.as_str(),
                MANIFEST_KIND,
                h.id.as_str(),
                &page,
            )?;
        }
        remaining = rest;
    }
    let payload = Payload {
        contract: descriptor,
        arguments: raw(args_json),
    };
    crate::records::documents::put_document_current(
        tx,
        conversation.as_str(),
        PAYLOAD_KIND,
        h.id.as_str(),
        None,
        None,
        &encode(&payload, "scheduled payload")?,
    )?;
    Ok(h)
}

/// Wrap one exact JSON text so a document stores it verbatim.
fn raw(json: String) -> Box<serde_json::value::RawValue> {
    serde_json::value::RawValue::from_string(json).expect("serialized JSON")
}

/// Drop the payload and effects of one settled start, keeping its head so the
/// start keeps its lifetime identity, and return how many items went away.
pub fn prune_start(
    tx: &Connection,
    conversation: &ConversationId,
    id: &str,
) -> Result<usize, ConversationStoreError> {
    let (from, before) =
        effect_range(&ScheduledWorkflowStartId::try_from(id.to_owned()).map_err(storage)?);
    let effects =
        crate::records::tasks::delete_tasks_between(tx, conversation, EFFECT_KIND, &from, &before)?;
    crate::records::documents::retire_document(tx, conversation.as_str(), PAYLOAD_KIND, id)?;
    crate::records::tasks::set_task_due(tx, conversation, START_KIND, id, None)?;
    crate::records::documents::retire_document(tx, conversation.as_str(), MANIFEST_KIND, id)?;
    Ok(effects + 1)
}

/// The bounded payload of one start, or `None` for a pruned one. The result
/// is the payload's one append revision.
fn payload(
    tx: &Connection,
    conversation: &ConversationId,
    id: &ScheduledWorkflowStartId,
) -> Result<Option<(Payload, Option<String>)>, ConversationStoreError> {
    let Some(value) = crate::records::documents::read_document(
        tx,
        conversation.as_str(),
        PAYLOAD_KIND,
        id.as_str(),
    )?
    else {
        return Ok(None);
    };
    let base: Payload = decode(&value.content, "scheduled payload")?;
    let result = match value.appends.as_slice() {
        [] => None,
        [result] => Some(result.clone()),
        _ => return Err(storage("scheduled payload has more than one Return")),
    };
    Ok(Some((base, result)))
}

/// Decode one stored payload under its read-time bounds. The contract, the
/// arguments and the Return are each bounded separately, exactly as they were
/// bounded at admission.
type DecodedPayload = (
    Option<PinnedScheduledWorkflow>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
);
fn decode_payload(
    tx: &Connection,
    id: &ScheduledWorkflowStartId,
    payload: (Payload, Option<String>),
) -> Result<DecodedPayload, ConversationStoreError> {
    let (
        Payload {
            contract,
            arguments,
        },
        result,
    ) = payload;
    let arguments_text = arguments.get();
    if arguments_text.len() > MAX_SCHEDULED_WORKFLOW_VALUE_BYTES {
        return Err(storage(
            "nonterminal scheduled start lost its bounded contract",
        ));
    }
    let manifest = crate::records::documents::read_document(
        tx,
        conversation_of(tx)?.as_str(),
        MANIFEST_KIND,
        id.as_str(),
    )?
    .ok_or_else(|| storage("missing scheduled Workflow manifest"))?;
    let mut text: String = decode(&manifest.content, "manifest page")?;
    for page in manifest.appends {
        text.push_str(&decode::<String>(&page, "manifest page")?);
    }
    Ok((
        Some(contract.verify(&text).map_err(|e| storage(e.to_string()))?),
        Some(decode(arguments_text, "scheduled arguments")?),
        match result {
            Some(result) if result.len() <= MAX_SCHEDULED_WORKFLOW_VALUE_BYTES => {
                Some(decode(&result, "scheduled result")?)
            }
            Some(_) => return Err(storage("scheduled Return exceeds native bound")),
            None => None,
        },
    ))
}

/// The effect receipt of one node inside one start, if it exists: one probe of
/// the task primary key.
fn effect_at(
    tx: &Connection,
    conversation: &ConversationId,
    start: &ScheduledWorkflowStartId,
    node: &WorkflowNodeInstance,
) -> Result<Option<crate::records::tasks::Task>, ConversationStoreError> {
    crate::records::tasks::read_task(
        tx,
        conversation,
        EFFECT_KIND,
        &effect_id(start, &node_key(node)),
    )
}

/// Read one page of a start's effects after `after`, each checked against the
/// identity in its id and the start's run.
fn read_effects(
    tx: &Connection,
    conversation: &ConversationId,
    h: &ScheduledWorkflowHead,
    after: u64,
    limit: u32,
) -> Result<Vec<ScheduledWorkflowEffect>, ConversationStoreError> {
    let (from, before) = effect_range(&h.id);
    crate::records::tasks::read_tasks_after_due(
        tx,
        conversation,
        EFFECT_KIND,
        crate::records::tasks::TERMINAL,
        &from,
        &before,
        &ordinal_key(after),
        limit,
    )?
    .into_iter()
    .map(|task| {
        if task.record.len() > 4096 {
            return Err(storage("scheduled effect exceeds native bound"));
        }
        let effect: ScheduledWorkflowEffect = decode(&task.record, "scheduled effect")?;
        if task.id != effect_id(&h.id, &node_key(&effect.node))
            || task.due_at.as_deref() != Some(ordinal_key(effect.ordinal).as_str())
            || effect.node.block.run != h.run_id
        {
            return Err(storage("scheduled effect identity differs"));
        }
        Ok(effect)
    })
    .collect()
}

fn require_claim(
    c: &Connection,
    id: &ScheduledWorkflowStartId,
    claimant: &str,
) -> Result<ScheduledWorkflowHead, ConversationStoreError> {
    let h = head(c, id)?.ok_or_else(|| storage("scheduled claim disappeared"))?;
    if !matches!(&h.state,ScheduledWorkflowState::Claimed{owner,..} if owner==claimant) {
        return Err(ConversationStoreError::InvalidReference(
            "scheduled execution no longer owns its claim".into(),
        ));
    }
    Ok(h)
}
fn node_key(node: &WorkflowNodeInstance) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(node).expect("native node identity"))
    )
}

#[allow(clippy::missing_errors_doc)]
impl SqliteConversationStore {
    pub fn scheduled_workflow_get(
        &self,
        id: &ScheduledWorkflowStartId,
    ) -> Result<Option<ScheduledWorkflowStart>, ConversationStoreError> {
        self.read_transaction(|tx| {
            let Some(h) = head(tx, id)? else {
                return Ok(None);
            };
            if h.binding.conversation_id != self.conversation_id {
                return Err(storage("foreign scheduled start"));
            }
            let (contract, arguments, result) = match payload(tx, &self.conversation_id, id)? {
                Some(payload) => decode_payload(tx, id, payload)?,
                None => (None, None, None),
            };
            if !matches!(h.state, ScheduledWorkflowState::Settled { .. })
                && (contract.is_none() || arguments.is_none())
            {
                return Err(storage(
                    "nonterminal scheduled start lost its bounded contract",
                ));
            }
            Ok(Some(ScheduledWorkflowStart {
                head: h,
                contract,
                arguments,
                result,
            }))
        })
    }

    pub fn scheduled_workflow_pending(
        &self,
        limit: u32,
    ) -> Result<Vec<ScheduledWorkflowHead>, ConversationStoreError> {
        if !(1..=256).contains(&limit) {
            return Err(ConversationStoreError::ResourceBoundExceeded(
                "scheduled start page".into(),
            ));
        }
        let c = self.lock()?;
        crate::records::tasks::read_open_tasks(&c, &self.conversation_id, START_KIND, limit)?
            .iter()
            .map(head_of)
            .collect()
    }

    pub fn scheduled_workflow_claim(
        &self,
        id: &ScheduledWorkflowStartId,
        expected: &PinnedScheduledWorkflow,
        owner: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<ClaimedScheduledWorkflow>, ConversationStoreError> {
        if owner.is_empty() || owner.len() > 128 {
            return Err(ConversationStoreError::InvalidReference(
                "invalid scheduled execution owner".into(),
            ));
        }
        let conversation = self.conversation_id.clone();
        let id = id.clone();
        let expected = expected.clone();
        let owner = owner.to_owned();
        let result = self.write_batch(move |tx| {
            let id = &id;
            let expected = &expected;
            let Some(mut h) = head(tx, id)? else {
                return Ok(None);
            };
            if !matches!(h.state, ScheduledWorkflowState::Accepted { .. })
                || h.cancellation_requested_at.is_some()
            {
                return Ok(None);
            }
            let stored = payload(tx, &conversation, id)?
                .ok_or_else(|| storage("nonterminal scheduled start lost its bounded contract"))?;
            let (Some(persisted), Some(args), None) = decode_payload(tx, id, stored)? else {
                return Err(storage("invalid unclaimed scheduled payload"));
            };
            if h.binding.conversation_id != conversation
                || !persisted.matches_execution_contract(expected)
            {
                return Err(ConversationStoreError::InvalidReference(
                    "scheduled contract changed before claim".into(),
                ));
            }
            h.state = ScheduledWorkflowState::Claimed {
                owner,
                claimed_at: now,
                effects_started: false,
            };
            save(tx, &h)?;
            crate::process_death::reach("before:scheduled_workflow_claim");
            Ok(Some(ClaimedScheduledWorkflow {
                start: ScheduledWorkflowStart {
                    head: h,
                    contract: Some(persisted),
                    arguments: Some(args),
                    result: None,
                },
            }))
        })?;
        if result.is_some() {
            crate::process_death::reach("after:scheduled_workflow_claim");
        }
        Ok(result)
    }

    pub fn scheduled_workflow_wait(
        &self,
        id: &ScheduledWorkflowStartId,
        reason: &str,
        retry_after: DateTime<Utc>,
    ) -> Result<(), ConversationStoreError> {
        let id = id.clone();
        let reason = bounded_reason(reason);
        self.write_batch(move |tx| {
            if let Some(mut h) = head(tx, &id)?
                && matches!(h.state, ScheduledWorkflowState::Accepted { .. })
            {
                h.state = ScheduledWorkflowState::Accepted {
                    waiting: Some(reason),
                    retry_after: Some(retry_after),
                };
                save(tx, &h)?;
            }
            Ok(())
        })
    }
    pub fn scheduled_workflow_reject(
        &self,
        id: &ScheduledWorkflowStartId,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, ConversationStoreError> {
        let id = id.clone();
        let reason = bounded_reason(reason);
        self.write_batch(move |tx| {
            let Some(mut h) = head(tx, &id)? else {
                return Ok(false);
            };
            if !matches!(h.state, ScheduledWorkflowState::Accepted { .. }) {
                return Ok(false);
            }
            h.state = ScheduledWorkflowState::Settled {
                outcome: ScheduledWorkflowOutcome::RejectedBeforeStart { reason },
                settled_at: now,
            };
            h.native_quiescence_proven = true;
            save(tx, &h)?;
            Ok(true)
        })
    }
    pub fn scheduled_workflow_cancel(
        &self,
        id: &ScheduledWorkflowStartId,
        now: DateTime<Utc>,
    ) -> Result<Option<ScheduledWorkflowHead>, ConversationStoreError> {
        let id = id.clone();
        self.write_batch(move |tx| {
            let Some(mut h) = head(tx, &id)? else {
                return Ok(None);
            };
            if !matches!(h.state, ScheduledWorkflowState::Settled { .. }) {
                h.cancellation_requested_at.get_or_insert(now);
                if matches!(h.state, ScheduledWorkflowState::Accepted { .. }) {
                    h.state = ScheduledWorkflowState::Settled {
                        outcome: ScheduledWorkflowOutcome::Cancelled,
                        settled_at: now,
                    };
                    h.native_quiescence_proven = true;
                }
                save(tx, &h)?;
            }
            Ok(Some(h))
        })
    }
    pub fn scheduled_workflow_begin_effect(
        &self,
        claim: &ClaimedScheduledWorkflow,
        node: &WorkflowNodeInstance,
        kind: ScheduledEffectKind,
    ) -> Result<(), ConversationStoreError> {
        let store = self.clone();
        let id = claim.start.head.id.clone();
        let claimant = claim.owner().to_owned();
        let node = node.clone();
        self.write_batch(move |tx| {
            let node = &node;
            let mut h = require_claim(tx, &id, &claimant)?;
            if h.cancellation_requested_at.is_some() {
                return Err(ConversationStoreError::OperationCancelled);
            }
            if node.block.run != h.run_id {
                return Err(ConversationStoreError::InvalidReference(
                    "foreign scheduled node".into(),
                ));
            }
            let conversation = &store.conversation_id;
            let (from, before) = effect_range(&h.id);
            // The last id of the range carries the highest ordinal.
            let ordinal = crate::records::tasks::read_last_due_between(
                tx,
                conversation,
                EFFECT_KIND,
                &from,
                &before,
            )?
            .map(|key| ordinal_of_key(&key))
            .transpose()?
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(ConversationStoreError::SequenceExhausted)?;
            if ordinal > 4096 {
                return Err(ConversationStoreError::ResourceBoundExceeded(
                    "scheduled effect count".into(),
                ));
            }
            let effect = ScheduledWorkflowEffect {
                ordinal,
                node: node.clone(),
                kind,
                owner: ScheduledEffectOwner::Preparing,
                physical_settlement_proven: false,
                diagnostic: None,
            };
            let json = encode(&effect, "scheduled effect")?;
            if json.len() > 4096 {
                return Err(ConversationStoreError::ResourceBoundExceeded(
                    "scheduled effect identity".into(),
                ));
            }
            if effect_at(tx, conversation, &h.id, node)?.is_some() {
                return Err(storage("scheduled effect identity differs"));
            }
            crate::records::tasks::create_task(
                tx,
                conversation,
                EFFECT_KIND,
                &effect_id(&h.id, &node_key(node)),
                crate::records::tasks::TERMINAL,
                Some(&ordinal_key(ordinal)),
                &effect,
            )?;
            if let ScheduledWorkflowState::Claimed {
                effects_started, ..
            } = &mut h.state
            {
                *effects_started = true;
            }
            save(tx, &h)?;
            Ok(())
        })
    }

    pub fn scheduled_workflow_effect_owner(
        &self,
        claim: &ClaimedScheduledWorkflow,
        node: &WorkflowNodeInstance,
        owner: ScheduledEffectOwner,
    ) -> Result<(), ConversationStoreError> {
        update_effect(
            self,
            &claim.start.head.id,
            claim.owner(),
            node,
            move |effect| {
                effect.owner = owner;
            },
        )
    }
    pub fn scheduled_workflow_effect_settled(
        &self,
        claim: &ClaimedScheduledWorkflow,
        node: &WorkflowNodeInstance,
        proven: bool,
        diagnostic: Option<&str>,
    ) -> Result<(), ConversationStoreError> {
        let diagnostic = diagnostic.map(bounded_reason);
        update_effect(
            self,
            &claim.start.head.id,
            claim.owner(),
            node,
            move |effect| {
                effect.physical_settlement_proven = proven;
                effect.diagnostic = diagnostic;
            },
        )
    }
    pub fn scheduled_workflow_recovery(
        &self,
        id: &ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
    ) -> Result<Option<ScheduledWorkflowRecovery>, ConversationStoreError> {
        if !(1..=100).contains(&limit) || after > i64::MAX as u64 {
            return Err(ConversationStoreError::ResourceBoundExceeded(
                "scheduled recovery page".into(),
            ));
        }
        // The writer publishes the Return and its digest together. Separate
        // statements must also read them (and the effects page) at one cut.
        self.read_transaction(|tx| {
            let Some(h) = head(tx, id)? else {
                return Ok(None);
            };
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(probe) = self.head_read_probe.lock().unwrap().take() {
                probe();
            }
            let effects = read_effects(tx, &self.conversation_id, &h, after, limit)?;
            let next_effect_ordinal = effects
                .last()
                .filter(|_| effects.len() == limit as usize)
                .map(|e| e.ordinal);
            let blocked = !matches!(h.state, ScheduledWorkflowState::Settled { .. });
            let result = match payload(tx, &self.conversation_id, id)? {
                Some((_, Some(result))) => {
                    if result.len() > MAX_SCHEDULED_WORKFLOW_VALUE_BYTES {
                        return Err(storage("scheduled Return exceeds native bound"));
                    }
                    if h.result_digest.as_deref()
                        != Some(format!("{:x}", Sha256::digest(result.as_bytes())).as_str())
                    {
                        return Err(storage("scheduled Return digest differs"));
                    }
                    Some(decode(&result, "scheduled Return")?)
                }
                Some((_, None)) | None => None,
            };
            Ok(Some(ScheduledWorkflowRecovery {
                start: Box::new(h),
                effects,
                result,
                next_effect_ordinal,
                capacity_blocked: blocked,
                deletion_blocked: blocked,
            }))
        })
    }

    #[allow(clippy::too_many_lines)] // One recovery transaction: head, effects, and proofs at one cut.
    pub fn scheduled_workflow_recover_effects(
        &self,
        id: &ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
        retired: &ScheduledWorkflowOwnerRetirement,
    ) -> Result<(), ConversationStoreError> {
        if retired.start_id != *id {
            return Err(storage("foreign scheduled retirement proof"));
        }
        let Some(start) = self.scheduled_workflow_get(id)? else {
            return Ok(());
        };
        if !matches!(start.head.state, ScheduledWorkflowState::Claimed { .. }) {
            return Ok(());
        }
        let record = start;
        if retired.interactions_closed || retired.recovered_writer {
            self.close_scheduled_interactions(id)?;
        }
        let Some(page) = self.scheduled_workflow_recovery(id, after, limit)? else {
            return Ok(());
        };
        for effect in page.effects {
            if effect.physical_settlement_proven {
                continue;
            }
            let proven = match &effect.owner {
                ScheduledEffectOwner::Agent { activation } => {
                    let mut c = self.lock()?;
                    let tx = c.transaction().map_err(sql)?;
                    let ownership = super::journal::find_event_by_id(
                        &tx,
                        &crate::subagent_facts::subagent_ownership_event_id(activation),
                    )?;
                    let owns=ownership.is_some_and(|event|matches!(event.event,RuntimeEvent::SubagentOwnershipCommitted{origin:rustx_types::runtime::subagent::AgentActivationOrigin::Workflow{node_id},..} if *node_id==effect.node));
                    let terminal = super::journal::find_event_by_id(
                        &tx,
                        &crate::subagent_facts::terminal_settlement_event_id(activation),
                    )?;
                    let physical = super::journal::find_event_by_id(
                        &tx,
                        &crate::subagent_facts::physical_settlement_event_id(activation),
                    )?;
                    owns && terminal.as_ref().is_some_and(|event| {
                        matches!(event.event, RuntimeEvent::SubagentTerminalSettled { .. })
                    }) && (terminal.is_some_and(|event| {
                        matches!(
                            event.event,
                            RuntimeEvent::SubagentTerminalSettled {
                                physical_settlement_proven: true,
                                ..
                            }
                        )
                    }) || physical.is_some_and(|event| {
                        matches!(
                            event.event,
                            RuntimeEvent::SubagentPhysicalSettlementProven { .. }
                        )
                    }))
                }
                ScheduledEffectOwner::Model { call_id } => {
                    let cut = self.auxiliary_audit_cut()?;
                    self.load_auxiliary_call(call_id,cut)?.is_some_and(|call|{
                        let expected=format!("{:x}",Sha256::digest(serde_json::to_vec(&effect.node).expect("native node identity")));
                        matches!(call.business_source,rustx_types::model::auxiliary::AuxiliaryBusinessSource::Business{namespace,reference} if namespace.as_str()=="workflow_node_instance" && reference.as_str()==expected) && call.settled_sequence.is_some() && call.outcome.is_some()
                    })
                }
                ScheduledEffectOwner::Preparing => match effect.kind {
                    ScheduledEffectKind::Agent => retired.agent_domain_quiescent,
                    ScheduledEffectKind::Tool | ScheduledEffectKind::Model => {
                        retired.recovered_writer
                    }
                    ScheduledEffectKind::Review => {
                        retired.interactions_closed || retired.recovered_writer
                    }
                },
                ScheduledEffectOwner::Review => {
                    retired.interactions_closed || retired.recovered_writer
                }
                ScheduledEffectOwner::Tool { .. } => {
                    let mut path = effect.node.block.definition.blocks.clone();
                    path.push(effect.node.node.clone());
                    retired.recovered_writer && record.contract.as_ref().is_some_and(|pin|pin.dependencies.iter().any(|dependency|matches!(dependency,crate::workflow::scheduled::ScheduledWorkflowDependency::Tool{path:at,selector:rustx_types::capabilities::selection::ExactToolSelector::Builtin{name},..} if at==&path && matches!(name.as_str(),"read"|"present"|"write"|"edit"|"find"|"ls"|"grep"|"ask_user_question"))))
                }
            };
            if proven {
                let ScheduledWorkflowState::Claimed { owner, .. } = &record.head.state else {
                    unreachable!("checked native recovery state")
                };
                update_effect(self, id, owner, &effect.node, |row| {
                    row.physical_settlement_proven = true;
                    row.diagnostic = Some("exact native owner quiescence proven".into());
                })?;
            } else if effect.diagnostic.is_none() {
                let reason = match &effect.owner {
                    ScheduledEffectOwner::Preparing => {
                        "recovery_blocked: native preparation lacks a positive retirement proof; inspect the original native owner"
                    }
                    ScheduledEffectOwner::Agent { .. } => {
                        "recovery_blocked: exact Agent terminal publication or native physical settlement proof is missing"
                    }
                    ScheduledEffectOwner::Model { .. } => {
                        "recovery_blocked: exact Auxiliary Call has no confirmed native terminal audit"
                    }
                    ScheduledEffectOwner::Tool { .. } => {
                        "recovery_blocked: this Tool has no retained positive native physical proof; use its supported owner controls, never infer retirement from process absence"
                    }
                    ScheduledEffectOwner::Review => {
                        "recovery_blocked: the native interaction scope has not retired"
                    }
                };
                let ScheduledWorkflowState::Claimed { owner, .. } = &record.head.state else {
                    unreachable!("native recovery state")
                };
                update_effect(self, id, owner, &effect.node, |row| {
                    row.diagnostic = Some(reason.into());
                })?;
            }
        }
        Ok(())
    }
    pub fn scheduled_workflow_blocked(
        &self,
        id: &ScheduledWorkflowStartId,
        reason: &str,
    ) -> Result<(), ConversationStoreError> {
        let id = id.clone();
        let reason = bounded_reason(reason);
        self.write_batch(move |tx| {
            let id = &id;
            if let Some(mut h) = head(tx, id)?
                && matches!(h.state, ScheduledWorkflowState::Claimed { .. })
                && h.recovery_blocked.as_ref() != Some(&reason)
            {
                h.recovery_blocked = Some(reason);
                save(tx, &h)?;
            }
            Ok(())
        })
    }
    pub fn scheduled_workflow_settle(
        &self,
        id: &ScheduledWorkflowStartId,
        outcome: ScheduledWorkflowOutcome,
        proof: ScheduledWorkflowQuiescence,
        result: Option<&serde_json::Value>,
        now: DateTime<Utc>,
    ) -> Result<ScheduledWorkflowSettlement, ConversationStoreError> {
        let store = self.clone();
        let id = id.clone();
        let result = result.cloned();
        let result = self.write_batch(move |tx| {
            let id = &id;
            let result = result.as_ref();
            let Some(mut h) = head(tx, id)? else {
                return Ok(ScheduledWorkflowSettlement::AlreadySettled);
            };
            let ScheduledWorkflowState::Claimed {
                effects_started, ..
            } = h.state
            else {
                return Ok(ScheduledWorkflowSettlement::AlreadySettled);
            };
            let (from, before) = effect_range(id);
            let unproven: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND task_key>=?3 AND task_key<?4
                                  AND coalesce(json_extract(record,'$.physical_settlement_proven'),0)!=1)",
                    params![store.conversation_id.as_str(), EFFECT_KIND, from, before],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            let ScheduledWorkflowQuiescence { source } = proof;
            match source {
                QuiescenceSource::RecoveredNoEffects if effects_started => {
                    return Ok(ScheduledWorkflowSettlement::AwaitingNativeProof);
                }
                QuiescenceSource::RecoveredOwners | QuiescenceSource::NativeExecutor if unproven => {
                    return Ok(ScheduledWorkflowSettlement::AwaitingNativeProof);
                }
                _ => {}
            }
            let pending_interactions:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM entries r INDEXED BY entries_journal_alias_idx WHERE r.conversation_id=rustx_conversation_row() AND r.event_id != r.wire_conversation_id || '-event-' || r.wire_sequence AND r.event_id GLOB ?1 AND NOT EXISTS(SELECT 1 FROM entries s INDEXED BY entries_journal_alias_idx WHERE s.conversation_id=rustx_conversation_row() AND s.event_id != s.wire_conversation_id || '-event-' || s.wire_sequence AND s.event_id=replace(r.event_id,'interaction-requested-event:','interaction-settled-event:')))",[format!("interaction-requested-event:scheduled:{id}:*")],|r|r.get(0)).map_err(sql)?;
            if pending_interactions {
                return Ok(ScheduledWorkflowSettlement::AwaitingNativeProof);
            }
            if matches!(outcome, ScheduledWorkflowOutcome::Completed) {
                if !matches!(source, QuiescenceSource::NativeExecutor) {
                    return Err(storage(
                        "recovery cannot manufacture successful Workflow output",
                    ));
                }
                let value =
                    result.ok_or_else(|| storage("completed Workflow lost its Return value"))?;
                let json = encode(value, "scheduled Workflow result")?;
                if json.len() > MAX_SCHEDULED_WORKFLOW_VALUE_BYTES {
                    return Err(ConversationStoreError::ResourceBoundExceeded(
                        "scheduled Return value".into(),
                    ));
                }
                h.result_digest = Some(format!("{:x}", Sha256::digest(json.as_bytes())));
                // The Return is one append revision of the payload document.
                crate::records::documents::append_document_revision(
                    tx,
                    store.conversation_id.as_str(),
                    PAYLOAD_KIND,
                    id.as_str(),
                    &json,
                )?;
            } else if result.is_some() {
                return Err(storage("failed Workflow cannot publish a Return value"));
            }
            h.state = ScheduledWorkflowState::Settled {
                outcome,
                settled_at: now,
            };
            h.native_quiescence_proven = true;
            h.recovery_blocked = None;
            save(tx, &h)?;
            crate::process_death::reach("before:scheduled_workflow_settle");
            Ok(ScheduledWorkflowSettlement::Settled)
        })?;
        if matches!(result, ScheduledWorkflowSettlement::Settled) {
            crate::process_death::reach("after:scheduled_workflow_settle");
        }
        Ok(result)
    }
}
fn update_effect(
    store: &SqliteConversationStore,
    id: &ScheduledWorkflowStartId,
    owner: &str,
    node: &WorkflowNodeInstance,
    change: impl FnOnce(&mut ScheduledWorkflowEffect) + Send + 'static,
) -> Result<(), ConversationStoreError> {
    let conversation = store.conversation_id.clone();
    let id = id.clone();
    let owner = owner.to_owned();
    let node = node.clone();
    store.write_batch(move |tx| {
        let id = &id;
        let owner = owner.as_str();
        let node = &node;
        let h = head(tx, id)?.ok_or_else(|| storage("scheduled owner disappeared"))?;
        if !matches!(&h.state,ScheduledWorkflowState::Claimed{owner:held,..} if held==owner) {
            return Err(storage("scheduled effect owner changed"));
        }
        let task = effect_at(tx, &conversation, &h.id, node)?
            .ok_or_else(|| storage("scheduled effect identity differs"))?;
        if task.record.len() > 4096 {
            return Err(storage("scheduled effect exceeds native bound"));
        }
        let mut effect: ScheduledWorkflowEffect = decode(&task.record, "scheduled effect")?;
        change(&mut effect);
        let json = encode(&effect, "scheduled effect")?;
        if json.len() > 4096 {
            return Err(ConversationStoreError::ResourceBoundExceeded(
                "scheduled effect".into(),
            ));
        }
        crate::records::tasks::put_task(
            tx,
            &conversation,
            EFFECT_KIND,
            &task.id,
            crate::records::tasks::TERMINAL,
            task.due_at.as_deref(),
            &effect,
        )?;
        Ok(())
    })
}

/// Durable Claim and required effect receipt, never best-effort Workflow events,
/// authorize an interaction without a Human Attempt/model turn.
pub fn validate_interaction_owner(
    tx: &Transaction<'_>,
    conversation: &rustx_types::runtime::identity::ConversationId,
    id: &rustx_types::runtime::identity::InteractionId,
    subject: &rustx_types::events::interaction::InteractionSubject,
    settlement: bool,
) -> Result<(), ConversationStoreError> {
    use rustx_types::events::interaction::InteractionSubject;
    let node = match subject {
        InteractionSubject::Approval {
            invocation_id: rustx_types::tools::types::ToolInvocationId::Workflow { node, .. },
            ..
        }
        | InteractionSubject::Questionnaire {
            invocation_id: rustx_types::tools::types::ToolInvocationId::Workflow { node, .. },
            ..
        } => node.as_ref(),
        InteractionSubject::Review { review } => review.instance.as_ref(),
        _ => {
            return Err(ConversationStoreError::InvalidReference(
                "scheduled interaction lacks a native Workflow node".into(),
            ));
        }
    };
    let WorkflowRunOrigin::Scheduled { start_id } = &node.block.run.origin else {
        return Err(ConversationStoreError::InvalidReference(
            "interaction lacks a real Scheduled origin".into(),
        ));
    };
    let h = head(tx, start_id)?
        .ok_or_else(|| storage("scheduled interaction has no admitted start"))?;
    if &node.block.run.conversation_id != conversation
        || h.run_id != node.block.run
        || !matches!(h.state, ScheduledWorkflowState::Claimed { .. })
        || !id.as_str().starts_with(&format!("scheduled:{start_id}:"))
    {
        return Err(ConversationStoreError::InvalidReference(
            "scheduled interaction differs from its durable Claim".into(),
        ));
    }
    if !settlement && h.cancellation_requested_at.is_some() {
        return Err(ConversationStoreError::OperationCancelled);
    }
    if !settlement && let InteractionSubject::Approval { invocation_id, .. } = subject {
        let exists = super::journal::terminal_sequence(
            tx,
            &super::journal::reference::native_approval_key(invocation_id),
        )?
        .is_some();
        if exists {
            return Err(storage(
                "scheduled native invocation already requested approval",
            ));
        }
    }
    let exists = effect_at(tx, &node.block.run.conversation_id, start_id, node)?.is_some();
    if !exists {
        return Err(ConversationStoreError::InvalidReference(
            "scheduled interaction has no required native effect receipt".into(),
        ));
    }
    Ok(())
}

impl SqliteConversationStore {
    /// The old graph/requester is fenced out by the native caller before this
    /// cancellation audit is committed. This never reopens a prompt waiter.
    fn close_scheduled_interactions(
        &self,
        id: &ScheduledWorkflowStartId,
    ) -> Result<(), ConversationStoreError> {
        use crate::ConversationInteractionAudit;
        let requests = {
            let c = self.lock()?;
            let mut query=c.prepare("SELECT r.event_json FROM entries r INDEXED BY entries_journal_alias_idx WHERE r.conversation_id=rustx_conversation_row() AND r.event_id != r.wire_conversation_id || '-event-' || r.wire_sequence AND r.event_id GLOB ?1 AND NOT EXISTS(SELECT 1 FROM entries s INDEXED BY entries_journal_alias_idx WHERE s.conversation_id=rustx_conversation_row() AND s.event_id != s.wire_conversation_id || '-event-' || s.wire_sequence AND s.event_id=replace(r.event_id,'interaction-requested-event:','interaction-settled-event:')) ORDER BY r.wire_sequence LIMIT 100").map_err(sql)?;
            query
                .query_map(
                    [format!("interaction-requested-event:scheduled:{id}:*")],
                    |r| r.get::<_, String>(0),
                )
                .map_err(sql)?
                .map(|r| {
                    decode::<rustx_types::events::types::RuntimeEventEnvelope>(
                        &r.map_err(sql)?,
                        "scheduled interaction request",
                    )
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        for mut request in requests {
            let rustx_types::events::types::RuntimeEvent::InteractionRequested {
                interaction_id,
                ..
            } = &request.event
            else {
                return Err(storage("invalid native interaction index"));
            };
            request.event_id =
                rustx_types::runtime::interaction::interaction_settled_event_id(interaction_id);
            request.event = rustx_types::events::types::RuntimeEvent::InteractionSettled {
                interaction_id: interaction_id.clone(),
                settlement: rustx_types::events::interaction::InteractionSettlement::Cancelled {
                    reason: rustx_types::runtime::types::CancellationReason::RuntimeShutdown,
                },
            };
            request.sequence = 0;
            self.commit_interaction_settled(request)?;
        }
        Ok(())
    }
}
