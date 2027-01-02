#![allow(clippy::large_futures)]
use super::app_server_conformance as conformance;
use super::{Fixture, FixturePhase, bounded, input};
use crate::app_server::connection::AppServerConnection;
use crate::app_server::protocol::*;
use rustx_observation::content::CanonicalContentLocator;

mod admission;
mod attachment;
mod auxiliary;
mod catalog;
mod configuration;
mod control;
pub(crate) mod delivery;
pub(crate) mod environment;
mod fleet;
mod history;
mod hosted;
mod model_catalog;
mod projection;
mod schedule;
mod session_methods;
mod status;
mod upload;
mod workflows;

async fn binary_upload(
    connection: &AppServerConnection,
    target: AttachmentTarget,
    name: &str,
    bytes: &[u8],
) -> Vec<crate::local_runtime::session::uploads::UploadedFile> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
    let operation_id = uuid::Uuid::new_v4().simple().to_string();
    let MethodResult::UploadPrepared { transfer } = call(
        connection,
        9000,
        Method::SessionUploadPrepare {
            target: target.clone(),
            operation_id: operation_id.clone(),
            files: vec![crate::local_runtime::session::uploads::UploadMetadata {
                name: name.into(),
                size: bytes.len(),
            }],
        },
    )
    .await
    else {
        panic!("upload preparation")
    };
    let mut request = format!(
        "ws://127.0.0.1:{}{}",
        transfer.loopback_port.unwrap(),
        transfer.path
    )
    .into_client_request()
    .unwrap();
    request.headers_mut().insert(
        "sec-websocket-protocol",
        "rustx.session-upload.v1".parse().unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    for chunk in bytes.chunks(crate::local_runtime::session::uploads::UPLOAD_POLICY.max_chunk_bytes)
    {
        assert_eq!(
            socket.next().await.unwrap().unwrap(),
            Message::Text("next".into())
        );
        socket
            .send(Message::Binary(chunk.to_vec().into()))
            .await
            .unwrap();
    }
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        Message::Text("finish".into())
    );
    socket.send(Message::Text("finish".into())).await.unwrap();
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        Message::Text("settled".into())
    );
    let MethodResult::UploadStatus {
        outcome: crate::local_runtime::session::uploads::UploadOutcome::Ready { files },
    } = call(
        connection,
        9001,
        Method::SessionUploadStatus {
            target,
            operation_id,
        },
    )
    .await
    else {
        panic!("ready upload")
    };
    files
}

pub(super) struct AskPolicy;

impl crate::agent::PreToolPolicy for AskPolicy {
    fn evaluate<'a>(
        &'a self,
        _: &'a crate::agent::PreToolView<'a>,
        _: &'a rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<crate::agent::PreToolDecision, crate::agent::LifecycleError>,
    > {
        Box::pin(async {
            Ok(crate::agent::PreToolDecision::Ask {
                reason: "protocol regression".into(),
            })
        })
    }
}

struct CallDiagnostic {
    id: i64,
    method: std::mem::Discriminant<Method>,
    stage: &'static str,
    started: std::time::Instant,
    stage_started: std::time::Instant,
    schema_was_ready: bool,
    schema_init_us: Option<u128>,
    schema_validation_us: Option<u128>,
    complete: bool,
}

impl CallDiagnostic {
    fn enter(&mut self, stage: &'static str) {
        self.stage = stage;
        self.stage_started = std::time::Instant::now();
    }
}

impl Drop for CallDiagnostic {
    fn drop(&mut self) {
        if !self.complete {
            eprintln!(
                "incomplete fixture call: id={} method={:?} stage={} elapsed_us={} stage_us={} schema_was_ready={} schema_init_us={:?} schema_validation_us={:?}",
                self.id,
                self.method,
                self.stage,
                self.started.elapsed().as_micros(),
                self.stage_started.elapsed().as_micros(),
                self.schema_was_ready,
                self.schema_init_us,
                self.schema_validation_us,
            );
        }
    }
}

