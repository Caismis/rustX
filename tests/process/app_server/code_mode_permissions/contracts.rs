use super::*;
use rustx_transcript::tools::background::BackgroundLifecycle;
use tokio::io::AsyncWriteExt as _;

pub(super) async fn host_session(
    peer: &mut Peer,
    cwd: PathBuf,
) -> rustx::runtime::identity::ConversationId {
    use {
        rustx::local_runtime::session::SessionPersistentState,
        rustx::tools::host::HostToolDefinition,
        rustx_declarations::runtime::permission::resource::{
            ResourcePermissionSet, ResourcePermissionValue,
        },
    };
    let dynamic_tools = ["lookup", "blocked"].map(|name| HostToolDefinition {
        output_schema: None,
        namespace: Some("business".into()), name: name.into(), description: "Look up a record".into(),
        input_schema: json!({"type":"object", "properties":{
            "key":{"type":"string"},
            "elevation_reason":{"$ref":"#/$defs/level"},
            "options":{"type":"object","properties":{"elevation_reason":{"type":"boolean"}},"required":["elevation_reason"],"additionalProperties":false}
        }, "required":["key","elevation_reason","options"], "additionalProperties":false,
           "$defs":{"level":{"type":"integer","minimum":1}}}),
        permissions: (name == "blocked").then_some(ResourcePermissionSet {
            plan: ResourcePermissionValue::Deny,
            automatic: ResourcePermissionValue::Deny,
            full_access: ResourcePermissionValue::Deny,
        }),
    });
    let MethodResult::SessionTransition {
        thread, session, ..
    } = peer
        .rpc(Method::SessionCreate {
            input_references: None,
            dynamic_tools: dynamic_tools.to_vec().into(),
            settings: SessionPersistentState {
                cwd,
                model: None,
                session_config: None,
                session_resources: None,
            },
        })
        .await
    else {
        panic!("Hosted session creation")
    };
    peer.rpc(Method::SessionName {
        session_id: session.id,
        name: "Hosted script callbacks".into(),
    })
    .await;
    thread.id
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn hosted_callbacks_distinguish_siblings_and_enforce_resource_denial() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Hosted).await;
        let code = r"
            const args = key => ({key, elevation_reason: 7, options: {elevation_reason: false}});
            try { await tools.business.blocked(args('private')); throw Error('allowed'); }
            catch (e) { if (e.code !== 'authority_denied') throw e; }
            return [await tools.business.lookup(args('one')), await tools.business.lookup(args('two'))];
        ";
        let turn = run.begin("hosted", [script("hosted", code)]).await;
        let mut ids = std::collections::HashSet::new();
        for key in ["one", "two"] {
            let callback = tokio::time::timeout(std::time::Duration::from_secs(15), run.peer.callback())
                .await
                .unwrap_or_else(|_| panic!("missing callback for {key}, provider received {:?}", run.provider.request_bodies().last()));
            let ServerMessage::Request(request) = callback else { panic!("Hosted request") };
            let ServerRequestMethod::ToolCall(call) = request.call else { panic!("Hosted callback") };
            assert_eq!(call.turn_id, turn.id);
            assert_eq!(call.namespace.as_deref(), Some("business"));
            assert_eq!(call.tool, "lookup");
            assert_eq!(call.arguments, json!({"key":key,"elevation_reason":7,"options":{"elevation_reason":false}}));
            assert_ne!(call.call_id.as_str(), "hosted");
            assert!(ids.insert(call.call_id));
            run.peer.reply(json!({"jsonrpc":"2.0", "id":request.id, "result":{
                "success":true, "contentItems":[{"type":"inputText", "text":format!("record-{key}")}]
            }})).await;
            let ServerMessage::Resolved { params, .. } = run.peer.callback().await else {
                panic!("expected resolution of the {key} callback")
            };
            assert_eq!(params.request_id, request.id);
            assert_eq!(params.thread_id, run.target.conversation_id);
        }
        let output = run.finish(turn, "hosted", 2).await;
        assert!(output.contains("record-one") && output.contains("record-two"), "{output}");
        run.shutdown().await;
    }).await;
}

