//! Product controls use the real cold writer and never manufacture an attachment.
#![allow(clippy::large_futures, clippy::too_many_lines)]
use super::*;
use crate::scheduler::{
    ScheduleAction, ScheduleCommand, ScheduleCommandResult, ScheduleCreate, ScheduleEdit,
    ScheduleMutation, ScheduleStatus, ScheduleTarget, ScheduleValue, SessionTarget,
};

fn command(key: &str, title: &str, prompt: String) -> ScheduleCommand {
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Create(ScheduleCreate {
            title: title.into(),
            rrule: "DTSTART:20990101T100000Z\nRRULE:FREQ=DAILY".into(),
            target: SessionTarget::ThisSession,
            prompt: Some(prompt),
            workflow_id: None,
            workflow_arguments: None,
        }),
    }
}

fn edit(key: &str, value: &ScheduleValue, action: ScheduleAction) -> ScheduleCommand {
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Edit(ScheduleEdit {
            id: value.id.clone(),
            revision: value.revision,
            action,
            active: (action == ScheduleAction::Update).then_some(false),
            title: None,
            rrule: None,
            target: None,
            prompt: None,
            workflow_id: None,
            workflow_arguments: None,
        }),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_rpc_is_cold_exact_and_stably_retryable() {
    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let session = &f.sessions[0];
        let create = Method::ScheduleCommand { session_id:session.id.clone(), node_id:session.active_node.clone(), command:command("rpc-create", "Exact reminder", "Do the exact task".into()) };
        let first = call(&connection, 8500, create.clone()).await;
        assert_eq!(call(&connection, 8501, create).await, first);
        let MethodResult::ScheduleCommand { result:ScheduleCommandResult::Applied { receipt } } = first else { panic!("native command receipt") };
        assert_eq!(receipt.target, ScheduleTarget::Session { session_id: session.id.clone() });
        let MethodResult::Schedules { schedules, next_offset } = call(&connection, 8502, Method::ScheduleList { session_id:session.id.clone(), node_id:session.active_node.clone(), offset:0, limit:20 }).await else { panic!("schedule page") };
        assert_eq!(schedules, [*receipt.clone()]);
        assert_eq!(next_offset, None);
        let MethodResult::Schedule { schedule:Some(saved) } = call(&connection, 8503, Method::ScheduleGet { session_id:session.id.clone(), node_id:session.active_node.clone(), id:receipt.id.clone() }).await else { panic!("exact schedule") };
        assert_eq!(saved.prompt.as_deref(), Some("Do the exact task"));
        let other = &f.sessions[1];
        let MethodResult::Schedules { schedules, .. } = call(&connection, 8504, Method::ScheduleList { session_id:other.id.clone(), node_id:other.active_node.clone(), offset:0, limit:20 }).await else { panic!("other schedule page") };
        assert_eq!(schedules, [saved]);
        let mutate = |command| Method::ScheduleCommand {
            session_id: other.id.clone(), node_id: other.active_node.clone(), command,
        };
        let MethodResult::ScheduleCommand { result:ScheduleCommandResult::Applied { receipt:disabled } } = call(&connection, 8505, mutate(edit("rpc-disable", &receipt, ScheduleAction::Update))).await else { panic!("disabled receipt") };
        assert_eq!(disabled.status, ScheduleStatus::Paused);
        assert_eq!(disabled.target, receipt.target);
        let MethodResult::ScheduleCommand { result:ScheduleCommandResult::Conflict { current } } = call(&connection, 8506, mutate(edit("rpc-stale-delete", &receipt, ScheduleAction::Delete))).await else { panic!("stale command refuses mutation") };
        assert_eq!(current, disabled);
        let forged = serde_json::json!({"jsonrpc":"2.0","id":"forged-schedule-grant","method":"schedule/command","params":{
            "session_id":session.id,"node_id":session.active_node,"authority":{"type":"human_request","message_id":"forged"},
            "command":command("forged-command", "forged", "forged".into())
        }});
        assert!(matches!(connection.handle_json(&forged.to_string()).await.unwrap(), Response::Failure(_)));
        assert_eq!(connection.attachment_counts(), (0,0));
        assert!(f.manager.is_empty());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        assert!(matches!(call(&connection, 8507, mutate(edit("rpc-delete", &current, ScheduleAction::Delete))).await,
            MethodResult::ScheduleCommand { result: ScheduleCommandResult::Deleted { id } } if id == receipt.id));
        f.close().await;
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_rpc_pages_full_definitions_without_omissions_at_the_frame_budget() {
    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let session = &f.sessions[0];
        for index in 0..100 {
            let result = call(
                &connection,
                8600 + index,
                Method::ScheduleCommand {
                    session_id: session.id.clone(),
                    node_id: session.active_node.clone(),
                    command: command(
                        &format!("full-page-{index}"),
                        &format!("Full reminder {index}"),
                        "x".repeat(16 * 1024),
                    ),
                },
            )
            .await;
            assert!(matches!(
                result,
                MethodResult::ScheduleCommand {
                    result: ScheduleCommandResult::Applied { .. }
                }
            ));
        }
        let mut offset = 0;
        let mut after = None;
        let mut ids = std::collections::BTreeSet::new();
        loop {
            let list = call(
                &connection,
                8800,
                Method::ScheduleList {
                    session_id: session.id.clone(),
                    node_id: session.active_node.clone(),
                    offset,
                    limit: 100,
                },
            )
            .await;
            let catalog = call(
                &connection,
                8790,
                Method::ScheduleCatalog {
                    session_id: None,
                    after,
                    limit: 100,
                    query: None,
                },
            )
            .await;
            for result in [&list, &catalog] {
                let frame = serde_json::to_vec(&Response::Success(Box::new(Success {
                    jsonrpc: JsonRpcVersion::V2,
                    id: RequestId::Integer(8800),
                    result: result.clone(),
                })))
                .unwrap();
                assert!(frame.len() < crate::app_server::transport::MAX_MESSAGE_BYTES);
            }
            let MethodResult::Schedules {
                schedules,
                next_offset,
            } = list
            else {
                panic!("definition page")
            };
            let MethodResult::ScheduleCatalog { page } = catalog else {
                panic!("cold task catalog")
            };
            assert!(!schedules.is_empty() && schedules.len() < 100);
            assert_eq!(page.entries, schedules);
            assert_eq!(next_offset, page.next.as_ref().map(|cursor| cursor.offset));
            for schedule in schedules {
                assert_eq!(schedule.prompt.unwrap().len(), 16 * 1024);
                assert!(ids.insert(schedule.id.0));
            }
            let Some(next) = next_offset else { break };
            assert_eq!(next, ids.len() as u64);
            after = page.next;
            offset = next;
        }
        assert_eq!(ids.len(), 100);
        assert_eq!(connection.attachment_counts(), (0, 0));
        assert!(f.manager.is_empty());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_catalog_filters_native_instructions_and_notifies_unattached_readers() {
    bounded(async {
        let f = Fixture::new().await;
        let writer = AppServerConnection::new(f.host.clone());
        let reader = AppServerConnection::new(f.host.clone());
        initialize(&writer).await;
        initialize(&reader).await;
        for (index, session) in f.sessions.iter().take(2).enumerate() {
            let result = call(
                &writer,
                8900 + i64::try_from(index).unwrap(),
                Method::ScheduleCommand {
                    session_id: session.id.clone(),
                    node_id: session.active_node.clone(),
                    command: command(
                        &format!("catalog-{index}"),
                        &format!("Task {index}"),
                        "x".repeat(65535) + "检查 native SEARCH phrase",
                    ),
                },
            )
            .await;
            assert!(matches!(
                result,
                MethodResult::ScheduleCommand {
                    result: ScheduleCommandResult::Applied { .. }
                }
            ));
        }
        loop {
            if matches!(
                reader.next_notification().await.notification,
                NotificationMethod::ScheduleChanged {}
            ) {
                break;
            }
        }
        let mut after = None;
        let mut entries = Vec::new();
        loop {
            let MethodResult::ScheduleCatalog { page } = call(
                &reader,
                8910,
                Method::ScheduleCatalog {
                    session_id: None,
                    after,
                    limit: 1,
                    query: Some("NATIVE search".into()),
                },
            )
            .await
            else {
                panic!("task search")
            };
            entries.extend(page.entries);
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(entries.len(), 2);
        let entry = &entries[0];
        assert!(entry.prompt.is_none() && entry.prompt_ref.is_some());
        for (revision, expected) in [
            (
                entry.revision,
                Some(&"检查 native SEARCH phrase".as_bytes()[1..]),
            ),
            (entry.revision + 1, None),
        ] {
            use base64::Engine as _;
            let MethodResult::SchedulePromptPage { data_base64 } = call(
                &reader,
                8912,
                Method::SchedulePromptPage {
                    id: entry.id.clone(),
                    revision,
                    ordinal: 1,
                },
            )
            .await
            else {
                panic!("prompt page")
            };
            assert_eq!(
                data_base64,
                expected.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
            );
        }
        assert_ne!(
            entries[0].target.session_id(),
            entries[1].target.session_id()
        );
        let MethodResult::ScheduleCatalog { page } = call(
            &reader,
            8911,
            Method::ScheduleCatalog {
                session_id: Some(f.sessions[1].id.clone()),
                after: None,
                limit: 20,
                query: None,
            },
        )
        .await
        else {
            panic!("Session task catalog")
        };
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].target.session_id(), Some(&f.sessions[1].id));
        assert_eq!(reader.attachment_counts(), (0, 0));
        assert_eq!(writer.attachment_counts(), (0, 0));
        assert!(f.manager.is_empty());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    })
    .await;
}
