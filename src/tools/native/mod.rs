//! The native tool plane: runtime-intrinsic and native tools implemented as
//! normal [`ToolDefinition`] + [`ToolExecutor`] registrations.
//!
//! [`NativeToolPolicies`] fixes execution ownership for ordinary tools.
//! The permission mode and resource overrides determine whether a call runs.
//! Bash can transfer its process to a Job when the foreground wait expires
//! or the caller requests `run_in_background`.
//!
//! [`ExtensionToolPlane`](crate::extensions::ExtensionToolPlane) contributes
//! `todo_write` when the profile enables Todo. The ordinary builtin selection
//! cannot enable the Plugin.
//!
//! # Module ownership
//!
//! One native capability owns one module boundary: a tool module owns its
//! name, its description, its input contract, its executor, and its
//! tool-private helpers, and constructs itself through its own
//! `registration(...)` function returning the plane-internal registration
//! object of a definition, executor, and optional tool-owned normalizer. This
//! module only *composes* the
//! known native tools — the composition is explicit and deterministic, with
//! no discovery, no plugin loading, and no generic tool factory.
//!
//! The registration object is an implementation detail: the public tool-plane
//! API stays [`ToolDefinition`], [`ToolExecutor`], [`ToolRegistry`], and
//! [`ToolExecutionResult`].
//!
//! [`ToolRegistry`]: crate::tools::executor::ToolRegistry
//! [`ToolExecutionResult`]: rustx_transcript::tools::types::ToolExecutionResult
//!
//! [`ToolDefinition`]: rustx_transcript::tools::types::ToolDefinition
//! [`ToolExecutor`]: crate::tools::executor::ToolExecutor

pub(crate) mod agents;
mod ask_user;
mod bash;
pub(crate) use bash::NAME as BASH_TOOL_NAME;
pub(crate) use bash::handoff::drive_private_bash;
pub(crate) use bash::{
    BACKGROUND_FIELDS, BashCaptureOwner, BashOutputLocator, PreparedBash, fixed_bash_input_schema,
    operation_at as bash_operation_at, project_bash, project_bash_definition, run_foreground_bash,
};
mod conversation_history;
pub(crate) use conversation_history::CONVERSATION_HISTORY_TOOL_NAMES;
mod conversation_read;
mod conversation_search;
mod edit;
mod find;
pub(crate) mod fleet;
mod goal;
mod ls;
mod schedule;
pub(crate) mod session;
pub(crate) use schedule::NAMES as SCHEDULE_TOOL_NAMES;
#[cfg(target_os = "linux")]
#[cfg(test)]
pub(crate) use schedule::registrations as schedule_test_registrations;
pub(crate) mod jobs;
pub(crate) use goal::NAMES as GOAL_TOOL_NAMES;
pub(crate) use goal::registrations as goal_tool_registrations;
mod grep;
mod input;
mod mutation;
mod present;
mod read;
pub(crate) use read::TOOL_ID as READ_TOOL_ID;
#[cfg(test)]
pub(crate) use read::read_hooks;
mod registration;
pub(crate) use registration::input_schema;
mod search;
pub(crate) mod subagent;
pub(crate) mod support;
mod todo;
mod workflow;
#[cfg(test)]
pub(crate) use workflow::test_executor as test_workflow_executor;
mod write;
#[cfg(test)]
pub(crate) use write::WriteTool;

#[cfg(test)]
pub(crate) use bash::{BashTestControl, FixtureBashTool};
#[cfg(test)]
pub(crate) use grep::GrepTool;
#[cfg(test)]
pub(crate) use read::ReadTool;

use registration::NativeToolRegistration;

pub use subagent::SUBAGENT_TOOL_NAME;
pub(crate) use workflow::{definition as workflow_definition, tool_id as workflow_tool_id};

pub(crate) const AGENT_CONTROL_TOOL_NAMES: [&str; 5] = [
    SUBAGENT_TOOL_NAME,
    agents::NAMES[0],
    agents::NAMES[1],
    agents::NAMES[2],
    agents::NAMES[3],
];

pub(crate) fn is_agent_control(name: &str) -> bool {
    AGENT_CONTROL_TOOL_NAMES.contains(&name)
}

pub(crate) fn is_agent_supervision(name: &str) -> bool {
    is_agent_control(name) && name != SUBAGENT_TOOL_NAME && name != agents::NAMES[1]
}

