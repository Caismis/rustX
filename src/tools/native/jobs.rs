use rustx_execution_protocol::Seconds;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::runtime::identity::{JobId, ToolId};
use crate::runtime::wait::{NativeWait, failure, remaining};
use crate::tools::background::{ConversationBackgroundRegistry, JobControlError};
use crate::tools::managed_import::BufferedImport;
use rustx_session::wait::{Observation, ObservationClaim};
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolInvocation, ToolInvocationId,
    ToolOrigin, ToolReplayPolicy, ToolResultContent,
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

use super::input::{decode, default_observation_timeout, positive_timeout};
use super::registration::{NativeToolRegistration, input_schema};
use super::support::{cancelled_result, failed_result, render_list, success_json};

pub(crate) const NAMES: [&str; 3] = ["job_list", "job_output", "job_kill"];

pub(crate) fn reported_in_last_batch(
    messages: &rustx_session::working_set::selection::CanonicalSelection,
) -> impl Fn(JobId) -> bool {
    use rustx_transcript::message::types::MessageBlock;
    use rustx_transcript::tools::types::ToolExecutionStatus;
    let mut observed = std::collections::HashSet::new();
    for message in messages
        .iter()
        .rev()
        .skip_while(|block| matches!(block, MessageBlock::User(_)))
    {
        let MessageBlock::Tool(tool) = message else {
            break;
        };
        if crate::tools::code_mode::is_wrapper_id(&tool.tool_id)
            && let Some(rows) = crate::tools::code_mode::native_receipts(&tool.result.content)
        {
            for row in rows.values() {
                let result = &row["result"];
                let value =
                    match row["tool_id"].as_str() {
                        Some("tool-job_list") => {
                            if let Some(ids) = result["job_ids"].as_array() {
                                observed.extend(ids.iter().filter_map(|id| {
                                    serde_json::from_value::<JobId>(id.clone()).ok()
                                }));
                            }
                            continue;
                        }
                        Some("tool-bash") => &result["job_id"],
                        Some("tool-job_output" | "tool-job_kill") => &result["id"],
                        _ => continue,
                    };
                if let Ok(id) = serde_json::from_value::<JobId>(value.clone()) {
                    observed.insert(id);
                }
            }
            continue;
        }
        if tool.result.status != ToolExecutionStatus::Success {
            continue;
        }
        let [ToolResultContent::Json { value }] = tool.result.content.as_slice() else {
            continue;
        };
        let id = match tool.tool_id.as_str() {
            "tool-job_list" => {
                if let Some(entries) = value.get("jobs").and_then(serde_json::Value::as_array) {
                    observed.extend(entries.iter().filter_map(|entry| {
                        serde_json::from_value::<JobId>(entry.get("id")?.clone()).ok()
                    }));
                }
                continue;
            }
            "tool-job_output" => value.pointer("/job/id"),
            "tool-bash" => value.get("job_id"),
            _ => None,
        };
        if let Some(id) = id.and_then(|value| serde_json::from_value::<JobId>(value.clone()).ok()) {
            observed.insert(id);
        }
    }
    move |id| observed.contains(&id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OutputInput {
    job_id: JobId,
    /// Wait for terminal publication. Defaults to an immediate snapshot.
    #[serde(default)]
    wait: bool,
    /// Positive observation budget in seconds, used only when waiting. Defaults to 30.
    #[serde(
        default = "default_observation_timeout",
        deserialize_with = "positive_timeout"
    )]
    #[schemars(range(min = 0.001))]
    timeout_seconds: Seconds,
}

