use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use rustx_code_mode_protocol::{Reply, Request};
use rustx_types::tools::invocation::{ProgrammaticInvocationResult, ProgrammaticResultContent};
use serde_json::{Value, json};

use crate::runtime::identity::ToolId;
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
mod input;
mod plan;
mod process;
mod projection;
mod replay;
pub(crate) mod store;
pub(crate) use plan::inspect;

use bridge::{Response, Run, Stop};
pub(crate) use directory::Directory;
use directory::diagnostic;

pub(crate) const NAME: &str = "codemode";
pub(crate) use rustx_types::tools::types::CODE_MODE_TOOL_ID as TOOL_ID;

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
    pub store: store::Invocation<'a>,
    pub journal: &'a Arc<dyn crate::durable::ConversationStore>,
    pub turn: u32,
    pub directory: &'a Directory,
    pub capability: &'a crate::capabilities::AttemptCapabilityLease,
    pub review: crate::tools::invocation::Review,
    pub emit: &'a FactSink<'a>,
    pub control_failure: &'a OnceLock<String>,
}

pub(crate) fn registration() -> ToolRegistration {
    ToolRegistration::from_parts(
        ToolDefinition {
            id: ToolId::new(TOOL_ID),
            name: NAME.into(),
            output_schema: None,
            description: "Run an isolated async JavaScript body. Use return await api('namespace') for signatures or return await searchTools('query') for matches. api() resolves to documentation text. searchTools, describeTool and describeNamespace are separate global functions. ALL_TOOLS is an array. Invoke const result = await tools.name({...}); return result; Use text(value) for intermediate results, image(value) for images or console.log for debugging. There is no emit(). Output important results before later steps that might fail. Check completed calls before retrying. store(key,value) and load(key) share JSON after success. exit() ends the script. Optional first line // @options: {\"max_output_tokens\":10000,\"timeout_seconds\":60}. The script timeout bounds work the script still owns, including nested calls. Only the outer elevation_reason requests human approval of the complete script. Failures do not undo external actions.".into(),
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
                let Some(authority) = context.code_mode else {
                    return failed_result("Code Mode invocation authority is unavailable");
                };
                let Some(program) = ProgrammaticInvocationScope::new(&context, authority.review)
                else {
                    return failed_result("Code Mode invocation authority is unavailable");
                };
                let control_failure = |reason: &str| {
                    let _ = authority.control_failure.set(reason.to_owned());
                };
                let started = std::time::Instant::now();
                let options = match rustx_code_mode_protocol::parse_options(&code) {
                    Ok(options) => options,
                    Err(reason) => return failed_result(reason),
                };
                let mut output = projection::Projection::new(options.max_output_tokens);
                let mut controller = match replay::Replay::start(
                    authority,
                    &program,
                    &context,
                    &mut output,
                    &code,
                    options.timeout,
                ) {
                    Ok(controller) => controller,
                    Err(Stop::Control(reason)) => {
                        control_failure(&reason);
                        return failed_result(reason);
                    }
                    Err(Stop::Failed(reason)) => {
                        let mut result = failed_result(reason);
                        output.finish(&context, &mut result).await;
                        return result;
                    }
                    Err(_) => return failed_result("Code Mode admission failed"),
                };
                if let Some((result, delta)) = controller.candidate.take() {
                    if let Some(delta) = delta
                        && let Err(error) = authority.store.stage(delta)
                    {
                        return failed_result(error);
                    }
                    return *result;
                }
                let controller = &controller;
                let program = &program;
                let control = &control_failure;
                let request = |id, request| {
                    Box::pin(dispatch_request(
                        authority, program, controller, id, request, control,
                    )) as futures_util::future::BoxFuture<'_, _>
                };
                let stop_children = |cause| program.stop(cause);
                let terminal = match controller.verify_pending() {
                    Err(stop) => stop,
                    Ok(()) => {
                        Run {
                            environment: controller.environment,
                            controller,
                            store: authority.store.snapshot(),
                            executable: process::executable(),
                            code,
                            cancellation: &context.cancellation,
                            child_cancellation: program.cancellation(),
                            request: &request,
                            stop_children: &stop_children,
                            #[cfg(test)]
                            write_pending: None,
                        }
                        .execute(|value| match controller.output(&value) {
                            Ok(true) => output.append(value),
                            Ok(false) => Ok(()),
                            Err(Stop::Control(reason)) => {
                                control_failure(&reason);
                                Err(reason)
                            }
                            Err(_) => Err("Code Mode replay output diverged".into()),
                        })
                        .await
                    }
                };
                finish_script(
                    authority, &context, program, controller, terminal, output, started,
                )
                .await
            }),
            cancellation,
        )
    }
}

