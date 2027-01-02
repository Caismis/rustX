use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustx_transcript::tools::types::ManagedOutputContinuation;
use {
    super::{
        AgentId, BACKGROUND_CANCEL_REASON, BackgroundDispatchError, BackgroundRecord,
        BackgroundWaitError, ConversationBackgroundRegistry, JobId, ToolExecutionId,
        ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
    },
    rustx_transcript::tools::background::{
        BackgroundLifecycle, JobKill, JobKillOutcome, JobList, JobOutput, JobSnapshot, JobStatus,
    },
};

type ChildName = Arc<dyn Fn(&AgentId) -> Option<String> + Send + Sync>;

pub(super) struct JobOwner {
    child_name: Option<ChildName>,
    agent_id: AgentId,
    model_name: String,
    descendants: Arc<dyn Fn() -> Vec<ConversationBackgroundRegistry> + Send + Sync>,
}

/// Failure to observe or physically control one supervised Job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobControlError {
    UnknownJob,
    PublicationAbandoned,
    SettlementUnconfirmed(String),
    Unavailable(String),
}

impl ConversationBackgroundRegistry {
    pub(crate) fn install_child_job_client(
        &self,
        client: crate::runtime::subagent::ipc::jobs::Client,
    ) {
        assert!(
            self.child_jobs.set(client).is_ok(),
            "child Job authority already bound"
        );
    }

    pub(crate) fn child_job_client(&self) -> Option<&crate::runtime::subagent::ipc::jobs::Client> {
        self.child_jobs.get()
    }

    pub(crate) fn bind_supervisor(
        &self,
        mailbox: super::ConversationInboundMailbox,
        model_name: String,
    ) {
        let mut state = self.state();
        state
            .job_owner
            .as_mut()
            .expect("supervised Job owner")
            .model_name = model_name;
        state.supervisor = Some(mailbox);
    }

    pub(crate) fn bind_child_names(
        &self,
        lookup: impl Fn(&AgentId) -> Option<String> + Send + Sync + 'static,
    ) {
        self.state()
            .job_owner
            .as_mut()
            .expect("bound root")
            .child_name = Some(Arc::new(lookup));
    }

    pub(crate) fn project_job_owners(
        &self,
        jobs: &mut [JobSnapshot],
    ) -> Result<(), JobControlError> {
        let mut names = std::collections::BTreeMap::new();
        for registry in self.visible_owners()? {
            let state = registry.state();
            let owner = state
                .job_owner
                .as_ref()
                .ok_or(JobControlError::UnknownJob)?;
            names.insert(
                owner.agent_id.clone(),
                AgentId::new(owner.model_name.clone()),
            );
        }
        let lookup = self
            .state()
            .job_owner
            .as_ref()
            .and_then(|owner| owner.child_name.clone());
        for job in jobs {
            job.owner_agent_id = names
                .get(&job.owner_agent_id)
                .cloned()
                .or_else(|| lookup.as_ref()?(&job.owner_agent_id).map(AgentId::new))
                .ok_or(JobControlError::UnknownJob)?;
        }
        Ok(())
    }

    pub(super) fn notify_supervisor(
        &self,
        state: &super::BackgroundRegistryState,
        record: &super::BackgroundRecord,
    ) -> Result<(), crate::runtime::inbound::MailboxError> {
        let Some(mailbox) = &state.supervisor else {
            return Ok(());
        };
        let agent = &state
            .job_owner
            .as_ref()
            .expect("supervised Job owner")
            .model_name;
        let job = record.job_id.expect("a settled Job committed its handle");
        let notice = rustx_session::InboundDraft {
            message_id: None,
            correlation: Some(format!("child-job-terminal:{job}")),
            content: vec![super::UserContentBlock::Text(super::TextBlock {
                text: format!(
                    "Job {job} owned by Agent {agent} settled: {}",
                    record.lifecycle.name()
                ),
            })],
            source: super::UserSource::Runtime,
            kind: rustx_transcript::message::types::ProducerTrigger::Information.inbound_kind(),
            timestamp: self.resources.clock.now(),
        };
        mailbox
            .accept_child_job_notice(notice.clone())
            .or_else(|_| mailbox.accept_child_job_notice(notice))
    }

