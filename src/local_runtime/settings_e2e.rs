use super::configuration::settings::{ConfigMutation, SettingsError, SourceMutation};
use super::launch::{HostEnvironment, LaunchRequest};
use std::collections::BTreeMap;

fn fixture() -> (tempfile::TempDir, HostEnvironment, LaunchRequest) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let home = root.path().join("home");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(home.join("rustx")).unwrap();
    std::fs::write(
        home.join("rustx/rustx.toml"),
        r#"
[providers.local]
protocol = "openai_responses"
base_url = "http://127.0.0.1:9/v1"
api_key = "SECRET_SENTINEL"
[models.a]
provider = "local"
id = "wire-a"
context_window = 128000
max_output_tokens = 8192
[models.a.capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[agent.model]
model = "a"
"#,
    )
    .unwrap();
    let request = LaunchRequest {
        workspace: Some(workspace.clone()),
        ..LaunchRequest::default()
    };
    let host = HostEnvironment::from_paths(workspace, home).unwrap();
    (root, host, request)
}

#[test]
fn root_identity_and_description_are_independent_cas_units() {
    let (_root, host, request) = fixture();
    let (manager, input) = request.session_input(&host).unwrap();
    let source = manager
        .read_source_settings(&rustx_target(&input.cwd))
        .unwrap();
    let identity = SourceMutation::Config {
        mutation: ConfigMutation::AgentIdentity {
            authored: Some(crate::runtime::identity::AgentId::new("reviewer")),
        },
    };
    let saved = manager
        .write_source_settings(
            &rustx_target(&input.cwd),
            &source.workspace.as_ref().unwrap().revision,
            identity.clone(),
        )
        .unwrap();
    let saved_projection = manager
        .read_source_settings(&rustx_target(&input.cwd))
        .unwrap();
    assert_eq!(saved, saved_projection.workspace.as_ref().unwrap().revision);
    let saved = saved_projection;
    assert_ne!(
        saved.workspace.as_ref().unwrap().revision,
        source.workspace.as_ref().unwrap().revision
    );
    assert!(matches!(
        manager.write_source_settings(
            &rustx_target(&input.cwd),
            &source.workspace.as_ref().unwrap().revision,
            identity
        ),
        Err(SettingsError::Conflict { .. })
    ));
    let saved = manager
        .write_source_settings(
            &rustx_target(&input.cwd),
            &saved.workspace.as_ref().unwrap().revision,
            SourceMutation::Config {
                mutation: ConfigMutation::Description {
                    authored: Some("Review changes".into()),
                },
            },
        )
        .unwrap();
    let saved_projection = manager
        .read_source_settings(&rustx_target(&input.cwd))
        .unwrap();
    assert_eq!(saved, saved_projection.workspace.as_ref().unwrap().revision);
    let saved = saved_projection;
    let document = saved.workspace.as_ref().unwrap().authored.clone().unwrap();
    assert_eq!(document.agent_id.unwrap().as_str(), "reviewer");
    assert_eq!(
        document.agent.unwrap().description.as_deref(),
        Some("Review changes")
    );
    let removed = manager
        .write_source_settings(
            &rustx_target(&input.cwd),
            &saved.workspace.as_ref().unwrap().revision,
            SourceMutation::Config {
                mutation: ConfigMutation::Description { authored: None },
            },
        )
        .unwrap();
    let removed_projection = manager
        .read_source_settings(&rustx_target(&input.cwd))
        .unwrap();
    assert_eq!(
        removed,
        removed_projection.workspace.as_ref().unwrap().revision
    );
    let document = removed_projection.workspace.unwrap().authored.unwrap();
    assert_eq!(document.agent_id.unwrap().as_str(), "reviewer");
    assert!(document.agent.is_none());
}

#[test]
fn t08_capture_rejects_external_change_between_layers_and_resource_manifest() {
    let (_root, host, request) = fixture();
    let (manager, input) = request.session_input(&host).unwrap();
    let source = manager
        .read_source_settings(&rustx_target(&input.cwd))
        .unwrap();
    let path = source.user.path;
    let before = std::fs::read_to_string(&path).unwrap();
    let result = manager.capture_application_at_boundary(&input, None, || {
        std::fs::write(
            &path,
            format!("{before}\n[environment]\nCAPTURE_REVISION='new'\n"),
        )
        .unwrap();
    });
    assert!(matches!(result, Err(diagnostic) if diagnostic.contains("changed during capture")));
    let captured = manager.capture_application(&input, None).unwrap();
    assert!(captured.context.is_ok(), "a stable rescan succeeds");
}

