//! Creates a durable child Agent with one first activation. The conversation
//! registry owns identity, frozen authority, workspace and later activations.
//! This adapter resolves creation authority once; it never decides whether a
//! later message steers or resumes. Final reports use canonical parent inbound.

use crate::runtime::subagent::catalog::{AgentCatalog, AgentTaskName, SubagentName};
use crate::runtime::subagent::resolver::render_agent_routing;
use crate::runtime::subagent::{
    SubagentAccepted, SubagentRegistry, SubagentStartError, SubagentStartOutcome,
    SubagentStartSpec, SubagentTerminalMode,
};
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::native::registration::{NativeToolRegistration, input_schema};
use crate::tools::types::{
    ToolCancellationPhase, ToolDefinition, ToolExecutionPolicy, ToolExecutionResult,
    ToolExecutionStatus, ToolInvocation, ToolOrigin, ToolReplayPolicy,
};

use super::input::decode;
use super::support::{failed_result, success_json};

/// The model-facing Agent reference is its task name. Reports are published
/// canonically later, never returned through a parallel result channel.
fn accepted_result(accepted: &SubagentAccepted) -> ToolExecutionResult {
    success_json(serde_json::json!({
        "agent_id": accepted
            .task_name
            .as_ref()
            .expect("an accepted durable Agent owns a task name"),
        "status": "running",
    }))
}

/// The model-facing projection of a failed subagent start: its own bounded
/// runtime diagnostic.
fn start_failure_result(error: &SubagentStartError) -> ToolExecutionResult {
    failed_result(error.to_string())
}

/// The canonical model-facing name of the intrinsic.
pub const SUBAGENT_TOOL_NAME: &str = "subagent";
fn tool_id() -> crate::runtime::identity::ToolId {
    super::agent_control_tool_id(SUBAGENT_TOOL_NAME)
}

/// The tool-owned registration of the `subagent` runtime intrinsic.
///
/// The intrinsic owns its own fixed policies (foreground-only, sequential):
/// the async boundary is the child runtime, not the tool execution.
#[must_use]
pub(super) fn registration(
    subagents: SubagentRegistry,
    catalog: &AgentCatalog,
) -> NativeToolRegistration {
    super::freeze_named_agent_permissions(
        NativeToolRegistration::new(
            definition(catalog),
            std::sync::Arc::new(SubagentExecutor { subagents }),
        ),
        catalog,
    )
}

