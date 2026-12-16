use super::*;

impl ConversationRuntime {
    pub(crate) fn lifecycle(&self) -> ConversationLifecycle {
        self.inner.lifecycle.clone()
    }

    pub(crate) fn with_pending_interaction_header<T>(
        &self,
        interaction: &InteractionRef,
        publish: impl FnOnce(&crate::observation::interaction::RuntimeClientInteractionHeader) -> T,
    ) -> Option<T> {
        if interaction.conversation_id == self.inner.conversation_id {
            return self
                .inner
                .interaction
                .with_pending_header(interaction, publish);
        }
        self.inner
            .subagents
            .as_ref()?
            .with_pending_interaction_header(interaction, publish)
    }

    pub(crate) fn pending_interaction_headers(
        &self,
    ) -> Vec<crate::observation::interaction::RuntimeClientInteractionHeader> {
        let mut headers = self.inner.interaction.callback_headers(128);
        if let Some(subagents) = &self.inner.subagents {
            headers.extend(subagents.callback_headers(128 - headers.len()));
        }
        headers
    }
    pub(crate) async fn respond_interaction(
        &self,
        interaction: &InteractionRef,
        response: crate::runtime::interaction::InteractionResponse,
    ) -> Result<(), RoutedInteractionError> {
        self.control_interaction(
            interaction,
            crate::runtime::interaction::InteractionControl::Respond { response },
        )
        .await
    }

    pub(crate) fn pending_interaction_page(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        after: Option<u64>,
        limit: usize,
    ) -> Result<
        crate::runtime::interaction::PendingHeadProof,
        crate::runtime::identity::ObservationCollectionReadError,
    > {
        self.inner.interaction.observation_page(cut, after, limit)
    }
    pub(crate) fn pending_interaction_source_at(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        sequence: u64,
    ) -> Result<
        Arc<crate::runtime::interaction::PendingInteractionSource>,
        crate::runtime::identity::ObservationCollectionReadError,
    > {
        self.inner.interaction.observation_source_at(cut, sequence)
    }
    pub(crate) fn pending_interaction_source(
        &self,
        interaction: &crate::runtime::interaction::InteractionRef,
    ) -> Option<Arc<crate::runtime::interaction::source::PendingInteractionSource>> {
        self.inner.interaction.observation_source(interaction)
    }

    #[cfg(test)]
    pub(crate) fn interaction_test_owner(
        &self,
    ) -> Arc<crate::runtime::interaction::InteractionCoordinator> {
        self.inner.interaction.clone()
    }

    pub(crate) async fn control_interaction(
        &self,
        interaction: &InteractionRef,
        control: crate::runtime::interaction::InteractionControl,
    ) -> Result<(), RoutedInteractionError> {
        if interaction.conversation_id == self.inner.conversation_id {
            let result = match control {
                crate::runtime::interaction::InteractionControl::Respond { response } => {
                    self.inner
                        .interaction
                        .respond_async(&interaction.interaction_id, response)
                        .await
                }
                crate::runtime::interaction::InteractionControl::Cancel => {
                    self.inner
                        .interaction
                        .cancel_async(
                            &interaction.interaction_id,
                            CancellationReason::UserRequested,
                        )
                        .await
                }
            };
            return result.map_err(|error| route_error(interaction, error));
        }
        if let Some(subagents) = &self.inner.subagents {
            return subagents.control_interaction(interaction, control).await;
        }
        Err(RoutedInteractionError::NotPending {
            interaction: interaction.clone(),
        })
    }

    pub(crate) fn install_interaction_route(&self, route: Arc<dyn InteractionRoute>) {
        self.inner.interaction.install_route(route.clone());
        if let Some(registry) = &self.inner.subagents {
            registry.install_upstream_interaction_route(route);
        }
    }

    pub(crate) fn install_interaction_publication_authority(
        &self,
        authority: Arc<dyn crate::runtime::subagent::InteractionPublicationAuthority>,
    ) {
        if let Some(subagents) = &self.inner.subagents {
            subagents.install_interaction_publication_authority(authority);
        }
    }

