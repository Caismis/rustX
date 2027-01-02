#[cfg(test)]
use super::AttemptId;
#[cfg(test)]
use super::ContentBlockIndex;
#[cfg(test)]
use super::ForegroundToolState;
#[cfg(test)]
use super::MessageId;
use super::ReadDemand;
use super::ReadDomainCut;
use super::prepared_attempt;
use super::prepared_capture;
use super::{Arc, CheckpointSeed, InboundDrainView, InboundItemView, LiveProjection, ViewError};

impl LiveProjection {
    pub(crate) fn set_inspection_frontier(&mut self, through: u64) {
        self.journal_through = through;
        self.read_through = through;
    }

    pub(crate) fn checkpoint_seed(&self) -> Arc<CheckpointSeed> {
        self.visible_seed()
            .map_or_else(|| Arc::new(self.capture_working_seed()), Arc::clone)
    }

    pub(super) fn capture_working_seed(&self) -> CheckpointSeed {
        self.capture_seed_at(self.working_read_cut())
    }

    pub(super) fn capture_seed_at(
        &self,
        read_cut: crate::observation::cut::ViewSources,
    ) -> CheckpointSeed {
        let mut seed = CheckpointSeed {
            preview: std::sync::OnceLock::new(),
            frozen_head: std::sync::OnceLock::new(),
            display: std::sync::OnceLock::new(),
            encoded_view: std::sync::OnceLock::new(),
            encoded_deltas: Arc::default(),
            prepared: prepared_capture::PreparedCaptures::default(),
            attempt_bindings: self
                .published_seed
                .as_ref()
                .map_or_else(prepared_capture::PreparedAttemptBindings::default, |seed| {
                    seed.attempt_bindings.clone()
                }),
            prepared_attempt: self
                .published_seed
                .as_ref()
                .map_or_else(prepared_attempt::PreparedAttemptItems::default, |seed| {
                    seed.prepared_attempt.clone()
                }),
            metadata_frontiers: prepared_capture::MetadataFrontiers::inherit(
                self.published_seed.as_deref(),
            ),
            metadata_arrays: self.published_seed.as_ref().map_or_else(
                super::checkpoint::metadata_fragment::MetadataArrays::default,
                |seed| seed.metadata_arrays.clone(),
            ),
            read_domains: (self.read_demand != ReadDemand::Current
                || self.snapshot.trace.read_cut.as_ref().is_some_and(|trace| {
                    trace.through != read_cut.through || trace.source_cut != read_cut.source_cut
                }))
            .then(|| ReadDomainCut {
                message_gap: self.message_gap,
                revision: self.read_revision,
                through: read_cut.through,
                source_cut: read_cut.source_cut.clone(),
            }),
            snapshot: self.snapshot.clone(),
            domain_sources: self.domain_sources.clone(),

            trace_head: self.trace_head.clone(),
            cursor: self.cursor,
            read_cut,
            exhausted: self.exhausted,
            journal_failure: self.source_state.journal_failure,
            source_pending: !self.source_state.source_layout_failure
                && !self.source_state.journal_failure
                && (self.native_source_pending()
                    || (self.source_state.source_unavailable && self.source_cut.is_some())),
            source_cut: self.source_cut.clone(),
            transcript_head: self.transcript_head.clone(),
            foreground_content: self.foreground_content.clone(),
            source_frontiers: self.source_frontiers.clone(),
            content_metadata: self.content_metadata.clone(),
            publication_start: self.publication_start.clone(),
            live_frontiers: imbl::OrdMap::new(),
            live_revision: self.live.as_ref().map_or(0, |frame| frame.through),
            live_block_total: 0,
            live_tool_total: 0,
            canonical_foreground: self.canonical_foreground.clone(),
        };
        // Until the first reader arrives there is no encoding to invalidate.
        if let Some(previous) = self.published_seed.as_deref()
            && previous.prepared.initialized()
        {
            seed.prepared = prepared_capture::PreparedCaptures::inherit(&seed, Some(previous));
        }
        seed
    }