    pub(super) fn report_supervisor_error(
        &self,
        id: &ToolExecutionId,
        error: Option<crate::runtime::inbound::MailboxError>,
    ) {
        if let Some(error) = error {
            let sink = self.state().failure_sink.clone();
            if let Some(sink) = sink {
                sink.terminal_publication_failed(
                    id,
                    format!("notify supervising Conversation: {error}"),
                );
            }
        }
    }

    pub(crate) fn valid_child_call(
        invocation: &super::ToolInvocation,
        budget: Option<std::time::Duration>,
        terminal: rustx_transcript::tools::types::TerminalPolicy,
    ) -> bool {
        use crate::tools::native::{BASH_TOOL_NAME, jobs};
        use rustx_transcript::tools::types::{
            TerminalPolicy, ToolInvocationId, ToolInvocationMode,
        };
        let name = invocation.tool_name.as_str();
        if invocation.tool_id.as_str() != format!("tool-{name}") {
            return false;
        }
        if name == BASH_TOOL_NAME {
            if terminal == TerminalPolicy::Off
                || matches!(invocation.id, ToolInvocationId::Workflow { .. })
            {
                return false;
            }
            let background = terminal == TerminalPolicy::Background;
            if !background
                && crate::tools::native::BACKGROUND_FIELDS
                    .iter()
                    .any(|key| invocation.arguments.get(*key).is_some())
            {
                return false;
            }
            return match (invocation.mode, budget) {
                (ToolInvocationMode::Foreground, None) => true,
                (ToolInvocationMode::Foreground, Some(wait)) => {
                    background
                        && invocation.id.canonical_call_id().is_some()
                        && !wait.is_zero()
                        && std::time::Instant::now().checked_add(wait).is_some()
                }
                (ToolInvocationMode::Background, None) => background,
                _ => false,
            };
        }
        terminal == TerminalPolicy::Background
            && jobs::NAMES.contains(&name)
            && invocation.mode == ToolInvocationMode::Foreground
            && budget.is_none()
    }

    pub(crate) async fn execute_child_job_tool(
        &self,
        invocation: super::ToolInvocation,
        budget: Option<std::time::Duration>,
        environment: &super::ToolEnvironment,
        cancellation: super::ExecutionCancellation,
        (terminal, authority): (
            rustx_transcript::tools::types::TerminalPolicy,
            crate::tools::invocation::JobAuthority,
        ),
    ) -> (ToolExecutionResult, bool) {
        struct NoProgress;
        impl super::ProgressReporter for NoProgress {
            fn report(&self, _: super::ToolProgress) {}
        }
        let context = super::ToolExecutionContext::new(
            &self.conversation_id,
            None,
            cancellation,
            &self.resources.workspace,
            &NoProgress,
            &self.resources.artifacts,
            &self.resources.tool_output,
            environment,
        );
        let bash = invocation.tool_name == crate::tools::native::BASH_TOOL_NAME;
        if !Self::valid_child_call(&invocation, budget, terminal)
            || (bash
                && terminal == rustx_transcript::tools::types::TerminalPolicy::Background
                && !authority())
        {
            return (
                crate::tools::native::support::failed_result(
                    "Tool invocation exceeds the Agent's terminal permission",
                ),
                false,
            );
        }
        if bash {
            self.supervised_bash(invocation, context, budget, authority)
                .await
        } else {
            (
                crate::tools::native::jobs::execute(self, invocation, context).await,
                false,
            )
        }
    }

    /// Bind the durable Agent once, before admitting Bash. The trusted Session
    /// returns a finite set of all currently supervised descendants, including
    /// inactive children. A leaf supplies `Vec::new`. The callback runs outside
    /// every registry lock and should capture a weak Session reference.
    ///
    /// # Errors
    /// Refuses rebinding a Conversation to a different supervision authority.
    pub fn bind_job_owner(
        &self,
        agent_id: AgentId,
        descendants: impl Fn() -> Vec<Self> + Send + Sync + 'static,
    ) -> Result<(), BackgroundDispatchError> {
        let mut state = self.state();
        if state.job_owner.is_some() || !state.prepared.is_empty() || !state.records.is_empty() {
            return Err(BackgroundDispatchError::Internal(
                "Job ownership must be bound once before dispatch".into(),
            ));
        }
        state.job_owner = Some(JobOwner {
            agent_id,
            model_name: "/root".into(),
            child_name: None,
            descendants: Arc::new(descendants),
        });
        Ok(())
    }