    pub(crate) fn set_interaction_provider_available(&self, available: bool) {
        self.inner.interaction.set_provider_available(available);
        if let Some(subagents) = &self.inner.subagents {
            subagents.set_interaction_provider_available(available);
        }
    }

    /// Authoritative Conversation Goal state, independent of model Plugin selection.
    ///
    /// # Errors
    /// Returns a durable Goal read failure.
    pub fn goal_view(
        &self,
    ) -> Result<Option<crate::goal::GoalView>, crate::durable::ConversationStoreError> {
        self.inner
            .tool_runtime
            .goal()
            .map(crate::goal::GoalDomain::view)
            .transpose()
    }

    /// User control uses the existing coordinator and lifecycle commit boundary.
    ///
    /// # Errors
    /// Returns disabled, inactive, storage, transition, or stale-revision diagnostics.
    ///
    /// # Panics
    /// Panics only if a runtime synchronization lock was poisoned.
    pub fn control_goal(
        &self,
        control: crate::goal::GoalControl,
    ) -> Result<crate::goal::GoalView, String> {
        let state = self.inner.lock_state();
        let domain = self
            .inner
            .tool_runtime
            .goal()
            .ok_or("Goal state is unavailable")?;
        if !matches!(control, crate::goal::GoalControl::Show)
            && self.inner.composed_goal(&state).is_none()
        {
            return Err("Enable Goal before changing it. Pending Direct tools require compaction or a new Session".into());
        }
        let write = match control {
            crate::goal::GoalControl::Show => {
                return domain.view().map_err(|error| error.to_string());
            }
            crate::goal::GoalControl::Create { objective, budget } => {
                crate::goal::GoalWrite::Create {
                    objective,
                    budget,
                    origin: crate::goal::GoalOrigin::RuntimeControl,
                }
            }
            crate::goal::GoalControl::Mutate { expected, mutation } => {
                crate::goal::GoalWrite::Mutate { expected, mutation }
            }
        };
        let previous = match &write {
            crate::goal::GoalWrite::Mutate { expected, .. } => Some(expected.revision),
            _ => None,
        };
        let committed = self
            .inner
            .mailbox
            .with_running_commit(|| domain.write(write))
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?
            .map_err(|rejection| {
                let refusal=serde_json::json!({"reason":rejection.reason,"current":crate::observation::goal::RuntimeClientGoalView::from_native(rejection.current.as_ref()).current});
                rustx_types::observation::bounded::bounded_bytes(&refusal,16_384).and_then(|bytes|String::from_utf8(bytes).ok()).unwrap_or_else(||"Goal control refused; read the current Goal state".into())
            })?;
        let wake = committed.can_continue() && Some(committed.reference.revision) != previous;
        let view = crate::goal::GoalView {
            current: Some(committed),
        };
        drop(state);
        if wake {
            self.inner.wake.notify.notify_one();
        }
        Ok(view)
    }

    /// Inspects one background execution through the authoritative
    /// registry.
    #[must_use]
    pub fn background_status(
        &self,
        execution_id: &ToolExecutionId,
    ) -> Option<BackgroundExecutionSnapshot> {
        self.inner.tool_runtime.background().snapshot(execution_id)
    }

    pub(crate) fn background_cancel_intent(
        &self,
        execution_id: &ToolExecutionId,
    ) -> Result<Option<ToolExecutionId>, crate::runtime::inbound::MailboxError> {
        let reason = if matches!(
            self.inner.lifecycle.state(),
            ConversationLifecycleState::Draining | ConversationLifecycleState::Quiescent
        ) {
            CancellationReason::RuntimeShutdown
        } else {
            CancellationReason::UserRequested
        };
        self.inner
            .tool_runtime
            .background()
            .cancel_intent(execution_id, reason)
    }
}