#[derive(Default)]
struct ViewTracker {
    checkpoints: std::collections::HashMap<
        (AttachmentTarget, crate::session_view::ViewCursor),
        std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
    >,
    views: std::collections::HashMap<
        (AttachmentTarget, String),
        std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
    >,
}

impl ViewTracker {
    fn record_checkpoint(
        &mut self,
        target: &AttachmentTarget,
        checkpoint: &crate::session_view::checkpoint::ViewCheckpoint,
    ) {
        self.checkpoints.insert(
            (target.clone(), checkpoint.cursor),
            std::sync::Arc::new(checkpoint.clone()),
        );
    }

    fn record_subscribed(
        &mut self,
        target: &AttachmentTarget,
        registration_id: &str,
        after_cursor: crate::session_view::ViewCursor,
    ) {
        if let Some(base) = self.checkpoints.get(&(target.clone(), after_cursor)).cloned() {
            self.views
                .insert((target.clone(), registration_id.to_owned()), base);
        }
    }

    fn remove_target(&mut self, target: &AttachmentTarget) {
        self.checkpoints.retain(|(existing, _), _| existing != target);
        self.views.retain(|(existing, _), _| existing != target);
    }

    fn resolve(
        &mut self,
        notification: NotificationMethod,
    ) -> Result<
        (
            String,
            AttachmentTarget,
            std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
        ),
        NotificationMethod,
    > {
        match notification {
            NotificationMethod::View {
                registration_id,
                target,
                view,
            } => {
                self.views.insert(
                    (target.clone(), registration_id.clone()),
                    std::sync::Arc::clone(&view),
                );
                Ok((registration_id, target, view))
            }
            NotificationMethod::ViewDelta {
                registration_id,
                target,
                delta,
            } => {
                let key = (target.clone(), registration_id.clone());
                let base = self.views.get(&key).unwrap_or_else(|| {
                    panic!(
                        "received ViewDelta without installed checkpoint for target={target:?} registration_id={registration_id} base_cursor={}",
                        delta.base_cursor.get()
                    )
                });
                let next = std::sync::Arc::new(delta.apply(base).unwrap_or_else(|error| {
                    panic!(
                        "invalid ViewDelta for target={target:?} registration_id={registration_id}: {error}"
                    )
                }));
                assert!(
                    next.cursor > base.cursor,
                    "ViewDelta cursor did not advance: base={}, next={}",
                    base.cursor.get(),
                    next.cursor.get()
                );
                self.views.insert(key, std::sync::Arc::clone(&next));
                Ok((registration_id, target, next))
            }
            other => Err(other),
        }
    }
}

fn view_tracker() -> std::sync::MutexGuard<'static, ViewTracker> {
    static TRACKER: std::sync::LazyLock<std::sync::Mutex<ViewTracker>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(ViewTracker::default()));
    TRACKER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn resolve_view(
    notification: NotificationMethod,
) -> Result<
    (
        String,
        AttachmentTarget,
        std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
    ),
    NotificationMethod,
> {
    view_tracker().resolve(notification)
}

