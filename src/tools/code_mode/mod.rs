use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use rustx_code_mode_protocol::{HostMessage, MAX_OUTPUT_BYTES, Output, Reply, Request, RequestId};
use rustx_types::tools::invocation::{ProgrammaticInvocationResult, ProgrammaticResultContent};
use serde_json::{Value, json};

use crate::runtime::identity::{ArtifactId, ToolId};
use crate::tools::deadline::ForegroundPolicy;
use crate::tools::executor::{
    ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistration,
};
use crate::tools::invocation::{
    InvocationControlFailure, LeafInvocationError, NativeInvocationFact,
    ProgrammaticInvocationScope,
};
use crate::tools::native::support::failed_result;
use crate::tools::types::{
    ToolCancellationPhase, ToolDefinition, ToolExecutionPolicy, ToolExecutionStatus,
    ToolInvocation, ToolInvocationId, ToolOrigin, ToolReplayPolicy, ToolResultContent,
};

mod bridge;
#[cfg(all(test, feature = "mcp-fixture"))]
mod catalog_invalidation_tests;
mod directory;
mod process;

use bridge::{Response, Run, Stop};
pub(crate) use directory::Directory;
use directory::diagnostic;

pub(crate) const NAME: &str = "code_mode";
pub(crate) const TOOL_ID: &str = "tool-code_mode";

pub(crate) fn is_wrapper(definition: &ToolDefinition) -> bool {
    definition.id.as_str() == TOOL_ID && definition.origin == ToolOrigin::Builtin
}

pub(crate) fn is_wrapper_id(id: &ToolId) -> bool {
    id.as_str() == TOOL_ID
}

pub(crate) type FactSink<'a> = dyn Fn(&ToolInvocationId, &ToolId, NativeInvocationFact) -> Result<(), InvocationControlFailure>
    + Send
    + Sync
    + 'a;

#[derive(Clone, Copy)]
pub(crate) struct InvocationContext<'a> {
    pub directory: &'a Directory,
    pub emit: &'a FactSink<'a>,
    pub control_failure: &'a OnceLock<String>,
}

pub(crate) fn registration() -> ToolRegistration {
    ToolRegistration::from_parts(
        ToolDefinition {
            id: ToolId::new(TOOL_ID),
            name: NAME.into(),
            description: "Run an async JavaScript function body with authorized MCP tools. Use sources() to list sources, api({source, query?, cursor?}) for tool names, api({source, tool}) for schemas, and tools.call({source, tool}, args) for typed results. For projection 'referenced', call tools.readResult({artifact_id: result.original.artifact_id, byte_offset: 0}) and concatenate page.text, continuing at page.next_byte_offset until null to recover the complete MCP JSON. Use text(value), image(ref), or return to select output.".into(),
            input_schema: json!({
                "type":"object",
                "properties":{"code":{"type":"string"}},
                "required":["code"],
                "additionalProperties":false
            }).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        },
        Arc::new(Executor),
        |arguments| Ok(arguments.clone()),
        ForegroundPolicy::RuntimeComposite,
        None,
        BTreeMap::new(),
    )
}

struct Executor;

