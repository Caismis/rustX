use super::SharedSnapshot;
use super::{
    Arc, Notify, RuntimeClientCursor, RuntimeClientError, RuntimeClientProjection, Subscriber,
    SubscriberPoll,
};

impl Drop for Subscriber {
    fn drop(&mut self) {
        // Wake a parked receiver on removal or destruction of the projection.
        // The receiver holds only a weak host reference and observes Closed.
        self.notify.notify_waiters();
        self.notify.notify_one();
    }
}

impl RuntimeClientProjection {
    pub(crate) fn subscribe(
        &mut self,
        after_cursor: RuntimeClientCursor,
    ) -> Result<(u64, Arc<Notify>), RuntimeClientError> {
        if self.exhausted {
            return Err(RuntimeClientError::ProjectionExhausted);
        }
        if let Some(message) = &self.read_failure {
            return Err(RuntimeClientError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        if after_cursor > self.cursor {
            return Err(RuntimeClientError::InvalidRequest {
                message: "view version exceeds the published version".into(),
            });
        }
        let subscriber_id = self.next_subscriber_id;
        self.next_subscriber_id = self
            .next_subscriber_id
            .checked_add(1)
            .ok_or(RuntimeClientError::ProjectionExhausted)?;
        let notify = Arc::new(Notify::new());
        self.subscribers.push(Subscriber {
            id: subscriber_id,
            consumed: after_cursor,
            notify: notify.clone(),
        });
        Ok((subscriber_id, notify))
    }

    pub(crate) fn poll_subscriber(&mut self, subscriber_id: u64) -> SubscriberPoll {
        if self.exhausted {
            return SubscriberPoll::Exhausted;
        }
        let Some(subscriber) = self
            .subscribers
            .iter_mut()
            .find(|subscriber| subscriber.id == subscriber_id)
        else {
            return SubscriberPoll::Closed;
        };
        let consumed = subscriber.consumed;
        if let Some(message) = &self.read_failure {
            return SubscriberPoll::Unavailable {
                message: message.clone(),
            };
        }
        if consumed >= self.cursor {
            return SubscriberPoll::Pending;
        }
        if let Some(seed) = &self.published_seed
            && seed.snapshot.shutting_down
            && seed.read_domains.is_some()
            && seed.display.get().is_none()
        {
            return SubscriberPoll::Preparing(Arc::clone(seed));
        }
        subscriber.consumed = self.cursor;
        SubscriberPoll::View(self.checkpoint_seed())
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
    pub(crate) fn cursor(&self) -> RuntimeClientCursor {
        self.cursor
    }

    #[cfg(test)]
    pub(crate) fn force_cursor_for_test(&mut self, value: u64) {
        self.cursor = RuntimeClientCursor::new(value);
    }

    pub(crate) fn snapshot_ref(&self) -> &SharedSnapshot {
        self.published_seed
            .as_ref()
            .map_or(&self.snapshot, |seed| &seed.snapshot)
    }

    pub(crate) fn snapshot_ref_checked(&self) -> Result<&SharedSnapshot, RuntimeClientError> {
        if self.exhausted {
            return Err(RuntimeClientError::ProjectionExhausted);
        }
        if let Some(message) = &self.read_failure {
            return Err(RuntimeClientError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        Ok(self.snapshot_ref())
    }

    #[cfg(test)]
    pub(crate) fn probe_snapshot_enter(&self) {
        if let Some(probe) = &self.probe {
            probe.snapshot_enter();
        }
    }
}