impl OutputInput {
    fn deadline(&self) -> Result<Option<tokio::time::Instant>, String> {
        let deadline = tokio::time::Instant::now()
            .checked_add(self.timeout_seconds.duration())
            .ok_or_else(|| "job_output timeout_seconds exceeds the clock range".to_owned())?;
        Ok(self.wait.then_some(deadline))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct KillInput {
    job_id: JobId,
    /// Logged reason for stopping this Job.
    reason: Option<String>,
}

pub(super) fn definitions() -> Vec<ToolDefinition> {
    [
        (NAMES[0], "List the Jobs owned by this Agent and its supervised descendants, including their current status and owner_agent_id.", input_schema::<ListInput>(), super::registration::output_schema::<rustx_transcript::tools::background::JobList>()),
        (NAMES[1], "Read a repeatable snapshot of Job status and output. Set wait to true to wait for completion for up to timeout_seconds (default 30 seconds). Timing out leaves the Job running. Reading a terminal result consumes its pending completion notice.", input_schema::<OutputInput>(), super::registration::output_schema::<rustx_transcript::tools::background::JobOutput>()),
        (NAMES[2], "Stop a Job and wait for physical settlement. Already finished Jobs keep their original outcome. A committed stop continues if this wait is cancelled.", input_schema::<KillInput>(), super::registration::output_schema::<rustx_transcript::tools::background::JobKill>()),
    ].into_iter().map(|(name, description, input_schema, output_schema)| ToolDefinition {
        output_schema: Some(output_schema.into()),
        id: ToolId::new(format!("tool-{name}")),
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema,
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }).collect()
}

pub(crate) fn registrations(
    background: &ConversationBackgroundRegistry,
) -> Vec<NativeToolRegistration> {
    definitions()
        .into_iter()
        .map(|definition| {
            NativeToolRegistration::new(definition, Arc::new(JobExecutor(background.clone())))
        })
        .collect()
}

struct JobExecutor(ConversationBackgroundRegistry);

impl ToolExecutor for JobExecutor {
    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                if let Some(client) = self.0.child_job_client() {
                    return client
                        .invoke(&invocation, None, &context.cancellation)
                        .await;
                }
                execute(&self.0, invocation, context).await
            }),
            cancellation,
        )
    }
}

