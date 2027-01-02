use super::{
    CheckpointSeed, ForegroundToolExecution, ForegroundToolState, InFlightBlock, LiveProjection,
    PublicationFrame, PublicationPayload, ViewCursor, ViewError, inline_prefix,
};
use crate::session_view::checkpoint::ViewCheckpoint;
use rustx_observation::content::{
    CanonicalContentLocator, ContentSource, PublicationContentComponent,
};
use rustx_session::stream::ReleasedOutput;
use std::sync::Arc;
use std::sync::OnceLock;

impl super::CheckpointSeed {
    pub(crate) fn prepare_frozen_head(
        self: &Arc<Self>,
        store: &Arc<rustx_session::SessionReader>,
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
                        let _ = seed.display.set(Err(ViewError::ObservationUnavailable {
                            message: error.to_string(),
                        }));
                    }
                }
                .boxed()
                .shared()
            })
            .clone()
    }

    pub(crate) fn load_frozen_head(&self, store: &rustx_session::SessionReader) {
        let _ = self
            .display
            .get_or_init(|| self.checkpoint_with_read_domains_with_eviction(store).map(|(v, e)| (Arc::new(v), e)));
    }

    pub(crate) fn display_with_eviction(&self) -> Result<(Arc<ViewCheckpoint>, bool), ViewError> {
        self.display
            .get_or_init(|| self.checkpoint_candidate_with_eviction().map(|(v, e)| (Arc::new(v), e)))
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn display(&self) -> Result<Arc<ViewCheckpoint>, ViewError> {
        self.display_with_eviction().map(|(view, _)| view)
    }

    pub(crate) fn encoded_view(&self, view: &ViewCheckpoint) -> Result<Arc<str>, ViewError> {
        self.encoded_view
            .get_or_init(|| {
                crate::app_server::wire::encode_view_checkpoint(view).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::FileTooLarge {
                        ViewError::ObservationUnavailable {
                            message: "current view exceeds the transport frame limit".into(),
                        }
                    } else {
                        ViewError::ObservationUnavailable {
                            message: error.to_string(),
                        }
                    }
                })
            })
            .clone()
    }

    pub(crate) fn delivery(
        &self,
        base: Option<&CheckpointSeed>,
    ) -> Result<super::super::host::ViewDelivery, ViewError> {
        const MAX_CACHED_DELTAS: usize = 8;
        const LAZY_FULL_CHECK_BYTES: usize = 12_288;
        let (target_view, target_evicted) = self.display_with_eviction()?;
        if let Some(base_seed) = base
            && !target_evicted
            && base_seed.cursor.get() > 0
            && let Some(Ok((base_view, false))) = base_seed.display.get()
        {
            if let Some((_, cached)) = self
                .encoded_deltas
                .lock()
                .expect("encoded deltas cache")
                .iter()
                .find(|(cursor, _)| *cursor == base_seed.cursor)
                .cloned()
            {
                return Ok(match cached {
                    Some(entry) => super::super::host::ViewDelivery::Delta {
                        delta: Arc::clone(&entry.delta),
                        encoded_delta: Arc::clone(&entry.encoded),
                        view: target_view,
                    },
                    None => super::super::host::ViewDelivery::View {
                        encoded_view: self.encoded_view(&target_view)?,
                        view: target_view,
                    },
                });
            }
            let delta = Arc::new(super::super::delta::ViewDelta::build(
                base_view,
                &target_view,
                base_seed,
                self,
            ));
            let entry = match crate::app_server::wire::encode_view_delta(&delta) {
                Ok(encoded) => {
                    let keep = if delta.is_incremental()
                        && encoded.len() < LAZY_FULL_CHECK_BYTES
                        && self.encoded_view.get().is_none()
                    {
                        true
                    } else {
                        let encoded_view = self.encoded_view(&target_view)?;
                        encoded.len() < encoded_view.len()
                    };
                    keep.then(|| {
                        Arc::new(super::EncodedDeltaEntry {
                            delta,
                            encoded,
                        })
                    })
                }
                Err(_) => None,
            };
            let mut cache = self.encoded_deltas.lock().expect("encoded deltas cache");
            if let Some((_, existing)) = cache.iter().find(|(cursor, _)| *cursor == base_seed.cursor)
            {
                return Ok(if let Some(entry) = existing {
                    super::super::host::ViewDelivery::Delta {
                        delta: Arc::clone(&entry.delta),
                        encoded_delta: Arc::clone(&entry.encoded),
                        view: target_view,
                    }
                } else {
                    drop(cache);
                    super::super::host::ViewDelivery::View {
                        encoded_view: self.encoded_view(&target_view)?,
                        view: target_view,
                    }
                });
            }
            if cache.len() >= MAX_CACHED_DELTAS {
                cache.remove(0);
            }
            cache.push((base_seed.cursor, entry.clone()));
            drop(cache);
            if let Some(entry) = entry {
                return Ok(super::super::host::ViewDelivery::Delta {
                    delta: Arc::clone(&entry.delta),
                    encoded_delta: Arc::clone(&entry.encoded),
                    view: target_view,
                });
            }
        }
        let encoded_view = self.encoded_view(&target_view)?;
        Ok(super::super::host::ViewDelivery::View {
            view: target_view,
            encoded_view,
        })
    }
}

