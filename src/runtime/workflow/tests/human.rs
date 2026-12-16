//! Native human waits: channel publication, manual deadlines, exact typed responses.
use super::*;
use crate::durable::JournalStore;
use crate::runtime::interaction::*;

#[tokio::test]
async fn cfg237_human_plan_template_uses_native_review_and_settlement() {
    let plane = workflow_test_plane(1);
    let (owner, audit, mut published) = owner(&plane);
    let context = human_context(&plane, owner.clone());
    let runtime = workflow_runtime(&plane);
    let observations = runtime.observations.subscribe();
    let (_, cancellation) = workflow_cancellation();
    let program = super::super::templates::template("human_plan");
    let mut task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                program,
                ToolCallId::new("template-review"),
                context,
                json!({"plan":{"summary":"Write a short summary."}}),
                cancellation,
            )
            .await
    });
    let request = tokio::select! {
        result = &mut task => panic!("Workflow settled before Review publication: {result:?}"),
        request = published.recv() => request.unwrap(),
    };
    assert!(matches!(request.kind, InteractionKind::Review { .. }));
    owner
        .respond_async(&request.id, answer(&request, true))
        .await
        .unwrap();
    let output = task.await.unwrap().unwrap();
    assert_eq!(output["action"], "approve");
    assert!(output["content"].is_string());
    assert_eq!(audit.events().len(), 2);
    assert_eq!(
        owner.pending_snapshot(),
        [] as [crate::runtime::interaction::InteractionRequest; 0]
    );
    assert_eq!(
        plane.registry.all_snapshots(),
        [] as [crate::runtime::subagent::SubagentSnapshot; 0]
    );
    assert!(matches!(
        observations.borrow().last(),
        Some(RuntimeEvent::WorkflowCompleted { .. })
    ));
}

struct Published(tokio::sync::mpsc::UnboundedSender<InteractionRequest>);
impl InteractionObserver for Published {
    fn on_pending(
        &self,
        source: &std::sync::Arc<crate::runtime::interaction::PendingInteractionSource>,
        _: Option<&(RuntimeEventEnvelope, crate::durable::TranscriptCursor)>,
        _proof: &crate::runtime::interaction::PendingHeadProof,
    ) {
        let request = source.request();
        self.0.send(request.clone()).unwrap();
    }
    fn on_settled(
        &self,
        _: &crate::runtime::identity::InteractionId,
        _: &InteractionOutcome,
        _: Option<&(RuntimeEventEnvelope, crate::durable::TranscriptCursor)>,
        _proof: &crate::runtime::interaction::PendingHeadProof,
    ) {
    }
}
pub(super) fn owner(
    plane: &WorkflowTestPlane,
) -> (
    Arc<InteractionCoordinator>,
    Arc<RecordingInteractionAudit>,
    tokio::sync::mpsc::UnboundedReceiver<InteractionRequest>,
) {
    let lifecycle = crate::runtime::types::ConversationLifecycle::new();
    assert!(lifecycle.activate());
    let audit = RecordingInteractionAudit::new(plane.conversation_id.clone());
    let owner = Arc::new(InteractionCoordinator::new(
        plane.conversation_id.clone(),
        lifecycle,
        audit.clone(),
    ));
    owner.set_provider_available(true);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    owner.install_observer(Arc::new(Published(tx)));
    (owner, audit, rx)
}
fn human_program(question: bool) -> Arc<WorkflowProgram> {
    Arc::new(compile_test(human_definition(question)).unwrap())
}
fn human_definition(question: bool) -> WorkflowDefinition {
    if !question {
        // Each action is its own exit, as Dify's Human Input.
        return serde_json::from_value(json!({"description":"Human business decision","timeout_seconds":0.1,"block":{
            "input":schema(json!({"passed":{"type":"boolean"}}), &["passed"]),
            "nodes": {"workflow_start":{"type":"start"},"human":review_node(3600.0),
                "yes":returns("human", &["action", "content"]),"no":returns("human", &["action", "content"])},
            "edges": [{"from":"workflow_start","to":"human"},{"from":"human","to":"yes","port":"yes"},
                {"from":"human","to":"no","port":"no"},{"from":"human","to":"no","port":"timeout"}]}})).unwrap();
    }
    let result = schema(
        json!({"answers":{"type":"array","items":{"type":"object"}}}),
        &["answers"],
    );
    let node = json!({"type":"tool","selector":{"origin":"builtin","name":"ask_user_question"},"arguments":{"type":"literal","value":{"questions":[{"id":"target","question":"Choose target","header":"Target","options":[{"label":"A"},{"label":"B"}]}]}},"result":{"type":"json","schema":result}});
    serde_json::from_value(json!({"description":"Human business decision","timeout_seconds":0.1,"block":{
        "input":schema(json!({"passed":{"type":"boolean"}}), &["passed"]),"nodes": {"workflow_start":{"type":"start"},"human":node,"branch":{"type":"branch","cases": [{"id":"true", "condition":selected_target_a()}]},"yes":returns("human", &["answers"]),"no":returns("human", &["answers"])},"edges": [{"from":"workflow_start","to":"human"},{"from":"human","to":"branch"},{"from":"branch","to":"yes","port":"true"},{"from":"branch","to":"no","port":"false"}],}})).unwrap()
}
fn selected_target_a() -> Value {
    json!({"type":"contains", "left":{"type":"reference","path":["human","answers"]},
        "right":{"type":"literal","value":{"id":"target","selected":["A"]}}})
}
pub(super) fn review_node(timeout_seconds: f64) -> Value {
    json!({"type":"review","content":[{"type":"literal","value":"Approve the plan?"}],
        "actions":[{"id":"yes","title":"Approve"},{"id":"no","title":"Revise"}],"timeout_seconds":timeout_seconds})
}
fn human_context(
    plane: &WorkflowTestPlane,
    owner: Arc<InteractionCoordinator>,
) -> crate::runtime::workflow::WorkflowExecutionContext {
    context_with_registration(
        plane,
        crate::tools::native::test_ask_user_registration(),
        crate::agent::AttemptLifecycle::default()
            .with_pre_tool_policy(Arc::new(
                crate::agent::lifecycle::ConfiguredApprovalPolicy::new(ApprovalMode::FullAccess),
            ))
            .with_native_interaction(owner),
    )
}

