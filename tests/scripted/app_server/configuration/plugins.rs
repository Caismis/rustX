use super::*;
use crate::app_server::connection::AppServerConnection;
use crate::app_server::protocol::{JsonRpcVersion, Method, Request, RequestId};
use crate::local_runtime::configuration::settings::SourceTarget;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

async fn rpc(connection: &AppServerConnection, method: &str, params: Value) -> Value {
    let call: Method = serde_json::from_value(json!({"method":method,"params":params})).unwrap();
    let response = connection
        .handle_request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(100),
            call,
        })
        .await;
    serde_json::to_value(response).unwrap()
}

async fn result(connection: &AppServerConnection, method: &str, params: Value) -> Value {
    let response = rpc(connection, method, params).await;
    assert!(response.get("error").is_none(), "{method}: {response}");
    response["result"].clone()
}

async fn connection(fixture: &Fixture) -> AppServerConnection {
    let connection = AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    connection
}

async fn register_workspace(fixture: &Fixture) {
    fixture
        .manager
        .register_workspace(
            fixture.workspaces[0].clone(),
            None,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
}

fn plugin(root: &Path, binding: &str) -> PathBuf {
    let directory = root.join(binding);
    let skill = directory.join("skills/check");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: check\ndescription: Check the fixture\n---\nFixture instructions\n",
    )
    .unwrap();
    std::fs::write(
        directory.join("plugin.json"),
        serde_json::to_vec(&json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
            "name":binding,"version":"1.0.0","description":"Fixture plugin"
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        directory.join("mcp.json"),
        serde_json::to_vec(&json!({
            "$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers":{"fixture":{"type":"stdio","command":"fixture-never-start-from-list"}}
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(directory.join("asset.txt"), b"complete package").unwrap();
    directory
}

fn user_root(fixture: &Fixture) -> PathBuf {
    fixture.workspaces[0]
        .with_file_name("home")
        .join("rustx/.agents/plugins")
}

async fn list(connection: &AppServerConnection, target: &Value) -> Value {
    result(
        connection,
        "plugin/list",
        json!({"target":target,"limit":32}),
    )
    .await["page"]
        .clone()
}

fn row<'a>(page: &'a Value, binding: &str) -> &'a Value {
    &page["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["item"]["binding"] == binding)
        .unwrap()["item"]
}

async fn write(
    connection: &AppServerConnection,
    target: &Value,
    revision: &Value,
    mutation: Value,
) -> Value {
    rpc(
        connection,
        "configuration/sourceWrite",
        json!({
            "target":target,"expected_revision":revision,"mutation":mutation
        }),
    )
    .await
}

async fn binding(
    connection: &AppServerConnection,
    target: &Value,
    key: &str,
    authored: Value,
) -> Value {
    let page = list(connection, target).await;
    let response = write(
        connection,
        target,
        &page["document_revision"],
        json!({
            "kind":"config","mutation":{"unit":"plugin_package","binding":key,"authored":authored}
        }),
    )
    .await;
    assert!(response.get("error").is_none(), "{response}");
    response
}

async fn import(
    connection: &AppServerConnection,
    target: &Value,
    key: &str,
    source: Value,
) -> Value {
    let page = list(connection, target).await;
    write(
        connection,
        target,
        &page["directory_revision"],
        json!({
            "kind":"plugin_directory","operation":{"kind":"import","binding":key,"source":source}
        }),
    )
    .await
}

fn session_target(fixture: &Fixture, index: usize) -> Value {
    json!({"kind":"session","session_id":fixture.sessions[index].id})
}

async fn edit_session(
    connection: &AppServerConnection,
    target: &Value,
    revision: &Value,
    choice: Value,
) -> Value {
    rpc(
        connection,
        "session/inputsWrite",
        json!({"session_id":target["session_id"],"expected_revision":revision,
            "plugin_edit":{"binding":"demo","value":choice}
        }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_list_is_paged_passive_and_session_specific() {
    Box::pin(bounded(async {
        let fixture = Fixture::new().await;
        let connection = connection(&fixture).await;
        let target = json!({"kind":"user"});
        plugin(&user_root(&fixture), "alpha");
        plugin(&user_root(&fixture), "demo");
        binding(&connection, &target, "demo", json!({"enabled":true})).await;
        let first = result(
            &connection,
            "plugin/list",
            json!({"target":target,"limit":1}),
        )
        .await;
        assert_eq!(first["page"]["data"][0]["item"]["binding"], "alpha");
        let second = result(
            &connection,
            "plugin/list",
            json!({"target":target,"limit":1,"cursor":first["page"]["next_cursor"]}),
        )
        .await;
        assert_eq!(second["page"]["data"][0]["item"]["binding"], "demo");
        let mcp = result(
            &connection,
            "plugin/list",
            json!({"target":target,"limit":1,"binding":"demo","section":"mcp"}),
        )
        .await;
        let server = &mcp["page"]["data"][0]["item"];
        assert_eq!(server["runs_on"], "execution_client");
        assert_eq!(server["preparation"], "unprepared");
        let first_session = session_target(&fixture, 0);
        let before = list(&connection, &first_session).await;
        let accepted = edit_session(
            &connection,
            &first_session,
            &before["session"]["settings_revision"],
            json!({"kind":"disabled"}),
        )
        .await;
        assert!(accepted.get("error").is_none(), "{accepted}");
        assert_eq!(
            row(&list(&connection, &first_session).await, "demo")["local_override"]["kind"],
            "disabled"
        );
        assert!(
            row(
                &list(&connection, &session_target(&fixture, 1)).await,
                "demo"
            )["local_override"]
                .is_null()
        );
        plugin(&user_root(&fixture), "beta");
        let stale = rpc(
            &connection,
            "plugin/list",
            json!({"target":target,"limit":1,"cursor":first["page"]["next_cursor"]}),
        )
        .await;
        assert_eq!(stale["error"]["data"]["kind"], "source_conflict");
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_global_plugin_projects_components_without_execution_session() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let connection = connection(&fixture).await;
        let target = json!({"kind":"user"});
        let source = plugin(&user_root(&fixture).join(".incoming"), "cad");
        let imported = import(
            &connection,
            &target,
            "cad",
            json!({"kind":"server","directory":source}),
        )
        .await;
        assert!(imported.get("error").is_none(), "{imported}");
        binding(&connection, &target, "cad", json!({"enabled":true})).await;

        let package = list(&connection, &target).await;
        let reference = &row(&package, "cad")["effective_ref"];
        assert_eq!(reference["source"]["scope"], "user");
        let skills = result(
            &connection,
            "skills/list",
            json!({"target":target,"offset":0,"limit":32}),
        )
        .await;
        let skill = &skills["page"]["data"][0];
        assert_eq!(skill["catalog"]["name"], "cad:check", "{skills}");
        assert_eq!(skill["provenance"]["plugin"]["reference"], *reference);
        let instructions = result(
            &connection,
            "skills/read",
            json!({"target":target,"name":"cad:check","kind":"instructions","offset":0,"max_bytes":4096}),
        )
        .await;
        assert_eq!(instructions["content"]["skill"], *skill);
        assert!(instructions["content"]["data_base64"].is_string());

        let sources = result(
            &connection,
            "configuration/sourcesRead",
            json!({"target":target}),
        )
        .await;
        let projection = &sources["projection"];
        let resources = projection["inline"]["prospective_resources"]
            .as_object()
            .or_else(|| {
                projection["fields"]
                    .as_array()?
                    .iter()
                    .find(|field| field["name"] == "prospective_resources")?["value"]
                    .as_object()
            })
            .unwrap_or_else(|| panic!("missing prospective resources: {projection}"));
        let definitions = resources["definitions"].as_array().unwrap();
        for name in ["cad:check", "plugin:cad:fixture"] {
            let definition = definitions.iter().find(|item| item["name"] == name);
            let definition = definition.unwrap_or_else(|| panic!("missing {name}: {definitions:?}"));
            assert_eq!(definition["plugin"]["reference"], *reference);
        }
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_inactive_or_disconnected_is_unknown() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        plugin(&user_root(&fixture), "demo");
        let connection = connection(&fixture).await;
        let page = list(&connection, &session_target(&fixture, 0)).await;
        assert_eq!(row(&page, "demo")["application"]["state"], "unknown");
        assert!(row(&page, "demo")["application"]["applied_to_session"].is_null());
        assert!(page["session"]["adopted_binding_revision"].is_null());
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_session_patch_preserves_agents_workflows_and_mcp_on_cas() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let connection = connection(&fixture).await;
        let session = session_target(&fixture, 0);
        let page = list(&connection, &session).await;
        let resources = json!({
            "agents":{"reviewer":"description='Reviewer'\ninstructions='Review'\nskills=[]\n"},
            "workflows":{"review":"description: Review\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  edges: [{from: workflow_start, to: done}]\n  nodes:\n    workflow_start: {type: start}\n    done: {type: return, outputs: []}\n"},
            "mcp":{"internal":"type='http'\nurl='http://localhost:9/mcp'\n"}
        });
        let saved = result(&connection, "session/inputsWrite", json!({
            "session_id":session["session_id"],"expected_revision":page["session"]["settings_revision"],
            "session_resources":{"operation":"replace","content":resources}
        })).await;
        let revision = &saved["revision"];
        let accepted = edit_session(&connection, &session, revision, json!({"kind":"disabled"})).await;
        assert!(accepted.get("error").is_none(), "{accepted}");
        let stale = edit_session(&connection, &session, revision, Value::Null).await;
        assert_eq!(stale["error"]["data"]["kind"], "stale_settings");
        let (_, settings) = fixture.manager.sessions.read_settings(&fixture.sessions[0].id).await.unwrap();
        let actual = serde_json::to_value(settings.session_resources.unwrap()).unwrap();
        for family in ["agents", "workflows", "mcp"] {
            assert_eq!(actual[family], resources[family]);
        }
        fixture.close().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_scoped_component_edits_preserve_unrelated_selectors() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let connection = connection(&fixture).await;
        let target = json!({"kind":"user"});
        plugin(&user_root(&fixture), "demo");
        binding(&connection, &target, "demo", json!({"enabled":true})).await;
        let initial = list(&connection, &target).await;
        assert_eq!(initial["skill_selection_mode"], "absent");
        let skill_edit = |selected| json!({
            "kind":"config","mutation":{"unit":"plugin_skill_selected","name":"demo:check","selected":selected}
        });
        let same = write(&connection, &target, &initial["document_revision"], skill_edit(true)).await;
        assert_eq!(same["result"]["revision"], initial["document_revision"], "{same}");
        let refused = write(&connection, &target, &initial["document_revision"], skill_edit(false)).await;
        assert_eq!(refused["error"]["data"]["kind"], "invalid_params");
        let exact = write(&connection, &target, &initial["document_revision"], json!({
            "kind":"config","mutation":{"unit":"skills","authored":["retired:keep"]}
        })).await;
        assert!(exact.get("error").is_none(), "{exact}");
        let before = fixture
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap()
            .user
            .authored
            .unwrap();
        let reply = write(
            &connection,
            &target,
            &exact["result"]["revision"],
            skill_edit(true),
        )
        .await;
        assert!(reply.get("error").is_none(), "{reply}");
        let after = fixture
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap()
            .user
            .authored
            .unwrap();
        let agent = after.agent.as_ref().unwrap();
        assert_eq!(before.agent.unwrap().tools, agent.tools);
        assert_eq!(agent.skills.as_ref().unwrap().names(), ["retired:keep", "demo:check"]);
        assert!(
            after.plugin_packages.unwrap().contains_key(
                &crate::plugins::PluginBindingKey::try_from("demo".to_owned()).unwrap()
            )
        );
        let skills = result(
            &connection,
            "plugin/list",
            json!({"target":target,"limit":1,"binding":"demo","section":"skills"}),
        )
        .await;
        assert_eq!(skills["page"]["data"][0]["item"]["selected"], true);
        assert_eq!(skills["page"]["skill_selection_mode"], "exact");
        let mcp = result(&connection, "plugin/list", json!({
            "target":target,"limit":32,"binding":"demo","section":"mcp"
        })).await;
        let server = &mcp["page"]["data"][0]["item"];
        assert_eq!(server["selection_mode"], "absent");
        let edit_tools = |authored| json!({
            "kind":"config","mutation":{"unit":"source_tools","id":server["id"],"authored":authored}
        });
        let page = list(&connection, &target).await;
        let direct = json!({"exposure":"direct","selection":"all"});
        let all = write(&connection, &target, &page["document_revision"], edit_tools(direct.clone())).await;
        assert!(all.get("error").is_none(), "{all}");
        let all_revision = &all["result"]["revision"];
        let same = write(&connection, &target, all_revision, edit_tools(direct)).await;
        assert_eq!(same["result"]["revision"], *all_revision, "{same}");
        let disabled_policy = json!({"exposure":"disabled","selection":"all"});
        let disabled = write(&connection, &target, all_revision, edit_tools(disabled_policy.clone())).await;
        assert!(disabled.get("error").is_none(), "{disabled}");
        let mcp = result(&connection, "plugin/list", json!({
            "target":target,"limit":32,"binding":"demo","section":"mcp"
        })).await;
        assert_eq!(mcp["page"]["data"][0]["item"]["selection"], disabled_policy);
        assert_eq!(mcp["page"]["data"][0]["item"]["selection_mode"], "disabled");
        let cleared = write(&connection, &target, &disabled["result"]["revision"], edit_tools(json!(null))).await;
        assert!(cleared.get("error").is_none(), "{cleared}");
        let exact = json!({"exposure":"code_mode","selection":["measure"]});
        let reply = write(&connection, &target, &cleared["result"]["revision"], edit_tools(exact.clone())).await;
        assert!(reply.get("error").is_none(), "{reply}");
        let page = list(&connection, &target).await;
        let permissions = json!({"plan":"deny","automatic":"ask","full_access":"allow"});
        let reply = write(&connection, &target, &page["document_revision"], json!({
            "kind":"config","mutation":{"unit":"plugin_mcp_policy","binding":"demo",
                "raw_server":server["raw_server"],"raw_tool":"measure","permissions":permissions}
        })).await;
        assert!(reply.get("error").is_none(), "{reply}");
        let page = list(&connection, &target).await;
        assert_eq!(row(&page,"demo")["authored"]["mcp"]["fixture"]["tools"]["measure"]["permissions"], permissions);
        let mcp = result(&connection, "plugin/list", json!({
            "target":target,"limit":32,"binding":"demo","section":"mcp"
        })).await;
        assert_eq!(mcp["page"]["data"][0]["item"]["selection"], exact);
        assert_eq!(mcp["page"]["data"][0]["item"]["selection_mode"], "exact");
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_bound_client_edits_preserve_unavailable_members() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        plugin(&workspace.join(".agents/plugins"), "demo");
        let user_path = &fixture.manager.configuration.source_bindings().config_path;
        let user = std::fs::read_to_string(user_path).unwrap()
            + "\n[agent.tools.sources.'plugin:demo:fixture']\nexposure = 'direct'\nselection = ['retired-tool', 'keep-tool']\n";
        std::fs::write(user_path, &user).unwrap();
        let path = workspace.join("rustx.toml");
        let mut authored: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        authored.as_table_mut().unwrap().extend(
            toml::Table::try_from(json!({
                "agent": {"skills":["retired:keep", "demo:check"],"tools":{"sources":{"other":{"exposure":"direct","selection":["keep"]}}}},
                "plugin_packages":{"demo":{"enabled":true}}
            }))
            .unwrap(),
        );
        std::fs::write(&path, toml::to_string(&authored).unwrap()).unwrap();
        let session_id = &fixture.sessions[0].id;
        fixture.manager.bind_existing_session_workspace(session_id).await.unwrap();
        let connection = connection(&fixture).await;
        let target = json!({"kind":"workspace","directory":workspace});
        let mut list_target = target.clone();
        list_target["execution_session"] = json!(session_id);
        let page = list(&connection, &list_target).await;
        assert_eq!(page["authority"], "client");
        assert_eq!(page["skill_selection_mode"], "exact");
        let server = fixture
            .manager
            .source_settings(&SourceTarget::Workspace {
                directory: workspace.clone(),
            })
            .await
            .unwrap();
        let server_revision = json!(server.workspace.unwrap().revision);
        assert_ne!(server_revision, page["document_revision"]);
        let edit = |revision, mutation| {
            rpc(
                &connection,
                "configuration/sourceWrite",
                json!({
                    "target":target,"execution_session":session_id,"expected_revision":revision,
                    "mutation":{"kind":"config","mutation":mutation}
                }),
            )
        };
        let unselect = json!({"unit":"plugin_skill_selected","name":"demo:check","selected":false});
        let refused = edit(&server_revision, unselect.clone()).await;
        assert_eq!(refused["error"]["data"]["kind"], "source_conflict");
        let saved = edit(&page["document_revision"], unselect).await;
        assert!(saved.get("error").is_none(), "{saved}");
        let replace = json!({"unit":"source_tools","id":"plugin:demo:fixture",
            "authored":{"exposure":"code_mode","selection":["retired-tool","keep-tool","add-tool"]}});
        let stale = edit(&page["document_revision"], replace.clone()).await;
        assert_eq!(stale["error"]["data"]["kind"], "source_conflict");
        let saved = edit(&saved["result"]["revision"], replace).await;
        assert!(saved.get("error").is_none(), "{saved}");
        let saved = edit(
            &saved["result"]["revision"],
            json!({
                "unit":"source_tools","id":"plugin:demo:fixture",
                "authored":{"exposure":"code_mode","selection":["retired-tool","add-tool"]}
            }),
        )
        .await;
        assert!(saved.get("error").is_none(), "{saved}");
        let authored: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let agent = serde_json::to_value(&authored["agent"]).unwrap();
        assert_eq!(agent["skills"], json!(["retired:keep"]));
        assert_eq!(
            agent["tools"]["sources"],
            json!({
                "plugin:demo:fixture":{"exposure":"code_mode","selection":["retired-tool","add-tool"]},
                "other":{"exposure":"direct","selection":["keep"]}
            })
        );
        assert_eq!(std::fs::read_to_string(user_path).unwrap(), user);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_four_machine_target_imports_publish_complete_packages() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        register_workspace(&fixture).await;
        let connection = connection(&fixture).await;
        let user = json!({"kind":"user"});
        let workspace = &fixture.workspaces[0];
        let project = json!({"kind":"workspace","directory":workspace});
        let host_source = plugin(&user_root(&fixture).join(".incoming"), "demo");
        let client_source = plugin(&workspace.join("incoming"), "demo");
        for source in [&host_source, &client_source] {
            std::fs::write(source.with_file_name("outside"), b"outside the package").unwrap();
            std::os::unix::fs::symlink("absent", source.join("broken")).unwrap();
            std::os::unix::fs::symlink("../outside", source.join("escape")).unwrap();
        }
        let server = json!({"kind":"server","directory":host_source});
        let client =
            json!({"kind":"client","workspace":workspace,"relative_directory":"incoming/demo"});
        for (target, root, key, source) in [
            (&user, user_root(&fixture), "server-user", server.clone()),
            (&user, user_root(&fixture), "client-user", client.clone()),
            (
                &project,
                workspace.join(".agents/plugins"),
                "server-project",
                server,
            ),
            (
                &project,
                workspace.join(".agents/plugins"),
                "client-project",
                client,
            ),
        ] {
            let manager = fixture.manager.clone();
            fixture.manager.configuration.test_hooks.insert(
                "before_plugin_import_copy",
                move || {
                    assert!(
                        manager.applications.try_lock().is_some(),
                        "package copying must allow unrelated application work"
                    );
                },
            );
            let response = import(&connection, target, key, source).await;
            assert!(response.get("error").is_none(), "{key}: {response}");
            let receipt = response["result"]["diagnostics"].as_array().unwrap();
            assert_eq!(receipt.len(), 2);
            let details = result(
                &connection,
                "plugin/list",
                json!({
                    "target":target,"binding":key,"section":"diagnostics","limit":32
                }),
            )
            .await;
            let diagnostics = details["page"]["data"].as_array().unwrap();
            assert_eq!(diagnostics.len(), 2);
            for path in ["broken", "escape"] {
                let recorded = receipt
                    .iter()
                    .find(|item| item["relative_location"] == path)
                    .unwrap();
                assert_eq!(recorded["boundary"]["kind"], "package_path");
                assert!(
                    diagnostics.iter().any(|item| item["item"] == *recorded),
                    "{details}"
                );
            }
            assert_eq!(
                std::fs::read(root.join(key).join("asset.txt")).unwrap(),
                b"complete package"
            );
            assert!(root.join(key).join("skills/check/SKILL.md").is_file());
            for denied in ["broken", "escape"] {
                assert_eq!(
                    std::fs::symlink_metadata(root.join(key).join(denied))
                        .unwrap_err()
                        .kind(),
                    std::io::ErrorKind::NotFound
                );
            }
            assert_eq!(
                row(&list(&connection, target).await, key)["relationship"],
                "unbound"
            );
        }
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_remove_vs_restore_vs_disable() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        register_workspace(&fixture).await;
        let connection = connection(&fixture).await;
        let user = json!({"kind":"user"});
        let workspace = json!({"kind":"workspace","directory":fixture.workspaces[0]});
        let path = plugin(&user_root(&fixture), "demo");
        binding(&connection, &user, "demo", json!({"enabled":true})).await;
        assert_eq!(row(&list(&connection, &workspace).await, "demo")["relationship"], "inherited");
        binding(&connection, &workspace, "demo", json!({"enabled":false})).await;
        assert_eq!(row(&list(&connection, &workspace).await, "demo")["relationship"], "disabled");
        assert!(path.is_dir());
        binding(&connection, &workspace, "demo", Value::Null).await;
        assert_eq!(row(&list(&connection, &workspace).await, "demo")["relationship"], "inherited");
        let page = list(&connection, &user).await;
        let removed = write(&connection, &user, &page["directory_revision"], json!({
            "kind":"plugin_directory","operation":{"kind":"remove","binding":"demo","expected_installation":row(&page,"demo")["installation_revision"]}
        })).await;
        assert!(removed.get("error").is_none(), "{removed}");
        assert!(!path.exists());
        assert_eq!(row(&list(&connection, &user).await, "demo")["authored"]["enabled"], true);
        fixture.close().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_review_workspace_can_enable_a_user_installation() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        register_workspace(&fixture).await;
        let connection = connection(&fixture).await;
        let workspace = json!({"kind":"workspace","directory":fixture.workspaces[0]});
        let user = json!({"kind":"user"});
        plugin(&user_root(&fixture), "demo");
        for previously_enabled in [false, true] {
            if previously_enabled {
                binding(&connection, &workspace, "demo", Value::Null).await;
                binding(&connection, &user, "demo", json!({"enabled":true})).await;
                binding(&connection, &workspace, "demo", json!({"enabled":false})).await;
            }
            let references = result(
                &connection,
                "plugin/list",
                json!({
                    "target":workspace,"binding":"demo","section":"references","limit":32
                }),
            )
            .await;
            let reference = &references["page"]["data"][0]["item"];
            assert_eq!(reference["source"]["scope"], "user");
            binding(
                &connection,
                &workspace,
                "demo",
                json!({"enabled":true,"reference":{"scope":"user","binding":"demo"}}),
            )
            .await;
            let page = list(&connection, &workspace).await;
            let entry = row(&page, "demo");
            assert_eq!(entry["effective_ref"], *reference, "{entry}");
            assert_eq!(entry["desired_enabled"], true);
            assert_eq!(entry["authored"]["reference"], json!({"scope":"user","binding":"demo"}));
        }
        let root = user_root(&fixture);
        let old_authority = row(&list(&connection, &workspace).await, "demo")["effective_ref"]["source"]["authority"].clone();
        std::fs::rename(&root, root.with_file_name("previous-plugins")).unwrap();
        plugin(&root, "demo");
        let page = list(&connection, &workspace).await;
        let entry = row(&page, "demo");
        assert_eq!(entry["effective_ref"]["source"]["scope"], "user");
        assert_ne!(entry["effective_ref"]["source"]["authority"], old_authority);
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_review_force_refresh_preserves_scope_authoring() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        register_workspace(&fixture).await;
        let connection = connection(&fixture).await;
        let user = json!({"kind":"user"});
        let workspace = json!({"kind":"workspace","directory":fixture.workspaces[0]});
        plugin(&user_root(&fixture), "demo");
        binding(&connection, &user, "demo", json!({"enabled":true})).await;
        let before = list(&connection, &workspace).await;
        let user_before = list(&connection, &user).await;
        let token = &row(&before, "demo")["refresh_revision"];
        let params =
            json!({"target":workspace,"binding":"demo","expected_revision":token,"force":true});
        let receipt = result(&connection, "plugin/refresh", params.clone()).await;
        assert_eq!(receipt["result"]["changed"], true);
        let after = list(&connection, &workspace).await;
        assert_eq!(after["document_revision"], before["document_revision"]);
        assert_eq!(
            list(&connection, &user).await["document_revision"],
            user_before["document_revision"]
        );
        assert_eq!(row(&after, "demo")["relationship"], "inherited");
        assert!(row(&after, "demo")["authored"].is_null());
        assert_ne!(
            row(&after, "demo")["effective_ref"]["refresh"],
            row(&before, "demo")["effective_ref"]["refresh"]
        );
        let replay = rpc(&connection, "plugin/refresh", params).await;
        assert_eq!(replay["error"]["data"]["kind"], "source_conflict");
        binding(&connection, &user, "demo", json!({"enabled":false})).await;
        assert_eq!(
            row(&list(&connection, &workspace).await, "demo")["relationship"],
            "disabled"
        );
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_review_force_refresh_advances_an_existing_workspace_pin() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let connection = connection(&fixture).await;
        let project = &fixture.workspaces[0];
        let path = plugin(&project.join(".agents/plugins"), "demo");
        std::os::unix::fs::symlink("absent", path.join("broken-asset")).unwrap();
        let config = project.join("rustx.toml");
        let authored = std::fs::read_to_string(&config).unwrap()
            + "\n[plugin_packages.demo]\nenabled = true\n";
        std::fs::write(&config, &authored).unwrap();
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let session = session_target(&fixture, 0);
        let initial = list(&connection, &session).await;
        let diagnostics = result(&connection, "plugin/list", json!({
            "target":session,"binding":"demo","section":"diagnostics","limit":32
        })).await;
        assert!(diagnostics["page"]["data"].as_array().unwrap().iter().any(|entry| {
            entry["item"]["boundary"]["kind"] == "package_path"
                && entry["item"]["relative_location"] == "broken-asset"
        }), "{diagnostics}");
        let reference = &row(&initial, "demo")["effective_ref"];
        let edit = edit_session(&connection, &session, &initial["session"]["settings_revision"],
            json!({"kind":"bind","reference":reference})).await;
        assert!(edit.get("error").is_none(), "{edit}");
        let pinned = list(&connection, &session).await;
        let refresh = result(&connection, "plugin/refresh", json!({
            "target":session,"binding":"demo","expected_revision":row(&pinned, "demo")["refresh_revision"],"force":true
        })).await;
        assert_eq!(refresh["result"]["changed"], true);
        let after = list(&connection, &session).await;
        let pin = &row(&after, "demo")["local_override"]["reference"];
        assert_eq!(pin["source"], reference["source"]);
        assert_eq!(pin["release"], reference["release"]);
        assert!(pin.get("refresh").is_none(), "{pin}");
        assert_eq!(after["session"]["settings_revision"], pinned["session"]["settings_revision"]);
        let reloaded = &row(&after, "demo")["effective_ref"];
        assert_ne!(reloaded["refresh"], reference["refresh"]);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), authored);
        assert!(project.join(".agents/.rustx-plugin-state.json").is_file());
        applied(&fixture, 0).await;
        assert_eq!(row(&list(&connection, &session).await, "demo")["application"]["adopted_ref"], *reloaded);
        assert!(path.is_dir());
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_review_reload_reaches_two_bound_session_pins() {
    Box::pin(bounded(async {
        for version in [Some("1.0.0"), None] {
            let fixture = Fixture::with_session_count(None, 2).await;
            let connection = connection(&fixture).await;
            let user = json!({"kind":"user"});
            let source = plugin(&user_root(&fixture), "demo");
            if version.is_none() {
                let manifest = source.join("plugin.json");
                let mut data: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
                data.as_object_mut().unwrap().remove("version");
                std::fs::write(manifest, data.to_string()).unwrap();
            }
            binding(&connection, &user, "demo", json!({"enabled":true})).await;
            let mut client = fixture.start_execution(0).await;
            let mut sessions = Vec::new();
            for index in 0..2 {
                fixture.load(index).await.unwrap().unwrap();
                let target = session_target(&fixture, index);
                let initial = list(&connection, &target).await;
                let reference = &row(&initial, "demo")["effective_ref"];
                let edit = edit_session(&connection, &target, &initial["session"]["settings_revision"],
                    json!({"kind":"bind","reference":reference})).await;
                assert!(edit.get("error").is_none(), "{edit}");
                applied(&fixture, index).await;
                let pinned = list(&connection, &target).await;
                sessions.push((target, pinned));
            }
            let registration = crate::tools::mcp::plugin_registration("demo", "fixture");
            let asset = |index: usize| {
                let runtime = fixture.manager.configuration_runtime(&fixture.sessions[index].id).unwrap();
                let resources = runtime.runtime_resources();
                let package = resources.capability().mcp_servers()[&registration]
                    .plugin.as_ref().unwrap().retained.as_ref().unwrap();
                std::fs::read(package.root.join("asset.txt")).unwrap()
            };
            assert_eq!(asset(0), b"complete package");
            assert_eq!(asset(1), b"complete package");
            std::fs::write(source.join("asset.txt"), b"reloaded package").unwrap();
            let (first, before) = &sessions[0];
            let reload = result(&connection, "plugin/refresh", json!({
                "target": first, "binding":"demo", "expected_revision":row(before, "demo")["refresh_revision"],
                "force":version.is_some()
            })).await;
            assert_eq!(reload["result"]["changed"], true);
            let mut generation = None;
            for (index, (target, before)) in sessions.into_iter().enumerate() {
                applied(&fixture, index).await;
                let after = list(&connection, &target).await;
                let entry = row(&after, "demo");
                let previous = row(&before, "demo");
                assert_eq!(after["session"]["settings_revision"], before["session"]["settings_revision"]);
                assert_eq!(entry["local_override"], previous["local_override"]);
                assert_eq!(entry["effective_ref"]["release"], previous["effective_ref"]["release"]);
                let refreshed = entry["effective_ref"]["refresh"].as_str().expect("live generation");
                assert_eq!(generation.get_or_insert_with(|| refreshed.to_owned()).as_str(), refreshed);
                assert_eq!(entry["application"]["adopted_ref"], entry["effective_ref"]);
                assert_eq!(asset(index), b"reloaded package");
            }
            fixture.close().await;
            assert!(client.wait().await.unwrap().success());
        }
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_failed_import_and_lost_response_reconcile_without_replay() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let connection = connection(&fixture).await;
        let target = json!({"kind":"user"});
        let broken = user_root(&fixture).join(".incoming/broken");
        std::fs::create_dir_all(&broken).unwrap();
        let refused = import(&connection, &target, "demo", json!({"kind":"server","directory":broken})).await;
        assert!(refused.get("error").is_some(), "{refused}");
        assert!(!user_root(&fixture).join("demo").exists());
        let path = plugin(&user_root(&fixture).join(".incoming"), "demo");
        let page = list(&connection, &target).await;
        let operation = json!({"kind":"plugin_directory","operation":{"kind":"import","binding":"demo","source":{"kind":"server","directory":path}}});
        let _discarded = write(&connection, &target, &page["directory_revision"], operation.clone()).await;
        let reconciled = list(&connection, &target).await;
        assert!(row(&reconciled, "demo")["installation"].is_object());
        let stale = write(&connection, &target, &page["directory_revision"], operation).await;
        assert_eq!(stale["error"]["data"]["kind"], "source_conflict");
        assert_eq!(std::fs::read(user_root(&fixture).join("demo/asset.txt")).unwrap(), b"complete package");
        fixture.close().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_source_write_rejects_wrong_client_and_stale_installation() {
    Box::pin(bounded(async {
        let fixture = Fixture::new().await;
        let connection = connection(&fixture).await;
        let path = plugin(&user_root(&fixture), "demo");
        let target = json!({"kind":"user"});
        let old = list(&connection, &target).await;
        std::fs::rename(path, user_root(&fixture).join(".retired")).unwrap();
        let replacement = plugin(&user_root(&fixture), "demo");
        let current = list(&connection, &target).await;
        let stale = write(&connection, &target, &current["directory_revision"], json!({
            "kind":"plugin_directory","operation":{"kind":"remove","binding":"demo","expected_installation":row(&old,"demo")["installation_revision"]}
        })).await;
        assert_eq!(stale["error"]["data"]["kind"], "source_conflict");
        assert!(replacement.is_dir());
        let wrong_client = import(&connection, &target, "wrong", json!({
            "kind":"client","workspace":fixture.workspaces[0],"execution_session":fixture.sessions[1].id,"relative_directory":"demo"
        })).await;
        assert_eq!(wrong_client["error"]["data"]["kind"], "invalid_params");
        assert!(!user_root(&fixture).join("wrong").exists());
        fixture.close().await;
    })).await;
}

const MISSING_PLUGIN_COMMANDS: [(&str, &str); 2] = [
    ("missing-bare", "rustx-fixture-missing-executable"),
    ("missing-relative", "./bin/missing"),
];

async fn install_missing_command_plugin(fixture: &Fixture, connection: &AppServerConnection) {
    let path = plugin(&user_root(fixture), "demo");
    let servers: serde_json::Map<String, Value> = MISSING_PLUGIN_COMMANDS
        .into_iter()
        .map(|(server, command)| (server.into(), json!({"type":"stdio","command":command})))
        .collect();
    std::fs::write(
        path.join("mcp.json"),
        json!({
            "$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers":servers
        })
        .to_string(),
    )
    .unwrap();
    binding(
        connection,
        &json!({"kind":"user"}),
        "demo",
        json!({"enabled":true}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_direct_refuses_missing_client_dependencies_before_dispatch() {
    Box::pin(bounded(async {
        for (server, command) in MISSING_PLUGIN_COMMANDS {
            let fixture = Fixture::with_session_count(None, 1).await;
            let connection = connection(&fixture).await;
            let source = format!("plugin:demo:{server}");
            let config = fixture.workspaces[0].join("rustx.toml");
            let mut authored = std::fs::read_to_string(&config).unwrap();
            write!(
                authored,
                "\n[agent.tools.sources.'{source}']\nexposure = 'direct'\nselection = 'all'\n"
            )
            .unwrap();
            std::fs::write(config, authored).unwrap();
            install_missing_command_plugin(&fixture, &connection).await;
            let mut client = fixture.start_execution(0).await;
            let session = &fixture.sessions[0];
            result(
                &connection,
                "session/submissionIntent",
                json!({"session_id":session.id,"node_id":session.active_node}),
            )
            .await;
            let refusal = fixture.load(0).await.unwrap().unwrap_err();
            assert!(
                matches!(&refusal, RuntimeManagerError::TransitionFailed(reason)
                    if reason.contains("selected Agent capability cannot be admitted")
                        && reason.contains(&source)
                        && reason.contains("The Execution Client could not start")
                        && reason.contains(command)),
                "{server}: {refusal}"
            );
            assert_eq!(fixture.manager.diagnostics().loaded, 0);
            assert_eq!(fixture.provider.request_bodies(), Vec::<String>::new());
            fixture.close().await;
            assert!(client.wait().await.unwrap().success());
        }
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_review_inventory_explains_missing_client_dependencies() {
    use crate::capabilities::selection::{SourceResolutionFailure, ToolSelectionError};
    use crate::runtime::workflow::{WorkflowDependencyFailure, WorkflowId, WorkflowRunError};

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let connection = connection(&fixture).await;
        let workspace = &fixture.workspaces[0];
        let workflows = workspace.join(".agents/workflows");
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(
            workflows.join("inspect.yaml"),
            json!({
                "description":"Inspect both plugin servers",
                "block":{
                    "input":{"type":"object","additionalProperties":false},
                    "nodes":{
                        "start":{"type":"start"},
                        "bare":{
                            "type":"tool",
                            "selector":{"origin":"source","source_id":"plugin:demo:missing-bare","name":"inspect"},
                            "arguments":{"type":"literal","value":{}},
                            "result":{"type":"text"}
                        },
                        "relative":{
                            "type":"tool",
                            "selector":{"origin":"source","source_id":"plugin:demo:missing-relative","name":"inspect"},
                            "arguments":{"type":"literal","value":{}},
                            "result":{"type":"text"}
                        },
                        "done":{"type":"return","outputs":[]}
                    },
                    "edges":[
                        {"from":"start","to":"bare"},
                        {"from":"bare","to":"relative"},
                        {"from":"relative","to":"done"}
                    ]
                }
            }).to_string(),
        ).unwrap();
        let config = workspace.join("rustx.toml");
        let mut authored = std::fs::read_to_string(&config).unwrap();
        authored.push_str("\n[agent]\nworkflows = ['inspect']\n");
        std::fs::write(config, authored).unwrap();
        install_missing_command_plugin(&fixture, &connection).await;
        let mut client = fixture.start_execution(0).await;
        let runtime = fixture.load(0).await.unwrap().unwrap();
        let resources = runtime.inspect_runtime().unwrap().runtime_resources();
        let workflow = WorkflowId::parse("inspect").unwrap();
        let Err(WorkflowRunError::Disabled { diagnostics, .. }) =
            resources.workflows().executable(&workflow)
        else {
            panic!("both plugin sources are required by the Workflow");
        };
        assert_eq!(diagnostics.len(), MISSING_PLUGIN_COMMANDS.len());
        let page = result(&connection, "plugin/list", json!({
            "target":session_target(&fixture, 0),"binding":"demo","section":"mcp","limit":32
        })).await;
        let components = page["page"]["data"].as_array().unwrap();
        assert_eq!(components.len(), MISSING_PLUGIN_COMMANDS.len(), "{page}");
        for (server, command) in MISSING_PLUGIN_COMMANDS {
            let item = components.iter().map(|entry| &entry["item"])
                .find(|item| item["raw_server"] == server).unwrap();
            assert_eq!(item["preparation"], "unavailable", "{item}");
            let diagnostic = item["preparation_diagnostic"].as_str().unwrap();
            assert!(
                diagnostic.contains("The Execution Client could not start") && diagnostic.contains(command),
                "{diagnostic}"
            );
            let source_id = format!("plugin:demo:{server}");
            assert!(
                diagnostics.iter().any(|entry| matches!(
                    &entry.reason,
                    WorkflowDependencyFailure::Tool(ToolSelectionError::SourceUnavailable {
                        source,
                        reason: SourceResolutionFailure::Unavailable { reason },
                        ..
                    }) if source.to_string() == source_id && reason == diagnostic
                )),
                "{server}: {diagnostics:?}"
            );
        }
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_saved_pending_applied_and_partial_failure_have_distinct_facts() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let connection = connection(&fixture).await;
        let path = plugin(&user_root(&fixture), "demo");
        std::fs::write(path.join("mcp.json"), b"invalid component").unwrap();
        let user = json!({"kind":"user"});
        binding(&connection, &user, "demo", json!({"enabled":true})).await;
        let session = session_target(&fixture, 0);
        assert_eq!(row(&list(&connection, &session).await, "demo")["application"]["state"], "unknown");
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let probe = fixture.manager.probe(&fixture.sessions[0].active_conversation_id);
        let before = list(&connection, &session).await;
        assert_eq!(row(&before, "demo")["application"]["state"], "applied");
        assert_ne!(row(&before, "demo")["diagnostics"], json!([]));
        probe.before_configuration_prepare.arm();
        let refresh = result(&connection, "plugin/refresh", json!({
            "target":session,"binding":"demo","expected_revision":row(&before, "demo")["refresh_revision"],"force":true
        })).await;
        assert_eq!(refresh["result"]["changed"], true);
        probe.before_configuration_prepare.entered().await;
        let refreshed = list(&connection, &session).await;
        assert_eq!(refreshed["session"]["settings_revision"], before["session"]["settings_revision"]);
        assert!(row(&refreshed, "demo")["local_override"].is_null());
        assert_ne!(row(&refreshed, "demo")["refresh_revision"], row(&before, "demo")["refresh_revision"]);
        let pending = refreshed;
        assert_eq!(row(&pending, "demo")["application"]["state"], "pending");
        probe.fail_configuration_once.store(true, std::sync::atomic::Ordering::SeqCst);
        probe.before_configuration_prepare.release();
        settled(&fixture, 0).await;
        let saved = list(&connection, &session).await;
        assert_eq!(row(&saved, "demo")["application"]["state"], "saved");
        assert_eq!(saved["session"]["capability_unit"]["status"], "failed");
        result(&connection, "plugin/refresh", json!({
            "target":session,"binding":"demo","expected_revision":row(&saved, "demo")["refresh_revision"],"force":true
        })).await;
        applied(&fixture, 0).await;
        let after = list(&connection, &session).await;
        assert_eq!(row(&after, "demo")["application"]["state"], "applied");
        fixture.manager.execution.close_session_admission(&fixture.sessions[0].id)
            .unwrap().settle().await.unwrap();
        let disconnected = list(&connection, &session).await;
        assert_eq!(row(&disconnected, "demo")["application"]["state"], "unknown");
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_session_does_not_prepare_a_disabled_plugin_from_the_creation_cache() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        register_workspace(&fixture).await;
        let connection = connection(&fixture).await;
        let user = json!({"kind":"user"});
        let workspace = json!({"kind":"workspace","directory":fixture.workspaces[0]});
        plugin(&user_root(&fixture), "demo");
        let registration = crate::tools::mcp::plugin_registration("demo", "fixture");
        for (target, enabled) in [
            (&user, true),
            (&user, false),
            (&user, true),
            (&workspace, false),
        ] {
            binding(&connection, target, "demo", json!({"enabled":enabled})).await;
            let session = fixture
                .manager
                .create_session(SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: fixture.workspaces[0].clone(),
                    model: None,
                })
                .await
                .unwrap()
                .session;
            fixture.manager.load(&session.id, None).await.unwrap();
            let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
            assert_eq!(
                runtime
                    .runtime_resources()
                    .capability()
                    .mcp_servers()
                    .contains_key(&registration),
                enabled
            );
        }
        fixture.close().await;
    }))
    .await;
}