/// The canonical schema of the `subagent` intrinsic for one nonempty
/// admitted catalog.
///
/// The Agent control composition never calls this for an empty catalog:
/// capability composition must never expose a model-facing Tool which every
/// possible invocation is guaranteed to reject.
pub(super) fn definition(catalog: &AgentCatalog) -> ToolDefinition {
    debug_assert!(!catalog.is_empty(), "an empty catalog composes no controls");
    ToolDefinition {
        output_schema: Some(
            serde_json::json!({"type":"object","properties":{
            "agent_id":{"type":"string"},"status":{"const":"running"}
        },"required":["agent_id","status"]})
            .into(),
        ),
        id: tool_id(),
        name: SUBAGENT_TOOL_NAME.to_owned(),
        description: format!(
            "Start a durable child Agent in the shared workspace. Choose a Named Agent Profile by name and give it a complete prompt. The Profile fixes its instructions, model and capabilities. Optionally name it with task_name; otherwise it is named <agent>_<n>. The result confirms admission. Use the returned agent_id to send_message, wait_agent or interrupt_agent. The final report arrives in this conversation. Ask the child to finish Jobs whose results it needs.\n\n{}",
            render_agent_routing(catalog)
        ),
        input_schema: input_schema::<SubagentInput>(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

/// The typed model-facing input contract of the `subagent` intrinsic.
///
/// `deny_unknown_fields` is the whole compatibility posture: the obsolete
/// `profile` field is not a recognized argument and never becomes one.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentInput {
    /// Name of an admitted Named Agent Profile.
    pub agent: String,
    /// Unique name for this Agent: lowercase letters, digits and underscores.
    /// Defaults to `<agent>_<n>`.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(regex(pattern = r"^[a-z0-9_]{1,64}$"))]
    pub task_name: Option<AgentTaskName>,
    /// Complete task text or a sealed UTF-8 artifact from this conversation.
    pub prompt: crate::tools::text_input::TextInput<String>,
    /// Additional text or a sealed UTF-8 artifact for the child.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    pub context: Option<crate::tools::text_input::TextInput<String>>,
    /// Optional concise label for this Agent in lists and tool rows.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    pub description: Option<String>,
}

impl SubagentInput {
    fn admission(
        self,
        artifacts: &crate::tools::ArtifactStore,
        invocation_id: crate::tools::types::ToolInvocationId,
        approval_mode: crate::runtime::types::ApprovalMode,
    ) -> crate::runtime::subagent::ActivationAdmission {
        crate::runtime::subagent::ActivationAdmission {
            attachments: Vec::new(),
            task: crate::runtime::subagent::ActivationTask::bind(self.prompt, artifacts),
            context: self
                .context
                .map(|text| crate::runtime::subagent::ActivationContext::bind(text, artifacts)),
            origin: crate::runtime::subagent::AgentActivationOrigin::CreationTool { invocation_id },
            terminal: SubagentTerminalMode::Normal,
            approval_mode,
        }
    }

    fn parse(arguments: &serde_json::Value) -> Result<Self, String> {
        let mut input: Self = decode(SUBAGENT_TOOL_NAME, arguments)?;
        if let Some(description) = &mut input.description {
            *description = description.trim().to_owned();
            if description.is_empty() || description.len() > 256 {
                return Err("subagent description must contain 1 to 256 UTF-8 bytes".into());
            }
        }
        Ok(input)
    }
}

/// The executor of the `subagent` intrinsic.
struct SubagentExecutor {
    subagents: SubagentRegistry,
}

impl ToolExecutor for SubagentExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        // The Issue #191 staged-lifecycle settlement machinery stays inside
        // the operation future: the settlement plane drives that same
        // operation to its proven terminal end.
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let mut input = match SubagentInput::parse(&invocation.arguments) {
                    Ok(input) => input,
                    Err(error) => return failed_result(error),
                };
                // Without an attempt-scoped view there is no generation to
                // resolve against, and guessing one would be exactly the
                // tearing this seam exists to prevent.
                let Some(subagent_context) = context.subagent_context() else {
                    return failed_result(
                        "the subagent capability is not available outside an agent attempt",
                    );
                };
                let agent = match SubagentName::parse(&input.agent) {
                    Ok(agent) => agent,
                    Err(error) => {
                        return failed_result(format!(
                            "invalid subagent name {:?}: {error}. {}",
                            input.agent,
                            subagent_context.routing_description()
                        ));
                    }
                };
                let child_cancellation = context.cancellation.child_signal();
                let resolved = match subagent_context
                    .resolve_admitted(&agent, None, &child_cancellation)
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(error) => return failed_result(error.to_string()),
                };
                let description = input.description.take();
                let task_name = input.task_name.take();
                let spec = SubagentStartSpec {
                    authority: crate::runtime::subagent::DurableAgentAuthority {
                        title: description.as_deref().unwrap_or_default().into(),
                        execution_policy: subagent_context.execution_policy(),
                        resolved,
                    },
                    admission: input.admission(
                        context.artifacts,
                        invocation.id,
                        subagent_context.approval_mode(),
                    ),
                    task_name,
                };
                // One attempt-derived cancellation authority owns the whole
                // pre-commit lifecycle: preparation (identity, spawn, startup
                // handshake, child external capability composition) AND the
                // commit decision. There is no second, unrelated cancellation
                // model for the same staged lifecycle.
                let mut prepared = match self.subagents.prepare(&spec, &child_cancellation).await {
                    Ok(prepared) => prepared,
                    Err(SubagentStartError::Cancelled) => {
                        // The attempt cancellation won while the child was
                        // still staging: nothing was published, every staged
                        // physical resource settled before the error returned,
                        // and the tool result is the absorbing cancellation
                        // outcome.
                        return ToolExecutionResult {
                            todo_effects: Vec::new(),
                            deliveries: Vec::new(),
                            status: ToolExecutionStatus::Cancelled {
                                reason: context.cancellation.reason(),
                                phase: ToolCancellationPhase::DuringExecution,
                            },
                            content: Vec::new(),
                            duration_ms: 0,
                            exit_code: None,
                            artifacts: Vec::new(),
                            truncation: None,
                            workflow: None,
                            managed_output: None,
                        };
                    }
                    Err(error) => return start_failure_result(&error),
                };
                prepared.report_reader = subagent_context
                    .resources()
                    .capability()
                    .native_route("read");
                match self.subagents.commit(prepared, &child_cancellation).await {
                    Ok(SubagentStartOutcome::Accepted(accepted)) => accepted_result(&accepted),
                    // The attempt cancellation won the race against the
                    // ownership commit: nothing was published, the staged child
                    // is already torn down, and the tool result is the
                    // absorbing cancellation outcome.
                    Ok(SubagentStartOutcome::RolledBack) => ToolExecutionResult {
                        todo_effects: Vec::new(),
                        deliveries: Vec::new(),
                        status: ToolExecutionStatus::Cancelled {
                            reason: context.cancellation.reason(),
                            phase: ToolCancellationPhase::DuringExecution,
                        },
                        content: Vec::new(),
                        duration_ms: 0,
                        exit_code: None,
                        artifacts: Vec::new(),
                        truncation: None,
                        workflow: None,
                        managed_output: None,
                    },
                    Err(SubagentStartError::ConversationInactive) => {
                        failed_result("the conversation is shutting down")
                    }
                    Err(error) => start_failure_result(&error),
                }
            }),
            cancellation,
        )
    }

    // Dispatch only: the executor returns `Accepted` immediately after the
    // ownership commit, so it has no progress protocol of its own.
    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

