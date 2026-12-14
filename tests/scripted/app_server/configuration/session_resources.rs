use super::*;
use crate::app_server::connection::AppServerConnection;
use crate::local_runtime::session::{SessionCatalog, SessionId};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

async fn rpc(connection: &AppServerConnection, method: &str, params: Value) -> Value {
    let frame = json!({"jsonrpc":"2.0","id":91,"method":method,"params":params}).to_string();
    assert!(frame.len() <= 1024 * 1024);
    serde_json::to_value(connection.handle_json(&frame).await.unwrap()).unwrap()
}

async fn upload(connection: &AppServerConnection, document: &str, complete: bool) -> Value {
    let response = rpc(connection, "session/resourcesUpload", json!({
        "action":"begin", "byte_length":document.len(), "sha256":format!("{:x}", Sha256::digest(document))
    })).await;
    let id = &response["result"]["upload_id"];
    assert!(id.is_string(), "{response}");
    for (index, chunk) in document.as_bytes().chunks(65536).enumerate() {
        let reply = rpc(connection, "session/resourcesUpload", json!({
            "action":"chunk", "upload_id":id, "offset":index * 65536, "data":std::str::from_utf8(chunk).unwrap()
        })).await;
        assert_eq!(&reply["result"]["upload_id"], id, "{reply}");
        if !complete {
            break;
        }
    }
    id.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_resources_publication() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let connection = AppServerConnection::new(fixture.host.clone());
        super::super::protocol::initialize(&connection).await;
        fixture.load(0).await.unwrap().unwrap();
        let agents = (0..257).map(|i| (format!("agent-{i}"), json!(format!("description='Review'\ninstructions='{}'\nskills=[]\n", "a".repeat(4096))))).collect::<serde_json::Map<_,_>>();
        let mut resources = json!({
            "agents":agents,
            "workflows":{"review":"description: Review\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  edges: [{from: workflow_start, to: done}]\n  nodes:\n    workflow_start: {type: start}\n    done: {type: return, outputs: []}\n"},
            "mcp":{"internal":"type='http'\nurl='http://localhost:9/mcp'\n"},
            "plugins":{"demo":{"kind":"disabled"}}
        });
        let document = resources.to_string();
        assert!(document.len() > 1024 * 1024);
        let create = |upload| json!({"settings":{"cwd":fixture.workspaces[0]},"input_references":{"resource_upload":upload}});
        let partial = upload(&connection, &document, false).await;
        assert!(rpc(&connection, "thread/start", create(&partial)).await["error"].is_object());
        let cancelled = upload(&connection, &document, false).await;
        let reply = rpc(&connection, "session/resourcesUpload", json!({"action":"cancel","upload_id":cancelled})).await;
        assert!(reply["result"].is_object(), "{reply}");
        assert!(rpc(&connection, "thread/start", create(&cancelled)).await["error"].is_object());
        let first = upload(&connection, &document, true).await;
        let created = rpc(&connection, "thread/start", create(&first)).await;
        let id: SessionId = serde_json::from_value(created["result"]["session"]["id"].clone()).unwrap_or_else(|_| panic!("{created}"));
        let (revision, settings) = fixture.manager.sessions.read_settings(&id).await.unwrap();
        assert_eq!(serde_json::to_value(settings.session_resources).unwrap(), resources);
        resources["agents"]["agent-256"] = json!("description='New'\ninstructions='Replacement'\nskills=[]\n");
        let write = |upload: Value| json!({"session_id":id,"expected_revision":revision,"resource_upload":upload});
        let replacement = upload(&connection, &resources.to_string(), true).await;
        let saved = rpc(&connection, "session/inputsWrite", write(replacement)).await;
        assert_eq!(saved["result"]["revision"], revision + 1, "{saved}");
        let stale = upload(&connection, &document, true).await;
        assert!(rpc(&connection, "session/inputsWrite", write(stale)).await["error"].is_object());
        let root = &fixture.manager.configuration.source_bindings().runtime_root;
        let catalog = SessionCatalog::open_existing(root).unwrap().unwrap();
        assert_eq!(catalog.settings_revision(&id).unwrap(), revision + 1);
        assert_eq!(serde_json::to_value(catalog.lineage(&id, None).unwrap().1.session_resources).unwrap(), resources);
        let reused = rpc(&connection,"thread/start",json!({"settings":{"cwd":fixture.workspaces[0]},"input_references":{"session_resources":{"session_id":id,"revision":revision+1}}})).await;
        let reused_id = serde_json::from_value(reused["result"]["session"]["id"].clone()).unwrap();
        assert_eq!(serde_json::to_value(fixture.manager.sessions.read_settings(&reused_id).await.unwrap().1.session_resources).unwrap(), resources);
    })).await;
}
