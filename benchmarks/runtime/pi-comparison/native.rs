fn metered_cpu_ns() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

fn peak_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|s| s.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn native_work_meter() {
    let id = "conv_36524fd8-f674-7fc2-8125-06d01fee0e18";

    let tool = std::env::var("METER_CASE").unwrap() == "tool";
    let trace = std::env::var("METER_PASS").unwrap() == "sql";
    let pages = std::env::var_os("METER_PAGES").map(std::path::PathBuf::from);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meter.sqlite");
    let store = Arc::new(MeterStore::open(ConversationId::new(id), &path).unwrap());
    store.initialize(&[]).unwrap();
    let tools = tool_runtime_with_store(id, Some(store.clone()));
    let mut history = MeterHistory::new();
    for i in 0..=4 {
        let mut registry = ToolRegistry::new();
        registry
            .register(
                InstantTool::definition("tool-probe", "probe"),
                Arc::new(InstantTool),
            )
            .unwrap();
        let (lease, _owner) = capability_lease(registry, &tools)
            .await
            .into_lease_and_coordinator();
        let measured = i == 4;
        let mut scripts = Vec::new();
        if measured && tool {
            scripts.push(tool_call_script(&ToolCall {
                id: ToolCallId::new("call-probe"),
                tool_id: ToolId::new("tool-probe"),
                name: "probe".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            }));
        }
        scripts.push(vec![
            ModelEvent::Started,
            ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "done".into(),
            },
            ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            },
        ]);
        let adapter = Arc::new(ScriptedAdapter::new(scripts));
        let mut req = request(&adapter);
        req.attempt_id = AttemptId::for_conversation(&ConversationId::new(id), i);
        req.conversation = history;
        let cancel = AgentCancellation::new(CancellationReason::UserRequested);
        let input = UserMessageBlock {
            id: MessageId::new(format!("human-{i}")),
            content: vec![UserContentBlock::Text(MeterText {
                text: format!("question {i}"),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: Some(chrono::Utc::now()),
        };
        if measured {
            let before = store.load_canonical().unwrap();
            assert_eq!(before.len(), 9);
            store
                .lock()
                .unwrap()
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
            assert_eq!(
                std::fs::metadata(path.with_extension("sqlite-wal"))
                    .unwrap()
                    .len(),
                0
            );
            if trace {
                if let Some(dir) = &pages {
                    std::fs::copy(&path, dir.join("base")).unwrap();
                }
                store.begin_shared_query_work();
                std::thread::scope(|s| {
                    s.spawn(|| store.lock().unwrap().execute_batch("SELECT 123").unwrap())
                        .join()
                        .unwrap()
                });
                let ctrl = meter_sql::take_shared();
                assert_eq!(ctrl.values().map(|w| w.statements).sum::<usize>(), 1);
                assert!(ctrl.values().map(|w| w.steps).sum::<i64>() > 0);
                assert!(meter_sql::take_shared().is_empty());
                println!(
                    "CONTROL foreign_thread=1 vm={} idle=0",
                    ctrl.values().map(|w| w.steps).sum::<i64>()
                );
            }
        }
        let changes = store.lock().unwrap().total_changes();
        let started = std::time::Instant::now();
        let cpu = metered_cpu_ns();
        let execution = meter_entry!(
            store,
            tools,
            input,
            req,
            lease,
            &cancel,
            crate::scripted_suites::support::default_execution_policy(),
            runtime(&adapter),
            &tools,
            crate::agent::AttemptLifecycle::full_access()
        );
        let result = execution.run().await;
        let cpu_ns = metered_cpu_ns() - cpu;
        let wall_ns = started.elapsed().as_nanos();
        let peak_kib = peak_kib();
        assert!(
            matches!(
                result.outcome,
                AttemptOutcome::Completed {
                    finish_reason: ModelFinishReason::Stop
                }
            ),
            "{:?} {:?}",
            result.outcome,
            result.durable_failure
        );
        assert!(result.durable_failure.is_none());
        history = result.conversation;
        if measured {
            let work = if trace {
                let work = meter_sql::take_shared();
                store.finish_shared_query_work();
                work
            } else {
                Default::default()
            };
            let changed = store.lock().unwrap().total_changes() - changes;
            let wal = std::fs::read(path.with_extension("sqlite-wal")).unwrap();
            let size = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize;
            assert_eq!((wal.len() - 32) % (size + 24), 0);
            let markers = wal[32..]
                .chunks_exact(size + 24)
                .filter(|f| f[4..8] != [0; 4])
                .count();
            let mut counts = std::collections::BTreeMap::new();
            let mut steps = 0;
            for scope in work.values() {
                steps += scope.steps;
                for (sql, (calls, vm, _)) in &scope.by_sql {
                    let verb = sql.split_whitespace().next().unwrap().to_ascii_uppercase();
                    *counts.entry(verb).or_insert(0usize) += *calls;
                    println!(
                        "SQL {tool} {calls} {vm} {}",
                        sql.split_whitespace().collect::<Vec<_>>().join(" ")
                    );
                }
            }
            let inputs = adapter
                .requests()
                .iter()
                .map(|r| r.messages.len())
                .collect::<Vec<_>>();
            let canonical = store.load_canonical().unwrap();
            let events = event_history(store.as_ref());
            assert_eq!(canonical.len(), if tool { 13 } else { 11 });
            for request in adapter.requests() {
                let messages = serde_json::to_string(&request.messages).unwrap();
                for j in 0..=4 {
                    assert!(messages.contains(&format!("question {j}")));
                }
                assert_eq!(messages.matches("\"done\"").count(), 4);
            }
            assert!(
                matches!(canonical.last(),Some(MessageBlock::Assistant(a)) if !a.aborted && matches!(&a.content[..],[MeterAnswer::Text(t)] if t.text=="done"))
            );
            assert_eq!(inputs.len(), if tool { 2 } else { 1 });
            assert_eq!(events.iter().filter(|e|matches!(e,RuntimeEvent::ToolExecutionCompleted{result,..} if result.status==ToolExecutionStatus::Success)).count(),usize::from(tool));
            assert!(matches!(
                events.last(),
                Some(RuntimeEvent::AttemptCompleted { .. })
            ));
            assert!(markers > 0 && changed > 0);
            let mut values = serde_json::json!({
                "commits":markers, "wal_bytes":wal.len(), "frames":(wal.len()-32)/(size+24),
                "page_bytes":size,"changes":changed,
            });
            if trace {
                if let Some(dir) = &pages {
                    std::fs::write(dir.join("frames"), &wal).unwrap();
                }
                assert_eq!(markers, counts["COMMIT"]);
                values["verbs"] = serde_json::json!(counts);
                values["vm"] = steps.into();
            } else {
                values["wall_us"] = (wall_ns as f64 / 1e3).into();
                values["cpu_us"] = (cpu_ns as f64 / 1e3).into();
                values["peak_kib"] = peak_kib.into();
            }
            println!("METER {values}");
        }
    }
}