    pub(crate) fn checkpoint_candidate(
        &self,
    ) -> Result<super::super::checkpoint::ViewCheckpoint, ViewError> {
        self.checkpoint_seed().checkpoint_candidate()
    }

    pub(crate) fn published_workflow_revision(
        &self,
    ) -> crate::runtime::workflow::read_model::WorkflowRevision {
        crate::runtime::workflow::read_model::WorkflowRevision(
            self.published_seed.as_ref().map_or_else(
                || self.domain_revision("workflows"),
                |seed| seed.domain_revision("workflows"),
            ),
        )
    }

    pub(crate) fn checkpoint_read_cut(&self) -> crate::observation::cut::ViewSources {
        let mut cut = self
            .published_seed
            .as_ref()
            .map_or_else(|| self.working_read_cut(), |seed| seed.read_cut.clone());
        if let Some(output) = &self.published_output {
            output.stamp(&mut cut);
        }
        cut
    }

    pub(super) fn working_read_cut(&self) -> crate::observation::cut::ViewSources {
        crate::observation::cut::ViewSources {
            canonical_foreground: self.canonical_foreground.clone(),
            conversation_id: self.snapshot.conversation_id.clone(),
            activation_id: self.activation_id.clone(),
            live: self.publication_start.as_ref().map(|start| {
                crate::observation::cut::PublicationFrontier {
                    stream_id: start.stream_id.clone(),
                    revision: self.live.as_ref().map_or(0, |frame| frame.through),
                }
            }),
            through: self.read_through,
            collection_cuts: self.collection_cuts.clone(),
            domain_revisions: self.domain_revisions.clone(),
            source_cut: (!self.source_state.source_unavailable
                && self.validate_source_prefix().is_ok())
            .then_some(self.source_cut.as_ref())
            .flatten()
            .map(|cut| {
                let mut cut = cut.clone();
                cut.read.journal = self.read_through;
                cut.read.ledger_through = cut.ledger_through;
                cut.read.surface_revision = cut.surface_revision;
                cut.read.transcript_total = cut.transcript_total;
                cut
            }),
        }
    }

    pub(crate) fn install_content_metadata(
        &mut self,
        references: Vec<Arc<rustx_observation::content::ContentRef>>,
    ) {
        extend_metadata(&self.snapshot, &mut self.content_metadata, references);
    }

    pub(crate) fn initialize_descriptor_heads(
        &mut self,
        store: &rustx_session::SessionReader,
        cut: rustx_session::observation::ObservationReadCut,
    ) -> Result<(), ViewError> {
        let messages = MessageWindow::read(store, &cut, self.snapshot.todos.is_some())
            .map_err(ViewError::observation_store_error)?;
        self.install_window(&messages);
        self.pending_mutation_revision = cut.read.mutation_revision;
        self.pending_observed_through = cut.read.pending_through;
        self.canonical_observed_through = cut.ledger_through;
        self.native_canonical_highwater = cut.ledger_through;
        self.source_cut = Some(cut);
        Ok(())
    }

    pub(super) fn observe_transcript_position(
        &mut self,
        cursor: rustx_transcript::durable::canonical::TranscriptCursor,
    ) {
        let position = cursor.get();
        if let Some(cut) = &mut self.source_cut
            && position > cut.read.transcript
        {
            cut.transcript_total = cut.transcript_total.saturating_add(1);
            cut.read.transcript = position;
            cut.read.through = cut.read.through.max(position);
        }
    }

    pub(super) fn followup_views(
        headers: &[rustx_session::observation::PendingHeader],
    ) -> Vec<InboundItemView> {
        headers
            .iter()
            .map_while(InboundItemView::from_header)
            .collect()
    }

