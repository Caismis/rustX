//! Preparation of one actual model request: Context Assembly admission,
//! pre-step policy, carryover and media freezing, staging, fit validation,
//! and the frozen Request Snapshot and provider-neutral request. Nothing in
//! this module commits; the prepared turn becomes durable only through the
//! start arbitration in the sibling `start` module.

#[cfg(test)]
use super::attribution;
use super::compaction::{CompactionInput, CompactionNeed};
use super::start::RequestObservationIdentity;
use super::terminal::Terminal;
use super::{AgentExecution, DurableFailureKind};
use crate::agent::lifecycle::{PreStepBatch, PreStepDecision};
use crate::context::error::{ContextError, ContextErrorKind};
use crate::context::projection::ContextProjection;
use crate::context::tokens::ObservedAnchor;
use crate::context::{
    AcceptedContext, ContributionOpportunities, ContributorInputSnapshot, FreshInboundOpportunity,
    render_effective_system_prompt,
};
use crate::conversation::PreparedCanonicalCommit;
use crate::events::types::AttemptFailure;
use crate::message::types::MessageBlock;
use crate::model::snapshot::{RequestIdentity, RequestSnapshot};
use crate::model::types::ModelRequest;
use crate::model::{
    CarryoverDetailLevel, ModelInputMessage, RenderedUnresolvedOutputCarryover,
    RequestOnlyInsertionAnchor,
};
use crate::runtime::identity::{MessageId, ToolId, TurnId};
use crate::runtime::types::RuntimeError;
use std::sync::Arc;

/// The fully prepared, not-yet-started model turn (Issue #12, M9b).
///
/// Every fallible input of one actual model request is resolved: the
/// request-scoped context is validated against the conversation state, the
/// Effective System Prompt, the projection, the frozen Request Snapshot,
/// and the exact provider-neutral request are computed from the staged
/// view, and any compaction the request requires already committed as its
/// own independent canonical transition. Nothing in this value is durable
/// or provider-visible yet: it becomes observable only through the one
/// cancellation-vs-start arbitration in [`AgentExecution::start_model_turn`],
/// and is discarded without a trace when cancellation wins there.
pub(super) struct PreparedModelTurn {
    #[cfg(feature = "issue-387-profile")]
    pub(super) adapter_input_profile: crate::model::adapter::profile::InputLayout,
    /// The validated, not-yet-committed request-scoped context commits, in
    /// canonical append order.
    pub(super) context: Vec<PreparedCanonicalCommit>,
    /// The frozen snapshot of this actual request.
    pub(super) snapshot: RequestSnapshot,
    /// The exact provider-neutral request of the staged projection.
    pub(super) request: crate::model::adapter::validation::PreparedModelRequest,
    /// The staged projection's structural anchor, used to reuse a later
    /// provider-observed measurement for every request context this one is a
    /// prefix of.
    pub(super) anchor: ObservedAnchor,
    /// The identity of the non-conversation request state this request
    /// carries: its resolved invocation configuration and its provider
    /// continuation. A measurement is only reusable while this is unchanged.
    pub(super) request_identity: Arc<RequestObservationIdentity>,
    /// The runtime's deterministic input estimate for exactly this request.
    ///
    /// When the provider rejects the request as oversized, this is the
    /// estimate that was proven wrong, and the pair (estimate, provider
    /// count) is the correction the recovery compaction plans with.
    pub(super) estimated_input: u64,
}

/// Working set of the existing execution owner; never an execution state machine.
#[derive(Clone)]
pub(super) struct FrozenLogicalInput {
    #[cfg(feature = "issue-387-profile")]
    pub(super) adapter_input_profile: crate::model::adapter::profile::InputLayout,
    pub(super) snapshot: RequestSnapshot,
    pub(super) request: crate::model::adapter::validation::PreparedModelRequest,
    pub(super) anchor: ObservedAnchor,
    pub(super) request_identity: Arc<RequestObservationIdentity>,
    pub(super) estimated_input: u64,
}

