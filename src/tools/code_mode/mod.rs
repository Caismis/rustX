use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};

use rustx_code_mode_protocol::{HostMessage, MAX_OUTPUT_BYTES, Output, Reply, Request};
use serde_json::{Value, json};

use crate::runtime::identity::{ArtifactId, ToolId};
use crate::tools::deadline::{
    DEFAULT_TOOL_HARD_DEADLINE, ForegroundPolicy, ToolExecutionDeadlinePolicy,
};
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
            description: "Run an async JavaScript function body with authorized MCP tools. Use sources() to list sources, api({source, query?, cursor?}) for tool names, api({source, tool}) for schemas, and tools.call({source, tool}, args) for complete typed results. Use text(value), image(ref), or return to select output.".into(),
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
        ForegroundPolicy::Composite {
            total: ToolExecutionDeadlinePolicy::new(DEFAULT_TOOL_HARD_DEADLINE, None),
        },
        None,
        Default::default(),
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
                let images = Mutex::new(BTreeSet::new());
                let request = |request| {
                    let images = &images;
                    let program = &program;
                    let control_failure = &control_failure;
                    Box::pin(handle_request(
                        authority,
                        program,
                        request,
                        images,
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
                .execute(|value| output.append(value, &images))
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

async fn handle_request(
    authority: InvocationContext<'_>,
    program: &ProgrammaticInvocationScope<'_>,
    request: Request,
    images: &Mutex<BTreeSet<ArtifactId>>,
    control_failure: &(dyn Fn(&str) + Send + Sync),
) -> Response {
    let cancellation = program.cancellation();
    let directory = authority.directory;
    let reply = match request {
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
                    &emit,
                    control_failure,
                )
                .await;
            match result {
                Ok(mut result) => {
                    if let ToolExecutionStatus::OutcomeUnknown { detail } = result.status {
                        return Response::Stop(Stop::Unknown(detail));
                    }
                    if let crate::tools::invocation::ProgrammaticResultContent::Complete {
                        content,
                        ..
                    } = &result.output
                    {
                        let mut allowed = images.lock().expect("Code Mode image references");
                        for item in content {
                            if let ToolResultContent::Image(image) = item
                                && allowed.len() < 4096
                            {
                                allowed.insert(image.artifact_id.clone());
                            }
                        }
                    }
                    let mut value =
                        serde_json::to_value(&result).expect("typed invocation result is JSON");
                    let exceeds_frame = rustx_bounded_json::encode_capped_bytes(
                        &value,
                        rustx_code_mode_protocol::MAX_RECORD_BYTES - 128,
                    )
                    .is_err();
                    if exceeds_frame {
                        result.output = crate::tools::invocation::ProgrammaticResultContent::ProgrammaticResultTooLarge;
                        value =
                            serde_json::to_value(result).expect("typed invocation result is JSON");
                    }
                    Ok(value)
                }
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
    let message = HostMessage::Reply {
        id: u32::MAX,
        reply,
    };
    if bridge::result_too_large(&message) {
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
