use crate::runtime::subagent::resolver::render_agent_routing;
use crate::runtime::subagent::{
    SubagentRegistry, SubagentStartError, SubagentStartOutcome, SubagentStartSpec,
    SubagentTerminalMode,
};
use crate::tools::native::registration::{NativeToolRegistration, input_schema};
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolInvocation, ToolOrigin,
    ToolReplayPolicy,
};
use {
    crate::runtime::subagent::catalog::AgentCatalog, rustx_events::runtime::subagent::SubagentName,
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

use super::input::decode;
use super::support::{cancelled_result, failed_result};
use rustx_events::runtime::subagent::ReportMode;

fn start_failure_result(error: &SubagentStartError) -> ToolExecutionResult {
    failed_result(error.to_string())
}

/// The canonical model-facing name of the intrinsic.
pub const SUBAGENT_TOOL_NAME: &str = "agent__spawn";
fn tool_id() -> crate::runtime::identity::ToolId {
    super::agent_control_tool_id(SUBAGENT_TOOL_NAME)
}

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

pub(super) fn definition(catalog: &AgentCatalog) -> ToolDefinition {
    debug_assert!(!catalog.is_empty(), "an empty catalog composes no controls");
    ToolDefinition {
        output_schema: Some(super::agents::receipt_schema().into()),
        id: tool_id(),
        name: SUBAGENT_TOOL_NAME.to_owned(),
        description: format!(
            "Delegate a task in the shared workspace. Omit profile for general-purpose. The default returns a handle and sends the report to your inbox. Set wait for an inline answer or once for one task without follow-ups. Use agent__send for follow-ups. Do not poll.\n\n{}",
            render_agent_routing(catalog)
        ),
        input_schema: input_schema::<SubagentInput>(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentInput {
    /// Task text or a sealed UTF-8 reference from this conversation.
    task: crate::tools::text_input::TextInput<String>,
    /// Exact profile ID. Defaults to general-purpose.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(with = "String")]
    profile: Option<SubagentName>,
    /// Wait for the report. Expiry leaves the child running.
    #[serde(default)]
    wait: bool,
    /// Wait and retire the child after this activation.
    #[serde(default)]
    once: bool,
}

impl SubagentInput {
    fn parse(arguments: &serde_json::Value) -> Result<Self, String> {
        let input: Self = decode(SUBAGENT_TOOL_NAME, arguments)?;
        if input.wait && input.once {
            return Err("Choose either wait or once".into());
        }
        if matches!(&input.task, crate::tools::text_input::TextInput::Inline(text) if text.trim().is_empty())
        {
            return Err("task must contain nonblank text".into());
        }
        Ok(input)
    }
}

struct SubagentExecutor {
    subagents: SubagentRegistry,
}

impl ToolExecutor for SubagentExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let mut input = match SubagentInput::parse(&invocation.arguments) {
                    Ok(input) => input,
                    Err(error) => return failed_result(error),
                };
                let Some(subagent_context) = context.subagent_context() else {
                    return failed_result(
                        "the subagent capability is not available outside an agent attempt",
                    );
                };
                let mode = if input.once {
                    ReportMode::Once
                } else if input.wait {
                    ReportMode::Wait
                } else {
                    ReportMode::Inbox
                };
                let agent = input
                    .profile
                    .take()
                    .unwrap_or_else(SubagentName::general_purpose);
                let wait = crate::runtime::wait::NativeWait::current(&invocation.id);
                if let Some(result) =
                    super::agents::replay(&self.subagents, wait.as_ref(), &context.cancellation)
                        .await
                {
                    return result;
                }
                let child_cancellation = context.cancellation.child_signal();
                let resolved = match subagent_context
                    .resolve_admitted(&agent, &child_cancellation)
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(error) => return failed_result(error.to_string()),
                };
                let title = match &input.task {
                    crate::tools::text_input::TextInput::Inline(text) => {
                        text.trim().chars().take(120).collect::<String>()
                    }
                    crate::tools::text_input::TextInput::Reference(_) => String::new(),
                };
                let spec = SubagentStartSpec {
                    authority: crate::runtime::subagent::DurableAgentAuthority {
                        title: title.into(),
                        execution_policy: subagent_context.execution_policy(),
                        resolved,
                    },
                    admission: crate::runtime::subagent::ActivationAdmission {
                        attachments: Vec::new(),
                        task: crate::runtime::subagent::ActivationTask::bind(
                            input.task,
                            context.artifacts,
                        ),
                        context: None,
                        origin:
                            rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                                invocation_id: invocation.id,
                                delivery: super::agents::delivery(wait.as_ref(), mode),
                            },
                        terminal: SubagentTerminalMode::Normal,
                        approval_mode: subagent_context.approval_mode(),
                    },
                    task_name: None,
                };
                let mut prepared = match self.subagents.prepare(&spec, &child_cancellation).await {
                    Ok(prepared) => prepared,
                    Err(SubagentStartError::Cancelled) => {
                        return cancelled_result(context.cancellation.reason());
                    }
                    Err(error) => return start_failure_result(&error),
                };
                prepared.report_reader = subagent_context
                    .resources()
                    .capability()
                    .native_route("read");
                match self.subagents.commit(prepared, &child_cancellation).await {
                    Ok(SubagentStartOutcome::Accepted(accepted)) => {
                        super::agents::accepted(
                            &self.subagents,
                            &accepted.subagent_id,
                            wait.as_ref(),
                            &context.cancellation,
                        )
                        .await
                    }
                    Ok(SubagentStartOutcome::RolledBack) => {
                        cancelled_result(context.cancellation.reason())
                    }
                    Err(SubagentStartError::ConversationInactive) => {
                        failed_result("the conversation is shutting down")
                    }
                    Err(error) => start_failure_result(&error),
                }
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

#[cfg(test)]
mod tests {
    use super::{SUBAGENT_TOOL_NAME, SubagentExecutor, SubagentInput, ToolInvocation, definition};
    use rustx_transcript::tools::types::ToolExecutionStatus;
    use {
        crate::runtime::subagent::catalog::{AgentCatalog, NamedAgentDefinition},
        rustx_events::runtime::subagent::SubagentName,
    };

    fn catalog() -> AgentCatalog {
        AgentCatalog::new([
            NamedAgentDefinition::new(
                SubagentName::parse("research").expect("name"),
                crate::runtime::agent_profile::AgentProfile {
                    description: "Deep multi-source research.".to_owned(),
                    instructions: "instructions".to_owned(),
                    model: None,
                    tools:
                        rustx_declarations::capabilities::selection::ToolSelectionDocument::default(
                        ),
                    skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                    hooks: std::collections::BTreeMap::new(),
                    inherit_project_instructions: true,
                    permissions: None,
                    extensions: crate::extensions::NativeAgentExtensions::none(),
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
                    tools:
                        rustx_declarations::capabilities::selection::ToolSelectionDocument::default(
                        ),
                    skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                    hooks: std::collections::BTreeMap::new(),
                    inherit_project_instructions: true,
                    permissions: None,
                    extensions: crate::extensions::NativeAgentExtensions::none(),
                },
                std::path::PathBuf::from("/w/explore.md"),
            )
            .expect("definition"),
        ])
        .expect("catalog")
    }

    #[test]
    fn delegation_accepts_only_task_profile_and_one_delivery_mode() {
        use serde_json::json;
        let source =
            json!({"artifact_id": "artifact_1", "bytes": 16_777_217, "sha256": "ab".repeat(32)});
        SubagentInput::parse(&json!({"profile":"explore", "task":source})).unwrap();
        assert!(
            SubagentInput::parse(&json!({"task":"review"}))
                .unwrap()
                .profile
                .is_none()
        );
        for bad in [
            json!({"task":" "}),
            json!({"task":"x","wait":true,"once":true}),
            json!({"task":"x","profile":null}),
            json!({"task":"x","profile":"Explore"}),
            json!({"task":"x","profile":""}),
            json!({"task":"x","agent":"explore"}),
        ] {
            assert!(SubagentInput::parse(&bad).is_err(), "{bad}");
        }
        for field in [
            "title",
            "override",
            "context",
            "model",
            "tools",
            "provider",
            "description",
            "task_name",
            "prompt",
        ] {
            assert!(
                SubagentInput::parse(&json!({"task":"x", (field):"forbidden"})).is_err(),
                "{field}"
            );
        }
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
    #[allow(clippy::too_many_lines)]
    fn delegation_plane() -> DelegationPlane {
        use std::collections::BTreeSet;
        use std::sync::Arc;

        use crate::capabilities::CapabilitySnapshot;
        use rustx_declarations::capabilities::selection::{SourceExposure, ToolSelectionDocument};

        use crate::model::invocation::ModelBindingRegistry;
        use crate::model::session::SessionModelConfig;
        use crate::runtime::identity::{AgentId, CapabilityRevision, ConversationId, ToolId};
        use crate::runtime::inbound::ConversationInboundMailbox;
        use crate::runtime::subagent::{
            NativeExecutionContext, SubagentRegistry, SubagentRegistryConfig, SubagentSpawnPlan,
        };
        use crate::skills::SkillSnapshot;
        use crate::tools::environment::ToolEnvironment;
        use crate::tools::mcp::McpRuntimeLeaseAuthority;
        use rustx_transcript::tools::types::{
            ToolDefinition, ToolExecutionPolicy, ToolOrigin, ToolReplayPolicy,
        };
        use {
            crate::model::catalog::{MapCredentialEnvironment, ModelCatalog},
            rustx_declarations::model::catalog::ModelRef,
        };
        use {
            crate::tools::executor::{ToolExecutor, ToolRegistration, ToolRegistry},
            rustx_host::tools::ToolExecutionHandle,
        };
        use {
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode,
            rustx_transcript::runtime::types::SystemClock,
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
            fn progress_capability(
                &self,
            ) -> rustx_transcript::tools::deadline::ToolProgressCapability {
                rustx_transcript::tools::deadline::ToolProgressCapability::None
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
            rustx_session::Session::in_memory(conversation_id.clone()).expect("in-memory store"),
        );
        let subagents = SubagentRegistry::new(SubagentRegistryConfig {
            conversation_id: conversation_id.clone(),
            agent_id: AgentId::new("agent-parent"),
            mailbox: ConversationInboundMailbox::for_session(store),
            clock: Arc::new(SystemClock),
            monotonic_clock: Arc::new(
                rustx_transcript::runtime::monotonic::ManualMonotonicClock::new(),
            ),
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
                tools: ToolSelectionDocument {
                    native: [("read".to_owned(), SourceExposure::Direct)].into(),
                    ..Default::default()
                },
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                hooks: std::collections::BTreeMap::new(),
                inherit_project_instructions: false,
                extensions: crate::extensions::NativeAgentExtensions::none(),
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
            Arc::new(SkillSnapshot::default()),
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

    #[cfg(unix)]
    async fn invoke_subagent(
        plane: &DelegationPlane,
        arguments: serde_json::Value,
    ) -> rustx_transcript::tools::types::ToolExecutionResult {
        use {
            crate::tools::executor::{ToolExecutionContext, ToolExecutor},
            rustx_host::tools::ProgressReporter,
        };

        struct NoProgress;
        impl ProgressReporter for NoProgress {
            fn report(&self, _progress: rustx_transcript::tools::types::ToolProgress) {}
        }
        let progress = NoProgress;
        let context = ToolExecutionContext::new(
            &plane.conversation_id,
            None,
            rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
                rustx_transcript::runtime::cancellation::CancellationSignal::new(),
                rustx_transcript::runtime::types::CancellationReason::UserRequested,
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
                    id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                        call_id: crate::runtime::identity::ToolCallId::new("call-1"),
                    },
                    tool_id: crate::runtime::identity::ToolId::new("tool-agent__spawn"),
                    tool_name: SUBAGENT_TOOL_NAME.to_owned(),
                    mode: rustx_transcript::tools::types::ToolInvocationMode::Foreground,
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
                "profile": "reviewer", "task": "review",
                "override": {"tools": {"native": ["grep"]}},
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
    async fn sealed_task_reaches_the_child_through_the_intrinsic() {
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
            serde_json::json!({"profile":"reviewer", "task":source}),
        )
        .await;
        assert_eq!(
            result.status,
            rustx_transcript::tools::types::ToolExecutionStatus::Success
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
                &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .await
            .unwrap();
        assert_eq!(blocks.len(), 1);
        for block in blocks {
            let rustx_transcript::message::types::UserContentBlock::Text(text) = block else {
                panic!("expected delegated text")
            };
            assert!(text.text.contains(&sha));
            assert!(text.text.len() < 8192);
        }
    }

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
            Some(rustx_execution_protocol::Seconds::from_millis(42_000));
        plane.subagents.publish_configuration(&future);
        let new = rustx_events::runtime::subagent::InheritedExecutionPolicy {
            model_timeout: future.timeout_policy().unwrap(),
            tool_deadline: future.tool_deadline_policy().unwrap(),
        };
        assert_ne!(old, new);
        let arguments = serde_json::json!({"profile":"reviewer", "task":"review"});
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
            described.description.contains("general-purpose"),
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
        assert_eq!(names, vec!["once", "profile", "task", "wait"]);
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
            serde_json::json!(["task"])
        );
    }
}
