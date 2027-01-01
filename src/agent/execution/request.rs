//! Preparation of one actual model request: Context Assembly admission,
//! pre-step policy, media freezing, staging, fit validation,
//! and the frozen Request Snapshot and provider-neutral request. Nothing in
//! this module commits; the prepared turn becomes durable only through the
//! start arbitration in the sibling `start` module.

use super::AgentExecution;
use super::compaction::{CompactionInput, CompactionNeed};
use super::start::RequestObservationIdentity;
use super::terminal::Terminal;
use crate::agent::lifecycle::{PreStepBatch, PreStepDecision};
use crate::context::projection::ContextProjection;
use crate::runtime::identity::{MessageId, ToolId, TurnId};
use rustx_events::types::AttemptFailure;
use rustx_host::tokens::ObservedAnchor;
#[cfg(test)]
use rustx_model::agent::execution::attribution;
use rustx_model::context::error::{ContextError, ContextErrorKind};
use rustx_model::input::ModelInputMessage;
use rustx_model::types::ModelRequest;
use rustx_session::working_set::PreparedCanonicalBatch;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::runtime::types::RuntimeError;
use rustx_transcript::tools::types::ModelToolDefinition;
use std::sync::Arc;
use {
    crate::context::{AcceptedContext, ContributorInputSnapshot, render_effective_system_prompt},
    rustx_model::context::contribution::{ContributionOpportunities, FreshInboundOpportunity},
};
use {crate::model::snapshot::RequestSnapshot, rustx_model::snapshot::RequestIdentity};

pub(super) struct PreparedModelTurn {
    #[cfg(feature = "issue-387-profile")]
    pub(super) adapter_input_profile: rustx_model::adapter::profile::InputLayout,
    pub(super) context: PreparedCanonicalBatch,
    pub(super) snapshot: RequestSnapshot,
    pub(super) request: rustx_host::adapter::validation::PreparedModelRequest,
    pub(super) anchor: ObservedAnchor,
    pub(super) request_identity: Arc<RequestObservationIdentity>,
    pub(super) estimated_input: u64,
}

#[derive(Clone)]
pub(super) struct FrozenLogicalInput {
    #[cfg(feature = "issue-387-profile")]
    pub(super) adapter_input_profile: rustx_model::adapter::profile::InputLayout,
    pub(super) snapshot: RequestSnapshot,
    pub(super) request: rustx_host::adapter::validation::PreparedModelRequest,
    pub(super) anchor: ObservedAnchor,
    pub(super) request_identity: Arc<RequestObservationIdentity>,
    pub(super) estimated_input: u64,
}

pub(super) struct TurnInput {
    history: rustx_session::projection::HistoricalModelInput,
    revision: rustx_session::working_set::SurfaceRevision,
    messages: rustx_model::selected_input::SelectedModelInput,
    manifest: rustx_model::selected_input::SelectedInputManifest,
}

pub(super) struct StagedModelTurn {
    #[cfg(feature = "issue-387-profile")]
    adapter_input_profile: rustx_model::adapter::profile::InputLayout,
    projection: ContextProjection,
    identity: RequestIdentity,
    request_id: crate::runtime::identity::RequestId,
    history_cut: rustx_model::context::resources::RequestHistoryCut,
    tool_associations: crate::model::occurrence::FrozenToolAssociations,
    request: ModelRequest,
    input_manifest: rustx_model::selected_input::SelectedInputManifest,
    retire_continuation: bool,
    estimated_input: u64,
}

