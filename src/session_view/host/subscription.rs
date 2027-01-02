use super::super::projection::{CheckpointSeed, Delivery};
use super::{
    Arc, AttachmentId, ClientInner, SubscriberPoll, SubscriptionInner, ViewCursor, ViewDelivery,
    ViewError, ViewSubscription,
};
use crate::runtime::observation::ConversationObservation;

impl Drop for SubscriptionInner {
    fn drop(&mut self) {
        if let Some(host) = self.host.upgrade() {
            let mut state = host.state.lock().expect("native projection lock");
            state.projection.remove_subscriber(self.subscriber_id);
        }
    }
}
impl core::fmt::Debug for ViewSubscription {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ViewSubscription")
            .field("subscriber_id", &self.inner.subscriber_id)
            .finish()
    }
}

impl ClientInner {
    pub(crate) async fn observe_view(
        self: &Arc<Self>,
        attachment_id: &AttachmentId,
        after_cursor: ViewCursor,
    ) -> Result<Option<Arc<crate::session_view::checkpoint::ViewCheckpoint>>, ViewError> {
        let subscription = self.subscribe_view(attachment_id, after_cursor)?;
        let delivery =
            tokio::time::timeout(std::time::Duration::from_secs(10), subscription.next()).await;
        let view = match delivery {
            Ok(ViewDelivery::View { view, .. } | ViewDelivery::Delta { view, .. }) => Some(view),
            Err(_) | Ok(ViewDelivery::Pending) => None,
            Ok(ViewDelivery::Unavailable { message }) => {
                return Err(ViewError::ObservationUnavailable { message });
            }
            Ok(ViewDelivery::Exhausted) => return Err(ViewError::ProjectionExhausted),
            Ok(ViewDelivery::Closed) => {
                return Err(ViewError::ObservationUnavailable {
                    message: "native observation source ended".into(),
                });
            }
        };
        Ok(view)
    }

    pub(crate) fn subscription_journal_frontier(&self) -> u64 {
        self.pending.committed_journal_frontier()
    }

    pub(crate) fn subscribe_view(
        self: &Arc<Self>,
        attachment_id: &AttachmentId,
        after_cursor: ViewCursor,
    ) -> Result<ViewSubscription, ViewError> {
        self.ensure_worker();
        let mut state = self.state.lock().expect("native projection lock");
        let previous_subscriber = state
            .attachments
            .get(attachment_id)
            .ok_or(ViewError::NotAttached)?
            .subscriber_id;
        let (subscriber_id, notify) = state.projection.subscribe(after_cursor)?;
        if let Some(previous) = previous_subscriber {
            state.projection.remove_subscriber(previous);
        }
        let registration = state
            .attachments
            .get_mut(attachment_id)
            .expect("admitted attachment");
        registration
            .view
            .get_or_insert_with(|| self.read_store.mount_view());
        registration.subscriber_id = Some(subscriber_id);
        drop(state);
        self.pending
            .push(ConversationObservation::JournalSourceReady);
        Ok(ViewSubscription {
            inner: Arc::new(SubscriptionInner {
                auxiliary: self
                    .runtime
                    .as_ref()
                    .map(crate::runtime::driver::SessionDriver::external_auxiliary)
                    .and_then(|service| service.auxiliary_subscribe()),
                host: Arc::downgrade(self),
                subscriber_id,
                notify,
            }),
        })
    }

    pub(crate) fn subscription_superseded(
        &self,
        attachment_id: &AttachmentId,
        observed: &ViewSubscription,
    ) -> bool {
        if !std::ptr::eq(self, observed.inner.host.as_ptr()) {
            return false;
        }
        let state = self.state.lock().expect("native projection lock");
        state
            .attachments
            .get(attachment_id)
            .and_then(|attachment| attachment.subscriber_id)
            .is_some_and(|current| current != observed.inner.subscriber_id)
    }
}

impl ViewSubscription {
    pub(crate) async fn next_auxiliary(
        &self,
    ) -> rustx_transcript::runtime::auxiliary::observer::AuxiliarySegment {
        match &self.inner.auxiliary {
            Some(auxiliary) => auxiliary.next().await,
            None => std::future::pending().await,
        }
    }
    /// Whether two handles share one projection registration.
    ///
    /// A re-subscription installs a *new* registration and closes the previous
    /// one. A consumer parked on the previous handle therefore observes
    /// [`ViewDelivery::Closed`], which means "this registration was replaced",
    /// not "this attachment ended". Only identity can tell those apart.
    #[must_use]
    pub fn same_registration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    fn poll(
        &self,
        delivery: Delivery,
    ) -> Result<ViewDelivery, (Arc<ClientInner>, Arc<CheckpointSeed>)> {
        let Some(host) = self.inner.host.upgrade() else {
            return Ok(ViewDelivery::Closed);
        };
        let mut state = host.state.lock().expect("native projection lock");
        let projection = &mut state.projection;
        let polled = projection.poll_display(self.inner.subscriber_id, delivery);
        // An interrupt can clear coalescing before the poll. Consuming a dirty
        // view releases its read even when no further publication will arrive.
        let refresh =
            matches!(polled, SubscriberPoll::Deliver { .. }) && projection.display_read_dirty();
        drop(state);
        if refresh {
            host.pending
                .push(ConversationObservation::JournalSourceReady);
        }
        Ok(match polled {
            SubscriberPoll::Preparing(seed) => return Err((host, seed)),
            SubscriberPoll::Deliver { base, target } => match target.delivery(base.as_deref()) {
                Ok(delivery) => delivery,
                Err(error) => ViewDelivery::Unavailable {
                    message: format!("{error:?}"),
                },
            },
            SubscriberPoll::Pending => ViewDelivery::Pending,
            SubscriberPoll::Closed => ViewDelivery::Closed,
            SubscriberPoll::Unavailable { message } => ViewDelivery::Unavailable { message },
            SubscriberPoll::Exhausted => ViewDelivery::Exhausted,
        })
    }

    /// Waits for a newer view or the end of the registration.
    pub async fn next(&self) -> ViewDelivery {
        self.next_after(Delivery::Native).await
    }

    pub(crate) async fn next_display(&self, frame: Option<tokio::time::Instant>) -> ViewDelivery {
        if let Some(deadline) = frame
            && deadline > tokio::time::Instant::now()
            && let Ok(delivery) =
                tokio::time::timeout_at(deadline, self.next_after(Delivery::BeforeDeadline)).await
        {
            return delivery;
        }
        self.next_after(Delivery::Display).await
    }

    async fn next_after(&self, delivery: Delivery) -> ViewDelivery {
        loop {
            match self.poll(delivery) {
                Err((host, seed)) => seed.prepare_frozen_head(&host.store).await,
                Ok(ViewDelivery::Pending) => self.inner.notify.notified().await,
                Ok(delivery) => return delivery,
            }
        }
    }

    /// Polls for the next delivery without waiting.
    #[must_use]
    pub fn try_next(&self) -> ViewDelivery {
        loop {
            match self.poll(Delivery::Native) {
                Err((host, seed)) => seed.load_frozen_head(host.store.as_ref()),
                Ok(delivery) => return delivery,
            }
        }
    }
}