/// A Loop asking again until the answer is accepted (Review) or answered
/// (questionnaire), which an Assigner records in its `done` variable.
fn feedback_definition(question: bool) -> WorkflowDefinition {
    let human = serde_json::to_value(&human_definition(question).block.nodes["human"]).unwrap();
    // The questionnaire's answer goes through a Branch; a Human Input's
    // `yes` action is its own exit.
    let (nodes, edges) = if question {
        let condition = selected_target_a();
        (
            json!({"start":{"type":"start"},"human":human,
            "branch":{"type":"branch","cases":[{"id":"true","condition":condition}]},"save":save()}),
            json!([{"from":"start","to":"human"},{"from":"human","to":"branch"},{"from":"branch","to":"save","port":"true"}]),
        )
    } else {
        (
            json!({"start":{"type":"start"},"human":human,"save":save()}),
            json!([{"from":"start","to":"human"},{"from":"human","to":"save","port":"yes"}]),
        )
    };
    serde_json::from_value(json!({"description":"Human feedback loop","timeout_seconds":0.1,"block":{
        "input":schema(json!({"passed":{"type":"boolean"}}), &["passed"]),
        "nodes":{"workflow_start":{"type":"start"},
            "feedback":{"type":"loop","loop_count":3,
                "loop_variables":[{"label":"done","var_type":"boolean","value":{"type":"literal","value":false}}],
                "break_condition":{"type":"boolean","value":{"type":"reference","path":["feedback","done"]}},
                "body":{"nodes":nodes,"edges":edges}},
            "done":{"type":"return","outputs":[{"variable":"done","value_selector":["feedback","done"]}]}},
        "edges":[{"from":"workflow_start","to":"feedback"},{"from":"feedback","to":"done"}]}}))
    .unwrap()
}
fn save() -> Value {
    json!({"type":"assigner","items":[{"variable":["feedback","done"],"operation":"set","value":{"type":"literal","value":true}}]})
}

