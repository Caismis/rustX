use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rquickjs::function::Opt;
use rquickjs::{Ctx, Function, Object, Promise, Value as JsValue};
use rustx_code_mode_protocol::{
    Diagnostic, EncodedFrame, FRAME_PREFIX_BYTES, FailureKind, HostError, ImageRef,
    MAX_BRIDGE_BYTES, MAX_FRAME_BYTES, MAX_PENDING_REQUESTS, MAX_PENDING_TOOL_CALLS,
    MAX_RECORD_BYTES, MAX_TOOL_CALLS, Output, Reply, Request, RequestId, ToolRef, WorkerMessage,
    encode_worker,
};
use serde_json::{Map, Value};

use crate::ipc;
use crate::js_value::{JsCodec, ValueError, to_js};

// Allow one reply being consumed, one received by the stdin reader, and one
// outgoing frame under construction, even with all request reservations held.
const MAX_REQUEST_BYTES: usize = MAX_BRIDGE_BYTES - 3 * MAX_FRAME_BYTES;

#[derive(Clone)]
pub(crate) struct Bridge<'js>(Rc<RefCell<Option<State<'js>>>>);

pub(crate) struct State<'js> {
    pub(crate) codec: JsCodec<'js>,
    pub(crate) next_id: RequestId,
    pending: HashMap<RequestId, Pending<'js>>,
    pending_bytes: usize,
    pending_tool_calls: usize,
    tool_calls: usize,
    remaining_output: usize,
    fatal: Option<Diagnostic>,
    output: Rc<ipc::Output>,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
}

struct Pending<'js> {
    resolve: Function<'js>,
    reject: Function<'js>,
    bytes: usize,
    is_tool_call: bool,
}

impl<'js> Bridge<'js> {
    pub(crate) fn new(
        ctx: &Ctx<'js>,
        output: Rc<ipc::Output>,
        deadline: Instant,
        cancelled: Arc<AtomicBool>,
        output_limit: usize,
    ) -> rquickjs::Result<Self> {
        Ok(Self(Rc::new(RefCell::new(Some(State {
            codec: JsCodec::new(ctx)?,
            next_id: 1,
            pending: HashMap::new(),
            pending_bytes: 0,
            pending_tool_calls: 0,
            tool_calls: 0,
            remaining_output: output_limit,
            fatal: None,
            output,
            deadline,
            cancelled,
        })))))
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut State<'js>) -> R) -> R {
        f(self.0.borrow_mut().as_mut().expect("installed bridge"))
    }

    pub(crate) fn close(&self) -> RequestId {
        // Break the handles held by the JS callbacks before the VM is freed,
        // including unresolved promises after an early exit.
        self.0
            .borrow_mut()
            .take()
            .expect("installed bridge")
            .next_id
    }