impl ToolExecutor for Executor {
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        mut invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let Some(Value::String(code)) =
                    invocation.arguments.get_mut("code").map(Value::take)
                else {
                    return failed_result("Code Mode requires a code string");
                };
                let (Some(authority), Some(program)) = (
                    context.code_mode,
                    ProgrammaticInvocationScope::new(&context),
                ) else {
                    return failed_result("Code Mode invocation authority is unavailable");
                };
                let control_failure = |reason: &str| {
                    let _ = authority.control_failure.set(reason.to_owned());
                };
                let artifacts = InvocationArtifacts::new(context.artifacts);
                let request = |id, request| {
                    let artifacts = &artifacts;
                    let program = &program;
                    let control_failure = &control_failure;
                    Box::pin(handle_request(
                        authority,
                        program,
                        id,
                        request,
                        artifacts,
                        control_failure,
                    )) as futures_util::future::BoxFuture<'_, _>
                };
                let stop_children = |cause| program.stop(cause);
                let mut output = Projection {
                    remaining: MAX_OUTPUT_BYTES,
                    content: Vec::new(),
                };
                let terminal = Run {
                    executable: process::executable(),
                    code,
                    cancellation: &context.cancellation,
                    child_cancellation: program.cancellation(),
                    request: &request,
                    stop_children: &stop_children,
                    #[cfg(test)]
                    write_pending: None,
                }
                .execute(|value| output.append(value, &artifacts.images))
                .await;
                let status = match terminal {
                    Stop::Finished => ToolExecutionStatus::Success,
                    Stop::Failed(error) => ToolExecutionStatus::Failed {
                        error: diagnostic("script_failed", error).message,
                    },
                    Stop::Cancelled(cause) => match cause {
                        crate::tools::deadline::ToolCancellationCause::Attempt(reason) => {
                            ToolExecutionStatus::Cancelled {
                                reason,
                                phase: ToolCancellationPhase::DuringExecution,
                            }
                        }
                        crate::tools::deadline::ToolCancellationCause::Deadline(_) => {
                            ToolExecutionStatus::TimedOut
                        }
                    },
                    Stop::Unknown(detail) => ToolExecutionStatus::OutcomeUnknown { detail },
                    Stop::Control(reason) => {
                        control_failure(&reason);
                        ToolExecutionStatus::Failed { error: reason }
                    }
                };
                let mut result = crate::tools::invocation::terminal(status);
                result.content = output.content;
                result
            }),
            cancellation,
        )
    }
}

/// A script can only read originals returned by its own calls. Image output
/// authority and JSON read authority are deliberately separate.
struct InvocationArtifacts<'a> {
    store: &'a crate::tools::ArtifactStore,
    images: Mutex<BTreeSet<ArtifactId>>,
    originals: Mutex<BTreeSet<ArtifactId>>,
}

impl<'a> InvocationArtifacts<'a> {
    fn new(store: &'a crate::tools::ArtifactStore) -> Self {
        Self {
            store,
            images: Mutex::default(),
            originals: Mutex::default(),
        }
    }

    async fn read_result(
        &self,
        id: String,
        offset: u64,
    ) -> Result<Value, rustx_code_mode_protocol::HostError> {
        let id = ArtifactId::new(id);
        if !self
            .originals
            .lock()
            .expect("Code Mode result references")
            .contains(&id)
        {
            return Err(diagnostic(
                "unknown_result",
                "result was not returned to this invocation",
            ));
        }
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let reader = crate::tools::ArtifactStore::open_owned_reader(
                store.root(),
                store.conversation_id(),
                &id,
            )
            .map_err(|_| diagnostic("result_unavailable", "cannot open the sealed result"))?;
            let bytes = reader.read_range(offset, 64 * 1024).map_err(|_| {
                diagnostic(
                    "result_unavailable",
                    "cannot read the requested result range",
                )
            })?;
            // A page may end inside a scalar. Leave its bytes for the next read.
            let text = match std::str::from_utf8(&bytes) {
                Ok(text) => text,
                Err(error)
                    if error.error_len().is_none()
                        && error.valid_up_to() > 0
                        && offset + (bytes.len() as u64) < reader.len =>
                {
                    std::str::from_utf8(&bytes[..error.valid_up_to()]).expect("valid prefix")
                }
                Err(_) => {
                    return Err(diagnostic(
                        "invalid_result_offset",
                        "expected a UTF-8 byte boundary",
                    ));
                }
            };
            let end = offset + text.len() as u64;
            Ok(json!({"text": text, "next_byte_offset": (end < reader.len).then_some(end)}))
        })
        .await
        .map_err(|_| diagnostic("result_unavailable", "result reader stopped"))?
    }
}