#[tokio::test]
async fn loop_review_and_questionnaire_reject_old_responses_and_allocate_fresh_instances() {
    for question in [false, true] {
        let plane = workflow_test_plane(1);
        let (owner, audit, mut published) = owner(&plane);
        let context = human_context(&plane, owner.clone());
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let definition = feedback_definition(question);
        let task = tokio::spawn(async move {
            runtime
                .run_test_foreground(
                    Arc::new(compile_test(definition).unwrap()),
                    ToolCallId::new("loop-human"),
                    context,
                    json!({"passed":false}),
                    cancellation,
                )
                .await
        });
        let first = published.recv().await.unwrap();
        owner
            .respond_async(&first.id, answer(&first, false))
            .await
            .unwrap();
        let second = published.recv().await.unwrap();
        assert_ne!(first.id, second.id);
        assert!(
            owner
                .respond_async(&first.id, answer(&first, true))
                .await
                .is_err()
        );
        if let (
            InteractionKind::Review { review: a, .. },
            InteractionKind::Review { review: b, .. },
        ) = (&first.kind, &second.kind)
        {
            assert_eq!(a.instance.block.definition, b.instance.block.definition);
            assert_eq!(a.instance.block.invocations, [0, 1]);
            assert_eq!(b.instance.block.invocations, [0, 2]);
            assert!(
                owner
                    .respond_async(&second.id, answer(&first, true))
                    .await
                    .is_err()
            );
        }
        if let (
            InteractionKind::Questionnaire {
                invocation_id: a, ..
            },
            InteractionKind::Questionnaire {
                invocation_id: b, ..
            },
        ) = (&first.kind, &second.kind)
        {
            assert_ne!(a, b);
        }
        assert!(!task.is_finished());
        owner
            .respond_async(&second.id, answer(&second, true))
            .await
            .unwrap();
        let output = task.await.unwrap().unwrap();
        assert_eq!(output, json!({"done":true}));
        assert_eq!(audit.events().len(), 4);
        assert_eq!(
            owner.pending_snapshot(),
            [] as [crate::runtime::interaction::InteractionRequest; 0]
        );
        assert_eq!(
            plane.registry.all_snapshots(),
            [] as [crate::runtime::subagent::SubagentSnapshot; 0]
        );
    }
}