    pub(crate) fn install(&self, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
        let globals = ctx.globals();
        let bridge = self.clone();
        globals.prop(
            "sources",
            Function::new(ctx.clone(), move |ctx, args: Opt<JsValue<'js>>| {
                bridge.request(&ctx, |codec| sources(codec, args.0.as_ref()))
            })?,
        )?;
        let bridge = self.clone();
        globals.prop(
            "api",
            Function::new(ctx.clone(), move |ctx, args: Opt<JsValue<'js>>| {
                bridge.request(&ctx, |codec| api(codec, args.0.as_ref()))
            })?,
        )?;
        let tools = Object::new(ctx.clone())?;
        let bridge = self.clone();
        tools.prop(
            "call",
            Function::new(
                ctx.clone(),
                move |ctx, reference: Opt<JsValue<'js>>, args: Opt<JsValue<'js>>| {
                    bridge.request(&ctx, |codec| {
                        call(codec, reference.0.as_ref(), args.0.as_ref())
                    })
                },
            )?,
        )?;
        let bridge = self.clone();
        tools.prop(
            "readResult",
            Function::new(ctx.clone(), move |ctx, args: Opt<JsValue<'js>>| {
                bridge.request(&ctx, |codec| {
                    let mut args = object(codec, args.0.as_ref())?;
                    let artifact_id = required_string(&mut args, "artifact_id")?;
                    let byte_offset = match args.remove("byte_offset") {
                        None => 0,
                        Some(value) => value
                            .as_u64()
                            .ok_or(ApiError::Invalid("invalid result byte_offset"))?,
                    };
                    no_extra(&args)?;
                    Ok(Request::ReadResult {
                        artifact_id,
                        byte_offset,
                    })
                })
            })?,
        )?;
        globals.prop("tools", tools)?;
        let bridge = self.clone();
        globals.prop(
            "text",
            Function::new(ctx.clone(), move |ctx, value: Opt<JsValue<'js>>| {
                bridge.script_output(&ctx, value.0.as_ref(), |value| Ok(Output::Text { value }))
            })?,
        )?;
        let bridge = self.clone();
        globals.prop(
            "image",
            Function::new(ctx.clone(), move |ctx, value: Opt<JsValue<'js>>| {
                bridge.script_output(&ctx, value.0.as_ref(), |value| {
                    let reference: ImageRef = serde_json::from_value(value).map_err(|_| {
                        ApiError::Invalid("image requires a managed {artifact_id, alt?} reference")
                    })?;
                    if reference.artifact_id.is_empty() {
                        return Err(ApiError::Invalid("image requires a nonempty artifact ID"));
                    }
                    Ok(Output::Image { reference })
                })
            })?,
        )
    }

    fn request(
        &self,
        ctx: &Ctx<'js>,
        parse: impl FnOnce(&JsCodec<'js>) -> Result<Request, ApiError>,
    ) -> rquickjs::Result<Promise<'js>> {
        let (promise, resolve, reject) = ctx.promise()?;
        let result = self.with(|state| {
            state.check_pending()?;
            let request = parse(&state.codec)?;
            state.send_request(request, resolve, &reject)
        });
        if let Err(error) = result {
            let exception = self.with(|state| error.into_js(ctx, &state.codec))?;
            reject.call::<_, ()>((exception,))?;
        }
        Ok(promise)
    }

    fn script_output(
        &self,
        ctx: &Ctx<'js>,
        value: Option<&JsValue<'js>>,
        into_output: impl FnOnce(Value) -> Result<Output, ApiError>,
    ) -> rquickjs::Result<()> {
        self.with(|state| {
            let result = state.write_value(value, into_output);
            if let Err(error) = result {
                let value = error.into_js(ctx, &state.codec)?;
                return Err(ctx.throw(value));
            }
            Ok(())
        })
    }

    pub(crate) fn reply(
        &self,
        ctx: &Ctx<'js>,
        id: RequestId,
        reply: Reply,
    ) -> Result<(), Diagnostic> {
        let pending = self.with(|state| state.take_pending(id)).ok_or_else(|| {
            diagnostic(
                FailureKind::Protocol,
                "reply ID does not match a pending request",
            )
        })?;
        match reply {
            Reply::Fulfilled { value } => {
                let value = to_js(ctx, value, 0);
                value.and_then(|value| pending.resolve.call::<_, ()>((value,)))
            }
            Reply::Rejected {
                error: HostError { code, message },
            } => {
                let error = self.with(|state| state.codec.error(&code, &message));
                error.and_then(|error| pending.reject.call::<_, ()>((error,)))
            }
        }
        .map_err(|error| self.with(|state| state.codec.diagnose(ctx, FailureKind::Worker, &error)))
    }
}