#[derive(Clone)]
pub(super) struct LiveFrame {
    pub(super) output: ReleasedOutput,
    pub(super) through: u64,
}

pub(super) struct PublishedOutput {
    frame: LiveFrame,
    cursor: ViewCursor,
    pub(super) attempt_revision: u64,
    pub(super) ready: OnceLock<Arc<CheckpointSeed>>,
}

impl PublishedOutput {
    pub(super) fn stamp(&self, cut: &mut crate::observation::cut::ViewSources) {
        if let Some(live) = &mut cut.live {
            live.revision = self.frame.through;
        }
        cut.domain_revisions
            .insert("attempt".into(), self.attempt_revision);
    }

    fn seed<'a>(&'a self, base: &CheckpointSeed) -> &'a Arc<CheckpointSeed> {
        self.ready.get_or_init(|| {
            let mut seed = base.clone();
            seed.frozen_head = OnceLock::new();
            seed.display = OnceLock::new();
            seed.encoded_view = OnceLock::new();
            seed.encoded_deltas = Arc::default();
            seed.cursor = self.cursor;
            seed.live_revision = self.frame.through;
            self.stamp(&mut seed.read_cut);
            if let Err(error) = seed.install_output(&self.frame) {
                seed.journal_failure = true;
                let _ = seed.display.set(Err(ViewError::ObservationUnavailable {
                    message: error.to_string(),
                }));
            }
            seed.prepared = super::prepared_capture::PreparedCaptures::inherit(&seed, Some(base));
            Arc::new(seed)
        })
    }
}

impl CheckpointSeed {
    fn install_output(&mut self, frame: &LiveFrame) -> Result<(), rustx_session::StoreError> {
        const LIMIT: usize = 32;
        let Some(attempt) = self.snapshot.attempt.as_mut() else {
            return Ok(());
        };
        let Some(flight) = attempt.in_flight.as_mut() else {
            return Ok(());
        };
        let head = frame
            .output
            .head(frame.through, LIMIT, super::in_flight::LIVE_PREVIEW_BYTES)?;
        self.live_block_total = head.blocks as u64;
        self.live_tool_total = head.tools as u64;
        for row in head.rows {
            let block_index = row.index;
            let mut metadata = None;
            for reference in row.content {
                if matches!(
                    &reference.source,
                    ContentSource::LivePublicationPrefix {
                        component: PublicationContentComponent::BlockMetadata,
                        ..
                    }
                ) {
                    metadata = Some(reference.clone());
                }
                self.live_frontiers.insert(
                    (
                        row.opened.stream_id.clone(),
                        block_index,
                        reference.representation.key(),
                        reference.source.key().0,
                    ),
                    reference,
                );
            }
            let block = match &row.opened.payload {
                PublicationPayload::TextSuffix { .. } => InFlightBlock::Text {
                    block_index,
                    text: row.preview,
                },
                PublicationPayload::ReasoningSuffix { .. } => InFlightBlock::Reasoning {
                    block_index,
                    text: row.preview,
                },
                PublicationPayload::RefusalSuffix { .. } => InFlightBlock::Refusal {
                    block_index,
                    text: row.preview,
                },
                PublicationPayload::ProposedToolCallStarted { .. } => {
                    let Some(slot) = row
                        .tool_ordinal
                        .and_then(|ordinal| usize::try_from(ordinal).ok())
                        .and_then(|index| attempt.foreground.get_mut(index))
                    else {
                        continue;
                    };
                    slot.metadata_ref.clone_from(&metadata);
                    slot.assembly_complete = row.assembled;
                    let (ForegroundToolState::Assembled { arguments }
                    | ForegroundToolState::Running { arguments, .. }
                    | ForegroundToolState::Settled { arguments, .. }) = &mut slot.state;
                    arguments.clone_from(&row.preview);
                    InFlightBlock::ToolCall {
                        block_index,
                        call_id: slot.call_id.clone(),
                        metadata_ref: metadata,
                        tool_id: slot.tool_id.clone(),
                        name: slot.name.clone(),
                        arguments: row.preview,
                    }
                }
                PublicationPayload::ProposedToolCallCompleted { .. }
                | PublicationPayload::ProposedToolCallArgumentsSuffix { .. }
                | PublicationPayload::TerminalOnly => continue,
            };
            if row.ordinal < LIMIT {
                flight.blocks.push(block);
            }
        }
        Ok(())
    }
}

impl LiveProjection {
    #[cfg(test)]
    pub(crate) fn output_work(&self) -> Option<(u64, usize, bool)> {
        self.published_output.as_ref().map(|output| {
            (
                output.frame.through,
                output.frame.output.indexed_frames(),
                output.ready.get().is_some(),
            )
        })
    }