#[cfg(test)]
mod tests {
    use super::{SUBAGENT_TOOL_NAME, SubagentExecutor, SubagentInput, ToolInvocation, definition};
    use crate::runtime::subagent::catalog::{AgentCatalog, NamedAgentDefinition, SubagentName};
    use crate::tools::types::{ToolExecutionStatus, ToolResultContent};

    fn catalog() -> AgentCatalog {
        AgentCatalog::new([
            NamedAgentDefinition::new(
                SubagentName::parse("research").expect("name"),
                crate::runtime::agent_profile::AgentProfile {
                    description: "Deep multi-source research.".to_owned(),
                    instructions: "instructions".to_owned(),
                    model: None,
                    execution_deadline: None,
                    tools: crate::capabilities::selection::ToolSelectionDocument::default(),
                    skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                    inherit_project_instructions: true,
                    permissions: None,
                    extensions: crate::extensions::NativeAgentExtensionsDocument::default()
                        .resolve(),
                    workflows: std::collections::BTreeSet::default(),
                },
                std::path::PathBuf::from("/w/research.md"),
            )
            .expect("definition"),
            NamedAgentDefinition::new(
                SubagentName::parse("explore").expect("name"),
                crate::runtime::agent_profile::AgentProfile {
                    description: "Read-only repository exploration.".to_owned(),
                    instructions: "instructions".to_owned(),
                    model: None,
                    execution_deadline: None,
                    tools: crate::capabilities::selection::ToolSelectionDocument::default(),
                    skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                    inherit_project_instructions: true,
                    permissions: None,
                    extensions: crate::extensions::NativeAgentExtensionsDocument::default()
                        .resolve(),
                    workflows: std::collections::BTreeSet::default(),
                },
                std::path::PathBuf::from("/w/explore.md"),
            )
            .expect("definition"),
        ])
        .expect("catalog")
    }

    #[test]
    fn delegation_accepts_sealed_task_and_context() {
        let source = serde_json::json!({"artifact_id": "artifact_1", "bytes": 16_777_217, "sha256": "ab".repeat(32)});
        SubagentInput::parse(
            &serde_json::json!({"agent":"explore", "prompt":source, "context":source}),
        )
        .unwrap();
    }

    #[test]
    fn only_a_named_agent_prompt_and_optional_description_are_accepted() {
        let prompt = format!("{}\r\n", "🦀".repeat(8192));
        let mut arguments = serde_json::json!({"agent": "explore", "prompt": prompt});
        let input = SubagentInput::parse(&arguments).unwrap();
        assert!(
            matches!(input.prompt, crate::tools::text_input::TextInput::Inline(text) if text == prompt)
        );
        assert!(input.description.is_none());
        arguments["description"] = "  Inspect workspace  ".into();
        assert_eq!(
            SubagentInput::parse(&arguments)
                .unwrap()
                .description
                .as_deref(),
            Some("Inspect workspace")
        );
        for field in [
            "profile",
            "title",
            "task",
            "override",
            "authority",
            "domain",
            "invoking",
            "model",
            "provider",
            "reasoning_effort",
            "exposure",
        ] {
            let mut invalid = arguments.clone();
            invalid[field] = "invalid".into();
            assert!(SubagentInput::parse(&invalid).is_err(), "{field}");
        }
        for description in [serde_json::Value::Null, "  ".into(), "é".repeat(129).into()] {
            arguments["description"] = description;
            assert!(SubagentInput::parse(&arguments).is_err());
        }
        arguments["description"] = "Inspect workspace".into();
        arguments["prompt"] = serde_json::json!({"reference": {"artifactId":"artifact_1", "bytes":65537, "sha256":vec![0;32]}});
        assert!(SubagentInput::parse(&arguments).is_err());
    }