pub(crate) fn is_file_tool(id: &str, name: &str) -> bool {
    matches!(
        (id, name),
        (read::TOOL_ID, read::NAME) | (write::TOOL_ID, write::NAME) | (edit::TOOL_ID, edit::NAME)
    )
}

pub(crate) fn agent_control_tool_id(name: &str) -> crate::runtime::identity::ToolId {
    debug_assert!(is_agent_control(name));
    crate::runtime::identity::ToolId::new(format!("tool-{name}"))
}

pub(crate) fn is_domain_control(name: &str) -> bool {
    jobs::NAMES.contains(&name)
        || agents::NAMES.contains(&name)
        || SCHEDULE_TOOL_NAMES.contains(&name)
}

pub(super) fn freeze_named_agent_permissions(
    registration: NativeToolRegistration,
    catalog: &crate::runtime::subagent::AgentCatalog,
) -> NativeToolRegistration {
    let mut targets = std::collections::BTreeMap::new();
    for definition in catalog.definitions() {
        if let Some(set) = definition.profile().permissions {
            targets.insert(definition.name().to_string(), set);
        }
    }
    if targets.is_empty() {
        registration
    } else {
        registration.with_resource_permission_targets(targets)
    }
}

fn agent_control_registrations(
    subagents: Option<&crate::runtime::subagent::SubagentRegistry>,
    catalog: &crate::runtime::subagent::AgentCatalog,
) -> Vec<NativeToolRegistration> {
    if catalog.is_empty() {
        return subagents
            .filter(|registry| registry.has_running_delegates())
            .map_or_else(Vec::new, |registry| {
                agents::registrations(registry, catalog)
                    .into_iter()
                    .filter(|registration| is_agent_supervision(&registration.definition.name))
                    .collect()
            });
    }
    let Some(subagents) = subagents else {
        return Vec::new();
    };
    let mut registrations = agents::registrations(subagents, catalog);
    registrations.push(subagent::registration(subagents.clone(), catalog));
    registrations
}

pub(crate) use bash::workflow_output_schema as bash_workflow_output_schema;

pub(crate) fn definitions(
    policies: NativeToolPolicies,
    admitted_agents: &crate::runtime::subagent::AgentCatalog,
) -> Vec<(
    rustx_transcript::tools::types::ToolDefinition,
    rustx_transcript::tools::deadline::ForegroundPolicy,
)> {
    let mut definitions = vec![
        ask_user::definition(),
        read::definition(policies.read),
        present::definition(),
        write::definition(policies.write),
        edit::definition(policies.edit),
        find::definition(policies.find),
        ls::definition(policies.ls),
        grep::definition(policies.grep),
        bash::definition(policies.bash),
        conversation_read::definition(ToolInvocationPolicy::new(
            rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
        )),
        conversation_search::definition(ToolInvocationPolicy::new(
            rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
        )),
    ];
    definitions.extend(jobs::definitions());
    definitions.extend(schedule::definitions());
    if !admitted_agents.is_empty() {
        definitions.extend(agents::definitions());
        definitions.push(subagent::definition(admitted_agents));
    }
    definitions
        .into_iter()
        .map(|definition| (definition, NativeToolRegistration::ordinary_foreground()))
        .collect()
}

// The trusted fixture executor is a root-side Bash construction that hands
// the supervisor package's diagnostics contract to the real tool path; it is
// a documented-hidden test capability, never tool-plane API.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub use bash::fixture_executor;

use crate::runtime::workflow::{WorkflowCatalog, WorkflowRuntime};
use crate::tools::background::ConversationBackgroundRegistry;
use crate::tools::executor::{ToolRegistry, ToolRegistryError};
use rustx_transcript::tools::types::ToolInvocationPolicy;

/// The conversation-owned resources native tools need beyond their
/// execution context.
#[derive(Clone)]
pub struct NativeToolResources {
    /// The conversation background registry used by Job controls.
    pub background: ConversationBackgroundRegistry,
    /// The conversation subagent registry used by the Agent control group
    /// (Issue #60). It is common infrastructure owned independently of model
    /// exposure: Workflow Agent nodes and typed Agent controls use it too.
    pub subagents: Option<crate::runtime::subagent::SubagentRegistry>,
    /// Routing entries for eligible parents. Controls also require a live registry.
    pub subagent_catalog: crate::runtime::subagent::AgentCatalog,
}