impl<'js> State<'js> {
    pub(crate) fn stop_reason(&self) -> Option<Diagnostic> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Some(diagnostic(
                FailureKind::Cancelled,
                "script cancelled by host",
            ));
        }
        self.fatal.clone().or_else(|| {
            (Instant::now() >= self.deadline)
                .then(|| diagnostic(FailureKind::DeadlineExceeded, "script deadline exceeded"))
        })
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    fn take_pending(&mut self, id: RequestId) -> Option<Pending<'js>> {
        let pending = self.pending.remove(&id)?;
        self.pending_bytes -= pending.bytes;
        self.pending_tool_calls -= usize::from(pending.is_tool_call);
        Some(pending)
    }

    fn check_pending(&self) -> Result<(), ApiError> {
        if let Some(error) = self.stop_reason() {
            return Err(ApiError::Stopped(error));
        }
        if self.pending.len() == MAX_PENDING_REQUESTS {
            return Err(ApiError::Limit("too many pending bridge requests"));
        }
        Ok(())
    }

    fn send_request(
        &mut self,
        request: Request,
        resolve: Function<'js>,
        reject: &Function<'js>,
    ) -> Result<(), ApiError> {
        let is_call = matches!(request, Request::Call { .. });
        if is_call {
            if self.pending_tool_calls == MAX_PENDING_TOOL_CALLS {
                return Err(ApiError::Limit("too many pending tool calls"));
            }
            if self.tool_calls == MAX_TOOL_CALLS {
                return Err(ApiError::Limit("script tool call limit exceeded"));
            }
        }
        let id = self.next_id;
        let frame = encode_worker(&WorkerMessage::Request { id, request })
            .map_err(|_| ApiError::Limit("bridge request exceeds the frame limit"))?;
        let bytes = frame_bytes(&frame);
        if bytes > MAX_REQUEST_BYTES - self.pending_bytes {
            return Err(ApiError::Limit("pending bridge data limit exceeded"));
        }
        self.send(frame)?;
        self.tool_calls += usize::from(is_call);
        self.pending_tool_calls += usize::from(is_call);
        self.pending_bytes += bytes;
        self.pending.insert(
            id,
            Pending {
                resolve,
                reject: reject.clone(),
                bytes,
                is_tool_call: is_call,
            },
        );
        Ok(())
    }

    pub(crate) fn write_value(
        &mut self,
        value: Option<&JsValue<'js>>,
        into_output: impl FnOnce(Value) -> Result<Output, ApiError>,
    ) -> Result<(), ApiError> {
        if let Some(error) = self.stop_reason() {
            return Err(ApiError::Stopped(error));
        }
        let value = value.ok_or(ApiError::Invalid("output requires a JSON value"))?;
        let json =
            self.codec
                .to_json(value, self.remaining_output)
                .map_err(|error| match error {
                    ValueError::TooLarge => ApiError::OutputLimit,
                    other => other.into(),
                })?;
        let frame = encode_worker(&WorkerMessage::Output {
            id: self.next_id,
            output: into_output(json)?,
        })
        .map_err(|_| ApiError::OutputLimit)?;
        let bytes = frame_bytes(&frame);
        if bytes > self.remaining_output {
            return Err(ApiError::OutputLimit);
        }
        self.send(frame)?;
        self.remaining_output -= bytes;
        Ok(())
    }

    fn send(&mut self, frame: EncodedFrame) -> Result<(), ApiError> {
        let next_id = self
            .next_id
            .checked_add(1)
            .ok_or(ApiError::Limit("message sequence exhausted"))?;
        if let Err(error) = self.output.write(frame, self.deadline) {
            let diagnostic = if error.kind() == io::ErrorKind::TimedOut {
                diagnostic(
                    FailureKind::DeadlineExceeded,
                    "script deadline exceeded writing to host",
                )
            } else {
                diagnostic(FailureKind::HostDisconnected, "cannot write to host")
            };
            self.fatal = Some(diagnostic.clone());
            return Err(ApiError::Stopped(diagnostic));
        }
        self.next_id = next_id;
        Ok(())
    }
}

fn frame_bytes(frame: &EncodedFrame) -> usize {
    frame.as_bytes().len() + FRAME_PREFIX_BYTES
}

