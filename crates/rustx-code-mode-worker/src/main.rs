mod bridge;
mod ipc;
mod js_value;

use std::io;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::function::Constructor;
use rquickjs::{Context, Ctx, Function, Promise, Runtime, Value};
use rustx_code_mode_protocol::{
    Diagnostic, FailureKind, HostMessage, MAX_OUTPUT_BYTES, MAX_TIMEOUT_MS, Output, RequestId,
    RunResult, WorkerMessage, encode_worker,
};

use bridge::{Bridge, diagnostic};

const VM_HEAP_BYTES: usize = 64 * 1024 * 1024;
const VM_STACK_BYTES: usize = 512 * 1024;
const TERMINAL_WRITE_GRACE: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rustx-code-mode-worker: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let input = ipc::Input::spawn()?;
    let Some(HostMessage::Start {
        code,
        timeout_ms,
        output_limit,
    }) = input.start()?
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a start frame",
        ));
    };
    let output = Rc::new(ipc::Output::spawn()?);
    let (id, result) =
        if !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms) || output_limit > MAX_OUTPUT_BYTES {
            (
                1,
                Err(diagnostic(FailureKind::Protocol, "invalid start budgets")),
            )
        } else {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            evaluate(&input, &output, &code, deadline, output_limit)
        };
    let result = match result {
        Ok(()) => RunResult::Succeeded {},
        Err(error) => RunResult::Failed { error },
    };
    let frame = encode_worker(&WorkerMessage::Finished { id, result })?;
    output.write(frame, Instant::now() + TERMINAL_WRITE_GRACE)
}

fn evaluate(
    input: &ipc::Input,
    output: &Rc<ipc::Output>,
    code: &str,
    deadline: Instant,
    output_limit: usize,
) -> (RequestId, Result<(), Diagnostic>) {
    let initialize = || {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(VM_HEAP_BYTES);
        runtime.set_max_stack_size(VM_STACK_BYTES);
        let cancelled = input.cancelled.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            cancelled.load(std::sync::atomic::Ordering::Relaxed) || Instant::now() >= deadline
        })));
        let context = Context::full(&runtime)?;
        Ok::<_, rquickjs::Error>(context)
    };
    let Ok(context) = initialize() else {
        return (
            1,
            Err(diagnostic(FailureKind::Worker, "cannot initialize QuickJS")),
        );
    };

    context.with(|ctx| {
        let Ok(bridge) = Bridge::new(
            &ctx,
            output.clone(),
            deadline,
            input.cancelled.clone(),
            output_limit,
        ) else {
            return (
                1,
                Err(diagnostic(
                    FailureKind::Worker,
                    "cannot initialize the JS bridge",
                )),
            );
        };
        let result = evaluate_body(&ctx, input, &bridge, code, deadline);
        let result = bridge.with(|state| state.stop_reason()).map_or(result, Err);
        (bridge.close(), result)
    })
}

fn evaluate_body<'js>(
    ctx: &Ctx<'js>,
    input: &ipc::Input,
    bridge: &Bridge<'js>,
    code: &str,
    deadline: Instant,
) -> Result<(), Diagnostic> {
    let js_error = |kind, error| bridge.with(|state| state.codec.diagnose(ctx, kind, &error));
    bridge
        .install(ctx)
        .map_err(|error| js_error(FailureKind::Worker, error))?;
    let constructor: Constructor = ctx
        .eval("Object.getPrototypeOf(async function(){}).constructor")
        .map_err(|error| js_error(FailureKind::Worker, error))?;
    // The engine parses this argument as a function body in its own right.
    // A closing brace in the source cannot change the surrounding program.
    let body: Function = constructor
        .construct((format!("\"use strict\";\n{code}"),))
        .map_err(|error| js_error(FailureKind::Syntax, error))?;
    let promise: Promise = body
        .call(())
        .map_err(|error| js_error(FailureKind::Script, error))?;

    let value = loop {
        if let Some(reason) = bridge.with(|state| state.stop_reason()) {
            return Err(reason);
        }
        match promise.finish::<Value>() {
            Ok(value) => break value,
            Err(rquickjs::Error::WouldBlock) => {
                if !bridge.with(|state| state.has_pending()) {
                    return Err(diagnostic(
                        FailureKind::StalledPromise,
                        "script is waiting on a promise with no pending bridge requests",
                    ));
                }
                receive_reply(ctx, input, bridge, deadline)?;
            }
            Err(error) => return Err(js_error(FailureKind::Script, error)),
        }
    };
    bridge.with(|state| {
        if state.has_pending() {
            return Err(diagnostic(
                FailureKind::PendingRequests,
                "script returned with unresolved bridge requests",
            ));
        }
        if !value.is_undefined() {
            state
                .write_value(Some(&value), |value| Ok(Output::Return { value }))
                .map_err(|error| error.into_diagnostic(ctx, &state.codec))?;
        }
        Ok(())
    })
}

fn receive_reply<'js>(
    ctx: &Ctx<'js>,
    input: &ipc::Input,
    bridge: &Bridge<'js>,
    deadline: Instant,
) -> Result<(), Diagnostic> {
    let frame = input.next(deadline).map_err(|error| match error.kind() {
        io::ErrorKind::TimedOut => diagnostic(
            FailureKind::DeadlineExceeded,
            "script deadline exceeded waiting for host",
        ),
        _ => diagnostic(
            FailureKind::Protocol,
            "could not read a complete, valid host frame",
        ),
    })?;
    if let Some(reason) = bridge.with(|state| state.stop_reason()) {
        return Err(reason);
    }
    match frame {
        Some(HostMessage::Reply { id, reply }) => bridge.reply(ctx, id, reply),
        Some(HostMessage::Cancel {}) => Err(diagnostic(
            FailureKind::Cancelled,
            "script cancelled by host",
        )),
        Some(HostMessage::Start { .. }) => Err(diagnostic(
            FailureKind::Protocol,
            "received a second start frame",
        )),
        None => Err(diagnostic(
            FailureKind::HostDisconnected,
            "host closed input with pending bridge requests",
        )),
    }
}