    pub(crate) fn apply_pending_receipt(
        &mut self,
        receipt: Option<&rustx_session::PendingObservationReceipt>,
    ) {
        let Some(receipt) = receipt else {
            self.mark_observation_unavailable("native pending display source unavailable".into());
            return;
        };
        if receipt.read_cut.mutation_revision < self.pending_mutation_revision
            || receipt.read_cut.pending_through < self.pending_observed_through
        {
            return;
        }
        self.pending_mutation_revision = receipt.read_cut.mutation_revision;
        if let Some(expected) = self.pending_epoch_wait {
            if receipt.read_cut.mutation_revision < expected {
                return;
            }
            self.pending_epoch_wait = None;
        }
        self.pending_observed_through = receipt.read_cut.pending_through;
        self.snapshot.inbound.pending = receipt
            .head
            .iter()
            .filter_map(InboundItemView::from_header)
            .collect();
        self.snapshot.inbound.followups = Self::followup_views(&receipt.followups);
        self.snapshot.inbound.followup_total = receipt.followup_total;
        if let Some(mut cut) = self.source_cut.clone() {
            cut.read.clone_from(&receipt.read_cut);
            cut.transcript_total = receipt.read_cut.transcript_total;
            cut.surface_revision = receipt.read_cut.surface_revision;
            cut.ledger_through = receipt.read_cut.ledger_through;
            self.record_native_cut(cut);
        }
        self.source_state.source_unavailable = self.source_cut.is_none();
        self.read_demand.invalidate();
        if !self.advance_read_revision() {
            return;
        }
        if self.domain_revisions.advance_revision("inbound").is_none() {
            self.publication_failed(&ViewError::ProjectionExhausted);
            return;
        }
        let loaded = self.snapshot.inbound.pending.len() as u64;
        self.source_frontiers.insert(
            "inbound.pending".into(),
            crate::observation::cut::CollectionFrontier {
                domain: "inbound.pending".into(),
                revision: self.read_revision,
                total: receipt.total,
                loaded,
                next_offset: (loaded < receipt.total).then(|| {
                    if loaded == receipt.head.len() as u64 {
                        receipt.head.last().map_or(0, |item| item.sequence)
                    } else {
                        0
                    }
                }),
            },
        );
        if let (Some(watermark), Some(count)) = (receipt.adopted_through, receipt.adopted_count) {
            let watermark = crate::runtime::inbound::InboundSequence::new(watermark);
            let count = usize::try_from(count).expect("native adoption count fits usize");
            self.snapshot.inbound.last_drain = Some(InboundDrainView { watermark, count });
        }
        self.publish();
    }

    pub(crate) fn mark_observation_unavailable(&mut self, mut message: String) {
        self.source_state.source_layout_failure = true;
        self.source_state.source_unavailable = true;
        let mut end = message.len().min(1024);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
        self.read_failure = Some(message);
        self.wake_subscribers();
    }

    #[cfg(test)]
    pub(crate) fn source_prefix_debug(&self) -> String {
        format!(
            "cursor={} J={} L={} M={} receipt={}/{} wait={:?} source={:?} published={:?} unavailable={} layout={} journal={} read_failure={:?} working_progress={}",
            self.cursor.get(),
            self.journal_through,
            self.canonical_observed_through,
            self.pending_mutation_revision,
            self.publication_state.attempt_receipt_through,
            self.publication_state.attempt_receipt_required,
            self.pending_epoch_wait,
            self.source_cut,
            self.published_seed.as_ref().map(|seed| &seed.read_cut),
            self.source_state.source_unavailable,
            self.source_state.source_layout_failure,
            self.source_state.journal_failure,
            self.read_failure.as_ref().map(|message| {
                let mut end = message.len().min(256);
                while !message.is_char_boundary(end) {
                    end -= 1;
                }
                &message[..end]
            }),
            self.snapshot.attempt.as_ref().map_or(0, |attempt| attempt
                .foreground
                .iter()
                .filter(|slot| matches!(
                    slot.state,
                    ForegroundToolState::Running {
                        progress: Some(_),
                        ..
                    }
                ))
                .count()),
        )
    }

