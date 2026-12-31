use super::{AgentExecution, RuntimeEvent, terminal::Terminal};
use crate::agent::cancellation::StartAdjudication;
use crate::durable::hooks::{HookOccurrence, StopBoundary, StopBoundaryState};
use crate::message::types::AssistantContentBlock;
use crate::runtime::hooks::lifecycle::{PhaseIdentity, PhaseInput};
use crate::runtime::identity::{MessageId, TurnId};
use rustx_types::hooks::HookPhase;

impl AgentExecution<'_> {
    pub(super) async fn plan_stop(
        &self,
        message: &MessageId,
        content: &[AssistantContentBlock],
    ) -> Option<HookOccurrence> {
        let hooks = self.tool_runtime.hooks.as_ref()?;
        let policy = hooks.policy();
        if self.workflow_output.is_some()
            || self.stop_boundary.is_some()
            || !policy
                .hooks
                .iter()
                .any(|rule| rule.phase == HookPhase::Stop)
        {
            return None;
        }
        if self
            .tool_runtime
            .mailbox()
            .select_steering_batch()
            .ok()?
            .is_some_and(|batch| {
                batch
                    .items()
                    .iter()
                    .any(|item| item.message().source == crate::message::UserSource::Human)
            })
        {
            return None;
        }
        let identity = PhaseIdentity {
            ledger_anchor: Some(message),
            phase: HookPhase::Stop,
            conversation: &self.request.conversation_id,
            attempt: Some(&self.request.attempt_id),
            turn: Some(TurnId::new(self.turn.to_string())),
            key: format!("{message}:stop"),
        };
        let (assistant, truncated) = super::observers::assistant_prefix(content);
        hooks
            .freeze(
                &policy,
                identity,
                &[PhaseInput {
                    builtin_name: None,
                    call_id: None,
                    tool_id: None,
                    event: serde_json::json!({"assistant":assistant,"assistant_truncated":truncated,"assistant_message_id":message}),
                }],
            )
            .await
    }

    pub(super) async fn run_stop_boundary(
        &mut self,
        boundary: StopBoundary,
        recover: bool,
    ) -> Option<Terminal> {
        if matches!(boundary.state, StopBoundaryState::ContinuationQueued { .. }) {
            self.stop_boundary = Some(boundary);
            return None;
        }
        let store = self.store.clone();
        let plan = match store.read_hook_occurrence(&boundary.key) {
            Ok(Some(plan)) => plan,
            other => {
                return Some(
                    self.durable_failure_terminal("missing Stop occurrence", &format!("{other:?}")),
                );
            }
        };
        let owner = uuid::Uuid::new_v4().to_string();
        if recover && let Err(error) = store.recover_hook_owner(&plan.key, &owner) {
            return Some(self.durable_failure_terminal("recover Stop claim", &error));
        }
        let Some(hooks) = &self.tool_runtime.hooks else {
            return Some(
                self.durable_failure_terminal("resume Stop", &"missing root hook runtime"),
            );
        };
        let decision = match hooks
            .chain_owned(
                &*store,
                &plan,
                None,
                std::time::Instant::now(),
                self.cancellation.signal(),
                &owner,
            )
            .await
        {
            Ok(result) => result,
            Err(error) => return Some(self.durable_failure_terminal("settle Stop hooks", &error)),
        };
        if decision.continuation.is_none() {
            let Some(id) = plan
                .rules
                .first()
                .and_then(|rule| rule.ledger_anchor.as_ref())
            else {
                return Some(
                    self.durable_failure_terminal("recover Stop answer", &"missing Assistant ID"),
                );
            };
            self.after_run = match self.plan_after_run(id, None, &boundary.finish_reason).await {
                Ok(plan) => plan,
                Err(error) => return Some(self.durable_failure_terminal("plan AfterRun", &error)),
            };
        }
        let mailbox = self.tool_runtime.mailbox();
        let mut steering = mailbox.steering.lock().expect("Stop steering arbitration");
        if self.cancellation.is_cancelled() {
            return Some(self.cancelled_terminal());
        }
        match self.drain_stop_steering() {
            Ok(true) => {
                self.stop_boundary = None;
                return None;
            }
            Err(terminal) => return Some(terminal),
            Ok(false) => {}
        }
        let finish_reason = boundary.finish_reason.clone();
        let terminal = self.event_envelope(RuntimeEvent::AttemptCompleted {
            attempt_id: boundary.attempt_id.clone(),
            finish_reason: finish_reason.clone(),
        });
        let winner = self.cancellation.arbitrate_model_turn_start(|| {
            if let Some(reason) = decision.continuation {
                store
                    .queue_hook_continuation(&boundary, &decision.gates, &reason)
                    .map(|queued| (Some(queued), None))
            } else {
                store
                    .complete_after_stop(terminal, self.after_run.as_ref())
                    .map(|event| (None, Some(event)))
            }
        });
        match winner {
            Ok(StartAdjudication::CancelledBeforeStart) => Some(self.cancelled_terminal()),
            Ok(StartAdjudication::Started((Some(queued), None))) => {
                self.stop_boundary = Some(queued);
                None
            }
            Ok(StartAdjudication::Started((None, Some(event)))) => {
                steering.open = false;
                self.precommitted_terminal = Some(event.event.clone());
                self.terminal_emitted = true;
                self.record_persisted_event(event);
                Some(Terminal::Completed { finish_reason })
            }
            Ok(StartAdjudication::Started(_)) => unreachable!("one native Stop winner"),
            Err(error) => Some(self.durable_failure_terminal("commit Stop winner", &error)),
        }
    }

    pub(super) fn drain_stop_steering(&mut self) -> Result<bool, Terminal> {
        let selected = self
            .tool_runtime
            .mailbox()
            .select_steering_batch()
            .map_err(|error| self.durable_failure_terminal("select Stop steering", &error))?;
        if selected.is_none_or(|batch| {
            !batch
                .items()
                .iter()
                .any(|item| item.message().source == crate::message::UserSource::Human)
        }) {
            return Ok(false);
        }
        let cancellation = self.cancellation;
        match cancellation.arbitrate_model_turn_start(|| self.drain_steering())? {
            StartAdjudication::CancelledBeforeStart => Err(self.cancelled_terminal()),
            StartAdjudication::Started(adopted) => Ok(adopted),
        }
    }

    pub(super) fn queued_stop(&self) -> bool {
        self.stop_boundary
            .as_ref()
            .is_some_and(|b| matches!(b.state, StopBoundaryState::ContinuationQueued { .. }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::cancellation::AgentCancellation;
    use crate::agent::execution::test_fixtures::*;
    use crate::durable::CanonicalStore;
    use crate::durable::{ConversationStore, JournalStore, SqliteConversationStore};
    use crate::runtime::types::CancellationReason;
    use crate::scripted_suites::common::{capability_lease, tool_runtime_with_store_and_execution};
    use std::sync::Arc;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Winner {
        Continuation,
        Cancel,
        Human,
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hook_stop_queued_decision_obeys_model_start_arbitration() {
        for winner in [Winner::Continuation, Winner::Cancel, Winner::Human] {
            check_stop_winner(winner).await;
        }
    }

    async fn check_stop_winner(winner: Winner) {
        let scripts = vec![
            workflow_output_turn(&[], Some("first")),
            workflow_output_turn(&[], Some("second")),
        ];
        let adapter = Arc::new(ScriptedAdapter::new(scripts));
        let request = request(&adapter);
        let store =
            Arc::new(SqliteConversationStore::in_memory(request.conversation_id.clone()).unwrap());
        let fixture = tool_runtime_with_store_and_execution(
            request.conversation_id.as_str(),
            Some(store.clone()),
        );
        let mut tools = (*fixture).clone();
        let config = crate::local_runtime::authoring::RuntimeLayer {
            hooks:Some(serde_json::from_value(serde_json::json!([{
            "id":"one-more","phase":"stop","deadline_seconds":5,"handler":{"type":"command","argv":["/bin/sh","-c",r#"cat >/dev/null && printf '%s' '{"version":1,"result":{"decision":"continue_once","reason":"check the answer"}}'"#]}
        }, {
            "id":"lookup","phase":"before_model_request","deadline_seconds":10,
            "handler":{"type":"command","argv":["/bin/sh","-c",r#"cat >/dev/null && echo '{"version":1,"result":{"decision":"observe","additional_context":"provisional"}}'"#]}
        }, {
            "id":"memory","phase":"after_run","deadline_seconds":10,
            "handler":{"type":"command","argv":["/bin/sh","-c",r#"cat >>final.json && echo '{"version":1,"result":{"decision":"observe"}}'"#]}
        }])).unwrap()),
            ..Default::default()
        };
        tools.hooks = Some(Arc::new(
            crate::runtime::hooks::lifecycle::LifecycleHooks::new(
                Arc::new(config.resolve().unwrap()),
                crate::credentials::CredentialSnapshot::default(),
                tools.workspace().execution_scope().cloned(),
                tools.workspace().root().into(),
            ),
        ));
        let lease = capability_lease(crate::tools::executor::ToolRegistry::new(), &tools)
            .await
            .into_lease();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let mut execution = AgentExecution::new(
            request,
            lease,
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime(&adapter),
            &tools,
            crate::agent::AttemptLifecycle::inert(),
        )
        .unwrap();
        let (pause, control, _) = super::super::test_sync::StartBoundaryPause::install(true, false);
        execution.install_start_boundary_pause(pause);
        let mut control = control.unwrap();
        let signal = cancellation.clone();
        let mailbox = tools.mailbox();
        let worker = async move {
            control.await_park(1).await;
            control.release();
            control.await_park(2).await;
            match winner {
                Winner::Continuation => {}
                Winner::Cancel => signal.cancel(),
                Winner::Human => {
                    let message = crate::scripted_suites::support::fake::inbound_message(
                        "steer",
                        "take the other path",
                        crate::message::UserSource::Human,
                    );
                    mailbox.enqueue(message).unwrap();
                }
            }
            control.release();
            if winner == Winner::Human {
                control.await_park(3).await;
                control.release();
            }
        };
        let task = tokio::spawn(worker);
        let result = execution.run().await;
        task.await.unwrap();
        assert!(
            result.durable_failure.is_none(),
            "{:?}",
            result.durable_failure
        );
        assert_eq!(
            adapter.request_count(),
            if winner == Winner::Cancel { 1 } else { 2 }
        );
        assert_eq!(store.conversation_id(), tools.conversation_id());
        assert_stop_journal(&store, winner);
        assert_observed_answer(&tools.workspace().root().join("final.json"), winner);
    }

    fn assert_observed_answer(path: &std::path::Path, winner: Winner) {
        if winner == Winner::Cancel {
            assert!(!path.exists());
        } else {
            let answer: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(answer["assistant"], "second");
            assert_eq!(
                answer["user"],
                if winner == Winner::Human {
                    "take the other path"
                } else {
                    ""
                }
            );
        }
    }

    fn assert_stop_journal(store: &SqliteConversationStore, winner: Winner) {
        let events = store.read_events(None, 128).unwrap();
        assert_eq!(
            events
                .events
                .iter()
                .filter(|event| matches!(event.event, RuntimeEvent::AttemptStarted { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .events
                .iter()
                .filter(|event| matches!(
                    event.event,
                    RuntimeEvent::AttemptCompleted { .. } | RuntimeEvent::AttemptCancelled { .. }
                ))
                .count(),
            1
        );
        assert_eq!(store.load_canonical().unwrap().iter().filter(|msg|matches!(msg,crate::message::types::MessageBlock::User(u) if u.kind==crate::message::types::InboundKind::Context(crate::message::types::ContextKind::HookContinuation))).count(),usize::from(winner == Winner::Continuation));
        let disposition = match winner {
            Winner::Continuation => rustx_types::hooks::HookDisposition::Applied,
            Winner::Cancel => rustx_types::hooks::HookDisposition::DisplacedByCancellation,
            Winner::Human => rustx_types::hooks::HookDisposition::DisplacedBySteering,
        };
        assert_eq!(events.events.iter().filter(|e|matches!(&e.event,RuntimeEvent::HookRunSettled{run,disposition:recorded,..} if run.phase == HookPhase::Stop && *recorded==disposition)).count(),1);
        if winner == Winner::Cancel {
            assert!(events.events.iter().any(|event| matches!(&event.event,
                RuntimeEvent::HookRunSettled { run, disposition: rustx_types::hooks::HookDisposition::DisplacedByCancellation, .. } if run.phase == HookPhase::BeforeModelRequest)));
            assert!(!events.events.iter().any(|event| matches!(&event.event, RuntimeEvent::HookRunStarted { run, .. } if run.phase == HookPhase::AfterRun)));
        }
    }
}
