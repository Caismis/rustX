use super::{
    AttemptId, ContentBlockIndex, PublicationFrame, RuntimeClientCursor, RuntimeClientError,
    RuntimeClientProjection,
};
use crate::runtime_client::checkpoint::RuntimeClientCheckpoint;
use std::sync::Arc;

impl super::CheckpointSeed {
    pub(crate) fn prepare_frozen_head(
        self: &Arc<Self>,
        store: &Arc<dyn crate::durable::ConversationStore>,
    ) -> impl std::future::Future<Output = ()> + use<> {
        use futures_util::FutureExt as _;
        self.frozen_head
            .get_or_init(|| {
                let store = Arc::clone(store);
                let seed = Arc::downgrade(self);
                async move {
                    let Some(view) = seed.upgrade() else {
                        return;
                    };
                    if let Err(error) =
                        tokio::task::spawn_blocking(move || view.load_frozen_head(store.as_ref()))
                            .await
                        && let Some(seed) = seed.upgrade()
                    {
                        let _ = seed
                            .display
                            .set(Err(RuntimeClientError::ObservationUnavailable {
                                message: error.to_string(),
                            }));
                    }
                }
                .boxed()
                .shared()
            })
            .clone()
    }

    pub(crate) fn load_frozen_head(&self, store: &dyn crate::durable::ConversationStore) {
        let _ = self
            .display
            .get_or_init(|| self.checkpoint_with_read_domains(store).map(Arc::new));
    }

    pub(crate) fn display(&self) -> Result<Arc<RuntimeClientCheckpoint>, RuntimeClientError> {
        self.display
            .get_or_init(|| self.checkpoint_candidate().map(Arc::new))
            .clone()
    }
}

impl RuntimeClientProjection {
    pub(crate) fn prepare_publication_frontier(
        &mut self,
        receipt: &crate::publication::PublicationFrameReceipt,
    ) {
        let Some(revision) = receipt.sequence.checked_add(1) else {
            self.mark_observation_unavailable("native publication revision unavailable".into());
            return;
        };
        self.live_revision = revision;
        self.live_block_total = receipt.block_total;
        self.live_tool_total = receipt.tool_total;
        self.live_block_ordinal = receipt.block_ordinal;
        self.live_tool_ordinal = receipt.tool_ordinal;
    }

    pub(crate) fn prepare_publication_content(
        &mut self,
        evidence: Vec<super::super::checkpoint::PreparedPublicationContent>,
    ) {
        self.prepared_publication_content = evidence;
    }

    pub(super) fn observed_structural_content(
        &mut self,
        attempt: &AttemptId,
        frame: &PublicationFrame,
        block_index: ContentBlockIndex,
        component: crate::observation::content::PublicationContentComponent,
    ) -> Option<crate::observation::content::ContentRef> {
        let index = self
            .prepared_publication_content
            .iter()
            .position(|evidence| {
                !evidence.suffix
                    && evidence.stream_id == frame.stream_id
                    && evidence.block_index == block_index
                    && evidence.revision == frame.sequence + 1
                    && evidence.component == component
            })?;
        let evidence = self.prepared_publication_content.remove(index);
        let start = self.publication_start.as_ref()?;
        let reference = crate::observation::content::ContentRef {
            conversation_id: self.snapshot.conversation_id.clone(),
            source: crate::observation::content::ContentSource::LivePublicationPrefix {
                component,
                stream_id: frame.stream_id.clone(),
                message_id: frame.message_id.clone(),
                attempt_id: attempt.clone(),
                turn_id: start.turn_id.clone(),
                publication_request_id: start.request_id.clone(),
                block_index,
            },
            representation: evidence.representation,
            content_revision: evidence.revision,
            readable_end: evidence.readable_end,
        };
        let key = (
            frame.stream_id.clone(),
            block_index,
            reference.representation.key(),
            reference.source.key().0,
        );
        if (self.live_block_ordinal.is_none_or(|position| position < 32)
            || self.live_tool_ordinal.is_some_and(|position| position < 32))
            && (self.live_frontiers.contains_key(&key) || self.live_frontiers.len() < 192)
        {
            self.live_frontiers.insert(key, reference.clone());
        }
        Some(reference)
    }

