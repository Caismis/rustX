use super::*;

async fn call(connection: &AppServerConnection, id: i64, call: Method) -> MethodResult {
    let request = Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(id),
        call,
    };
    let encoded = serde_json::to_string(&request).unwrap();
    assert!(encoded.len() <= crate::app_server::transport::MAX_MESSAGE_BYTES);
    let response = connection.handle_json(&encoded).await.unwrap();
    assert!(
        serde_json::to_vec(&response).unwrap().len()
            <= crate::app_server::transport::MAX_MESSAGE_BYTES
    );
    let Response::Success(response) = response else {
        panic!("{response:?}")
    };
    assert_eq!(response.id, request.id);
    response.result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hosted_catalog_crosses_frames_and_reopens_in_order() {
    bounded(async {
        let f = Fixture::with_session_count(None, 0).await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let tools = (0..65).map(|i| crate::tools::host::HostToolDefinition {
            namespace: None, name: format!("probe_{i}"), description: "x".repeat(16384),
            input_schema: serde_json::json!({"type":"object", "properties":{}, "additionalProperties":false}), output_schema: None, permissions: None,
        }).collect::<Vec<_>>();
        assert!(serde_json::to_vec(&tools).unwrap().len() > 1024 * 1024);
        let stage = |previous, definitions| Method::ThreadToolsStage { previous, definitions, count: tools.len() };
        let create = |catalog| Method::SessionCreate {
            dynamic_tools: crate::app_server::protocol::DynamicTools::Staged(catalog),
            submission: false, input_references: None,
            settings: crate::local_runtime::session::SessionPersistentState {session_config: None,session_resources: None,cwd:f.workspaces[0].clone(),model:None},
        };
        let MethodResult::ThreadToolsStaged { catalog } = call(&client, 90, stage(None,tools[..32].to_vec())).await else {panic!()};
        assert_eq!(rejected(&client,create(catalog.clone())).await, ErrorData::InvalidParams);
        call(&client,91,Method::ThreadToolsAbort { catalog:catalog.clone() }).await;
        assert_eq!(rejected(&client,stage(Some(catalog),tools[32..].to_vec())).await, ErrorData::InvalidParams);
        for duplicate in [true,false] {
            let MethodResult::ThreadToolsStaged { catalog } = call(&client,92,stage(None,tools[..32].to_vec())).await else {panic!()};
            let mut rest = tools[32..].to_vec();
            if duplicate {rest[0] = tools[0].clone();}
            let MethodResult::ThreadToolsStaged { catalog } = call(&client,93,stage(Some(catalog),rest)).await else {panic!()};
            if duplicate {
                assert_eq!(rejected(&client,create(catalog)).await,ErrorData::InvalidParams);
                continue;
            }
            let MethodResult::SessionTransition {thread,..} = call(&client,94,create(catalog.clone())).await else {panic!()};
            assert_eq!(thread.dynamic_tools,catalog);
            assert!(serde_json::to_vec(&thread).unwrap().len()<4096);
            let root = crate::runtime::local_storage::ProductRoot::existing(&f.archive_root).unwrap();
            let cold = crate::local_runtime::session::SessionCatalog::read_under_guard(&root).unwrap().unwrap().thread(&thread.id).unwrap();
            assert_eq!(cold.dynamic_tools,tools);
            let reader = AppServerConnection::new(f.host.clone());
            initialize(&reader).await;
            let mut invalid_revision = catalog.clone();
            invalid_revision.revision.clear();
            assert_eq!(rejected(&reader,Method::ThreadToolsRead {thread_id:thread.id.clone(), offset:0,catalog:invalid_revision}).await,ErrorData::InvalidParams);
            let mut offset = 0;
            while offset < tools.len() {
                let MethodResult::ThreadToolsPage {definitions,catalog:revision} = call(&reader,95,Method::ThreadToolsRead {thread_id:thread.id.clone(), offset, catalog:catalog.clone()}).await else {panic!()};
                assert_eq!(revision,catalog);
                assert_ne!(definitions.len(), 0);
                assert!(serde_json::to_vec(&definitions).unwrap().len()<1024*1024);
                assert_eq!(definitions,tools[offset..offset+definitions.len()]);
                offset+=definitions.len();
            }
        }
        f.close().await;
    }).await;
}