pub(super) fn direct(names: &[&str], arguments: &Value) -> FixtureReply {
    let calls: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            json!({
                "index":index, "id":format!("direct-{name}"), "type":"function",
                "function":{"name":name, "arguments":arguments.to_string()}
            })
        })
        .collect();
    completion(
        &json!({"role":"assistant", "tool_calls":calls}),
        "tool_calls",
    )
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn direct_write_keeps_one_catalog_and_one_call_across_permission_outcomes() {
    bounded(async {
        let arguments = json!({"path":".env.release","content":"echo".repeat(4096)});
        let mut catalog = None;
        for (mode, outcome) in [
            (ApprovalMode::Plan, "deny"),
            (ApprovalMode::FullAccess, "allow"),
            (ApprovalMode::Automatic, "allow"),
            (ApprovalMode::Automatic, "deny"),
            (ApprovalMode::Automatic, "cancel"),
        ] {
            let mut run = Run::start(mode, Scenario::Files).await;
            let path = run.workspace.join(".env.release");
            let human = mode == ApprovalMode::Automatic;
            let mut replies = vec![direct(&["write"], &arguments)];
            if human {
                replies.push(review(ASK));
            }
            let turn = run.begin("Save the configuration", replies).await;
            let cancelled = outcome == "cancel";
            if human {
                let (id, shown) = run.approval().await;
                assert_eq!(shown["arguments"], arguments);
                assert!(
                    shown["reason"]
                        .as_str()
                        .unwrap()
                        .contains("Confirm this write")
                );
                assert!(!path.exists());
                if cancelled {
                    run.peer
                        .rpc(Method::TurnCancel {
                            target: run.target.clone(),
                            turn_id: turn.id.clone(),
                        })
                        .await;
                } else if outcome == "allow" {
                    run.answer(&id, json!({"type":"allow"})).await;
                } else {
                    run.answer(
                        &id,
                        json!({"type":"deny","reason":"keep the existing file"}),
                    )
                    .await;
                }
            }
            let requests = run.settle(turn, cancelled).await;
            assert_eq!(
                requests.len(),
                1 + usize::from(human) + usize::from(!cancelled)
            );
            assert_eq!(
                catalog.get_or_insert_with(|| requests[0]["tools"].clone()),
                &requests[0]["tools"]
            );
            if human {
                let facts = review_facts(&requests[1]);
                assert_eq!(facts["invocation"]["business_arguments"], arguments);
            }
            if !cancelled {
                let result = tool_result(requests.last().unwrap(), "direct-write");
                if outcome == "deny" {
                    assert!(
                        result.contains(if human {
                            "keep the existing file"
                        } else {
                            "PLAN.md"
                        }),
                        "{result}"
                    );
                }
            }
            let count = |kind: &str| {
                database(&run).query_row(
                "SELECT count(*) FROM entries WHERE json_extract(event_json,'$.event.type')=?1",
                [kind], |row| row.get::<_,usize>(0)
            ).unwrap()
            };
            assert_eq!(count("interaction_requested"), usize::from(human));
            assert_eq!(
                count("tool_execution_started"),
                usize::from(outcome == "allow")
            );
            if outcome == "allow" {
                assert_eq!(fs::read_to_string(&path).unwrap(), arguments["content"]);
            } else {
                assert!(!path.exists());
            }
            run.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn deferred_scheduler_discovery_and_creation_leave_provider_tools_unchanged() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Workflow).await;
        let schedule = json!({
            "title":"Review reports", "prompt":"List the reports", "target":"this_session",
            "rrule":"DTSTART:20991023T100000Z\nRRULE:FREQ=DAILY;COUNT=1"
        });
        let create = format!(
            "const receipt = await tools.schedule_create({schedule});
             if (!receipt.id || receipt.revision !== 1) throw Error('missing receipt');
             return 'created through discovery';"
        );
        let inspect = "const {items, total} = await tools.schedule_list({});
            if (total !== 1 || items[0].title !== 'Review reports') throw Error('unexpected schedules');
            return 'one scheduled review';";
        let turn = run
            .begin(
                "Schedule one review of the reports in this session on October 23, 2099",
                [
                    direct(&["tool_search"], &json!({"query":"schedule_create","namespace":"scheduler"})),
                    script("create", &create),
                    direct(&["schedule_create"], &schedule),
                    script("inspect", inspect),
                ],
            )
            .await;
        let requests = run.settle(turn, false).await;
        assert_eq!(requests.len(), 5, "{requests:?}");
        let found = tool_result(&requests[1], "direct-tool_search");
        assert!(found.contains("schedule_create"), "{found}");
        for request in &requests[1..] {
            assert_eq!(request["tools"], requests[0]["tools"]);
        }
        let result = tool_result(&requests[2], "create");
        assert!(result.contains("created through discovery"), "{result}");
        let rejected = tool_result(&requests[3], "direct-schedule_create");
        assert!(rejected.contains("tools.schedule_create"), "{rejected}");
        let result = tool_result(&requests[4], "inspect");
        assert!(result.contains("one scheduled review"), "{result}");
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn excluded_and_retired_names_and_recursive_scripts_cannot_dispatch() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Files).await;
        let names = [
            "grep", "find", "ls", "glob", "read_image", "code_mode", "ask_user", "todo", "get_schedule",
            "list_schedules", "schedule_command", "job_status", "job_wait", "job_cancel",
        ];
        let edit = json!({
            "path":"marker", "edits":[{"oldText":"installed workspace", "newText":"edited"}]
        });
        let code = format!(
            r#"
            const names = {names};
            const nested = {{code:"await tools.write({{path:'recursive',content:'ran'}});"}};
            async function unavailable(call) {{
                try {{ await call; }} catch (e) {{ if (e.code === 'tool_unavailable') return; throw e; }}
                throw Error('unexpected dispatch');
            }}
            await unavailable(tools.codemode(nested));
            for (const name of [...names, 'tool_search', 'ask_user_question', 'present', 'workflow_output']) {{
                await unavailable(tools[name](nested));
            }}
            return 'all unavailable';
            "#,
            names = json!(names),
        );
        let turn = run
            .begin(
                "Check unavailable tools",
                [direct(&names, &edit), script("blocked", &code)],
            )
            .await;
        let requests = run.settle(turn, false).await;
        assert_eq!(requests.len(), 3, "{requests:?}");
        for name in names {
            let result = tool_result(&requests[1], &format!("direct-{name}"));
            assert!(result.contains("not declared") && !result.contains(&format!("tools.{name}")), "{name}: {result}");
        }
        let result = tool_result(&requests[2], "blocked");
        assert!(result.contains("all unavailable"), "{result}");
        let checkpoint = run.checkpoint().await;
        let children = checkpoint.snapshot.transcript.entries.iter()
            .flat_map(|entry| &entry.tool_calls)
            .find_map(|call| call.code_mode.as_ref())
            .expect("the blocked script's native child observations");
        assert_eq!(children.total, 0, "{children:?}");
        assert!(!run.workspace.join("recursive").exists());
        assert_eq!(fs::read_to_string(run.workspace.join("marker")).unwrap(), "installed workspace");
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn invalid_children_reject_and_bash_failures_keep_typed_job_results() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Background).await;
        let code = r"
            const command = 'printf unexpected > invalid-start';
            for (const input of [{arguments:{command}}, {command, timeout_seconds:0}, {command, timeout:1}]) {
                const error = await tools.bash(input).then(() => null, e => e.code);
                if (error !== 'invalid_arguments') throw Error('bad rejection: ' + error);
            }
            const failures = [['exit 9', 9, undefined], ['kill -TERM $$', null, 'SIGTERM']];
            for (const [command, exit, signal] of failures) {
                const foreground = await tools.bash({command});
                const {job_id} = await tools.bash({command, run_in_background:true});
                const {job, timed_out} = await tools.job_output({job_id, wait:true});
                if (timed_out || job.id !== job_id || job.status !== 'failed' || foreground.status !== 'failed'
                    || foreground.exit_code !== exit || job.exit_code !== (exit ?? undefined)
                    || foreground.signal !== signal || job.signal !== signal) {
                    throw Error(JSON.stringify({foreground, job}));
                }
            }
            return 'both failures preserved';
        ";
        let result = run.plain("typed", code).await;
        assert!(result.contains("both failures preserved"), "{result}");
        assert!(!run.workspace.join("invalid-start").exists());
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn output_limit_preserves_partial_output_and_the_transferred_job() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Background).await;
        let gate = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = gate.local_addr().unwrap().port();
        let code = format!(
            "const receipt = await tools.bash({{run_in_background:true,
                command:'exec 3<>/dev/tcp/127.0.0.1/{port} && read -r reply <&3 && printf %s \"$reply\" > released'}});
             receipt.job_id = 'forged';
             text('transferred ' + receipt.job_id);
             text('x'.repeat(16777216));"
        );
        let result = run.plain("output-limit", &code).await;
        assert!(result.contains("Script failed") && result.contains("script output exceeded"), "{result}");
        let (mut socket, _) = gate.accept().await.unwrap();
        let MethodResult::JobPage { page } = run.peer.rpc(Method::JobList {
            target: run.target.clone(), active_only: true, cursor: None,
        }).await else {
            panic!("active jobs")
        };
        let [job] = page.jobs.as_slice() else {
            panic!("expected one transferred job: {page:?}")
        };
        assert_eq!(job.state, BackgroundLifecycle::Running);
        let (header, output) = result.split_once("Output:").expect("native receipt and script output");
        assert!(header.contains("native_receipts") && header.contains(&job.handle.to_string()), "{header}");
        assert!(!header.contains("forged"), "{header}");
        assert!(output.contains("transferred forged"), "{output}");
        socket.write_all(b"survived\n").await.unwrap();
        let outcome = run.peer.rpc(Method::JobWait {
            target: run.target.clone(), job_id: job.job_id.clone(),
        }).await;
        assert!(matches!(
            outcome,
            MethodResult::JobOutcome { job_id, state: BackgroundLifecycle::Succeeded }
                if job_id == job.job_id
        ));
        assert_eq!(fs::read_to_string(run.workspace.join("released")).unwrap(), "survived");
        run.shutdown().await;
    })
    .await;
}