    /// Check native ownership before registering or starting a process. The
    /// prepared record then excludes Goal admission through the handoff cut.
    ///
    /// # Errors
    /// Returns the native refusal before a foreground process can escape.
    pub fn ensure_job_admission(&self) -> Result<(), BackgroundDispatchError> {
        let gate = {
            let state = self.state();
            if state.job_owner.is_none() {
                return Err(BackgroundDispatchError::Internal(
                    "Job supervision is unavailable for this Conversation".into(),
                ));
            }
            if state.goal_idle_claimed {
                return Err(BackgroundDispatchError::GoalAdmissionInProgress);
            }
            state.durability_gate.clone()
        };
        if self.resources.mailbox.is_bound_inactive() {
            return Err(BackgroundDispatchError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            });
        }
        if let Some(failure) = gate.and_then(|gate| gate.admission_failure()) {
            return Err(BackgroundDispatchError::DurabilityFailed {
                detail: failure.diagnostic,
            });
        }
        Ok(())
    }

    fn visible_owners(&self) -> Result<impl Iterator<Item = Self>, JobControlError> {
        let descendants = self
            .state()
            .job_owner
            .as_ref()
            .map(|owner| owner.descendants.clone())
            .ok_or_else(|| JobControlError::Unavailable("Job supervision is unavailable".into()))?;
        Ok(std::iter::once(self.clone()).chain(descendants()))
    }

    pub(crate) fn settle_job_observation(
        &self,
        wait: &crate::runtime::wait::NativeWait,
        result: &rustx_transcript::tools::types::ToolExecutionResult,
        claim: Option<rustx_session::wait::ObservationClaim>,
    ) -> Result<bool, crate::runtime::inbound::MailboxError> {
        self.resources
            .mailbox
            .settle_observation(wait, result, claim)
    }

    pub(crate) fn remember_model_output(&self, job: JobId, result: &ToolExecutionResult) {
        let mut state = self.state();
        if let Some(&index) = state.jobs.get(&job) {
            let record = &mut state.records[index];
            if record.lifecycle.is_active() {
                super::notice::remember_prefix(&mut record.observed_prefix, result);
            }
        }
    }

    pub(crate) fn consume_job(&self, job: JobId) -> Result<(), JobControlError> {
        self.resources
            .mailbox
            .consume_job(job)
            .map_err(|error| JobControlError::Unavailable(error.to_string()))
    }

    fn owner_of(&self, job: JobId) -> Result<(Self, ToolExecutionId), JobControlError> {
        self.visible_owners()?
            .find_map(|registry| {
                let execution = {
                    let state = registry.state();
                    let index = *state.jobs.get(&job)?;
                    state.records[index].execution_id.clone()
                };
                Some((registry, execution))
            })
            .ok_or(JobControlError::UnknownJob)
    }

    /// Collect only compact metadata at each Conversation's registry cut.
    ///
    /// # Errors
    /// An unbound registry has no authority to disclose Jobs.
    pub fn job_list(&self) -> Result<JobList, JobControlError> {
        let mut jobs = Vec::new();
        for registry in self.visible_owners()? {
            let state = registry.state();
            let owner = state
                .job_owner
                .as_ref()
                .ok_or(JobControlError::UnknownJob)?;
            jobs.extend(
                state
                    .records
                    .iter()
                    .rev()
                    .map(|record| snapshot(record, &owner.agent_id)),
            );
        }
        Ok(JobList { jobs })
    }

    fn job_read(
        &self,
        id: &ToolExecutionId,
    ) -> Result<(JobSnapshot, Option<Arc<ToolExecutionResult>>), JobControlError> {
        let state = self.state();
        let owner = state
            .job_owner
            .as_ref()
            .ok_or(JobControlError::UnknownJob)?;
        let index = state.index.get(id).ok_or(JobControlError::UnknownJob)?;
        let record = &state.records[*index];
        if record.publication_abandoned {
            return Err(JobControlError::PublicationAbandoned);
        }
        Ok((snapshot(record, &owner.agent_id), record.result.clone()))
    }

    pub(crate) fn validate_workflow_job_value(
        &self,
        value: &serde_json::Value,
    ) -> Result<(), String> {
        use serde_json::Value;
        let handle = value.as_str().or_else(|| value.get("job_id")?.as_str());
        if let Some(text) = handle
            && let Ok(id) = JobId::parse(text)
            && self.owner_of(id).is_ok()
        {
            return Err(
                "Collect the completed job_output before submitting a Workflow result.".into(),
            );
        }
        if let Some(text) = value.pointer("/job/id").and_then(Value::as_str)
            && let Ok(id) = JobId::parse(text)
        {
            let (owner, execution) = self.owner_of(id).map_err(|_| "Unknown Workflow Job")?;
            let (mut snapshot, result) = owner
                .job_read(&execution)
                .map_err(|_| "Workflow Job is unavailable")?;
            owner
                .project_job_owners(std::slice::from_mut(&mut snapshot))
                .map_err(|_| "Workflow Job owner is unavailable")?;
            let matches = snapshot.status == JobStatus::Completed
                && result.is_some_and(|result| {
                    serde_json::from_value::<JobOutput>(value.clone())
                        .is_ok_and(|reported| reported == terminal_output(snapshot, &result))
                });
            if !matches {
                return Err("Workflow Job output does not match a completed Job".into());
            }
            return Ok(());
        }
        match value {
            Value::Object(fields) => fields
                .values()
                .filter(|field| field.is_object() || field.is_array())
                .try_for_each(|field| self.validate_workflow_job_value(field)),
            Value::Array(items) => items
                .iter()
                .try_for_each(|item| self.validate_workflow_job_value(item)),
            _ => Ok(()),
        }
    }

    pub(crate) async fn wait_job(&self, id: &ToolExecutionId) -> Result<(), JobControlError> {
        let mut changes = self.state_version.subscribe();
        loop {
            {
                let state = self.state();
                let index = state.index.get(id).ok_or(JobControlError::UnknownJob)?;
                let record = &state.records[*index];
                if let Some(outcome) = &record.unconfirmed {
                    return Err(JobControlError::SettlementUnconfirmed(
                        control_detail(outcome).to_owned(),
                    ));
                }
                if record.publication_abandoned {
                    return Err(JobControlError::PublicationAbandoned);
                }
                if record.lifecycle.is_terminal() {
                    return Ok(());
                }
            }
            changes
                .changed()
                .await
                .map_err(|_| JobControlError::PublicationAbandoned)?;
        }
    }

    fn published_job(&self, job: JobId) -> Result<JobOutput, JobControlError> {
        for registry in self.visible_owners()? {
            let agent = registry
                .state()
                .job_owner
                .as_ref()
                .ok_or(JobControlError::UnknownJob)?
                .agent_id
                .clone();
            if let Some(output) = registry
                .resources
                .mailbox
                .published_job(job, &agent)
                .map_err(|error| JobControlError::Unavailable(error.to_string()))?
            {
                return Ok(output);
            }
        }
        Err(JobControlError::UnknownJob)
    }

    /// A deadline bounds only the terminal observation. A live read is one
    /// positional tail request. The executor's immutable captured preview takes
    /// over if the live slot is released during that request.
    ///
    /// # Errors
    /// Unknown Jobs and abandoned publications never expose a terminal value.
    pub async fn job_output(
        &self,
        job: JobId,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<JobOutput, JobControlError> {
        let (owner, id) = match self.owner_of(job) {
            Ok(owner) => owner,
            Err(JobControlError::UnknownJob) => return self.published_job(job),
            Err(error) => return Err(error),
        };
        let timed_out = if let Some(deadline) = deadline {
            if deadline <= tokio::time::Instant::now() {
                true
            } else {
                match tokio::time::timeout_at(deadline, owner.wait_until_terminal(&id)).await {
                    Ok(Ok(_)) => false,
                    Ok(Err(BackgroundWaitError::UnknownJob)) => {
                        return Err(JobControlError::UnknownJob);
                    }
                    Ok(Err(BackgroundWaitError::PublicationAbandoned)) => {
                        return Err(JobControlError::PublicationAbandoned);
                    }
                    Err(_) => true,
                }
            }
        } else {
            false
        };
        let (job, result) = owner.job_read(&id)?;
        if let Some(result) = result {
            return Ok(terminal_output(job, &result));
        }
        let registry = owner.clone();
        let execution = id.clone();
        let tail = tokio::task::spawn_blocking(move || registry.live_output_tail(&execution))
            .await
            .map_err(std::io::Error::other)
            .and_then(std::convert::identity);
        let (mut job, result) = owner.job_read(&id)?;
        if let Some(result) = result {
            return Ok(terminal_output(job, &result));
        }
        let (output, truncated, full_output_error) = match tail {
            Ok((output, truncated)) => (output, truncated, None),
            Err(error) => {
                job.full_output_path = None;
                (String::new(), false, Some(error.to_string()))
            }
        };
        Ok(JobOutput {
            full_output_path: job.full_output_path.clone(),
            job,
            output,
            truncated,
            timed_out,
            full_output_error,
        })
    }

    /// Commit the stop synchronously before the first await. The runner, not
    /// this waiter, owns physical cancellation and canonical publication.
    ///
    /// # Errors
    /// No successful receipt is constructed without a committed settlement.
    pub async fn job_kill(
        &self,
        job: JobId,
        reason: Option<&str>,
    ) -> Result<JobKill, JobControlError> {
        let (owner, id) = match self.owner_of(job) {
            Ok(owner) => owner,
            Err(JobControlError::UnknownJob) => {
                return Ok(JobKill {
                    job: self.published_job(job)?.job,
                    outcome: JobKillOutcome::AlreadyFinished,
                });
            }
            Err(error) => return Err(error),
        };
        let id = &id;
        let (mut job, result) = owner.job_read(id)?;
        let mut stopping = false;
        if result.is_none() {
            stopping = owner
                .cancel_at_cut(id, BACKGROUND_CANCEL_REASON, reason, |record| {
                    record.lifecycle == BackgroundLifecycle::Cancelling
                })
                .map_err(|error| JobControlError::Unavailable(error.to_string()))?
                .ok_or(JobControlError::UnknownJob)?;
            owner.retry_unconfirmed_stop(id)?;
            owner.wait_job(id).await?;
            job = owner.job_read(id)?.0;
        }
        let outcome = if stopping && job.status == JobStatus::Cancelled {
            JobKillOutcome::Stopped
        } else {
            JobKillOutcome::AlreadyFinished
        };
        Ok(JobKill { job, outcome })
    }

    fn retry_unconfirmed_stop(&self, id: &ToolExecutionId) -> Result<(), JobControlError> {
        let mut state = self.state();
        let index = *state.index.get(id).ok_or(JobControlError::UnknownJob)?;
        let record = &mut state.records[index];
        if record.unconfirmed.is_none() {
            return Ok(());
        }
        let admission = self
            .resources
            .mailbox
            .begin_running_admission()
            .map_err(|error| JobControlError::Unavailable(error.to_string()))?;
        if let (Some(path), Some(result)) =
            (record.client_output.clone(), record.unconfirmed.take())
        {
            let owner = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let _admission = admission;
                owner.confirm_bash_settlement(&id, path, result).await;
            });
        }
        Ok(())
    }

    pub(super) async fn confirm_bash_settlement(
        &self,
        id: &ToolExecutionId,
        path: PathBuf,
        result: Arc<ToolExecutionResult>,
    ) {
        let owner = self.clone();
        if tokio::task::spawn_blocking(move || owner.bash_settled(&path))
            .await
            .is_ok_and(|reply| matches!(reply, Ok(true)))
        {
            self.settle_terminal(id, &result);
            return;
        }
        let mut state = self.state();
        let index = state.index[id];
        state.records[index].unconfirmed = Some(result);
        Self::observe_record(&mut state, index);
        drop(state);
        self.notify_state_change();
    }

    fn bash_settled(&self, path: &Path) -> std::io::Result<bool> {
        use rustx_execution_protocol::process::{OperationState, ProcessReply, ProcessRequest};
        let (scope, operation) = self
            .resources
            .workspace
            .execution_scope()
            .zip(crate::tools::native::bash_operation_at(path))
            .ok_or_else(|| std::io::Error::other("Bash supervision is unavailable"))?;
        let endpoint = scope.endpoint()?;
        let key = operation.key_for(&endpoint)?;
        let proven = || -> std::io::Result<bool> {
            Ok(
                matches!(endpoint.process(&ProcessRequest::Query { key: key.clone() })?,
                ProcessReply::State { state: OperationState::Settled(snapshot), .. } if snapshot.physical_settlement_proven),
            )
        };
        if proven()? {
            return Ok(true);
        }
        endpoint.cancel_operation(
            &key,
            std::time::Instant::now()
                + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT,
            || false,
        );
        proven()
    }
}

