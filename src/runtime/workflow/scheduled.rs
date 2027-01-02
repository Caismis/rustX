//! Bounded scheduled-start contracts over native immutable resources;
//! persisted contracts live in `rustx_session::workflow::scheduled`.
//!
//! Preparation performs no graph effects and grants no execution authority.
//! The Workflow owner must still retain/revalidate these resources through its
//! configuration/lifecycle fence and durably claim the exact start before use.
pub(crate) mod effects;
pub(crate) mod executor;

pub use rustx_session::workflow::scheduled::*;

use crate::model::frozen::FrozenModelInvocation;
use crate::model::invocation::ModelBindingRegistry;
use crate::model::session::SessionModelConfig;
use crate::runtime::identity::AgentId;
use crate::runtime::resources::RuntimeResourceSnapshot;
use crate::scheduler::ScheduleBinding;
use rustx_declarations::capabilities::source::ToolSourceId;
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use {
    super::{WorkflowBlockProgram, WorkflowNodeProgram, WorkflowProgram},
    rustx_transcript::runtime::workflow::WorkflowId,
};
use {
    crate::runtime::subagent::ResolvedSubagentSpec,
    rustx_events::runtime::subagent::InheritedExecutionPolicy,
};

/// A bound Agent node retained off-side, without starting a native child.
pub struct PreparedScheduledAgent {
    pub path: Vec<String>,
    pub spec: ResolvedSubagentSpec,
}

/// Immutable resources retained for the Workflow owner's later fenced Claim.
pub struct PreparedScheduledWorkflow {
    pub(super) binding: ScheduleBinding,
    contract: PinnedScheduledWorkflow,
    program: Arc<WorkflowProgram>,
    resources: Arc<RuntimeResourceSnapshot>,
    agents: Vec<PreparedScheduledAgent>,
    models: Vec<(Vec<String>, FrozenModelInvocation)>,
}

impl std::fmt::Debug for PreparedScheduledWorkflow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedScheduledWorkflow")
            .field("contract", &self.contract)
            .finish_non_exhaustive()
    }
}

impl PreparedScheduledWorkflow {
    #[must_use]
    pub const fn contract(&self) -> &PinnedScheduledWorkflow {
        &self.contract
    }
    #[must_use]
    pub const fn program(&self) -> &Arc<WorkflowProgram> {
        &self.program
    }
    #[must_use]
    pub const fn resources(&self) -> &Arc<RuntimeResourceSnapshot> {
        &self.resources
    }
    #[must_use]
    pub fn models(&self) -> &[(Vec<String>, FrozenModelInvocation)] {
        &self.models
    }
    #[must_use]
    pub fn agents(&self) -> &[PreparedScheduledAgent] {
        &self.agents
    }
}

/// Bounded refusal codes. Source contents and credential errors are not projected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduledWorkflowPreparationError {
    BindingMismatch,
    UnpreparedResources,
    RootPermissionDenied,
    DefinitionUnavailable,
    DependencyUnavailable,
    InvalidArguments,
    InvalidPolicy,
    InvalidEndpoint,
    ContractTooLarge,
    UnsupportedCompilerContract,
    ContractChanged,
}

impl std::fmt::Display for ScheduledWorkflowPreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "scheduled Workflow preparation refused: {self:?}")
    }
}
impl std::error::Error for ScheduledWorkflowPreparationError {}
type Error = ScheduledWorkflowPreparationError;

/// Native binding and one frozen configuration/resource generation.
/// The caller obtains `binding` from the native Session catalog and retains its
/// ownership fences; accepting a descriptor does not establish that authority.
pub struct ScheduledWorkflowPreparation {
    binding: ScheduleBinding,
    resources: Arc<RuntimeResourceSnapshot>,
    model: SessionModelConfig,
    models: ModelBindingRegistry,
    policy: InheritedExecutionPolicy,
    approval_mode: ApprovalMode,
    root_agent_id: AgentId,
    prepared_sources: Option<super::InvocationResources>,
}