pub(super) async fn call(connection: &AppServerConnection, id: i64, call: Method) -> MethodResult {
    static SCHEMA: std::sync::OnceLock<jsonschema::Validator> = std::sync::OnceLock::new();
    let started = std::time::Instant::now();
    let mut diagnostic = CallDiagnostic {
        id,
        method: std::mem::discriminant(&call),
        stage: "handle response",
        started,
        stage_started: started,
        schema_was_ready: SCHEMA.get().is_some(),
        schema_init_us: None,
        schema_validation_us: None,
        complete: false,
    };
    let configuration_target = match &call {
        Method::ConfigurationGet { target } => Some(target.clone()),
        _ => None,
    };
    let checkpoint_target = match &call {
        Method::SessionCheckpoint { target, .. } => Some(target.clone()),
        _ => None,
    };
    let detach_target = match &call {
        Method::SessionDetach { target } => Some(target.clone()),
        _ => None,
    };
    let response = connection
        .handle_request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(id),
            call,
        })
        .await;
    diagnostic.enter("schema initialization");
    let validator = SCHEMA.get_or_init(|| {
        jsonschema::validator_for(&crate::app_server::schema::protocol_schema()).unwrap()
    });
    diagnostic.schema_init_us = Some(diagnostic.stage_started.elapsed().as_micros());
    diagnostic.enter("schema validation");
    let wire = serde_json::to_value(&response).unwrap();
    assert!(
        validator.is_valid(&wire),
        "{:?}",
        validator.iter_errors(&wire).collect::<Vec<_>>()
    );
    diagnostic.schema_validation_us = Some(diagnostic.stage_started.elapsed().as_micros());
    let Response::Success(response) = response else {
        panic!("{response:?}")
    };
    assert_eq!(response.id, RequestId::Integer(id));
    if let MethodResult::Attached { target, .. } = &response.result {
        diagnostic.enter("attached checkpoint");
        let checkpoint_response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(id + 10_000_000),
                call: Method::SessionCheckpoint {
                    target: target.clone(),
                    trace_records: vec![],
                },
            })
            .await;
        let Response::Success(checkpoint) = checkpoint_response else {
            panic!("client checkpoint loading: {checkpoint_response:?}")
        };
        let MethodResult::Checkpoint { checkpoint } = checkpoint.result else {
            panic!("checkpoint")
        };
        view_tracker().record_checkpoint(target, &checkpoint);
        diagnostic.enter("subscribe");
        let subscribe_response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(id + 20_000_000),
                call: Method::SessionSubscribe {
                    target: target.clone(),
                    after_cursor: checkpoint.cursor,
                },
            })
            .await;
        let Response::Success(subscribe_success) = subscribe_response else {
            panic!("subscribe failed: {subscribe_response:?}");
        };
        if let MethodResult::Subscribed {
            target: subscribed_target,
            registration_id,
            after_cursor,
            ..
        } = subscribe_success.result
        {
            view_tracker().record_subscribed(&subscribed_target, &registration_id, after_cursor);
        } else {
            panic!("unexpected subscribe result: {:?}", subscribe_success.result);
        }
    }
    match &response.result {
        MethodResult::Checkpoint { checkpoint } => {
            if let Some(target) = &checkpoint_target {
                view_tracker().record_checkpoint(target, checkpoint);
            }
        }
        MethodResult::Subscribed {
            target,
            registration_id,
            after_cursor,
            ..
        } => {
            view_tracker().record_subscribed(target, registration_id, *after_cursor);
        }
        MethodResult::Detached {} => {
            if let Some(target) = &detach_target {
                view_tracker().remove_target(target);
            }
        }
        _ => {}
    }
    diagnostic.enter("selected fixture read");
    let result = materialize_source_fixture(connection, id, response.result).await;
    let result = if let Some(target) = configuration_target {
        diagnostic.enter("configuration fixture read");
        materialize_configuration_fixture(connection, id, target, result).await
    } else {
        result
    };
    diagnostic.complete = true;
    result
}

