use super::SharedSnapshot;
use super::{
    Arc, Notify, RuntimeClientCursor, RuntimeClientError, RuntimeClientProjection,
    RuntimeClientProtocolEvent, Subscriber, SubscriberPoll,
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
    pub(super) fn earliest_serviceable(&self) -> RuntimeClientCursor {
        match self.replay.front() {
            Some((cursor, _)) => RuntimeClientCursor::new(cursor.get().saturating_sub(1)),
            None => self.cursor,
        }
    }

    /// Registers a subscriber consuming from `after_cursor` and returns its
    /// registration identity and wakeup handle.
    ///
    /// No events are copied into the subscriber: the bounded replay ring is
    /// the one retained backlog and the subscriber is a cursor into it.
    /// Serviceability is checked at registration under the caller's
    /// synchronization boundary, so a resume after a serviceable cursor has
    /// no gap and an expired cursor fails explicitly with
    /// `resync_required`.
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
        let earliest = self.earliest_serviceable();
        if after_cursor > self.cursor || after_cursor < earliest {
            return Err(RuntimeClientError::ResyncRequired {
                after_cursor,
                earliest_serviceable: earliest,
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
            bases: super::publication::DeliveryBases::default(),
            notify: notify.clone(),
        });
        // A subscriber registered behind the current cursor already has
        // retained work: arm its first wakeup so a parked consumer never
        // waits for the next publication to observe the existing gap.
        if after_cursor < self.cursor {
            notify.notify_one();
        }
        Ok((subscriber_id, notify))
    }

    pub(crate) fn poll_subscriber(&mut self, subscriber_id: u64) -> SubscriberPoll {
        if self.exhausted {
            return SubscriberPoll::Exhausted;
        }
        let earliest = self.earliest_serviceable();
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
        if consumed < earliest {
            return SubscriberPoll::Lagged {
                after_cursor: consumed,
                earliest_serviceable: earliest,
            };
        }
        let wanted = consumed.get().checked_add(1);
        let Some((cursor, event)) = wanted
            .and_then(|wanted| wanted.checked_sub(self.replay.front()?.0.get()))
            .and_then(|offset| usize::try_from(offset).ok())
            .and_then(|index| self.replay.get(index))
            .filter(|(cursor, _)| Some(cursor.get()) == wanted)
        else {
            return SubscriberPoll::Lagged {
                after_cursor: consumed,
                earliest_serviceable: earliest,
            };
        };
        let Some(event) = subscriber.bases.delivery(event) else {
            return SubscriberPoll::Unavailable {
                message: "native replay baseline unavailable".into(),
            };
        };
        subscriber.consumed = *cursor;
        SubscriberPoll::Event(RuntimeClientProtocolEvent {
            cursor: *cursor,
            event,
        })
    }

    pub(crate) fn remove_subscriber(&mut self, subscriber_id: u64) {
        if let Some(index) = self
            .subscribers
            .iter()
            .position(|subscriber| subscriber.id == subscriber_id)
        {
            let subscriber = self.subscribers.remove(index);
            subscriber.notify.notify_one();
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
    pub(crate) fn replay_len(&self) -> usize {
        self.replay.len()
    }

    #[cfg(test)]
    pub(crate) fn probe_snapshot_enter(&self) {
        if let Some(probe) = &self.probe {
            probe.snapshot_enter();
        }
    }
}
