use super::registration::{NativeToolRegistration, input_schema};
use super::support::{failed_result, success_json};
use crate::runtime::identity::ConversationId;
use crate::scheduler::{
    ScheduleCommand, ScheduleCommandResult, ScheduleCreate, ScheduleEdit, ScheduleId,
    ScheduleMutation,
};
use rustx_transcript::message::types::ToolCallOccurrenceRef;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolInvocationId, ToolOrigin,
    ToolReplayPolicy,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

pub(crate) const NAMES: [&str; 4] = [
    "schedule_create",
    "schedule_edit",
    "schedule_list",
    "schedule_view",
];

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct View {
    id: ScheduleId,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    active: Option<bool>,
    #[serde(default = "page_size")]
    #[schemars(range(min = 1))]
    limit: u32,
    #[serde(default)]
    offset: u64,
}
fn page_size() -> u32 {
    100
}

pub(crate) fn definitions() -> Vec<ToolDefinition> {
    let value = super::registration::output_schema::<crate::scheduler::ScheduleValue>();
    let edit = json!({"anyOf":[value,{
        "type":"object",
        "properties":{"id":{"type":"string"},"deleted":{"const":true}},
        "required":["id","deleted"]
    }]});
    [
        (NAMES[0], "Only on explicit current Human scheduling intent, schedule a prompt or pinned Workflow. Use two lines, e.g. DTSTART:20300101T090000Z\nRRULE:FREQ=DAILY;COUNT=1. Use UTC or explicit TZID. this_session delivers here, new_once reuses one new Session, new creates one per occurrence. Future executions require their own permissions.", input_schema::<ScheduleCreate>(), value.clone()),
        (NAMES[1], "Only on explicit current Human intent, update or delete a schedule using its exact revision. Never blindly retry a conflict. Omit target to retain its original environment. Explicit workflow_id prepares a new pin. Pausing or deleting preserves claimed work.", input_schema::<ScheduleEdit>(), edit),
        (NAMES[2], "List the user's schedules across Sessions, active first, then next trigger and ID. Omit active for all, use false for paused or ended. Defaults to 100 items at offset zero.", input_schema::<List>(), super::registration::output_schema::<crate::scheduler::ScheduleList>()),
        (NAMES[3], "Read one schedule by ID, including its revision, next trigger and most recent confirmed delivery or error.", input_schema::<View>(), value),
    ].into_iter().map(|(name,description, input_schema, output_schema)| ToolDefinition {
        output_schema: Some(output_schema.into()),
        id: crate::runtime::identity::ToolId::new(format!("native.{name}")), name: name.into(), description: description.into(), input_schema,
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }).collect()
}

pub(crate) fn registrations() -> Vec<NativeToolRegistration> {
    definitions()
        .into_iter()
        .enumerate()
        .map(|(index, definition)| {
            NativeToolRegistration::new(definition, Arc::new(ScheduleExecutor(index)))
        })
        .collect()
}

fn command_id(
    conversation: &ConversationId,
    occurrence: &ToolCallOccurrenceRef,
    invocation: &ToolInvocationId,
) -> Result<String, String> {
    match invocation {
        ToolInvocationId::Agent { .. } => {}
        ToolInvocationId::Programmatic { parent, .. } if parent == occurrence => {}
        _ => return Err("Schedule invocation is outside the current root occurrence".into()),
    }
    let identity = serde_json::to_vec(&(conversation, occurrence, invocation))
        .map_err(|error| error.to_string())?;
    Ok(format!("{:x}", Sha256::digest(identity)))
}

struct ScheduleExecutor(usize);
impl ScheduleExecutor {
    async fn execute(
        &self,
        invocation: ToolInvocation,
        context: &ToolExecutionContext<'_>,
    ) -> Result<Value, String> {
        if context.cancellation.is_cancelled() {
            return Err("Schedule control cancelled".into());
        }
        let control = context
            .schedule
            .as_ref()
            .ok_or("Schedule control is unavailable in this execution context")?;
        let mutation = match self.0 {
            0 => ScheduleMutation::Create(
                serde_json::from_value(invocation.arguments).map_err(|e| e.to_string())?,
            ),
            1 => ScheduleMutation::Edit(
                serde_json::from_value(invocation.arguments).map_err(|e| e.to_string())?,
            ),
            2 => {
                let args: List =
                    serde_json::from_value(invocation.arguments).map_err(|e| e.to_string())?;
                return serde_json::to_value(control.control.list(
                    args.active,
                    args.offset,
                    args.limit,
                )?)
                .map_err(|e| e.to_string());
            }
            3 => {
                let args: View =
                    serde_json::from_value(invocation.arguments).map_err(|e| e.to_string())?;
                let value = control.control.get(&args.id)?.ok_or("schedule_not_found")?;
                return serde_json::to_value(value).map_err(|e| e.to_string());
            }
            _ => unreachable!("closed Schedule tool group"),
        };
        let binding = control
            .control
            .binding()
            .ok_or("Schedule mutation requires a native root Session binding")?;
        let occurrence = context
            .canonical_occurrence
            .ok_or("Schedule mutation requires a canonical occurrence")?;
        let command = ScheduleCommand {
            command_id: command_id(&binding.conversation_id, occurrence, &invocation.id)?,
            mutation,
        };
        match control
            .control
            .command(
                control.grant,
                &command,
                context.subagent_context(),
                &context.cancellation,
            )
            .await?
        {
            ScheduleCommandResult::Applied { receipt } => {
                serde_json::to_value(receipt).map_err(|e| e.to_string())
            }
            ScheduleCommandResult::Deleted { id } => Ok(json!({"id":id,"deleted":true})),
            ScheduleCommandResult::Conflict { current } => {
                Err(json!({"code":"revision_conflict","current":current}).to_string())
            }
            ScheduleCommandResult::NotFound => Err("schedule_not_found".into()),
            ScheduleCommandResult::Invalid { reason } => Err(reason),
        }
    }
}
impl ToolExecutor for ScheduleExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let publish =
                    self.0 == 2 && matches!(invocation.id, ToolInvocationId::Agent { .. });
                match self.execute(invocation, &context).await {
                    Ok(list) if publish => super::support::render_list(
                        list,
                        crate::tools::managed_import::BufferedImport::new(&context),
                    )
                    .await
                    .unwrap_or_else(failed_result),
                    other => other.map_or_else(failed_result, success_json),
                }
            }),
            cancellation,
        )
    }
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::identity::{AttemptId, MessageId};
    use rustx_transcript::message::types::ContentBlockIndex;

    #[test]
    fn script_children_have_stable_distinct_commands_only_under_their_own_parent() {
        let conversation = ConversationId::generate();
        let parent =
            ToolCallOccurrenceRef::new(MessageId::new("assistant"), ContentBlockIndex::new(2));
        let child = |child_sequence| ToolInvocationId::Programmatic {
            attempt_id: AttemptId::new("attempt"),
            parent: parent.clone(),
            child_sequence,
        };
        let first = command_id(&conversation, &parent, &child(1)).unwrap();
        assert_eq!(
            first,
            command_id(&conversation, &parent, &child(1)).unwrap()
        );
        assert_ne!(
            first,
            command_id(&conversation, &parent, &child(2)).unwrap()
        );
        assert_ne!(
            first,
            command_id(&ConversationId::generate(), &parent, &child(1)).unwrap()
        );
        let other =
            ToolCallOccurrenceRef::new(MessageId::new("assistant"), ContentBlockIndex::new(3));
        assert!(command_id(&conversation, &other, &child(1)).is_err());
    }
}