async fn materialize_source_fixture(
    connection: &AppServerConnection,
    id: i64,
    result: MethodResult,
) -> MethodResult {
    use base64::Engine;
    let MethodResult::SourceSettings { mut projection } = result else {
        return result;
    };
    if projection.inline.is_none() {
        let mut object = serde_json::Map::new();
        let mut read_id = id + 60_000_000;
        for field in &projection.fields {
            let value = if let Some(value) = &field.value {
                value.clone()
            } else {
                let reference = field.reference.clone().expect("source descriptor");
                let mut bytes = Vec::new();
                let mut offset = 0;
                loop {
                    let Response::Success(response) = connection
                        .handle_request(Request {
                            jsonrpc: JsonRpcVersion::V2,
                            id: RequestId::Integer(read_id),
                            call: Method::SourcesValueRead {
                                target: projection.target.clone(),
                                reference: reference.clone(),
                                offset,
                                max_bytes: 65_536,
                            },
                        })
                        .await
                    else {
                        panic!("fixture source read");
                    };
                    read_id += 1;
                    let MethodResult::SourceValueChunk { chunk } = response.result else {
                        panic!("source chunk");
                    };
                    bytes.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(chunk.data_base64)
                            .unwrap(),
                    );
                    assert!(
                        bytes.len() <= 16 * 1024 * 1024,
                        "explicit fixture source cache bound"
                    );
                    let Some(next) = chunk.next_offset else {
                        break;
                    };
                    assert!(next > offset);
                    offset = next;
                }
                serde_json::from_slice(&bytes).unwrap()
            };
            let serde_json::Value::String(name) = serde_json::to_value(field.name).unwrap() else {
                panic!("field name");
            };
            assert!(object.insert(name, value).is_none());
        }
        projection.inline = Some(Box::new(
            rustx_observation::structural_json::decode(serde_json::Value::Object(object)).unwrap(),
        ));
    }
    MethodResult::SourceSettings { projection }
}

async fn materialize_configuration_fixture(
    connection: &AppServerConnection,
    id: i64,
    target: AttachmentTarget,
    result: MethodResult,
) -> MethodResult {
    use base64::Engine;
    let MethodResult::EffectiveConfiguration { mut projection } = result else {
        return result;
    };
    if projection.inline.is_none() {
        let mut object = serde_json::Map::new();
        let mut read_id = id + 70_000_000;
        for field in &projection.fields {
            let value = if let Some(value) = &field.value {
                value.clone()
            } else {
                let reference = field.reference.clone().expect("configuration descriptor");
                let mut bytes = Vec::new();
                let mut offset = 0;
                loop {
                    let Response::Success(response) = connection
                        .handle_request(Request {
                            jsonrpc: JsonRpcVersion::V2,
                            id: RequestId::Integer(read_id),
                            call: Method::ConfigurationValueRead {
                                target: target.clone(),
                                reference: reference.clone(),
                                offset,
                                max_bytes: 65_536,
                            },
                        })
                        .await
                    else {
                        panic!("fixture configuration read");
                    };
                    read_id += 1;
                    let MethodResult::ConfigurationValueChunk { chunk } = response.result else {
                        panic!("configuration chunk");
                    };
                    bytes.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(chunk.data_base64)
                            .unwrap(),
                    );
                    assert!(bytes.len() <= 16 * 1024 * 1024, "fixture cache bound");
                    let Some(next) = chunk.next_offset else {
                        break;
                    };
                    assert!(next > offset);
                    offset = next;
                }
                serde_json::from_slice(&bytes).unwrap()
            };
            let serde_json::Value::String(name) = serde_json::to_value(field.name).unwrap() else {
                panic!("field name");
            };
            assert!(object.insert(name, value).is_none());
        }
        projection.inline = Some(Box::new(
            rustx_observation::structural_json::decode(serde_json::Value::Object(object)).unwrap(),
        ));
    }
    MethodResult::EffectiveConfiguration { projection }
}