fn rustx_target(
    directory: &std::path::Path,
) -> crate::local_runtime::configuration::settings::SourceTarget {
    crate::local_runtime::configuration::settings::SourceTarget::Workspace {
        directory: directory.to_path_buf(),
    }
}

#[test]
fn s1_environment_literals_never_leave_native_authority() {
    const SENTINEL: &str = "S1-SECRET-SENTINEL";
    let (_root, host, request) = fixture();
    let (manager, input) = request.session_input(&host).unwrap();
    let user = crate::local_runtime::configuration::settings::SourceTarget::User;
    let before = manager.read_source_settings(&user).unwrap();
    let saved = manager
        .write_source_settings(
            &user,
            &before.user.revision,
            SourceMutation::Config {
                mutation: ConfigMutation::Environment {
                    name: "SECRET_ENV".into(),
                    authored: Some(SENTINEL.into()),
                },
            },
        )
        .unwrap();
    let saved_projection = manager.read_source_settings(&user).unwrap();
    assert_eq!(saved, saved_projection.user.revision);
    let saved = saved_projection;
    let document = std::fs::read_to_string(&saved.user.path).unwrap();
    assert!(
        document.contains(SENTINEL),
        "native authoring keeps the value"
    );

    for projection in [
        saved.clone(),
        manager.read_source_settings(&user).unwrap(),
        manager
            .read_source_settings(&rustx_target(&input.cwd))
            .unwrap(),
    ] {
        let wire = serde_json::to_string(&projection).unwrap();
        assert!(
            !wire.contains(SENTINEL),
            "environment literal reached the wire: {wire}"
        );
        assert!(
            !wire.contains("SECRET_SENTINEL"),
            "Provider literal credential reached the wire: {wire}"
        );
        assert!(
            wire.contains("SECRET_ENV"),
            "the environment identity must stay discoverable: {wire}"
        );
        assert_eq!(
            projection.user.authored.as_ref().unwrap().environment,
            Some(vec!["SECRET_ENV".to_string()]),
            "the authoring scope projects the identity it owns, never its value"
        );
        assert_eq!(
            projection.resolved.as_ref().unwrap().environment,
            Some(vec!["SECRET_ENV".to_string()]),
            "native resolution projects the effective identity, never its value"
        );
    }
}

#[test]
fn s1_mcp_literal_environment_and_headers_stay_redacted() {
    const SENTINEL: &str = "S1-MCP-SENTINEL";
    let (_root, host, request) = fixture();
    let (manager, _input) = request.session_input(&host).unwrap();
    let user = crate::local_runtime::configuration::settings::SourceTarget::User;
    let before = manager.read_source_settings(&user).unwrap();
    let definition = super::authoring::McpAuthoring {
        inherit: false,
        selection: None,
        resources: false,
        paused: false,
        auth: None,
        description: None,
        sensitive_env: None,
        sensitive_headers: None,
        transport_type: Some(super::config::McpTransportType::Stdio),
        url: None,
        headers: BTreeMap::new(),
        command: Some("server".into()),
        args: Vec::new(),
        env: BTreeMap::from([("TOKEN".to_string(), SENTINEL.to_string())]),
        cwd: None,

        permissions: None,
        tools: std::collections::BTreeMap::new(),
    };
    let rejected = manager
        .write_source_settings(
            &user,
            &before.user_mcp.revision,
            SourceMutation::Mcp {
                id: crate::runtime::identity::McpServerId::new("probe"),
                authored: Some(crate::local_runtime::configuration::settings::McpWrite {
                    definition,
                    retained_env: Vec::new(),
                    bearer_token: None,
                    retained_headers: Vec::new(),
                }),
            },
        )
        .unwrap_err();
    assert!(matches!(
        rejected,
        crate::local_runtime::configuration::settings::SettingsError::Invalid
    ));
    std::fs::create_dir_all(before.user_mcp.path.parent().unwrap()).unwrap();
    std::fs::write(
        &before.user_mcp.path,
        format!("[mcp_servers.probe]\ncommand = 'server'\nenv = {{ TOKEN = '{SENTINEL}' }}\n"),
    )
    .unwrap();
    let source = manager.read_source_settings(&user).unwrap();
    let saved = manager
        .write_source_settings(
            &user,
            &source.user_mcp.revision,
            SourceMutation::Mcp {
                id: crate::runtime::identity::McpServerId::new("probe"),
                authored: Some(crate::local_runtime::configuration::settings::McpWrite {
                    definition: serde_json::from_value(
                        serde_json::json!({"command":"updated-server","description":"Example server"}),
                    )
                    .unwrap(),
                    retained_env: vec!["TOKEN".into()],
                    bearer_token: None,
                    retained_headers: vec![],
                }),
            },
        )
        .unwrap();
    let saved_projection = manager.read_source_settings(&user).unwrap();
    assert_eq!(saved, saved_projection.user_mcp.revision);
    let saved = saved_projection;
    let wire = serde_json::to_string(&saved).unwrap();
    assert!(
        !wire.contains(SENTINEL),
        "MCP literal environment reached the wire: {wire}"
    );
    let view = &saved.user_mcp.authored.as_ref().unwrap()
        [&crate::runtime::identity::McpServerId::new("probe")];
    assert_eq!(
        view.definition.description.as_deref(),
        Some("Example server")
    );
    assert!(view.definition.env.is_empty());
    assert_eq!(view.retained_env, vec!["TOKEN".to_string()]);
}