/// The intermediate staged view of one model turn: scratch conversation,
/// Effective System Prompt, projection, snapshot metadata, and request — all
/// transient, nothing committed.
pub(super) struct StagedModelTurn {
    #[cfg(feature = "issue-387-profile")]
    adapter_input_profile: crate::model::adapter::profile::InputLayout,
    /// The staged projection (over the scratch conversation that includes
    /// the not-yet-committed request-scoped context).
    projection: ContextProjection,
    identity: RequestIdentity,
    request_id: crate::runtime::identity::RequestId,
    history_cut: crate::durable::projection::RequestHistoryCut,
    carryover: Option<RenderedUnresolvedOutputCarryover>,
    tool_associations: crate::model::occurrence::FrozenToolAssociations,
    /// The exact provider-neutral request of the staged projection.
    request: ModelRequest,
    /// Native selection root carried through the actual request mutations.
    input_manifest: crate::model::SelectedInputManifest,
    /// Coverage reconciliation is committed to hot state only after preflight.
    retire_continuation: bool,
    /// The deterministic estimate of the exact mixed request input.
    estimated_input: u64,
}

/// Process-local frozen semantics of the one carryover source admitted by a
/// logical primary step. The source and full bounded projection are captured
/// once; actual retries only reuse or monotonically degrade this value.
#[derive(Clone)]
pub(super) struct FrozenCarryover {
    pub(super) full: RenderedUnresolvedOutputCarryover,
    pub(super) level: CarryoverDetailLevel,
    pub(super) anchor: Option<RequestOnlyInsertionAnchor>,
}

impl FrozenCarryover {
    pub(super) fn admitted(&self) -> Option<RenderedUnresolvedOutputCarryover> {
        match self.level {
            CarryoverDetailLevel::Omitted => None,
            level => Some(self.full.degraded(level)),
        }
    }

    pub(super) fn fallbacks(&self) -> Vec<crate::context::engine::CompactionCarryover> {
        let mut next = self.clone();
        let mut fallbacks = Vec::new();
        while next.degrade() {
            fallbacks.push(crate::context::engine::CompactionCarryover {
                level: next.level,
                value: next.admitted(),
            });
        }
        fallbacks
    }

    pub(super) fn degrade(&mut self) -> bool {
        let next = match self.level {
            CarryoverDetailLevel::Full => CarryoverDetailLevel::Reduced,
            CarryoverDetailLevel::Reduced => CarryoverDetailLevel::MetadataOnly,
            CarryoverDetailLevel::MetadataOnly => CarryoverDetailLevel::Omitted,
            CarryoverDetailLevel::Omitted => return false,
        };
        self.level = next;
        true
    }
}