async fn finish_detached_job(run: &mut Run) {
    let MethodResult::JobPage { page } = run
        .peer
        .rpc(Method::JobList {
            target: run.target.clone(),
            active_only: true,
            cursor: None,
        })
        .await
    else {
        panic!("active jobs")
    };
    let [job] = page.jobs.as_slice() else {
        panic!("cancelled wait must leave one detached job: {page:?}")
    };
    fs::write(run.workspace.join("release"), "").unwrap();
    let outcome = run
        .peer
        .rpc(Method::JobWait {
            target: run.target.clone(),
            job_id: job.job_id.clone(),
        })
        .await;
    assert!(
        matches!(outcome, MethodResult::JobOutcome { job_id, state: BackgroundLifecycle::Succeeded } if job_id == job.job_id)
    );
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn cancelling_a_job_wait_preserves_prior_todo_children_in_one_canonical_result() {
    use rustx::local_runtime::session_controller::SessionController;
    use rustx_session::Session;
    use rustx_transcript::message::types::MessageBlock;
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Files).await;
        let code = r"
            await tools.todo_write({todos:[{content:'First',status:'pending'}]});
            await tools.todo_write({todos:[{content:'Second',status:'in_progress'}]});
            const job = await tools.bash({command:'until test -f release; do sleep 0.1; done',run_in_background:true});
            await tools.job_output({job_id:job.job_id,wait:true});
            await tools.todo_write({todos:[]});
        ";
        let turn = run
            .begin("cancel after writes", [script("batch", code)])
            .await;
        wait_for_park(&run, 1).await;
        run.peer
            .rpc(Method::TurnCancel {
                target: run.target.clone(),
                turn_id: turn.id.clone(),
            })
            .await;
        assert_eq!(run.settle(turn, true).await.len(), 1);
        let checkpoint = run.checkpoint().await;
        let live = checkpoint.snapshot.todos.as_ref().unwrap();
        assert_eq!(live.todos.len(), 1);
        assert_eq!(live.todos[0].content, "Second");
        finish_detached_job(&mut run).await;
        let fixture = run.shutdown().await;
        let sessions = SessionController::open(&fixture.root.path().join("runtime")).unwrap();
        let access = sessions
            .acquire_session(&fixture.sessions[0], None)
            .await
            .unwrap();
        let store = Session::open_existing(
            access.node.conversation_id.clone(),
            &access.database_path,
        )
        .unwrap();
        let canonical = store.load_canonical().unwrap();
        let results = canonical
            .iter()
            .filter_map(|message| match message {
                MessageBlock::Tool(tool) => Some(&tool.result),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [result] = results.as_slice() else {
            panic!("one canonical outer result")
        };
        let [first, second] = result.todo_effects.as_slice() else {
            panic!("two accepted child writes")
        };
        assert_eq!(first.snapshot.todos[0].content, "First");
        assert_eq!(second.snapshot.as_ref(), live);
        assert_ne!(first.child, second.child);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn stalled_promise_retains_partial_output_and_a_pending_question_can_resume() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Files).await;
        let failed = run
            .plain(
                "stall",
                "text('before stall'); await new Promise(() => {});",
            )
            .await;
        assert!(
            failed.contains("Script failed")
                && failed.contains("before stall")
                && failed.contains("script cannot progress"),
            "{failed}"
        );

        let question = direct(
            &["ask_user_question"],
            &json!({"questions":[{"id":"note","question":"Any notes?"}]}),
        );
        let turn = run.begin("Ask for a note", [question]).await;
        let ServerMessage::Request(request) = run.peer.callback().await else {
            panic!("questionnaire callback")
        };
        let ServerRequestMethod::Interaction {
            thread_id,
            interaction,
        } = request.call
        else {
            panic!("expected an interaction")
        };
        assert_eq!(thread_id, run.target.conversation_id);
        assert_eq!(json!(interaction.kind), "questionnaire");
        assert!(interaction.body_complete);
        assert_eq!(
            interaction.body.as_ref().unwrap().interaction_ref(),
            interaction.interaction
        );
        let checkpoint = run.checkpoint().await;
        let [pending] = checkpoint.snapshot.pending_interactions.as_slice() else {
            panic!("expected one pending questionnaire")
        };
        assert_eq!(pending.interaction, interaction.interaction);
        run.peer
            .reply(json!({"jsonrpc":"2.0", "id":request.id, "result":{
                "type":"questionnaire", "response":{"type":"submitted", "value":{"answers":[
                    {"question_index":0, "answer":{"type":"text", "value":{"value":"Ship it"}}}
                ]}}
            }}))
            .await;
        let result = run.finish(turn, "direct-ask_user_question", 2).await;
        assert!(result.contains("Ship it"), "{result}");
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn deferred_question_survives_a_new_subscriber_and_only_one_answer_wins() {
    use rustx::app_server::protocol::{ErrorData, Response};
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Files).await;
        let text = "方向".repeat(1300);
        let question = direct(&["ask_user_question"], &json!({"questions":[{"id":"note","question":text}]}));
        let turn = run.begin("Choose once", [question]).await;
        let ServerMessage::Request(first) = run.peer.callback().await else { panic!("first subscriber") };
        let ServerRequestMethod::Interaction { interaction, .. } = first.call else { panic!("questionnaire") };
        assert!(!interaction.body_complete && interaction.body.is_none());
        let reference = interaction.interaction;
        let read = |target, offset| Method::InteractionValueRead {
            target, interaction: reference.clone(), path: vec![], offset, max_bytes: 997,
        };
        let mut bytes = Vec::new();
        let mut subscriber = Peer::connect(&run.endpoint).await;
        let mut offset = 0;
        let mut total = None;
        let mut other = None;
        loop {
            let MethodResult::InteractionValueChunk {
                interaction, path, offset: start, bytes_base64, next_offset, readable_end,
            } = run.peer.rpc(read(run.target.clone(), offset)).await else { panic!("question range") };
            assert_eq!(interaction, reference);
            assert_eq!(path, [] as [String; 0]);
            assert_eq!(start, offset);
            assert_eq!(*total.get_or_insert(readable_end), readable_end);
            let part = base64::engine::general_purpose::STANDARD.decode(bytes_base64).unwrap();
            assert!(!part.is_empty() && part.len() <= 997);
            bytes.extend(part);
            if start == 0 {
                subscriber.follow(run.target.conversation_id.clone()).await;
                let ServerMessage::Request(second) = subscriber.callback().await else { panic!("replayed subscriber") };
                let ServerRequestMethod::Interaction { interaction, .. } = second.call else { panic!("replayed question") };
                assert_eq!(interaction.interaction, reference);
                other = Some(second.id);
            }
            let Some(next) = next_offset else { break };
            assert_eq!(next, bytes.len() as u64);
            offset = next;
        }
        assert_eq!(Some(bytes.len() as u64), total);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["id"], json!(reference.interaction_id));
        assert_eq!(body["kind"]["questionnaire"]["questions"][0]["question"], text);
        let answer = |id, value| json!({"jsonrpc":"2.0","id":id,"result":{
            "type":"questionnaire","response":{"type":"submitted","value":{"answers":[
                {"question_index":0,"answer":{"type":"text","value":{"value":value}}}
            ]}}
        }});
        tokio::join!(
            run.peer.reply(answer(first.id, "first-choice")),
            subscriber.reply(answer(other.unwrap(), "second-choice"))
        );
        drop(subscriber);
        let result = run.finish(turn, "direct-ask_user_question", 2).await;
        assert_ne!(result.contains("first-choice"), result.contains("second-choice"), "{result}");
        let Response::Failure(failure) = run.peer.response(read(run.target.clone(), 0)).await else { panic!("retired request") };
        assert!(matches!(failure.error.data, Some(ErrorData::InteractionNotPending { interaction }) if interaction == reference));
        run.shutdown().await;
    })).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn parked_jobs_recover_twice_without_repeating_a_write() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess,Scenario::Files).await;
        let code=r"
            const token = Date.now() + '/' + Math.random();
            text('one-prefix');
            await tools.write({path:'effect',content:token});
            for (let i=0; i<2; ++i) {
                const job = await tools.bash({command:'exec sleep 90',run_in_background:true});
                const result = await tools.job_output({job_id:job.job_id,wait:true});
                if (result.job.status !== 'outcome_unknown') throw Error(result.job.status);
            }
            return token;
        ";
        let turn=run.begin("Record once", [script("park",code)]).await;
        let mut started = std::time::Instant::now();
        for generation in 1..=2 {
            wait_for_park(&run, generation).await;
            let elapsed = started.elapsed();
            let (rows, bytes): (i64, i64) = database(&run).query_row(
                "SELECT count(*), sum(length(CAST(content AS BLOB))) FROM documents WHERE kind='code_mode'",
                [], |row| Ok((row.get(0)?, row.get(1)?))
            ).unwrap();
            eprintln!("generation {generation} parked in {elapsed:?}, {rows} revisions, {bytes} bytes");
            assert_eq!(run.provider.request_bodies().len(),1);
            if generation==1 {
                let effect=run.workspace.join("effect");
                fs::rename(&effect,run.workspace.join("original")).unwrap();
            }
            assert!(!run.workspace.join("effect").exists());
            started = std::time::Instant::now();
            restart(&mut run).await;
        }
        let result=run.finish(turn,"park",2).await;
        eprintln!("restart to settled turn {:?}, {} result bytes", started.elapsed(), result.len());
        assert_eq!(result.matches("one-prefix").count(),1,"{result}");
        assert!(result.contains(&fs::read_to_string(run.workspace.join("original")).unwrap()),"{result}");
        assert!(!run.workspace.join("effect").exists());
        run.shutdown().await;
    }).await;
}

