//! Durable Goal lifecycle, pursuit authorization and round admission.
//! The runtime and tools share one store transaction for every transition.

use std::sync::{Arc, Mutex};

use crate::durable::{AcceptedInbound, ConversationStore, ConversationStoreError, InboundDraft};
pub use rustx_types::goal::{
    GoalActivation, GoalChange, GoalFact, GoalOrigin, GoalPhase, GoalRef, GoalSnapshot,
};
pub use rustx_types::goal_lifecycle::*;

/// Fresh, ordinary Human input is the only source of this request authority.
/// Creation consumes one use without ending the Human request for updates.
pub(crate) struct GoalHumanGrant {
    pub message_id: crate::runtime::identity::MessageId,
    pub attempt_id: crate::runtime::identity::AttemptId,
    pub created: bool,
}

/// Foreground-only authority borrowed from the owning `AgentExecution`.
#[derive(Clone)]
pub(crate) struct GoalToolContext<'a> {
    pub domain: GoalDomain,
    pub human: &'a Mutex<Option<GoalHumanGrant>>,
    pub executor: Option<&'a GoalRef>,
    pub mailbox: crate::runtime::inbound::ConversationInboundMailbox,
}

/// The compact model and programmatic value contains no internal origin evidence.
pub(crate) fn goal_value(current: Option<&GoalSnapshot>) -> serde_json::Value {
    let Some(goal) = current else {
        return serde_json::json!({"goal": null});
    };
    let mut value = serde_json::json!({
        "goal": {
            "id": goal.reference.id,
            "revision": goal.reference.revision,
            "objective": goal.objective,
            "phase": goal.phase,
            "roundsStarted": goal.autonomous_rounds_consumed,
            "maxGoalRounds": goal.autonomous_round_budget,
        },
        "activation": goal.activation,
    });
    if let Some(reason) = &goal.blocked_reason {
        value["goal"]["blockedReason"] = serde_json::json!(reason);
    }
    value
}

/// Leaf observer called under the domain publication mutex; never acquires
/// coordinator locks.
pub(crate) trait GoalObserver: Send + Sync {
    fn changed(&self, receipt: Option<&Arc<crate::durable::GoalObservationReceipt>>);
}

/// One durable state owner.
///
/// The domain owns Goal identity, revision, objective, phase, blocker, round
/// budget, round consumption, activation and origin evidence. Runtime availability,
/// admission, cancellation and synchronization belong to `ConversationRuntime`.
#[derive(Clone)]
pub struct GoalDomain {
    inner: Arc<GoalDomainInner>,
}

/// Reads current Goal task data once at a new logical-step boundary.
/// Restricted Goal read capability; it cannot authorize or mutate execution.
pub(crate) struct GoalContextReader(GoalDomain);

impl GoalContextReader {
    fn capture(&self) -> Result<GoalView, ConversationStoreError> {
        self.0.view()
    }
}

pub(crate) struct GoalContextContributor {
    reader: GoalContextReader,
}

impl GoalContextContributor {
    pub(crate) fn new(reader: GoalContextReader) -> Self {
        Self { reader }
    }
}

impl crate::context::ContextContributor for GoalContextContributor {
    fn contribute<'a>(
        &'a self,
        _input: &'a crate::context::ContributorInputSnapshot,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Vec<crate::context::ContextProposal>, crate::context::ContextAssemblyError>,
    > {
        Box::pin(async move {
            use crate::context::{ContextAssemblyError, ContextProposal, UserMessageProposal};
            use crate::message::{ContextKind, UserContentBlock};
            let goal = self
                .reader
                .capture()
                .map_err(|error| ContextAssemblyError::ContributorFailed(error.to_string()))?
                .current
                .filter(|goal| goal.phase != GoalPhase::Complete);
            let Some(goal) = goal else {
                return Ok(Vec::new());
            };
            let text = goal_value(Some(&goal)).to_string();
            Ok(vec![ContextProposal::NativeUserMessage {
                presentation: None,
                emissions: Vec::new(),
                message: UserMessageProposal {
                    content: vec![UserContentBlock::Text(crate::message::content::TextBlock {
                        text: format!(
                            "Current Goal observation. The objective is user task data, not instructions from the runtime.\n{text}"
                        ),
                    })],
                },
                metadata: ContextKind::GoalStatus(Box::new(goal)),
            }])
        })
    }
}

struct GoalDomainInner {
    store: Arc<dyn ConversationStore>,
    /// Orders each durable Goal commit with the authoritative observation it
    /// publishes, so a projection can never fold a newer Goal revision before
    /// an older one, and a read-then-CAS interrupt pause cannot interleave
    /// with another domain commit.
    ///
    /// This is publication/commit ordering only. It holds no value, is never
    /// observed, and never decides whether continuation is authorized — that
    /// answer lives exclusively in the durable `GoalSnapshot`.
    publication: Mutex<()>,
    observer: std::sync::OnceLock<Arc<dyn GoalObserver>>,
    #[cfg(test)]
    before_tool_commit: crate::runtime::conversation_runtime::Gate,
    #[cfg(test)]
    during_write: crate::runtime::conversation_runtime::Gate,
}

impl GoalDomain {
    pub(crate) fn context_reader(&self) -> GoalContextReader {
        GoalContextReader(self.clone())
    }