impl AgentExecution<'_> {
    /// Prepares the next model turn without committing anything (Issue #12,
    /// M9b).
    ///
    /// This is the fallible preparation half of every primary model request:
    /// the current Surface flows through Context Assembly and the context
    /// engine into a staged projection, and the staged view is compiled into
    /// the frozen Request Snapshot and the exact provider-neutral request.
    /// The pending fresh inbound turn (when one exists) is sampled into one
    /// native context fact for the admitted primary step, together with the
    /// deferred post-tool proposals staged by the previous structurally
    /// settled tool batch. That accepted generation is reused throughout
    /// transient replay, proactive compaction, and overflow retry.
    ///
    /// The exact structure is:
    ///
    /// ```text
    /// Context Assembly (native + extension + deferred post-tool)
    ///     ↓ final immutable AcceptedContext
    /// PreStepPolicy → Enter | Reject(reason)
    ///     ↓
    /// stage request-scoped context (validate only — nothing commits)
    ///     ↓
    /// staged Effective System Prompt → staged projection
    ///     ↓ (reservation-aware compaction when the staged input overflows)
    /// PreparedModelTurn: validated context commits + RequestSnapshot + request
    /// ```
    ///
    /// A rejection, a policy failure, or a preparation failure leaves no
    /// canonical context, no Surface advancement, no frozen snapshot, and no
    /// provider request. Nothing request-scoped commits here: the one
    /// cancellation-vs-start arbitration in [`AgentExecution::start_model_turn`]
    /// decides whether this prepared turn ever starts. A recovery request
    /// never re-enters this block: it reuses the already-admitted context
    /// generation, so the policy is evaluated exactly once per primary step.
    ///
    /// The generic cancellation check at the top is a cheap fast path that
    /// avoids wasted preparation work; it is **not** the cancellation
    /// arbitration (a cancellation that lands after it is decided by the
    /// start gate, exactly like one landing during assembly).
    #[allow(clippy::too_many_lines)]
    pub(super) async fn prepare_model_turn(
        &mut self,
        request_ordinal: u32,
    ) -> Result<PreparedModelTurn, Terminal> {
        #[cfg(test)]
        let _profile = attribution::Timer::new(attribution::Phase::Prepare);
        if let Some(message) = self.durable_failure.clone() {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            });
        }
        if self.cancellation.is_cancelled() {
            return Err(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        if self.logical_step.accepted_context.is_some() {
            return Err(Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::Internal,
                "a primary model turn is prepared exactly once per turn",
            )));
        }
        self.logical_step.deferred_compaction = None;
        let mut input = self
            .contributor_input_snapshot()
            .map_err(|error| Self::context_failure_terminal(&error))?;
        let replacement = crate::runtime::permission::PermissionTaskEvidence::select(
            &input.claimed_inbound,
            self.permission_task.is_some(),
            |id| {
                if self.staged_inbound.is_some() {
                    self.store.verified_pending_fleet(id)
                } else {
                    self.store.verified_fleet(id)
                }
            },
        )
        .map_err(|error| self.durable_failure_terminal("verify Fleet task", &error))?;
        if let Some(crate::runtime::permission::PermissionTaskEvidence::CanonicalInput { message }) =
            &replacement
            && message.source == rustx_transcript::message::types::UserSource::Human
        {
            let message_id = &message.id;
            let attempt_id = &self.request.attempt_id;
            *self
                .schedule_authorization
                .get_mut()
                .expect("Schedule authorization") =
                Some(crate::scheduler::control::ScheduleHumanGrant {
                    message_id: message_id.clone(),
                    original_attempt_id: attempt_id.clone(),
                });
            *self
                .goal_human_grant
                .get_mut()
                .expect("Goal authorization mutex poisoned") = Some(crate::goal::GoalHumanGrant {
                message_id: message_id.clone(),
                attempt_id: attempt_id.clone(),
                created: false,
            });
        }
        if let Some(task) = replacement {
            self.permission_task = Some(Arc::new(task));
        }
        let mut native = self.context_runtime.native_system.clone();
        let previous = if self.logical_step.report_only() {
            None
        } else {
            self.store
                .tool_presentation()
                .map_err(|error| {
                    Self::context_failure_terminal(&ContextError::new(
                        ContextErrorKind::Internal,
                        error.to_string(),
                    ))
                })?
                .filter(|prior| prior.declarations.mode == native.tool_mode)
        };
        self.capability.refresh_code_directory();
        let mut tools = self.admitted_tools();
        let mut withdrawn = std::collections::BTreeSet::new();
        if let Some(previous) = &previous {
            let mut admitted: std::collections::HashMap<_, _> = tools
                .into_iter()
                .map(|tool| (tool.name.clone(), tool))
                .collect();
            tools = previous
                .declarations
                .tools
                .iter()
                .map(|old| {
                    admitted.remove(&old.name).unwrap_or_else(|| {
                        withdrawn.insert(old.name.clone());
                        old.clone()
                    })
                })
                .collect();
            if let Some(output) =
                admitted.remove(rustx_transcript::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME)
            {
                tools.push(output);
            }
            if native.tool_mode == rustx_declarations::capabilities::selection::CodeMode::Direct {
                input.pending_direct = admitted.into_keys().collect();
                input.pending_direct.sort();
            }
        }
        let mut current = self.code_directory(&tools);
        current.withdrawn = withdrawn;
        current.pending.extend(input.pending_direct.iter().cloned());
        let state =
            previous
                .and_then(|p| p.directory)
                .unwrap_or_else(|| rustx_session::CodeModeState {
                    initial: current.clone(),
                    communicated: current.clone(),
                });
        input.code_mode = Some((state.communicated.clone(), current));
        native.skill_guidance = state.initial.skill_guidance();
        native.code_mode = Some(state.initial.clone());
        let code_mode = Some(state);
        native.permission_reminder = self.permission_reminder.pending_text();
        let mut accepted = self
            .context_runtime
            .assembly
            .assemble(&input, &native, &self.deferred_context)
            .await
            .map_err(|error| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::Internal,
                    error.to_string(),
                ))
            })?;
        accepted.tools = tools;
        accepted.code_mode = code_mode;
        let policy = self.lifecycle.pre_step_policy();
        let decision = {
            let batch = PreStepBatch {
                attempt_id: &self.request.attempt_id,
                conversation_id: &self.request.conversation_id,
                turn: self.turn,
                surface_revision: self.preparation_surface_revision(),
                context: &accepted,
            };
            policy.evaluate(&batch).await
        };
        match decision {
            Ok(PreStepDecision::Enter) => {}
            Ok(PreStepDecision::Reject { reason }) => {
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::PreStepRejected { reason },
                    },
                });
            }
            Err(error) => {
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::PreStepPolicyFailed {
                            message: error.message,
                        },
                    },
                });
            }
        }
        let mut staged_context = self.stage_context(accepted)?;
        self.logical_step.context_ids = staged_context.iter().map(|m| m.id().clone()).collect();
        let mut selected = self.select_turn_input(&staged_context)?;
        self.context_runtime
            .engine
            .prepare_media(
                &selected.history.messages,
                &selected.messages,
                &self.cancellation.signal(),
            )
            .await
            .map_err(|e| {
                if e.kind == ContextErrorKind::Cancelled {
                    self.cancelled_terminal()
                } else {
                    Self::context_failure_terminal(&e)
                }
            })?;
        if self.context_runtime.engine.media_requires_compaction() {
            let sections = &self
                .logical_step
                .accepted_context
                .as_ref()
                .expect("staged context")
                .system_sections;
            let request =
                self.model_request(render_effective_system_prompt(sections), selected.messages);
            let must_cover = self.continuation_owner.clone();
            let fresh = self.pending_fresh_inbound.clone();
            self.perform_bounded_compaction(
                must_cover.as_ref(),
                fresh.as_ref(),
                &CompactionInput {
                    request: &request,
                    estimated_input: u64::MAX,
                },
                None,
                None,
                CompactionNeed::Mandatory,
            )
            .await?;
            staged_context = self.pending_context()?;
            selected = self.select_turn_input(&staged_context)?;
        }
        let budgets = self.compaction_budgets();
        let hard_input_limit = self
            .context_runtime
            .engine
            .admissible_input_limit(budgets.primary_output_budget)
            .map_err(|error| Self::context_failure_terminal(&error))?;
        // Keep a ready summary with its owner until the primary request can
        // use it. Failed staging needs no transfer or compensating settlement.
        let mut staged = self.stage_model_turn(request_ordinal, selected).await?;
        let ready = self
            .asynchronous
            .as_ref()
            .and_then(|owner| owner.take_ready());
        if let Some(delivery) = ready {
            let installed = self.consume_background_compaction(
                delivery,
                &CompactionInput {
                    request: &staged.request,
                    estimated_input: staged.estimated_input,
                },
                None,
                staged.estimated_input > hard_input_limit
                    || staged.projection.estimated_input.input_tokens > hard_input_limit,
            )?;
            if installed {
                staged_context = self.pending_context()?;
                staged = self
                    .stage_model_turn(request_ordinal, self.select_turn_input(&staged_context)?)
                    .await?;
            }
        }
        let mut mandatory = staged.estimated_input > hard_input_limit
            || staged.projection.estimated_input.input_tokens > hard_input_limit;
        if mandatory {
            let joined = self
                .wait_for_background_compaction(
                    &CompactionInput {
                        request: &staged.request,
                        estimated_input: staged.estimated_input,
                    },
                    None,
                )
                .await?;
            if joined {
                staged_context = self.pending_context()?;
                staged = self
                    .stage_model_turn(request_ordinal, self.select_turn_input(&staged_context)?)
                    .await?;
                mandatory = staged.estimated_input > hard_input_limit
                    || staged.projection.estimated_input.input_tokens > hard_input_limit;
            }
        }
        let projection_pressure = match self
            .context_runtime
            .engine
            .should_compact(&staged.projection, budgets.primary_output_budget)
        {
            Ok(value) => value,
            Err(error) => return Err(Self::context_failure_terminal(&error)),
        };
        let proactive_limit = self
            .context_runtime
            .engine
            .proactive_input_limit(budgets.primary_output_budget)
            .map_err(|error| Self::context_failure_terminal(&error))?;
        let should_compact = projection_pressure || staged.estimated_input >= proactive_limit;
        if mandatory || (should_compact && self.compaction_control.optional_allowed()) {
            let must_cover = self.continuation_owner.clone();
            let fresh = self.pending_fresh_inbound.clone();
            let compaction_input = CompactionInput {
                request: &staged.request,
                estimated_input: staged.estimated_input,
            };
            if !mandatory && self.start_background_compaction().await? {
            } else {
                self.perform_bounded_compaction(
                    must_cover.as_ref(),
                    fresh.as_ref(),
                    &compaction_input,
                    None,
                    None,
                    if mandatory {
                        CompactionNeed::Mandatory
                    } else {
                        CompactionNeed::Optional
                    },
                )
                .await?;
                staged_context = self.pending_context()?;
                staged = self
                    .stage_model_turn(request_ordinal, self.select_turn_input(&staged_context)?)
                    .await?;
            }
        }
        if staged.estimated_input > hard_input_limit {
            let message = if staged.projection.estimated_input.input_tokens <= hard_input_limit {
                "the staged model turn exceeds the admissible input limit"
            } else {
                "the staged model turn still exceeds the admissible input limit after compaction"
            };
            return Err(Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::CannotFit,
                message,
            )));
        }
        if staged.projection.estimated_input.input_tokens > hard_input_limit {
            return Err(Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::CannotFit,
                "the admitted model input still exceeds the hard limit after compaction",
            )));
        }
        self.finalize_model_turn(staged_context, staged)
    }

    pub(super) fn select_turn_input(
        &self,
        staged_context: &[MessageBlock],
    ) -> Result<TurnInput, Terminal> {
        let history = self.preparation_history().map_err(|error| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::MalformedHistory,
                error.to_string(),
            ))
        })?;
        let (messages, manifest) = rustx_model::selected_input::assemble_selected_model_input(
            &self.request.conversation_id,
            &history.messages,
            &history.input_manifest,
            staged_context,
            None,
            None,
        )
        .map_err(|e| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::MalformedHistory,
                e,
            ))
        })?;
        let revision = staged_context
            .iter()
            .fold(self.preparation_surface_revision(), |revision, _| {
                revision.next()
            });
        Ok(TurnInput {
            history,
            revision,
            messages,
            manifest,
        })
    }

    fn project_selected_input(&self, selected: &TurnInput) -> ContextProjection {
        #[cfg(test)]
        let _profile = attribution::Timer::new(attribution::Phase::ContextProjection);
        let context = self
            .logical_step
            .accepted_context
            .as_ref()
            .expect("staged context");
        self.context_runtime.engine.build_projection_input(
            selected.revision,
            selected.manifest.messages(),
            &context.tools,
            self.reusable_observation(),
            &render_effective_system_prompt(&context.system_sections),
        )
    }

    pub(super) async fn stage_model_turn(
        &mut self,
        retry_number: u32,
        selected: TurnInput,
    ) -> Result<StagedModelTurn, Terminal> {
        self.logical_step.recall_pointers = self.recall_pointers(&selected.history).await;
        let projection = self.project_selected_input(&selected);
        let TurnInput {
            history,
            messages: mut request_messages,
            manifest: mut input_manifest,
            ..
        } = selected;
        if let Some(feedback) = self.runtime_feedback() {
            input_manifest = input_manifest.append(
                &self.request.conversation_id,
                &ModelInputMessage::RequestOnly(feedback),
            );
            request_messages = input_manifest.messages_with_preparation(&request_messages);
        }
        let (images, changed) = self
            .context_runtime
            .engine
            .materialize_selected_media(&mut request_messages, &input_manifest)
            .map_err(|error| Self::context_failure_terminal(&error))?;
        for index in changed {
            input_manifest = input_manifest.replace(
                &self.request.conversation_id,
                index,
                &request_messages[index],
            );
        }
        let mut request =
            self.model_request(projection.effective_system_prompt.clone(), request_messages);
        request.images = images;
        let compatibility_failure = |message: String| Terminal::Failed {
            failure: AttemptFailure::Runtime {
                error: RuntimeError::Unsupported {
                    message: format!("native model input compatibility: {message}"),
                },
            },
        };
        let retire_continuation = request
            .reconcile_continuation()
            .map_err(compatibility_failure)?;
        let identity = RequestIdentity {
            attempt_id: self.request.attempt_id.clone(),
            turn: TurnId::new(self.turn.to_string()),
            retry_number,
        };
        let request_id = identity.request_id();
        let inserted_at = request
            .messages
            .has_request_only()
            .then(|| {
                request
                    .messages
                    .iter()
                    .position(|message| matches!(message, ModelInputMessage::RequestOnly(_)))
            })
            .flatten();
        let tool_associations = crate::model::occurrence::freeze_associations(
            &history,
            &request_id,
            &request,
            inserted_at,
        )
        .map_err(|error| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::MalformedHistory,
                error,
            ))
        })?;
        let estimated_input = self
            .context_runtime
            .engine
            .estimate_frozen_request(&request);
        Ok(StagedModelTurn {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: rustx_model::adapter::profile::InputLayout {
                selected_history_count: history.messages.len(),
                request_only_at: inserted_at,
            },
            projection,
            identity,
            request_id,
            history_cut: history.cut,
            tool_associations,
            request,
            input_manifest,
            retire_continuation,
            estimated_input,
        })
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn finalize_model_turn(
        &mut self,
        staged_context: Vec<MessageBlock>,
        staged: StagedModelTurn,
    ) -> Result<PreparedModelTurn, Terminal> {
        let hard_limit = self
            .context_runtime
            .engine
            .admissible_input_limit(self.compaction_budgets().primary_output_budget)
            .map_err(|error| Self::context_failure_terminal(&error))?;
        if staged.estimated_input > hard_limit
            || staged.projection.estimated_input.input_tokens > hard_limit
        {
            return Err(Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::CannotFit,
                "final frozen request exceeds the admissible input limit",
            )));
        }
        let accepted = self.logical_step.accepted_context.as_ref().ok_or_else(|| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::Internal,
                "model request built before context staging",
            ))
        })?;
        #[cfg(feature = "issue-387-profile")]
        let adapter_preflight_profile = rustx_model::adapter::profile::NativeScope::new(
            staged.request_id.as_str(),
            staged.adapter_input_profile,
        );
        let protocol = staged.request.protocol();
        let request = rustx_host::adapter::validation::prepare_request(staged.request, protocol)
            .map(|prepared| prepared.with_conversation_id(&self.request.conversation_id))
            .map_err(|error| Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::Unsupported {
                        message: format!("native model input compatibility: {}", error.message),
                    },
                },
            })?;
        #[cfg(feature = "issue-387-profile")]
        drop(adapter_preflight_profile);
        let primary = self.request.model.primary();
        let mut snapshot = RequestSnapshot::from_selected(
            self.permission_reminder.mode,
            staged.identity,
            rustx_model::context::resources::LedgerFrontier(
                staged.projection.surface_revision.get(),
            ),
            accepted.system_sections.clone(),
            self.context_runtime.resource_revision,
            primary.context_window(),
            primary.profile().cloned(),
            self.capability.snapshot().revision(),
            accepted.generation.clone(),
            staged_context
                .iter()
                .map(rustx_session::working_set::message_id_of)
                .collect(),
            request.input(),
            &staged.input_manifest,
        )
        .map_err(|error| {
            Self::context_failure_terminal(&ContextError::new(ContextErrorKind::CannotFit, error))
        })?;
        debug_assert_eq!(snapshot.request_id, staged.request_id);
        debug_assert_eq!(snapshot.permission_mode, self.permission_reminder.mode);
        snapshot.tool_mode = self.context_runtime.native_system.tool_mode;
        snapshot.provider_id = Some(primary.provider().clone());
        snapshot.permission_task_message = self
            .permission_task
            .as_deref()
            .and_then(crate::runtime::permission::PermissionTaskEvidence::message_id)
            .cloned();
        snapshot.history_cut = staged.history_cut;
        snapshot.tool_associations = staged.tool_associations;
        snapshot.contributions = self
            .logical_step
            .current_input
            .as_ref()
            .map_or_else(Vec::new, |input| input.snapshot.contributions.clone());
        if self
            .logical_step
            .current_input
            .as_ref()
            .is_some_and(|input| {
                input.snapshot.history_cut.activation != snapshot.history_cut.activation
            })
        {
            snapshot
                .contributions
                .retain(|entry| entry.metadata.agent_status_metadata().is_none());
        }
        let contributions = accepted.request_contributions(&staged_context);
        snapshot.code_mode = self
            .logical_step
            .current_input
            .as_ref()
            .filter(|input| {
                input.snapshot.history_cut.activation == snapshot.history_cut.activation
            })
            .map_or_else(
                || accepted.code_mode.clone(),
                |input| input.snapshot.code_mode.clone(),
            );
        if let Some(state) = &mut snapshot.code_mode {
            for contribution in &contributions {
                if let Some(
                    rustx_model::context::contribution::ContributionPresentation::AgentStatus(
                        status,
                    ),
                ) = &contribution.presentation
                {
                    status.apply_code_mode(&mut state.communicated);
                }
            }
        }
        snapshot.contributions.extend(contributions);
        if staged.retire_continuation {
            self.retire_continuation();
            self.measurements.withdraw();
        }
        let context = self
            .conversation
            .prepare_owned_batch(staged_context)
            .map_err(|error| Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: format!("staged context cannot be validated: {error}"),
                    },
                },
            })?;
        let anchor = ObservedAnchor::of_selected(
            staged.projection.surface_revision,
            &request.input().messages,
            &request.input().effective_system_prompt,
            &request.input().tools,
        );
        let request_identity = Arc::new(RequestObservationIdentity {
            invocation: request.input().invocation.clone(),
            continuation: request.input().continuation.clone(),
        });
        Ok(PreparedModelTurn {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: staged.adapter_input_profile,
            context,
            snapshot,
            request,
            anchor,
            request_identity,
            estimated_input: staged.estimated_input,
        })
    }

    pub(super) fn validate_recovered_binding(
        &self,
        snapshot: &RequestSnapshot,
    ) -> Result<(), Terminal> {
        let primary = self.request.model.primary();
        if snapshot
            .provider_id
            .as_ref()
            .is_some_and(|provider| provider != primary.provider())
            || snapshot.invocation != primary.invocation_config()
            || snapshot.permission_mode != self.permission_reminder.mode
        {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::RestartInterrupted {
                        message: "Model or authorization changed since the interrupted request."
                            .into(),
                    },
                },
            });
        }
        Ok(())
    }

    pub(super) fn restore_frozen_input(
        &mut self,
        snapshot: RequestSnapshot,
    ) -> Result<FrozenLogicalInput, Terminal> {
        let input = self
            .store
            .resume_model_input(&snapshot)
            .map_err(|error| self.durable_failure_terminal("restore interrupted input", &error))?;
        let estimated_input = self.context_runtime.engine.estimate_frozen_request(&input);
        let protocol = input.protocol();
        let request = rustx_host::adapter::validation::prepare_request(input, protocol)
            .map(|prepared| prepared.with_conversation_id(&self.request.conversation_id))
            .map_err(|error| Terminal::Failed {
                failure: AttemptFailure::Model { error },
            })?;
        let anchor = ObservedAnchor::of_selected(
            rustx_session::working_set::SurfaceRevision::new(snapshot.canonical_frontier.0),
            &request.input().messages,
            &request.input().effective_system_prompt,
            &request.input().tools,
        );
        let request_identity = Arc::new(RequestObservationIdentity {
            invocation: request.input().invocation.clone(),
            continuation: request.input().continuation.clone(),
        });
        Ok(FrozenLogicalInput {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: rustx_model::adapter::profile::InputLayout {
                selected_history_count: request.input().messages.len(),
                request_only_at: None,
            },
            snapshot,
            request,
            anchor,
            request_identity,
            estimated_input,
        })
    }

    pub(super) fn staged_inbound_blocks(&self) -> impl Iterator<Item = MessageBlock> + '_ {
        self.staged_inbound
            .iter()
            .flat_map(|staged| &staged.batch().items)
            .map(|item| rustx_session::canonical_block(item.message.clone()))
    }

    fn preparation_surface_revision(&self) -> rustx_session::working_set::SurfaceRevision {
        self.staged_inbound
            .iter()
            .flat_map(|staged| &staged.batch().items)
            .fold(self.conversation.revision(), |revision, _| revision.next())
    }

    fn preparation_history(
        &self,
    ) -> Result<rustx_session::projection::HistoricalModelInput, rustx_session::StoreError> {
        #[cfg(feature = "test-support")]
        crate::context::recall::measurement::HISTORIES
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut history = self.store.request_history(self.conversation.revision())?;
        if self.staged_inbound.is_some() {
            for block in self.staged_inbound_blocks() {
                history.input_manifest = history.input_manifest.append(
                    &self.request.conversation_id,
                    &ModelInputMessage::Canonical(block),
                );
                history.cut.ledger.0 += 1;
            }
            history.messages = history.input_manifest.messages();
        }
        Ok(history)
    }

    fn contributor_input_snapshot(&self) -> Result<ContributorInputSnapshot, ContextError> {
        let mut surface = self.conversation.snapshot();
        surface.revision = self.preparation_surface_revision();
        for block in self.staged_inbound_blocks() {
            surface
                .messages
                .append(Arc::new(ModelInputMessage::Canonical(block)));
        }
        let claimed_inbound = match &self.pending_fresh_inbound {
            Some(fresh) => fresh.select(&surface.messages).map_err(|error| {
                ContextError::new(
                    ContextErrorKind::MalformedHistory,
                    format!("pending fresh inbound turn is inconsistent: {error}"),
                )
            })?,
            None => Vec::new(),
        };
        Ok(ContributorInputSnapshot {
            restoring: surface.compaction_generation > 0
                && self.permission_reminder.consumed_mode().is_none(),
            pending_direct: Vec::new(),
            code_mode: None,
            surface,
            opportunities: ContributionOpportunities {
                fresh_inbound: self.pending_fresh_inbound.as_ref().map(|fresh| {
                    FreshInboundOpportunity {
                        target_message_id: fresh.last_message_id().clone(),
                    }
                }),
                post_tool_batch: self
                    .pending_post_tool_batch
                    .as_ref()
                    .map(|pending| pending.opportunity),
            },
            post_tool_batch_anchor: self
                .pending_post_tool_batch
                .as_ref()
                .and_then(|pending| pending.transcript_anchor),
            attempt_id: self.request.attempt_id.clone(),
            conversation_id: self.request.conversation_id.clone(),
            turn: self.turn,
            surface_revision: self.preparation_surface_revision(),
            claimed_inbound,
            workspace_root: self.capability.snapshot().workspace_root().to_path_buf(),
            capability_revision: self.capability.snapshot().revision(),
        })
    }

    fn stage_context(
        &mut self,
        mut accepted: AcceptedContext,
    ) -> Result<Vec<MessageBlock>, Terminal> {
        if let Some(rustx_transcript::hooks::StopBoundary {
            state: rustx_transcript::hooks::StopBoundaryState::ContinuationQueued { reason, .. },
            ..
        }) = &self.stop_boundary
        {
            accepted.add_hook_continuation(reason).map_err(|e| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::Internal,
                    e.to_string(),
                ))
            })?;
        }
        self.context_generation_serial = self
            .context_generation_serial
            .checked_add(1)
            .expect("context generation cannot overflow");
        accepted.generation.id = self.context_generation_serial;
        let staged = self.stage_accepted_context(&mut accepted);
        self.logical_step.accepted_context = Some(accepted);
        Ok(staged)
    }

    pub(super) fn pending_context(&self) -> Result<Vec<MessageBlock>, Terminal> {
        let mut accepted = self.logical_step.accepted_context.clone().ok_or_else(|| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::Internal,
                "model request has no accepted context",
            ))
        })?;
        Ok(self.stage_accepted_context(&mut accepted))
    }

    pub(super) fn stage_accepted_context(
        &self,
        accepted: &mut AcceptedContext,
    ) -> Vec<MessageBlock> {
        let namespace = format!("{}-turn-{}", self.request.attempt_id, self.turn);
        let mut serial = self
            .conversation
            .revision()
            .get()
            .max(self.conversation.len() as u64);
        let mut ids = accepted
            .user_messages
            .iter()
            .filter_map(|context| context.message_id.clone())
            .collect::<Vec<_>>();
        let mut staged = Vec::with_capacity(accepted.user_messages.len());
        for context in &mut accepted.user_messages {
            let id = if let Some(id) = &context.message_id {
                if self.conversation.contains(id) {
                    continue;
                }
                id.clone()
            } else {
                let id = loop {
                    let candidate = MessageId::new(format!("rustx-context-{namespace}-{serial}"));
                    serial = serial
                        .checked_add(1)
                        .expect("context identity space exhausted");
                    if !self.conversation.contains(&candidate) && !ids.contains(&candidate) {
                        break candidate;
                    }
                };
                ids.push(id.clone());
                context.message_id = Some(id.clone());
                id
            };
            let block = MessageBlock::User(rustx_transcript::message::types::UserMessageBlock {
                id,
                content: context.content.clone(),
                source: context.source.clone(),
                kind: rustx_transcript::message::types::InboundKind::Context(context.kind.clone()),
                timestamp: None,
            });
            staged.push(block);
        }
        staged
    }

    pub(super) fn code_directory(
        &self,
        tools: &[ModelToolDefinition],
    ) -> rustx_transcript::context::code_mode::CodeModeDirectory {
        let scripts = tools
            .iter()
            .any(|tool| crate::tools::code_mode::is_wrapper_id(&tool.id))
            .then(|| self.capability.model_directory(tools));
        self.capability
            .snapshot()
            .capability_directory(scripts, tools)
    }

    pub(super) fn admitted_tools(&self) -> Vec<ModelToolDefinition> {
        let mut tools = if self.logical_step.report_only() {
            Vec::new()
        } else {
            self.tool_registry().model_definitions()
        };
        if let Some(workflow_output) = self.role.workflow_output() {
            tools.push(rustx_transcript::tools::types::ModelToolDefinition {
                id: ToolId::new("runtime-workflow-output"),
                name: rustx_transcript::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME.to_owned(),
                description: "Commit the structured terminal value of this Workflow AgentRun. It must be the sole tool-shaped call in the Assistant turn.".to_owned(),
                input_schema: workflow_output.output_schema().into(),
            });
        }
        tools
    }

    fn model_request(
        &self,
        effective_system_prompt: String,
        messages: rustx_model::selected_input::SelectedModelInput,
    ) -> ModelRequest {
        let primary = self.request.model.primary();
        let tools = self
            .logical_step
            .accepted_context
            .as_ref()
            .expect("staged context")
            .tools
            .clone();
        ModelRequest {
            prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(
            ),
            response_schema: None,
            response_byte_limit: None,
            images: std::collections::BTreeMap::new(),
            invocation: primary.invocation_config(),
            messages,
            tools,
            effective_system_prompt,
            continuation: self.pending_continuation.clone(),
            continuation_source: self.continuation_source.clone(),
        }
    }

    async fn recall_pointers(
        &mut self,
        history: &rustx_session::projection::HistoricalModelInput,
    ) -> Option<String> {
        use rustx_model::projected::FrozenModelInput;
        let input = self.pending_fresh_inbound.as_ref()?.message_ids();
        if !self.store.may_have_retired_messages(&history.cut) {
            return None;
        }
        let backend = self.tool_runtime.conversation_search()?;
        let tools = &self.logical_step.accepted_context.as_ref()?.tools;
        let exposure = self.history_guidance_for_tools(tools);
        if exposure == rustx_declarations::capabilities::selection::SourceExposure::Disabled {
            return None;
        }

        let input_key = input.to_vec();
        let store = std::sync::Arc::clone(&self.store);
        let backend = std::sync::Arc::clone(backend);
        let manifest = history.input_manifest.clone();
        let cancel = self.cancellation.signal().child();
        let prior = self.cached_recall_decision.take();
        let decision = tokio::task::spawn_blocking(move || {
            if cancel.is_cancelled() {
                return None;
            }
            #[cfg(feature = "test-support")]
            crate::context::recall::measurement::SCOPES
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut scope = store
                .capture_history_scope()
                .inspect_err(|error| {
                    tracing::warn!(%error, "Recall scope capture failed");
                })
                .ok()?;
            let checkpoint_id = scope.checkpoint_id.clone()?;
            if let Some(cached) = prior
                && cached.input_key == input_key
                && cached.checkpoint_id == checkpoint_id
                && cached.exposure == exposure
            {
                return Some(cached);
            }
            if !scope.has_retired_messages() {
                return None;
            }
            let text = extract_human_inbound_text(&manifest, &input_key)?;
            let ordinals = store
                .resolve_history_ordinals(&scope, &input_key)
                .inspect_err(|error| {
                    tracing::warn!(%error, "Recall boundary resolution failed");
                })
                .ok()?;
            if let Some(&first) = ordinals.values().min() {
                scope.readable_end_ordinal =
                    scope.readable_end_ordinal.min(first.saturating_sub(1));
            }
            let active = manifest.iter().filter_map(|item| match item {
                FrozenModelInput::Original(reference) => Some(&reference.message_id),
                _ => None,
            });
            let outcome = crate::context::recall::evaluate_precheck(
                &text,
                &scope,
                &input_key,
                active,
                backend.as_ref(),
                exposure,
                std::time::Duration::from_millis(crate::context::recall::PRECHECK_BUDGET_MS),
                &cancel,
            );
            Some(super::CachedRecallDecision {
                input_key,
                checkpoint_id,
                exposure,
                pointers_block: outcome.rendered,
            })
        })
        .await
        .ok()
        .flatten()?;
        let pointers = decision.pointers_block.clone();
        self.cached_recall_decision = Some(decision);
        pointers
    }

    pub(super) fn runtime_feedback(&self) -> Option<rustx_model::input::RequestOnlyModelContext> {
        let mut sections = Vec::new();
        if self.logical_step.report_only() {
            sections.push(if self.role.workflow_output().is_some() {
                "Final decision. Submit the required workflow_output now. No other actions remain.".to_owned()
            } else {
                "Final decision. Report the result now, including partial evidence and any unfinished work. No actions remain.".to_owned()
            });
        }
        if let Some(feedback) = &self.logical_step.frozen_workflow_feedback {
            sections.push(format!("[runtime Workflow output feedback]\n{feedback}"));
        }
        if let Some(pointers) = &self.logical_step.recall_pointers {
            sections.push(pointers.clone());
        }
        if let Some(hint) = self.logical_step.semantic_recovery.pending_hint() {
            sections.push(format!(
                "[runtime generation feedback]\n{}\nReason: {}",
                hint.anomaly.instruction(),
                hint.reason
            ));
        }
        (!sections.is_empty()).then(|| {
            rustx_model::input::RequestOnlyModelContext::RuntimeFeedback {
                text: sections.join("\n\n"),
            }
        })
    }
}