#[tokio::test]
async fn unavailable_loop_human_step_fails_without_exhaustion_or_reprompt() {
    let plane = workflow_test_plane(1);
    let (owner, _, mut published) = owner(&plane);
    owner.set_provider_available(false);
    let context = human_context(&plane, owner);
    let runtime = workflow_runtime(&plane);
    let observations = runtime.observations.subscribe();
    let (_, cancellation) = workflow_cancellation();
    assert!(
        runtime
            .run_test_foreground(
                Arc::new(compile_test(feedback_definition(false)).unwrap()),
                ToolCallId::new("unavailable-loop"),
                context,
                json!({"passed":false}),
                cancellation
            )
            .await
            .is_err()
    );
    assert!(published.try_recv().is_err());
    assert_eq!(
        observations
            .borrow()
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::WorkflowLoopIterationAdmitted { .. }))
            .count(),
        1
    );
    assert!(
        !observations
            .borrow()
            .iter()
            .any(|e| matches!(e, RuntimeEvent::WorkflowLoopExited { .. }))
    );
}
pub(super) fn answer(request: &InteractionRequest, affirmative: bool) -> InteractionResponse {
    match &request.kind {
        InteractionKind::Review { review, .. } => InteractionResponse::Review {
            response: review.choose(usize::from(!affirmative)),
        },
        InteractionKind::Questionnaire { .. } => InteractionResponse::Questionnaire {
            response: if affirmative {
                QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                    answers: vec![QuestionnaireAnswerEntry {
                        question_index: 0,
                        answer: QuestionnaireAnswer::Option(OptionAnswer { option_index: 0 }),
                    }],
                })
            } else {
                QuestionnaireResponse::Declined
            },
        },
        InteractionKind::Approval { .. } => {
            panic!("FullAccess did not bypass configured Tool Approval")
        }
    }
}
#[tokio::test]
async fn fixed_native_questions_and_plan_review_branch_without_model_or_history_under_full_access()
{
    for question in [false, true] {
        for affirmative in [false, true] {
            let plane = workflow_test_plane(1);
            let (owner, audit, mut published) = owner(&plane);
            let context = human_context(&plane, owner.clone());
            let runtime = workflow_runtime(&plane);
            let (_, cancellation) = workflow_cancellation();
            let task = tokio::spawn(async move {
                runtime
                    .run_test_foreground(
                        human_program(question),
                        ToolCallId::new("outer"),
                        context,
                        json!({"passed":false}),
                        cancellation,
                    )
                    .await
            });
            let request = published.recv().await.unwrap();
            assert!(!task.is_finished());
            assert_eq!(audit.events().len(), 1); // durable before prompt callback
            if let InteractionKind::Questionnaire { invocation_id, .. } = &request.kind {
                assert!(matches!(invocation_id, ToolInvocationId::Workflow { .. }));
            }
            if let InteractionKind::Review { review, .. } = &request.kind {
                assert_eq!(
                    review.instance.block.run.conversation_id,
                    plane.conversation_id
                );
            }
            let response = answer(&request, affirmative);
            owner
                .respond_async(&request.id, response.clone())
                .await
                .unwrap();
            assert!(owner.respond_async(&request.id, response).await.is_err());
            let value = task.await.unwrap().unwrap();
            assert_eq!(audit.events().len(), 2);
            if question {
                let selected = if affirmative { json!(["A"]) } else { json!([]) };
                assert_eq!(
                    value,
                    json!({"answers":[{"id":"target", "selected": selected}]})
                );
            } else {
                assert_eq!(value["action"], if affirmative { "yes" } else { "no" });
                assert_eq!(value["content"], "Approve the plan?");
            }
            let events = plane.store.read_events(None, 128).unwrap().events;
            assert!(events.iter().any(|event| matches!(&event.event, RuntimeEvent::WorkflowBranchSelected { successor, .. } if successor == if affirmative { "yes" } else { "no" })));
            assert!(!events.iter().any(|event| matches!(
                event.event,
                RuntimeEvent::ModelRequestStarted { .. }
                    | RuntimeEvent::AssistantMessageCommitted { .. }
                    | RuntimeEvent::ToolMessageCommitted { .. }
            )));
        }
    }
}
#[tokio::test]
async fn human_wait_uses_outer_manual_deadline_and_never_synthesizes_business_response() {
    for question in [false, true] {
        let plane = workflow_test_plane(1);
        let (owner, audit, mut published) = owner(&plane);
        let mut context = human_context(&plane, owner.clone());
        let clock = Arc::new(crate::runtime::ManualMonotonicClock::new());
        Arc::make_mut(&mut context.native).clock = clock.clone();
        let (_, cancellation) = workflow_cancellation();
        let task = tokio::spawn(run_outer(
            workflow_runtime(&plane),
            human_program(question),
            context,
            cancellation,
        ));
        let request = published.recv().await.unwrap();
        clock.advance(100);
        let (result, _) = task.await.unwrap();
        assert_eq!(result.status, ToolExecutionStatus::TimedOut);
        assert_eq!(owner.pending_count(), 0);
        assert!(matches!(
            audit.events().last(),
            Some(RuntimeEvent::InteractionSettled {
                settlement: crate::events::interaction::InteractionSettlement::DeadlineExpired { .. },
                ..
            })
        ));
        assert!(
            owner
                .respond_async(&request.id, answer(&request, true))
                .await
                .is_err()
        );
        assert!(!plane.store.read_events(None, 128).unwrap().events.iter().any(|event| matches!(&event.event, RuntimeEvent::WorkflowNodeStarted { instance } if !matches!(instance.node.as_str(), "workflow_start" | "human"))));
    }
}
#[tokio::test]
async fn review_wrong_instance_subject_and_kind_leave_original_pending_detach_resync_is_live_only()
{
    let plane = workflow_test_plane(1);
    let (owner, audit, mut published) = owner(&plane);
    let context = human_context(&plane, owner.clone());
    let (_, cancellation) = workflow_cancellation();
    let runtime = workflow_runtime(&plane);
    let task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                human_program(false),
                ToolCallId::new("outer"),
                context,
                json!({"passed":false}),
                cancellation,
            )
            .await
    });
    let request = published.recv().await.unwrap();
    for field in 0..5 {
        let InteractionResponse::Review { mut response } = answer(&request, true) else {
            unreachable!()
        };
        match field {
            0 => response.instance.visit += 1,
            1 => response.instance.block.run.invocation += 1,
            2 => response.instance.block.invocations.push(1),
            3 => response.instance.node = "other".into(),
            _ => response.subject_digest = "0".repeat(64),
        }
        assert!(
            owner
                .respond_async(&request.id, InteractionResponse::Review { response })
                .await
                .is_err()
        );
    }
    assert!(
        owner
            .respond_async(
                &request.id,
                InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Declined
                }
            )
            .await
            .is_err()
    );
    owner.set_provider_available(false);
    assert_eq!(owner.pending_snapshot(), vec![request.clone()]);
    owner.set_provider_available(true);
    assert_eq!(audit.events().len(), 1);
    owner
        .respond_async(&request.id, answer(&request, true))
        .await
        .unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn review_provider_absence_audit_failures_and_cancel_before_response_are_not_rejection() {
    for mode in 0..4 {
        let plane = workflow_test_plane(1);
        let (owner, audit, mut published) = owner(&plane);
        if mode == 0 {
            owner.set_provider_available(false);
        }
        if mode == 1 {
            audit.fail_next_requested();
        }
        let context = human_context(&plane, owner.clone());
        let (trigger, cancellation) = workflow_cancellation();
        let runtime = workflow_runtime(&plane);
        let task = tokio::spawn(async move {
            runtime
                .run_test_foreground(
                    human_program(false),
                    ToolCallId::new("outer"),
                    context,
                    json!({"passed":false}),
                    cancellation,
                )
                .await
        });
        if mode >= 2 {
            let request = published.recv().await.unwrap();
            if mode == 2 {
                audit.fail_next_settled();
            } else {
                trigger.cancel();
            }
            assert!(
                owner
                    .respond_async(&request.id, answer(&request, true))
                    .await
                    .is_err()
            );
        }
        assert!(task.await.unwrap().is_err());
        assert_eq!(owner.pending_count(), 0);
        assert!(!audit.events().iter().any(|event| matches!(
            event,
            RuntimeEvent::InteractionSettled {
                settlement: crate::events::interaction::InteractionSettlement::Reviewed { .. },
                ..
            }
        )));
        assert!(!plane.store.read_events(None, 128).unwrap().events.iter().any(|event| matches!(&event.event, RuntimeEvent::WorkflowNodeStarted { instance } if !matches!(instance.node.as_str(), "workflow_start" | "human"))));
    }
}