async fn finish_script(
    authority: InvocationContext<'_>,
    context: &ToolExecutionContext<'_>,
    program: &ProgrammaticInvocationScope<'_>,
    controller: &replay::Replay<'_>,
    terminal: Stop,
    output: projection::Projection,
    started: std::time::Instant,
) -> crate::tools::types::ToolExecutionResult {
    let control_failure = |reason: &str| {
        let _ = authority.control_failure.set(reason.to_owned());
    };
    let mut overlay = None;
    let status = match terminal {
        Stop::Finished(changes) => {
            overlay = Some(changes);
            ToolExecutionStatus::Success
        }
        Stop::CapacityUnavailable => ToolExecutionStatus::Failed {
            error: "Code Mode worker capacity unavailable".into(),
        },
        Stop::Failed(error) => ToolExecutionStatus::Failed {
            error: diagnostic("script_failed", error).message,
        },
        Stop::Cancelled(cause) => cancellation_status(cause),
        Stop::Unknown(detail) => ToolExecutionStatus::OutcomeUnknown { detail },
        Stop::Control(reason) => {
            control_failure(&reason);
            ToolExecutionStatus::Failed { error: reason }
        }
    };
    let mut result = crate::tools::invocation::terminal(status);
    result.deliveries = program.take_deliveries();
    output.finish(context, &mut result).await;
    if result.status == ToolExecutionStatus::Success
        && let Some(changes) = overlay.clone()
        && let Err(error) = authority.store.stage(changes)
    {
        result.status = ToolExecutionStatus::Failed { error };
    }
    let header = if result.status == ToolExecutionStatus::Success {
        String::new()
    } else {
        let summary = match controller.summary() {
            Ok(text) => text,
            Err(Stop::Control(reason)) => {
                control_failure(&reason);
                String::new()
            }
            Err(_) => String::new(),
        };
        format!("Script failed. Store changes were discarded.\n{summary}")
    };
    result.content.insert(
        0,
        ToolResultContent::Text(crate::message::content::TextBlock {
            text: format!(
                "{header}Wall time: {:.3} seconds\nOutput:",
                started.elapsed().as_secs_f64()
            ),
        }),
    );
    if authority.control_failure.get().is_none()
        && let Err(Stop::Control(reason)) = controller.candidate(&result, overlay)
    {
        control_failure(&reason);
    }
    result
}

fn cancellation_status(
    cause: crate::tools::deadline::ToolCancellationCause,
) -> ToolExecutionStatus {
    use crate::tools::deadline::ToolCancellationCause;
    match cause {
        ToolCancellationCause::Attempt(reason) => ToolExecutionStatus::Cancelled {
            reason,
            phase: ToolCancellationPhase::DuringExecution,
        },
        ToolCancellationCause::Deadline(_) => ToolExecutionStatus::TimedOut,
    }
}

async fn dispatch_request(
    authority: InvocationContext<'_>,
    program: &ProgrammaticInvocationScope<'_>,
    controller: &replay::Replay<'_>,
    id: u32,
    request: Request,
    control: &(dyn Fn(&str) + Send + Sync),
) -> Response {
    match controller.receipt(id) {
        Ok(Some(reply)) => return Response::Reply(reply),
        Err(stop) => return Response::Stop(stop),
        Ok(None) => {}
    }
    let response = Box::pin(controller.wait(id).scope(handle_request(
        authority, program, controller, id, request, control,
    )))
    .await;
    let Response::Reply(reply) = response else {
        return response;
    };
    let reply = bridge::bounded_reply(reply);
    match controller.ready(id, &reply) {
        Ok(()) => Response::Reply(reply),
        Err(stop) => Response::Stop(stop),
    }
}

