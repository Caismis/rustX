use super::{
    ScheduleBinding, ScheduleCommand, ScheduleCommandAuthority, ScheduleCommandResult,
    ScheduleContext, ScheduleId, ScheduleList, SchedulePreparation, ScheduleValue, SchedulerStore,
};
use crate::durable::{ConversationStore, SqliteConversationStore};
use crate::runtime::identity::{AttemptId, MessageId};
use crate::runtime::inbound::ConversationInboundMailbox;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleHumanGrant {
    pub message_id: MessageId,
    pub original_attempt_id: AttemptId,
}

struct BoundControl {
    context: ScheduleContext,
    store: Arc<SchedulerStore>,
    changed: Arc<tokio::sync::Notify>,
    catalog_changed: tokio::sync::watch::Sender<()>,
}

struct ControlInner {
    conversation: Arc<SqliteConversationStore>,
    mailbox: ConversationInboundMailbox,
    clock: Arc<dyn crate::runtime::types::RuntimeClock>,
    bound: OnceLock<BoundControl>,
}

#[derive(Clone)]
pub(crate) struct ScheduleControl(Arc<ControlInner>);

impl ScheduleControl {
    pub(crate) fn new(
        conversation: Arc<SqliteConversationStore>,
        mailbox: ConversationInboundMailbox,
        clock: Arc<dyn crate::runtime::types::RuntimeClock>,
    ) -> Self {
        Self(Arc::new(ControlInner {
            conversation,
            mailbox,
            clock,
            bound: OnceLock::new(),
        }))
    }

    pub(crate) fn bind(
        &self,
        context: ScheduleContext,
        store: Arc<SchedulerStore>,
        changed: Arc<tokio::sync::Notify>,
        catalog_changed: tokio::sync::watch::Sender<()>,
    ) -> Result<(), String> {
        if self.0.conversation.conversation_id() != &context.binding.conversation_id {
            return Err("Schedule control binding belongs to another conversation".into());
        }
        self.0
            .bound
            .set(BoundControl {
                context,
                store,
                changed,
                catalog_changed,
            })
            .map_err(|_| "Schedule control already bound".into())
    }

    pub(crate) fn binding(&self) -> Option<&ScheduleBinding> {
        self.0.bound.get().map(|bound| &bound.context.binding)
    }

    fn bound(&self) -> Result<&BoundControl, String> {
        self.0
            .bound
            .get()
            .ok_or_else(|| "Schedule control requires a native root Session binding".into())
    }

    pub(crate) fn get(&self, id: &ScheduleId) -> Result<Option<ScheduleValue>, String> {
        self.bound()?.store.get(id).map_err(|e| e.to_string())
    }

    pub(crate) fn list(
        &self,
        active: Option<bool>,
        offset: u64,
        limit: u32,
    ) -> Result<ScheduleList, String> {
        self.bound()?
            .store
            .list(active, offset, limit, None, None)
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn command(
        &self,
        grant: &Mutex<Option<ScheduleHumanGrant>>,
        command: &ScheduleCommand,
        preparation: Option<&crate::runtime::subagent::NativeExecutionContext>,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<ScheduleCommandResult, String> {
        let bound = self.bound()?;
        let current = grant
            .lock()
            .expect("Schedule request grant")
            .clone()
            .ok_or("Schedule mutation requires a live current Human request")?;
        let authority = ScheduleCommandAuthority::HumanRequest {
            message_id: current.message_id.clone(),
            original_attempt_id: current.original_attempt_id.clone(),
        };
        let prepared = match bound
            .store
            .prepare(&bound.context.binding, command, &authority)
            .map_err(|e| e.to_string())?
        {
            SchedulePreparation::Return(result) => return Ok(result),
            SchedulePreparation::Resolve { id, arguments } => Some(
                preparation
                    .ok_or("native Workflow preparation is unavailable")?
                    .prepare_schedule_workflow(
                        bound.context.binding.clone(),
                        &id,
                        &arguments,
                        cancellation.signal(),
                    )
                    .await?,
            ),
            SchedulePreparation::Revalidate { pinned, arguments } => Some(
                crate::runtime::workflow::scheduled::reprepare_arguments(&pinned, &arguments)?,
            ),
            SchedulePreparation::Ready => None,
        };
        let live = grant.lock().expect("Schedule request grant");
        if live.as_ref() != Some(&current) {
            return Err("Schedule request expired during preparation".into());
        }
        let result = self
            .0
            .mailbox
            .with_running_commit(|| {
                bound
                    .store
                    .command(
                        &bound.context,
                        command,
                        self.0.clock.as_ref(),
                        &authority,
                        prepared.as_ref(),
                        Some(cancellation),
                    )
                    .map_err(|e| e.to_string())
            })
            .map_err(|e| e.to_string())??;
        if matches!(
            result,
            ScheduleCommandResult::Applied { .. } | ScheduleCommandResult::Deleted { .. }
        ) {
            bound.changed.notify_one();
            bound.catalog_changed.send_modify(|()| {});
        }
        Ok(result)
    }
}

#[derive(Clone)]
pub(crate) struct ScheduleToolContext<'a> {
    pub control: ScheduleControl,
    pub grant: &'a Mutex<Option<ScheduleHumanGrant>>,
}