fn staged_context_failure(error: &crate::conversation::ConversationError) -> Terminal {
    Terminal::Failed {
        failure: AttemptFailure::Runtime {
            error: RuntimeError::ContractViolation {
                message: format!("staged context cannot be committed: {error}"),
            },
        },
    }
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
        self.freeze_pending_carryover()?;
        // The pending fresh inbound turn's canonical consistency is an
        // Agent Loop contract, checked before and independently of the
        // launch's native Agent Extension composition (Issue #256): an
        // inconsistent execution state must fail the same way whether or
        // not this runtime composes Agent Status.
        if let Err(error) = self.validate_pending_fresh_inbound() {
            return Err(Self::context_failure_terminal(&error));
        }
        // Initial delegated input retains its canonical source. Only a new
        // Human Message may replace an already-established task thereafter.
        if self.permission_task.is_none() {
            self.permission_task =
                self.pending_fresh_inbound
                    .as_ref()
                    .and_then(|fresh| {
                        fresh.message_ids().iter().rev().find_map(|id| {
                            self.conversation.ledger().get(id).and_then(
                                crate::runtime::permission::PermissionTaskEvidence::canonical,
                            )
                        })
                    })
                    .map(Arc::new);
        }
        // Native inbound sequence order is retained by FreshInboundTurn.
        // The most recent Human Message replaces the current request's unused
        // Goal-create authorization. No Human in this batch leaves it intact:
        // ordinary steps and Runtime input do not end the Human request.
        if let Some(origin) = self.pending_fresh_inbound.as_ref().and_then(|fresh| {
            fresh.message_ids().iter().rev().find_map(|id| {
                match self.conversation.ledger().get(id) {
                    Some(MessageBlock::User(user))
                        if user.source == crate::message::UserSource::Human
                            && user.kind == crate::message::InboundKind::Message =>
                    {
                        Some(crate::goal::GoalOrigin::HumanAttempt {
                            message_id: id.clone(),
                            attempt_id: self.request.attempt_id.clone(),
                        })
                    }
                    _ => None,
                }
            })
        }) {
            if let crate::goal::GoalOrigin::HumanAttempt {
                message_id,
                attempt_id,
            } = &origin
            {
                if let Some(message) = self.conversation.ledger().get(message_id) {
                    self.permission_task =
                        crate::runtime::permission::PermissionTaskEvidence::canonical(message)
                            .map(Arc::new);
                }
                *self
                    .schedule_authorization
                    .get_mut()
                    .expect("Schedule authorization") =
                    Some(crate::scheduler::control::ScheduleHumanGrant {
                        message_id: message_id.clone(),
                        original_attempt_id: attempt_id.clone(),
                    });
            }
            *self
                .goal_creation_authorization
                .get_mut()
                .expect("Goal authorization mutex poisoned") = Some(origin);
        }
        let input = match self.contributor_input_snapshot() {
            Ok(input) => input,
            Err(terminal) => return Err(terminal),
        };
        // The deferred proposals of the previous structurally settled tool
        // batch enter the *same* final transient batch as every other
        // proposal, and are laned and given provenance by their producer
        // identity, not by their timing. There is exactly one
        // model-visible dynamic-context admission path: an observer has no
        // privileged committer role and cannot bypass the policy below.
        let deferred = core::mem::take(&mut self.deferred_context);
        let mut native = self.context_runtime.native_system.clone();
        native.permission_reminder = self.permission_reminder.pending_text();
        self.pending_post_tool_batch = None;
        let accepted = self
            .context_runtime
            .assembly
            .assemble(&input, &native, &deferred)
            .await
            .map_err(|error| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::Internal,
                    error.to_string(),
                ))
            })?;
        // The typed pre-step policy boundary (Issue #56). It observes the
        // complete final proposal batch and returns Enter/Reject only. It
        // owns no cancellation, allocates no identity, and commits nothing;
        // a rejection settles the attempt strictly before the start
        // arbitration in `start_model_turn`.
        let policy = self.lifecycle.pre_step_policy();
        let decision = {
            let batch = PreStepBatch {
                attempt_id: &self.request.attempt_id,
                conversation_id: &self.request.conversation_id,
                turn: self.turn,
                surface_revision: self.conversation.revision(),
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
        // Stage the request-scoped context: generation, canonical
        // identities, and in-memory validation only. Nothing commits until
        // the start arbitration wins.
        let mut staged_context = self.stage_context(accepted)?;
        self.logical_step.context_ids = staged_context.iter().map(|m| m.id().clone()).collect();
        self.freeze_model_media(&staged_context).await?;
        let budgets = self.compaction_budgets();
        let hard_input_limit = self
            .context_runtime
            .engine
            .admissible_input_limit(budgets.primary_output_budget)
            .map_err(|error| Self::context_failure_terminal(&error))?;
        // Select once before staging; a later completion waits for the next
        // safe boundary and cannot rewrite this primary request.
        let coordinator = self.asynchronous.clone();
        let ready = coordinator.as_ref().and_then(|owner| owner.take_ready());
        let mut staged = self
            .stage_model_turn(request_ordinal, &staged_context)
            .or_else(|terminal| {
                if let (
                    Some(owner),
                    Some(crate::context::asynchronous::CompactionDelivery::Ready(work)),
                ) = (&coordinator, &ready)
                {
                    self.settle_background(
                        owner.as_ref(),
                        &work.admission,
                        crate::context::asynchronous::CompactionDisposition::Defer(None),
                    )?;
                }
                Err(terminal)
            })?;
        if let Some(delivery) = ready {
            let installed = self.consume_background_compaction(
                delivery,
                &CompactionInput {
                    request: &staged.request,
                    tools: &staged.request.tools,
                    estimated_input: staged.estimated_input,
                },
                None,
                staged.estimated_input > hard_input_limit
                    || staged.projection.estimated_input.input_tokens > hard_input_limit,
            )?;
            if installed {
                staged_context = self.pending_context()?;
                staged = self.stage_model_turn(request_ordinal, &staged_context)?;
            }
        }
        // A carryover is auxiliary continuity data. Degrade it first if that
        // alone lets the complete request pass the hard admission limit.
        while staged.estimated_input > hard_input_limit
            && staged.projection.estimated_input.input_tokens <= hard_input_limit
        {
            if !self
                .logical_step
                .frozen_carryover
                .as_mut()
                .is_some_and(FrozenCarryover::degrade)
            {
                break;
            }
            staged = self.stage_model_turn(request_ordinal, &staged_context)?;
        }
        let mut mandatory = staged.estimated_input > hard_input_limit
            || staged.projection.estimated_input.input_tokens > hard_input_limit;
        if mandatory {
            let joined = self
                .wait_for_background_compaction(
                    &CompactionInput {
                        request: &staged.request,
                        tools: &staged.request.tools,
                        estimated_input: staged.estimated_input,
                    },
                    None,
                )
                .await?;
            if joined {
                staged_context = self.pending_context()?;
                staged = self.stage_model_turn(request_ordinal, &staged_context)?;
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
        // Price the complete frozen request as well as the projection's
        // potentially provider-anchored measurement. Request-only carryover
        // and protocol feedback are part of this actual input.
        let proactive_limit = self
            .context_runtime
            .engine
            .proactive_input_limit(budgets.primary_output_budget)
            .map_err(|error| Self::context_failure_terminal(&error))?;
        let should_compact = projection_pressure || staged.estimated_input >= proactive_limit;
        if mandatory || (should_compact && self.compaction_control.optional_allowed()) {
            // The staged context is not yet canonical, so this compaction
            // plans over the committed Surface and evaluates every candidate
            // against the exact hypothetical post-compaction request: the
            // rewritten Surface plus the staged request-scoped context plus
            // the Effective System Prompt plus tools. The rewrite must leave
            // room for the context that the start transaction will append on
            // top of it. The compaction itself is an independent canonical
            // commit of conversation-history maintenance; if cancellation
            // wins the start arbitration afterwards, the compaction remains
            // valid and the staged context is discarded without a trace.
            let must_cover = self.continuation_owner.clone();
            let fresh = self.pending_fresh_inbound.clone();
            // `perform_compaction` owns the post-surface-rewrite
            // invalidation of the opaque provider continuation; no caller
            // clears it a second time.
            let compaction_input = CompactionInput {
                request: &staged.request,
                tools: &staged.request.tools,
                estimated_input: staged.estimated_input,
            };
            if !mandatory && self.start_background_compaction(&compaction_input).await? {
                // Generation is owned by the Session; the admissible request
                // proceeds with its unchanged staged projection.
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
                // Restage over the activated checkpoint, including its newly
                // eligible reminder and the unchanged ordinary context records.
                staged_context = self.pending_context()?;
                staged = self.stage_model_turn(request_ordinal, &staged_context)?;
            }
        }
        // Carryover is auxiliary continuity context. If the canonical
        // projection is runnable, reduce only this request-only value until
        // the exact mixed request is runnable, without bypassing hard admission.
        while staged.estimated_input > hard_input_limit {
            let canonical_fits = staged.projection.estimated_input.input_tokens <= hard_input_limit;
            let Some(carryover) = self.logical_step.frozen_carryover.as_mut() else {
                if canonical_fits {
                    return Err(Self::context_failure_terminal(&ContextError::new(
                        ContextErrorKind::CannotFit,
                        "the staged model turn exceeds the admissible input limit",
                    )));
                }
                return Err(Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::CannotFit,
                    "the staged model turn still exceeds the admissible input limit after compaction",
                )));
            };
            if !carryover.degrade() {
                return Err(Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::CannotFit,
                    if canonical_fits {
                        "request-only carryover exhausted its fit degradation ladder"
                    } else {
                        "the staged model turn still exceeds the admissible input limit after compaction"
                    },
                )));
            }
            staged = self.stage_model_turn(request_ordinal, &staged_context)?;
        }
        if staged.projection.estimated_input.input_tokens > hard_input_limit {
            return Err(Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::CannotFit,
                "the admitted model input still exceeds the hard limit after compaction",
            )));
        }
        self.finalize_model_turn(&staged_context, staged)
    }

    /// Freezes the pending source identity's bounded Publication Audit once
    /// for this logical step. The audit is the sole body authority; the
    /// process-local copy is only the immutable value later frozen into each
    /// request snapshot of this step.
    fn freeze_pending_carryover(&mut self) -> Result<(), Terminal> {
        let source = self
            .store
            .load_pending_unresolved_output_stream_id()
            .map_err(|error| {
                self.durable_failure_kind = Some(DurableFailureKind::Publication);
                self.durable_failure = Some(format!(
                    "pending unresolved-output carryover could not be loaded: {error}"
                ));
                Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::DurableStore {
                            message: format!(
                                "pending unresolved-output carryover could not be loaded: {error}"
                            ),
                        },
                    },
                }
            })?;
        let Some(source) = source else {
            return Ok(());
        };
        let audit = self
            .store
            .load_publication_audit(&source)
            .map_err(|error| {
                self.durable_failure_kind = Some(DurableFailureKind::Publication);
                self.durable_failure = Some(format!(
                    "pending unresolved-output carryover audit could not be loaded: {error}"
                ));
                Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::DurableStore {
                            message: format!(
                                "pending unresolved-output carryover audit could not be loaded: {error}"
                            ),
                        },
                    },
                }
            })?
            .ok_or_else(|| {
                self.durable_failure_kind = Some(DurableFailureKind::Publication);
                self.durable_failure = Some(format!(
                    "pending unresolved-output carryover source {source} has no Publication Audit"
                ));
                Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::DurableStore {
                            message: format!(
                                "pending unresolved-output carryover source {source} has no Publication Audit"
                            ),
                        },
                    },
                }
            })?;
        let Some(full) = crate::publication::render_unresolved_output_carryover(&audit) else {
            self.durable_failure_kind = Some(DurableFailureKind::Publication);
            let message = format!(
                "pending unresolved-output carryover source {source} has no meaningful renderable audit content"
            );
            self.durable_failure = Some(message.clone());
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            });
        };
        if full.source_stream_id != source {
            let message = format!(
                "pending unresolved-output carryover source {source} disagrees with its audit identity {}",
                full.source_stream_id
            );
            self.durable_failure_kind = Some(DurableFailureKind::Publication);
            self.durable_failure = Some(message.clone());
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            });
        }
        self.logical_step.frozen_carryover =
            Some(FrozenCarryover {
                full,
                level: CarryoverDetailLevel::Full,
                // The fixed native anchor is known before dynamic context is
                // staged. Fresh inbound is the only eligible message-relative
                // anchor; a continuation always places carryover after the
                // existing canonical projection and before newly admitted
                // request context.
                anchor: Some(self.pending_fresh_inbound.as_ref().map_or(
                    RequestOnlyInsertionAnchor::AfterCanonical,
                    |fresh| {
                        RequestOnlyInsertionAnchor::BeforeMessage(fresh.message_ids()[0].clone())
                    },
                )),
            });
        Ok(())
    }

    /// Validates the pending fresh inbound turn against canonical history.
    ///
    /// This is an ordinary Agent Loop contract, not an extension concern:
    /// the referenced messages must exist in the active Surface, be inbound
    /// User messages, carry persisted timestamps, and appear in canonical
    /// order. It is deliberately checked outside
    /// contribution preparation so an inconsistent execution state fails
    /// identically whether or not this launch composed the Agent Status
    /// extension (Issue #256).
    ///
    /// # Errors
    ///
    /// Returns a `MalformedHistory` context error naming the violation.
    fn validate_pending_fresh_inbound(&self) -> Result<(), ContextError> {
        let Some(fresh) = self.pending_fresh_inbound.as_ref() else {
            return Ok(());
        };
        let active = self
            .claimed_model_input(fresh.message_ids())
            .map_err(|error| {
                ContextError::new(ContextErrorKind::MalformedHistory, error.to_string())
            })?;
        fresh.validate_against(&active).map_err(|error| {
            ContextError::new(
                ContextErrorKind::MalformedHistory,
                format!("pending fresh inbound turn is inconsistent: {error}"),
            )
        })
    }

    async fn freeze_model_media(
        &mut self,
        staged_context: &[MessageBlock],
    ) -> Result<(), Terminal> {
        let history = self.store.projected_history().map_err(|error| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::MalformedHistory,
                error.to_string(),
            ))
        })?;
        let anchor = self
            .logical_step
            .frozen_carryover
            .as_ref()
            .and_then(|c| c.anchor.as_ref());
        let carryover = self
            .logical_step
            .frozen_carryover
            .as_ref()
            .filter(|_| anchor.is_some())
            .and_then(FrozenCarryover::admitted);
        let (complete, _) = rustx_types::model::selected_input::assemble_selected_model_input(
            &self.request.conversation_id,
            &history.messages,
            &history.input_manifest,
            staged_context,
            carryover.as_ref(),
            anchor,
        )
        .map_err(|e| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::MalformedHistory,
                e,
            ))
        })?;
        self.context_runtime
            .engine
            .prepare_media(&history.messages, &complete, &self.cancellation.signal())
            .await
            .map_err(|e| {
                if e.kind == ContextErrorKind::Cancelled {
                    self.cancelled_terminal()
                } else {
                    Self::context_failure_terminal(&e)
                }
            })
    }

    /// Builds the staged view of one actual model request: a scratch
    /// conversation (the current durable head plus the not-yet-committed
    /// request-scoped context), its Effective System Prompt, the staged
    /// projection, the frozen Request Snapshot, and the exact
    /// provider-neutral request.
    ///
    /// Everything produced here is transient preparation: the scratch
    /// conversation shares no state with the canonical conversation, and
    /// nothing commits until the start arbitration wins.
    #[allow(clippy::too_many_lines)] // keeps the request assembly boundary explicit
    pub(super) fn stage_model_turn(
        &mut self,
        retry_number: u32,
        staged_context: &[MessageBlock],
    ) -> Result<StagedModelTurn, Terminal> {
        let history = self.store.projected_history().map_err(|error| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::MalformedHistory,
                error.to_string(),
            ))
        })?;
        let active = &history.messages;
        let carryover_anchor = self
            .logical_step
            .frozen_carryover
            .as_ref()
            .and_then(|carryover| carryover.anchor.as_ref());
        let carryover = self
            .logical_step
            .frozen_carryover
            .as_ref()
            .filter(|_| carryover_anchor.is_some())
            .and_then(FrozenCarryover::admitted);
        let sections = self
            .logical_step
            .accepted_context
            .as_ref()
            .map_or(&[][..], |accepted| accepted.system_sections.as_slice());
        let effective_system_prompt = render_effective_system_prompt(sections);
        let mut revision = self.conversation.revision();
        for _ in staged_context {
            revision = revision.next();
        }
        let mut projected = history.input_manifest.clone();
        for message in staged_context {
            projected = projected.append(
                &self.request.conversation_id,
                &ModelInputMessage::Canonical(message.clone()),
            );
        }
        let projected = projected.messages();
        let projection = {
            #[cfg(test)]
            let _profile = attribution::Timer::new(attribution::Phase::ContextProjection);
            self.context_runtime.engine.build_projection_input(
                revision,
                projected,
                self.tool_registry().model_definition_refs(),
                self.reusable_observation(),
                &effective_system_prompt,
            )
        };
        let (mut request_messages, mut input_manifest) =
            rustx_types::model::selected_input::assemble_selected_model_input(
                &self.request.conversation_id,
                active,
                &history.input_manifest,
                staged_context,
                carryover.as_ref(),
                carryover_anchor,
            )
            .map_err(|error| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::Internal,
                    format!("request-only context cannot be assembled: {error}"),
                ))
            })?;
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
        let mut request = self.model_request_from_projection(&projection, request_messages);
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
            adapter_input_profile: crate::model::adapter::profile::InputLayout {
                selected_history_count: history.messages.len(),
                request_only_at: inserted_at,
            },
            projection,
            identity,
            request_id,
            history_cut: history.cut,
            carryover,
            tool_associations,
            request,
            input_manifest,
            retire_continuation,
            estimated_input,
        })
    }

    /// Freezes one staged model turn into its final prepared value: every
    /// staged context block is validated against the canonical conversation
    /// state, so the post-commit installation is infallible (Issue #63,
    /// Finding 2). Nothing commits here.
    #[allow(clippy::too_many_lines)] // Keep admission, snapshot freeze and handoff in one boundary.
    pub(super) fn finalize_model_turn(
        &mut self,
        staged_context: &[MessageBlock],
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
        // The single mandatory adapter-owned semantic admission boundary follows
        // all compaction/carryover/media transformations, before freeze and start.
        // Ordinary retries bypass finalization and reuse this validated input.
        #[cfg(feature = "issue-387-profile")]
        let adapter_preflight_profile = crate::model::adapter::profile::NativeScope::new(
            staged.request_id.as_str(),
            staged.adapter_input_profile,
        );
        let protocol = staged.request.protocol();
        let request = crate::model::adapter::validation::prepare_request(staged.request, protocol)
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
            crate::context::resources::LedgerFrontier(staged.projection.surface_revision.get()),
            accepted.system_sections.clone(),
            self.context_runtime.resource_revision,
            primary.context_window(),
            primary.profile().cloned(),
            self.capability.snapshot().revision(),
            accepted.generation.clone(),
            staged_context
                .iter()
                .map(crate::conversation::message_id_of)
                .collect(),
            request.input(),
            &staged.input_manifest,
        )
        .map_err(|error| {
            Self::context_failure_terminal(&ContextError::new(ContextErrorKind::CannotFit, error))
        })?;
        debug_assert_eq!(snapshot.request_id, staged.request_id);
        debug_assert_eq!(snapshot.permission_mode, self.permission_reminder.mode);
        snapshot.provider_id = Some(primary.provider().clone());
        snapshot.max_retries = Some(super::MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP);
        snapshot.permission_task_message = self
            .permission_task
            .as_deref()
            .and_then(crate::runtime::permission::PermissionTaskEvidence::message_id)
            .cloned();
        snapshot.history_cut = staged.history_cut;
        snapshot.tool_associations = staged.tool_associations;
        if let Some(frozen) = &self.logical_step.frozen_carryover {
            snapshot.unresolved_output_carryover_source =
                Some(frozen.full.source_stream_id.clone());
            snapshot.unresolved_output_carryover = staged.carryover;
            snapshot
                .unresolved_output_carryover_anchor
                .clone_from(&frozen.anchor);
        }
        // Recovery retains the first start's accepted Context receipts.
        snapshot.contributions = self
            .logical_step
            .current_input
            .as_ref()
            .map_or_else(Vec::new, |input| input.snapshot.contributions.clone());
        snapshot
            .contributions
            .extend(accepted.request_contributions(staged_context));
        if staged.retire_continuation {
            self.retire_continuation();
            self.measurements.withdraw();
        }
        let mut context = Vec::with_capacity(staged_context.len());
        for block in staged_context {
            context.push(self.conversation.prepare_commit(block).map_err(|error| {
                Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::ContractViolation {
                            message: format!("staged context cannot be validated: {error}"),
                        },
                    },
                }
            })?);
        }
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

    fn claimed_model_input(
        &self,
        ids: &[MessageId],
    ) -> Result<Vec<MessageBlock>, crate::durable::ConversationStoreError> {
        #[cfg(test)]
        let _reads = crate::model::selected_input::PreparationReads::new();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let history = self.store.projected_history()?;
        let mut selected = Vec::with_capacity(ids.len());
        for message in history
            .messages
            .iter_rev()
            .filter_map(ModelInputMessage::as_canonical)
        {
            if ids.iter().any(|id| id == message.id()) {
                selected.push(message.clone());
                if selected.len() == ids.len() {
                    break;
                }
            }
        }
        selected.reverse();
        Ok(selected)
    }

    fn contributor_input_snapshot(&self) -> Result<ContributorInputSnapshot, Terminal> {
        let claimed_inbound = self
            .claimed_model_input(
                self.pending_fresh_inbound
                    .as_ref()
                    .map_or(&[], |fresh| fresh.message_ids()),
            )
            .map_err(|error| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::MalformedHistory,
                    error.to_string(),
                ))
            })?;
        Ok(ContributorInputSnapshot {
            surface: self.conversation.freeze_active_surface(),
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
            surface_revision: self.conversation.revision(),
            claimed_inbound,
            workspace_root: self.capability.snapshot().workspace_root().to_path_buf(),
            capability_revision: self.capability.snapshot().revision(),
        })
    }

    /// The only dynamic-context staging path (Issue #12, M9b). Core assigns
    /// the generation, provenance, semantic kind, and canonical `MessageId`;
    /// contributors have no access to any of those authorities.
    ///
    /// Staging validates the new messages against the canonical owner and
    /// the already-staged identities, then records the accepted generation.
    /// It commits nothing and does not rebuild historical canonical bodies. The staged blocks become canonical
    /// exactly when the model-turn start arbitration commits them inside
    /// the durable start transaction; if cancellation wins there, they are
    /// discarded without a trace and history never claims the model
    /// observed them.
    fn stage_context(
        &mut self,
        mut accepted: AcceptedContext,
    ) -> Result<Vec<MessageBlock>, Terminal> {
        if let Some(crate::durable::hooks::StopBoundary {
            state: crate::durable::hooks::StopBoundaryState::ContinuationQueued { reason, .. },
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
        let staged = self
            .stage_accepted_context(&mut accepted)
            .map_err(|error| staged_context_failure(&error))?;
        self.logical_step.accepted_context = Some(accepted);
        Ok(staged)
    }

    /// Materialize only this frozen batch's uncommitted records. Ledger identity
    /// lookup keeps retries independent of projected-history size.
    pub(super) fn pending_context(&self) -> Result<Vec<MessageBlock>, Terminal> {
        let mut accepted = self.logical_step.accepted_context.clone().ok_or_else(|| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::Internal,
                "model request has no accepted context",
            ))
        })?;
        self.stage_accepted_context(&mut accepted)
            .map_err(|error| staged_context_failure(&error))
    }

    /// Allocate only newly eligible native records; ordinary contributor IDs and
    /// the frozen generation survive every compaction and recovery request.
    pub(super) fn stage_accepted_context(
        &self,
        accepted: &mut AcceptedContext,
    ) -> Result<Vec<MessageBlock>, crate::conversation::ConversationError> {
        let namespace = format!("{}-turn-{}", self.request.attempt_id, self.turn);
        let mut serial = self
            .conversation
            .revision()
            .get()
            .max(self.conversation.ledger().len() as u64);
        let mut ids = accepted
            .user_messages
            .iter()
            .filter_map(|context| context.message_id.clone())
            .collect::<Vec<_>>();
        let mut staged = Vec::with_capacity(accepted.user_messages.len());
        for context in &mut accepted.user_messages {
            let id = if let Some(id) = &context.message_id {
                if self.conversation.ledger().contains(id) {
                    continue;
                }
                id.clone()
            } else {
                let id = loop {
                    let candidate = MessageId::new(format!("rustx-context-{namespace}-{serial}"));
                    serial = serial
                        .checked_add(1)
                        .expect("context identity space exhausted");
                    if !self.conversation.ledger().contains(&candidate) && !ids.contains(&candidate)
                    {
                        break candidate;
                    }
                };
                ids.push(id.clone());
                context.message_id = Some(id.clone());
                id
            };
            let block = MessageBlock::User(crate::message::types::UserMessageBlock {
                id,
                content: context.content.clone(),
                source: context.source.clone(),
                kind: crate::message::types::InboundKind::Context(context.kind.clone()),
                timestamp: None,
            });
            self.conversation.prepare_commit(&block)?;
            staged.push(block);
        }
        Ok(staged)
    }

    /// Builds the provider-neutral request from one finite context projection.
    ///
    /// Every projected item is already a complete canonical message, so
    /// there is nothing to materialize: the projection's messages *are* the
    /// request messages. The exact Effective System Prompt is carried as a
    /// provider-neutral request value and adapters only translate it.
    fn model_request_from_projection(
        &mut self,
        projection: &ContextProjection,
        messages: crate::model::SelectedModelInput,
    ) -> ModelRequest {
        let primary = self.request.model.primary();
        // Projection and invocation share exactly the frozen registry.
        // Model capability validation may reject an unsupported request;
        // it must not silently rewrite the admitted Tool authority.
        let mut tools = self.tool_registry().model_definitions();
        if let Some(workflow_output) = self.workflow_output.as_ref() {
            tools.push(crate::tools::types::ModelToolDefinition {
                id: ToolId::new("runtime-workflow-output"),
                name: crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME.to_owned(),
                description: "Commit the structured terminal value of this Workflow AgentRun. It must be the sole tool-shaped call in the Assistant turn.".to_owned(),
                input_schema: workflow_output.output_schema().into(),
            });
        }
        let effective_system_prompt =
            self.request_effective_system_prompt(projection.effective_system_prompt.clone());
        ModelRequest {
            prompt_fallback_authorization:
                crate::model::types::PromptFallbackAuthorization::default(),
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

    /// Complete the accepted sections with this logical step's frozen feedback.
    pub(super) fn request_effective_system_prompt(
        &self,
        mut effective_system_prompt: String,
    ) -> String {
        if let Some(feedback) = &self.logical_step.frozen_workflow_feedback {
            if !effective_system_prompt.is_empty() {
                effective_system_prompt.push('\n');
            }
            effective_system_prompt.push_str("[runtime Workflow output feedback]\n");
            effective_system_prompt.push_str(feedback);
        }
        // The corrective hint of the pending corrective generation. It is
        // *borrowed*, never taken: building a request is not the lifetime
        // boundary of this state. Every actual request that realizes the
        // corrective generation — the first one, a transient retry of it, a
        // post-compaction retry of it — must carry the same hint, and the
        // state is cleared only when that generation resolves or the logical
        // step ends. The instruction is chosen by the anomaly class and is
        // bounded, provider-independent, and request-only; it never contains
        // the discarded generation.
        if let Some(hint) = self.logical_step.semantic_recovery.pending_hint() {
            if !effective_system_prompt.is_empty() {
                effective_system_prompt.push('\n');
            }
            effective_system_prompt.push_str("[runtime generation feedback]\n");
            effective_system_prompt.push_str(hint.anomaly.instruction());
            effective_system_prompt.push_str("\nReason: ");
            effective_system_prompt.push_str(&hint.reason);
        }
        effective_system_prompt
    }
}

#[cfg(test)]
mod tests;
