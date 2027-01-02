use rustx::model::frozen::{
    FrozenModelInvocation, FrozenModelSpec, FrozenProviderBinding, FrozenSummaryModel,
};
use rustx::model::session::SessionModelConfig;
use {
    rustx::model::catalog::{CredentialSource, ResolvedCredential},
    rustx_declarations::model::catalog::{ModelRef, ProviderId},
    rustx_model::capabilities::{ModelCapabilities, ModelCompat},
};
use {
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
};

pub(crate) fn admit_agent(
    mut envelope: rustx_events::types::RuntimeEventEnvelope,
) -> (
    rustx_events::types::RuntimeEventEnvelope,
    rustx_session::PrivateAgentAuthority,
) {
    if let rustx_events::types::RuntimeEvent::SubagentOwnershipCommitted {
        admitted_authority,
        child_agent_id,
        ownership: rustx_events::types::SubagentOwnershipKind::Normal,
        agent,
        definition_digest,
        ..
    } = &mut envelope.event
    {
        *admitted_authority = Some(child_agent_id.clone());
        let authority = rustx::runtime::subagent::DurableAgentAuthority {
            title: "Explore task".into(),
            resolved: rustx::runtime::subagent::ResolvedSubagentSpec {
                resource_sources: std::collections::BTreeSet::new(),
                environment: Vec::new(),
                generation: rustx::runtime::identity::RuntimeResourceRevision::new(1),
                skill_roots: Vec::new(),
                selection: rustx::runtime::agent_profile::FrozenAgentSelection::default(),
                agent: rustx_events::runtime::subagent::SubagentName::parse(agent).unwrap(),
                definition_digest: serde_json::from_value(serde_json::json!(definition_digest))
                    .unwrap(),
                instructions: "fixture".into(),
                model: frozen_model(
                    serde_json::from_value(serde_json::json!("local/model")).unwrap(),
                ),
                tools: Vec::new(),
                skills: Vec::new(),
                project_instructions: Vec::new(),
                materialization:
                    rustx::runtime::subagent::resolver::ResolvedSubagentMaterialization::default(),
                extensions: rustx::extensions::NativeAgentExtensions::with_agent_status(
                    rustx::context::AgentStatusConfig::default(),
                )
                .and_todo(),
            },
            execution_policy: rustx_events::runtime::subagent::InheritedExecutionPolicy {
                model_timeout: rustx_model::deadline::ModelTimeoutPolicy::default(),
                tool_deadline:
                    rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            },
        };
        return (
            envelope,
            rustx::runtime::inbound::private_authority(Some(&authority))
                .expect("fixture authority converts"),
        );
    }
    panic!("fixture requires native Agent ownership")
}

fn frozen_model(model: ModelRef) -> FrozenModelSpec {
    let invocation = |model: ModelRef| FrozenModelInvocation {
        binding: FrozenProviderBinding {
            resolved_credential: Some(ResolvedCredential::new("test-only-secret")),
            provider: ProviderId::new("test"),
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            credential: CredentialSource::Environment("RUSTX_TEST_FROZEN_KEY".to_owned()),
        },
        model,
        wire_model: "test-model".into(),
        protocol: ModelProtocol::OpenAiChatCompletions,
        context_window: 128_000,
        model_max_output_tokens: 512,
        max_output_tokens: 512,
        profile: None,
        request_params: RequestParams::new(),
        capabilities: ModelCapabilities::text_only(),
        declared_capabilities: ModelCapabilities::text_only(),
        compat: ModelCompat::default(),
    };
    FrozenModelSpec {
        configured: SessionModelConfig::of(model.clone()),
        primary: invocation(model.clone()),
        summary: FrozenSummaryModel(Box::new(invocation(model))),
    }
}