pub(crate) async fn execute(
    registry: &ConversationBackgroundRegistry,
    invocation: ToolInvocation,
    context: ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    let save = BufferedImport::new(&context);
    let cancellation = context.cancellation;
    let name = invocation.tool_name.as_str();
    if name == NAMES[0] {
        if let Err(error) = decode::<ListInput>(name, &invocation.arguments) {
            return failed_result(error);
        }
        let mut list = match registry.job_list() {
            Ok(list) => list,
            Err(error) => return control_error(None, error),
        };
        if let Err(error) = registry.project_job_owners(&mut list.jobs) {
            return control_error(None, error);
        }
        if matches!(invocation.id, ToolInvocationId::Programmatic { .. }) {
            return success_json(serde_json::json!(list));
        }
        return render_list(list, save).await.unwrap_or_else(failed_result);
    }
    if name == NAMES[1] {
        let input: OutputInput = match decode(name, &invocation.arguments) {
            Ok(input) => input,
            Err(error) => return failed_result(error),
        };
        return observe_job(registry, &invocation.id, input, &cancellation).await;
    }
    let input: KillInput = match decode(name, &invocation.arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    let owner = NativeWait::current(&invocation.id);
    if let Some(wait) = &owner {
        match wait.store.observation_wait(&wait.owner) {
            Ok(record) => {
                if let Some(result) = record.and_then(|record| record.result) {
                    return *result;
                }
            }
            Err(error) => return failure(&cancellation, error),
        }
    }
    let mut receipt = tokio::select! {
        biased;
        () = cancellation.cancelled() => return cancelled_result(cancellation.reason()),
        receipt = registry.job_kill(input.job_id, input.reason.as_deref()) => match receipt {
            Ok(receipt) => receipt,
            Err(error) => return control_error(Some(&input.job_id), error),
        },
    };
    if let Err(error) = registry.project_job_owners(std::slice::from_mut(&mut receipt.job)) {
        return control_error(Some(&input.job_id), error);
    }
    if let Some(wait) = &owner
        && let Err(error) = wait.observe(
            std::time::Duration::ZERO,
            Observation::Job { id: input.job_id },
        )
    {
        return failure(&cancellation, error);
    }
    collect_job(
        registry,
        input.job_id,
        owner.as_ref(),
        success_json(serde_json::json!(receipt)),
        Some(ObservationClaim::Job),
        &cancellation,
    )
}

async fn observe_job(
    registry: &ConversationBackgroundRegistry,
    id: &ToolInvocationId,
    input: OutputInput,
    cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
) -> ToolExecutionResult {
    let mut deadline = match input.deadline() {
        Ok(deadline) => deadline,
        Err(error) => return failed_result(error),
    };
    let owner = NativeWait::current(id);
    if let Some(wait) = &owner {
        let subject = Observation::Job { id: input.job_id };
        let record = match wait.observe(input.timeout_seconds.duration(), subject) {
            Ok(record) => record,
            Err(error) => return failure(cancellation, error),
        };
        if let Some(result) = record.result {
            return *result;
        }
        deadline = deadline.map(|_| tokio::time::Instant::now() + remaining(&record));
    }
    let _registration = owner.as_ref().filter(|_| input.wait).map(NativeWait::ready);
    let mut claim = None;
    let result = tokio::select! {
        biased;
        output = registry.job_output(input.job_id, deadline) => match output {
            Ok(mut output) => match registry.project_job_owners(std::slice::from_mut(&mut output.job)) {
                Ok(()) => {
                    if !output.timed_out && output.job.finished_at.is_some() {
                        claim = Some(ObservationClaim::Job);
                    }
                    success_json(serde_json::json!(output))
                },
                Err(error) => control_error(Some(&input.job_id), error),
            },
            Err(error) => control_error(Some(&input.job_id), error),
        },
        () = cancellation.cancelled() => cancelled_result(cancellation.reason()),
    };
    let pending = claim.is_none();
    let observed = collect_job(
        registry,
        input.job_id,
        owner.as_ref(),
        result,
        claim,
        cancellation,
    );
    if pending {
        registry.remember_model_output(input.job_id, &observed);
    }
    observed
}

fn collect_job(
    registry: &ConversationBackgroundRegistry,
    job: JobId,
    owner: Option<&NativeWait>,
    result: ToolExecutionResult,
    claim: Option<ObservationClaim>,
    cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
) -> ToolExecutionResult {
    if let Some(wait) = owner {
        if let Err(error) = registry.settle_job_observation(wait, &result, claim) {
            return failure(cancellation, error);
        }
    } else if claim.is_some()
        && let Err(error) = registry.consume_job(job)
    {
        return control_error(Some(&job), error);
    }
    result
}

#[cfg(test)]
#[test]
fn observation_budget_is_positive_and_only_waiting_sets_a_deadline() {
    let id = JobId::FIRST;
    let now: OutputInput = decode("job_output", &serde_json::json!({"job_id": id})).unwrap();
    assert_eq!(now.timeout_seconds, Seconds::from_secs(30));
    assert!(now.deadline().unwrap().is_none());
    for timeout in [
        serde_json::json!(0),
        serde_json::json!(-1),
        serde_json::json!(0.0001),
    ] {
        assert!(
            decode::<OutputInput>(
                "job_output",
                &serde_json::json!({"job_id": id, "timeout_seconds": timeout})
            )
            .is_err()
        );
    }
    assert!(
        decode::<OutputInput>(
            "job_output",
            &serde_json::json!({"job_id": id, "timeout_ms": 1})
        )
        .is_err()
    );
    let wait: OutputInput = decode(
        "job_output",
        &serde_json::json!({"job_id": id, "wait": true, "timeout_seconds": 0.001}),
    )
    .unwrap();
    assert_eq!(wait.timeout_seconds, Seconds::from_millis(1));
    assert!(wait.deadline().unwrap().is_some());
}

fn control_error(job_id: Option<&JobId>, error: JobControlError) -> ToolExecutionResult {
    let (kind, detail) = match error {
        JobControlError::UnknownJob => ("unknown_job", "unknown job".to_owned()),
        JobControlError::PublicationAbandoned => (
            "job_publication_abandoned",
            "Job terminal publication was abandoned".to_owned(),
        ),
        JobControlError::SettlementUnconfirmed(detail) => ("job_settlement_unconfirmed", detail),
        JobControlError::Unavailable(detail) => ("job_unavailable", detail),
    };
    let mut result = failed_result(detail);
    result.content.push(ToolResultContent::Json {
        value: serde_json::json!({ "error": { "kind": kind, "job_id": job_id } }),
    });
    result
}
