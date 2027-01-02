use super::{Arc, LiveProjection, Notify, Subscriber, SubscriberPoll, ViewCursor, ViewError};
use super::{Delivery, InFlightBlock, SharedSnapshot};

impl Drop for Subscriber {
    fn drop(&mut self) {
        // Wake a parked receiver on removal or destruction of the projection.
        // The receiver holds only a weak host reference and observes Closed.
        self.notify.notify_waiters();
        self.notify.notify_one();
    }
}

impl LiveProjection {
    // Compare the two publication heads once. An interruption stays latched
    // until the receiver consumes a view, even while its socket is blocked.
    pub(super) fn interrupts_display(&self, previous: &super::CheckpointSeed) -> bool {
        use super::ViewAttemptPhase::{Admitted, Incomplete, Running, Settled};
        let new = &self.snapshot;
        let old = &previous.snapshot;
        if new.shutting_down
            || new.durability_failure.is_some()
            || self.domain_revision("pending_interactions")
                != previous.read_cut.domain_revision("pending_interactions")
        {
            return true;
        }
        let Some(attempt) = new.attempt.as_ref() else {
            return true;
        };
        let before = old
            .attempt
            .as_ref()
            .filter(|prior| prior.attempt_id == attempt.attempt_id);
        match attempt.phase {
            Incomplete => true,
            Admitted => false,
            Settled { .. } => {
                // The answer may join the transcript in a separate publication.
                before.is_none_or(|prior| !matches!(prior.phase, Settled { .. }))
                    || new.transcript.entries.last().map(|entry| entry.cursor)
                        != old.transcript.entries.last().map(|entry| entry.cursor)
                    || new.settings_evidence != old.settings_evidence
                    || new.effective_approval_mode != old.effective_approval_mode
                    || !new.model.same_owner(&old.model)
                    || !new.resources.same_owner(&old.resources)
                    || !new.jobs.same_owner(&old.jobs)
                    || !new.workflows.same_owner(&old.workflows)
                    || !new.goal.same_owner(&old.goal)
            }
            Running => {
                if !new.inbound.same_owner(&old.inbound) {
                    return true;
                }
                let Some(output) = attempt.in_flight.as_ref() else {
                    return false;
                };
                let prior = before
                    .and_then(|prior| prior.in_flight.as_ref())
                    .filter(|old| old.message_id == output.message_id);
                let visible = |block: &InFlightBlock| match block {
                    InFlightBlock::ToolCall { .. } => false,
                    InFlightBlock::Text { text, .. }
                    | InFlightBlock::Reasoning { text, .. }
                    | InFlightBlock::Refusal { text, .. } => !text.is_empty(),
                };
                output.blocks.iter().enumerate().any(|(i, block)| {
                    visible(block) && !prior.and_then(|old| old.blocks.get(i)).is_some_and(visible)
                })
            }
        }
    }

    pub(crate) fn subscribe(
        &mut self,
        after_cursor: ViewCursor,
    ) -> Result<(u64, Arc<Notify>), ViewError> {
        if self.exhausted {
            return Err(ViewError::ProjectionExhausted);
        }
        if let Some(message) = &self.read_failure {
            return Err(ViewError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        if after_cursor > self.cursor {
            return Err(ViewError::InvalidRequest {
                message: "view version exceeds the published version".into(),
            });
        }
        let subscriber_id = self.next_subscriber_id;
        self.next_subscriber_id = self
            .next_subscriber_id
            .checked_add(1)
            .ok_or(ViewError::ProjectionExhausted)?;
        let notify = Arc::new(Notify::new());
        self.subscribers.push(Subscriber {
            id: subscriber_id,
            consumed: after_cursor,
            coalescing: false,
            notify: notify.clone(),
        });
        Ok((subscriber_id, notify))
    }

    #[cfg(test)]
    pub(crate) fn poll_subscriber(&mut self, subscriber_id: u64) -> SubscriberPoll {
        self.poll_display(subscriber_id, Delivery::Native)
    }

    pub(crate) fn poll_display(
        &mut self,
        subscriber_id: u64,
        delivery: Delivery,
    ) -> SubscriberPoll {
        if self.exhausted {
            return SubscriberPoll::Exhausted;
        }
        let Some(index) = self
            .subscribers
            .iter()
            .position(|subscriber| subscriber.id == subscriber_id)
        else {
            return SubscriberPoll::Closed;
        };
        let subscriber = &mut self.subscribers[index];
        let consumed = subscriber.consumed;
        if let Some(message) = &self.read_failure {
            return SubscriberPoll::Unavailable {
                message: message.clone(),
            };
        }
        if delivery != Delivery::BeforeDeadline {
            subscriber.coalescing = false;
        }
        if subscriber.coalescing || consumed >= self.cursor {
            return SubscriberPoll::Pending;
        }
        if let Some(seed) = self.visible_seed()
            && seed.snapshot.shutting_down
            && seed.read_domains.is_some()
            && seed.display.get().is_none()
        {
            return SubscriberPoll::Preparing(Arc::clone(seed));
        }
        let subscriber = &mut self.subscribers[index];
        subscriber.coalescing = delivery != Delivery::Native;
        subscriber.consumed = self.cursor;
        let target = self.checkpoint_seed();
        if self
            .seed_ring
            .back()
            .is_none_or(|back| back.cursor != target.cursor)
        {
            self.record_seed(Arc::clone(&target));
        }
        let base = (consumed.get() > 0)
            .then(|| {
                self.seed_ring
                    .iter()
                    .find(|seed| seed.cursor == consumed)
                    .cloned()
            })
            .flatten();
        SubscriberPoll::Deliver { base, target }
    }

    pub(crate) fn remove_subscriber(&mut self, subscriber_id: u64) {
        if let Some(index) = self
            .subscribers
            .iter()
            .position(|subscriber| subscriber.id == subscriber_id)
        {
            self.subscribers.swap_remove(index);
        }
    }

    #[cfg(test)]
    pub(crate) fn cursor(&self) -> ViewCursor {
        self.cursor
    }

    #[cfg(test)]
    pub(crate) fn force_cursor_for_test(&mut self, value: u64) {
        self.cursor = ViewCursor::new(value);
    }

    pub(crate) fn base_snapshot(&self) -> &SharedSnapshot {
        self.published_seed
            .as_ref()
            .map_or(&self.snapshot, |seed| &seed.snapshot)
    }

    #[cfg(test)]
    pub(crate) fn snapshot_ref(&self) -> &SharedSnapshot {
        self.visible_seed()
            .map_or(&self.snapshot, |seed| &seed.snapshot)
    }

    pub(crate) fn base_snapshot_checked(&self) -> Result<&SharedSnapshot, ViewError> {
        if self.exhausted {
            return Err(ViewError::ProjectionExhausted);
        }
        if let Some(message) = &self.read_failure {
            return Err(ViewError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        Ok(self.base_snapshot())
    }

    #[cfg(test)]
    pub(crate) fn probe_snapshot_enter(&self) {
        if let Some(probe) = &self.probe {
            probe.snapshot_enter();
        }
    }
}