#[tokio::test]
async fn simultaneous_workflow_review_and_questionnaire_settle_only_their_original_identity() {
    let plane = workflow_test_plane(1);
    let (owner, audit, mut published) = owner(&plane);
    let context = human_context(&plane, owner.clone());
    let runtime = Arc::new(workflow_runtime(&plane));
    let mut tasks = Vec::new();
    for question in [false, true] {
        let context = context.clone();
        let runtime = runtime.clone();
        let (_, cancellation) = workflow_cancellation();
        tasks.push(tokio::spawn(async move {
            runtime
                .run_test_foreground(
                    human_program(question),
                    ToolCallId::new("outer"),
                    context,
                    json!({"passed":false}),
                    cancellation,
                )
                .await
        }));
    }
    let first = published.recv().await.unwrap();
    let second = published.recv().await.unwrap();
    assert_ne!(first.interaction_ref(), second.interaction_ref());
    assert_eq!(owner.pending_count(), 2);
    owner
        .respond_async(&second.id, answer(&second, true))
        .await
        .unwrap();
    assert_eq!(owner.pending_snapshot(), vec![first.clone()]);
    assert!(
        owner
            .respond_async(&first.id, answer(&second, true))
            .await
            .is_err()
    );
    owner
        .respond_async(&first.id, answer(&first, true))
        .await
        .unwrap();
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    assert_eq!(audit.events().len(), 4);
}