#[test]
fn resource_diagnostics_are_attributed_by_identity_never_by_shared_file() {
    use crate::runtime::capability_inspection::{ResourceDiagnosticSubject, ResourceFamily};
    let (root, host, request) = fixture();
    let (manager, _input) = request.session_input(&host).unwrap();
    let user = crate::local_runtime::configuration::settings::SourceTarget::User;
    let resources = root.path().join("home/rustx/.agents");
    std::fs::create_dir_all(resources.join("tools/analysis")).unwrap();
    std::fs::write(
        resources.join("mcp.toml"),
        "[mcp_servers.search]\ncommand = 'server'\n[mcp_servers.broken]\ncommand = 3\n",
    )
    .unwrap();
    let inventory = manager
        .read_source_settings(&user)
        .unwrap()
        .prospective_resources
        .unwrap();
    let subjects = |family: ResourceFamily| {
        inventory
            .resource_diagnostics
            .iter()
            .filter(|diagnostic| match &diagnostic.subject {
                ResourceDiagnosticSubject::Resource { family: owner, .. }
                | ResourceDiagnosticSubject::Collection { family: owner } => *owner == family,
            })
            .map(|diagnostic| diagnostic.subject.clone())
            .collect::<Vec<_>>()
    };
    // Native publishes resolved source paths; the temporary directory may be
    // reached through a symlink (macOS `/var` → `/private/var`).
    let mcp = std::fs::canonicalize(resources.join("mcp.toml")).unwrap();
    let definition = |name: &str| {
        inventory
            .definitions
            .iter()
            .find(|entry| entry.family == ResourceFamily::Mcp && entry.name == name)
            .unwrap()
    };
    assert_eq!(definition("search").location.path, mcp);
    assert_eq!(definition("broken").location.path, mcp);
    assert!(definition("search").valid);
    assert!(!definition("broken").valid);
    assert_eq!(
        subjects(ResourceFamily::Mcp),
        [ResourceDiagnosticSubject::Resource {
            family: ResourceFamily::Mcp,
            name: "broken".into()
        }]
    );
    // A Managed Python package is one identity under its bare name, the same
    // name its definition is published under — not the `python:` source id.
    assert!(
        inventory
            .definitions
            .iter()
            .any(|entry| entry.family == ResourceFamily::ManagedPython && entry.name == "analysis")
    );
    assert_eq!(
        subjects(ResourceFamily::ManagedPython),
        [ResourceDiagnosticSubject::Resource {
            family: ResourceFamily::ManagedPython,
            name: "analysis".into()
        }]
    );

    std::fs::write(&mcp, "invalid = [").unwrap();
    let inventory = manager
        .read_source_settings(&user)
        .unwrap()
        .prospective_resources
        .unwrap();
    let mcp_diagnostics: Vec<_> = inventory
        .resource_diagnostics
        .iter()
        .filter(|diagnostic| {
            matches!(
                diagnostic.subject,
                ResourceDiagnosticSubject::Resource {
                    family: ResourceFamily::Mcp,
                    ..
                } | ResourceDiagnosticSubject::Collection {
                    family: ResourceFamily::Mcp
                }
            )
        })
        .collect();
    assert_eq!(mcp_diagnostics.len(), 1);
    assert_eq!(
        mcp_diagnostics[0].subject,
        ResourceDiagnosticSubject::Collection {
            family: ResourceFamily::Mcp
        }
    );
    assert_eq!(mcp_diagnostics[0].file.as_deref(), Some(mcp.as_path()));
}