pub(super) async fn read_model_result(
    connection: &AppServerConnection,
    target: &AttachmentTarget,
    result: MethodResult,
) -> Box<crate::model::session::SessionModelView> {
    use base64::Engine as _;
    let MethodResult::DomainPage { page } = result else {
        panic!("model domain page");
    };
    assert_eq!(page.domain, "model");
    assert_eq!(page.total, 1);
    assert!(page.next_offset.is_none());
    assert_eq!(page.items.len(), 1);
    let item_offset = page.items[0].offset;
    let mut bytes = Vec::new();
    let mut offset = 0;
    let mut readable_end = None;
    loop {
        let MethodResult::CheckpointValueChunk { chunk } = call(
            connection,
            46_790,
            Method::ConversationCheckpointValueRead {
                target: target.clone(),
                agent_id: None,
                cut: page.read_cut.clone(),
                domain: page.domain.clone(),
                item_offset,
                path: Vec::new(),
                offset,
                max_bytes: 65_536,
            },
        )
        .await
        else {
            panic!("selected original model value");
        };
        assert_eq!(chunk.cut, page.read_cut);
        assert_eq!(chunk.domain, page.domain);
        assert_eq!(chunk.item_offset, item_offset);
        assert_eq!(chunk.path, [] as [std::string::String; 0]);
        assert_eq!(chunk.offset, offset);
        assert_eq!(
            chunk.representation,
            crate::session_view::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1
        );
        assert!(chunk.bytes_base64.len() <= 87_384);
        let part = base64::engine::general_purpose::STANDARD
            .decode(chunk.bytes_base64)
            .unwrap();
        assert!(!part.is_empty() && part.len() <= 65_536);
        if let Some(end) = readable_end {
            assert_eq!(chunk.readable_end, end);
        } else {
            readable_end = Some(chunk.readable_end);
        }
        let next = offset + u64::try_from(part.len()).unwrap();
        assert!(next <= chunk.readable_end);
        assert!(bytes.len() + part.len() <= 16 * 1024 * 1024);
        bytes.extend(part);
        if let Some(value) = chunk.next_offset {
            assert_eq!(value, next);
            assert!(value > offset && value < chunk.readable_end);
            offset = value;
        } else {
            assert_eq!(next, chunk.readable_end);
            break;
        }
    }
    Box::new(
        rustx_observation::structural_json::decode(serde_json::from_slice(&bytes).unwrap())
            .unwrap(),
    )
}

pub(super) fn read_native_model_result(
    client: &crate::session_view::RuntimeAttachment,
    page: &crate::session_view::checkpoint::CheckpointPage,
) -> crate::model::session::SessionModelView {
    use base64::Engine as _;
    assert_eq!(page.domain, "model");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.total, 1);
    let mut bytes = Vec::new();
    let mut offset = 0;
    let mut end = None;
    loop {
        let response = client.checkpoint_value_read(
            &page.read_cut,
            &page.domain,
            page.items[0].offset,
            &Vec::new(),
            offset,
            65_536,
        );
        let Ok(chunk) = response else {
            panic!("original selected model value: {:?}", response.err());
        };
        assert_eq!(chunk.cut, page.read_cut);
        assert_eq!(chunk.domain, page.domain);
        assert_eq!(chunk.item_offset, page.items[0].offset);
        assert_eq!(chunk.path, [] as [std::string::String; 0]);
        assert_eq!(chunk.offset, offset);
        assert_eq!(
            chunk.representation,
            crate::session_view::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1
        );
        assert!(chunk.bytes_base64.len() <= 87_384);
        let part = base64::engine::general_purpose::STANDARD
            .decode(chunk.bytes_base64)
            .unwrap();
        assert!(!part.is_empty() && part.len() <= 65_536);
        if let Some(original) = end {
            assert_eq!(chunk.readable_end, original);
        } else {
            end = Some(chunk.readable_end);
        }
        let next = offset + part.len() as u64;
        assert!(next <= chunk.readable_end);
        assert!(bytes.len() + part.len() <= 16 * 1024 * 1024);
        bytes.extend(part);
        if let Some(value) = chunk.next_offset {
            assert_eq!(value, next);
            assert!(value > offset && value < chunk.readable_end);
            offset = value;
        } else {
            assert_eq!(next, chunk.readable_end);
            break;
        }
    }
    rustx_observation::structural_json::decode(serde_json::from_slice(&bytes).unwrap()).unwrap()
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ModelCatalogObservation {
    pub models: Vec<CatalogModelObservation>,
}

/// The current finite native catalog header, including its profile continuation facts.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CatalogModelObservation {
    pub model: rustx_declarations::model::catalog::ModelRef,
    pub protocol: rustx_declarations::model::protocol::ModelProtocol,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub context_window: u64,
    pub max_output_tokens: u32,
    pub declared_capabilities: rustx_model::capabilities::ModelCapabilities,
    pub effective_capabilities: rustx_model::capabilities::ModelCapabilities,
    pub profiles: Vec<crate::model::catalog::ModelProfileView>,
    pub default_profile: Option<rustx_declarations::model::catalog::ModelProfileId>,
    pub credential_source: crate::model::catalog::CredentialSourceView,
    pub profile_count: u64,
    pub profiles_deferred: bool,
}

