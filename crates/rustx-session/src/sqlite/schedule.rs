//! Target-side receipt and native input/Workflow acceptance share one commit.
//! The `ProductRoot` dispatch claim has already fixed the occurrence and Session.
use super::{Session, decode, encode, storage};
use crate::records::documents::{create_document_base, put_document_current, read_document};
use crate::scheduler::{
    AdmissionReceipt, DeliveryState, ScheduleAdmission, ScheduleBinding, ScheduleClaim,
    SchedulePayload, ScheduleSummary, ScheduleTarget, ScheduledTargetReceipt,
};
use crate::workflow::scheduled::lifecycle::ScheduledWorkflowState;
use crate::{InboundDraft, StoreError};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, params};
use rustx_identity::ConversationId;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{ProducerTrigger, UserContentBlock, UserSource};

#[cfg(test)]
mod tests;

const RECEIPT: &str = "schedule-admission";
const GENERATION: &str = "schedule-target-generation";

#[allow(clippy::needless_pass_by_value)]
fn sql(error: rusqlite::Error) -> StoreError {
    storage(format!("Scheduled delivery: {error}"))
}

fn generation(tx: &Connection, conversation: &ConversationId) -> Result<u64, StoreError> {
    read_document(tx, conversation.as_str(), GENERATION, "")?
        .map_or(Ok(0), |value| decode(&value.content, "target generation"))
}

pub fn advance_generation(
    tx: &Connection,
    conversation: &ConversationId,
) -> Result<(), StoreError> {
    let generation = generation(tx, conversation)?
        .checked_add(1)
        .ok_or(StoreError::SequenceExhausted)?;
    put_document_current(
        tx,
        conversation.as_str(),
        GENERATION,
        "",
        None,
        &encode(&generation, "target generation")?,
    )
}

/// Retention applies only to settled Workflow payloads. Keep the native head and receipt.
pub fn prune(
    tx: &Connection,
    conversation: &ConversationId,
    now: DateTime<Utc>,
) -> Result<usize, StoreError> {
    let cutoff = crate::records::tasks::instant(
        now.checked_sub_signed(Duration::days(30))
            .unwrap_or(DateTime::<Utc>::MIN_UTC),
    );
    let expired = "SELECT task_key FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND status='terminal' AND due_at IS NOT NULL AND (due_at<?3 OR task_key IN (SELECT task_key FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND status='terminal' AND due_at IS NOT NULL ORDER BY due_at DESC,task_key DESC LIMIT -1 OFFSET 200))";
    let mut statement = tx
        .prepare_cached(&format!("SELECT task_key FROM ({expired})"))
        .map_err(sql)?;
    let starts: Vec<String> = statement
        .query_map(
            params![
                conversation.as_str(),
                super::scheduled_workflow::START_KIND,
                cutoff
            ],
            |row| row.get::<_, String>(0),
        )
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    let mut removed = 0;
    for id in starts {
        removed += super::scheduled_workflow::prune_start(tx, conversation, &id)?;
    }
    Ok(removed)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredReceipt {
    claim_digest: String,
    receipt: AdmissionReceipt,
}

fn claim_digest(claim: &ScheduleClaim) -> Result<String, StoreError> {
    Ok(blake3::hash(encode(claim, "dispatch claim")?.as_bytes()).to_string())
}

impl StoredReceipt {
    fn verify(
        self,
        binding: &ScheduleBinding,
        claim: &ScheduleClaim,
    ) -> Result<AdmissionReceipt, StoreError> {
        if self.receipt.binding != *binding
            || self.receipt.trigger != claim.trigger
            || self.claim_digest != claim_digest(claim)?
        {
            return Err(storage("Scheduled admission identity conflict"));
        }
        Ok(self.receipt)
    }
}

fn receipt(
    tx: &Connection,
    conversation: &ConversationId,
    key: &str,
) -> Result<Option<StoredReceipt>, StoreError> {
    read_document(tx, conversation.as_str(), RECEIPT, key)?
        .map(|value| decode(&value.content, "schedule admission receipt"))
        .transpose()
}

fn state(tx: &Connection, receipt: &AdmissionReceipt) -> Result<DeliveryState, StoreError> {
    match &receipt.target {
        ScheduledTargetReceipt::Workflow { start_id, .. } => {
            let head = super::scheduled_workflow::head(tx, start_id)?
                .ok_or_else(|| storage("Scheduled start missing after admission"))?;
            Ok(match head.state {
                ScheduledWorkflowState::Accepted { .. } => DeliveryState::Ready,
                ScheduledWorkflowState::Claimed { .. } => DeliveryState::Running,
                ScheduledWorkflowState::Settled { .. } => DeliveryState::Finished,
            })
        }
        ScheduledTargetReceipt::ConversationInbound { message_id, .. } => {
            // Scheduled prompts join only at idle. The next matching Attempt
            // terminal advances last_closed_start in the same owner update.
            tx.query_row(
                "SELECT s.status,s.record->>'$.after_start',c.last_closed_start
                 FROM submissions s JOIN conversations c ON c.id=s.conversation_id
                 WHERE s.conversation_id=rustx_conversation_row() AND s.channel='inbound'
                   AND s.correlation=?1 AND s.record->>'$.id'=?2",
                params![receipt.trigger.correlation(), message_id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<u64>>(1)?,
                        row.get::<_, u64>(2)?,
                    ))
                },
            )
            .map_err(sql)
            .and_then(|(status, after, closed)| match (status.as_str(), after) {
                ("queued", _) => Ok(DeliveryState::Ready),
                ("adopted", Some(start)) if start == closed => Ok(DeliveryState::Running),
                ("adopted", Some(start)) if start < closed => Ok(DeliveryState::Finished),
                ("removed" | "done", _) => Ok(DeliveryState::Finished),
                _ => Err(storage("Invalid scheduled input owner")),
            })
        }
    }
}

