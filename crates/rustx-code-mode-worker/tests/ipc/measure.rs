use super::{Host, Output, Request, StoreChanges};
use serde_json::json;
use std::time::Instant;

#[tokio::test]
#[ignore = "offline worker startup and historical reply measurements"]
async fn measure_worker_replay() {
    for (workload, calls, bytes) in [
        ("fresh", 0, 0),
        ("single", 1, 32),
        ("parallel", 16, 32),
        ("serial", 64, 32),
        ("serial", 256, 32),
        ("serial", 64, 65_536),
        ("serial", 4, 1_048_576),
    ] {
        let body = if workload == "parallel" {
            "await Promise.all(Array.from({length: count}, (_, i) => read(i)));"
        } else {
            "for (let i = 0; i < count; ++i) await read(i);"
        };
        let source = format!(
            r"
            const count = {calls};
            let checked = 0;
            async function read(i) {{
                const value = await tools.read({{i}});
                if (value.index !== i || value.body.length !== {bytes}
                    || value.body.at(-1) !== 'x') throw Error('wrong answer');
                checked += value.body.length;
            }}
            {body}
            return checked;
        "
        );
        let replies: Vec<_> = (0..calls)
            .map(|i| json!({ "index": i, "body": "x".repeat(bytes) }))
            .collect();
        let start = Instant::now();
        let mut host = Host::start(&source).await;
        let mut parallel = Vec::new();
        for (i, reply) in replies.into_iter().enumerate() {
            let (id, request) = host.request().await;
            assert!(matches!(request, Request::Call { path, arguments }
                if path == ["read"] && arguments["i"] == i));
            if workload == "parallel" {
                parallel.push((id, reply));
            } else {
                host.resolve(id, reply).await;
            }
        }
        for (id, reply) in parallel.into_iter().rev() {
            host.resolve(id, reply).await;
        }
        host.output(Output::Return {
            value: json!(calls * bytes),
        })
        .await;
        assert_eq!(host.success().await, StoreChanges::default());
        let elapsed_us = start.elapsed().as_micros();
        let result =
            json!({"workload":workload,"calls":calls,"bytes":bytes,"elapsed_us":elapsed_us});
        println!("WORKER_REPLAY {result}");
    }
}