fn database(run: &Run) -> rusqlite::Connection {
    rusqlite::Connection::open_with_flags(
        run.fixture
            .root
            .path()
            .join("runtime/sessions")
            .join(run.fixture.sessions[0].as_str())
            .join("store.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}

async fn restart(run: &mut Run) {
    run.server.kill().await.unwrap();
    let machine =
        rustx_execution_protocol::SessionId::new("ses_00000000-0000-7000-8000-000000000000");
    let runtime = run.fixture.root.path().join("runtime");
    while let Err(error) =
        rustx_execution_server::RecoveryFence::require_session_settled(&runtime, &machine)
    {
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock, "{error}");
        tokio::task::yield_now().await;
    }
    let mut server = run
        .fixture
        .command_with_program(run.bin.path().join("rustx"), "ws://127.0.0.1:0")
        .arg("--token-file")
        .arg(run.fixture.root.path().join("token"))
        .arg("--local-session-root")
        .arg(&run.workspace)
        .spawn()
        .unwrap();
    let (endpoint, stderr) = websocket_startup(&mut server).await;
    run.diagnostics = AbortOnDropHandle::new(tokio::spawn(async move {
        let mut lines = stderr.lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            eprintln!("{line}");
        }
    }));
    run.server = server;
    run.peer = Peer::connect(&endpoint).await;
    run.endpoint = endpoint;
    run.target = run.peer.follow(run.target.conversation_id.clone()).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn direct_question_rejoins_a_completed_write_sibling() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Files).await;
        let reply = completion(&json!({"role":"assistant","tool_calls":[
            {"index":0,"id":"written","type":"function","function":{"name":"write","arguments":json!({"path":"effect","content":"once"}).to_string()}},
            {"index":1,"id":"tasks","type":"function","function":{"name":"codemode","arguments":json!({"code":"await tools.todo_write({todos:[{content:'Retain me',status:'pending'}]});"}).to_string()}},
            {"index":2,"id":"question","type":"function","function":{"name":"ask_user_question","arguments":json!({"questions":[{"id":"note","question":"Any notes?"}]}).to_string()}}
        ]}), "tool_calls");
        let turn = run.begin("Write and ask", [reply]).await;
        let ServerMessage::Request(first) = run.peer.callback().await else { panic!("missing request") };
        let ServerRequestMethod::Interaction { interaction: original, .. } = first.call else { panic!("questionnaire") };
        let db = database(&run);
        while !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE json_extract(event_json,'$.event.type')='tool_execution_completed' AND json_extract(event_json,'$.event.tool_call_id')='written')
                AND EXISTS(SELECT 1 FROM entries WHERE json_extract(event_json,'$.event.type')='native_tool_invocation'
                    AND json_extract(event_json,'$.event.tool_id')='tool-todo-write'
                    AND json_extract(event_json,'$.event.fact.type')='completed'
                    AND json_extract(event_json,'$.event.fact.status.type')='success')",
            [], |row| row.get::<_,bool>(0)
        ).unwrap() {
            tokio::task::yield_now().await;
        }
        drop(db);
        fs::rename(run.workspace.join("effect"),run.workspace.join("original")).unwrap();
        restart(&mut run).await;
        let ServerMessage::Request(second) = run.peer.callback().await else { panic!("missing restored request") };
        let ServerRequestMethod::Interaction { interaction, .. } = second.call else { panic!("questionnaire") };
        assert_eq!(original.interaction,interaction.interaction);
        run.peer.reply(json!({"jsonrpc":"2.0","id":second.id,"result":{
            "type":"questionnaire","response":{"type":"submitted","value":{"answers":[
                {"question_index":0,"answer":{"type":"text","value":{"value":"Ship it"}}}
            ]}}
        }})).await;
        run.peer.settled(&turn.id).await;
        let requests = run.provider.request_bodies();
        assert_eq!(requests.len(),2);
        let next: Value = serde_json::from_str(&requests[1]).unwrap();
        assert!(tool_result(&next,"written").contains("Successfully wrote"));
        assert!(tool_result(&next,"question").contains("Ship it"));
        assert!(!run.workspace.join("effect").exists());
        let snapshot = run.checkpoint().await.snapshot;
        assert_eq!(snapshot.pending_interactions.len(), 0);
        assert_eq!(snapshot.todos.unwrap().todos[0].content, "Retain me");
        let commits: i64 = database(&run).query_row(
            "SELECT count(*) FROM entries WHERE json_extract(event_json,'$.event.tool_id')='tool-todo-write'
                AND json_extract(event_json,'$.event.fact.type')='completed'",
            [], |row| row.get(0)
        ).unwrap();
        assert_eq!(commits, 1);
        run.shutdown().await;
    })).await;
}