fn target_at_capacity(tx: &Connection, conversation: &ConversationId) -> Result<bool, StoreError> {
    tx.query_row(
        "SELECT (SELECT COUNT(*) FROM (
             SELECT 1 FROM submissions WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1)
             AND channel='inbound' AND status='queued' AND correlation GLOB 'scheduler:*' LIMIT 256
         )) + (SELECT COUNT(*) FROM (
             SELECT 1 FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1)
             AND kind=?2 AND status<>'terminal' LIMIT 256
         )) >= 256",
        params![conversation.as_str(), super::scheduled_workflow::START_KIND],
        |row| row.get(0),
    ).map_err(sql)
}

impl Session {
    /// # Errors
    /// Returns an error if the receipt differs from the claim or its target cannot be read.
    pub fn scheduled_delivery(
        &self,
        binding: &ScheduleBinding,
        claim: &ScheduleClaim,
    ) -> Result<Option<(AdmissionReceipt, DeliveryState)>, StoreError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction().map_err(sql)?;
        let Some(saved) = receipt(&tx, &self.conversation_id, &claim.trigger.correlation())? else {
            return Ok(None);
        };
        let receipt = saved.verify(binding, claim)?;
        let state = state(&tx, &receipt)?;
        Ok(Some((receipt, state)))
    }

    /// # Errors
    /// Returns an error for unreadable records, mismatched target identities or excess pending work.
    pub fn schedule_summary(&self) -> Result<ScheduleSummary, StoreError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction().map_err(sql)?;
        let mut pending = Vec::new();
        let mut statement = tx.prepare("SELECT correlation FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND status='queued' AND correlation GLOB 'scheduler:*' ORDER BY inbound_sequence LIMIT 256").map_err(sql)?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        for row in rows {
            let key = row.map_err(sql)?;
            let receipt = receipt(&tx, &self.conversation_id, &key)?
                .ok_or_else(|| storage("Missing scheduled input receipt"))?
                .receipt;
            if receipt.trigger.correlation() != key
                || receipt.binding.conversation_id != self.conversation_id
            {
                return Err(storage("Invalid scheduled input identity"));
            }
            pending.push(receipt.trigger);
        }
        let mut ready = pending.clone();
        let starts = crate::records::tasks::read_open_tasks(
            &tx,
            &self.conversation_id,
            super::scheduled_workflow::START_KIND,
            256,
        )?;
        for task in starts {
            let head = super::scheduled_workflow::head_of(&task)?;
            if head.binding.conversation_id != self.conversation_id {
                return Err(storage("foreign Workflow trigger"));
            }
            if matches!(
                head.state,
                crate::workflow::scheduled::lifecycle::ScheduledWorkflowState::Accepted { .. }
            ) {
                ready.push(head.trigger_id.clone());
            }
            pending.push(head.trigger_id);
        }
        if pending.len() > 256 {
            return Err(storage("outstanding Scheduler target cap exceeded"));
        }
        Ok(ScheduleSummary {
            generation: generation(&tx, &self.conversation_id)?,
            pending,
            ready,
        })
    }

    /// Check the immutable receipt before entering either native admission path.
    ///
    /// # Errors
    /// Returns an error on a binding or receipt mismatch, or if admission cannot commit.
    pub fn admit_scheduled_target(
        &self,
        binding: &ScheduleBinding,
        claim: &ScheduleClaim,
        clock: &dyn rustx_transcript::runtime::types::RuntimeClock,
    ) -> Result<ScheduleAdmission, StoreError> {
        if binding.conversation_id != self.conversation_id
            || binding.session_id != claim.target_session_id
            || claim
                .target
                .session_id()
                .is_some_and(|id| id != &binding.session_id)
            || (matches!(claim.target, ScheduleTarget::Session { .. })
                && binding != &claim.context.binding)
        {
            return Err(StoreError::InvalidReference(
                "Scheduled delivery binding mismatch".into(),
            ));
        }
        let store = self.clone();
        let binding = binding.clone();
        let claim = claim.clone();
        let now = clock.now();
        let result = self.write_batch(move |tx| {
            let key = claim.trigger.correlation();
            if let Some(saved) = receipt(tx, &store.conversation_id, &key)? {
                return Ok(ScheduleAdmission::Confirmed {
                    receipt: saved.verify(&binding, &claim)?,
                });
            }
            if target_at_capacity(tx, &store.conversation_id)? {
                return Ok(ScheduleAdmission::SchedulerCapacity);
            }
            let (receipt, result) = store.accept_payload(tx, &binding, &claim, now)?;
            let saved = StoredReceipt {
                claim_digest: claim_digest(&claim)?,
                receipt,
            };
            create_document_base(
                tx,
                store.conversation_id.as_str(),
                RECEIPT,
                &key,
                None,
                &encode(&saved, "schedule receipt")?,
            )?;
            advance_generation(tx, &store.conversation_id)?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: scheduled admission commit"));
            }
            crate::process_death::reach("before:admit_scheduled_target");
            Ok(result)
        })?;
        if matches!(
            result,
            ScheduleAdmission::Admitted { .. } | ScheduleAdmission::WorkflowAdmitted { .. }
        ) {
            crate::process_death::reach("after:admit_scheduled_target");
        }
        Ok(result)
    }

    fn accept_payload(
        &self,
        tx: &super::WriteTx<'_, '_>,
        binding: &ScheduleBinding,
        claim: &ScheduleClaim,
        now: DateTime<Utc>,
    ) -> Result<(AdmissionReceipt, ScheduleAdmission), StoreError> {
        let make_receipt = |target| AdmissionReceipt {
            binding: binding.clone(),
            trigger: claim.trigger.clone(),
            accepted_at: now,
            target,
        };
        let receipt;
        let result = match &claim.payload {
            SchedulePayload::Prompt { prompt } => {
                let inbound = super::inbox::insert_inbound_tx(
                    self,
                    tx,
                    InboundDraft {
                        message_id: Some(claim.trigger.message_id()),
                        source: UserSource::Runtime,
                        kind: ProducerTrigger::ScheduledPrompt.inbound_kind(),
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: prompt.clone(),
                        })],
                        timestamp: claim.trigger.occurrence_utc,
                        correlation: Some(claim.trigger.correlation()),
                    },
                )?;
                if inbound.retried {
                    return Err(storage("Scheduled input without its atomic receipt"));
                }
                receipt = make_receipt(ScheduledTargetReceipt::ConversationInbound {
                    message_id: inbound.message_id.clone(),
                    sequence: inbound.sequence,
                });
                ScheduleAdmission::Admitted {
                    receipt: receipt.clone(),
                    inbound: Box::new(inbound),
                }
            }
            SchedulePayload::Workflow { pinned, arguments } => {
                let start = super::scheduled_workflow::accept_tx(
                    tx,
                    &self.conversation_id,
                    binding,
                    claim.trigger.clone(),
                    pinned,
                    arguments,
                    now,
                )?;
                receipt = make_receipt(ScheduledTargetReceipt::Workflow {
                    start_id: start.id.clone(),
                    run_id: start.run_id.clone(),
                });
                ScheduleAdmission::WorkflowAdmitted {
                    receipt: receipt.clone(),
                    start: Box::new(start),
                }
            }
        };
        Ok((receipt, result))
    }
}
