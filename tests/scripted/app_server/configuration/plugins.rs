use super::*;
use crate::app_server::connection::AppServerConnection;
use crate::app_server::protocol::{JsonRpcVersion, Method, Request, RequestId};
use crate::local_runtime::configuration::settings::SourceTarget;
use serde_json::{Value, json};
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
        let edit_tools = |edit| json!({
            "kind":"config","mutation":{"unit":"plugin_tool_selection","id":server["id"],"edit":edit}
        });
        let page = list(&connection, &target).await;
        let all = write(&connection, &target, &page["document_revision"], edit_tools(json!({"kind":"all"}))).await;
        assert!(all.get("error").is_none(), "{all}");
        let all_revision = &all["result"]["revision"];
        let same = write(&connection, &target, all_revision, edit_tools(json!({"kind":"tool","raw_tool":"measure","selected":true}))).await;
        assert_eq!(same["result"]["revision"], *all_revision, "{same}");
        let refused = write(&connection, &target, all_revision, edit_tools(json!({"kind":"tool","raw_tool":"measure","selected":false}))).await;
        assert_eq!(refused["error"]["data"]["kind"], "invalid_params");
        let cleared = write(&connection, &target, all_revision, edit_tools(json!({"kind":"inherit"}))).await;
        assert!(cleared.get("error").is_none(), "{cleared}");
        let reply = write(&connection, &target, &cleared["result"]["revision"], edit_tools(json!({"kind":"tool","raw_tool":"measure","selected":true}))).await;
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
        assert_eq!(mcp["page"]["data"][0]["item"]["selection"], json!(["measure"]));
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
            + "\n[agent.tools.sources]\n'plugin:demo:fixture' = ['retired-tool', 'keep-tool']\n";
        std::fs::write(user_path, &user).unwrap();
        let path = workspace.join("rustx.toml");
        let mut authored: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        authored.as_table_mut().unwrap().extend(
            toml::Table::try_from(json!({
                "agent": {"skills":["retired:keep", "demo:check"],"tools":{"sources":{"other":["keep"]}}},
                "plugin_packages":{"demo":{"enabled":true}}
            }))
            .unwrap(),
        );
        std::fs::write(&path, toml::to_string(&authored).unwrap()).unwrap();
        let mut client = fixture.start_execution(0).await;
        let connection = connection(&fixture).await;
        let target = json!({"kind":"workspace","directory":workspace});
        let session_id = &fixture.sessions[0].id;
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
        let add = json!({"unit":"plugin_tool_selection","id":"plugin:demo:fixture",
            "edit":{"kind":"tool","raw_tool":"add-tool","selected":true}});
        let stale = edit(&page["document_revision"], add.clone()).await;
        assert_eq!(stale["error"]["data"]["kind"], "source_conflict");
        let saved = edit(&saved["result"]["revision"], add).await;
        assert!(saved.get("error").is_none(), "{saved}");
        let saved = edit(
            &saved["result"]["revision"],
            json!({
                "unit":"plugin_tool_selection","id":"plugin:demo:fixture",
                "edit":{"kind":"tool","raw_tool":"keep-tool","selected":false}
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
                "plugin:demo:fixture":["retired-tool","add-tool"],"other":["keep"]
            })
        );
        assert_eq!(std::fs::read_to_string(user_path).unwrap(), user);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p4_four_machine_target_imports_publish_complete_packages() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        fixture
            .manager
            .configure_local_sessions(vec![fixture.workspaces[0].clone()])
            .unwrap();
        let connection = connection(&fixture).await;
        let user = json!({"kind":"user"});
        let workspace = &fixture.workspaces[0];
        let project = json!({"kind":"workspace","directory":workspace});
        let host_source = plugin(&user_root(&fixture).join(".incoming"), "demo");
        plugin(&workspace.join("incoming"), "demo");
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
            let response = import(&connection, target, key, source).await;
            assert!(response.get("error").is_none(), "{key}: {response}");
            assert_eq!(
                std::fs::read(root.join(key).join("asset.txt")).unwrap(),
                b"complete package"
            );
            assert!(root.join(key).join("skills/check/SKILL.md").is_file());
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
        fixture.manager.configure_local_sessions(vec![fixture.workspaces[0].clone()]).unwrap();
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
        let pending = list(&connection, &session).await;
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
        assert!(client.wait().await.unwrap().success());
        let disconnected = list(&connection, &session).await;
        assert_eq!(row(&disconnected, "demo")["application"]["state"], "unknown");
        fixture.close().await;
    })).await;
}