#[derive(Debug)]
pub(crate) enum ApiError {
    Invalid(&'static str),
    Limit(&'static str),
    OutputLimit,
    Vm(rquickjs::Error),
    Stopped(Diagnostic),
}

impl From<ValueError> for ApiError {
    fn from(error: ValueError) -> Self {
        match error {
            ValueError::TooLarge => Self::Limit("bridge value exceeds the frame limit"),
            ValueError::Invalid(message) => Self::Invalid(message),
            ValueError::Vm(error) => Self::Vm(error),
        }
    }
}

impl ApiError {
    fn into_js<'js>(self, ctx: &Ctx<'js>, codec: &JsCodec<'js>) -> rquickjs::Result<JsValue<'js>> {
        match self {
            Self::Vm(rquickjs::Error::Exception) => Ok(ctx.catch()),
            Self::Vm(error) => codec.error("invalid_value", &error.to_string()),
            Self::Invalid(message) => codec.error("invalid_value", message),
            Self::Limit(message) => codec.error("bridge_limit", message),
            Self::OutputLimit => codec.error("output_limit", "script output limit exceeded"),
            Self::Stopped(error) => codec.error("worker_stopped", &error.message),
        }
    }

    pub(crate) fn into_diagnostic<'js>(self, ctx: &Ctx<'js>, codec: &JsCodec<'js>) -> Diagnostic {
        match self {
            Self::Invalid(message) | Self::Limit(message) => {
                diagnostic(FailureKind::InvalidValue, message)
            }
            Self::OutputLimit => {
                diagnostic(FailureKind::OutputLimit, "script output limit exceeded")
            }
            Self::Vm(error) => codec.diagnose(ctx, FailureKind::InvalidValue, &error),
            Self::Stopped(error) => error,
        }
    }
}

pub(crate) fn diagnostic(kind: FailureKind, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        kind,
        message: message.into(),
    }
}

fn object<'js>(
    codec: &JsCodec<'js>,
    value: Option<&JsValue<'js>>,
) -> Result<Map<String, Value>, ApiError> {
    let value = value.ok_or(ApiError::Invalid("expected an options or arguments object"))?;
    match codec.to_json(value, MAX_RECORD_BYTES)? {
        Value::Object(map) => Ok(map),
        _ => Err(ApiError::Invalid("expected an options or arguments object")),
    }
}

fn sources<'js>(codec: &JsCodec<'js>, args: Option<&JsValue<'js>>) -> Result<Request, ApiError> {
    let mut args = match args {
        Some(value) if !value.is_undefined() => object(codec, Some(value))?,
        _ => Map::new(),
    };
    let cursor = string(&mut args, "cursor")?;
    no_extra(&args)?;
    Ok(Request::Sources { cursor })
}

fn api<'js>(codec: &JsCodec<'js>, args: Option<&JsValue<'js>>) -> Result<Request, ApiError> {
    let mut args = object(codec, args)?;
    let source = required_string(&mut args, "source")?;
    let request = if args.contains_key("tool") {
        let tool = required_string(&mut args, "tool")?;
        Request::DescribeTool {
            reference: ToolRef { source, tool },
        }
    } else {
        Request::SearchTools {
            source,
            query: string(&mut args, "query")?,
            cursor: string(&mut args, "cursor")?,
        }
    };
    no_extra(&args)?;
    Ok(request)
}

fn call<'js>(
    codec: &JsCodec<'js>,
    reference: Option<&JsValue<'js>>,
    args: Option<&JsValue<'js>>,
) -> Result<Request, ApiError> {
    let mut reference = object(codec, reference)?;
    let source = required_string(&mut reference, "source")?;
    let tool = required_string(&mut reference, "tool")?;
    no_extra(&reference)?;
    let arguments = object(codec, args)?;
    Ok(Request::Call {
        reference: ToolRef { source, tool },
        arguments,
    })
}

fn string(map: &mut Map<String, Value>, key: &str) -> Result<Option<String>, ApiError> {
    match map.remove(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(ApiError::Invalid("expected string options")),
    }
}

fn required_string(map: &mut Map<String, Value>, key: &str) -> Result<String, ApiError> {
    string(map, key)?
        .filter(|value| !value.is_empty())
        .ok_or(ApiError::Invalid("expected nonempty source and tool names"))
}

fn no_extra(map: &Map<String, Value>) -> Result<(), ApiError> {
    if map.is_empty() {
        Ok(())
    } else {
        Err(ApiError::Invalid("unexpected bridge options"))
    }
}