async fn handle_request(
    authority: InvocationContext<'_>,
    program: &ProgrammaticInvocationScope<'_>,
    id: RequestId,
    request: Request,
    artifacts: &InvocationArtifacts<'_>,
    control_failure: &(dyn Fn(&str) + Send + Sync),
) -> Response {
    let cancellation = program.cancellation();
    let directory = authority.directory;
    let reply = match request {
        Request::ReadResult {
            artifact_id,
            byte_offset,
        } => artifacts.read_result(artifact_id, byte_offset).await,
        Request::Sources { cursor } => directory.sources(cursor.as_deref()),
        Request::SearchTools {
            source,
            query,
            cursor,
        } => {
            directory
                .search(&source, query.as_deref(), cursor.as_deref(), cancellation)
                .await
        }
        Request::DescribeTool { reference } => directory.describe(&reference, cancellation).await,
        Request::Call {
            reference,
            arguments,
        } => {
            let (registration, display) = match directory.resolve(&reference, cancellation).await {
                Ok(resolved) => resolved,
                Err(error) => return reject(error),
            };
            let emit = |id: &ToolInvocationId, tool_id: &ToolId, fact| {
                let fact = match fact {
                    NativeInvocationFact::Prepared {
                        arguments_digest, ..
                    } => NativeInvocationFact::Prepared {
                        tool_name: reference.tool.clone(),
                        arguments_digest,
                        display: Some(Box::new(display.clone())),
                    },
                    other => other,
                };
                (authority.emit)(id, tool_id, fact)
            };
            let arguments = Value::Object(arguments);
            let result = program
                .invoke_leaf(
                    std::slice::from_ref(&registration),
                    &registration.definition,
                    &arguments,
                    id,
                    &emit,
                    control_failure,
                )
                .await;
            match result {
                Ok(result) => match project_call_result(result, artifacts) {
                    Ok(value) => Ok(value),
                    Err(stop) => return Response::Stop(stop),
                },
                Err(LeafInvocationError::Control(
                    InvocationControlFailure::Authority(reason)
                    | InvocationControlFailure::TerminalityUnproven(reason),
                )) => return Response::Stop(Stop::Control(reason)),
                Err(
                    LeafInvocationError::Unavailable(reason)
                    | LeafInvocationError::Rejected(reason),
                ) => Err(diagnostic("invocation_rejected", reason)),
            }
        }
    };
    let reply = match reply {
        Ok(value) => Reply::Fulfilled { value },
        Err(error) => return reject(error),
    };
    let message = HostMessage::Reply { id, reply };
    if rustx_code_mode_protocol::encode_host(&message).is_err() {
        return Response::Reply(Reply::Rejected {
            error: diagnostic(
                "item_too_large",
                "response exceeds the Code Mode bridge frame limit",
            ),
        });
    }
    let HostMessage::Reply { reply, .. } = message else {
        unreachable!()
    };
    Response::Reply(reply)
}

fn project_call_result(
    result: ProgrammaticInvocationResult,
    artifacts: &InvocationArtifacts<'_>,
) -> Result<Value, Stop> {
    if let ToolExecutionStatus::OutcomeUnknown { detail } = result.status {
        return Err(Stop::Unknown(detail));
    }
    if let ProgrammaticResultContent::Complete { content, .. } = &result.output {
        let mut allowed = artifacts.images.lock().expect("Code Mode image references");
        for item in content {
            if let ToolResultContent::Image(image) = item {
                allowed.insert(image.artifact_id.clone());
            }
        }
    }
    if let ProgrammaticResultContent::Referenced { original } = &result.output {
        artifacts
            .originals
            .lock()
            .expect("Code Mode result references")
            .insert(original.artifact_id.clone());
    }
    Ok(serde_json::to_value(result).expect("typed invocation result is JSON"))
}

#[tokio::test]
async fn result_pages_follow_scalar_boundaries_and_expire_with_the_invocation() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::tools::ArtifactStore::new(
        crate::runtime::identity::ConversationId::generate(),
        directory.path(),
    )
    .unwrap();
    let artifacts = InvocationArtifacts::new(&store);
    let expected = format!("\"{}🦀{}\"", "x".repeat(65_534), "y".repeat(90_000));
    let original = crate::tools::artifacts::result_json(&store, "result.json", |writer| {
        writer.write_all(expected.as_bytes())
    })
    .unwrap();
    let id = original.artifact_id.to_string();
    assert!(artifacts.read_result(id.clone(), 0).await.is_err());
    let result = ProgrammaticInvocationResult {
        status: ToolExecutionStatus::Success,
        settlement: rustx_types::tools::deadline::ToolSettlementCertainty::Confirmed,
        is_error: None,
        managed_output: None,
        output: ProgrammaticResultContent::Referenced { original },
    };
    let reply =
        project_call_result(result, &artifacts).unwrap_or_else(|_| panic!("projection failed"));
    assert_eq!(reply["projection"], "referenced");
    assert_eq!(reply["original"]["artifact_id"], id);
    let mut offset = 0;
    let mut recovered = String::new();
    loop {
        let page = artifacts.read_result(id.clone(), offset).await.unwrap();
        let text = page["text"].as_str().unwrap();
        assert!(!text.is_empty() && text.len() <= 65_536);
        recovered.push_str(text);
        let Some(next) = page["next_byte_offset"].as_u64() else {
            break;
        };
        assert_eq!(next, offset + text.len() as u64);
        offset = next;
    }
    assert_eq!(recovered, expected);
    assert!(artifacts.read_result(id.clone(), 65_536).await.is_err());
    assert!(artifacts.read_result(id.clone(), u64::MAX).await.is_err());
    assert!(
        InvocationArtifacts::new(&store)
            .read_result(id, 0)
            .await
            .is_err()
    );
}