    pub(super) fn visible_seed(&self) -> Option<&Arc<CheckpointSeed>> {
        let base = self.published_seed.as_ref()?;
        Some(
            self.published_output
                .as_ref()
                .map_or(base, |output| output.seed(base)),
        )
    }

    pub(super) fn publish_output(&mut self) {
        self.published_output = self.live.as_ref().map(|frame| PublishedOutput {
            frame: frame.clone(),
            cursor: self.cursor,
            attempt_revision: self.domain_revision("attempt"),
            ready: OnceLock::new(),
        });
    }

    fn register_proposal(&mut self, frame: &PublicationFrame) -> bool {
        let PublicationPayload::ProposedToolCallStarted { block_index, call } = &frame.payload
        else {
            return false;
        };
        let Some(attempt) = self.snapshot.attempt.as_mut() else {
            return false;
        };
        if attempt.foreground.len() >= 32 {
            return false;
        }
        attempt.foreground.push(ForegroundToolExecution {
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: CanonicalContentLocator::ByMessageId {
                    message_id: frame.message_id.clone(),
                },
                block_index: *block_index,
            },
            message_id: Some(frame.message_id.clone()),
            block_index: *block_index,
            call_id: crate::observation::tool::inline_call_id(&call.id),
            tool_id: crate::observation::tool::inline_tool_id(&call.tool_id),
            name: inline_prefix(&call.name),
            assembly_complete: false,
            state: ForegroundToolState::Assembled {
                arguments: String::new(),
            },
            metadata_ref: None,
            committed_result: None,
            committed_result_deferred: false,
            result_source: None,
            result_metadata_ref: None,
            code_mode: None,
        });
        true
    }

    pub(crate) fn release_frame(&mut self, frame: &PublicationFrame, output: &ReleasedOutput) {
        if self.exhausted {
            return;
        }
        let first_visible = match &frame.payload {
            PublicationPayload::TerminalOnly => return,
            PublicationPayload::TextSuffix {
                block_index,
                suffix,
            }
            | PublicationPayload::ReasoningSuffix {
                block_index,
                suffix,
            }
            | PublicationPayload::RefusalSuffix {
                block_index,
                suffix,
            } => (!suffix.is_empty()).then_some(*block_index),
            PublicationPayload::ProposedToolCallStarted { .. }
            | PublicationPayload::ProposedToolCallCompleted { .. }
            | PublicationPayload::ProposedToolCallArgumentsSuffix { .. } => None,
        };
        let interrupt = first_visible.is_some_and(|block| {
            if self.visible_blocks.len() >= 32 || self.visible_blocks.contains(&block) {
                return false;
            }
            self.visible_blocks.push(block);
            true
        });
        self.live = Some(LiveFrame {
            output: output.clone(),
            through: frame.sequence + 1,
        });
        if self.domain_revisions.advance_revision("attempt").is_none() {
            self.publication_failed(&ViewError::ProjectionExhausted);
            return;
        }
        if self.register_proposal(frame)
            || self.published_seed.is_none()
            || self.batch.staging
            || self.batch.changed
            || self.native_source_pending()
        {
            self.publish();
            return;
        }
        if self.advance_cursor() {
            self.publish_output();
            self.notify_views(interrupt);
        }
    }

    fn advance_cursor(&mut self) -> bool {
        let Some(next) = self.cursor.get().checked_add(1) else {
            self.publication_failed(&ViewError::ProjectionExhausted);
            return false;
        };
        self.cursor = ViewCursor::new(next);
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
            // Hydration can confirm the existing contents. Retire the read
            // request without inventing a new cursor or notifying a subscriber.
            if self.read_demand == super::ReadDemand::Current
                && self.read_failure.is_none()
                && self
                    .published_seed
                    .as_ref()
                    .is_some_and(|seed| seed.read_domains.is_some())
            {
                self.initialize_publication_view();
            }
            return;
        }
        self.batch.changed = false;
        if !self.advance_cursor() {
            return;
        }
        let interrupt = self.subscribers.iter().any(|s| s.coalescing)
            && self
                .published_seed
                .as_ref()
                .is_none_or(|previous| self.interrupts_display(previous));
        self.initialize_publication_view();
        self.notify_views(interrupt);
    }

    fn notify_views(&mut self, interrupt: bool) {
        if interrupt {
            self.wake_subscribers();
        } else {
            for subscriber in &self.subscribers {
                if !subscriber.coalescing {
                    subscriber.notify.notify_one();
                }
            }
        }
    }

    pub(super) fn publish(&mut self) {
        self.batch.changed = true;
        if !self.batch.staging {
            self.finish_publication();
        }
    }

    pub(crate) fn publication_failed(&mut self, error: &ViewError) {
        if matches!(error, ViewError::ProjectionExhausted) {
            self.exhausted = true;
            self.wake_subscribers();
        } else {
            self.mark_observation_unavailable(format!("{error:?}"));
        }
    }

    pub(super) fn wake_subscribers(&mut self) {
        for subscriber in &mut self.subscribers {
            subscriber.coalescing = false;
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
