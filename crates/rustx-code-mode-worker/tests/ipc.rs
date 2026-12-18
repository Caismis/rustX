use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use rustx_code_mode_protocol::{
    Decoder, Delivery, Discovery, Environment, FailureKind, Frontier, HostError, HostMessage,
    MAX_DIAGNOSTIC_BYTES, MAX_FRAME_BYTES, MAX_PENDING_REQUESTS, MAX_RECORD_BYTES, Output, Reply,
    Request, RequestId, RunResult, StoreChanges, WorkerMessage, encode_host,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

const FIXTURE_TIMEOUT: Duration = Duration::from_secs(10);

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    next_id: u32,
    delivered: u32,
    wire_bytes: usize,
    largest_frame: usize,
    frames: usize,
}

impl Host {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rustx-code-mode-worker"))
            .env_clear()
            .env("TZ", "UTC0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            delivered: 0,
            wire_bytes: 0,
            largest_frame: 0,
            frames: 0,
        }
    }

    async fn start(code: &str) -> Self {
        Self::with_store(code, BTreeMap::new()).await
    }

    async fn with_store(code: &str, store: BTreeMap<String, Value>) -> Self {
        let mut host = Self::spawn();
        host.send(HostMessage::Start {
            code: code.into(),
            fingerprint: rustx_code_mode_protocol::fingerprint().into(),
            environment: Environment {
                start_ms: 1000,
                seed: 123,
            },
            timeout_seconds: None,
            store,
        })
        .await;
        host
    }

    async fn send(&mut self, message: HostMessage) {
        let mut bytes = Vec::new();
        encode_host(&message).unwrap().write_to(&mut bytes).unwrap();
        self.write(&bytes).await;
    }

    async fn write(&mut self, bytes: &[u8]) {
        timeout(
            FIXTURE_TIMEOUT,
            self.stdin.as_mut().unwrap().write_all(bytes),
        )
        .await
        .unwrap()
        .unwrap();
    }

    async fn read(&mut self) -> WorkerMessage {
        loop {
            let message = self.frame().await;
            if !matches!(message, WorkerMessage::Idle { .. }) {
                return message;
            }
        }
    }

    async fn frame(&mut self) -> WorkerMessage {
        let message = timeout(FIXTURE_TIMEOUT, async {
            let mut decoder = Decoder::default();
            loop {
                let len = self.stdout.read_u32().await.unwrap() as usize;
                assert!(len <= MAX_RECORD_BYTES);
                let frame = len + size_of::<u32>();
                self.wire_bytes += frame;
                self.largest_frame = self.largest_frame.max(frame);
                self.frames += 1;
                let mut bytes = vec![0; len];
                self.stdout.read_exact(&mut bytes).await.unwrap();
                if let Some(message) = decoder.push::<WorkerMessage>(&bytes).unwrap() {
                    break message;
                }
            }
        })
        .await
        .expect("worker must send a message");
        let id = match &message {
            WorkerMessage::Request { id, .. }
            | WorkerMessage::Idle { id, .. }
            | WorkerMessage::Released { id, .. }
            | WorkerMessage::Output { id, .. }
            | WorkerMessage::Finished { id, .. } => *id,
        };
        assert_eq!(id, self.next_id);
        self.next_id += 1;
        message
    }

    async fn request(&mut self) -> (RequestId, Request) {
        let WorkerMessage::Request {
            call: id, request, ..
        } = self.read().await
        else {
            panic!("expected a bridge request");
        };
        (id, request)
    }

    async fn resolve(&mut self, id: RequestId, value: Value) {
        self.delivered += 1;
        self.send(HostMessage::Reply(Delivery {
            sequence: self.delivered,
            time_ms: 1000 + u64::from(self.delivered),
            id,
            reply: Reply::Fulfilled { value },
        }))
        .await;
    }

    async fn reject(&mut self, id: RequestId, code: &str, message: &str) {
        self.delivered += 1;
        self.send(HostMessage::Reply(Delivery {
            sequence: self.delivered,
            time_ms: 1000 + u64::from(self.delivered),
            id,
            reply: Reply::Rejected {
                error: HostError {
                    code: code.into(),
                    message: message.into(),
                },
            },
        }))
        .await;
    }

    async fn output(&mut self, expected: Output) {
        assert_eq!(
            self.read().await,
            WorkerMessage::Output {
                id: self.next_id - 1,
                output: expected
            }
        );
    }

    async fn finish(mut self) -> RunResult {
        let WorkerMessage::Finished { result, .. } = self.read().await else {
            panic!("expected worker terminal message");
        };
        assert!(
            timeout(FIXTURE_TIMEOUT, self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert_eq!(self.stdout.read(&mut [0]).await.unwrap(), 0);
        result
    }

    async fn success(self) -> StoreChanges {
        match self.finish().await {
            RunResult::Succeeded { changes } => changes,
            RunResult::Failed { error } => panic!("unexpected failure: {error:?}"),
        }
    }

    async fn failed(self, expected: FailureKind) -> String {
        let RunResult::Failed { error } = self.finish().await else {
            panic!("expected worker failure {expected:?}");
        };
        assert_eq!(error.kind, expected, "{}", error.message);
        error.message
    }
}

#[tokio::test]
async fn discovery_is_demand_driven_and_synchronous_listing_correlates_interleaved_replies() {
    let mut host = Host::start(
        r"
        const query = api('docs', {query: 'lookup'});
        const entries = ALL_TOOLS;
        const results = await searchTools('read', {limit: 2, namespace: 'docs'});
        const tool = await describeTool('missing');
        const ns = await describeNamespace('missing');
        return [await query, entries, results, tool === undefined, ns === undefined];
    ",
    )
    .await;
    let (query, first) = host.request().await;
    assert_eq!(
        first,
        Request::Discover {
            method: Discovery::Api,
            arguments: vec![json!("docs"), json!({"query":"lookup"})]
        }
    );
    let (listing, second) = host.request().await;
    assert_eq!(
        second,
        Request::Discover {
            method: Discovery::AllTools,
            arguments: vec![]
        }
    );
    let entries = json!([{"name":"read","description":"read a file"}]);
    host.resolve(listing, entries.clone()).await;
    for (method, arguments, value) in [
        (
            Discovery::SearchTools,
            vec![json!("read"), json!({"limit":2,"namespace":"docs"})],
            entries.clone(),
        ),
        (Discovery::DescribeTool, vec![json!("missing")], Value::Null),
        (
            Discovery::DescribeNamespace,
            vec![json!("missing")],
            Value::Null,
        ),
    ] {
        let (id, request) = host.request().await;
        assert_eq!(request, Request::Discover { method, arguments });
        if method == Discovery::SearchTools {
            host.resolve(query, json!("declarations")).await;
        }
        host.resolve(id, value).await;
    }
    host.output(Output::Return {
        value: json!(["declarations", entries, entries, true, true]),
    })
    .await;
    assert_eq!(host.success().await, StoreChanges::default());
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "offline worker memory and frame measurements, requires procfs"]
async fn measure_worker_output() {
    let mut sizes = [
        32,
        4 * 1024 * 1024,
        rustx_code_mode_protocol::MAX_OUTPUT_CHARS,
    ];
    for _ in 0..5 {
        for chars in sizes {
            let mut host = Host::start(&format!(
                "text('x'.repeat({chars})); await tools.read({{path:'barrier'}});"
            ))
            .await;
            let WorkerMessage::Output {
                output:
                    Output::Text {
                        value: Value::String(text),
                    },
                ..
            } = host.read().await
            else {
                panic!("expected an uninterrupted text output");
            };
            assert_eq!(text.len(), chars);
            assert!(text.bytes().all(|byte| byte == b'x'));
            let (wire, largest, chunks) = (host.wire_bytes, host.largest_frame, host.frames);
            let (id, request) = host.request().await;
            assert!(matches!(request, Request::Call { path, arguments }
                if path == ["read"] && arguments["path"] == "barrier"));
            let pid = host.child.id().unwrap();
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            let peak = status
                .lines()
                .find_map(|line| line.strip_prefix("VmHWM:"))
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            host.resolve(id, Value::Null).await;
            host.success().await;
            let sample = json!({"chars": chars, "peak_kib": peak, "wire": wire, "largest": largest, "chunks": chunks});
            println!("WORKER_MEASUREMENT {sample}");
        }
        sizes.rotate_left(1);
    }
}

#[tokio::test]
async fn literal_tool_paths_and_complete_large_typed_results_round_trip() {
    let mut host = Host::start(r#"
        const name = 'look-up/raw';
        const result = await tools.MCP.Docs[name]({min:-9223372036854775808n});
        if (typeof result.seq !== 'bigint' || typeof result.safe !== 'number') throw Error('integer conversion');
        const response = await tools['tools.write']({...result, hidden:result.hidden === undefined});
        text('{"ordinary":"text"}');
        text(result.body);
        return [result.seq, result.min, result.isError, response];
    "#).await;
    let (id, request) = host.request().await;
    assert_eq!(
        request,
        Request::Call {
            path: vec!["MCP".into(), "Docs".into(), "look-up/raw".into()],
            arguments: json!({"min": i64::MIN}).as_object().unwrap().clone(),
        }
    );
    let body = "z🦀".repeat(300_000);
    let mut data = json!({"seq":u64::MAX,"min":i64::MIN,"safe":9_007_199_254_740_991_i64,
        "body":body,"null":null,"false":false,"zero":0,"array":[],"object":{},"__proto__":{"kept":true},"isError":true});
    host.resolve(id, data.clone()).await;
    let (id, request) = host.request().await;
    data["hidden"] = json!(true);
    assert_eq!(
        request,
        Request::Call {
            path: vec!["tools.write".into()],
            arguments: data.as_object().unwrap().clone()
        }
    );
    host.resolve(id, Value::Null).await;
    host.output(Output::Text {
        value: json!(r#"{"ordinary":"text"}"#),
    })
    .await;
    host.output(Output::Text { value: json!(body) }).await;
    host.output(Output::Return {
        value: json!([u64::MAX, i64::MIN, true, null]),
    })
    .await;
    host.success().await;
}

#[tokio::test]
async fn promise_rejection_retains_host_diagnostics_and_early_return_discards_pending_work() {
    let mut host = Host::start(
        r"
        const one = tools.read({}).catch(e => [e.code, e.message]);
        const two = tools.bash({});
        return await Promise.all([one, two]);
    ",
    )
    .await;
    let (one, _) = host.request().await;
    let (two, _) = host.request().await;
    host.resolve(two, json!({"exit_code":3, "output":"failed"}))
        .await;
    host.reject(one, "denied", "path was not approved").await;
    host.output(Output::Return {
        value: json!([["denied","path was not approved"],{"exit_code":3,"output":"failed"}]),
    })
    .await;
    host.success().await;

    let mut host = Host::start("tools.read({}); return 1;").await;
    let _ = host.request().await;
    host.output(Output::Return { value: json!(1) }).await;
    host.success().await;

    let mut host = Host::start("await Promise.all([tools.read({}), tools.ask({})]);").await;
    let (first, _) = host.request().await;
    let _ = host.request().await;
    host.reject(first, "denied", "one child remains").await;
    assert_eq!(
        host.failed(FailureKind::Script).await,
        "Error [denied]: one child remains"
    );
}

#[tokio::test]
async fn an_unrepresentable_native_number_rejects_one_call_without_losing_siblings() {
    let mut host = Host::start(r"
        const bad = tools.large({}).catch(e => [e.code, e.message.includes('unsafe floating-point integer')]);
        const sibling = tools.read({});
        return [await bad, await sibling, await tools.next({})];
    ").await;
    let (bad, _) = host.request().await;
    let (sibling, _) = host.request().await;
    host.resolve(bad, json!(1.0e30)).await;
    host.resolve(sibling, json!(false)).await;
    let (next, _) = host.request().await;
    host.resolve(next, json!(0)).await;
    host.output(Output::Return {
        value: json!([["invalid_value", true], false, 0]),
    })
    .await;
    host.success().await;
}

#[tokio::test]
async fn queued_calls_keep_argument_snapshots_beyond_both_old_quotas() {
    let mut host = Host::start(
        r"
        const args = {i:0};
        const work = Array.from({length:300}, (_, i) => {args.i = i; return tools.read(args);});
        args.i = -1;
        const values = await Promise.all(work);
        return [values.length, values[0], values[299]];
    ",
    )
    .await;
    let mut outstanding = std::collections::VecDeque::new();
    for i in 0..300 {
        let (id, request) = host.request().await;
        let Request::Call { arguments, .. } = request else {
            panic!("expected a call");
        };
        assert_eq!(arguments["i"], i);
        outstanding.push_back((id, i));
        if outstanding.len() == MAX_PENDING_REQUESTS {
            let (id, index) = outstanding.pop_front().unwrap();
            host.resolve(id, json!(index)).await;
        }
    }
    for (id, index) in outstanding.into_iter().rev() {
        host.resolve(id, json!(index)).await;
    }
    host.output(Output::Return {
        value: json!([300, 0, 299]),
    })
    .await;
    host.success().await;
}

#[tokio::test]
async fn exit_freezes_overlay_and_discards_remaining_calls_even_if_caught() {
    let mut host = Host::with_store(
        r"
        const v = load('old'); v.x++; text(load('old'));
        store('old', v); v.x++; text(load('old'));
        store('zero', 0); store('flag', false); store('n', null);
        store('gone', undefined); store('absent', undefined);
        text([load('gone') === undefined, load('zero'), load('flag'), load('n')]);
        tools.ask({});
        try { exit(); } catch { store('ignored', true); }
        return 'never';
    ",
        BTreeMap::from([("old".into(), json!({"x":1})), ("gone".into(), json!(3))]),
    )
    .await;
    for value in [
        json!({"x":1}),
        json!({"x":2}),
        json!([true, 0, false, null]),
    ] {
        host.output(Output::Text { value }).await;
    }
    let _ = host.request().await;
    let changes = host.success().await;
    assert_eq!(
        changes.set,
        BTreeMap::from([
            ("old".into(), json!({"x":2})),
            ("zero".into(), json!(0)),
            ("flag".into(), json!(false)),
            ("n".into(), Value::Null)
        ])
    );
    assert_eq!(
        changes.delete,
        ["gone".to_owned(), "absent".to_owned()].into()
    );
}

#[tokio::test]
async fn store_json_counts_utf16_units_and_chunked_snapshot_and_changes_are_complete() {
    let data = "雪".repeat(262_141);
    let snapshot = BTreeMap::from([("a".into(), json!(data)), ("b".into(), json!(data))]);
    let mut host = Host::with_store(
        r"
        store('c', load('a')); store('d', load('b'));
        try { store('e', 0); } catch (e) { text(e.message); }
        return load('e') === undefined;
    ",
        snapshot,
    )
    .await;
    let WorkerMessage::Output {
        output: Output::Text { value },
        ..
    } = host.read().await
    else {
        panic!("missing store error")
    };
    assert!(value.as_str().unwrap().contains("1048576"));
    host.output(Output::Return { value: json!(true) }).await;
    let changes = host.success().await;
    assert_eq!(changes.set["c"], data);
    assert_eq!(changes.set["d"], data);
    let reason = Host::start("store('k', '🦀'.repeat(131072));")
        .await
        .failed(FailureKind::Script)
        .await;
    assert!(reason.contains("262144"));
}

#[tokio::test]
async fn invalid_values_do_not_invoke_getters_or_silently_coerce_data() {
    for expression in [
        "NaN",
        "Infinity",
        "Symbol()",
        "() => 1",
        "new Map()",
        "18446744073709551616n",
        "-9223372036854775809n",
        "9007199254740993",
        "[,0]",
        "({x: undefined})",
        "'\\ud800'",
        "new Proxy({}, {})",
    ] {
        Host::start(&format!("return {expression};"))
            .await
            .failed(FailureKind::InvalidValue)
            .await;
    }
    Host::start("const o = {}; o.self = o; return o;")
        .await
        .failed(FailureKind::InvalidValue)
        .await;
    for expression in ["tools.read", "Promise.resolve({})", "{x:NaN}", "() => 1"] {
        Host::start(&format!("store('key', {expression});"))
            .await
            .failed(FailureKind::Script)
            .await;
    }
    let mut host = Host::start(r"
        let touched = false;
        const object = {get danger() { touched = true; return 1; }};
        const errors = await Promise.all([tools.read(object), tools.read(), tools.read({}, {}), tools.read([])].map(p => p.catch(e => e.code)));
        return [errors, touched];
    ").await;
    host.output(Output::Return {
        value: json!([
            [
                "invalid_value",
                "invalid_value",
                "invalid_value",
                "invalid_value"
            ],
            false
        ]),
    })
    .await;
    host.success().await;
}

#[tokio::test]
async fn console_and_detected_images_survive_script_failure_in_emission_order() {
    let mut host = Host::start(
        r"
        store('discard', true);
        console.log('one', {a:false}, 0); console.info(null); console.warn('warn');
        image('data:image/jpeg;base64,iVBORw0KGgo=');
        image({image_url:'data:;base64,R0lG ODlh'});
        image({type:'image',data:'/9j/4A==',mimeType:'image/jpeg',note:'note'});
        image({type:'image',data:'UklGRgAAAABXRUJQ',mimeType:'image/webp'});
        console.error(new Error('oops')); console.debug('debug', undefined);
        throw Error('failure after output');
    ",
    )
    .await;
    for line in [r#"one {"a":false} 0"#, "null", "warn"] {
        host.output(Output::Console { line: line.into() }).await;
    }
    for (data, mime_type) in [
        ("iVBORw0KGgo=", "image/png"),
        ("R0lGODlh", "image/gif"),
        ("/9j/4A==", "image/jpeg"),
        ("UklGRgAAAABXRUJQ", "image/webp"),
    ] {
        host.output(Output::Image {
            data: data.into(),
            mime_type: mime_type.into(),
        })
        .await;
    }
    for line in ["Error: oops", "debug undefined"] {
        host.output(Output::Console { line: line.into() }).await;
    }
    let failure = host.failed(FailureKind::Script).await;
    assert!(failure.starts_with("Error: failure after output\n"));
    assert!(failure.contains("codemode.js:"));
    for invalid in [
        "'https://example.org/photo'",
        "{image_url:'http://example.org/'}",
        "{path:'/tmp/file'}",
        "'data:;base64,bad'",
        "'data:;base64,AAAA'",
    ] {
        Host::start(&format!("image({invalid});"))
            .await
            .failed(FailureKind::Script)
            .await;
    }
}

#[tokio::test]
async fn budgets_and_stalls_are_terminal_and_retain_partial_output() {
    let mut host =
        Host::start("text('first'); try {text('x'.repeat(16777216))} catch {} return 3;").await;
    host.output(Output::Text {
        value: json!("first"),
    })
    .await;
    host.failed(FailureKind::OutputLimit).await;
    let mut host =
        Host::start("store('discard',0); text(null); await new Promise(() => {});").await;
    host.output(Output::Text { value: Value::Null }).await;
    host.failed(FailureKind::StalledPromise).await;
    let error = Host::start("throw Error('😀'.repeat(3000));")
        .await
        .failed(FailureKind::Script)
        .await;
    assert!(!error.is_empty() && error.len() <= MAX_DIAGNOSTIC_BYTES);
    assert!(
        error
            .strip_prefix("Error: ")
            .unwrap()
            .chars()
            .all(|c| c == '😀')
    );
    Host::start("return new ArrayBuffer(257 * 1024 * 1024);")
        .await
        .failed(FailureKind::Script)
        .await;
}

#[tokio::test]
async fn runtime_has_no_ambient_io_models_or_deleted_helpers() {
    let mut host = Host::start(
        r"
        let imported = true;
        try { await import('os'); } catch { imported = false; }
        return [typeof require, typeof process, typeof fetch, typeof std, typeof os,
                typeof setTimeout, typeof models, typeof sources, imported];
    ",
    )
    .await;
    host.output(Output::Return {
        value: json!([
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            false
        ]),
    })
    .await;
    host.success().await;
    Host::start("return 1; }; text('outside'); async function injected() {")
        .await
        .failed(FailureKind::Syntax)
        .await;
    Host::start("// @options: {\"timeout_seconds\":-1}\nawait tools.write({});")
        .await
        .failed(FailureKind::Syntax)
        .await;
}

#[tokio::test]
async fn explicit_timeout_interrupts_vm_host_wait_and_blocked_output() {
    for body in ["while(true) {}", "while(true) { await Promise.resolve(); }"] {
        Host::start(&format!(
            "// @options: {{\"timeout_seconds\":0.180}}\n{body}"
        ))
        .await
        .failed(FailureKind::DeadlineExceeded)
        .await;
    }
    let mut host =
        Host::start("// @options: {\"timeout_seconds\":0.350}\nawait tools.ask({});").await;
    let _ = host.request().await;
    host.failed(FailureKind::DeadlineExceeded).await;
    let mut host =
        Host::start("// @options: {\"timeout_seconds\":0.250}\ntext('x'.repeat(1500000));").await;
    let status = timeout(FIXTURE_TIMEOUT, host.child.wait())
        .await
        .expect("worker must exit despite a full pipe")
        .unwrap();
    assert!(!status.success());

    let mut host = Host::start("text('running'); while(true) {}").await;
    host.output(Output::Text {
        value: json!("running"),
    })
    .await;
    host.send(HostMessage::Cancel {}).await;
    host.failed(FailureKind::Cancelled).await;
}

#[tokio::test]
async fn invalid_frames_or_reply_ids_fail_without_waiting_for_more() {
    let mut host = Host::spawn();
    host.write(&u32::try_from(MAX_FRAME_BYTES + 1).unwrap().to_be_bytes())
        .await;
    assert!(
        !timeout(FIXTURE_TIMEOUT, host.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert_eq!(host.stdout.read(&mut [0]).await.unwrap(), 0);
    for bytes in [&[][..], &[0, 0, 0, 12, b'{'][..]] {
        let mut host = Host::start("await api();").await;
        let _ = host.request().await;
        host.write(bytes).await;
        drop(host.stdin.take());
        let kind = if bytes.is_empty() {
            FailureKind::HostDisconnected
        } else {
            FailureKind::Protocol
        };
        host.failed(kind).await;
    }
    let mut host = Host::start("await api();").await;
    let (id, _) = host.request().await;
    host.resolve(id + 1, json!({})).await;
    host.failed(FailureKind::Protocol).await;
}

#[tokio::test]
async fn virtual_clock_and_random_are_reproducible_across_real_workers() {
    let mut runs = Vec::new();
    for _ in 0..2 {
        let mut host = Host::start(
            r"
            const d = new Date();
            class Sub extends Date {}
            const before = [Date.now(), +d, +new Sub(), +new d.constructor(),
                Date() === d.toString(), new Date(2000, 0).getTimezoneOffset(),
                Date.parse('1970-01-01T00:00:00'), Date.UTC(1970,0), performance.timeOrigin,
                typeof WeakRef, typeof FinalizationRegistry, performance.now()];
            text(before);
            const first = Math.random();
            const list = ALL_TOOLS;
            const sync = Date.now();
            await tools.read({});
            return [first, Math.random(), sync, Date.now(), performance.now(), list];
        ",
        )
        .await;
        host.output(Output::Text {
            value: json!([
                1000,
                1000,
                1000,
                1000,
                true,
                0,
                0,
                0,
                1000,
                "undefined",
                "undefined",
                0
            ]),
        })
        .await;
        assert_eq!(host.request().await.0, 1);
        host.resolve(1, json!(42)).await;
        assert_eq!(host.request().await.0, 2);
        assert_eq!(
            host.frame().await,
            WorkerMessage::Idle {
                id: 4,
                frontier: Frontier {
                    issued: 2,
                    delivered: 1,
                    outputs: 1
                }
            }
        );
        host.resolve(2, Value::Null).await;
        let WorkerMessage::Output {
            output: Output::Return { value },
            ..
        } = host.frame().await
        else {
            panic!("return")
        };
        assert_ne!(value[0], value[1]);
        assert_eq!(
            &value.as_array().unwrap()[2..],
            &[json!(1001), json!(1002), json!(2), json!(42)]
        );
        runs.push(value);
        host.success().await;
    }
    assert_eq!(runs[0], runs[1]);
}

#[tokio::test]
async fn release_acknowledges_idle_frontier_without_a_terminal_result() {
    let mut host = Host::start("text(1); await tools.ask({});").await;
    host.output(Output::Text { value: json!(1) }).await;
    assert_eq!(host.request().await.0, 1);
    let frontier = Frontier {
        issued: 1,
        delivered: 0,
        outputs: 1,
    };
    assert_eq!(host.frame().await, WorkerMessage::Idle { id: 3, frontier });
    host.send(HostMessage::Release {}).await;
    assert_eq!(
        host.frame().await,
        WorkerMessage::Released { id: 4, frontier }
    );
    assert!(
        timeout(FIXTURE_TIMEOUT, host.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert_eq!(host.stdout.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn incompatible_fingerprint_stops_before_the_script_can_issue_a_call() {
    let mut host = Host::spawn();
    host.send(HostMessage::Start {
        fingerprint: "incompatible".into(),
        environment: Environment {
            start_ms: 1000,
            seed: 1,
        },
        code: "await tools.write({});".into(),
        timeout_seconds: None,
        store: BTreeMap::new(),
    })
    .await;
    assert!(
        host.failed(FailureKind::Protocol)
            .await
            .contains("fingerprint")
    );
}

#[tokio::test]
async fn invalid_delivery_order_or_clock_never_releases_a_callback() {
    for (sequence, time_ms) in [(2, 1001), (1, 999)] {
        let mut host = Host::start("await tools.read({}); await tools.write({});").await;
        let (id, _) = host.request().await;
        host.send(HostMessage::Reply(Delivery {
            id,
            sequence,
            time_ms,
            reply: Reply::Fulfilled { value: Value::Null },
        }))
        .await;
        host.failed(FailureKind::Protocol).await;
    }
}

#[tokio::test]
async fn terminal_checkpoint_includes_calls_beyond_the_transport_window() {
    let mut host = Host::start(&format!(
        "text(1); for(let i=0;i<={MAX_PENDING_REQUESTS};++i) tools.read({{i}}); void ALL_TOOLS; exit();"
    )).await;
    host.output(Output::Text { value: json!(1) }).await;
    let count = u32::try_from(MAX_PENDING_REQUESTS).unwrap() + 2;
    for expected in 1..=count {
        let (id, request) = host.request().await;
        assert_eq!(id, expected);
        assert_eq!(request.synchronous(), id == count);
    }
    host.resolve(count, json!([])).await;
    let WorkerMessage::Finished {
        frontier, result, ..
    } = host.frame().await
    else {
        panic!("expected terminal checkpoint")
    };
    assert_eq!(
        frontier,
        Frontier {
            issued: count,
            delivered: 1,
            outputs: 1
        }
    );
    assert!(matches!(result, RunResult::Succeeded { .. }));
    assert!(
        timeout(FIXTURE_TIMEOUT, host.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[path = "ipc/measure.rs"]
mod measure;

#[tokio::test]
async fn exceptions_report_script_coordinates_without_running_custom_accessors() {
    let mut host =
        Host::start("// @options: {}\nconst tools = await api().searchTools('web');").await;
    let _ = host.request().await;
    let error = host.failed(FailureKind::Script).await;
    assert!(error.contains("TypeError: not a function"), "{error}");
    assert!(error.contains("codemode.js:2:27"), "{error}");
    let error = Host::start("function bad() { emit(1); }\nbad();")
        .await
        .failed(FailureKind::Script)
        .await;
    assert!(
        error.contains("ReferenceError: emit is not defined"),
        "{error}"
    );
    assert!(
        error.contains("text(value)")
            && error.contains("codemode.js:1:")
            && error.contains("codemode.js:2:")
    );
    let error = Host::start("'你好'; missing")
        .await
        .failed(FailureKind::Script)
        .await;
    assert!(error.contains("codemode.js:1:7"), "{error}");
    let error = Host::start(r#"return eval("\n\n\n\nfoo()");"#)
        .await
        .failed(FailureKind::Script)
        .await;
    assert!(
        error.contains("codemode.js:1:") && !error.contains("codemode.js:2:"),
        "{error}"
    );
    let error = Host::start("const api = await api();")
        .await
        .failed(FailureKind::Script)
        .await;
    assert!(error.contains("hides the global api"), "{error}");
    let error = Host::start("const e = new Error('safe'); for (const key of ['name','stack']) Object.defineProperty(e,key,{get(){ text('unexpected'); throw 1; }}); throw e;")
        .await.failed(FailureKind::Script).await;
    assert!(error.starts_with("Error: safe"), "{error}");
}