impl PartialEq<crate::model::catalog::ModelCatalogView> for ModelCatalogObservation {
    fn eq(&self, original: &crate::model::catalog::ModelCatalogView) -> bool {
        self.models.len() == original.models.len()
            && self
                .models
                .iter()
                .zip(&original.models)
                .all(|(observed, native)| {
                    observed.model == native.model
                        && observed.protocol == native.protocol
                        && observed.context_window == native.context_window
                        && observed.max_output_tokens == native.max_output_tokens
                        && observed.declared_capabilities == native.declared_capabilities
                        && observed.effective_capabilities == native.effective_capabilities
                        && observed.profiles == native.profiles
                        && observed.default_profile == native.default_profile
                        && observed.credential_source == native.credential_source
                        && observed.profile_count == native.profiles.len() as u64
                        && !observed.profiles_deferred
                })
    }
}

pub(super) fn read_catalog_result(result: MethodResult) -> ModelCatalogObservation {
    let MethodResult::DomainPage { page } = result else {
        panic!("catalog domain page");
    };
    assert_eq!(page.domain, "model_catalog.models");
    assert!(
        page.next_offset.is_none(),
        "this fixture's catalog fits one bounded page"
    );
    assert!(page.items.len() <= 32);
    assert_eq!(page.total, page.items.len() as u64);
    let models = page
        .items
        .into_iter()
        .map(|item| {
            let model: CatalogModelObservation = rustx_observation::structural_json::decode(
                item.value.expect("finite inline catalog fixture header"),
            )
            .expect("current typed catalog header");
            assert!(
                !model.profiles_deferred,
                "this small fixture's complete native profile prefix is advertised inline"
            );
            assert_eq!(model.profile_count, model.profiles.len() as u64);
            assert!(model.profiles.len() <= 32);
            if model.profile_count > 0 {
                let frontier = page
                    .collections
                    .iter()
                    .find(|frontier| {
                        frontier.domain == format!("model_catalog.models.{}.profiles", item.offset)
                    })
                    .expect("actual numeric profile source frontier");
                assert_eq!(frontier.total, model.profile_count);
                assert_eq!(frontier.next_offset, Some(0));
            }
            model
        })
        .collect();
    ModelCatalogObservation { models }
}

pub(super) fn read_native_catalog_result(
    page: crate::session_view::checkpoint::CheckpointPage,
) -> ModelCatalogObservation {
    read_catalog_result(MethodResult::DomainPage { page })
}

async fn read_editor(
    connection: &AppServerConnection,
    locator: crate::app_server::editor_read::EditorLocator,
) -> Vec<crate::local_runtime::session::uploads::UserInputBlock> {
    use base64::Engine;
    let mut content = vec![];
    let mut block_index = 0;
    let mut offset = 0;
    let mut bytes = vec![];
    loop {
        let MethodResult::EditorPage { page } = call(
            connection,
            30_000_000,
            Method::SessionEditorRead {
                locator: locator.clone(),
                block_index,
                offset,
                max_bytes: 65_536,
            },
        )
        .await
        else {
            panic!("editor read")
        };
        if let Some(chunk) = page.chunk {
            bytes.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(chunk.data_base64)
                    .unwrap(),
            );
            if let Some(next) = chunk.next_offset {
                offset = next;
                continue;
            }
            content.push(
                crate::local_runtime::session::uploads::UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: String::from_utf8(std::mem::take(&mut bytes)).unwrap(),
                    },
                ),
            );
        }
        if let Some(upload) = page.upload {
            content.push(crate::local_runtime::session::uploads::UserInputBlock::Upload(upload));
        }
        let Some(next) = page.next_block else {
            break;
        };
        block_index = next;
        offset = 0;
    }
    content
}