    pub(crate) fn validate_published_source(&self) -> Result<(), ViewError> {
        if let Some(message) = &self.read_failure {
            return Err(ViewError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        if let Some(seed) = &self.published_seed {
            if seed.read_cut.source_cut.is_some() && !seed.journal_failure {
                return Ok(());
            }
            if seed.source_pending
                && !self.source_state.source_layout_failure
                && !self.source_state.journal_failure
            {
                return Err(ViewError::ReadCutExpired);
            }
            return Err(ViewError::ObservationUnavailable {
                message: "published native source cut unavailable".into(),
            });
        }
        self.validate_source_prefix()
    }

    pub(crate) fn native_receipt_installation(
        &self,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        if self.exhausted
            || self.source_state.source_layout_failure
            || self.source_state.journal_failure
        {
            crate::runtime::observation::NativeReceiptInstallation::Unavailable
        } else {
            crate::runtime::observation::NativeReceiptInstallation::Installed
        }
    }

    pub(super) fn record_native_cut(
        &mut self,
        cut: rustx_session::observation::ObservationReadCut,
    ) {
        self.journal_through = self.journal_through.max(cut.read.journal);
        self.read_through = self.journal_through;
        self.native_canonical_highwater = self.native_canonical_highwater.max(cut.ledger_through);
        self.await_pending_epoch(cut.read.mutation_revision);
        let advances = self.source_cut.as_ref().is_none_or(|previous| {
            cut.read.journal >= previous.read.journal
                && cut.ledger_through >= previous.ledger_through
                && cut.surface_revision >= previous.surface_revision
                && cut.read.mutation_revision >= previous.read.mutation_revision
                && cut.read.pending_through >= previous.read.pending_through
                && cut.read.transcript >= previous.read.transcript
        });
        if advances {
            self.source_cut = Some(cut);
        }
    }

    pub(super) fn await_pending_epoch(&mut self, revision: u64) {
        if revision > self.pending_mutation_revision {
            self.pending_epoch_wait =
                Some(self.pending_epoch_wait.unwrap_or_default().max(revision));
        }
    }

    pub(super) fn native_source_pending(&self) -> bool {
        self.canonical_observed_through < self.native_canonical_highwater
            || self.publication_state.attempt_receipt_through
                < self.publication_state.attempt_receipt_required
            || self.pending_epoch_wait.is_some()
            || self.source_cut.as_ref().is_some_and(|cut| {
                cut.read.pending_through > self.pending_observed_through
                    || cut.ledger_through > self.canonical_observed_through
            })
    }

    pub(crate) fn validate_source_prefix(&self) -> Result<(), ViewError> {
        if self.native_source_pending() {
            return Err(ViewError::ReadCutExpired);
        }
        if self.source_state.source_unavailable || self.source_state.source_layout_failure {
            return Err(ViewError::ObservationUnavailable {
                message: "native observation source unavailable".into(),
            });
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn prepare_terminal_positions(
        &mut self,
        positions: Vec<(
            AttemptId,
            rustx_transcript::durable::canonical::TranscriptCursor,
        )>,
    ) {
        self.prepared_terminals.extend(positions);
    }

    #[cfg(test)]
    pub(crate) fn prepare_message_headers(
        &mut self,
        headers: Vec<(
            MessageId,
            rustx_session::observation::MessageHeader,
            Option<rustx_session::working_set::SurfaceRevision>,
        )>,
    ) {
        for (identity, header, revision) in headers {
            self.prepared_messages.insert(identity, (header, revision));
        }
    }

    pub(crate) fn install_domain_sources(
        &mut self,
        sources: impl IntoIterator<Item = Arc<super::super::domain::DomainSource>>,
    ) {
        for source in sources {
            self.domain_sources.insert(source.key(), source);
        }
    }

    pub(crate) fn install_resource_header(
        &mut self,
        header: crate::observation::resource_source::ViewResources,
    ) {
        self.snapshot.resources = (header).into();
    }

    pub(crate) fn install_source_frontiers(
        &mut self,
        frontiers: Vec<crate::observation::cut::CollectionFrontier>,
    ) {
        for frontier in frontiers {
            assert!(
                matches!(
                    frontier.domain.as_str(),
                    "model"
                        | "attempt.model"
                        | "model_catalog.models"
                        | "capabilities.tools"
                        | "capabilities.available_tools"
                        | "capabilities.skills"
                        | "capabilities.sources"
                        | "resources.inspection"
                        | "resources.context_files"
                ) || frontier.domain == "workflows.runs"
                    || frontier.domain.starts_with("workflows.runs.@")
            );
            self.source_frontiers
                .insert(frontier.domain.clone(), frontier);
        }
    }

    pub(super) fn install_model_frontier(&mut self, inline: bool) {
        self.install_source_frontiers(vec![crate::observation::cut::CollectionFrontier {
            domain: "model".into(),
            revision: 0,
            total: 1,
            loaded: u64::from(inline),
            next_offset: (!inline).then_some(0),
        }]);
    }

    pub(crate) fn validate_domain_version(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
    ) -> Result<(), ViewError> {
        let published = if let Some(output) = &self.published_output
            && crate::observation::cut::ViewSources::domain_owner(domain) == "attempt"
        {
            output.attempt_revision
        } else {
            self.published_seed.as_ref().map_or_else(
                || self.domain_revision(domain),
                |seed| seed.domain_revision(domain),
            )
        };
        if cut.domain_revision(domain) != published {
            return Err(ViewError::ReadCutExpired);
        }
        Ok(())
    }

    pub(crate) fn domain_source(
        &self,
        domain: &str,
    ) -> Option<Arc<super::super::domain::DomainSource>> {
        let sources = self
            .published_seed
            .as_ref()
            .map_or(&self.domain_sources, |seed| &seed.domain_sources);
        sources
            .get(crate::observation::cut::ViewSources::domain_owner(domain))
            .cloned()
    }

    pub(crate) fn validate_scope(
        &self,
        sources: &crate::observation::cut::ViewSources,
    ) -> Result<(), ViewError> {
        if self.snapshot.conversation_id != sources.conversation_id
            || self.activation_id != sources.activation_id
        {
            return Err(ViewError::ReadCutExpired);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn publication_source(
        &self,
        block_index: ContentBlockIndex,
    ) -> rustx_observation::content::ContentSource {
        let start = self
            .publication_start
            .as_ref()
            .expect("opened native stream");
        rustx_observation::content::ContentSource::LivePublicationPrefix {
            component: rustx_observation::content::PublicationContentComponent::Payload,
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            attempt_id: start.attempt_id.clone(),
            turn_id: start.turn_id.clone(),
            publication_request_id: start.request_id.clone(),
            block_index,
        }
    }

    #[cfg(test)]
    pub(crate) fn checkpoint_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::super::checkpoint::CheckpointPage, ViewError> {
        self.checkpoint_seed()
            .checkpoint_page(cut, domain, offset, limit)
    }

    pub(crate) fn live_page_source(
        &self,
        cut: &crate::observation::cut::ViewSources,
    ) -> Result<Option<(rustx_observation::content::ContentSource, u64)>, ViewError> {
        let seed = self.checkpoint_seed();
        let Some(live) = &cut.live else {
            return if seed.publication_start.is_some() && cut.canonical_foreground.is_none() {
                Err(ViewError::ContentSourceUnavailable)
            } else {
                Ok(None)
            };
        };
        let start = seed
            .publication_start
            .as_ref()
            .filter(|start| {
                start.stream_id == live.stream_id && live.revision <= seed.live_revision
            })
            .ok_or(ViewError::ContentSourceUnavailable)?;
        let source = rustx_observation::content::ContentSource::LivePublicationPrefix {
            component: rustx_observation::content::PublicationContentComponent::Payload,
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            attempt_id: start.attempt_id.clone(),
            turn_id: start.turn_id.clone(),
            publication_request_id: start.request_id.clone(),
            block_index: super::ContentBlockIndex::new(0),
        };
        Ok(Some((source, live.revision)))
    }

    pub(crate) fn validate_live_content_ref(
        &self,
        reference: &rustx_observation::content::ContentRef,
    ) -> Result<(), ViewError> {
        use rustx_observation::content::ContentSource;
        let ContentSource::LivePublicationPrefix {
            stream_id,
            message_id,
            attempt_id,
            turn_id,
            publication_request_id,
            ..
        } = &reference.source
        else {
            return Ok(());
        };
        let seed = self.checkpoint_seed();
        let start = seed
            .publication_start
            .as_ref()
            .ok_or(ViewError::ContentSourceUnavailable)?;
        if reference.conversation_id != self.snapshot.conversation_id
            || *stream_id != start.stream_id
            || *message_id != start.message_id
            || *attempt_id != start.attempt_id
            || *turn_id != start.turn_id
            || *publication_request_id != start.request_id
            || reference.content_revision > seed.live_revision
        {
            return Err(ViewError::ContentSourceUnavailable);
        }
        Ok(())
    }
}

fn extend_metadata(
    snapshot: &super::SharedSnapshot,
    metadata: &mut super::ContentMetadata,
    references: impl IntoIterator<Item = Arc<rustx_observation::content::ContentRef>>,
) {
    for reference in references {
        if let rustx_observation::content::ContentSource::CanonicalMessageBlock {
            component,
            locator,
            block_index,
        } = &reference.source
        {
            let key = (
                component.key(),
                locator.key().into_owned(),
                block_index.get(),
                reference.representation.key(),
            );
            metadata.insert(key, reference);
        }
    }
    while metadata.len() > 4096 {
        let unneeded = metadata
            .keys()
            .find(|(_, message, _, _)| {
                !snapshot
                    .messages
                    .iter()
                    .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
                    .any(|block| block.id().as_str() == message)
            })
            .cloned();
        match unneeded {
            Some(key) => {
                metadata.remove(&key);
            }
            None => break,
        }
    }
}

#[derive(Clone)]
pub(crate) struct MessageWindow {
    headers: Vec<rustx_session::observation::MessageHeader>,
    todos: Option<rustx_session::NativeTodoObservation>,
}

impl MessageWindow {
    pub(super) fn read(
        store: &rustx_session::SessionReader,
        cut: &rustx_session::observation::ObservationReadCut,
        include_todos: bool,
    ) -> Result<Self, rustx_session::StoreError> {
        let headers = store
            .message_header_page(
                cut,
                None,
                super::super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS,
            )?
            .headers;
        let todos = if include_todos {
            store.todo_observation_head(cut)?
        } else {
            None
        };
        Ok(Self { headers, todos })
    }
    pub(super) fn install(
        &self,
        snapshot: &mut super::SharedSnapshot,
        metadata: &mut super::ContentMetadata,
        frontiers: &mut imbl::OrdMap<String, crate::observation::cut::CollectionFrontier>,
    ) {
        snapshot.message_descriptors = (self
            .headers
            .iter()
            .filter_map(crate::observation::transcript::ViewMessageDescriptor::from_header)
            .map(Arc::new)
            .collect::<super::snapshot::ViewMessageDescriptorHead>())
        .into();
        snapshot.messages = (self
            .headers
            .iter()
            .filter_map(|header| header.display.clone())
            .collect::<Vec<_>>())
        .into();

        extend_metadata(
            snapshot,
            metadata,
            self.headers.iter().flat_map(|h| {
                h.content
                    .iter()
                    .map(|binding| Arc::clone(&binding.content_ref))
            }),
        );
        if snapshot.todos.is_some()
            && let Some(todos) = &self.todos
        {
            install_todos(snapshot, frontiers, todos);
        }
    }
}

impl LiveProjection {
    pub(super) fn install_window(&mut self, messages: &MessageWindow) {
        messages.install(
            &mut self.snapshot,
            &mut self.content_metadata,
            &mut self.source_frontiers,
        );
        self.message_gap = false;
    }
}

pub(super) fn install_todos(
    snapshot: &mut super::SharedSnapshot,
    frontiers: &mut imbl::OrdMap<String, crate::observation::cut::CollectionFrontier>,
    todos: &rustx_session::NativeTodoObservation,
) {
    snapshot.todos = (Some(todos.snapshot.clone())).into();
    frontiers.insert(
        "todos.todos".into(),
        crate::observation::cut::CollectionFrontier {
            domain: "todos.todos".into(),
            revision: todos.source_ledger_position,
            total: todos.total,
            loaded: todos.loaded,
            next_offset: todos.next_offset,
        },
    );
}
