use super::*;
use crate::app_server::connection::AppServerConnection;
use crate::local_runtime::session::{SessionCatalog, SessionId};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

async fn rpc(connection: &AppServerConnection, method: &str, params: Value) -> Value {
    let frame = json!({"jsonrpc":"2.0","id":91,"method":method,"params":params}).to_string();
    assert!(frame.len() <= 1024 * 1024);
    let response = serde_json::to_value(connection.handle_json(&frame).await.unwrap()).unwrap();
    assert!(response.to_string().len() <= 1024 * 1024);
    response
}

async fn begin(connection: &AppServerConnection, document: &str) -> Value {
    let response = rpc(
        connection,
        "session/resourcesUpload",
        json!({"action":"begin", "byte_length":document.len(), "sha256":format!("{:x}", Sha256::digest(document))}),
    ).await;
    let id = &response["result"]["upload_id"];
    assert!(id.is_string(), "{response}");
    id.clone()
}

async fn chunk(connection: &AppServerConnection, id: &Value, offset: usize, data: &str) -> Value {
    rpc(
        connection,
        "session/resourcesUpload",
        json!({
            "action":"chunk", "upload_id":id, "offset":offset, "data":data
        }),
    )
    .await
}

async fn upload(connection: &AppServerConnection, document: &str) -> Value {
    let id = begin(connection, document).await;
    let mut offset = 0;
    while offset < document.len() {
        let end = document.floor_char_boundary(offset + 65536);
        let reply = chunk(connection, &id, offset, &document[offset..end]).await;
        assert_eq!(reply["result"]["upload_id"], id, "{reply}");
        offset = end;
    }
    id
}

fn invalid(reply: &Value) {
    assert_eq!(
        reply["error"]["data"]["kind"], "session_input_invalid",
        "{reply}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_resources_publication_rejects_incomplete_or_invalid_input() {
    Box::pin(bounded(async {
    let fixture = Fixture::with_session_count(None, 1).await;
    let connection = AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    fixture.load(0).await.unwrap().unwrap();
    let id = &fixture.sessions[0].id;
    let original = fixture.manager.sessions.read_settings(id).await.unwrap();
    let write = |upload: &Value| json!({"session_id":id,"expected_revision":original.0,"resource_upload":upload});
    let partial = begin(&connection, "{}").await;
    invalid(&chunk(&connection, &partial, 1, "}").await);
    assert_eq!(
        chunk(&connection, &partial, 0, "{").await["result"]["upload_id"],
        partial
    );
    invalid(&chunk(&connection, &partial, 0, "{").await);
    invalid(&rpc(&connection, "session/inputsWrite", write(&partial)).await);
    let cancelled = upload(&connection, "{}").await;
    let reply = rpc(
        &connection,
        "session/resourcesUpload",
        json!({"action":"cancel","upload_id":cancelled}),
    )
    .await;
    assert!(reply["result"].is_object(), "{reply}");
    invalid(&rpc(&connection, "session/inputsWrite", write(&cancelled)).await);
    let mismatched = begin(&connection, "[]").await;
    assert_eq!(
        chunk(&connection, &mismatched, 0, "{}").await["result"]["upload_id"],
        mismatched
    );
    invalid(&rpc(&connection, "session/inputsWrite", write(&mismatched)).await);
    for document in [
        r#"{"plugins":{"demo":{"kind":"disabled"},"demo":{"kind":"disabled"}}}"#,
        r#"{"agents":{"agent":"invalid TOML"}}"#,
    ] {
        let bad = upload(&connection, document).await;
        invalid(&rpc(&connection, "session/inputsWrite", write(&bad)).await);
    }
    assert_eq!(
        fixture.manager.sessions.read_settings(id).await.unwrap(),
        original
    );
    fixture.close().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_resources_publication_survives_reopen() {
    Box::pin(bounded(async {
    let fixture = Fixture::with_session_count(None, 1).await;
    let connection = AppServerConnection::new(fixture.host.clone());
    let other = AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    super::super::protocol::initialize(&other).await;
    fixture.load(0).await.unwrap().unwrap();
    let agents = (0..257)
        .map(|i| {
            (
                format!("agent-{i}"),
                json!(format!(
                    "description='Review'\ninstructions='{}'\nskills=[]\n",
                    "a".repeat(4096)
                )),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let mut resources = json!({
        "agents":agents,
        "workflows":{"review":"description: Review\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  edges: [{from: workflow_start, to: done}]\n  nodes:\n    workflow_start: {type: start}\n    done: {type: return, outputs: []}\n"},
        "mcp":{"internal":"type='http'\nurl='http://localhost:9/mcp'\n"},
        "plugins":{"demo":{"kind":"disabled"}}
    });
    let document = resources.to_string();
    assert!(document.len() > 1024 * 1024);
    let first = upload(&connection, &document).await;
    let create = json!({"settings":{"cwd":fixture.workspaces[0]},"input_references":{"resource_upload":first}});
    invalid(&rpc(&other, "thread/start", create.clone()).await);
    let created = rpc(&connection, "thread/start", create.clone()).await;
    let id: SessionId = serde_json::from_value(created["result"]["session"]["id"].clone())
        .unwrap_or_else(|_| panic!("{created}"));
    invalid(&rpc(&connection, "thread/start", create).await);
    let (revision, settings) = fixture.manager.sessions.read_settings(&id).await.unwrap();
    assert_eq!(
        serde_json::to_value(settings.session_resources).unwrap(),
        resources
    );
    let stale = upload(&other, &document).await;
    resources["agents"]["agent-256"] =
        json!("description='New'\ninstructions='Replacement'\nskills=[]\n");
    let write = |upload: Value| json!({"session_id":id,"expected_revision":revision,"resource_upload":upload});
    let replacement = upload(&connection, &resources.to_string()).await;
    let saved = rpc(&connection, "session/inputsWrite", write(replacement)).await;
    assert_eq!(saved["result"]["revision"], revision + 1, "{saved}");
    let conflict = rpc(&other, "session/inputsWrite", write(stale)).await;
    assert_eq!(
        conflict["error"]["data"]["kind"], "stale_settings",
        "{conflict}"
    );
    let root = &fixture.manager.configuration.source_bindings().runtime_root;
    let catalog = SessionCatalog::open_existing(root).unwrap().unwrap();
    assert_eq!(catalog.settings_revision(&id).unwrap(), revision + 1);
    assert_eq!(
        serde_json::to_value(catalog.lineage(&id, None).unwrap().1.session_resources).unwrap(),
        resources
    );
    // Keep the controller's product lock alive while resolving from disk.
    let _previous = std::mem::replace(&mut *fixture.manager.sessions.catalog.lock().await, catalog);
    let reused = rpc(
        &other,
        "thread/start",
        json!({
            "settings": {"cwd": fixture.workspaces[0]},
            "input_references": {"session_resources": {"session_id": id, "revision": revision + 1}}
        }),
    )
    .await;
    let reused_id = serde_json::from_value(reused["result"]["session"]["id"].clone())
        .unwrap_or_else(|_| panic!("{reused}"));
    assert_eq!(
        serde_json::to_value(
            fixture
                .manager
                .sessions
                .read_settings(&reused_id)
                .await
                .unwrap()
                .1
                .session_resources
        )
        .unwrap(),
        resources
    );
    fixture.close().await;
    })).await;
}