pub(super) async fn initialize(connection: &AppServerConnection) {
    call(
        connection,
        0,
        Method::Initialize(InitializeParams {
            protocol_version: crate::app_server::protocol::APP_SERVER_PROTOCOL_VERSION,
            client: ClientIdentity {
                name: "scripted".into(),
                version: "1".into(),
            },
            presentation: PresentationCapabilities::default(),
        }),
    )
    .await;
}

async fn rejected(connection: &AppServerConnection, method: Method) -> ErrorData {
    rejected_with_id(connection, 999, method).await
}

async fn rejected_with_id(connection: &AppServerConnection, id: i64, method: Method) -> ErrorData {
    let response = connection
        .handle_request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(id),
            call: method,
        })
        .await;
    let Response::Failure(Failure {
        error: RpcError {
            data: Some(data), ..
        },
        ..
    }) = response
    else {
        panic!("expected typed rejection, got {response:?}")
    };
    data
}

async fn attach_session(
    connection: &AppServerConnection,
    session: &crate::local_runtime::session::SessionSnapshot,
) -> AttachmentTarget {
    let MethodResult::Attached { target, .. } = call(
        connection,
        300,
        Method::SessionAttach {
            thread_id: session.active_conversation_id.clone(),
        },
    )
    .await
    else {
        panic!("attached")
    };
    target
}

pub(super) async fn attach(
    connection: &AppServerConnection,
    f: &Fixture,
    index: usize,
) -> AttachmentTarget {
    let MethodResult::Attached { target, .. } = call(
        connection,
        10 + i64::try_from(index).unwrap(),
        Method::SessionAttach {
            thread_id: f
                .manager
                .session_controller()
                .read_session(&f.sessions[index].id)
                .await
                .unwrap()
                .active_conversation_id,
        },
    )
    .await
    else {
        panic!("attached")
    };
    target
}