fn extract_human_inbound_text(
    manifest: &rustx_model::selected_input::SelectedInputManifest,
    input_ids: &[MessageId],
) -> Option<String> {
    use rustx_model::projected::FrozenModelInput;
    let mut wanted: std::collections::BTreeSet<&MessageId> = input_ids.iter().collect();
    let messages = manifest.messages();
    let mut parts = Vec::new();
    for index in (0..manifest.len()).rev() {
        if wanted.is_empty() {
            break;
        }
        let FrozenModelInput::Original(reference) = manifest.get(index)? else {
            continue;
        };
        if !wanted.remove(&reference.message_id) {
            continue;
        }
        let message = messages.try_shared(index).ok()?;
        let MessageBlock::User(user) = message.as_canonical()? else {
            continue;
        };
        if user.id != reference.message_id
            || user.source != rustx_transcript::message::types::UserSource::Human
            || !matches!(
                user.kind,
                rustx_transcript::message::types::InboundKind::Message
                    | rustx_transcript::message::types::InboundKind::QueuedMessage
            )
        {
            continue;
        }
        let text = user
            .content
            .iter()
            .filter_map(|block| match block {
                rustx_transcript::message::types::UserContentBlock::Text(text) => {
                    Some(text.text.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_owned());
        }
    }
    parts.reverse();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

#[cfg(test)]
mod tests;