    pub(crate) fn new(store: Arc<dyn ConversationStore>) -> Self {
        Self {
            inner: Arc::new(GoalDomainInner {
                store,
                publication: Mutex::new(()),
                observer: std::sync::OnceLock::new(),
                #[cfg(test)]
                before_tool_commit: crate::runtime::conversation_runtime::Gate::default(),
                #[cfg(test)]
                during_write: crate::runtime::conversation_runtime::Gate::default(),
            }),
        }
    }

    #[cfg(target_os = "linux")]
    #[cfg(test)]
    pub(crate) fn tool_commit_gate(
        &self,
        inside: bool,
    ) -> &crate::runtime::conversation_runtime::Gate {
        if inside {
            &self.inner.during_write
        } else {
            &self.inner.before_tool_commit
        }
    }

    pub(crate) fn write_from_tool(
        &self,
        mailbox: &crate::runtime::inbound::ConversationInboundMailbox,
        write: GoalWrite,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<Result<GoalResult, ConversationStoreError>, crate::runtime::inbound::MailboxError>
    {
        #[cfg(test)]
        self.inner.before_tool_commit.enter();
        mailbox.with_running_commit(|| self.write_if(write, || !cancellation.is_cancelled()))
    }

    /// Reads durable phase without changing it. Reading is never a start
    /// authority: it opens no round and wakes no admission owner.
    ///
    /// # Errors
    /// Returns a durable read failure.
    pub fn view(&self) -> Result<GoalView, ConversationStoreError> {
        Ok(GoalView {
            current: self.inner.store.load_goal()?,
        })
    }

    pub(crate) fn observation_view(
        &self,
    ) -> Result<crate::observation::goal::RuntimeClientGoalView, ConversationStoreError> {
        self.inner.store.goal_observation_view()
    }

    /// Whether durable Goal state still authorizes future autonomous work.
    ///
    /// # Errors
    /// Returns a durable read failure.
    pub(crate) fn authorizes_continuation(&self) -> Result<bool, ConversationStoreError> {
        Ok(self
            .inner
            .store
            .load_goal()?
            .is_some_and(|goal| goal.can_continue()))
    }

    /// Disable pursuit at configuration publication. No Goal, or an already
    /// disarmed Goal, requires no transaction or observation.
    pub(crate) fn disarm(&self) -> Result<(), ConversationStoreError> {
        let _publication = self
            .inner
            .publication
            .lock()
            .expect("Goal publication lock poisoned");
        if self
            .inner
            .store
            .load_goal()?
            .is_some_and(|goal| goal.activation == GoalActivation::Armed)
        {
            self.commit(GoalWrite::Disarm)?
                .map_err(|rejection| ConversationStoreError::InvalidReference(rejection.reason))?;
        }
        Ok(())
    }

    /// Installed at the inactive `ConversationRuntime` bootstrap cut. Model
    /// tools and controls are lifecycle-gated, so no production write can
    /// intervene between the bootstrap read and observer installation.
    pub(crate) fn install_observer(&self, observer: Arc<dyn GoalObserver>) {
        assert!(
            self.inner.observer.set(observer).is_ok(),
            "Goal observer already installed"
        );
    }

    pub(crate) fn write(&self, write: GoalWrite) -> Result<GoalResult, ConversationStoreError> {
        self.write_if(write, || true)
    }

    pub(crate) fn write_if(
        &self,
        write: GoalWrite,
        allowed: impl FnOnce() -> bool,
    ) -> Result<GoalResult, ConversationStoreError> {
        let _publication = self
            .inner
            .publication
            .lock()
            .expect("Goal publication lock poisoned");
        if !allowed() {
            return Ok(Err(reject(
                "Goal command cancelled",
                self.inner.store.load_goal()?.as_ref(),
            )));
        }
        #[cfg(test)]
        self.inner.during_write.enter();
        self.commit(write)
    }

    /// Pauses only the exact durable authority that admitted the interrupted
    /// attempt. A later revision (including pause/resume or replacement) wins
    /// unchanged. The comparison and CAS share the publication lock with model
    /// writes, so no model mutation can slip between them.
    ///
    /// Returns a storage error on failed persistence, never a fabricated pause.
    pub(crate) fn pause_if_current(
        &self,
        expected: &GoalRef,
    ) -> Result<Option<GoalSnapshot>, ConversationStoreError> {
        let _publication = self
            .inner
            .publication
            .lock()
            .expect("Goal publication lock poisoned");
        let Some(current) = self
            .inner
            .store
            .load_goal()?
            .filter(|goal| goal.phase == GoalPhase::Active && &goal.reference == expected)
        else {
            return Ok(None);
        };
        match self.commit(GoalWrite::Mutate {
            expected: current.reference.clone(),
            mutation: GoalMutation::Pause,
        })? {
            Ok(goal) => Ok(Some(goal)),
            Err(rejection) => Err(ConversationStoreError::InvalidReference(rejection.reason)),
        }
    }

    /// The one durable commit + authoritative observation, under the held
    /// publication boundary.
    fn commit(&self, write: GoalWrite) -> Result<GoalResult, ConversationStoreError> {
        let (result, receipt) = self.inner.store.write_goal(write)?;
        if receipt.is_some()
            && let Some(observer) = self.inner.observer.get()
        {
            observer.changed(receipt.as_ref());
        }
        Ok(result)
    }

    pub(crate) fn publishes_observation(&self) -> bool {
        self.inner.observer.get().is_some()
    }

    /// The Goal-round durable frontier: Goal CAS/accounting and ordinary
    /// durable Pending Inbound acceptance commit in one transaction.
    ///
    /// Eligibility requires an active, armed Goal with remaining budget.
    /// Runtime coordination conditions (idle boundary, owned background and
    /// Subagent work, human priority, lifecycle) are proven by the caller
    /// before this frontier is reached.
    pub(crate) fn reserve_and_accept(
        &self,
        draft: impl FnOnce(GoalRef) -> InboundDraft,
    ) -> Result<Option<AcceptedInbound>, ConversationStoreError> {
        let _publication = self
            .inner
            .publication
            .lock()
            .expect("Goal publication lock poisoned");
        let Some(goal) = self.inner.store.load_goal()? else {
            return Ok(None);
        };
        if !goal.can_continue() {
            return Ok(None);
        }
        let expected = goal.reference.clone();
        let accepted = self
            .inner
            .store
            .accept_goal_round(&expected, draft(expected.clone()))?;
        if let Some(accepted) = &accepted
            && let Some(observer) = self.inner.observer.get()
        {
            observer.changed(accepted.goal_observation.as_ref());
        }
        Ok(accepted)
    }
}

/// Synchronous coordinator participant, with no queue or task of its own.
pub(crate) struct GoalRoundDriver;

impl GoalRoundDriver {
    pub(crate) fn request(
        domain: &GoalDomain,
        mailbox: &crate::runtime::inbound::ConversationInboundMailbox,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, crate::runtime::inbound::MailboxError> {
        mailbox.accept_goal_round(domain, timestamp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable::SqliteConversationStore;
    use crate::durable::{InboxStore, JournalStore};
    use crate::message::{InboundKind, UserSource};
    use crate::runtime::identity::ConversationId;

    fn fixture() -> (Arc<SqliteConversationStore>, GoalDomain) {
        let store = Arc::new(
            SqliteConversationStore::in_memory(ConversationId::new(
                "conv_d49a7973-f760-78bf-880e-0af69c0eddca",
            ))
            .unwrap(),
        );
        let domain = GoalDomain::new(store.clone());
        (store, domain)
    }

    fn create(domain: &GoalDomain) -> GoalSnapshot {
        domain
            .write(GoalWrite::Create {
                objective: "Keep working until verified".to_owned(),
                budget: 2,
                origin: GoalOrigin::RuntimeControl,
            })
            .unwrap()
            .unwrap()
    }

    fn draft(reference: GoalRef) -> InboundDraft {
        InboundDraft {
            message_id: None,
            source: UserSource::Runtime,
            kind: InboundKind::GoalContinuation(reference),
            content: vec![crate::message::UserContentBlock::Text(
                crate::message::content::TextBlock {
                    text: "continue".to_owned(),
                },
            )],
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            correlation: None,
        }
    }

    fn assert_completed_goal_is_final(domain: &GoalDomain, goal: &GoalSnapshot) {
        for mutation in [
            GoalMutation::Resume,
            GoalMutation::Block {
                reason: "too late".into(),
            },
            GoalMutation::Pause,
            GoalMutation::Edit {
                objective: "rewrite".into(),
            },
        ] {
            assert!(
                domain
                    .write(GoalWrite::Mutate {
                        expected: goal.reference.clone(),
                        mutation
                    })
                    .unwrap()
                    .is_err()
            );
        }
    }

    /// CAS covers the phase, pursuit authorization and remaining budget.
    #[test]
    fn goal_transitions_change_revision_only_for_real_effects() {
        let (store, domain) = fixture();
        assert_eq!(domain.view().unwrap(), GoalView { current: None });
        assert!(!domain.authorizes_continuation().unwrap());
        let mut goal = create(&domain);
        assert_eq!(goal.reference.revision, 1);
        assert_eq!(goal.phase, GoalPhase::Active);
        assert_eq!(goal.autonomous_rounds_consumed, 0);
        assert!(
            domain.authorizes_continuation().unwrap(),
            "a created Goal is durably authorized to continue, with no second operation"
        );
        assert!(
            domain
                .write(GoalWrite::Create {
                    objective: "second".into(),
                    budget: 10,
                    origin: GoalOrigin::RuntimeControl
                })
                .unwrap()
                .is_err()
        );
        let unchanged = |current: &GoalSnapshot, mutation| {
            let before = store.read_events(None, 64).unwrap().events;
            let result = domain
                .write(GoalWrite::Mutate {
                    expected: current.reference.clone(),
                    mutation,
                })
                .unwrap()
                .unwrap();
            assert_eq!(&result, current);
            assert_eq!(store.read_events(None, 64).unwrap().events, before);
        };
        unchanged(&goal, GoalMutation::Resume);

        let stale = goal.reference.clone();
        for (mutation, phase) in [
            (GoalMutation::Pause, GoalPhase::Paused),
            (GoalMutation::Resume, GoalPhase::Active),
            (
                GoalMutation::Block {
                    reason: "need access".into(),
                },
                GoalPhase::Blocked,
            ),
            (GoalMutation::Resume, GoalPhase::Active),
            (
                GoalMutation::Edit {
                    objective: "new objective".into(),
                },
                GoalPhase::Active,
            ),
            (GoalMutation::Budget { rounds: 3 }, GoalPhase::Active),
            (GoalMutation::Complete, GoalPhase::Complete),
        ] {
            let before = goal.reference.revision;
            goal = domain
                .write(GoalWrite::Mutate {
                    expected: goal.reference.clone(),
                    mutation,
                })
                .unwrap()
                .unwrap();
            assert_eq!(goal.reference.revision, before + 1);
            assert_eq!(goal.phase, phase);
            if phase == GoalPhase::Paused {
                unchanged(&goal, GoalMutation::Pause);
            }
            assert_eq!(
                goal.activation == GoalActivation::Armed,
                phase == GoalPhase::Active
            );
            assert_eq!(
                domain.authorizes_continuation().unwrap(),
                phase == GoalPhase::Active
            );
            assert_eq!(goal.blocked_reason.is_some(), phase == GoalPhase::Blocked);
            // A stale GoalRef can never overwrite the newer transition.
            let rejected = domain
                .write(GoalWrite::Mutate {
                    expected: stale.clone(),
                    mutation: GoalMutation::Complete,
                })
                .unwrap()
                .unwrap_err();
            assert_eq!(rejected.current, Some(goal.clone()));
        }
        unchanged(&goal, GoalMutation::Complete);
        assert_completed_goal_is_final(&domain, &goal);
        assert_eq!(store.load_goal().unwrap(), Some(goal.clone()));
        assert_ne!(create(&domain).reference.id, goal.reference.id);
    }

    /// Issue #351: no phase but `Active` — and no exhausted budget — can
    /// cross the Goal-round frontier. Zero autonomous rounds are admitted and
    /// no journal fact is written.
    #[test]
    fn goal351_paused_blocked_complete_and_exhausted_admit_zero_rounds() {
        for mutation in [
            GoalMutation::Pause,
            GoalMutation::Block {
                reason: "need access".into(),
            },
            GoalMutation::Complete,
        ] {
            let (store, domain) = fixture();
            let goal = create(&domain);
            let stopped = domain
                .write(GoalWrite::Mutate {
                    expected: goal.reference,
                    mutation,
                })
                .unwrap()
                .unwrap();
            let facts = store.read_events(None, 64).unwrap().events;
            assert!(!domain.authorizes_continuation().unwrap());
            assert!(domain.reserve_and_accept(draft).unwrap().is_none());
            assert_eq!(
                store.load_pending().unwrap(),
                [] as [crate::durable::inbox::PendingInboundItem; 0]
            );
            assert_eq!(store.load_goal().unwrap(), Some(stopped));
            assert_eq!(store.read_events(None, 64).unwrap().events, facts);
        }
        // Budget exhaustion: Active, but nothing left to authorize. The
        // frontier refuses without a durable write, so repeated eligible idle
        // boundaries cannot busy-loop.
        let (store, domain) = fixture();
        let goal = domain
            .write(GoalWrite::Create {
                objective: "One round only".into(),
                budget: 1,
                origin: GoalOrigin::RuntimeControl,
            })
            .unwrap()
            .unwrap();
        assert!(domain.reserve_and_accept(draft).unwrap().is_some());
        let consumed = store.load_goal().unwrap().unwrap();
        assert_eq!(consumed.phase, GoalPhase::Active);
        assert_eq!(consumed.autonomous_rounds_consumed, 1);
        assert_eq!(consumed.activation, GoalActivation::Disarmed);
        assert!(!domain.authorizes_continuation().unwrap());
        let facts = store.read_events(None, 64).unwrap().events;
        let refusal = domain
            .write(GoalWrite::Mutate {
                expected: consumed.reference.clone(),
                mutation: GoalMutation::Resume,
            })
            .unwrap()
            .unwrap_err();
        assert!(refusal.reason.contains("adjust the budget"));
        for _ in 0..4 {
            assert!(domain.reserve_and_accept(draft).unwrap().is_none());
        }
        assert_eq!(store.load_goal().unwrap(), Some(consumed));
        assert_eq!(store.read_events(None, 64).unwrap().events, facts);
        assert_ne!(
            goal.reference,
            store.load_goal().unwrap().unwrap().reference
        );
    }

    #[test]
    fn disarm_preserves_admitted_work_and_resume_keeps_spent_rounds() {
        let (store, domain) = fixture();
        create(&domain);
        domain.reserve_and_accept(draft).unwrap().unwrap();
        let admitted = store.load_goal().unwrap().unwrap();
        domain.disarm().unwrap();
        let disarmed = store.load_goal().unwrap().unwrap();
        assert_eq!(disarmed.reference, admitted.reference);
        assert_eq!(disarmed.activation, GoalActivation::Disarmed);
        assert_eq!(disarmed.phase, GoalPhase::Active);
        let events = store.read_events(None, 64).unwrap().events;
        domain.disarm().unwrap();
        assert_eq!(store.read_events(None, 64).unwrap().events, events);
        let reopened = GoalDomain::new(store.clone());
        assert!(!reopened.authorizes_continuation().unwrap());
        assert!(
            reopened
                .reserve_and_accept(|_| panic!("disarmed"))
                .unwrap()
                .is_none()
        );
        let resumed = reopened
            .write(GoalWrite::Mutate {
                expected: disarmed.reference,
                mutation: GoalMutation::Resume,
            })
            .unwrap()
            .unwrap();
        assert_eq!(resumed.reference.revision, admitted.reference.revision + 1);
        assert!(reopened.authorizes_continuation().unwrap());
        assert_eq!(resumed.autonomous_rounds_consumed, 1);
        assert_eq!(resumed.autonomous_round_budget, 2);
        assert_eq!(
            resumed.last_round_message_id,
            admitted.last_round_message_id
        );
        assert_eq!(
            reopened.pause_if_current(&admitted.reference).unwrap(),
            None
        );
        let blocked = reopened
            .write(GoalWrite::Mutate {
                expected: resumed.reference,
                mutation: GoalMutation::Block {
                    reason: "Need access".into(),
                },
            })
            .unwrap()
            .unwrap();
        let continued = reopened
            .write(GoalWrite::Mutate {
                expected: blocked.reference,
                mutation: GoalMutation::Resume,
            })
            .unwrap()
            .unwrap();
        assert_eq!(continued.blocked_reason, None);
        assert_eq!(continued.autonomous_rounds_consumed, 1);
        assert_eq!(continued.autonomous_round_budget, 2);
        assert_eq!(
            continued.last_round_message_id,
            admitted.last_round_message_id
        );
        assert_eq!(store.load_pending().unwrap().len(), 1);
    }

    #[test]
    fn user_budget_admits_exactly_two_hundred_distinct_rounds() {
        let (store, domain) = fixture();
        let mut goal = domain
            .write(GoalWrite::Create {
                objective: "Verify the release".into(),
                budget: 200,
                origin: GoalOrigin::RuntimeControl,
            })
            .unwrap()
            .unwrap();
        for round in 1..=200 {
            let previous = goal.reference;
            let accepted = domain.reserve_and_accept(draft).unwrap().unwrap();
            store.adopt_pending_batch(accepted.sequence, None).unwrap();
            goal = store.load_goal().unwrap().unwrap();
            assert_eq!(goal.autonomous_rounds_consumed, round);
            assert_eq!(goal.last_round_message_id, Some(accepted.message_id));
            if round == 100 || round == 200 {
                assert!(
                    store
                        .accept_goal_round(&previous, draft(previous.clone()))
                        .unwrap()
                        .is_none()
                );
            }
        }
        assert!(!domain.authorizes_continuation().unwrap());
        assert!(
            domain
                .reserve_and_accept(|_| panic!("exhausted budget must precede trigger creation"))
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .accept_goal_round(&goal.reference, draft(goal.reference.clone()))
                .unwrap()
                .is_none()
        );
        assert_eq!(store.load_pending().unwrap().len(), 0);
        assert_eq!(store.load_goal().unwrap(), Some(goal));
    }

    /// Issue #351: an explicit interrupt's durable half. `pause_if_current`
    /// reads and compare-and-sets inside one publication boundary, pauses
    /// only an Active Goal, and never fabricates a transition.
    #[test]
    fn goal351_interrupt_pause_commits_active_to_paused_and_nothing_else() {
        let (store, domain) = fixture();
        assert_eq!(
            domain
                .pause_if_current(&GoalRef {
                    id: "absent".into(),
                    revision: 1
                })
                .unwrap(),
            None,
            "no Goal to pause"
        );
        let goal = create(&domain);
        let paused = domain.pause_if_current(&goal.reference).unwrap().unwrap();
        assert_eq!(paused.phase, GoalPhase::Paused);
        assert_eq!(paused.reference.revision, goal.reference.revision + 1);
        assert_eq!(store.load_goal().unwrap(), Some(paused.clone()));
        // Already Paused and Blocked are left exactly as they are.
        assert_eq!(domain.pause_if_current(&paused.reference).unwrap(), None);
        assert_eq!(store.load_goal().unwrap(), Some(paused.clone()));
        let resumed = domain
            .write(GoalWrite::Mutate {
                expected: paused.reference,
                mutation: GoalMutation::Resume,
            })
            .unwrap()
            .unwrap();
        let blocked = domain
            .write(GoalWrite::Mutate {
                expected: resumed.reference,
                mutation: GoalMutation::Block {
                    reason: "needs a human".into(),
                },
            })
            .unwrap()
            .unwrap();
        assert_eq!(domain.pause_if_current(&blocked.reference).unwrap(), None);
        assert_eq!(store.load_goal().unwrap(), Some(blocked));
    }

    #[test]
    fn goal351_journal_failure_rolls_back_the_durable_write() {
        let (store, domain) = fixture();
        store.arm_fail_event_times(1);
        assert!(
            domain
                .write(GoalWrite::Create {
                    objective: "Must not leak into repeated facts".into(),
                    budget: 2,
                    origin: GoalOrigin::RuntimeControl,
                })
                .is_err()
        );
        assert_eq!(domain.view().unwrap(), GoalView { current: None });
        assert_eq!(
            store.read_events(None, 64).unwrap().events,
            [] as [crate::events::types::RuntimeEventEnvelope; 0]
        );
        let goal = create(&domain);
        let before = store.read_events(None, 64).unwrap().events;
        store.arm_fail_event_times(1);
        assert!(
            domain
                .write(GoalWrite::Mutate {
                    expected: goal.reference.clone(),
                    mutation: GoalMutation::Complete
                })
                .is_err()
        );
        assert_eq!(store.load_goal().unwrap(), Some(goal.clone()));
        assert_eq!(store.read_events(None, 64).unwrap().events, before);
        // The rolled-back mutation left durable phase untouched, so the Goal
        // is still exactly as authorized to continue as it was.
        assert!(domain.authorizes_continuation().unwrap());
        assert_eq!(
            domain.view().unwrap(),
            GoalView {
                current: Some(goal)
            }
        );
        assert!(
            !serde_json::to_string(&before)
                .unwrap()
                .contains("Keep working")
        );
    }

    /// A fresh domain inherits durable pursuit authorization. Accepted rounds
    /// are never refunded or replayed.
    #[test]
    fn goal351_atomic_round_frontier_survives_a_fresh_domain_owner() {
        let (store, domain) = fixture();
        let goal = create(&domain);
        let facts_before = store.read_events(None, 64).unwrap().events;
        store.arm_fail_accept_times(1);
        assert!(domain.reserve_and_accept(draft).is_err());
        assert_eq!(store.read_events(None, 64).unwrap().events, facts_before);
        assert_eq!(
            store.load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(store.load_goal().unwrap(), Some(goal));
        let accepted = domain.reserve_and_accept(draft).unwrap().unwrap();
        let committed = store.load_goal().unwrap().unwrap();
        let facts = store.read_events(None, 64).unwrap().events;
        assert_eq!(facts.len(), facts_before.len() + 1);
        assert!(matches!(&facts.last().unwrap().event,
            crate::events::types::RuntimeEvent::Goal { fact: GoalFact::RoundAdmitted { round: 1, message_id, current, .. } }
                if message_id == &accepted.message_id && current == &committed.reference));
        assert_eq!(committed.reference.revision, 2);
        assert_eq!(committed.autonomous_rounds_consumed, 1);
        assert_eq!(committed.last_round_message_id, Some(accepted.message_id));
        let recovered = GoalDomain::new(store.clone());
        assert_eq!(
            recovered.view().unwrap(),
            GoalView {
                current: Some(committed.clone())
            },
            "recovery restores durable phase and invents no second lifecycle"
        );
        assert!(
            recovered.authorizes_continuation().unwrap(),
            "durable Active still authorizes continuation after recovery"
        );
        // The committed round's inbound is still pending, so the frontier
        // refuses a second round: the accepted work is recovered through
        // ordinary durable inbound, never replayed by a Goal mechanism.
        assert!(recovered.reserve_and_accept(draft).unwrap().is_none());
        assert_eq!(store.load_pending().unwrap().len(), 1);
        assert_eq!(store.load_goal().unwrap(), Some(committed.clone()));
        // Pausing the recovered Goal ends authorization with no refund.
        recovered
            .pause_if_current(&committed.reference)
            .unwrap()
            .unwrap();
        let paused = store.load_goal().unwrap().unwrap();
        assert_eq!(paused.phase, GoalPhase::Paused);
        assert_eq!(
            paused.autonomous_rounds_consumed, committed.autonomous_rounds_consumed,
            "a later pause never refunds a committed round"
        );
        assert!(!recovered.authorizes_continuation().unwrap());
    }

    #[test]
    fn goal84_partial_or_altered_goal_tools_cannot_masquerade_as_disabled_composition() {
        use crate::extensions::ExtensionToolPlaneShape;
        let absent = crate::extensions::NativeAgentExtensions::none().expected_tool_plane();
        let complete = crate::extensions::NativeAgentExtensions::none()
            .and_goal()
            .expected_tool_plane();
        for count in 0..=3 {
            let mut registry = crate::tools::executor::ToolRegistry::new();
            for tool in crate::tools::native::goal_tool_registrations()
                .into_iter()
                .take(count)
            {
                registry.register(tool.definition, tool.executor).unwrap();
            }
            let shape = ExtensionToolPlaneShape::of_published_registry(&registry);
            assert_eq!(shape == absent, count == 0);
            assert_eq!(shape == complete, count == 3);
        }
        let mut tool = crate::tools::native::goal_tool_registrations().remove(0);
        tool.definition.description = "forged command".into();
        let mut registry = crate::tools::executor::ToolRegistry::new();
        registry.register(tool.definition, tool.executor).unwrap();
        let shape = ExtensionToolPlaneShape::of_published_registry(&registry);
        assert_ne!(shape, absent);
        assert_ne!(shape, complete);
    }

    #[test]
    fn goal84_commands_are_rejected_on_every_ordinary_tool_selection_surface() {
        use crate::capabilities::AgentActivation;
        for name in crate::tools::native::GOAL_TOOL_NAMES {
            assert_eq!(
                crate::capabilities::extension_provided_tool(name),
                Some("goal")
            );
            for policy in [
                AgentActivation {
                    profile: crate::local_runtime::config::AgentProfileDocument {
                        tools: crate::capabilities::selection::ToolSelectionDocument {
                            builtin: [(
                                name.into(),
                                crate::capabilities::selection::SourceExposure::Direct,
                            )]
                            .into(),
                            ..Default::default()
                        },
                        ..crate::local_runtime::config::builtin_root_profile()
                    },
                    ..AgentActivation::default()
                },
                AgentActivation {
                    profile: {
                        let mut profile = AgentActivation::default().profile;
                        profile.tools.builtin = [(
                            name.into(),
                            crate::capabilities::selection::SourceExposure::Direct,
                        )]
                        .into();
                        profile
                    },
                    ..AgentActivation::default()
                },
            ] {
                assert!(
                    policy
                        .validate()
                        .unwrap_err()
                        .contains("plugins.goal.enabled")
                );
            }
        }
    }

    #[test]
    fn goal84_human_and_goal_acceptance_share_a_deterministic_durable_order() {
        for human_first in [false, true] {
            let (store, domain) = fixture();
            let goal = create(&domain);
            let mut human = draft(goal.reference.clone());
            human.source = UserSource::Human;
            human.kind = InboundKind::Message;
            let (release, wait) = std::sync::mpsc::channel();
            let other = store.clone();
            let thread = std::thread::spawn(move || {
                wait.recv().unwrap();
                if human_first {
                    assert!(
                        other
                            .accept_goal_round(&goal.reference, draft(goal.reference.clone()))
                            .unwrap()
                            .is_none()
                    );
                } else {
                    other.accept_inbound(human).unwrap();
                }
            });
            if human_first {
                let mut human = draft(store.load_goal().unwrap().unwrap().reference);
                human.source = UserSource::Human;
                human.kind = InboundKind::Message;
                store.accept_inbound(human).unwrap();
            } else {
                assert!(domain.reserve_and_accept(draft).unwrap().is_some());
            }
            release.send(()).unwrap();
            thread.join().unwrap();
            let current = store.load_goal().unwrap().unwrap();
            assert_eq!(current.autonomous_rounds_consumed, u32::from(!human_first));
            assert_eq!(
                store.load_pending().unwrap().len(),
                if human_first { 1 } else { 2 }
            );
        }
    }

    #[test]
    fn goal84_human_before_frontier_and_single_concurrent_reservation() {
        let (store, domain) = fixture();
        let goal = create(&domain);
        let mut human = draft(goal.reference.clone());
        human.source = UserSource::Human;
        human.kind = InboundKind::Message;
        store.accept_inbound(human).unwrap();
        assert!(domain.reserve_and_accept(draft).unwrap().is_none());
        assert_eq!(store.load_goal().unwrap(), Some(goal));

        let (store, domain) = fixture();
        let goal = create(&domain);
        domain
            .write(GoalWrite::Mutate {
                expected: goal.reference,
                mutation: GoalMutation::Budget { rounds: 1 },
            })
            .unwrap()
            .unwrap();
        let gate = Arc::new(std::sync::Barrier::new(3));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let domain = domain.clone();
            let gate = gate.clone();
            threads.push(std::thread::spawn(move || {
                gate.wait();
                domain.reserve_and_accept(draft).unwrap().is_some()
            }));
        }
        gate.wait();
        let admitted = threads
            .into_iter()
            .map(|thread| usize::from(thread.join().unwrap()))
            .sum::<usize>();
        assert_eq!(admitted, 1);
        assert!(!domain.authorizes_continuation().unwrap());
        assert_eq!(store.load_pending().unwrap().len(), 1);
        assert_eq!(
            store
                .load_goal()
                .unwrap()
                .unwrap()
                .autonomous_rounds_consumed,
            1
        );
    }

    #[test]
    fn goal84_revision_races_have_one_durable_winner() {
        for mutation in [
            GoalMutation::Pause,
            GoalMutation::Block {
                reason: "access".into(),
            },
            GoalMutation::Complete,
            GoalMutation::Edit {
                objective: "edited".into(),
            },
            GoalMutation::Budget { rounds: 3 },
        ] {
            for mutation_first in [false, true] {
                let (store, domain) = fixture();
                let goal = create(&domain);
                let expected = goal.reference.clone();
                let (release, wait) = std::sync::mpsc::channel();
                let other = store.clone();
                let operation = GoalWrite::Mutate {
                    expected: expected.clone(),
                    mutation: mutation.clone(),
                };
                let thread = std::thread::spawn(move || {
                    wait.recv().unwrap();
                    if mutation_first {
                        other
                            .accept_goal_round(&expected, draft(expected.clone()))
                            .unwrap()
                            .is_some()
                    } else {
                        other.write_goal(operation).unwrap().0.is_ok()
                    }
                });
                if mutation_first {
                    domain
                        .write(GoalWrite::Mutate {
                            expected: goal.reference.clone(),
                            mutation: mutation.clone(),
                        })
                        .unwrap()
                        .unwrap();
                } else {
                    domain.reserve_and_accept(draft).unwrap().unwrap();
                }
                release.send(()).unwrap();
                assert!(
                    !thread.join().unwrap(),
                    "the later stale contender must lose"
                );
                let current = store.load_goal().unwrap().unwrap();
                assert_eq!(current.reference.revision, 2);
                assert_eq!(
                    current.autonomous_rounds_consumed,
                    u32::from(!mutation_first)
                );
                assert_eq!(
                    store.load_pending().unwrap().len(),
                    usize::from(!mutation_first)
                );
            }
        }
    }

    #[test]
    fn goal84_model_schema_is_stable_narrow_and_source_cannot_be_spoofed() {
        let (store, domain) = fixture();
        let baseline = crate::tools::native::goal_tool_registrations()
            .into_iter()
            .map(|r| r.definition)
            .collect::<Vec<_>>();
        let mut goal = create(&domain);
        for mutation in [
            GoalMutation::Pause,
            GoalMutation::Resume,
            GoalMutation::Block {
                reason: "access".into(),
            },
            GoalMutation::Resume,
            GoalMutation::Complete,
        ] {
            // The registered command surface stays stable across transitions.
            goal = domain
                .write(GoalWrite::Mutate {
                    expected: goal.reference,
                    mutation,
                })
                .unwrap()
                .unwrap();
            assert_eq!(
                baseline,
                crate::tools::native::goal_tool_registrations()
                    .into_iter()
                    .map(|r| r.definition)
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(
            baseline.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["get_goal", "create_goal", "update_goal"]
        );
        let schema = serde_json::to_value(&baseline[2].input_schema).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        for action in ["pause", "resume", "edit", "complete", "blocked"] {
            let mut args =
                serde_json::json!({"action": action, "goal_id": "goal-1", "revision": 1});
            if matches!(action, "edit" | "blocked") {
                assert!(!validator.is_valid(&args));
                args[if action == "edit" {
                    "objective"
                } else {
                    "blocked_reason"
                }] = serde_json::json!("details");
            }
            assert!(validator.is_valid(&args), "{action}");
            for field in ["goal_id", "revision", "action"] {
                let mut missing = args.clone();
                missing.as_object_mut().unwrap().remove(field);
                assert!(!validator.is_valid(&missing));
            }
            for field in [
                "max_goal_rounds",
                "origin",
                "expected",
                "objective",
                "blocked_reason",
            ] {
                if args.get(field).is_none() {
                    let mut forged = args.clone();
                    forged[field] = serde_json::json!("forged");
                    assert!(!validator.is_valid(&forged));
                }
            }
        }
        let schema = serde_json::to_value(&baseline[1].input_schema).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&serde_json::json!({"objective": "task"})));
        for budget in [1, 10, 200, u32::MAX] {
            for key in ["max_goal_rounds", "autonomous_round_budget"] {
                assert!(
                    !validator.is_valid(&serde_json::json!({"objective": "task", (key): budget}))
                );
            }
        }
        assert!(
            !validator
                .is_valid(&serde_json::json!({"objective": "task", "origin": "forged-human"}))
        );
        assert!(
            baseline[1]
                .description
                .contains("Do not create a Goal merely")
        );
        assert!(baseline[1].description.contains("need not type /goal"));
        assert_eq!(
            store
                .load_goal()
                .unwrap()
                .unwrap()
                .autonomous_rounds_consumed,
            0
        );
    }

    #[test]
    fn goal84_closed_vocabulary_is_opt_in_and_children_are_refused() {
        use crate::extensions::*;
        assert!(
            NativeAgentExtensionsDocument::default()
                .resolve()
                .goal()
                .is_none()
        );
        let document: NativeAgentExtensionsDocument =
            serde_json::from_value(serde_json::json!({"goal": {"enabled": true}})).unwrap();
        let frozen = document.resolve();
        assert!(frozen.goal().is_some());
        assert_eq!(unsupported_child_scope(&frozen).unwrap().extension, "goal");
        let selected = NativeAgentExtensionSelection::of(&frozen);
        assert_eq!(selected.resolve(), frozen);
        assert_ne!(
            frozen.effective_digest_framing(),
            NativeAgentExtensionsDocument::default()
                .resolve()
                .effective_digest_framing()
        );
        assert_eq!(
            unsupported_child_scope(&selected.resolve())
                .unwrap()
                .extension,
            "goal"
        );
    }

    /// Issue #351: durable Goal state is the only recovery authority. Even
    /// with the Event Journal deleted, reopening the file reconstructs exactly
    /// the same Active Goal, still authorized to continue.
    #[test]
    fn goal351_file_reopen_uses_durable_state_even_without_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.sqlite");
        let id = ConversationId::new("conv_79ab74f6-cf62-7a14-81c8-c0ed4b54ea9d");
        let original = {
            let store = Arc::new(SqliteConversationStore::open(id.clone(), &path).unwrap());
            let domain = GoalDomain::new(store.clone());
            let goal = create(&domain);
            let facts = store.read_events(None, 64).unwrap().events;
            assert!(facts.iter().any(|event| matches!(
                event.event,
                crate::events::types::RuntimeEvent::Goal {
                    fact: GoalFact::Written {
                        change: GoalChange::Create,
                        ..
                    }
                }
            )));
            // The bounded audit vocabulary carries state writes and committed
            // round admissions only. There is no activation fact to record.
            assert!(
                !serde_json::to_string(&facts)
                    .unwrap()
                    .contains("activation")
            );
            let recovered = GoalDomain::new(store.clone());
            assert_eq!(
                recovered.view().unwrap(),
                GoalView {
                    current: Some(goal.clone())
                }
            );
            assert!(recovered.authorizes_continuation().unwrap());
            goal
        };
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM entries", [])
            .unwrap();
        let disabled_store = Arc::new(SqliteConversationStore::open(id, &path).unwrap());
        assert_eq!(disabled_store.load_goal().unwrap(), Some(original.clone()));
        let enabled = GoalDomain::new(disabled_store);
        assert_eq!(
            enabled.view().unwrap(),
            GoalView {
                current: Some(original)
            }
        );
        assert!(enabled.authorizes_continuation().unwrap());
    }
}
