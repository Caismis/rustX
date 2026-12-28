use super::tests::MINIMAL;
use super::*;
#[test]
fn child_capabilities_follow_the_parent_ceiling() {
    use crate::local_runtime::agent_resources::{parse, selection::ResourceContext};
    let mut config = CurrentRuntimeConfig::defaults(None);
    config.agent.tools.native.clear();
    let skills = crate::skills::SkillSnapshot::new(Vec::new());
    let plugin_servers = crate::tools::mcp::McpServerBindings::new();
    let context = ResourceContext {
        config: &config,
        skills: &skills,
        plugin_servers: &plugin_servers,
    };
    for grant in ["[read]", "[edit]", "[terminal, background]", "[extensions]"] {
        let role = parse(&format!(
            "---\ndescription: Review\ncapabilities: {grant}\n---\nReview."
        ))
        .unwrap();
        assert!(context.resolve(&role, true).unwrap().tools.is_empty());
    }
}

#[test]
fn only_resource_discovery_selects_skills() {
    for field in ["skills", "disabled_skills"] {
        let root = MINIMAL.replace("[agent]", &format!("[agent]\n{field} = []"));
        assert!(CurrentRuntimeConfig::from_toml_slice(root.as_bytes()).is_err());
        assert!(
            crate::local_runtime::agent_resources::parse(&format!(
                "---\ndescription: Review\n{field}: []\n---\nReview."
            ))
            .is_err()
        );
    }
}

#[test]
fn cfg332_skill_roots_are_process_bindings_not_authored_source_policy() {
    for sources in ["[]", "['workspace']", "['user', 'workspace']"] {
        assert!(
            CurrentRuntimeConfig::from_toml_slice(
                format!("{MINIMAL}\n[skills]\nsources = {sources}").as_bytes(),
            )
            .is_err()
        );
    }
}

#[test]
fn cfg273_closed_profile_authoring_rejects_unknown_and_duplicate_tools() {
    for text in [
        "unknown = true",
        "[extensions.unknown]",
        "[tools]\nnative = ['read', 'read']",
        "[tools]\nnative = { read = 'direct', read = 'disabled' }",
        "[tools]\nnative = { codemode = 'direct' }",
        "[tools.derived]\nagents = 'direct'",
        "workflows = ['check']",
        "workflows = []",
        "[plugins.goal]\nenabled = false",
        "[plugins.scheduler]\nenabled = false",
        "agents = ['INVALID']",
        "[tools]\nnative = false",
    ] {
        assert!(
            crate::local_runtime::agent_resources::parse(text).is_err(),
            "{text}"
        );
    }
}