#[test]
fn image_authority_covers_every_complete_reply_and_expires_with_the_invocation() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::tools::ArtifactStore::new(
        crate::runtime::identity::ConversationId::generate(),
        directory.path(),
    )
    .unwrap();
    let artifacts = InvocationArtifacts::new(&store);
    for batch in 0..17 {
        let content = (0..256)
            .map(|index| {
                ToolResultContent::Image(crate::message::content::ImageReference {
                    artifact_id: ArtifactId::new(format!("image-{}", batch * 256 + index)),
                    alt: None,
                })
            })
            .collect();
        let result = ProgrammaticInvocationResult {
            status: ToolExecutionStatus::Success,
            settlement: rustx_types::tools::deadline::ToolSettlementCertainty::Confirmed,
            is_error: None,
            managed_output: None,
            output: ProgrammaticResultContent::Complete {
                content,
                structured_content: None,
            },
        };
        assert!(project_call_result(result, &artifacts).is_ok());
    }
    let image = || Output::Image {
        reference: rustx_code_mode_protocol::ImageRef {
            artifact_id: "image-4096".into(),
            alt: None,
        },
    };
    let mut projection = Projection {
        remaining: 128,
        content: Vec::new(),
    };
    projection.append(image(), &artifacts.images).unwrap();
    assert!(
        projection
            .append(image(), &Mutex::new(BTreeSet::new()))
            .is_err()
    );
    assert_eq!(projection.content.len(), 1);
}

fn reject(error: rustx_code_mode_protocol::HostError) -> Response {
    if error.code == "local_terminality_unproven" {
        Response::Stop(Stop::Control(error.message))
    } else {
        Response::Reply(Reply::Rejected { error })
    }
}

struct Projection {
    remaining: usize,
    content: Vec<ToolResultContent>,
}

impl Projection {
    fn append(
        &mut self,
        output: Output,
        images: &Mutex<BTreeSet<ArtifactId>>,
    ) -> Result<(), String> {
        let error = || "Code Mode model output budget exhausted".to_owned();
        let (size, content) = match output {
            Output::Text { value } | Output::Return { value } => {
                let text = match value {
                    Value::String(text) => text,
                    value => String::from_utf8(
                        rustx_bounded_json::encode_capped_bytes(&value, self.remaining)
                            .map_err(|_| error())?,
                    )
                    .expect("JSON is UTF-8"),
                };
                (
                    text.len(),
                    ToolResultContent::Text(crate::message::content::TextBlock { text }),
                )
            }
            Output::Image { reference } => {
                let artifact_id = ArtifactId::new(reference.artifact_id);
                if !images
                    .lock()
                    .expect("Code Mode image references")
                    .contains(&artifact_id)
                {
                    return Err(
                        "image reference did not come from this Code Mode invocation".into(),
                    );
                }
                let size =
                    artifact_id.as_str().len() + reference.alt.as_ref().map_or(0, String::len);
                (
                    size,
                    ToolResultContent::Image(crate::message::content::ImageReference {
                        artifact_id,
                        alt: reference.alt,
                    }),
                )
            }
        };
        self.remaining = self.remaining.checked_sub(size + 1).ok_or_else(error)?;
        self.content.push(content);
        Ok(())
    }
}