async fn write_profiles(
    connection: &AppServerConnection,
    id: i64,
    default: &str,
    profiles: &[(&str, serde_json::Value)],
) {
    use crate::local_runtime::configuration::settings::{
        ConfigMutation, SourceMutation, SourceTarget,
    };
    use rustx_declarations::model::catalog::ModelProfileId;
    let MethodResult::SourceSettings { projection, .. } = call(
        connection,
        id,
        Method::SourcesRead {
            target: SourceTarget::User,
        },
    )
    .await
    else {
        panic!("source settings")
    };
    let projection = projection.inline.expect("bounded fixture source");
    let mut model = projection
        .user
        .authored
        .as_ref()
        .unwrap()
        .models
        .as_ref()
        .unwrap()["local/a"]
        .clone();
    model.request_params = None;
    model.default_profile = Some(ModelProfileId::new(default));
    model.profiles = Some(
        profiles
            .iter()
            .map(|(name, params)| {
                (
                    ModelProfileId::new(*name),
                    crate::model::authoring::Profile {
                        request_params: crate::toml_authoring::AuthoredRequestParams(
                            serde_json::from_value(params.clone()).unwrap(),
                        ),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    let MethodResult::SourcesWritten { .. } = call(
        connection,
        id + 1,
        Method::SourcesWrite {
            execution_session: None,
            target: SourceTarget::User,
            expected_revision: projection.user.revision,
            mutation: SourceMutation::Config {
                mutation: ConfigMutation::Model {
                    id: "local/a".into(),
                    authored: Some(model),
                },
            },
        },
    )
    .await
    else {
        panic!("confirmed native source-write receipt")
    };
}

async fn refusal(connection: &AppServerConnection, id: i64, call: Method) -> ErrorData {
    let response = connection
        .handle_request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(id),
            call,
        })
        .await;
    let Response::Failure(Failure {
        error: RpcError {
            data: Some(data), ..
        },
        ..
    }) = response
    else {
        panic!("{response:?}")
    };
    data
}

pub(super) fn wire_text(text: &str) -> Vec<UserInputBlock> {
    vec![UserInputBlock::Text(
        rustx_transcript::message::content::TextBlock { text: text.into() },
    )]
}

pub(super) struct AttemptCompletion {
    runtime: crate::runtime::SessionDriver,
    after: u64,
    target: AttachmentTarget,
    host: std::sync::Weak<crate::session_view::host::ClientInner>,
}

struct AttemptCompletionDiagnostic<'a> {
    completion: &'a AttemptCompletion,
    started: std::time::Instant,
    stage: &'static str,
    receipt_ordinal: Option<u64>,
    last_cursor: Option<crate::session_view::ViewCursor>,
    complete: bool,
}

impl Drop for AttemptCompletionDiagnostic<'_> {
    fn drop(&mut self) {
        if !self.complete {
            let source = self.completion.host.upgrade().map_or_else(
                || "host released".into(),
                |host| host.projection_source_debug(),
            );
            eprintln!(
                "incomplete fixture attempt: stage={} elapsed_us={} captured_after={} current_ordinal={} has_current_attempt={} receipt_ordinal={:?} last_cursor={:?} source={source:.4096}",
                self.stage,
                self.started.elapsed().as_micros(),
                self.completion.after,
                self.completion.runtime.settlement_ordinal_for_test(),
                self.completion.runtime.has_current_attempt(),
                self.receipt_ordinal,
                self.last_cursor,
            );
        }
    }
}

impl AttemptCompletion {
    pub(super) fn capture(fixture: &Fixture, target: &AttachmentTarget) -> Self {
        let runtime = fixture
            .manager
            .configuration_runtime(&target.session_id)
            .unwrap();
        Self {
            after: runtime.settlement_ordinal_for_test(),
            runtime,
            target: target.clone(),
            host: fixture
                .manager
                .configuration_host(&target.session_id)
                .unwrap()
                .weak_inner(),
        }
    }

    pub(super) async fn observed(
        self,
        connection: &AppServerConnection,
        expected: &AttachmentTarget,
    ) {
        let mut diagnostic = AttemptCompletionDiagnostic {
            completion: &self,
            started: std::time::Instant::now(),
            stage: "native handoff",
            receipt_ordinal: None,
            last_cursor: None,
            complete: false,
        };
        assert_eq!(expected.session_id, self.target.session_id);
        assert_eq!(expected.conversation_id, self.target.conversation_id);
        assert_eq!(
            expected.runtime_incarnation,
            self.target.runtime_incarnation
        );
        let receipt = self.runtime.attempt_settlement(self.after).await;
        diagnostic.receipt_ordinal = Some(receipt.ordinal);
        diagnostic.stage = "display publication";
        assert_eq!(receipt.ordinal, self.after + 1, "exact next native handoff");
        let mut last_cursor = None;
        loop {
            let notification = connection.next_notification().await.notification;
            match &notification {
                NotificationMethod::ObservationUnavailable { target, .. }
                | NotificationMethod::Closed { target }
                    if target == expected =>
                {
                    panic!(
                        "native settlement publication failed: receipt={receipt:?}, captured_after={}, last_cursor={last_cursor:?}, notification={notification:?}",
                        self.after,
                    );
                }
                _ => {}
            }
            let Ok((_, target, view)) = resolve_view(notification) else {
                continue;
            };
            if &target != expected {
                continue;
            }
            last_cursor = Some(view.cursor);
            diagnostic.last_cursor = last_cursor;
            assert_eq!(view.snapshot.conversation_id, target.conversation_id);
            if view.snapshot.attempt.as_ref().is_some_and(|attempt| {
                attempt.attempt_id.as_ref() == Some(&receipt.attempt_id)
                    && matches!(
                        attempt.phase,
                        crate::session_view::snapshot::ViewAttemptPhase::Settled { .. }
                    )
            }) {
                diagnostic.complete = true;
                return;
            }
        }
    }
}

#[path = "child_delivery.rs"]
pub(super) mod child_delivery;

#[path = "live_model.rs"]
mod live_model;

pub(crate) use live_model::live_model_child_inheritance_boundary_scenario;
