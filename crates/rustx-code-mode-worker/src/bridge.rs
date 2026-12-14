use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rquickjs::function::{Opt, Rest};
use rquickjs::{Ctx, Function, Promise, Value as JsValue};
use rustx_code_mode_protocol::{
    Diagnostic, Discovery, Environment, FailureKind, Frontier, HostMessage, MAX_BRIDGE_BYTES,
    Output, Reply, Request, RequestId, VM_HEAP_BYTES, WorkerMessage, encode_worker,
};
use serde_json::Value;

use crate::js_value::{JsCodec, ValueError, to_js};
use crate::store::Store;
use crate::{ipc, output};

#[derive(Clone)]
pub(crate) struct Bridge<'js>(Rc<RefCell<Option<State<'js>>>>);

pub(crate) struct State<'js> {
    pub(crate) codec: JsCodec<'js>,
    next_id: u32,
    frontier: Frontier,
    clock: Rc<std::cell::Cell<u64>>,
    released: bool,
    pending: HashMap<RequestId, Pending<'js>>,
    pending_bytes: usize,
    budget: output::Budget,
    store: Store,
    fatal: Option<Diagnostic>,
    exited: bool,
    interrupt: Arc<AtomicBool>,
    input: Rc<ipc::Input>,
    output: Rc<ipc::Output>,
    deadline: Option<Instant>,
}

struct Pending<'js> {
    resolve: Function<'js>,
    reject: Function<'js>,
    bytes: usize,
    absent_is_undefined: bool,
}

impl<'js> Bridge<'js> {
    pub(crate) fn new(
        ctx: &Ctx<'js>,
        input: Rc<ipc::Input>,
        output: Rc<ipc::Output>,
        deadline: Option<Instant>,
        interrupt: Arc<AtomicBool>,
        store: Store,
        environment: Environment,
    ) -> rquickjs::Result<Self> {
        let clock = Rc::new(std::cell::Cell::new(environment.start_ms));
        let time = clock.clone();
        let now = Function::new(ctx.clone(), move || time.get())?;
        let prelude: Function = ctx.eval(include_str!("prelude.js"))?;
        prelude.call::<_, ()>((now, environment.seed))?;
        Ok(Self(Rc::new(RefCell::new(Some(State {
            codec: JsCodec::new(ctx)?,
            next_id: 1,
            pending: HashMap::new(),
            pending_bytes: 0,
            frontier: Frontier::default(),
            clock,
            released: false,
            budget: output::Budget::default(),
            store,
            fatal: None,
            exited: false,
            interrupt,
            input,
            output,
            deadline,
        })))))
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut State<'js>) -> R) -> R {
        f(self.0.borrow_mut().as_mut().expect("installed bridge"))
    }

    pub(crate) fn close(&self, result: Result<(), Diagnostic>) -> WorkerMessage {
        // Release all JS handles, including discarded promises, before VM teardown.
        let state = self.0.borrow_mut().take().expect("installed bridge");
        let result = match state.stop_reason() {
            Some(reason) => Err(reason),
            None if state.exited => Ok(()),
            None => result,
        };
        let id = state.next_id;
        let frontier = state.frontier;
        if state.released {
            return WorkerMessage::Released { id, frontier };
        }
        crate::finished(id, frontier, result.map(|()| state.store.changes()))
    }