    #[test]
    fn the_accepted_creation_result_returns_only_the_minimal_control_facts() {
        use crate::runtime::subagent::SubagentAccepted;
        let accepted = SubagentAccepted {
            task_name: Some(
                rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            subagent_id: crate::runtime::identity::SubagentId::new("conversation-1-subagent-2"),
            child_agent_id: crate::runtime::identity::AgentId::new("agent-child"),
            child_conversation_id: crate::runtime::identity::ConversationId::new(
                "conv_7ffb8fb9-96df-7369-86cb-c7b7cf85136b",
            ),
            agent: "explore".to_owned(),
            definition_digest: "sha256:d1".to_owned(),
        };
        let result = super::accepted_result(&accepted);
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let value = match &result.content[0] {
            ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        assert_eq!(
            value,
            serde_json::json!({
                "agent_id": "explore_1",
                "status": "running",
            }),
            "the creation receipt identifies the durable task"
        );
    }

    #[cfg(unix)]
    const DELEGATION_MODELS: &str = r#"[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:9/v1"
api_key = "test-only-secret"

[models."local/model"]
provider = "local"
id = "model"
context_window = 128000
max_output_tokens = 512

[models."local/model".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."local/model".compat]
chat_reasoning_replay = "omit"
"#;

    /// The real collaborators needed to prove that an unauthorized override
    /// is refused *before* anything physical is staged (Issue #258).
    ///
    /// The spawn program is deliberately a path that does not exist: if the
    /// rejection ever moved behind child staging, the failure would be a
    /// spawn error rather than the authority verdict, and the assertion below
    /// would fail loudly instead of silently passing.
    #[cfg(unix)]
    struct DelegationPlane {
        _dir: tempfile::TempDir,
        conversation_id: crate::runtime::identity::ConversationId,
        subagents: crate::runtime::subagent::SubagentRegistry,
        subagent_context: crate::runtime::subagent::NativeExecutionContext,
        workspace: crate::tools::workspace::Workspace,
        artifacts: crate::tools::artifacts::ArtifactStore,
        tool_output: crate::tools::managed_output::ManagedToolOutput,
        environment: crate::tools::environment::ToolEnvironment,
        runtime_root: std::path::PathBuf,
    }

    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // one cohesive real-collaborator fixture
    fn delegation_plane() -> DelegationPlane {
        use std::collections::BTreeSet;
        use std::sync::Arc;

        use crate::capabilities::CapabilitySnapshot;
        use crate::capabilities::selection::{SourceExposure, ToolSelectionDocument};

        use crate::model::catalog::{MapCredentialEnvironment, ModelCatalog, ModelRef};
        use crate::model::invocation::ModelBindingRegistry;
        use crate::model::session::SessionModelConfig;
        use crate::runtime::identity::{AgentId, CapabilityRevision, ConversationId, ToolId};
        use crate::runtime::inbound::ConversationInboundMailbox;
        use crate::runtime::subagent::{
            NativeExecutionContext, SubagentRegistry, SubagentRegistryConfig, SubagentSpawnPlan,
        };
        use crate::runtime::types::{ApprovalMode, SystemClock};
        use crate::skills::SkillSnapshot;
        use crate::tools::environment::ToolEnvironment;
        use crate::tools::executor::{
            ToolExecutionHandle, ToolExecutor, ToolRegistration, ToolRegistry,
        };
        use crate::tools::mcp::McpRuntimeLeaseAuthority;
        use crate::tools::types::{
            ToolDefinition, ToolExecutionPolicy, ToolOrigin, ToolReplayPolicy,
        };

        struct NeverRuns;
        impl ToolExecutor for NeverRuns {
            fn start<'a>(
                &'a self,
                _: ToolInvocation,
                _: crate::tools::executor::ToolExecutionContext<'a>,
            ) -> ToolExecutionHandle<'a> {
                panic!("the delegation plane never executes a child capability")
            }
            fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
                crate::tools::deadline::ToolProgressCapability::None
            }
        }

