mod bridge;
mod ipc;
mod js_value;
mod output;
mod store;

use std::io;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rquickjs::function::Constructor;
use rquickjs::{Context, Ctx, Function, Promise, Runtime, Value};
use rustx_code_mode_protocol::{
    Diagnostic, Environment, FailureKind, Frontier, HostMessage, RunResult, StoreChanges,
    VM_HEAP_BYTES, WorkerMessage, encode_worker, parse_options,
};

use bridge::{Bridge, diagnostic};
use store::Store;

const VM_STACK_BYTES: usize = 512 * 1024;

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
    let input = Rc::new(ipc::Input::spawn()?);
    let Some(HostMessage::Start {
        code,
        environment,
        fingerprint,
        timeout_seconds,
        store,
    }) = input.start()?
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a start message",
        ));
    };
    let output = Rc::new(ipc::Output::spawn()?);
    let setup = || {
        if fingerprint != rustx_code_mode_protocol::fingerprint() {
            return Err(diagnostic(
                FailureKind::Protocol,
                "incompatible Code Mode worker fingerprint",
            ));
        }
        let options =
            parse_options(&code).map_err(|error| diagnostic(FailureKind::Syntax, error))?;
        let timeout = timeout_seconds
            .map(rustx_code_mode_protocol::Seconds::duration)
            .into_iter()
            .chain(options.timeout)
            .min();
        let deadline = timeout
            .map(|duration| {
                Instant::now()
                    .checked_add(duration)
                    .ok_or_else(|| diagnostic(FailureKind::Protocol, "invalid worker deadline"))
            })
            .transpose()?;
        let store =
            Store::new(store).map_err(|error| diagnostic(FailureKind::InvalidValue, error))?;
        Ok::<_, Diagnostic>((deadline, store))
    };
    let terminal = match setup() {
        Ok((deadline, store)) => {
            evaluate(input, output.clone(), &code, deadline, store, environment)
        }
        Err(error) => finished(1, Frontier::default(), Err(error)),
    };
    let frame = encode_worker(&terminal)?;
    // The host has a separate supervisor shutdown path. A large successful
    // overlay must be allowed to drain, even on a slow pipe.
    output.write(frame, None)
}

fn finished(
    id: u32,
    frontier: Frontier,
    result: Result<StoreChanges, Diagnostic>,
) -> WorkerMessage {
    let result = match result {
        Ok(changes) => RunResult::Succeeded { changes },
        Err(error) => RunResult::Failed { error },
    };
    WorkerMessage::Finished {
        id,
        frontier,
        result,
    }
}

fn evaluate(
    input: Rc<ipc::Input>,
    output: Rc<ipc::Output>,
    code: &str,
    deadline: Option<Instant>,
    store: Store,
    environment: Environment,
) -> WorkerMessage {
    let interrupt = Arc::new(AtomicBool::new(false));
    let initialize = || {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(VM_HEAP_BYTES);
        runtime.set_max_stack_size(VM_STACK_BYTES);
        let cancelled = input.cancelled.clone();
        let interrupt = interrupt.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            cancelled.load(Ordering::Relaxed)
                || interrupt.load(Ordering::Relaxed)
                || deadline.is_some_and(|at| Instant::now() >= at)
        })));
        Context::full(&runtime)
    };
    let Ok(context) = initialize() else {
        return finished(
            1,
            Frontier::default(),
            Err(diagnostic(FailureKind::Worker, "cannot initialize QuickJS")),
        );
    };
    context.with(|ctx| {
        let Ok(bridge) = Bridge::new(&ctx, input, output, deadline, interrupt, store, environment)
        else {
            return finished(
                1,
                Frontier::default(),
                Err(diagnostic(
                    FailureKind::Worker,
                    "cannot initialize the JS bridge",
                )),
            );
        };
        let result = evaluate_body(&ctx, &bridge, code);
        bridge.close(result)
    })
}

fn evaluate_body<'js>(ctx: &Ctx<'js>, bridge: &Bridge<'js>, code: &str) -> Result<(), Diagnostic> {
    let js_error = |kind, error| bridge.with(|state| state.codec.diagnose(ctx, kind, &error));
    bridge
        .install(ctx)
        .map_err(|error| js_error(FailureKind::Worker, error))?;
    let constructor: Constructor = ctx
        .eval("Object.getPrototypeOf(async function(){}).constructor")
        .map_err(|error| js_error(FailureKind::Worker, error))?;
    // A closing brace in the source cannot change the surrounding program.
    let body: Function = constructor
        .construct((format!("\"use strict\";\n{code}"),))
        .map_err(|error| js_error(FailureKind::Syntax, error))?;
    let promise: Promise = body
        .call(())
        .map_err(|error| js_error(FailureKind::Script, error))?;
    loop {
        if bridge.with(|state| state.stopped()) {
            return Ok(());
        }
        // finish() checks the top-level promise between jobs and returns
        // WouldBlock only once QuickJS's actual job queue is empty.
        match promise.finish::<Value>() {
            Ok(value) => {
                return bridge.with(|state| {
                    if value.is_undefined() || state.stopped() {
                        return Ok(());
                    }
                    state.return_value(ctx, &value)
                });
            }
            Err(rquickjs::Error::WouldBlock) => {
                if !bridge.with(|state| state.stopped()) {
                    bridge.progress(ctx)?;
                }
            }
            Err(error) => return Err(js_error(FailureKind::Script, error)),
        }
    }
}