/// As Dify's Human Input, an unanswered question leaves through `timeout`,
/// and the late answer is refused.
#[tokio::test]
async fn unanswered_review_takes_its_timeout_exit() {
    let plane = workflow_test_plane(1);
    let (owner, audit, mut published) = owner(&plane);
    let context = human_context(&plane, owner.clone());
    let runtime = workflow_runtime(&plane);
    let (_, cancellation) = workflow_cancellation();
    let mut definition = human_definition(false);
    definition.block.nodes.insert(
        "human".into(),
        serde_json::from_value(review_node(0.001)).unwrap(),
    );
    let task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("outer"),
                context,
                json!({"passed":false}),
                cancellation,
            )
            .await
    });
    let request = published.recv().await.unwrap();
    let value = task.await.unwrap().unwrap();
    assert_eq!(value["action"], "timeout");
    assert!(matches!(
        audit.events().last(),
        Some(RuntimeEvent::InteractionSettled {
            settlement: crate::events::interaction::InteractionSettlement::DeadlineExpired { .. },
            ..
        })
    ));
    assert!(
        owner
            .respond_async(&request.id, answer(&request, true))
            .await
            .is_err()
    );
    let events = plane.store.read_events(None, 128).unwrap().events;
    assert!(events.iter().any(|event| matches!(&event.event, RuntimeEvent::WorkflowBranchSelected { successor, .. } if successor == "no")));
}

#[tokio::test]
async fn human_content_uses_the_questionnaire_unicode_limit_for_fixed_and_dynamic_text() {
    let limit = crate::events::interaction::MAX_QUESTION_TEXT_CHARS;
    for glyph in ["a", "界", "😀"] {
        for count in [limit, limit + 1] {
            let text = glyph.repeat(count);
            let mut fixed = human_definition(false);
            if let WorkflowNodeDefinition::Review { content, .. } =
                fixed.block.nodes.get_mut("human").unwrap()
            {
                *content = vec![WorkflowValue::Literal { value: json!(text) }];
            }
            assert_eq!(
                compile_test(fixed).is_ok(),
                count == limit,
                "fixed {glyph:?} count {count}"
            );
            let mut definition = human_definition(false);
            definition.timeout_seconds = rustx_types::Seconds::from_millis(600_000);
            definition.block.input = schema(json!({"report":{"type":"string"}}), &["report"]);
            if let WorkflowNodeDefinition::Review { content, .. } =
                definition.block.nodes.get_mut("human").unwrap()
            {
                *content = vec![WorkflowValue::Reference {
                    path: vec!["args".into(), "report".into()],
                }];
            }
            let plane = workflow_test_plane(1);
            let (owner, audit, mut published) = owner(&plane);
            let context = human_context(&plane, owner.clone());
            let runtime = workflow_runtime(&plane);
            let (_, cancellation) = workflow_cancellation();
            let program = Arc::new(compile_test(definition).unwrap());
            let mut task = tokio::spawn(async move {
                runtime
                    .run_test_foreground(
                        program,
                        ToolCallId::new("bounded-human"),
                        context,
                        json!({"report":text}),
                        cancellation,
                    )
                    .await
            });
            if count == limit {
                let request = tokio::select! { request=published.recv()=>request.unwrap(), result=&mut task=>panic!("settled before publication: {result:?}") };
                owner
                    .respond_async(&request.id, answer(&request, true))
                    .await
                    .unwrap();
                assert!(task.await.unwrap().is_ok());
                assert_eq!(audit.events().len(), 2);
            } else {
                let error = task.await.unwrap().unwrap_err();
                assert!(error.to_string().contains("4096"), "{error:?}");
                assert!(published.try_recv().is_err());
                assert_eq!(
                    audit.events(),
                    [] as [crate::events::types::RuntimeEvent; 0]
                );
            }
        }
    }
}