        let capability_definition = |name: &str| ToolDefinition {
            output_schema: None,
            id: ToolId::new(format!("tool-{name}")),
            name: name.to_owned(),
            description: format!("{name} capability"),
            input_schema: serde_json::json!({"type": "object", "additionalProperties": false})
                .into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        };

        let dir = tempfile::tempdir().expect("temp dir");
        let workspace_root = dir.path().join("workspace");
        let runtime_root = dir.path().join("runtime");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        std::fs::create_dir_all(&runtime_root).expect("runtime root");

        let conversation_id = ConversationId::new("conv_4cff03c5-a15a-7544-8863-0f841872d8f5");
        let store = Arc::new(
            crate::durable::SqliteConversationStore::in_memory(conversation_id.clone())
                .expect("in-memory store"),
        );
        let subagents = SubagentRegistry::new(SubagentRegistryConfig {
            conversation_id: conversation_id.clone(),
            agent_id: AgentId::new("agent-parent"),
            mailbox: ConversationInboundMailbox::over_store(store),
            clock: Arc::new(SystemClock),
            monotonic_clock: Arc::new(crate::runtime::ManualMonotonicClock::new()),
            spawn: SubagentSpawnPlan {
                session_id: crate::runtime::identity::SessionId::new(
                    "ses_01900000-0000-7000-8000-000000000001",
                ),

                program: std::path::PathBuf::from("/nonexistent/rustx"),
                product_root: crate::runtime::local_storage::ProductRoot::create(&runtime_root)
                    .unwrap(),
            },
            workspace: workspace_root.clone(),
            max_active: 4,
        });

        let reviewer = SubagentName::parse("reviewer").expect("name");
        let model = ModelRef::parse("local/model").expect("model");
        let definition = NamedAgentDefinition::new(
            reviewer.clone(),
            crate::runtime::agent_profile::AgentProfile {
                description: "Read-only reviewer.".to_owned(),
                instructions: "instructions".to_owned(),
                model: Some(SessionModelConfig::of(model.clone())),
                execution_deadline: None,
                tools: ToolSelectionDocument {
                    builtin: [("read".to_owned(), SourceExposure::Direct)].into(),
                    ..Default::default()
                },
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: false,
                extensions: crate::extensions::NativeAgentExtensions::none(),
                workflows: std::collections::BTreeSet::default(),
                permissions: None,
            },
            workspace_root.join("reviewer.md"),
        )
        .expect("definition");

        let models = ModelBindingRegistry::new(
            ModelCatalog::from_toml_slice(DELEGATION_MODELS.as_bytes())
                .expect("model catalog")
                .resolve(&MapCredentialEnvironment::default())
                .expect("model resolution"),
        )
        .expect("model bindings");

        // The generation knows read, grep, and write; the invoking model was
        // admitted with read and grep only. `write` is therefore
        // generation-only authority.
        let available = crate::capabilities::AvailableToolCatalog::new(
            ToolRegistry::from_registrations(["read", "grep", "write"].into_iter().map(|name| {
                ToolRegistration::plain(capability_definition(name), Arc::new(NeverRuns))
            }))
            .unwrap()
            .validated_registrations(),
        );
        let mut registry = ToolRegistry::new();
        for name in ["read", "grep"] {
            registry
                .register(capability_definition(name), Arc::new(NeverRuns))
                .expect("register the invoking model's frozen capability");
        }

        let capabilities = Arc::new(CapabilitySnapshot::new(
            conversation_id.clone(),
            workspace_root.clone(),
            CapabilityRevision::new(1),
            Arc::new(registry),
            Arc::new(available),
            Arc::new(SkillSnapshot::new(Vec::new())),
            ToolEnvironment::new(),
            Arc::new(McpRuntimeLeaseAuthority::empty()),
            Arc::new(std::collections::BTreeMap::new()),
        ));
        let resources = Arc::new(
            crate::runtime::RuntimeResourceSnapshot::new(
                crate::runtime::identity::RuntimeResourceRevision::new(1),
                Vec::new(),
                None,
                crate::context::ContextAssembly::new(),
                capabilities,
            )
            .with_subagent_catalog(AgentCatalog::new([definition]).expect("catalog"))
            .with_test_root_agents(BTreeSet::from([reviewer])),
        );

