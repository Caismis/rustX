#[test]
fn target_specific_policy() {
    use crate::runtime::permission::{
        ExecutionPermissionMode, ResourcePermissionSet, ResourcePermissionValue,
        effective_invocation_resource_permission,
    };
    use crate::runtime::subagent::catalog::{AgentCatalog, NamedAgentDefinition, SubagentName};

    let deny = ResourcePermissionSet {
        plan: ResourcePermissionValue::Deny,
        automatic: ResourcePermissionValue::Deny,
        full_access: ResourcePermissionValue::Deny,
    };
    let mut decisions = Vec::new();
    for restricted in ["reader", "writer"] {
        let names = ["reader", "writer"];
        let catalog = AgentCatalog::new(names.map(|name| {
            NamedAgentDefinition::new(
                SubagentName::parse(name).unwrap(),
                witness_profile((name == restricted).then_some(deny)),
                format!("/w/{name}.md").into(),
            )
            .unwrap()
        }))
        .unwrap();
        let registration = freeze_named_agent_permissions(ask_user::registration(), &catalog);
        for name in names {
            let policy = effective_invocation_resource_permission(
                registration.resource_permissions,
                &registration.resource_permission_targets,
                &serde_json::json!({(WITNESS_TARGET): name}),
                ExecutionPermissionMode::Plan,
            );
            eprintln!("TARGET restricted={restricted} requested={name} decision={policy:?}");
            if name == restricted {
                assert_eq!(policy, ResourcePermissionValue::Deny);
            } else {
                decisions.push(policy);
            }
        }
    }
    assert_eq!(decisions, [ResourcePermissionValue::Default; 2]);
}
