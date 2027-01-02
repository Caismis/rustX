use super::*;
use crate::sqlite::test_support::{envelope, store};

use rusqlite::StatementStatus;
use rustx_events::types::RuntimeEvent as E;
use rustx_transcript::runtime::workflow::{
    WorkflowExecutionOutcome as Outcome, WorkflowId, WorkflowNodeInstance,
};

fn append(connection: &Connection, sequence: &mut u64, instance: &WorkflowNodeInstance, event: E) {
    *sequence += 1;
    let mut event = envelope(
        &instance.block.run.conversation_id,
        &format!("query-work-{sequence}"),
        None,
        event,
    );
    event.sequence = *sequence;
    let kind = crate::sqlite::observation_event::native_kind(&event.event);
    let kind_code = crate::sqlite::event_kind_key::code_for_event(&event.event);
    let payload = serde_json::to_string(&event.event).unwrap();
    let seq = i64::try_from(event.sequence).unwrap();
    connection.execute(
        "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,event_json,id,context,kind,kind_code,at) VALUES(?1,?2,?3,?4,?5,(SELECT coalesce(max(id),0) FROM conversation_entries)+?1,0,?6,?7,0)",
        params![seq,event.event_id.as_str(),event.conversation_id.as_str(),event.timestamp.to_rfc3339(),payload,kind,kind_code],
    ).unwrap();
    let conv_row: i64 = connection
        .query_row("SELECT rustx_conversation_row()", [], |r| r.get(0))
        .unwrap();
    crate::sqlite::event_envelope::index_event_side_tables(
        connection,
        conv_row,
        &event,
        kind_code,
        seq,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
}

fn bind_run(connection: &Connection, instance: &WorkflowNodeInstance) {
    let tx = connection.unchecked_transaction().unwrap();
    let snapshot =
        crate::workflow::snapshot::test_run_snapshot(WorkflowId::parse("query_work").unwrap());
    crate::sqlite::workflow_documents::publish_in_tx(
        &tx,
        &instance.block.run.conversation_id,
        1,
        &instance.block.run,
        &snapshot,
    )
    .unwrap();
    tx.commit().unwrap();
}

fn start_run(connection: &Connection, sequence: &mut u64, instance: &WorkflowNodeInstance) {
    append(
        connection,
        sequence,
        instance,
        E::WorkflowStarted {
            deadline: None,
            tool_call_id: None,
            workflow_id: WorkflowId::parse("query_work").unwrap(),
            run_id: instance.block.run.clone(),
        },
    );
}

fn visit(connection: &Connection, sequence: &mut u64, instance: &WorkflowNodeInstance) -> u64 {
    append(
        connection,
        sequence,
        instance,
        E::WorkflowNodeStarted {
            instance: instance.clone(),
        },
    );
    let start = *sequence;
    append(
        connection,
        sequence,
        instance,
        E::WorkflowNodeInputRecorded {
            instance: instance.clone(),
            kind: rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Template,
            value: Some(r#"{"args":{},"variables":{}}"#.into()),
        },
    );
    append(
        connection,
        sequence,
        instance,
        E::WorkflowNodeOutputRecorded {
            instance: instance.clone(),
            value: Some(r#"{"value":"rendered"}"#.into()),
        },
    );
    append(
        connection,
        sequence,
        instance,
        E::WorkflowNodeSettled {
            instance: instance.clone(),
            outcome: Outcome::Completed,
        },
    );
    start
}

fn work(connection: &Connection, sql: &str, values: &[rusqlite::types::Value], index: &str) -> i32 {
    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map(rusqlite::params_from_iter(values), |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    let normalized = plan.replace("USING COVERING INDEX", "USING INDEX");
    assert!(
        normalized.contains(&format!("SEARCH r USING {index}"))
            || normalized.contains(&format!("SEARCH event_refs USING {index}")),
        "{plan}"
    );
    assert!(
        (plan.contains("wire_sequence>?") && plan.contains("wire_sequence<?"))
            || (plan.contains("wire_sequence>?") && plan.contains("wire_sequence<?")),
        "{plan}"
    );
    assert!(
        !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
        "{plan}"
    );
    let mut statement = connection.prepare(sql).unwrap();
    let mut rows = statement.query(rusqlite::params_from_iter(values)).unwrap();
    while rows.next().unwrap().is_some() {}
    drop(rows);
    assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
    assert_eq!(statement.get_status(StatementStatus::Sort), 0);
    statement.get_status(StatementStatus::VmStep)
}

fn number(value: u64) -> rusqlite::types::Value {
    i64::try_from(value).unwrap().into()
}

fn node_work(connection: &Connection, start: u64, through: u64, instance: &str) -> i32 {
    let mut cost = work(
        connection,
        NODE_TERMINAL_SQL,
        &[number(start), number(through), instance.to_owned().into()],
        "PRIMARY KEY",
    );
    for event in [
        "workflow_node_input_recorded",
        "workflow_node_output_recorded",
    ] {
        cost += work(
            connection,
            NODE_IO_SQL,
            &[
                event.to_owned().into(),
                number(start),
                number(through),
                instance.to_owned().into(),
            ],
            "PRIMARY KEY",
        );
    }
    for sql in [NODE_OWNERSHIP_SQL, NODE_ADMITTED_SQL] {
        cost += work(
            connection,
            sql,
            &[number(start), number(through), instance.to_owned().into()],
            "PRIMARY KEY",
        );
    }
    cost
}

#[test]
fn completed_visit_queries_have_constant_work_and_preserve_exact_cuts() {
    let owner = store();
    owner.initialize(&[]).unwrap();
    let mut cut = owner.observation_read_cut().unwrap();
    let connection = owner.lock().unwrap();
    let mut instance = rustx_transcript::runtime::workflow::test_instance("query_work", "start");
    instance.block.run.conversation_id = owner.conversation_id().clone();
    bind_run(&connection, &instance);
    connection.execute_batch("BEGIN").unwrap();
    let mut sequence = 0;
    start_run(&connection, &mut sequence, &instance);
    let mut visits = Vec::new();
    for root in ["start", "loop", "return"] {
        instance.node = root.into();
        visits.push((
            visit(&connection, &mut sequence, &instance),
            instance.clone(),
        ));
    }
    instance.block.definition.blocks = vec!["loop".into(), "body".into()];
    for iteration in 1..=100 {
        instance.block.invocations = vec![0, iteration];
        for ordinal in 0..39 {
            instance.node = format!("child_{ordinal}");
            visits.push((
                visit(&connection, &mut sequence, &instance),
                instance.clone(),
            ));
        }
    }
    connection.execute_batch("COMMIT").unwrap();
    assert_eq!(visits.len(), 3903);
    cut.read.journal = sequence;
    let mut total_work = 0;
    let expected_work = node_work(
        &connection,
        visits[0].0,
        sequence,
        &serde_json::to_string(&visits[0].1).unwrap(),
    );
    assert!(
        expected_work < 200,
        "one visit used {expected_work} VM steps"
    );
    for (offset, (start, instance)) in visits.iter().enumerate() {
        let identity = serde_json::to_string(instance).unwrap();
        let cost = node_work(&connection, *start, sequence, &identity);
        assert_eq!(cost, expected_work, "visit {offset}");
        total_work += cost;
        if [31, 127, 1023, 3902].contains(&offset) {
            assert_eq!(
                total_work,
                (i32::try_from(offset).unwrap() + 1) * expected_work
            );
        }
    }
    for offset in (0..visits.len()).step_by(32) {
        let page = page(&connection, &cut, 1, offset as u64, 32).unwrap();
        assert_eq!(page.total, 3903);
        assert_eq!(
            page.next_offset,
            (offset + page.nodes.len() < visits.len())
                .then_some((offset + page.nodes.len()) as u64)
        );
        for (node, (_, expected)) in page.nodes.iter().zip(&visits[offset..]) {
            assert_eq!(&node.instance, expected);
            assert_eq!(
                node.state,
                WorkflowNodeTraceState::Settled {
                    outcome: Outcome::Completed
                }
            );
            assert!(node.input.is_some() && node.output.is_some());
            assert_eq!(
                node.output_preview.as_deref(),
                Some(r#"{"value":"rendered"}"#)
            );
        }
    }
    cut.read.journal = visits[0].0;
    let old = page(&connection, &cut, 1, 0, 32).unwrap();
    assert_eq!(old.total, 1);
    assert_eq!(old.nodes[0].state, WorkflowNodeTraceState::Incomplete);
    assert!(old.nodes[0].input.is_none() && old.nodes[0].output.is_none());
}

#[test]
fn absent_visit_facts_and_run_headers_ignore_unrelated_later_history() {
    let owner = store();
    owner.initialize(&[]).unwrap();
    let mut cut = owner.observation_read_cut().unwrap();
    let connection = owner.lock().unwrap();
    let mut instance =
        rustx_transcript::runtime::workflow::test_instance("query_work", "incomplete");
    instance.block.run.conversation_id = owner.conversation_id().clone();
    bind_run(&connection, &instance);
    connection.execute_batch("BEGIN").unwrap();
    let identity = serde_json::to_string(&instance).unwrap();
    let run = serde_json::to_string(&instance.block.run).unwrap();
    let mut sequence = 0;
    start_run(&connection, &mut sequence, &instance);
    append(
        &connection,
        &mut sequence,
        &instance,
        E::WorkflowNodeStarted {
            instance: instance.clone(),
        },
    );
    let mut populated_costs = None;
    for later in 0..=4096 {
        if [0, 128, 1024, 4096].contains(&later) {
            cut.read.journal = sequence;
            let mut costs = vec![node_work(&connection, 2, sequence, &identity)];
            for sql in [RUN_TOTAL_SQL, RUN_REVISION_SQL, RUN_NODES_SQL] {
                let mut values = vec![number(1), number(sequence), run.clone().into()];
                if sql == RUN_NODES_SQL {
                    values.extend([number(32), number(0)]);
                }
                costs.push(work(
                    &connection,
                    sql,
                    &values,
                    "PRIMARY KEY",
                ));
            }
            assert!(costs.iter().all(|cost| *cost < 200), "{costs:?}");
            if later > 0 {
                let expected = populated_costs.get_or_insert_with(|| costs.clone());
                assert_eq!(&costs, expected, "{later} later runs");
            }
            let page = page(&connection, &cut, 1, 0, 32).unwrap();
            assert_eq!(page.total, 1);
            assert_eq!(page.revision, 2);
            assert_eq!(page.nodes[0].state, WorkflowNodeTraceState::Incomplete);
            assert!(page.nodes[0].input.is_none() && page.nodes[0].output.is_none());
        }
        if later < 4096 {
            instance.block.run.invocation += 1;
            start_run(&connection, &mut sequence, &instance);
            visit(&connection, &mut sequence, &instance);
        }
    }
    connection.execute_batch("COMMIT").unwrap();
}

#[test]
fn exact_run_locator_has_constant_index_work_across_unrelated_runs() {
    let owner = store();
    owner.initialize(&[]).unwrap();
    let connection = owner.lock().unwrap();
    let mut instance = rustx_transcript::runtime::workflow::test_instance("query_work", "start");
    instance.block.run.conversation_id = owner.conversation_id().clone();
    let identity = serde_json::to_string(&instance.block.run).unwrap();
    let mut sequence = 0;
    start_run(&connection, &mut sequence, &instance);
    let measure = |through| {
        let plan: String = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {RUN_START_SQL}"))
            .unwrap()
            .query_row(params![identity, through], |row| row.get(3))
            .unwrap();
        assert!(
            plan.replace("USING COVERING INDEX", "USING INDEX")
                .contains("SEARCH event_refs USING PRIMARY KEY"),
            "{plan}"
        );
        assert!(
            !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
            "{plan}"
        );
        let mut statement = connection.prepare(RUN_START_SQL).unwrap();
        assert_eq!(
            statement
                .query_row(params![identity, through], |row| row.get::<_, u64>(0))
                .unwrap(),
            1
        );
        assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
        assert_eq!(statement.get_status(StatementStatus::Sort), 0);
        statement.get_status(StatementStatus::VmStep)
    };
    let before = measure(sequence);
    connection.execute_batch("BEGIN").unwrap();
    for invocation in 2..=2048 {
        instance.block.run.invocation = invocation;
        start_run(&connection, &mut sequence, &instance);
    }
    connection.execute_batch("COMMIT").unwrap();
    assert_eq!(measure(sequence), before);
}

#[test]
fn exact_visit_lookup_has_constant_index_work_across_unrelated_runs() {
    let owner = store();
    owner.initialize(&[]).unwrap();
    let mut cut = owner.observation_read_cut().unwrap();
    let connection = owner.lock().unwrap();
    let mut instance = rustx_transcript::runtime::workflow::test_instance("query_work", "worker");
    instance.block.run.conversation_id = owner.conversation_id().clone();
    bind_run(&connection, &instance);
    let target = instance.clone();
    let target_run_json = serde_json::to_string(&target.block.run).unwrap();
    let target_instance_json = serde_json::to_string(&target).unwrap();
    let mut sequence = 0;
    start_run(&connection, &mut sequence, &target);
    let target_start = visit(&connection, &mut sequence, &target);
    let measure = |through| {
        for (sql, idx_name, params_vec) in [
            (
                RUN_END_SQL,
                "PRIMARY KEY",
                vec![
                    rusqlite::types::Value::from(target_run_json.clone()),
                    rusqlite::types::Value::from(1_i64),
                    rusqlite::types::Value::from(i64::try_from(through).unwrap()),
                ],
            ),
            (
                NODE_VISIT_SQL,
                "PRIMARY KEY",
                vec![
                    rusqlite::types::Value::from(1_i64),
                    rusqlite::types::Value::from(i64::try_from(through).unwrap()),
                    rusqlite::types::Value::from(target_instance_json.clone()),
                ],
            ),
        ] {
            let plan: String = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_row(rusqlite::params_from_iter(params_vec.iter()), |row| {
                    row.get(3)
                })
                .unwrap();
            assert!(
                plan.replace("USING COVERING INDEX", "USING INDEX")
                    .contains(&format!("SEARCH event_refs USING {idx_name}"))
                    || plan
                        .replace("USING COVERING INDEX", "USING INDEX")
                        .contains(&format!("SEARCH r USING {idx_name}")),
                "{sql}: {plan}"
            );
            assert!(
                !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
                "{sql}: {plan}"
            );
        }
        let mut stmt = connection.prepare(NODE_VISIT_SQL).unwrap();
        let found: (u64, String) = stmt
            .query_row(
                params![1_i64, i64::try_from(through).unwrap(), target_instance_json],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(found.0, target_start);
        assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0);
        assert_eq!(stmt.get_status(StatementStatus::Sort), 0);
        stmt.get_status(StatementStatus::VmStep)
    };
    let baseline = measure(sequence);
    connection.execute_batch("BEGIN").unwrap();
    for later in 1..=2048 {
        instance.block.run.invocation = later + 1;
        start_run(&connection, &mut sequence, &instance);
        visit(&connection, &mut sequence, &instance);
    }
    connection.execute_batch("COMMIT").unwrap();
    let after = measure(sequence);
    assert!(
        (after - baseline).abs() <= 1,
        "baseline={baseline}, after={after}"
    );
    cut.read.journal = sequence;
    let found = super::visit(&connection, owner.conversation_id(), &cut, &target)
        .unwrap()
        .expect("exact selected visit at later cut");
    assert_eq!(found.instance, target);
    assert!(found.input.is_some() && found.output.is_some());
}

#[test]
fn workflow_agent_node_queries_seek_generated_indexes() {
    let owner = store();
    owner.initialize(&[]).unwrap();
    let connection = owner.lock().unwrap();
    let table_sql: String = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name='entries'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !table_sql.contains("GENERATED ALWAYS"),
        "{table_sql}"
    );
    let conversation = owner.conversation_id().as_str();
    let insert = |sequence: i64, event_id: &str, event_json: &str| {
        let parsed: serde_json::Value = serde_json::from_str(event_json).unwrap();
        let kind_code = crate::sqlite::event_kind_key::parameter("subagent_ownership_committed");
        connection
            .execute(
                "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,event_json,id,context,kind,kind_code,at) VALUES(?1,?2,?3,'2026-01-01T00:00:00Z',?4,(SELECT coalesce(max(id),0) FROM entries)+?1,0,'subagent_ownership_committed',?5,0)",
                params![sequence, event_id, conversation, event_json, kind_code],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(rustx_conversation_row(),8,'sub-1',?1,?2)",
                params![kind_code, sequence],
            )
            .unwrap();
        if let Some(node) = parsed.pointer("/origin/node_id") {
            connection
                .execute(
                    "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(rustx_conversation_row(),12,?1,?2,?3)",
                    params![node.to_string(), kind_code, sequence],
                )
                .unwrap();
        }
    };
    insert(
        1,
        "ownership-exact",
        r#"{"type":"subagent_ownership_committed","subagent_id":"sub-1","child_agent_id":"child-exact","ownership":"workflow","origin":{"kind":"workflow","node_id":"node-exact"}}"#,
    );
    insert(
        2,
        "ownership-node-only",
        r#"{"type":"subagent_ownership_committed","subagent_id":"sub-1","child_agent_id":"child-broad","ownership":"workflow","node_id":"node-exact","origin":{"kind":"workflow"}}"#,
    );
    let matched: Vec<String> = connection
        .prepare(NODE_OWNERSHIP_BY_SUBAGENT_SQL)
        .unwrap()
        .query_map(params!["sub-1", 9_i64, "node-exact"], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        matched,
        vec!["child-exact".to_owned()],
        "node_id-only rows must not satisfy the exact origin.node_id lookup"
    );
    let cases = [
        (
            NODE_OWNERSHIP_SQL,
            "PRIMARY KEY",
            vec![
                rusqlite::types::Value::from(1_i64),
                rusqlite::types::Value::from(9_i64),
                rusqlite::types::Value::Text("node".to_owned()),
            ],
        ),
        (
            NODE_ADMITTED_SQL,
            "PRIMARY KEY",
            vec![
                rusqlite::types::Value::from(1_i64),
                rusqlite::types::Value::from(9_i64),
                rusqlite::types::Value::Text("node".to_owned()),
            ],
        ),
        (
            NODE_OWNERSHIP_BY_SUBAGENT_SQL,
            "PRIMARY KEY",
            vec![
                rusqlite::types::Value::Text("subagent".to_owned()),
                rusqlite::types::Value::from(9_i64),
                rusqlite::types::Value::Text("node".to_owned()),
            ],
        ),
    ];
    for (sql, index, params) in cases {
        let plan: String = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_row(rusqlite::params_from_iter(params), |row| row.get(3))
            .unwrap();
        assert!(
            plan.replace("USING COVERING INDEX", "USING INDEX")
                .contains(&format!("SEARCH r USING {index}")),
            "{sql}: {plan}"
        );
        assert!(
            !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
            "{sql}: {plan}"
        );
    }
}