    pub(super) fn content_advanced(
        &mut self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
        block_index: ContentBlockIndex,
        suffix: &str,
        representation: crate::observation::content::ContentRepresentation,
    ) -> bool {
        let start = self
            .publication_start
            .as_ref()
            .expect("committed frame belongs to an opened stream");
        assert_eq!(
            start.stream_id, frame.stream_id,
            "publication source identity"
        );
        let key = (
            frame.stream_id.clone(),
            block_index,
            representation.key(),
            "live",
        );
        let prepared = self
            .prepared_publication_content
            .iter()
            .position(|evidence| {
                evidence.suffix
                    && evidence.stream_id == frame.stream_id
                    && evidence.block_index == block_index
                    && evidence.revision == frame.sequence + 1
                    && evidence.representation == representation
            })
            .map(|index| self.prepared_publication_content.remove(index));
        let previous = self
            .live_frontiers
            .get(&key)
            .map_or(0, |frontier| frontier.readable_end);
        let end_length = match prepared {
            Some(evidence) if evidence.base_length.is_some() => evidence.readable_end,
            evidence => previous
                .checked_add(evidence.map_or(suffix.len() as u64, |evidence| evidence.readable_end))
                .expect("publication frontier"),
        };
        let content_ref = crate::observation::content::ContentRef {
            conversation_id: self.snapshot.conversation_id.clone(),
            source: crate::observation::content::ContentSource::LivePublicationPrefix {
                component: crate::observation::content::PublicationContentComponent::Payload,
                stream_id: frame.stream_id.clone(),
                message_id: frame.message_id.clone(),
                attempt_id: attempt_id.clone(),
                turn_id: start.turn_id.clone(),
                publication_request_id: start.request_id.clone(),
                block_index,
            },
            representation,
            content_revision: frame
                .sequence
                .checked_add(1)
                .expect("frame revision overflow"),
            readable_end: end_length,
        };
        if (self.live_block_ordinal.is_none_or(|position| position < 32)
            || self.live_tool_ordinal.is_some_and(|position| position < 32))
            && (self.live_frontiers.contains_key(&key) || self.live_frontiers.len() < 192)
        {
            self.live_frontiers.insert(key, content_ref.clone());
        }
        true
    }

    pub(crate) fn begin_publication(&mut self) {
        assert!(!self.batch.staging);
        self.batch.staging = true;
    }

    pub(crate) fn finish_publication(&mut self) {
        self.batch.staging = false;
        if self.exhausted || self.native_source_pending() {
            return;
        }
        let advanced = self.source_cut.is_some()
            && self.validate_source_prefix().is_ok()
            && self.published_seed.as_ref().is_some_and(|published| {
                published.read_cut.source_cut.is_none()
                    || published.read_cut.through != self.read_through
                    || published.source_cut != self.source_cut
            });
        if !self.batch.changed && !advanced {
            return;
        }
        self.batch.changed = false;
        let Some(next) = self.cursor.get().checked_add(1) else {
            self.publication_failed(&RuntimeClientError::ProjectionExhausted);
            return;
        };
        self.cursor = RuntimeClientCursor::new(next);
        self.initialize_publication_view();
        self.wake_subscribers();
    }

    pub(super) fn publish(&mut self) {
        self.batch.changed = true;
        if !self.batch.staging {
            self.finish_publication();
        }
    }

    pub(crate) fn publication_failed(&mut self, error: &RuntimeClientError) {
        if matches!(error, RuntimeClientError::ProjectionExhausted) {
            self.exhausted = true;
            self.wake_subscribers();
        } else {
            self.mark_observation_unavailable(format!("{error:?}"));
        }
    }

    pub(super) fn wake_subscribers(&self) {
        for subscriber in &self.subscribers {
            subscriber.notify.notify_one();
        }
    }

    #[cfg(test)]
    pub(super) fn probe_publish_enter(&self) {
        if let Some(probe) = &self.probe {
            probe.publish_enter();
        }
    }
}
