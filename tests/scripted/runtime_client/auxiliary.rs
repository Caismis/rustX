//! Named external consumers through real native attachment and SQLite owners.
use super::super::support::fake::{FakeStep, model_release};
use crate::model::{ModelEvent, ModelFinishReason, session::SessionModelConfig};
use crate::runtime::auxiliary::{
    delivery::{AuxiliaryResult, ConsumerResult},
    submission::{BtwSubmission, ClassificationInput, ClassificationSubmission, CorrelationId},
};
use crate::runtime_client::{RUNTIME_CLIENT_PROTOCOL_VERSION, RuntimeAttachment};
fn correlation(value: &str) -> CorrelationId {
    CorrelationId::new(value.into()).unwrap()
}
fn answer(text: &str) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: crate::message::types::ContentBlockIndex::new(0),
            text: text.into(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}
async fn result(
    attachment: &RuntimeAttachment,
    call: &crate::runtime::identity::AuxiliaryCallId,
) -> AuxiliaryResult {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(copy) = attachment.auxiliary_result(call, 0).unwrap() {
                return copy.result().unwrap().clone();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("native completion")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn btw_uses_frozen_input_budget_and_recovers_large_answer_by_call_id() {
    use std::fmt::Write;
    let mut expected = String::new();
    for row in 0..8000 {
        writeln!(expected, "{row:05} 界🦀").unwrap();
    }
    let (provider, host) = super::model::runtime(vec![answer(&expected)]).await;
    let (attachment, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    let too_large = attachment
        .btw(BtwSubmission {
            correlation: correlation("outside-model-window"),
            question: "界".repeat(512_000),
        })
        .await;
    assert!(matches!(
        too_large,
        Err(crate::runtime_client::RuntimeClientError::Auxiliary {
            reason: crate::runtime::auxiliary::submission::AuxiliaryFailure::InputTooLarge,
        })
    ));
    assert_eq!(provider.requests().len(), 0);
    let command = BtwSubmission {
        correlation: correlation("large-temporary-answer"),
        question: "界🦀".repeat(4096),
    };
    let receipt = attachment.btw(command.clone()).await.unwrap();
    let first = result(&attachment, &receipt.call_id).await;
    let ConsumerResult::BtwPage {
        mut text,
        page: 0,
        pages,
    } = first.value
    else {
        panic!("expected paged answer")
    };
    assert!(pages > 1);
    for page in 1..pages {
        let copy = attachment
            .auxiliary_result(&receipt.call_id, page)
            .unwrap()
            .unwrap();
        let result = copy.result().unwrap();
        assert_eq!(result.final_request_id, first.final_request_id);
        let ConsumerResult::BtwPage {
            text: part,
            page: actual,
            ..
        } = &result.value
        else {
            panic!("missing page")
        };
        assert_eq!(*actual, page);
        text.push_str(part);
    }
    assert_eq!(text, expected);
    assert_eq!(attachment.btw(command).await.unwrap(), receipt);
    assert_eq!(provider.requests().len(), 1);
    host.shutdown().await.unwrap();
}

async fn park_primary_admission(
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    gate: std::sync::Arc<crate::runtime::conversation_runtime::Gate>,
) {
    runtime.install_admission_gate(gate.clone());
    runtime.wake_admission_for_test();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::task::spawn_blocking(move || gate.wait_entered()),
    )
    .await
    .expect("the primary admission worker reached its existing gate")
    .unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn classification_is_strict_ephemeral_and_duplicate_semantics_exclude_current_model() {
    let (provider, host) = super::model::runtime(vec![
        answer(r#"{"label":"yes"}"#),
        answer(r#"{"label":"yes","label":"yes"}"#),
    ])
    .await;
    let (attachment, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    let submission = ClassificationSubmission {
        correlation: correlation("classification"),
        input: ClassificationInput::Text {
            text: "Exact bytes\n".into(),
        },
        labels: vec!["yes".into(), "no".into()],
    };
    let receipt = attachment.classify(submission.clone()).await.unwrap();
    assert_eq!(
        result(&attachment, &receipt.call_id).await.value,
        ConsumerResult::Classification {
            label: "yes".into()
        }
    );
    attachment
        .model_set(SessionModelConfig::of(
            crate::model::catalog::ModelRef::parse("beta/model-b").unwrap(),
        ))
        .unwrap();
    assert_eq!(
        attachment.classify(submission.clone()).await.unwrap(),
        receipt
    );
    let mut changed = submission.clone();
    changed.labels.reverse();
    assert!(attachment.classify(changed).await.is_err());
    assert_eq!(provider.requests().len(), 1);
    let mut next = submission;
    next.correlation = correlation("reject-duplicate-property");
    let rejected = attachment.classify(next).await.unwrap();
    let rejected = result(&attachment, &rejected.call_id).await;
    assert_eq!(
        rejected.execution,
        Some(crate::model::AuxiliaryCallOutcome::Completed)
    );
    assert!(matches!(
        rejected.value,
        ConsumerResult::Rejected {
            reason: crate::runtime::auxiliary::delivery::ConsumerFailure::InvalidOutput
        }
    ));
    assert!(
        provider
            .requests()
            .iter()
            .all(|request| request.tools.is_empty() && request.continuation.is_none())
    );
    assert!(
        host.checkpoint()
            .unwrap()
            .snapshot
            .transcript
            .entries
            .is_empty()
    );
    host.shutdown().await.unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admitted_btw_survives_detach_and_successor_cancels_without_observation() {
    let (release, parked) = model_release();
    let (provider, host) = super::model::runtime(vec![vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::ParkUntilReleased(parked),
        FakeStep::ParkUntilCancelled,
    ]])
    .await;
    let (old, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    let receipt = old
        .btw(BtwSubmission {
            correlation: correlation("handoff"),
            question: "What is committed?".into(),
        })
        .await
        .unwrap();
    provider.parked().wait_for(|parked| *parked).await.unwrap();
    let (observer, _) = host
        .attach_read_only(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    assert!(
        observer
            .btw(BtwSubmission {
                correlation: correlation("readonly"),
                question: "no".into()
            })
            .await
            .is_err()
    );
    assert!(observer.auxiliary_cancel(&receipt.call_id).is_err());
    assert!(observer.auxiliary_discard(&receipt.call_id).is_err());
    old.detach();
    assert!(old.auxiliary_cancel(&receipt.call_id).is_err());
    assert_eq!(provider.streams_exited_count(), 0);
    let (successor, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    assert!(matches!(
        successor
            .auxiliary_lookup(&receipt.correlation, Some(&receipt.scope))
            .unwrap(),
        crate::runtime::auxiliary::external::AuxiliarySubmissionLookup::Known { .. }
    ));
    assert!(successor.auxiliary_cancel(&receipt.call_id).unwrap());
    release.send_replace(true);
    assert!(matches!(
        result(&observer, &receipt.call_id).await.value,
        ConsumerResult::Rejected {
            reason: crate::runtime::auxiliary::delivery::ConsumerFailure::Cancelled
        }
    ));
    assert!(successor.auxiliary_discard(&receipt.call_id).unwrap());
    assert!(
        observer
            .auxiliary_result(&receipt.call_id, 0)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        successor
            .auxiliary_lookup(&receipt.correlation, None)
            .unwrap(),
        crate::runtime::auxiliary::external::AuxiliarySubmissionLookup::Known { .. }
    ));
    host.shutdown().await.unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readable_btw_result_does_not_release_native_drain() {
    let (finish, held) = model_release();
    let mut steps = answer("published");
    steps.insert(1, FakeStep::ParkUntilReleased(held));
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_c97ae07d-c399-7720-92d2-26a6bbb33896",
    )
    .scripts(vec![steps])
    .build()
    .await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let receipt = attachment
        .btw(BtwSubmission {
            correlation: correlation("readable-before-retirement"),
            question: "ready?".into(),
        })
        .await
        .unwrap();
    fixture.model.parked().wait_for(|held| *held).await.unwrap();
    let (releasing, release) = fixture.runtime.hold_auxiliary_resource_release_for_test();
    finish.send_replace(true);
    releasing.await.unwrap();
    let auxiliary = fixture.runtime.external_auxiliary();
    let mut drain = Box::pin(auxiliary.drain());
    assert!(futures_util::poll!(&mut drain).is_pending());
    let copy = attachment
        .auxiliary_result(&receipt.call_id, 0)
        .unwrap()
        .unwrap();
    assert_eq!(
        copy.result().unwrap().value,
        ConsumerResult::Btw {
            text: "published".into()
        }
    );
    release.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), drain)
        .await
        .unwrap();
    fixture.host.shutdown().await.unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retained_result_capacity_refuses_before_another_provider_request() {
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_95b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .scripts((0..16).map(|_| answer("bounded answer")).collect())
    .build()
    .await;
    let admission = std::sync::Arc::new(crate::runtime::conversation_runtime::Gate::default());
    let release_admission = admission.arm_scoped();
    park_primary_admission(&fixture.runtime, admission).await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let mut calls = Vec::new();
    for number in 0..16 {
        let receipt = attachment
            .btw(BtwSubmission {
                correlation: correlation(&format!("bounded-{number}")),
                question: "question".into(),
            })
            .await
            .unwrap();
        let _ = result(&attachment, &receipt.call_id).await;
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fixture.runtime.wait_for_configuration_admissions(),
        )
        .await
        .expect("previous auxiliary owner released its counted admission");
        let status = attachment.auxiliary_status(&receipt.call_id).unwrap();
        assert!(!status.executing);
        assert!(status.settlement_confirmed);
        assert_eq!(
            status.result,
            crate::runtime::auxiliary::delivery::ResultAvailability::Retained
        );
        calls.push(receipt);
    }
    assert!(matches!(
        attachment
            .btw(BtwSubmission {
                correlation: correlation("full"),
                question: "question".into()
            })
            .await,
        Err(crate::runtime_client::RuntimeClientError::Auxiliary {
            reason: crate::runtime::auxiliary::submission::AuxiliaryFailure::Busy
        })
    ));
    assert_eq!(fixture.model.requests().len(), 16);
    assert!(attachment.auxiliary_discard(&calls[0].call_id).unwrap());
    assert_eq!(
        attachment
            .btw(BtwSubmission {
                correlation: calls[0].correlation.clone(),
                question: "question".into()
            })
            .await
            .unwrap(),
        calls[0]
    );
    assert_eq!(fixture.model.requests().len(), 16);
    drop(release_admission);
    fixture.host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn previous_call_retirement_can_refuse_a_prepared_submission_before_provider_dispatch() {
    let (finish, held) = model_release();
    let mut first = vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::ParkUntilReleased(held),
    ];
    first.extend(answer("first").into_iter().skip(1));
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_65b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .scripts(vec![first, answer("after retirement")])
    .build()
    .await;
    let admission = std::sync::Arc::new(crate::runtime::conversation_runtime::Gate::default());
    let release_admission = admission.arm_scoped();
    park_primary_admission(&fixture.runtime, admission).await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let first = attachment
        .btw(BtwSubmission {
            correlation: correlation("retiring-first"),
            question: "first".into(),
        })
        .await
        .unwrap();
    fixture.model.parked().wait_for(|held| *held).await.unwrap();
    let (entered, observing) = tokio::sync::oneshot::channel();
    let (release, paused) = std::sync::mpsc::channel();
    crate::runtime::auxiliary::submission::install_transfer_hook(
        "retiring-prepared".into(),
        Box::new(move || {
            let _ = entered.send(());
            paused
                .recv_timeout(std::time::Duration::from_secs(10))
                .map_err(|error| error.to_string())
        }),
    );
    let runtime = fixture.runtime.clone();
    let submitting = tokio::task::spawn_blocking(move || {
        let submission = BtwSubmission {
            correlation: correlation("retiring-prepared"),
            question: "must not dispatch".into(),
        };
        let permit = crate::runtime::auxiliary::submission::SubmissionPermit::new_for(
            runtime.conversation_id().clone(),
            submission.correlation.clone(),
        )
        .unwrap();
        runtime.external_auxiliary().btw(submission, &permit)
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), observing)
        .await
        .unwrap()
        .unwrap();
    finish.send_replace(true);
    let _ = result(&attachment, &first.call_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while attachment
            .auxiliary_status(&first.call_id)
            .unwrap()
            .executing
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    release.send(()).unwrap();
    let Err(error) = submitting.await.unwrap() else {
        panic!("the superseded preparation must not dispatch");
    };
    assert_eq!(error.kind, crate::context::ContextErrorKind::AuxiliaryBusy);
    assert_eq!(
        error.message,
        "auxiliary admission changed during preparation"
    );
    assert_eq!(fixture.model.requests().len(), 1);
    fixture.runtime.wait_for_configuration_admissions().await;
    let next = attachment
        .btw(BtwSubmission {
            correlation: correlation("retiring-after-settlement"),
            question: "after retirement".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        result(&attachment, &next.call_id).await.value,
        ConsumerResult::Btw {
            text: "after retirement".into()
        }
    );
    assert_eq!(fixture.model.requests().len(), 2);
    drop(release_admission);
    fixture.host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_preparation_publishes_no_receipt_or_provider_request_and_releases_slots() {
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_75b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .scripts(vec![answer(r#"{"label":"yes"}"#)])
    .build()
    .await;
    let admission = std::sync::Arc::new(crate::runtime::conversation_runtime::Gate::default());
    let release_admission = admission.arm_scoped();
    park_primary_admission(&fixture.runtime, admission).await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    for index in 0..17 {
        let submission = ClassificationSubmission {
            correlation: correlation(&format!("missing-history-{index}")),
            input: ClassificationInput::History {
                message_id: crate::runtime::identity::MessageId::new("absent"),
            },
            labels: vec!["yes".into()],
        };
        assert!(matches!(
            attachment.classify(submission.clone()).await,
            Err(crate::runtime_client::RuntimeClientError::Auxiliary {
                reason: crate::runtime::auxiliary::submission::AuxiliaryFailure::Unavailable
            })
        ));
        assert!(!matches!(
            attachment
                .auxiliary_lookup(&submission.correlation, None)
                .unwrap(),
            crate::runtime::auxiliary::external::AuxiliarySubmissionLookup::Known { .. }
        ));
    }
    assert_eq!(
        fixture.model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    let receipt = attachment
        .classify(ClassificationSubmission {
            correlation: correlation("valid-after-rejection"),
            input: ClassificationInput::Text {
                text: "input".into(),
            },
            labels: vec!["yes".into()],
        })
        .await
        .unwrap();
    assert_eq!(
        result(&attachment, &receipt.call_id).await.value,
        ConsumerResult::Classification {
            label: "yes".into()
        }
    );
    assert_eq!(fixture.model.requests().len(), 1);
    drop(release_admission);
    fixture.host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_preparation_confirmation_waits_for_native_resource_release() {
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_85b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .build()
    .await;
    let admission = std::sync::Arc::new(crate::runtime::conversation_runtime::Gate::default());
    let release_admission = admission.arm_scoped();
    park_primary_admission(&fixture.runtime, admission).await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let submission = ClassificationSubmission {
        correlation: correlation("failed-preparation-release"),
        input: ClassificationInput::History {
            message_id: crate::runtime::identity::MessageId::new("absent"),
        },
        labels: vec!["yes".into()],
    };
    let permit = crate::runtime::auxiliary::submission::SubmissionPermit::new_for(
        fixture.runtime.conversation_id().clone(),
        submission.correlation.clone(),
    )
    .unwrap();
    let (entered, observing) = tokio::sync::oneshot::channel();
    let (release, paused) = std::sync::mpsc::channel();
    crate::runtime::auxiliary::submission::install_transfer_hook(
        submission.correlation.as_str().into(),
        Box::new(move || {
            let _ = entered.send(());
            paused
                .recv_timeout(std::time::Duration::from_secs(10))
                .map_err(|error| error.to_string())
        }),
    );
    let worker_permit = permit.clone();
    let worker_submission = submission.clone();
    let submitting = tokio::task::spawn_blocking(move || {
        attachment.classify_admitted(worker_submission, &worker_permit)
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), observing)
        .await
        .unwrap()
        .unwrap();
    let (releasing, release_resources) = fixture.runtime.hold_auxiliary_resource_release_for_test();
    release.send(()).unwrap();
    let admission = submitting.await.unwrap().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), releasing)
        .await
        .unwrap()
        .unwrap();
    let mut confirmation = Box::pin(admission.confirmed());
    let before_release = futures_util::poll!(&mut confirmation);
    release_resources.send(()).unwrap();
    assert!(
        before_release.is_pending(),
        "preparation rejection must wait for its counted native ownership"
    );
    let error = confirmation.await.unwrap_err();
    assert_eq!(
        error.kind,
        crate::context::ContextErrorKind::AuxiliaryNotStarted
    );
    assert_eq!(error.message, "classification history is unavailable");
    assert!(matches!(
        fixture
            .runtime
            .external_auxiliary()
            .auxiliary_lookup(&submission.correlation, Some(&permit.id())),
        crate::runtime::auxiliary::external::AuxiliarySubmissionLookup::ConfirmedNotAdmitted { .. }
    ));
    assert_eq!(
        fixture.model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    fixture.runtime.wait_for_configuration_admissions().await;
    drop(release_admission);
    fixture.host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_and_new_submission_follow_the_same_authority_lock_order() {
    let (provider, host) = super::model::runtime(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilCancelled,
        ],
        answer("second"),
    ])
    .await;
    let (attachment, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    let attachment = std::sync::Arc::new(attachment);
    let receipt = attachment
        .btw(BtwSubmission {
            correlation: correlation("lock-order-running"),
            question: "first".into(),
        })
        .await
        .unwrap();
    provider.parked().wait_for(|parked| *parked).await.unwrap();
    let (entered, observing) = tokio::sync::oneshot::channel();
    let (release, paused) = std::sync::mpsc::channel();
    crate::runtime::auxiliary::submission::install_transfer_hook(
        "lock-order-new".into(),
        Box::new(move || {
            entered.send(()).unwrap();
            if paused.recv().unwrap() {
                Ok(())
            } else {
                Err("negative control releases registration".into())
            }
        }),
    );
    let next = attachment.clone();
    let submitting = tokio::spawn(async move {
        next.btw(BtwSubmission {
            correlation: correlation("lock-order-new"),
            question: "second".into(),
        })
        .await
    });
    observing.await.unwrap();
    let controller = attachment.clone();
    let mut cancelling =
        tokio::task::spawn_blocking(move || controller.auxiliary_cancel(&receipt.call_id));
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), &mut cancelling).await;
    release.send(outcome.is_ok()).unwrap();
    let cancelled = if let Ok(value) = outcome {
        value.unwrap().unwrap()
    } else {
        let _ = cancelling.await;
        false
    };
    let _ = submitting.await.unwrap();
    assert!(
        cancelled,
        "cancellation must finish while new registration is parked"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn classification_history_is_bounded_data_and_never_a_tool_continuation() {
    let sources = super::super::support::fake::classification_history_messages();
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_85b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .initial_messages(sources.clone())
    .scripts((0..3).map(|_| answer(r#"{"label":"yes"}"#)).collect())
    .build()
    .await;
    let admission = std::sync::Arc::new(crate::runtime::conversation_runtime::Gate::default());
    let release_admission = admission.arm_scoped();
    park_primary_admission(&fixture.runtime, admission).await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    for (index, source) in sources.iter().enumerate() {
        let admission = attachment
            .classify(ClassificationSubmission {
                correlation: correlation(&format!("history-{index}")),
                input: ClassificationInput::History {
                    message_id: source.id().clone(),
                },
                labels: vec!["yes".into(), "no".into()],
            })
            .await;
        if index == 2 {
            assert!(
                admission.is_err(),
                "ToolCall-bearing input is unsupported before dispatch"
            );
            continue;
        }
        let receipt = admission.unwrap();
        assert!(matches!(
            result(&attachment, &receipt.call_id).await.value,
            ConsumerResult::Classification { .. }
        ));
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fixture.runtime.wait_for_configuration_admissions(),
        )
        .await
        .expect("the prior classification physically settled");
        assert!(
            !attachment
                .auxiliary_status(&receipt.call_id)
                .unwrap()
                .executing
        );
        let request = fixture.model.requests().last().unwrap().clone();
        assert_eq!(request.messages.len(), 1);
        assert!(!request.messages.has_tool_relationships());
        assert!(request.tools.is_empty() && request.continuation.is_none());
        let crate::model::ModelInputMessage::RequestOnly(question) = &request.messages[0] else {
            panic!("classification data")
        };
        assert!(question.render().contains(source.id().as_str()));
    }
    assert_eq!(fixture.model.requests().len(), 3);
    drop(release_admission);
    fixture.host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn btw_runs_while_the_primary_tool_is_physically_parked_without_changing_its_continuation() {
    use super::super::{
        common,
        support::fake::{FakeTool, ScriptedCall, await_started, success_result, tool_call_events},
    };
    use crate::tools::types::ToolExecutionPolicy;
    let call = ScriptedCall {
        id: "primary-call",
        tool_id: "primary-tool",
        name: "primary_tool",
        arguments: serde_json::json!({}),
    };
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    first.extend(tool_call_events(0, &call).into_iter().map(FakeStep::Emit));
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let (tool, release) = FakeTool::parking(
        common::tool_policies(
            "primary_tool",
            "primary-tool",
            ToolExecutionPolicy::ForegroundOnly,
        ),
        success_result("Primary Tool complete"),
    );
    let mut started = tool.started();
    let mut tools = crate::tools::executor::ToolRegistry::new();
    tool.register(&mut tools);
    let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_75b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .tools(tools)
    .scripts(vec![first, answer("Side answer"), answer("Primary answer")])
    .build()
    .await;
    let (attachment, _) = fixture
        .host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    attachment
        .submit_inbound(vec![crate::message::types::UserContentBlock::Text(
            crate::message::TextBlock {
                text: "Run primary tool".into(),
            },
        )])
        .await
        .unwrap();
    await_started(
        &mut started,
        "primary Tool has started after canonical ToolCall commit",
    )
    .await;
    fixture.host.projection_settled().await;
    let before = fixture.host.checkpoint().unwrap().snapshot;
    let receipt = attachment
        .btw(BtwSubmission {
            correlation: correlation("tool-window"),
            question: "What is committed?".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        result(&attachment, &receipt.call_id).await.value,
        ConsumerResult::Btw {
            text: "Side answer".into()
        }
    );
    let requests = fixture.model.requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[1].messages.has_tool_relationships());
    assert!(requests[1].continuation.is_none() && requests[1].tools.is_empty());
    fixture.host.projection_settled().await;
    assert_eq!(
        fixture.host.checkpoint().unwrap().snapshot.attempt,
        before.attempt
    );
    release.send_replace(true);
    let terminal = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        fixture.runtime.attempt_settlement(0),
    )
    .await
    .unwrap();
    assert!(matches!(
        terminal.outcome,
        crate::runtime::conversation_runtime::NativeAttemptOutcome::Completed
    ));
    assert_eq!(fixture.model.requests().len(), 3);
    let continued = fixture.model.requests().last().unwrap().clone();
    assert!(continued.messages.has_tool_relationships());
    assert!(
        !serde_json::to_string(&continued.messages)
            .unwrap()
            .contains("Side answer")
    );
    fixture.host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_detach_revokes_auxiliary_handles_but_preserves_calls_for_the_successor() {
    use crate::runtime_client::RuntimeClientError::NotAttached;
    let (provider, host) = super::model::runtime(vec![
        answer("retained"),
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilCancelled,
        ],
    ])
    .await;
    let (old, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    let retained = old
        .btw(BtwSubmission {
            correlation: correlation("host-detach-retained"),
            question: "first".into(),
        })
        .await
        .unwrap();
    let _ = result(&old, &retained.call_id).await;
    let active = old
        .btw(BtwSubmission {
            correlation: correlation("host-detach-active"),
            question: "second".into(),
        })
        .await
        .unwrap();
    provider.parked().wait_for(|parked| *parked).await.unwrap();
    let (observer, _) = host
        .attach_read_only(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    host.detach(old.attachment_id());
    host.detach(observer.attachment_id());
    let (successor, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    assert!(matches!(
        old.btw(BtwSubmission {
            correlation: correlation("host-detach-rejected"),
            question: "third".into()
        })
        .await,
        Err(NotAttached)
    ));
    assert!(matches!(
        old.classify(ClassificationSubmission {
            correlation: correlation("host-detach-classify"),
            input: ClassificationInput::Text {
                text: "input".into()
            },
            labels: vec!["yes".into()]
        })
        .await,
        Err(NotAttached)
    ));
    assert!(matches!(
        old.auxiliary_cancel(&active.call_id),
        Err(NotAttached)
    ));
    assert!(matches!(
        old.auxiliary_discard(&retained.call_id),
        Err(NotAttached)
    ));
    for revoked in [&old, &observer] {
        assert!(matches!(
            revoked.auxiliary_lookup(&active.correlation, Some(&active.scope)),
            Err(NotAttached)
        ));
        assert!(matches!(
            revoked.auxiliary_status(&active.call_id),
            Err(NotAttached)
        ));
        assert!(matches!(
            revoked.auxiliary_result(&retained.call_id, 0),
            Err(NotAttached)
        ));
        assert!(matches!(revoked.model_get(), Err(NotAttached)));
    }
    old.detach();
    drop(old);
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(provider.streams_exited_count(), 1);
    assert!(
        successor
            .auxiliary_status(&active.call_id)
            .unwrap()
            .executing
    );
    assert!(
        matches!(successor.auxiliary_lookup(&active.correlation, Some(&active.scope)).unwrap(), crate::runtime::auxiliary::external::AuxiliarySubmissionLookup::Known { receipt } if receipt == active)
    );
    assert_eq!(
        result(&successor, &retained.call_id).await.value,
        ConsumerResult::Btw {
            text: "retained".into()
        }
    );
    assert!(successor.auxiliary_cancel(&active.call_id).unwrap());
    assert!(matches!(
        result(&successor, &active.call_id).await.value,
        ConsumerResult::Rejected {
            reason: crate::runtime::auxiliary::delivery::ConsumerFailure::Cancelled
        }
    ));
    assert!(successor.auxiliary_discard(&retained.call_id).unwrap());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_detach_before_final_transfer_prevents_call_started_and_provider_dispatch() {
    for classify in [false, true] {
        let fixture = super::super::support::runtime_client_fixture::RuntimeClientFixture::builder(
            "conv_35b1a03d-ab33-7d8c-98d3-934561e7386b",
        )
        .scripts(vec![answer("must not execute")])
        .build()
        .await;
        let store = fixture.runtime.tool_runtime().durable_store();
        let before = store.auxiliary_audit_cut().unwrap();
        let name = if classify {
            "host-detach-classify-transfer"
        } else {
            "host-detach-btw-transfer"
        };
        let (old, _) = fixture
            .host
            .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        let old = std::sync::Arc::new(old);
        let (entered, observing) = tokio::sync::oneshot::channel();
        let (release, paused) = std::sync::mpsc::channel();
        crate::runtime::auxiliary::submission::install_transfer_hook(
            name.into(),
            Box::new(move || {
                entered.send(()).unwrap();
                paused.recv().map_err(|error| error.to_string())
            }),
        );
        let caller = old.clone();
        let submitting = tokio::spawn(async move {
            if classify {
                caller
                    .classify(ClassificationSubmission {
                        correlation: correlation(name),
                        input: ClassificationInput::Text {
                            text: "input".into(),
                        },
                        labels: vec!["yes".into()],
                    })
                    .await
            } else {
                caller
                    .btw(BtwSubmission {
                        correlation: correlation(name),
                        question: "question".into(),
                    })
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), observing)
            .await
            .unwrap()
            .unwrap();
        fixture.host.detach(old.attachment_id());
        let (successor, _) = fixture
            .host
            .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        release.send(()).unwrap();
        assert!(submitting.await.unwrap().is_err());
        assert_eq!(
            fixture.model.requests(),
            [] as [crate::model::types::ModelRequest; 0]
        );
        assert_eq!(store.auxiliary_audit_cut().unwrap(), before);
        assert!(store.load_auxiliary_submission(name).unwrap().is_none());
        assert!(!matches!(
            successor
                .auxiliary_lookup(&correlation(name), None)
                .unwrap(),
            crate::runtime::auxiliary::external::AuxiliarySubmissionLookup::Known { .. }
        ));
        fixture.host.shutdown().await.unwrap();
    }
}