async fn handle_request(
    authority: InvocationContext<'_>,
    program: &ProgrammaticInvocationScope<'_>,
    controller: &replay::Replay<'_>,
    sequence: u32,
    request: Request,
    control_failure: &(dyn Fn(&str) + Send + Sync),
) -> Response {
    let cancellation = program.cancellation();
    let directory = authority.directory;
    let reply = match request {
        Request::Discover { method, arguments } => {
            directory.discover(method, arguments, cancellation).await
        }
        Request::Call { path, arguments } => {
            let (registration, display) = match directory.resolve(&path, cancellation).await {
                Ok(resolved) => resolved,
                Err(error) => return reject(error),
            };
            let emit = |id: &ToolInvocationId, tool_id: &ToolId, fact| {
                let fact = match fact {
                    NativeInvocationFact::Prepared {
                        arguments_digest,
                        arguments,
                        ..
                    } => NativeInvocationFact::Prepared {
                        tool_name: registration.definition.source_local_name().to_owned(),
                        arguments_digest,
                        arguments,
                        display: Some(Box::new(display.clone())),
                    },
                    other => other,
                };
                if controller.reattaching(sequence)
                    && matches!(
                        fact,
                        NativeInvocationFact::Started | NativeInvocationFact::Prepared { .. }
                    )
                {
                    return Ok(());
                }
                controller.native(sequence, &registration.definition.name, &fact)?;
                (authority.emit)(id, tool_id, fact)
            };
            let arguments = Value::Object(arguments);
            let result = program
                .invoke_leaf(
                    sequence,
                    std::slice::from_ref(&registration),
                    &registration.definition,
                    &arguments,
                    emit,
                    control_failure,
                )
                .await;
            match result {
                Ok(result) => return project_call_result(result),
                Err(LeafInvocationError::Control(
                    InvocationControlFailure::Authority(reason)
                    | InvocationControlFailure::TerminalityUnproven(reason),
                )) => return Response::Stop(Stop::Control(reason)),
                Err(LeafInvocationError::Unavailable(reason)) => {
                    Err(diagnostic("source_unavailable", reason))
                }
                Err(LeafInvocationError::Rejected(reason)) => {
                    Err(diagnostic("invalid_arguments", reason))
                }
            }
        }
    };
    match reply {
        Ok(value) => Response::Reply(Reply::Fulfilled { value }),
        Err(error) => reject(error),
    }
}

fn project_call_result(result: ProgrammaticInvocationResult) -> Response {
    if let ToolExecutionStatus::OutcomeUnknown { detail } = result.status {
        return Response::Stop(Stop::Unknown(detail));
    }
    if let ProgrammaticResultContent::Complete {
        structured_content,
        content,
    } = result.output
    {
        let value = structured_content.unwrap_or_else(|| {
            if let [ToolResultContent::Json { value }] = content.as_slice() {
                return value.clone();
            }
            let text = content
                .into_iter()
                .filter_map(|block| match block {
                    ToolResultContent::Text(text) => Some(text.text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            Value::String(text)
        });
        return Response::Reply(Reply::Fulfilled { value });
    }
    let (code, reason) = match result.status {
        ToolExecutionStatus::Failed { error } => ("invocation_failed", error),
        ToolExecutionStatus::Denied { reason } => ("authority_denied", reason),
        ToolExecutionStatus::TimedOut => ("timed_out", "Tool timed out".into()),
        ToolExecutionStatus::Cancelled { .. } => ("cancelled", "Tool was cancelled".into()),
        _ => (
            "invocation_failed",
            "Tool did not supply a complete script result".into(),
        ),
    };
    reject(diagnostic(code, reason))
}

fn reject(error: rustx_code_mode_protocol::HostError) -> Response {
    if error.code == "local_terminality_unproven" {
        Response::Stop(Stop::Control(error.message))
    } else {
        Response::Reply(Reply::Rejected { error })
    }
}