/// Execution policies for file, search and Bash tools. Domain controls have fixed policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeToolPolicies {
    /// The policy of the native Read tool.
    pub read: ToolInvocationPolicy,
    /// The policy of the native Write tool.
    pub write: ToolInvocationPolicy,
    /// The policy of the native Edit tool.
    pub edit: ToolInvocationPolicy,
    /// The policy of the native Find tool.
    pub find: ToolInvocationPolicy,
    /// The policy of the native Ls tool.
    pub ls: ToolInvocationPolicy,
    /// The policy of the native Grep tool.
    pub grep: ToolInvocationPolicy,
    /// The policy of the native Bash tool.
    pub bash: ToolInvocationPolicy,
}

impl Default for NativeToolPolicies {
    fn default() -> Self {
        use rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly;
        Self {
            read: ToolInvocationPolicy::new(ForegroundOnly),
            write: ToolInvocationPolicy::new(ForegroundOnly),
            edit: ToolInvocationPolicy::new(ForegroundOnly),
            find: ToolInvocationPolicy::new(ForegroundOnly),
            ls: ToolInvocationPolicy::new(ForegroundOnly),
            grep: ToolInvocationPolicy::new(ForegroundOnly),
            bash: ToolInvocationPolicy::new(ForegroundOnly),
        }
    }
}

impl NativeToolPolicies {
    /// Applies one policy to every ordinary native tool.
    #[must_use]
    pub const fn uniform(policy: ToolInvocationPolicy) -> Self {
        Self {
            read: policy,
            write: policy,
            edit: policy,
            find: policy,
            ls: policy,
            grep: policy,
            bash: policy,
        }
    }
}

/// Registers every native tool with the registry under its configured
/// per-tool policy.
///
/// Job and Agent controls always run in the foreground.
///
/// # Errors
///
/// Returns the specific [`ToolRegistryError`] of the first registration
/// violation; fixed domain control policies are enforced by
/// the registry itself.
pub fn register_native_tools(
    registry: &mut ToolRegistry,
    resources: NativeToolResources,
    policies: NativeToolPolicies,
) -> Result<(), ToolRegistryError> {
    for registration in native_tool_registrations(resources, policies) {
        registry.register_registration(registration.into_tool_registration())?;
    }
    Ok(())
}