    pub(crate) fn install(&self, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
        let globals = ctx.globals();
        for (name, method) in [
            ("api", Discovery::Api),
            ("searchTools", Discovery::SearchTools),
            ("describeTool", Discovery::DescribeTool),
            ("describeNamespace", Discovery::DescribeNamespace),
        ] {
            let bridge = self.clone();
            globals.prop(
                name,
                Function::new(ctx.clone(), move |ctx, args: Rest<JsValue<'js>>| {
                    bridge.request(&ctx, |codec| {
                        let arguments = codec.arguments(&args.0, VM_HEAP_BYTES)?;
                        Ok(Request::Discover { method, arguments })
                    })
                })?,
            )?;
        }
        let bridge = self.clone();
        let call = Function::new(
            ctx.clone(),
            move |ctx, path: JsValue<'js>, args: Rest<JsValue<'js>>| {
                bridge.request(&ctx, |codec| {
                    let [argument] = args.0.as_slice() else {
                        return Err(ApiError::Invalid(
                            "a tool takes exactly one arguments object",
                        ));
                    };
                    let Value::Object(arguments) = codec.to_json(argument, VM_HEAP_BYTES)? else {
                        return Err(ApiError::Invalid("expected a tool arguments object"));
                    };
                    let path: Vec<String> =
                        serde_json::from_value(codec.to_json(&path, VM_HEAP_BYTES)?)
                            .map_err(|_| ApiError::Invalid("invalid tool name"))?;
                    if path.is_empty() {
                        return Err(ApiError::Invalid("call tools.<name>(args)"));
                    }
                    Ok(Request::Call { path, arguments })
                })
            },
        )?;
        let bridge = self.clone();
        let all = Function::new(ctx.clone(), move |ctx| bridge.all_tools(&ctx))?;
        let bridge = self.clone();
        let console = Function::new(ctx.clone(), move |ctx, args: Rest<JsValue<'js>>| {
            bridge.synchronous(&ctx, |state| {
                let mut line = String::new();
                for (index, arg) in args.0.iter().enumerate() {
                    if index != 0 {
                        line.push(' ');
                    }
                    line.push_str(&state.codec.console_argument(arg, VM_HEAP_BYTES)?);
                    if line.len() > rustx_code_mode_protocol::MAX_OUTPUT_CHARS * 3 {
                        return Err(state.output_limit());
                    }
                }
                state.emit(Output::Console { line })
            })
        })?;
        // Keep the native entry points in a closure. No catalogue is built or
        // connected on an ordinary property read. Only an actual call crosses IPC.
        let install: Function = ctx.eval(
            r"(call, all, log) => {
            const ProxyCtor = Proxy;
            const append = Function.prototype.call.bind(Array.prototype.concat);
            const proxy = path => new ProxyCtor((...args) => call(path, ...args), {
                get(_, key) {
                    if (typeof key !== 'string' || key === 'then' || key === 'toJSON') return undefined;
                    return proxy(append(path, key));
                }
            });
            Object.defineProperties(globalThis, {
                tools: {value: proxy([])},
                ALL_TOOLS: {get: all},
                console: {value: Object.freeze({log, info: log, warn: log, error: log, debug: log})}
            });
        }",
        )?;
        install.call::<_, ()>((call, all, console))?;
        self.install_helpers(ctx)
    }

    fn install_helpers(&self, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
        let globals = ctx.globals();
        for (name, is_image) in [("text", false), ("image", true)] {
            let bridge = self.clone();
            globals.prop(
                name,
                Function::new(ctx.clone(), move |ctx, value: JsValue<'js>| {
                    bridge.synchronous(&ctx, |state| {
                        let value = state.codec.to_json(&value, VM_HEAP_BYTES)?;
                        let item = if is_image {
                            output::image(&value).map_err(ApiError::Invalid)?
                        } else {
                            Output::Text { value }
                        };
                        state.emit(item)
                    })
                })?,
            )?;
        }
        let bridge = self.clone();
        globals.prop(
            "store",
            Function::new(
                ctx.clone(),
                move |ctx, key: JsValue<'js>, value: Opt<JsValue<'js>>| {
                    bridge.synchronous(&ctx, |state| {
                        let key = store_key(&key)?;
                        let value = value
                            .0
                            .filter(|v| !v.is_undefined())
                            .map(|v| state.codec.to_json(&v, VM_HEAP_BYTES))
                            .transpose()?;
                        state.store.write(key, value).map_err(ApiError::Invalid)
                    })
                },
            )?,
        )?;
        let bridge = self.clone();
        globals.prop(
            "load",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: JsValue<'js>| {
                bridge.synchronous(&ctx, |state| {
                    let value = state.store.load(&store_key(&key)?);
                    match value {
                        Some(value) => to_js(&ctx, value, 0).map_err(ApiError::Vm),
                        None => Ok(JsValue::new_undefined(ctx.clone())),
                    }
                })
            })?,
        )?;
        let bridge = self.clone();
        globals.prop(
            "exit",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
                bridge.with(|state| {
                    state.exited = true;
                    state.interrupt.store(true, Ordering::Relaxed);
                });
                Err(ctx.throw(JsValue::new_undefined(ctx.clone())))
            })?,
        )
    }

    fn synchronous<T>(
        &self,
        ctx: &Ctx<'js>,
        f: impl FnOnce(&mut State<'js>) -> Result<T, ApiError>,
    ) -> rquickjs::Result<T> {
        self.with(|state| match state.active().and_then(|()| f(state)) {
            Ok(value) => Ok(value),
            Err(error) => Err(ctx.throw(error.into_js(ctx, &state.codec)?)),
        })
    }

    fn request(
        &self,
        ctx: &Ctx<'js>,
        parse: impl FnOnce(&JsCodec<'js>) -> Result<Request, ApiError>,
    ) -> rquickjs::Result<Promise<'js>> {
        let (promise, resolve, reject) = ctx.promise()?;
        let result: Result<(), ApiError> = self.with(|state| {
            state.active()?;
            let request = parse(&state.codec)?;
            let mut pending = Pending {
                resolve,
                reject: reject.clone(),
                bytes: 0,
                absent_is_undefined: matches!(
                    request,
                    Request::Discover {
                        method: Discovery::DescribeTool | Discovery::DescribeNamespace,
                        ..
                    }
                ),
            };
            let (call, bytes) = state.issue(request)?;
            pending.bytes = bytes;
            state.pending_bytes += bytes;
            state.pending.insert(call, pending);
            Ok(())
        });
        if let Err(error) = result {
            let exception = self.with(|state| error.into_js(ctx, &state.codec))?;
            reject.call::<_, ()>((exception,))?;
        }
        Ok(promise)
    }

    // A synchronous observation is the only delivery allowed outside idle.
    fn all_tools(&self, ctx: &Ctx<'js>) -> rquickjs::Result<JsValue<'js>> {
        let (call, _) = self.synchronous(ctx, |state| {
            state.issue(Request::Discover {
                method: Discovery::AllTools,
                arguments: Vec::new(),
            })
        })?;
        match self.with(|state| state.read_reply(Some(call))) {
            Ok(Some((_, Reply::Fulfilled { value }))) => to_js(ctx, value, 0),
            Ok(Some((_, Reply::Rejected { error }))) => {
                let exception =
                    self.with(|state| state.codec.error(&error.code, &error.message))?;
                Err(ctx.throw(exception))
            }
            Ok(None) => unreachable!("only an idle worker may be released"),
            Err(error) => self.synchronous(ctx, |state| Err(state.stop(error))),
        }
    }

    pub(crate) fn progress(&self, ctx: &Ctx<'js>) -> Result<(), Diagnostic> {
        let response = self.with(|state| {
            if state.pending.is_empty() {
                return Err(diagnostic(FailureKind::StalledPromise, "script cannot progress: the JS queue is empty and no host requests are pending"));
            }
            state.send(&WorkerMessage::Idle { id: state.next_id, frontier: state.frontier })
                .map_err(|error| error.into_diagnostic(ctx, &state.codec))?;
            state.read_reply(None)
        })?;
        let Some((id, reply)) = response else {
            return Ok(());
        };
        let pending = self
            .with(|state| {
                let pending = state.pending.remove(&id)?;
                state.pending_bytes -= pending.bytes;
                Some(pending)
            })
            .ok_or_else(|| {
                diagnostic(
                    FailureKind::Protocol,
                    "reply ID does not match a pending request",
                )
            })?;
        // Calling resolve can enter JS. Never hold the state borrow across it.
        let result = match reply {
            Reply::Fulfilled { value } => {
                let path = value
                    .get("full_output_path")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if value.is_null() && pending.absent_is_undefined {
                    pending
                        .resolve
                        .call::<_, ()>((JsValue::new_undefined(ctx.clone()),))
                } else {
                    match to_js(ctx, value, 0) {
                        Ok(value) => pending.resolve.call::<_, ()>((value,)),
                        Err(error) => {
                            // Conversion errors belong to this call, just like a
                            // host-side rejection. Do not lose sibling replies.
                            let (code, message) = self.with(|state| {
                                let reason =
                                    state.codec.diagnose(ctx, FailureKind::InvalidValue, &error);
                                if matches!(error, rquickjs::Error::Allocation)
                                    || reason.message.contains("out of memory")
                                {
                                    let mut message =
                                        String::from("program result too large for the QuickJS VM");
                                    if let Some(path) = path {
                                        message.push_str(" (complete output: ");
                                        message.push_str(&path);
                                        message.push(')');
                                    }
                                    ("program_result_too_large", message)
                                } else {
                                    ("invalid_value", reason.message)
                                }
                            });
                            let exception = self
                                .with(|state| state.codec.error(code, &message))
                                .map_err(|_| diagnostic(FailureKind::InvalidValue, message))?;
                            pending.reject.call::<_, ()>((exception,))
                        }
                    }
                }
            }
            Reply::Rejected { error } => {
                let value = self.with(|state| state.codec.error(&error.code, &error.message));
                value.and_then(|value| pending.reject.call::<_, ()>((value,)))
            }
        };
        result.map_err(|error| {
            self.with(|state| state.codec.diagnose(ctx, FailureKind::Worker, &error))
        })?;
        Ok(())
    }
}

fn store_key(key: &JsValue<'_>) -> Result<String, ApiError> {
    key.as_string()
        .ok_or(ApiError::Invalid("store/load key must be a string"))?
        .to_string()
        .map_err(ApiError::Vm)
}

impl<'js> State<'js> {
    pub(crate) fn stopped(&self) -> bool {
        self.released || self.exited || self.stop_reason().is_some()
    }

    fn stop_reason(&self) -> Option<Diagnostic> {
        if self.input.cancelled.load(Ordering::Relaxed) {
            return Some(diagnostic(
                FailureKind::Cancelled,
                "script cancelled by host",
            ));
        }
        self.fatal.clone().or_else(|| {
            self.deadline
                .filter(|at| Instant::now() >= *at)
                .map(|_| diagnostic(FailureKind::DeadlineExceeded, "script deadline exceeded"))
        })
    }

    fn active(&self) -> Result<(), ApiError> {
        if self.stopped() {
            return Err(ApiError::Invalid("script is closed"));
        }
        Ok(())
    }

    fn stop(&mut self, reason: Diagnostic) -> ApiError {
        self.interrupt.store(true, Ordering::Relaxed);
        self.fatal = Some(reason.clone());
        ApiError::Stopped(reason)
    }

    fn read_reply(
        &mut self,
        synchronous: Option<RequestId>,
    ) -> Result<Option<(RequestId, Reply)>, Diagnostic> {
        let message = self
            .input
            .next(self.deadline)
            .map_err(|error| match error.kind() {
                io::ErrorKind::TimedOut => diagnostic(
                    FailureKind::DeadlineExceeded,
                    "script deadline exceeded waiting for host",
                ),
                _ => diagnostic(
                    FailureKind::Protocol,
                    format!("invalid host message: {error}"),
                ),
            })?;
        if let Some(reason) = self.stop_reason() {
            return Err(reason);
        }
        match message {
            Some(HostMessage::Reply(delivery)) => {
                if self.frontier.delivered.checked_add(1) != Some(delivery.sequence)
                    || delivery.time_ms < self.clock.get()
                    || synchronous.is_some_and(|call| call != delivery.id)
                    || (synchronous.is_none() && !self.pending.contains_key(&delivery.id))
                {
                    return Err(diagnostic(
                        FailureKind::Protocol,
                        "unexpected Code Mode delivery or clock regression",
                    ));
                }
                self.frontier.delivered = delivery.sequence;
                self.clock.set(delivery.time_ms);
                Ok(Some((delivery.id, delivery.reply)))
            }
            Some(HostMessage::Release {}) if synchronous.is_none() => {
                self.released = true;
                Ok(None)
            }
            Some(HostMessage::Release {}) => Err(diagnostic(
                FailureKind::Protocol,
                "release requires idle worker",
            )),
            Some(HostMessage::Cancel {}) => Err(diagnostic(
                FailureKind::Cancelled,
                "script cancelled by host",
            )),
            Some(HostMessage::Start { .. }) => Err(diagnostic(
                FailureKind::Protocol,
                "received a second start message",
            )),
            None => Err(diagnostic(
                FailureKind::HostDisconnected,
                "host closed input with pending requests",
            )),
        }
    }

    fn issue(&mut self, request: Request) -> Result<(RequestId, usize), ApiError> {
        let call = self
            .frontier
            .issued
            .checked_add(1)
            .ok_or(ApiError::Invalid("logical call sequence exhausted"))?;
        let bytes = self.send(&WorkerMessage::Request {
            id: self.next_id,
            call,
            request,
        })?;
        self.frontier.issued = call;
        Ok((call, bytes))
    }

    fn output_limit(&mut self) -> ApiError {
        self.stop(diagnostic(
            FailureKind::OutputLimit,
            "script output exceeded 16777216 characters or 100000 emissions",
        ))
    }

    pub(crate) fn return_value(
        &mut self,
        ctx: &Ctx<'js>,
        value: &JsValue<'js>,
    ) -> Result<(), Diagnostic> {
        let result = self
            .codec
            .to_json(value, VM_HEAP_BYTES)
            .map_err(ApiError::from)
            .and_then(|value| self.emit(Output::Return { value }));
        result.map_err(|error| error.into_diagnostic(ctx, &self.codec))
    }

    fn emit(&mut self, output: Output) -> Result<(), ApiError> {
        if !self.budget.charge(&output) {
            return Err(self.output_limit());
        }
        self.send(&WorkerMessage::Output {
            id: self.next_id,
            output,
        })?;
        self.frontier.outputs += 1;
        Ok(())
    }

    fn send(&mut self, message: &WorkerMessage) -> Result<usize, ApiError> {
        self.active()?;
        let next = self
            .next_id
            .checked_add(1)
            .ok_or(ApiError::Invalid("worker message sequence exhausted"))?;
        let frame = encode_worker(message)
            .map_err(|_| ApiError::Invalid("message exceeds worker memory budget"))?;
        let bytes = frame.byte_len();
        // The host queues snapshots until idle. Charge their encoded size here
        // so repeated calls sharing a JS object cannot expand without bound.
        if matches!(message, WorkerMessage::Request {request, ..} if !request.synchronous())
            && self.pending_bytes + bytes > VM_HEAP_BYTES + MAX_BRIDGE_BYTES
        {
            return Err(ApiError::Invalid(
                "pending requests exceed worker memory budget",
            ));
        }
        if let Err(error) = self.output.write(frame, self.deadline) {
            let reason = if error.kind() == io::ErrorKind::TimedOut {
                diagnostic(
                    FailureKind::DeadlineExceeded,
                    "script deadline exceeded writing to host",
                )
            } else {
                diagnostic(FailureKind::HostDisconnected, "cannot write to host")
            };
            return Err(self.stop(reason));
        }
        self.next_id = next;
        Ok(bytes)
    }
}

enum ApiError {
    Invalid(&'static str),
    Vm(rquickjs::Error),
    Stopped(Diagnostic),
}

impl From<ValueError> for ApiError {
    fn from(error: ValueError) -> Self {
        match error {
            ValueError::TooLarge => Self::Invalid("value exceeds the worker memory budget"),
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
            Self::Stopped(error) => codec.error("worker_stopped", &error.message),
        }
    }

    fn into_diagnostic<'js>(self, ctx: &Ctx<'js>, codec: &JsCodec<'js>) -> Diagnostic {
        match self {
            Self::Invalid(message) => diagnostic(FailureKind::InvalidValue, message),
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
