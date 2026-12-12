use std::process::Stdio;
use std::time::Duration;

use rustx_code_mode_protocol::{
    FailureKind, HostError, HostMessage, ImageRef, MAX_BRIDGE_BYTES, MAX_DIAGNOSTIC_BYTES,
    MAX_FRAME_BYTES, MAX_OUTPUT_BYTES, MAX_PENDING_REQUESTS, MAX_RECORD_BYTES, MAX_TOOL_CALLS,
    Output, Reply, Request, RequestId, RunResult, ToolRef, WorkerMessage, decode_worker,
    encode_host,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

const FIXTURE_TIMEOUT: Duration = Duration::from_secs(6);

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    next_id: RequestId,
}

impl Host {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rustx-code-mode-worker"))
            .env_clear()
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
        }
    }

    async fn start(code: &str, timeout_ms: u64, output_limit: usize) -> Self {
        let mut host = Self::spawn();
        host.send(HostMessage::Start {
            code: code.into(),
            timeout_ms,
            output_limit,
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
        let frame = timeout(FIXTURE_TIMEOUT, async {
            let len = self.stdout.read_u32().await.unwrap() as usize;
            assert!(len <= MAX_RECORD_BYTES);
            let mut bytes = vec![0; len];
            self.stdout.read_exact(&mut bytes).await.unwrap();
            decode_worker(&bytes).unwrap()
        })
        .await
        .expect("worker must send a frame");
        let id = match &frame {
            WorkerMessage::Request { id, .. }
            | WorkerMessage::Output { id, .. }
            | WorkerMessage::Finished { id, .. } => *id,
        };
        assert_eq!(id, self.next_id);
        self.next_id += 1;
        frame
    }

    async fn request(&mut self) -> (RequestId, Request) {
        let WorkerMessage::Request { id, request } = self.read().await else {
            panic!("expected a bridge request");
        };
        (id, request)
    }

    async fn resolve(&mut self, id: RequestId, value: Value) {
        self.send(HostMessage::Reply {
            id,
            reply: Reply::Fulfilled { value },
        })
        .await;
    }

    async fn reject(&mut self, id: RequestId, code: &str, message: &str) {
        self.send(HostMessage::Reply {
            id,
            reply: Reply::Rejected {
                error: HostError {
                    code: code.into(),
                    message: message.into(),
                },
            },
        })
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

    async fn failed(self, expected: FailureKind) -> String {
        let RunResult::Failed { error } = self.finish().await else {
            panic!("expected worker failure {expected:?}");
        };
        assert_eq!(error.kind, expected);
        error.message
    }
}

fn reference() -> ToolRef {
    ToolRef {
        source: "docs".into(),
        tool: "lookup/raw".into(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn discovery_calls_and_selected_outputs_are_lossless() {
    let mut host = Host::start(r#"
        const page = await sources({ cursor: 'next' });
        const matches = await api({ source: 'docs', query: 'lookup', cursor: 'more' });
        const ref = matches.tools[0].reference;
        const schema = await api(ref);
        const outcome = await tools.call(ref, { seq: schema.max, min: -9223372036854775808n });
        const data = outcome.structuredContent;
        if (typeof data.seq !== 'bigint' || typeof data.safe !== 'number') throw Error('wrong integer types');
        const sent = await tools.call(ref, { ...data, hidden: data.hidden === undefined });
        text({ title: page.sources[0].title, tool: matches.tools[0].title, seq: data.seq, min: data.min });
        text('{"ordinary":"text"}');
        image(outcome.content[0].reference);
        return { count: data.body.length, status: sent.status, isError: sent.isError };
    "#, 5000, MAX_OUTPUT_BYTES).await;

    let (id, request) = host.request().await;
    assert_eq!(
        request,
        Request::Sources {
            cursor: Some("next".into())
        }
    );
    host.resolve(
        id,
        json!({"sources":[{"id":"docs","title":"Document library","state":"ready"}]}),
    )
    .await;
    let (id, request) = host.request().await;
    assert_eq!(
        request,
        Request::SearchTools {
            source: "docs".into(),
            query: Some("lookup".into()),
            cursor: Some("more".into())
        }
    );
    host.resolve(
        id,
        json!({"tools": [{"reference": reference(), "title": "Lookup"}]}),
    )
    .await;
    let (id, request) = host.request().await;
    assert_eq!(
        request,
        Request::DescribeTool {
            reference: reference()
        }
    );
    host.resolve(id, json!({"max":u64::MAX,"inputSchema":{"type":"object"}}))
        .await;
    let (id, request) = host.request().await;
    assert_eq!(
        request,
        Request::Call {
            reference: reference(),
            arguments: json!({"seq":u64::MAX,"min":i64::MIN})
                .as_object()
                .unwrap()
                .clone()
        }
    );
    let image = ImageRef {
        artifact_id: "managed-image-001".into(),
        alt: Some("Preview".into()),
    };
    let mut data = json!({"seq":u64::MAX,"min":i64::MIN,"safe": 9_007_199_254_740_991_i64,
        "body":"z".repeat(200_000),"null":null,"false":false,"zero":0,"array":[],"object":{},"__proto__":{"kept":true}});
    host.resolve(id, json!({"status":"succeeded","isError":false,"structuredContent":data,"content":[{"type":"image","reference":image}]})).await;
    let (id, request) = host.request().await;
    data["hidden"] = json!(true);
    assert_eq!(
        request,
        Request::Call {
            reference: reference(),
            arguments: data.as_object().unwrap().clone()
        }
    );
    host.resolve(id, json!({"status":"failed","isError":true}))
        .await;
    host.output(Output::Text {
        value: json!({"title":"Document library","tool":"Lookup","seq":u64::MAX,"min":i64::MIN}),
    })
    .await;
    host.output(Output::Text {
        value: json!(r#"{"ordinary":"text"}"#),
    })
    .await;
    host.output(Output::Image { reference: image }).await;
    host.output(Output::Return {
        value: json!({"count":200_000,"status":"failed","isError":true}),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}

#[tokio::test(flavor = "current_thread")]
async fn referenced_result_pages_round_trip_byte_offsets() {
    let mut host = Host::start(
        r"
        const result = await tools.call({source:'docs',tool:'lookup/raw'}, {});
        const artifact_id = result.original.artifact_id;
        const first = await tools.readResult({artifact_id});
        const last = await tools.readResult({artifact_id, byte_offset:first.next_byte_offset});
        if (last.next_byte_offset !== null) throw Error('missing EOF');
        return JSON.parse(first.text + last.text);
    ",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let (id, _) = host.request().await;
    host.resolve(
        id,
        json!({"projection":"referenced","original":{"artifact_id":"artifact_3"}}),
    )
    .await;
    for (offset, text, next) in [(0, "[\"尾\",", Some(7)), (7, "null]", None)] {
        let (id, request) = host.request().await;
        assert_eq!(
            request,
            Request::ReadResult {
                artifact_id: "artifact_3".into(),
                byte_offset: offset
            }
        );
        host.resolve(id, json!({"text":text, "next_byte_offset":next}))
            .await;
    }
    host.output(Output::Return {
        value: json!(["尾", null]),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}

#[tokio::test(flavor = "current_thread")]
async fn replies_are_correlated_and_only_admission_failures_reject() {
    let mut host = Host::start(
        r"
        const results = await Promise.all([
            tools.call({source:'docs',tool:'lookup/raw'}, {i:1}).catch(e => [e.code, e.message]),
            tools.call({source:'docs',tool:'lookup/raw'}, {i:2})
        ]);
        return results;
    ",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let (first, _) = host.request().await;
    let (second, _) = host.request().await;
    host.resolve(second, json!({"status":"failed","isError":true}))
        .await;
    host.reject(first, "unknown_source", "source is unavailable")
        .await;
    host.output(Output::Return { value: json!([["unknown_source", "source is unavailable"], {"status":"failed","isError":true}]) }).await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}

#[tokio::test(flavor = "current_thread")]
async fn returning_with_pending_work_and_early_rejection_are_terminal() {
    let ref_js = "{source:'docs',tool:'lookup/raw'}";
    let mut host = Host::start(
        &format!("tools.call({ref_js}, {{}}); return 1;"),
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let _ = host.request().await;
    assert!(
        host.failed(FailureKind::PendingRequests)
            .await
            .contains("unresolved")
    );

    let mut host = Host::start(
        &format!(
            "await Promise.all([tools.call({ref_js}, {{i:1}}), tools.call({ref_js}, {{i:2}})]);"
        ),
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let (first, _) = host.request().await;
    let _ = host.request().await;
    host.reject(first, "denied", "independent child still pending")
        .await;
    assert_eq!(
        host.failed(FailureKind::Script).await,
        "independent child still pending"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn vm_rejects_non_json_without_coercing_values() {
    for expression in [
        "NaN",
        "Infinity",
        "Symbol()",
        "() => 1",
        "new Map()",
        "18446744073709551616n",
        "-9223372036854775809n",
        "[,0]",
        "({x: undefined})",
        "'\\ud800'",
        "new Proxy({}, {})",
    ] {
        Host::start(&format!("return {expression};"), 5000, MAX_OUTPUT_BYTES)
            .await
            .failed(FailureKind::InvalidValue)
            .await;
    }
    Host::start(
        "const o = {}; o.self = o; return o;",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await
    .failed(FailureKind::InvalidValue)
    .await;
    let mut host = Host::start(
        r"
        let touched = false;
        const object = {get danger() { touched = true; return 1; }};
        try { await tools.call({source:'docs',tool:'lookup/raw'}, object); }
        catch (e) { return [e.code, touched]; }
    ",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    host.output(Output::Return {
        value: json!(["invalid_value", false]),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}

#[tokio::test(flavor = "current_thread")]
async fn output_has_a_shared_budget_and_diagnostics_are_bounded() {
    let mut host = Host::start("text('x'.repeat(100)); return 'y'.repeat(100);", 5000, 300).await;
    host.output(Output::Text {
        value: json!("x".repeat(100)),
    })
    .await;
    host.failed(FailureKind::OutputLimit).await;

    let mut host = Host::start("text(null); return;", 5000, MAX_OUTPUT_BYTES).await;
    host.output(Output::Text { value: Value::Null }).await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});

    let error = Host::start("throw Error('😀'.repeat(3000));", 5000, MAX_OUTPUT_BYTES)
        .await
        .failed(FailureKind::Script)
        .await;
    assert_ne!(error, "");
    assert!(error.len() <= MAX_DIAGNOSTIC_BYTES);
    assert!(error.chars().all(|c| c == '😀'));
}

#[tokio::test(flavor = "current_thread")]
async fn worker_limits_and_retires_a_stalled_or_cancelled_vm() {
    Host::start("while (true) {}", 180, MAX_OUTPUT_BYTES)
        .await
        .failed(FailureKind::DeadlineExceeded)
        .await;
    Host::start(
        "while (true) { await Promise.resolve(); }",
        180,
        MAX_OUTPUT_BYTES,
    )
    .await
    .failed(FailureKind::DeadlineExceeded)
    .await;
    Host::start("await new Promise(() => {});", 5000, MAX_OUTPUT_BYTES)
        .await
        .failed(FailureKind::StalledPromise)
        .await;
    Host::start(
        "return new ArrayBuffer(65 * 1024 * 1024);",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await
    .failed(FailureKind::Script)
    .await;
    Host::start(
        "return 1; }; text('outside'); async function injected() {",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await
    .failed(FailureKind::Syntax)
    .await;
    let mut host = Host::start("text('running'); while (true) {}", 5000, MAX_OUTPUT_BYTES).await;
    host.output(Output::Text {
        value: json!("running"),
    })
    .await;
    host.send(HostMessage::Cancel {}).await;
    host.failed(FailureKind::Cancelled).await;

    let mut host = Host::start("return await sources();", 350, MAX_OUTPUT_BYTES).await;
    let _ = host.request().await;
    host.failed(FailureKind::DeadlineExceeded).await;
}

#[tokio::test(flavor = "current_thread")]
async fn stdout_backpressure_cannot_keep_the_worker_alive_past_its_deadline() {
    let mut host = Host::start(
        "await sources({cursor:'x'.repeat(900000)});",
        250,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let status = timeout(FIXTURE_TIMEOUT, host.child.wait())
        .await
        .expect("worker must exit even when stdout is full")
        .unwrap();
    assert!(!status.success());
}

#[tokio::test(flavor = "current_thread")]
async fn code_has_no_host_io_and_images_require_managed_references() {
    let mut host = Host::start(
        r"
        let imported = true;
        try { await import('os'); } catch { imported = false; }
        let invalidImage;
        try { image({ path: '/tmp/image.png' }); } catch (e) { invalidImage = e.code; }
        return [typeof require, typeof process, typeof fetch, typeof std, typeof os,
                typeof setTimeout, typeof load, imported, invalidImage];
    ",
        5000,
        MAX_OUTPUT_BYTES,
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
            false,
            "invalid_value"
        ]),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}

#[tokio::test(flavor = "current_thread")]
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
        let mut host = Host::start("await sources();", 5000, MAX_OUTPUT_BYTES).await;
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
    let mut host = Host::start("await sources();", 5000, MAX_OUTPUT_BYTES).await;
    let (id, _) = host.request().await;
    host.resolve(id + 1, json!({})).await;
    host.failed(FailureKind::Protocol).await;
}

#[tokio::test(flavor = "current_thread")]
async fn admission_respects_count_and_aggregate_bytes_until_replies_arrive() {
    let mut host = Host::start(
        &format!(
            r"
        const waiting = Array.from({{length: {MAX_PENDING_REQUESTS}}}, () => sources());
        const early = await sources().catch(e => e.code);
        await Promise.all(waiting);
        return [early, await sources()];
    "
        ),
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let mut ids = Vec::new();
    for _ in 0..MAX_PENDING_REQUESTS {
        ids.push(host.request().await.0);
    }
    for id in ids.into_iter().rev() {
        host.resolve(id, Value::Null).await;
    }
    let (id, _) = host.request().await;
    host.resolve(id, json!(true)).await;
    host.output(Output::Return {
        value: json!(["bridge_limit", true]),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});

    let mut host = Host::start(
        r"
        const cursor = 'x'.repeat(900000);
        const pending = Array.from({length: 9}, () => sources({cursor}).catch(e => e.code));
        const values = await Promise.all(pending);
        return values.filter(v => v === 'bridge_limit').length;
    ",
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let count = (MAX_BRIDGE_BYTES - 3 * MAX_FRAME_BYTES) / 900_000;
    let mut ids = Vec::new();
    for _ in 0..count {
        let (id, request) = host.request().await;
        assert!(matches!(request, Request::Sources { cursor: Some(ref c) } if c.len() == 900_000));
        ids.push(id);
    }
    for id in ids.into_iter().rev() {
        host.resolve(id, Value::Null).await;
    }
    host.output(Output::Return {
        value: json!(9 - count),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}

#[tokio::test(flavor = "current_thread")]
async fn tool_call_caps_are_enforced_and_released_at_the_right_boundaries() {
    let mut host = Host::start(
        &format!(
            r"
        const ref = {{source:'docs',tool:'lookup/raw'}};
        const pending = Array.from({{length: 4}}, () => tools.call(ref, {{}}));
        const blocked = await tools.call(ref, {{}}).catch(e => e.code);
        await Promise.all(pending);
        for (let i = 4; i < {MAX_TOOL_CALLS}; i++) await tools.call(ref, {{}});
        return [blocked, await tools.call(ref, {{}}).catch(e => e.code)];
    "
        ),
        5000,
        MAX_OUTPUT_BYTES,
    )
    .await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(host.request().await.0);
    }
    for id in ids.into_iter().rev() {
        host.resolve(id, Value::Null).await;
    }
    for _ in 4..MAX_TOOL_CALLS {
        let (id, _) = host.request().await;
        host.resolve(id, Value::Null).await;
    }
    host.output(Output::Return {
        value: json!(["bridge_limit", "bridge_limit"]),
    })
    .await;
    assert_eq!(host.finish().await, RunResult::Succeeded {});
}