pub(crate) fn register_workflow_tools(
    registry: &mut ToolRegistry,
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Result<(), ToolRegistryError> {
    register_workflow_registrations(registry, workflow::registrations(runtime, catalog))
}

pub(crate) fn register_workflow_sources(
    registry: &mut ToolRegistry,
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Result<(), ToolRegistryError> {
    register_workflow_registrations(registry, workflow::source_registrations(runtime, catalog))
}

fn register_workflow_registrations(
    registry: &mut ToolRegistry,
    registrations: Vec<NativeToolRegistration>,
) -> Result<(), ToolRegistryError> {
    for registration in registrations {
        registry.register_registration(registration.into_tool_registration())?;
    }
    Ok(())
}

pub(crate) fn native_tool_registrations(
    resources: NativeToolResources,
    policies: NativeToolPolicies,
) -> Vec<NativeToolRegistration> {
    let NativeToolResources {
        background,
        subagents,
        subagent_catalog,
    } = resources;
    let mut registrations = vec![
        ask_user::registration(),
        read::registration(policies.read),
        present::registration(),
        write::registration(policies.write),
        edit::registration(policies.edit),
        find::registration(policies.find),
        ls::registration(policies.ls),
        grep::registration(policies.grep),
        bash::registration(policies.bash),
        conversation_read::registration(ToolInvocationPolicy::new(
            rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
        )),
        conversation_search::registration(ToolInvocationPolicy::new(
            rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
        )),
    ];
    registrations.extend(jobs::registrations(&background));
    registrations.extend(schedule::registrations());
    registrations.extend(agent_control_registrations(
        subagents.as_ref(),
        &subagent_catalog,
    ));
    registrations
}

fn subagent_child_registration(
    name: &str,
    policy: ToolInvocationPolicy,
) -> Option<NativeToolRegistration> {
    Some(match name {
        "read" => read::registration(policy),
        "present" => present::registration(),
        "write" => write::registration(policy),
        "edit" => edit::registration(policy),
        "find" => find::registration(policy),
        "ls" => ls::registration(policy),
        "grep" => grep::registration(policy),
        "bash" => bash::registration(policy),
        "ask_user_question" => ask_user::registration(),
        _ => return None,
    })
}

pub(crate) fn todo_tool_registration() -> crate::tools::executor::ToolRegistration {
    let NativeToolRegistration {
        definition,
        executor,
        normalizer,
        foreground: rustx_transcript::tools::deadline::ForegroundPolicy::Leaf,
        ..
    } = todo::registration()
    else {
        unreachable!("the todo Tool registration is a foreground leaf")
    };
    let mut registration = crate::tools::executor::ToolRegistration::plain(definition, executor);
    registration.normalizer = normalizer;
    registration
}

pub(crate) const TODO_TOOL_NAME: &str = todo::NAME;

/// The canonical [`ToolDefinition`] the Todo extension publishes (Issue #259).
///
/// The identity half of `todo_tool_registration`, without its executor.
/// It is the value the `SessionDriver` construction invariant compares a
/// published capability generation against, and the one a test asserts an
/// active registry carries — so neither has to restate a Tool id, a name, or a
/// schema of its own. A same-named Tool from another origin is a different
/// definition and does not match.
///
/// [`ToolDefinition`]: rustx_transcript::tools::types::ToolDefinition
#[must_use]
pub fn todo_tool_definition() -> rustx_transcript::tools::types::ToolDefinition {
    todo::definition()
}

#[cfg(test)]
#[must_use]
pub(crate) fn subagent_child_definition(
    name: &str,
    policy: ToolInvocationPolicy,
) -> Option<rustx_transcript::tools::types::ToolDefinition> {
    subagent_child_registration(name, policy).map(|registration| registration.definition)
}

/// Register the exact [`ToolDefinition`]s admitted for the child. A different
/// implementation, schema or execution policy invalidates the frozen grant.
///
/// # Errors
///
/// Returns [`ToolRegistryError::InvalidIdentity`] when the frozen set names
/// a capability the child plane does not implement or when the child cannot
/// faithfully materialize a frozen definition, and the specific
/// [`ToolRegistryError`] of the first registration violation otherwise.
///
/// [`ToolDefinition`]: rustx_transcript::tools::types::ToolDefinition
pub fn register_subagent_child_tools(
    registry: &mut ToolRegistry,
    frozen: &[rustx_transcript::tools::types::ToolDefinition],
    terminal: rustx_transcript::tools::types::TerminalPolicy,
) -> Result<(), ToolRegistryError> {
    for definition in frozen {
        let policy = ToolInvocationPolicy::new(definition.execution_policy);
        let Some(registration) = subagent_child_registration(&definition.name, policy) else {
            return Err(ToolRegistryError::InvalidIdentity(format!(
                "the subagent child plane does not implement the built-in capability {:?}",
                definition.name
            )));
        };
        let NativeToolRegistration {
            definition: mut reconstructed,
            executor,
            normalizer,
            ..
        } = registration;
        if definition.name == BASH_TOOL_NAME
            && terminal == rustx_transcript::tools::types::TerminalPolicy::Off
        {
            return Err(ToolRegistryError::InvalidIdentity(
                "Bash is disabled for this Agent".into(),
            ));
        }
        project_bash_definition(&mut reconstructed, terminal, false);
        if reconstructed != *definition {
            return Err(ToolRegistryError::InvalidIdentity(format!(
                "the subagent child plane cannot faithfully materialize the frozen \
                 definition of {:?}: this build implements {reconstructed:?}",
                definition.name
            )));
        }
        registry.register_with_execution_metadata(
            definition.clone(),
            executor,
            normalizer,
            rustx_transcript::tools::deadline::ForegroundPolicy::Leaf,
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_bash_registration() -> crate::tools::executor::ToolRegistration {
    let native = bash::registration(ToolInvocationPolicy::default());
    let mut registration =
        crate::tools::executor::ToolRegistration::plain(native.definition, native.executor);
    registration.normalizer = native.normalizer;
    registration
}

#[cfg(test)]
pub(crate) fn test_ask_user_registration() -> crate::tools::executor::ToolRegistration {
    let native = ask_user::registration();
    let mut registration =
        crate::tools::executor::ToolRegistration::plain(native.definition, native.executor);
    registration.normalizer = native.normalizer;
    registration
}

#[cfg(test)]
mod tests {
    use super::{
        ask_user, freeze_named_agent_permissions, register_subagent_child_tools,
        subagent_child_definition,
    };
    use crate::tools::executor::ToolRegistry;
    use rustx_transcript::tools::types::{
        ToolDefinition, ToolExecutionPolicy, ToolInvocationPolicy,
    };
    use {
        crate::runtime::subagent::catalog::{AgentCatalog, NamedAgentDefinition},
        rustx_events::runtime::subagent::SubagentName,
    };
    use {
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
        rustx_declarations::runtime::permission::resource::{
            ResourcePermissionSet, ResourcePermissionValue,
            effective_invocation_resource_permission,
        },
    };

    fn frozen(names: &[&str], policy: ToolInvocationPolicy) -> Vec<ToolDefinition> {
        names
            .iter()
            .map(|name| {
                subagent_child_definition(name, policy)
                    .unwrap_or_else(|| panic!("{name} is a child-plane capability"))
            })
            .collect()
    }

    fn named_agent(name: &str, permissions: Option<ResourcePermissionSet>) -> NamedAgentDefinition {
        NamedAgentDefinition::new(
            SubagentName::parse(name).expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: format!("{name} agent"),
                instructions: "instructions".into(),
                model: None,
                tools: rustx_declarations::capabilities::selection::ToolSelectionDocument::default(
                ),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                hooks: std::collections::BTreeMap::new(),
                inherit_project_instructions: true,
                permissions,
                extensions: crate::extensions::NativeAgentExtensions::none(),
            },
            std::path::PathBuf::from(format!("/w/{name}.md")),
        )
        .expect("definition")
    }

    #[test]
    fn fixed_tool_contracts_match_the_model_catalog() {
        let catalog = AgentCatalog::new([named_agent("reader", None)]).unwrap();
        let tools = super::definitions(super::NativeToolPolicies::default(), &catalog)
            .into_iter()
            .map(|(definition, _)| definition)
            .chain(
                super::goal_tool_registrations()
                    .into_iter()
                    .map(|registration| registration.definition),
            )
            .chain(crate::tools::mcp::test_resource_contracts())
            .chain([
                super::todo_tool_definition(),
                crate::tools::code_mode::registration().definition,
                crate::tools::code_mode::search_registration().definition,
            ]);
        let mut schemas = std::collections::BTreeMap::new();
        for tool in tools {
            if !crate::tools::code_mode::is_wrapper(&tool)
                && tool.id.as_str() != crate::tools::code_mode::SEARCH_ID
            {
                let output = tool.output_schema.as_deref().unwrap_or_else(|| {
                    panic!("{} is missing its programmatic output schema", tool.name)
                });
                rustx_tool_schema::schema::build_validator(output)
                    .unwrap_or_else(|error| panic!("{} output schema: {error}", tool.name));
            }
            let model = rustx_tool_schema::schema::compile_model_definition(&tool).unwrap();
            assert!(
                rustx_tool_schema::schema::validate_business_arguments(
                    &tool.input_schema,
                    &serde_json::json!({ "arguments": {} })
                )
                .is_err(),
                "{} accepted the obsolete envelope",
                tool.name
            );
            assert!(schemas.insert(tool.name, model.input_schema).is_none());
        }
        assert_eq!(schemas.len(), 32);
        let actual = serde_json::to_string_pretty(&schemas).unwrap() + "\n";
        assert_eq!(
            actual,
            include_str!("../../../tests/fixtures/tool-schemas.json")
        );
    }

    #[test]
    fn freeze_named_agent_permissions_keeps_sole_override_as_target() {
        let allow = ResourcePermissionSet {
            plan: ResourcePermissionValue::Allow,
            automatic: ResourcePermissionValue::Allow,
            full_access: ResourcePermissionValue::Allow,
        };
        let catalog =
            AgentCatalog::new([named_agent("alpha", Some(allow)), named_agent("beta", None)])
                .expect("catalog");
        let frozen = freeze_named_agent_permissions(ask_user::registration(), &catalog);
        assert!(
            frozen.resource_permissions.is_none(),
            "a single authored override must not promote to whole-tool permissions"
        );
        assert_eq!(
            frozen.resource_permission_targets.get("alpha"),
            Some(&allow)
        );
        assert!(!frozen.resource_permission_targets.contains_key("beta"));
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({"profile": "beta"}),
                ExecutionPermissionMode::FullAccess,
            ),
            ResourcePermissionValue::Default,
            "omitted agent B must not inherit A's Allow"
        );
    }

    #[test]
    fn send_message_permission_lookup_uses_named_profile_not_aggregate() {
        let allow = ResourcePermissionSet {
            plan: ResourcePermissionValue::Allow,
            automatic: ResourcePermissionValue::Allow,
            full_access: ResourcePermissionValue::Allow,
        };
        let deny = ResourcePermissionSet {
            plan: ResourcePermissionValue::Deny,
            automatic: ResourcePermissionValue::Deny,
            full_access: ResourcePermissionValue::Deny,
        };
        let catalog = AgentCatalog::new([
            named_agent("alpha", Some(allow)),
            named_agent("beta", Some(deny)),
        ])
        .expect("catalog");
        let frozen = freeze_named_agent_permissions(ask_user::registration(), &catalog);
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({"profile": "alpha", "agent_id": "agent_01900000-0000-7000-8000-0000000000aa"}),
                ExecutionPermissionMode::Automatic,
            ),
            ResourcePermissionValue::Allow,
            "send_message to A must not be blocked by B's Deny"
        );
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({}),
                ExecutionPermissionMode::Automatic,
            ),
            ResourcePermissionValue::Deny,
            "aggregate without a named profile stays the strictest target"
        );
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({"agent_id": "agent_01900000-0000-7000-8000-0000000000aa"}),
                ExecutionPermissionMode::Automatic,
            ),
            ResourcePermissionValue::Deny,
            "raw agent_id must not select a profile-keyed target"
        );
    }

    #[test]
    fn the_child_registry_is_exactly_the_resolved_selection() {
        let mut registry = ToolRegistry::new();
        register_subagent_child_tools(
            &mut registry,
            &frozen(&["read", "find", "grep"], ToolInvocationPolicy::default()),
            rustx_transcript::tools::types::TerminalPolicy::Off,
        )
        .expect("selected tools register");
        assert_eq!(registry.names(), vec!["read", "find", "grep"]);
        assert_eq!(registry.len(), 3);

        assert!(
            registry
                .definitions()
                .iter()
                .all(|definition| definition.origin
                    == rustx_transcript::tools::types::ToolOrigin::Builtin)
        );

        let mut narrower = ToolRegistry::new();
        register_subagent_child_tools(
            &mut narrower,
            &frozen(&["grep"], ToolInvocationPolicy::default()),
            rustx_transcript::tools::types::TerminalPolicy::Off,
        )
        .expect("a narrower selection registers");
        assert_eq!(narrower.names(), vec!["grep"]);
    }

    #[test]
    fn child_unsafe_capabilities_are_structurally_absent() {
        for name in [
            "agent__spawn",
            "agent__send",
            "agent__answer",
            "agent__stop",
            "agent__list",
        ] {
            assert!(
                subagent_child_definition(name, ToolInvocationPolicy::default()).is_none(),
                "{name} has no child-plane implementation at all"
            );
            let mut registry = ToolRegistry::new();
            let definition = ToolDefinition {
                name: name.to_owned(),
                ..subagent_child_definition("read", ToolInvocationPolicy::default())
                    .expect("read exists")
            };
            assert!(
                register_subagent_child_tools(
                    &mut registry,
                    &[definition],
                    rustx_transcript::tools::types::TerminalPolicy::Off
                )
                .is_err(),
                "{name} must not be registrable in a subagent child"
            );
        }
        assert!(
            subagent_child_definition("ask_user_question", ToolInvocationPolicy::default())
                .is_some()
        );
        let mut route_only_registry = ToolRegistry::new();
        register_subagent_child_tools(
            &mut route_only_registry,
            &[],
            rustx_transcript::tools::types::TerminalPolicy::Off,
        )
        .expect("an empty frozen capability selection is valid");
        assert!(
            !route_only_registry.names().contains(&"ask_user_question"),
            "the interaction route does not grant ask_user_question implicitly"
        );
        let mut registry = ToolRegistry::new();
        register_subagent_child_tools(
            &mut registry,
            &frozen(&["ask_user_question"], ToolInvocationPolicy::default()),
            rustx_transcript::tools::types::TerminalPolicy::Off,
        )
        .expect("explicit ask_user_question selection is registrable in a child");
        assert_eq!(registry.names(), vec!["ask_user_question"]);
    }

    #[test]
    fn a_non_default_frozen_policy_survives_child_registration_exactly() {
        let policy = ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly);
        let frozen_definitions = frozen(&["grep"], policy);
        let frozen_grep = &frozen_definitions[0];
        assert_ne!(
            *frozen_grep,
            subagent_child_definition("grep", ToolInvocationPolicy::default())
                .expect("grep exists"),
            "the fixture must actually differ from the default-policy definition"
        );

        let mut registry = ToolRegistry::new();
        register_subagent_child_tools(
            &mut registry,
            &frozen_definitions,
            rustx_transcript::tools::types::TerminalPolicy::Off,
        )
        .expect("the frozen definition registers");
        let registered = registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == "grep")
            .expect("grep is registered")
            .clone();
        assert_eq!(
            registered, *frozen_grep,
            "the child registry holds the whole frozen definition, not just its name"
        );
        assert_eq!(
            registered.execution_policy,
            ToolExecutionPolicy::BackgroundOnly
        );
    }

    #[test]
    fn an_unmaterializable_frozen_definition_fails_closed() {
        let mut tampered = subagent_child_definition("read", ToolInvocationPolicy::default())
            .expect("read exists");
        tampered.description = "a description this build does not own".to_owned();
        let mut registry = ToolRegistry::new();
        let error = register_subagent_child_tools(
            &mut registry,
            &[tampered],
            rustx_transcript::tools::types::TerminalPolicy::Off,
        )
        .expect_err("an unfaithful materialization is refused");
        assert!(
            format!("{error:?}").contains("faithfully materialize"),
            "the refusal names the contract it defends: {error:?}"
        );
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn a_fixed_policy_tool_refuses_a_conflicting_frozen_policy() {
        let mut conflicting =
            subagent_child_definition("ask_user_question", ToolInvocationPolicy::default())
                .expect("ask_user_question exists");
        conflicting.execution_policy = ToolExecutionPolicy::BackgroundOnly;
        let mut registry = ToolRegistry::new();
        assert!(
            register_subagent_child_tools(
                &mut registry,
                &[conflicting],
                rustx_transcript::tools::types::TerminalPolicy::Off
            )
            .is_err(),
            "a fixed policy is never silently overwritten by a frozen one"
        );
    }

    #[test]
    fn ext259_todo_is_not_an_ordinary_child_capability() {
        assert!(
            subagent_child_definition("todo_write", ToolInvocationPolicy::default()).is_none(),
            "todo has no ordinary child-plane implementation at all"
        );
        let definition = ToolDefinition {
            name: "todo_write".to_owned(),
            ..subagent_child_definition("read", ToolInvocationPolicy::default())
                .expect("read exists")
        };
        let mut registry = ToolRegistry::new();
        assert!(
            register_subagent_child_tools(
                &mut registry,
                &[definition],
                rustx_transcript::tools::types::TerminalPolicy::Off
            )
            .is_err(),
            "a frozen ordinary selection naming todo is refused"
        );
        assert_eq!(registry.len(), 0);

        let list = crate::tools::todo::ConversationTodoList::new(
            crate::runtime::identity::ConversationId::new(
                "conv_76a81bf7-d858-7c44-81f8-d4f3684a63ef",
            ),
        );
        let mut composed = ToolRegistry::new();
        crate::extensions::ExtensionToolPlane::of_materialized_owners(Some(&list), None)
            .register_into(&mut composed)
            .expect("the materialized extension registers its Tool");
        assert_eq!(composed.names(), vec![super::TODO_TOOL_NAME]);
        let mut absent = ToolRegistry::new();
        crate::extensions::ExtensionToolPlane::of_materialized_owners(None, None)
            .register_into(&mut absent)
            .expect("an unmaterialized extension registers nothing");
        assert_eq!(absent.len(), 0);
    }
}