fn control_detail(result: &ToolExecutionResult) -> &str {
    match &result.status {
        ToolExecutionStatus::OutcomeUnknown { detail } => detail,
        _ => "Physical settlement is unconfirmed",
    }
}

fn snapshot(record: &BackgroundRecord, agent_id: &AgentId) -> JobSnapshot {
    job_snapshot(record, agent_id, record.result.as_deref())
}

pub(super) fn published_output(
    record: &BackgroundRecord,
    owner: &JobOwner,
    lifecycle: BackgroundLifecycle,
    result: &ToolExecutionResult,
    finished_at: chrono::DateTime<chrono::Utc>,
) -> JobOutput {
    let mut job = job_snapshot(record, &owner.agent_id, Some(result));
    job.status = lifecycle.into();
    job.finished_at = Some(finished_at);
    terminal_output(job, result)
}

fn job_snapshot(
    record: &BackgroundRecord,
    agent_id: &AgentId,
    result: Option<&ToolExecutionResult>,
) -> JobSnapshot {
    let label = record
        .bash
        .as_ref()
        .map_or(record.tool_name.as_ref(), |bash| {
            bash.description.as_deref().unwrap_or(&bash.command)
        });
    let detail = if let Some(outcome) = &record.unconfirmed {
        Some(control_detail(outcome))
    } else if record.publication_abandoned {
        Some("job_publication_abandoned")
    } else {
        match result.map(|result| &result.status) {
            Some(ToolExecutionStatus::Failed { error }) => Some(error.as_str()),
            Some(ToolExecutionStatus::Denied { reason }) => Some(reason.as_str()),
            Some(ToolExecutionStatus::OutcomeUnknown { detail }) => Some(detail.as_str()),
            _ => None,
        }
    };
    let full_output_path = match result {
        Some(result) => match result.managed_output.as_deref() {
            Some(ManagedOutputContinuation::Complete { locator }) => Some(locator.clone()),
            _ => None,
        },
        None => record.client_output.clone(),
    };
    JobSnapshot {
        id: record
            .job_id
            .expect("a registered Job committed its handle"),
        owner_agent_id: agent_id.clone(),
        kind: record.tool_name.to_string(),
        label: label.chars().take(160).collect(),
        status: record.lifecycle.into(),
        started_at: record.started_at,
        finished_at: record.finished_at,
        exit_code: result.and_then(|result| result.exit_code),
        signal: result
            .filter(|_| record.tool_id.as_str() == "tool-bash")
            .and_then(bash_value)
            .and_then(|value| match &value["signal"] {
                serde_json::Value::String(signal) => Some(signal.clone()),
                serde_json::Value::Number(signal) => Some(signal.to_string()),
                _ => None,
            }),
        full_output_path,
        detail: detail.map(|text| text.chars().take(512).collect()),
    }
}