#[tokio::test]
async fn iteration_error_modes_never_swallow_interaction_authority_failures() {
    for mode in ["continue_on_error", "remove_abnormal_output"] {
        for parallel in [false, true] {
            let plane = workflow_test_plane(1);
            let (owner, audit, mut published) = owner(&plane);
            audit.fail_next_requested();
            let mut executor = Probe::new(ToolExecutionStatus::Success);
            let release_native = Arc::new(tokio::sync::Notify::new());
            if parallel {
                Arc::get_mut(&mut executor).unwrap().release = Some(release_native.clone());
            }
            let mut native_started = executor.started.subscribe();
            let context = context(
                &plane,
                executor.clone(),
                crate::agent::AttemptLifecycle::default()
                    .with_pre_tool_policy(Arc::new(
                        crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                            ApprovalMode::FullAccess,
                        ),
                    ))
                    .with_native_interaction(owner.clone()),
            );
            let tool = |label: &str| json!({"type":"tool","selector":{"origin":"builtin","name":"check"},"arguments":{"type":"literal","value":{"passed":true,"label":label}},"result":{"type":"text"}});
            let mut nodes = json!({"start":{"type":"start"},"z_human":review_node(3600.0)});
            let mut edges = vec![json!({"from":"start","to":"z_human"})];
            if parallel {
                nodes["a_inflight"] = tool("drain");
                edges.push(json!({"from":"start","to":"a_inflight"}));
            }
            let definition = serde_json::from_value(json!({"description":"Never ignore interaction authority failure","block":{
                "input":schema(json!({"items":{"type":"array","items":{"type":"boolean"}}}), &["items"]),"nodes":{"workflow_start":{"type":"start"},
                    "each":{"type":"iteration","iterator":{"type":"reference","path":["args","items"]},"output":{"type":"reference","path":["each","item"]},"error_handle_mode":mode,
                        "body":{"nodes":nodes,"edges":edges}},"z_effect":tool("effect"),"done":{"type":"return","outputs":[]}},
                "edges":[{"from":"workflow_start","to":"each"},{"from":"each","to":"z_effect"},{"from":"z_effect","to":"done"}]}})).unwrap();
            let program = Arc::new(compile_test(definition).unwrap());
            let runtime = workflow_runtime(&plane);
            let mut observations = runtime.observations.subscribe();
            let (entered, held) = tokio::sync::oneshot::channel();
            let (release, gate) = tokio::sync::oneshot::channel();
            if parallel {
                *runtime.node_frontier.lock().unwrap() = Some(execution::NodeFrontierHook {
                    node: "z_human".into(),
                    entered,
                    release: gate,
                });
            }
            let (_, cancellation) = workflow_cancellation();
            let task = tokio::spawn(async move {
                runtime
                    .run_test_foreground(
                        program,
                        ToolCallId::new("authority"),
                        context,
                        json!({"items":[true]}),
                        cancellation,
                    )
                    .await
            });
            if parallel {
                held.await.unwrap();
                while *native_started.borrow() == 0 {
                    native_started.changed().await.unwrap();
                }
                release.send(()).unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    while !observations.borrow().iter().any(|event| matches!(event,RuntimeEvent::WorkflowNodeSettled {instance,..} if instance.node=="z_human")) { observations.changed().await.unwrap(); }
                }).await.unwrap();
                assert!(
                    !task.is_finished(),
                    "admitted native work still owns settlement"
                );
                release_native.notify_one();
            }
            let error = tokio::time::timeout(std::time::Duration::from_secs(10), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(
                matches!(error, WorkflowRunError::InvocationAuthority(_)),
                "{mode}/{parallel}: {error:?}"
            );
            assert_eq!(
                executor.starts.load(Ordering::SeqCst),
                usize::from(parallel)
            );
            assert_eq!(owner.pending_count(), 0);
            assert_eq!(
                audit.events(),
                [] as [crate::events::types::RuntimeEvent; 0]
            );
            assert!(published.try_recv().is_err());
            assert!(!observations.borrow().iter().any(|event| matches!(event, RuntimeEvent::WorkflowCompleted { .. }) || matches!(event, RuntimeEvent::WorkflowNodeStarted { instance } if instance.node == "z_effect")));
        }
    }
}