        DelegationPlane {
            subagent_context: NativeExecutionContext::test_context(
                crate::runtime::identity::AttemptId::new("delegation-test-attempt"),
                resources,
                SessionModelConfig::of(model),
                models,
                ApprovalMode::Plan,
            ),
            workspace: crate::tools::workspace::Workspace::new(&workspace_root).expect("workspace"),
            artifacts: crate::tools::artifacts::ArtifactStore::new(
                conversation_id.clone(),
                dir.path().join("artifacts"),
            )
            .expect("artifact store"),
            tool_output: crate::tools::managed_output::ManagedToolOutput::new(
                conversation_id.clone(),
                dir.path().join("tool-output"),
            )
            .expect("managed tool output"),
            environment: ToolEnvironment::new(),
            conversation_id,
            subagents,
            runtime_root,
            _dir: dir,
        }
    }

    /// Drives the real `subagent` intrinsic against a real registry and
    /// returns the model-facing result.
    #[cfg(unix)]
    async fn invoke_subagent(
        plane: &DelegationPlane,
        arguments: serde_json::Value,
    ) -> crate::tools::types::ToolExecutionResult {
        use crate::tools::executor::{ProgressReporter, ToolExecutionContext, ToolExecutor};

        struct NoProgress;
        impl ProgressReporter for NoProgress {
            fn report(&self, _progress: crate::tools::types::ToolProgress) {}
        }
        let progress = NoProgress;
        let context = ToolExecutionContext::new(
            &plane.conversation_id,
            None,
            crate::runtime::cancellation::ExecutionCancellation::detached(
                crate::runtime::cancellation::CancellationSignal::new(),
                crate::runtime::types::CancellationReason::UserRequested,
            ),
            &plane.workspace,
            &progress,
            &plane.artifacts,
            &plane.tool_output,
            &plane.environment,
        )
        .with_subagent_context(plane.subagent_context.clone());
        let executor = SubagentExecutor {
            subagents: plane.subagents.clone(),
        };
        executor
            .start(
                ToolInvocation {
                    id: crate::tools::types::ToolInvocationId::Agent {
                        call_id: crate::runtime::identity::ToolCallId::new("call-1"),
                    },
                    tool_id: crate::runtime::identity::ToolId::new("tool-subagent"),
                    tool_name: SUBAGENT_TOOL_NAME.to_owned(),
                    mode: crate::tools::types::ToolInvocationMode::Foreground,
                    arguments,
                },
                context,
            )
            .completion
            .await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn even_an_available_tool_cannot_override_the_named_agent() {
        let plane = delegation_plane();
        let result = invoke_subagent(
            &plane,
            serde_json::json!({
                "agent": "reviewer", "prompt": "review",
                "override": {"tools": {"builtin": ["grep"]}},
            }),
        )
        .await;
        let ToolExecutionStatus::Failed { error } = result.status else {
            panic!("the override must be rejected before staging");
        };
        assert!(error.contains("override"));
        assert_eq!(plane.subagents.prepared_execution_policies().len(), 0);
        assert_eq!(plane.subagents.listing(false, 16).snapshots.len(), 0);
        assert!(!plane.runtime_root.join("subagents").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn referenced_prompt_and_context_reach_the_child_through_the_intrinsic() {
        use crate::runtime::subagent::{
            ipc::{ParentFrame, read_parent_frame},
            process::StagedChild,
        };
        use sha2::{Digest, Sha256};
        use std::io::Write as _;
        let plane = delegation_plane();
        let (driver, mut peer) = tokio::net::UnixStream::pair().unwrap();
        let (observations, _other) = tokio::net::UnixStream::pair().unwrap();
        let child = tokio::process::Command::new("true")
            .process_group(0)
            .spawn()
            .unwrap();
        let root = plane.runtime_root.join("test-child");
        std::fs::create_dir_all(&root).unwrap();
        plane.subagents.push_staged_override(StagedChild::for_test(
            child,
            driver,
            observations,
            root.clone(),
        ));
        let id = plane.artifacts.create_artifact().unwrap();
        let mut writer = plane.artifacts.open_writer(&id).unwrap();
        let chunk = vec![b'x'; 65_536];
        let mut digest = Sha256::new();
        for _ in 0..257 {
            writer.write_all(&chunk).unwrap();
            digest.update(&chunk);
        }
        writer.finish().unwrap();
        let sha = format!("{:x}", digest.finalize());
        let source = serde_json::json!({"artifact_id":id, "bytes":257*chunk.len(), "sha256":sha});
        let result = invoke_subagent(
            &plane,
            serde_json::json!({"agent":"reviewer", "prompt":source, "context":source}),
        )
        .await;
        assert_eq!(
            result.status,
            crate::tools::types::ToolExecutionStatus::Success
        );
        let Some(ParentFrame::Delegate(frame)) = read_parent_frame(&mut peer).await.unwrap() else {
            panic!("expected delegation")
        };
        let owner = plane
            .subagents
            .all_snapshots()
            .pop()
            .unwrap()
            .child_conversation_id;
        let store = crate::tools::ArtifactStore::new(owner, root.join("artifacts")).unwrap();
        let blocks = frame
            .materialize(
                &root,
                &store,
                true,
                &crate::runtime::CancellationSignal::new(),
            )
            .await
            .unwrap();
        assert_eq!(blocks.len(), 2);
        for block in blocks {
            let crate::message::types::UserContentBlock::Text(text) = block else {
                panic!("expected delegated text")
            };
            assert!(text.text.contains(&sha));
            assert!(text.text.len() < 8192);
        }
    }

    /// T02: registry publication precedes the model-created delegation, but
    /// the actual intrinsic forwards the admitting Attempt's immutable policy.
    #[cfg(unix)]
    #[tokio::test]
    async fn t02_subagent_created_after_publication_inherits_admitted_policy() {
        let mut plane = delegation_plane();
        let old = plane.subagent_context.execution_policy();
        let mut future = crate::local_runtime::config::CurrentRuntimeConfig::from_toml_slice(
            b"[agent.model]\nmodel = \"local/model\"\n",
        )
        .unwrap();
        future.model_timeout_policy.response_start_timeout_seconds =
            rustx_execution_protocol::Seconds::from_millis(41_000);
        future.tool_deadline_policy.hard_deadline_seconds =
            rustx_execution_protocol::Seconds::from_millis(42_000);
        plane.subagents.publish_configuration(&future);
        let new = crate::runtime::subagent::InheritedExecutionPolicy {
            model_timeout: future.timeout_policy().unwrap(),
            tool_deadline: future.tool_deadline_policy().unwrap(),
        };
        assert_ne!(old, new);
        let arguments = serde_json::json!({"agent":"reviewer", "description": "Inspect workspace", "prompt":"review"});
        let _ = invoke_subagent(&plane, arguments.clone()).await;
        assert_eq!(plane.subagents.prepared_execution_policies(), vec![old]);
        plane.subagent_context = plane.subagent_context.with_test_policy(new);
        let _ = invoke_subagent(&plane, arguments).await;
        assert_eq!(
            plane.subagents.prepared_execution_policies(),
            vec![old, new]
        );
        assert_eq!(
            plane.subagents.listing(false, 16).snapshots,
            [] as [crate::runtime::subagent::SubagentSnapshot; 0]
        );
    }

    #[test]
    fn the_tool_description_is_derived_from_the_admitted_catalog() {
        let described = definition(&catalog());
        assert!(
            described
                .description
                .contains("- explore: Read-only repository exploration.")
        );
        assert!(
            described
                .description
                .contains("- research: Deep multi-source research.")
        );
        assert!(
            described.description.contains("Named Agent Profile"),
            "the launch contract should identify how to select the child: {}",
            described.description
        );
        assert!(
            crate::tools::native::definitions(
                crate::tools::native::NativeToolPolicies::default(),
                &AgentCatalog::empty(),
            )
            .iter()
            .all(|(definition, _)| !crate::tools::native::is_agent_control(&definition.name)),
            "an unsatisfiable Agent control group never enters the model-facing capability set"
        );

        let properties = described.input_schema["properties"]
            .as_object()
            .expect("object schema");
        let mut names = properties.keys().cloned().collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            vec!["agent", "context", "description", "prompt", "task_name"]
        );
        for forbidden in [
            "timeout",
            "timeoutMs",
            "deadline",
            "deadlineMs",
            "set_timeout",
            "extend_deadline",
        ] {
            assert!(
                !properties.contains_key(forbidden),
                "the model cannot control a named subagent deadline: {forbidden}"
            );
        }
        assert_eq!(
            described.input_schema["required"],
            serde_json::json!(["agent", "prompt"])
        );
    }
}