#[cfg(target_os = "linux")]
#[test]
fn application_capture_preserves_non_unicode_source_identity() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let (_root, host, mut request) = fixture();
    let source = host.config_directory.join("rustx.toml");
    let exact = host
        .config_directory
        .join(OsString::from_vec(b"settings-\xff.toml".to_vec()));
    std::fs::rename(source, &exact).unwrap();
    request.config = Some(exact);
    let (manager, input) = request.session_input(&host).unwrap();
    let captured = manager.capture_application(&input, None).unwrap();
    assert!(captured.context.is_ok());
    assert_eq!(
        captured.revision,
        manager.capture_application(&input, None).unwrap().revision
    );
}

#[test]
fn t13_source_receipt_preserves_its_commit_revision_after_a_later_writer() {
    let (_root, host, request) = fixture();
    let (manager, input) = request.session_input(&host).unwrap();
    let target = rustx_target(&input.cwd);
    let before = manager.read_source_settings(&target).unwrap();
    let later_writer = manager.clone();
    let later_target = target.clone();
    let later_receipt = std::sync::Arc::new(std::sync::Mutex::new(None));
    let captured_receipt = std::sync::Arc::clone(&later_receipt);
    // The native file publication and fsync have completed and released their
    // lock. A second writer commits before the first receipt is constructed.
    manager.test_hooks.insert("after_source_commit", move || {
        let committed = later_writer.read_source_settings(&later_target).unwrap();
        let revision = later_writer
            .write_source_settings(
                &later_target,
                &committed.workspace.unwrap().revision,
                SourceMutation::Config {
                    mutation: ConfigMutation::Description {
                        authored: Some("second".into()),
                    },
                },
            )
            .unwrap();
        *captured_receipt.lock().unwrap() = Some(revision);
    });
    let receipt = manager
        .write_source_settings(
            &target,
            &before.workspace.unwrap().revision,
            SourceMutation::Config {
                mutation: ConfigMutation::Description {
                    authored: Some("first".into()),
                },
            },
        )
        .unwrap();
    let latest = manager
        .read_source_settings(&target)
        .unwrap()
        .workspace
        .unwrap();
    assert_ne!(receipt, latest.revision);
    assert_eq!(
        later_receipt.lock().unwrap().as_ref().unwrap(),
        &latest.revision
    );
    assert_eq!(
        latest
            .authored
            .unwrap()
            .agent
            .unwrap()
            .description
            .as_deref(),
        Some("second")
    );
}

#[test]
fn mcp_stored_bearer_is_write_only_bound_to_destination_and_retired_on_replacement() {
    use super::configuration::settings::{McpWrite, SourceTarget};
    use crate::mcp_oauth::Grant;
    use serde_json::json;
    let (root, host, request) = fixture();
    let (manager, _input) = request.session_input(&host).unwrap();
    let target = SourceTarget::User;
    let id = crate::runtime::identity::McpServerId::new("docs");
    let url = "https://example.org/mcp";
    let home = root.path().join("home");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let write = |edit: Option<McpWrite>| {
        let view = manager.read_source_settings(&target).unwrap();
        manager.write_source_settings(
            &target,
            &view.user_mcp.revision,
            SourceMutation::Mcp {
                id: id.clone(),
                authored: edit,
            },
        )
    };
    let mut previous: Option<Grant> = None;
    for secret in ["test-secret-one", "test-secret-two"] {
        let grant = uuid::Uuid::new_v4().to_string();
        let edit: McpWrite = serde_json::from_value(json!({
            "definition":{"type":"http","url":url,"auth":{"kind":"stored_bearer","grant":grant}},
            "bearer_token":secret
        }))
        .unwrap();
        assert!(!format!("{edit:?}").contains(secret));
        write(Some(edit)).unwrap();
        let view = manager.read_source_settings(&target).unwrap();
        assert!(!serde_json::to_string(&view).unwrap().contains(secret));
        assert!(
            !std::fs::read_to_string(view.user_mcp.path)
                .unwrap()
                .contains(secret)
        );
        let mut retained: McpWrite = serde_json::from_value(
            serde_json::to_value(&view.user_mcp.authored.unwrap()[&id]).unwrap(),
        )
        .unwrap();
        retained.definition.description = Some("Updated description".into());
        write(Some(retained.clone())).unwrap();
        retained.definition.url = Some("https://other.example.org/mcp".into());
        assert!(write(Some(retained)).is_err());
        let account = Grant::new(&home, id.as_str(), url, &grant, None)
            .unwrap()
            .stored_bearer();
        assert_eq!(rt.block_on(account.token()).unwrap(), secret);
        if let Some(old) = previous.replace(account) {
            assert!(rt.block_on(old.token()).is_err());
        }
    }
    write(None).unwrap();
    assert!(rt.block_on(previous.unwrap().token()).is_err());
}