impl ScheduledWorkflowPreparation {
    /// Prepare against a configured native generation and Session model intent.
    /// # Errors
    /// Refuses a mismatched conversation, absent configuration or invalid policy.
    pub fn new(
        binding: ScheduleBinding,
        resources: Arc<RuntimeResourceSnapshot>,
        model: SessionModelConfig,
    ) -> Result<Self, Error> {
        if resources.capability().conversation_id() != &binding.conversation_id {
            return Err(Error::BindingMismatch);
        }
        let configuration = resources
            .configuration()
            .ok_or(Error::UnpreparedResources)?;
        let policy = InheritedExecutionPolicy {
            model_timeout: configuration
                .config
                .timeout_policy()
                .map_err(|_| Error::InvalidPolicy)?,
            tool_deadline: configuration
                .config
                .tool_deadline_policy()
                .map_err(|_| Error::InvalidPolicy)?,
        };
        let models = configuration.models.clone();
        let approval_mode = configuration.config.approval_mode;
        let root_agent_id = configuration.config.agent_id.clone();
        Ok(Self {
            binding,
            resources,
            model,
            models,
            policy,
            approval_mode,
            root_agent_id,
            prepared_sources: None,
        })
    }

    pub(crate) async fn admit(
        mut self,
        capability: &crate::capabilities::CapabilityCoordinator,
        id: &WorkflowId,
        signal: &rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Result<Self, Error> {
        if !self
            .resources
            .root_profile()
            .is_some_and(|root| root.workflows.contains(id))
        {
            return Err(Error::RootPermissionDenied);
        }
        let prepared = super::InvocationResources::prepare(
            capability,
            &self.resources,
            id,
            self.approval_mode,
            signal,
        )
        .await
        .map_err(|error| match error {
            super::WorkflowRunError::Disabled { .. }
            | super::WorkflowRunError::InvalidProgram(_) => Error::DefinitionUnavailable,
            super::WorkflowRunError::InvocationAuthority(_) => Error::ContractChanged,
            _ => Error::DependencyUnavailable,
        })?;
        self.resources = prepared.snapshot.clone();
        self.prepared_sources = Some(prepared);
        Ok(self)
    }
    /// Resolve every native dependency and freeze a bounded inert descriptor.
    /// # Errors
    /// Refuses root permission, unavailable dependencies, invalid input or bounds.
    pub fn prepare(
        &self,
        id: &WorkflowId,
        args: &serde_json::Value,
    ) -> Result<PreparedScheduledWorkflow, Error> {
        if !self
            .resources
            .root_profile()
            .is_some_and(|root| root.workflows.contains(id))
        {
            return Err(Error::RootPermissionDenied);
        }
        let program = self
            .resources
            .workflows()
            .executable(id)
            .map_err(|_| Error::DefinitionUnavailable)?
            .clone();
        let arguments_digest = prepare_arguments(program.input_schema(), args)?;
        let mut dependencies = Vec::new();
        let mut agents = Vec::new();
        let mut models = Vec::new();
        self.dependencies(
            &program,
            &program.block,
            &mut dependencies,
            &mut agents,
            &mut models,
        )?;
        let contract = PinnedScheduledWorkflow {
            compiler_contract: SCHEDULED_WORKFLOW_COMPILER_CONTRACT,
            workspace: self.resources.capability().workspace_root().to_path_buf(),
            root_agent_id: self.root_agent_id.clone(),
            root_extensions_digest: digest(
                &self
                    .resources
                    .root_profile()
                    .ok_or(Error::RootPermissionDenied)?
                    .extensions
                    .effective_digest_framing(),
            ),
            environment_digest: digest(
                &self
                    .resources
                    .capability()
                    .effective_environment()
                    .authorized_entries(),
            ),
            definition: program.tool_identity(),
            input_schema: program.input_schema().clone(),
            arguments_digest,
            limits: ScheduledWorkflowLimits {
                policy: program.policy(),
                steps: u32::try_from(program.execution_bound)
                    .map_err(|_| Error::ContractTooLarge)?,
                agents: u32::try_from(program.agent_bound).map_err(|_| Error::ContractTooLarge)?,
                model_calls: u32::try_from(program.model_call_bound)
                    .map_err(|_| Error::ContractTooLarge)?,
                retained_bytes: u32::try_from(program.retained_bound)
                    .map_err(|_| Error::ContractTooLarge)?,
                timeout_seconds: program.snapshot.document.definition.timeout_seconds,
            },
            execution_policy: self.policy,
            approval_mode: self.approval_mode,
            dependencies,
            observed_resource_revision: self.resources.revision(),
        };
        validate_pin(&contract)?;
        Ok(PreparedScheduledWorkflow {
            binding: self.binding.clone(),
            contract,
            program,
            resources: self.resources.clone(),
            agents,
            models,
        })
    }

    pub(crate) fn with_approval_mode(mut self, approval: ApprovalMode) -> Self {
        self.approval_mode = approval;
        self
    }

    pub(crate) fn execution_context(
        &self,
        capability: crate::capabilities::CapabilityCoordinator,
        start_id: rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
    ) -> crate::runtime::subagent::NativeExecutionContext {
        crate::runtime::subagent::NativeExecutionContext::scheduled(
            capability,
            start_id,
            self.resources.clone(),
            self.model.clone(),
            self.models.clone(),
            self.approval_mode,
            self.policy,
        )
    }

    /// Reconstruct without executing effects or replacing an accepted contract.
    /// # Errors
    /// Refuses malformed/changed contracts and current authorization/dependencies.
    pub fn reconstruct(
        &self,
        saved: &PinnedScheduledWorkflow,
        args: &serde_json::Value,
    ) -> Result<PreparedScheduledWorkflow, Error> {
        validate_pin(saved)?;
        let prepared = self.prepare(&saved.definition.workflow_id, args)?;
        if !saved.matches_execution_contract(&prepared.contract) {
            return Err(Error::ContractChanged);
        }
        Ok(prepared)
    }

    #[allow(clippy::too_many_lines)]
    fn dependencies(
        &self,
        program: &WorkflowProgram,
        block: &WorkflowBlockProgram,
        found: &mut Vec<ScheduledWorkflowDependency>,
        agents: &mut Vec<PreparedScheduledAgent>,
        models: &mut Vec<(Vec<String>, FrozenModelInvocation)>,
    ) -> Result<(), Error> {
        for (node_id, node) in &block.nodes {
            let mut path = block.path.clone();
            path.push(node_id.clone());
            match node {
                WorkflowNodeProgram::Tool { selector, .. } => {
                    let definition = program
                        .frozen_tools
                        .get(selector)
                        .ok_or(Error::DependencyUnavailable)?;
                    let registration = self
                        .resources
                        .capability()
                        .available_tools()
                        .registration(definition)
                        .map_err(|_| Error::DependencyUnavailable)?;
                    if registration.foreground()
                        != rustx_transcript::tools::deadline::ForegroundPolicy::Leaf
                    {
                        return Err(Error::DependencyUnavailable);
                    }
                    let source = selector
                        .source()
                        .map(|source| {
                            let server = crate::tools::mcp::executor::source_server_id(source);
                            let binding = self
                                .resources
                                .capability()
                                .mcp_servers()
                                .get(&server)
                                .ok_or(Error::DependencyUnavailable)?;
                            source_identity(source, binding)
                        })
                        .transpose()?;
                    found.push(ScheduledWorkflowDependency::Tool {
                        path,
                        selector: selector.clone(),
                        definition_digest: digest(definition),
                        source,
                    });
                }
                WorkflowNodeProgram::Model(model) => {
                    let invocation = self
                        .models
                        .freeze(
                            &model
                                .model
                                .selection()
                                .unwrap_or_else(|| self.model.selection()),
                        )
                        .map_err(|_| Error::DependencyUnavailable)?;
                    let provider = provider_identity(&invocation)?;
                    let invocation_digest = digest(&(
                        &invocation.model,
                        &invocation.wire_model,
                        invocation.protocol,
                        invocation.context_window,
                        invocation.model_max_output_tokens,
                        invocation.max_output_tokens,
                        &invocation.profile,
                        &invocation.request_params,
                        &invocation.capabilities,
                        &invocation.declared_capabilities,
                        &invocation.compat,
                    ));
                    found.push(ScheduledWorkflowDependency::Model {
                        path: path.clone(),
                        invocation_digest,
                        provider,
                    });
                    models.push((path, invocation));
                }
                WorkflowNodeProgram::Agent(agent) => {
                    let frozen = agent
                        .resolved
                        .as_ref()
                        .ok_or(Error::DependencyUnavailable)?;
                    let spec = frozen
                        .bind(&self.resources, &self.model, &self.models)
                        .map_err(|_| Error::DependencyUnavailable)?;
                    let primary_provider = provider_identity(&spec.model.primary)?;
                    let summary_provider = Some(provider_identity(&spec.model.summary.0)?);
                    let sources = spec
                        .materialization
                        .sources
                        .iter()
                        .map(|(source, binding)| source_identity(source, binding))
                        .collect::<Result<Vec<_>, _>>()?;
                    found.push(ScheduledWorkflowDependency::Agent {
                        path: path.clone(),
                        definition_digest: spec.definition_digest.as_str().to_owned(),
                        profile_digest: digest(&(
                            spec.profile_digest().as_str(),
                            &spec.model.primary.wire_model,
                            &spec.model.summary.0.wire_model,
                        )),
                        primary_provider,
                        summary_provider,
                        sources,
                    });
                    agents.push(PreparedScheduledAgent { path, spec });
                }
                WorkflowNodeProgram::Loop { body, .. }
                | WorkflowNodeProgram::Iteration { body, .. } => {
                    self.dependencies(program, body, found, agents, models)?;
                }
                WorkflowNodeProgram::Start
                | WorkflowNodeProgram::Review { .. }
                | WorkflowNodeProgram::Branch { .. }
                | WorkflowNodeProgram::Return { .. }
                | WorkflowNodeProgram::LoopEnd
                | WorkflowNodeProgram::Assigner { .. }
                | WorkflowNodeProgram::ReadContent { .. }
                | WorkflowNodeProgram::Template { .. }
                | WorkflowNodeProgram::List { .. }
                | WorkflowNodeProgram::Aggregate { .. } => {}
            }
        }
        Ok(())
    }
}

pub(crate) fn reprepare_arguments(
    pin: &PinnedScheduledWorkflow,
    args: &serde_json::Value,
) -> Result<PinnedScheduledWorkflow, String> {
    validate_pin(pin).map_err(|e| e.to_string())?;
    let arguments_digest = prepare_arguments(&pin.input_schema, args).map_err(|e| e.to_string())?;
    Ok(PinnedScheduledWorkflow {
        arguments_digest,
        ..pin.clone()
    })
}

fn prepare_arguments(
    schema: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<String, Error> {
    super::expressions::bounded_value_bytes(args).map_err(|_| Error::InvalidArguments)?;
    super::execution::validate_commit(schema, args).map_err(|_| Error::InvalidArguments)?;
    let mut normalized = args.clone();
    super::apply_schema_defaults(schema, &mut normalized)
        .and_then(|()| super::execution::validate_commit(schema, &normalized))
        .map_err(|_| Error::InvalidArguments)?;
    Ok(digest(args))
}

fn validate_pin(contract: &PinnedScheduledWorkflow) -> Result<(), Error> {
    if !(1..=86_400_000).contains(&contract.limits.timeout_seconds.as_millis()) {
        return Err(Error::InvalidPolicy);
    }
    if contract.compiler_contract != SCHEDULED_WORKFLOW_COMPILER_CONTRACT {
        return Err(Error::UnsupportedCompilerContract);
    }
    Ok(())
}

fn digest(value: &impl Serialize) -> String {
    let value = serde_json::to_value(value).expect("typed Workflow contract serializes");
    let canonical = crate::tools::mcp::identity::canonical_json(&value);
    format!("sha256:{:x}", Sha256::digest(canonical.as_bytes()))
}

fn endpoint_identity(endpoint: &str) -> Result<String, Error> {
    let url = url::Url::parse(endpoint).map_err(|_| Error::InvalidEndpoint)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::InvalidEndpoint);
    }
    Ok(digest(&url.as_str()))
}

fn provider_identity(
    invocation: &FrozenModelInvocation,
) -> Result<ScheduledProviderIdentity, Error> {
    Ok(ScheduledProviderIdentity {
        provider: invocation.binding.provider.to_string(),
        endpoint_digest: endpoint_identity(&invocation.binding.base_url)?,
    })
}

fn source_identity(
    source: &ToolSourceId,
    binding: &crate::tools::mcp::McpServerBinding,
) -> Result<ScheduledSourceIdentity, Error> {
    if let crate::tools::mcp::McpTransportConfig::StreamableHttp { endpoint, .. } =
        &binding.transport
    {
        endpoint_identity(endpoint)?;
    }
    Ok(ScheduledSourceIdentity {
        source: source.clone(),
        materialization_digest: digest(binding),
    })
}

#[cfg(test)]
mod tests;