pub(super) fn bash_value(result: &ToolExecutionResult) -> Option<&serde_json::Value> {
    match &result.content[..] {
        [ToolResultContent::Json { value }] => Some(value),
        _ => None,
    }
}

pub(super) fn bash_output(result: &ToolExecutionResult) -> &str {
    match &result.content[..] {
        [ToolResultContent::Json { value }] => value["output"]
            .as_str()
            .or_else(|| value["combined"].as_str())
            .unwrap_or_default(),
        [ToolResultContent::Text(block)] => &block.text,
        _ => "",
    }
}

fn terminal_output(job: JobSnapshot, result: &ToolExecutionResult) -> JobOutput {
    let full_output_error = match result.managed_output.as_deref() {
        Some(
            ManagedOutputContinuation::Partial { diagnostic, .. }
            | ManagedOutputContinuation::Unavailable { diagnostic },
        ) => Some(diagnostic.clone()),
        _ => None,
    };
    let output = match &result.content[..] {
        [ToolResultContent::Json { .. }] if job.kind == "bash" => bash_output(result).to_owned(),
        [ToolResultContent::Text(block)] => block.text.clone(),
        [] => String::new(),
        _ => result.model_facing_projection().as_text(),
    };
    JobOutput {
        full_output_path: job.full_output_path.clone(),
        job,
        output,
        truncated: full_output_error.is_some()
            || result
                .truncation
                .as_ref()
                .is_some_and(|state| state.truncated),
        timed_out: false,
        full_output_error,
    }
}