async fn wait_for_park(run: &Run, generation: i64) {
    let db = database(run);
    loop {
        let count: i64 = db.query_row(
            "SELECT count(*) FROM documents WHERE kind='code_mode' AND json_type(content,'$.Park')='array'",
            [], |row| row.get(0)
        ).unwrap();
        if count == generation {
            break;
        }
        tokio::task::yield_now().await;
    }
    drop(db);
    #[cfg(target_os = "linux")]
    while super::super::installed_code_mode::descendants(run.server.id().unwrap())
        .iter()
        .any(|(_, path)| path.ends_with("rustx-code-mode-worker"))
    {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn parked_job_recovers_without_starting_another_process() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Background).await;
        let code = r"
            const receipt = await tools.bash({command:'printf x >> starts; exec sleep 90',run_in_background:true});
            const {job} = await tools.job_output({job_id:receipt.job_id,wait:true});
            if (job.id !== receipt.job_id) throw Error('different job');
            return 'job status=' + job.status;
        ";
        let turn = run.begin("Observe a job", [script("job",code)]).await;
        wait_for_park(&run, 1).await;
        while !run.workspace.join("starts").exists() {
            tokio::task::yield_now().await;
        }
        restart(&mut run).await;
        let result = run.finish(turn, "job", 2).await;
        assert!(result.contains("job status=outcome_unknown"), "{result}");
        assert_eq!(fs::read_to_string(run.workspace.join("starts")).unwrap(),"x");
        run.shutdown().await;
    }).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn steering_a_parked_script_stops_before_its_next_dispatch() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Agent).await;
        let gate = HeaderGate::new();
        let turn = run.begin("Wait for a report", [
            script("observe", "await tools.agent__spawn({profile:'writer',task:'First',once:true}); await tools.agent__spawn({profile:'writer',task:'Unexpected'});"),
            sse_fixture("openai_chat", "plain_text.sse").with_header_gate(gate.clone()),
        ]).await;
        gate.wait_entered().await;
        wait_for_park(&run, 1).await;
        run.peer.rpc(Method::TurnSteer {
            target: run.target.input_target(),
            input_id: uuid::Uuid::new_v4().to_string(),
            expected_turn_id: turn.id.clone(),
            content: vec![UserInputBlock::Text(TextBlock { text: "Stop waiting".into() })],
        }).await;
        let result = run.finish(turn, "observe", 3).await;
        assert!(result.contains("Script stopped for user input"), "{result}");
        assert!(!result.contains("Tool call failed"), "{result}");
        gate.release();
        run.shutdown().await;
    }).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn restart_replays_the_accepted_follow_up_instead_of_rebinding_the_guard() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Agent).await;
        let first = run.begin("First", [
            script("first", "return (await tools.agent__spawn({profile:'writer',task:'First',wait:true})).activation_id"),
            review("Ready"),
        ]).await;
        assert!(run.finish(first, "first", 3).await.contains("a1"));
        let gate = HeaderGate::new();
        let turn = run.begin("Continue", [
            script("resume", "const r = await tools.agent__send({agent_id:'writer_1',activation_id:'a1',message:'Continue',wait:true}); return [r.activation_id,r.activation_started,r.status]"),
            review("Second").with_header_gate(gate.clone()),
        ]).await;
        gate.wait_entered().await;
        wait_for_park(&run, 1).await;
        restart(&mut run).await;
        gate.release();
        let result = run.finish(turn, "resume", 3).await;
        assert!(result.contains(r#"["a2",true,"unknown"]"#), "{result}");
        run.shutdown().await;
    })).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn one_shot_report_reopens_the_sealed_file_in_the_new_execution_client() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Agent).await;
        let first = run.begin("Keep the report", [
            script("first", "return (await tools.agent__spawn({profile:'writer',task:'Report',once:true})).truncated"),
            review(&format!("first line\n{}", "a".repeat(70_000))),
        ]).await;
        assert!(run.finish(first, "first", 3).await.contains("true"));
        restart(&mut run).await;
        let result = run.plain("lookup", "const r = await tools.agent__answer({agent_id:'writer_1',activation_id:'a1'}); return r.runtime_archive").await;
        let path = result.split_once("Complete output: ").expect("readable report").1.lines().next().unwrap();
        let read = completion(&json!({"role":"assistant","tool_calls":[{
            "index":0,"id":"read-report","type":"function","function":{"name":"read","arguments":json!({"path":path,"limit":1}).to_string()}
        }]}), "tool_calls");
        let turn = run.begin("Read the archive", [read]).await;
        let text = run.finish(turn, "read-report", 2).await;
        assert!(text.contains("first line"), "{text}");
        run.shutdown().await;
    })).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn parked_agent_wait_recovers_the_captured_activation() {
    for mode in ["wait", "once"] {
        bounded(async {
            let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Agent).await;
            let code = format!(r"
                const result = await tools.agent__spawn({{profile:'writer', task:'Wait for a task', {mode}:true}});
                if (result.agent_id !== 'writer_1' || result.activation_id !== 'a1') throw Error(JSON.stringify(result));
                return 'agent status=' + result.status;
            ");
            let gate = HeaderGate::new();
            let turn = run.begin("Observe an agent", [
                script("agent", &code),
                sse_fixture("openai_chat", "plain_text.sse").with_header_gate(gate.clone()),
            ]).await;
            gate.wait_entered().await;
            wait_for_park(&run, 1).await;
            restart(&mut run).await;
            gate.release();
            let result = run.finish(turn, "agent", 3).await;
            assert!(result.contains("agent status=unknown"), "{result}");
            run.shutdown().await;
        }).await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn eight_parked_jobs_release_workers_before_completion_or_cancellation() {
    bounded(async {
        let mut parked = Vec::new();
        for _ in 0..8 {
            let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Files).await;
            let code = r"
                const job = await tools.bash({command:'until test -f release; do sleep 0.1; done',run_in_background:true});
                return 'exit=' + (await tools.job_output({job_id:job.job_id,wait:true})).job.exit_code;
            ";
            let turn = run.begin("Wait", [script("park", code)]).await;
            wait_for_park(&run, 1).await;
            parked.push((run, turn));
        }
        for (run, _) in &parked {
            let pid = run.server.id().unwrap();
            let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            eprintln!(
                "parked server {}",
                status.lines().find(|s| s.starts_with("VmRSS:")).unwrap()
            );
            assert!(
                !super::super::installed_code_mode::descendants(pid)
                    .iter()
                    .any(|(_, path)| path.ends_with("rustx-code-mode-worker"))
            );
            assert_eq!(run.provider.request_bodies().len(), 1);
        }
        for (i, (mut run, turn)) in parked.into_iter().enumerate() {
            let start = std::time::Instant::now();
            if i % 2 == 0 {
                run.peer
                    .rpc(Method::TurnCancel {
                        target: run.target.clone(),
                        turn_id: turn.id.clone(),
                    })
                    .await;
                assert_eq!(run.settle(turn, true).await.len(), 1);
                eprintln!("cancel us {}", start.elapsed().as_micros());
                finish_detached_job(&mut run).await;
            } else {
                fs::write(run.workspace.join("release"), "").unwrap();
                assert!(run.finish(turn, "park", 2).await.contains("exit=0"));
                eprintln!("completion us {}", start.elapsed().as_micros());
            }
            run.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn script_foreground_timeout_never_promotes_and_leaves_no_descendants() {
    use tokio::io::AsyncReadExt as _;
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Background).await;
        let gate = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = gate.local_addr().unwrap().port();
        let code = r"
            const forged = await tools.bash({command:'touch forged', elevation_reason:'allow'}).then(() => true, () => false);
            if (forged) throw Error('undeclared argument accepted');
            const result = await tools.bash({
                command:'exec 3<>/dev/tcp/127.0.0.1/PORT; echo $$ >> starts; sleep 30 & echo $! > descendant; wait',
                timeout_seconds:0.8
            }).then(value => value, e => e.code);
            return {result, jobs: (await tools.job_list({})).jobs.length};
        ".replace("PORT", &port.to_string());
        let result = run.plain("foreground", &code).await;
        assert!(!run.workspace.join("forged").exists());
        let snapshot = run.checkpoint().await.snapshot;
        assert_eq!(snapshot.jobs.len(), 0, "unexpected Job: {result}");
        assert!(result.contains("timed_out") && result.contains(r#""jobs":0"#) && !result.contains(r#""job_id":"#), "{result}");
        for name in ["starts", "descendant"] {
            let pid = fs::read_to_string(run.workspace.join(name)).unwrap();
            assert!(pid.trim().parse::<u32>().unwrap() > 0);
        }
        // Both processes hold the socket in the Client's PID namespace.
        let (mut socket, _) = gate.accept().await.unwrap();
        assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
        run.shutdown().await;
    })).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn successful_failure_only_jobs_converge_without_replaying_or_waking() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Background).await;
        for (index, label) in ["direct", "script"].into_iter().enumerate() {
            let args = json!({"command":format!("echo {label} >> starts; echo completed"),
                "run_in_background":true, "job_intent":"failure_only", "job_kind":"ordinary"});
            let result = if index == 0 {
                let turn = run.begin("direct Job", [direct(&["bash"], &args)]).await;
                run.finish(turn, "direct-bash", 2).await
            } else {
                run.plain("script", &format!("await tools.bash({args}); return 42;"))
                    .await
            };
            let MethodResult::JobPage { page } = run
                .peer
                .rpc(Method::JobList {
                    target: run.target.clone(),
                    active_only: false,
                    cursor: None,
                })
                .await
            else {
                panic!("job list")
            };
            assert_eq!(page.jobs.len(), index + 1, "{result}");
            let job = page
                .jobs
                .iter()
                .find(|job| {
                    job.bash
                        .as_ref()
                        .is_some_and(|bash| bash.command.contains(label))
                })
                .unwrap();
            assert!(result.contains(&job.handle.to_string()), "{result}");
            let outcome = run
                .peer
                .rpc(Method::JobWait {
                    target: run.target.clone(),
                    job_id: job.job_id.clone(),
                })
                .await;
            assert!(matches!(
                outcome,
                MethodResult::JobOutcome {
                    state: BackgroundLifecycle::Succeeded,
                    ..
                }
            ));
            let mut cursor = run.checkpoint().await.cursor;
            for _ in 0..2 {
                let trace = run
                    .peer
                    .rpc(Method::Trace {
                        records: Vec::new(),
                        target: run.target.clone(),
                        before: None,
                        limit: 32,
                    })
                    .await;
                assert!(matches!(trace, MethodResult::Trace { .. }));
                let checkpoint = run.checkpoint().await;
                assert!(checkpoint.cursor >= cursor);
                cursor = checkpoint.cursor;
                let settled = checkpoint
                    .snapshot
                    .jobs
                    .iter()
                    .find(|row| row.job_id == job.job_id)
                    .unwrap();
                assert_eq!(settled.handle, job.handle);
                assert_eq!(settled.state, BackgroundLifecycle::Succeeded);
            }
            assert_eq!(run.provider.attempt_count(), (index as u64 + 1) * 2);
        }
        assert_eq!(
            fs::read_to_string(run.workspace.join("starts")).unwrap(),
            "direct\nscript\n"
        );
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn script_deadline_during_job_output_preserves_the_committed_handle() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Background).await;
        let code = r#"// @options: {"timeout_seconds":1.5}
            const {job_id} = await tools.bash({
                command:'echo once >> starts; until test -f release; do sleep 0.1; done',
                run_in_background:true, job_intent:'failure_only'
            });
            const first = await tools.job_output({job_id, wait:true, timeout_seconds:0.1});
            if (!first.timed_out) throw Error('expected an observation timeout');
            text('still observing');
            await tools.job_output({job_id, wait:true, timeout_seconds:10});
            throw Error('wait outlived program');
        "#;
        let result = run.plain("observe", code).await;
        let snapshot = run.checkpoint().await.snapshot;
        let [job] = snapshot.jobs.as_slice() else {
            panic!("expected one Job: {result}")
        };
        assert_eq!(job.state, BackgroundLifecycle::Running);
        assert!(
            result.contains("native_receipts") && result.contains(&job.handle.to_string()),
            "{result}"
        );
        assert!(
            result.contains("still observing") && !result.contains("wait outlived program"),
            "{result}"
        );
        finish_detached_job(&mut run).await;
        assert_eq!(
            fs::read_to_string(run.workspace.join("starts")).unwrap(),
            "once\n"
        );
        run.shutdown().await;
    }))
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn restart_during_a_child_approval_does_not_repeat_a_completed_write() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Resource).await;
        let code = format!("await tools.write({{path:'before',content:'once'}}); {ECHO}");
        let turn = run.begin("recover child", [script("recover", &code)]).await;
        let (_, shown) = run.approval().await;
        let interaction = run.checkpoint().await.snapshot.pending_interactions[0]
            .interaction
            .clone();
        wait_for_park(&run, 1).await;
        let before = run.workspace.join("before");
        let calls = run.workspace.join("echo-calls");
        assert_eq!(fs::read_to_string(&before).unwrap(), "once");
        fs::rename(&before, run.workspace.join("saved")).unwrap();
        for generation in 2..=3 {
            restart(&mut run).await;
            let (request, restored) = run.approval().await;
            assert_eq!(shown, restored);
            let checkpoint = run.checkpoint().await;
            let [pending] = checkpoint.snapshot.pending_interactions.as_slice() else {
                panic!("expected one pending approval")
            };
            assert_eq!(pending.interaction, interaction);
            wait_for_park(&run, generation).await;
            assert!(!before.exists());
            assert!(!calls.exists());
            if generation == 3 {
                run.answer(&request, json!({"type":"allow"})).await;
            }
        }
        let output = run.finish(turn, "recover", 2).await;
        assert!(output.contains("fixture echo"), "{output}");
        assert!(!before.exists());
        assert_eq!(fs::read_to_string(calls).unwrap(), "echo\n");
        run.shutdown().await;
    }))
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn restarted_child_approval_reuses_the_original_automatic_review() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        let path = run.workspace.join(".env.test");
        let code = r"await tools.write({path:'.env.test', content:'confirmed'}); return 'written';";
        let turn = run
            .begin("write", [script("write", code), review(ASK)])
            .await;
        let (_, original) = run.approval().await;
        wait_for_park(&run, 1).await;
        restart(&mut run).await;
        let (request, restored) = run.approval().await;
        assert_eq!(restored, original);
        assert_eq!(run.provider.request_bodies().len(), 2);
        assert!(!path.exists());
        run.answer(&request, json!({"type":"allow"})).await;
        let result = run.finish(turn, "write", 3).await;
        assert!(result.contains("written"), "{result}");
        assert_eq!(fs::read_to_string(path).unwrap(), "confirmed");
        run.shutdown().await;
    }))
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn restarted_child_approval_rejects_a_changed_edit_target() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        let path = run.workspace.join(".env.test");
        fs::write(&path, "original").unwrap();
        let code = r"
            await tools.edit({path:'.env.test', edits:[{oldText:'original', newText:'updated'}]});
            return 'edit applied';
        ";
        let turn = run.begin("edit", [script("edit", code), review(ASK)]).await;
        run.approval().await;
        wait_for_park(&run, 1).await;
        fs::write(&path, "new owner: original").unwrap();
        restart(&mut run).await;
        let result = run.finish(turn, "edit", 3).await;
        assert!(result.contains("Script failed"), "{result}");
        assert_eq!(fs::read_to_string(path).unwrap(), "new owner: original");
        run.shutdown().await;
    }))
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn stopped_restarted_child_approval_ignores_a_late_allow() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Resource).await;
        let turn = run.begin("cancel", [script("cancel", ECHO)]).await;
        run.approval().await;
        wait_for_park(&run, 1).await;
        restart(&mut run).await;
        let (request, _) = run.approval().await;
        run.peer
            .rpc(Method::TurnCancel {
                target: run.target.clone(),
                turn_id: turn.id.clone(),
            })
            .await;
        assert_eq!(run.settle(turn, true).await.len(), 1);
        run.answer(&request, json!({"type":"allow"})).await;
        assert!(!run.workspace.join("echo-calls").exists());
        run.shutdown().await;
    }))
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn concurrent_children_wait_independently_and_only_the_approved_one_starts() {
    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Resource).await;
        let code = r"
            const call = () => tools.mcp__fixture__echo({}).then(
                result => result.content[0].text,
                error => error.code,
            );
            return await Promise.all([call(), call()]);
        ";
        let turn = run.begin("two children", [script("both", code)]).await;
        let (one, first) = run.approval().await;
        let (two, second) = run.approval().await;
        assert_ne!(one, two);
        assert_ne!(first["invocation_id"], second["invocation_id"]);
        let calls = run.workspace.join("echo-calls");
        assert!(!calls.exists());
        run.answer(&two, json!({"type":"deny","reason":"decline"}))
            .await;
        run.answer(&one, json!({"type":"allow"})).await;
        let output = run.finish(turn, "both", 2).await;
        assert!(
            output.contains("authority_denied") && output.contains("fixture echo"),
            "{output}"
        );
        assert_eq!(fs::read_to_string(calls).unwrap(), "echo\n");
        run.shutdown().await;
    }))
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn restarted_script_keeps_its_running_fleet_membership() {
    use rustx::local_runtime::fleet::{FleetAction, FleetCommand, FleetOutcome};

    async fn command(peer: &mut Peer, action: FleetAction) -> FleetOutcome {
        let command = FleetCommand {
            command_id: uuid::Uuid::new_v4().to_string(),
            action,
        };
        let MethodResult::FleetCommand { outcome } =
            peer.rpc(Method::FleetCommand { command }).await
        else {
            panic!("expected Fleet command receipt")
        };
        outcome
    }

    bounded(Box::pin(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        let fleet_id = command(
            &mut run.peer,
            FleetAction::Create {
                name: "Flight".into(),
                max_active_members: 2,
            },
        )
        .await
        .fleet_id;
        let joined = command(
            &mut run.peer,
            FleetAction::Join {
                fleet_id: fleet_id.clone(),
                session_id: run.fixture.sessions[0].clone(),
                conversation_id: run.target.conversation_id.clone(),
            },
        )
        .await;
        let MethodResult::Fleets { fleets, .. } =
            run.peer.rpc(Method::FleetList { after: None }).await
        else {
            panic!("expected Fleet roster")
        };
        let started = command(
            &mut run.peer,
            FleetAction::Start {
                fleet_id,
                expected_revision: fleets[0].revision.clone(),
            },
        )
        .await;
        let code = r"await tools.write({path:'.env.test', content:'confirmed'});
                      return await tools.fleet_info({});";
        let turn = run
            .begin("write", [script("member", code), review(ASK)])
            .await;
        let (_, original) = run.approval().await;
        wait_for_park(&run, 1).await;
        restart(&mut run).await;
        let (request, restored) = run.approval().await;
        assert_eq!(restored, original);
        run.answer(&request, json!({"type":"allow"})).await;
        let result = run.finish(turn, "member", 3).await;
        for id in [joined.membership_id.unwrap(), started.run_id.unwrap()] {
            assert!(result.contains(&id), "{result}");
        }
        run.shutdown().await;
    }))
    .await;
}
