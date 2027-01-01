use super::{
    Arc, ClientInner, ModelRequest, RequestHistory, RequestHistoryError, RequestIdentity,
    TRANSCRIPT_PAGE_LIMIT_MAX, ViewError, ViewTranscriptCursor, ViewTranscriptPage,
};

pub(super) fn validate_transcript_page_limit(limit: usize) -> Result<(), ViewError> {
    if limit == 0 || limit > TRANSCRIPT_PAGE_LIMIT_MAX {
        return Err(ViewError::InvalidRequest {
            message: format!(
                "transcript page limit must be between 1 and {TRANSCRIPT_PAGE_LIMIT_MAX}"
            ),
        });
    }
    Ok(())
}
pub(super) fn read_transcript_page(
    store: &rustx_session::SessionReader,
    before: Option<ViewTranscriptCursor>,
    limit: usize,
    frontier: impl FnOnce() -> Result<rustx_session::observation::ObservationReadCut, ViewError>,
) -> Result<ViewTranscriptPage, ViewError> {
    let cut = frontier()?;
    store
        .transcript_view(
            &cut,
            before.map(Into::into),
            limit.min(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS),
            |_| (),
        )
        .map(|(page, ())| page)
        .map_err(|error| ViewError::RuntimeFailure {
            message: error.to_string(),
        })
}
impl ClientInner {
    pub(crate) async fn trace_live(
        &self,
        request: Option<&crate::runtime::identity::RequestId>,
        tool: Option<&crate::observation::tool::ViewToolOccurrence>,
        after: Option<u64>,
    ) -> crate::session_view::trace::live_inspection::TraceLiveInspection {
        let Some(fanout) = self
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.inner.pending.get())
        else {
            return crate::session_view::trace::live_inspection::TraceLiveInspection::default();
        };
        fanout.trace_live.read(request, tool, after).await
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn trace_page(
        &self,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    ) -> Result<crate::session_view::types::TraceRead, ViewError> {
        if limit == 0 || limit > super::super::trace::TRACE_PAGE_LIMIT {
            return Err(ViewError::InvalidRequest {
                message: "Trace limit must be 1..=32".into(),
            });
        }
        if records.len() > super::super::trace::TRACE_REFRESH_LIMIT {
            return Err(ViewError::InvalidRequest {
                message: "Trace refresh limit is 128".into(),
            });
        }
        let seed = self.lock_published_state().projection.checkpoint_seed();
        let checkpoint = seed.checkpoint_candidate()?;
        let current = checkpoint.snapshot;
        let projection = super::super::trace::TraceProjection::at_cut(
            self.store.as_ref(),
            checkpoint
                .read_cut
                .source_cut
                .as_ref()
                .ok_or(ViewError::ReadCutExpired)?,
        )
        .map_err(ViewError::observation_store_error)?;
        let mut page = projection
            .page(before.as_ref(), limit)
            .map_err(ViewError::observation_store_error)?;
        page.read_cut = Some(checkpoint.read_cut.clone());
        if self.runtime.is_some() {
            super::super::trace::repair_records(&mut page.records, &current);
        }
        let refreshed = projection
            .refresh_page(&mut page, &records, self.runtime.as_ref().map(|_| &current))
            .map_err(ViewError::observation_store_error)?;
        super::super::trace::ensure_page_bound(&page)
            .map_err(ViewError::observation_store_error)?;
        Ok(crate::session_view::types::TraceRead { page, refreshed })
    }

    pub(crate) async fn trace_locate_tool(
        self: &Arc<Self>,
        locator: super::super::trace::TraceToolLocator,
    ) -> Result<Option<crate::session_view::trace::TraceToolLocation>, ViewError> {
        let owner = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let (current, cut) = {
                let state = owner
                    .state
                    .lock()
                    .expect("runtime client host lock poisoned");
                (
                    state.projection.checkpoint_seed(),
                    state.projection.checkpoint_read_cut(),
                )
            };
            let current = current.checkpoint_candidate()?.snapshot;
            #[cfg(test)]
            crate::local_runtime::live_inspection::trace_read_gate(owner.store.conversation_id());
            let source_cut = cut.source_cut.as_ref().ok_or(ViewError::ReadCutExpired)?;
            let projection =
                super::super::trace::TraceProjection::at_cut(owner.store.as_ref(), source_cut)
                    .map_err(ViewError::observation_store_error)?;
            let mut location = projection
                .locate_tool_at(&locator, source_cut)
                .map_err(ViewError::observation_store_error)?;
            if let Some(location) = &mut location {
                location.page.read_cut = Some(cut.clone());
            }
            if owner.runtime.is_some()
                && let Some(location) = &mut location
            {
                super::super::trace::repair_records(&mut location.page.records, &current);
            }
            Ok(location)
        })
        .await
        .map_err(|_| ViewError::RuntimeFailure {
            message: "Trace tool locator failed".into(),
        })?
    }

    pub(crate) async fn trace_locate_workflow(
        self: &Arc<Self>,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<crate::session_view::trace::TraceWorkflowLocation>, ViewError> {
        let owner = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let (current, cut) = {
                let state = owner
                    .state
                    .lock()
                    .expect("runtime client host lock poisoned");
                (
                    state.projection.checkpoint_seed(),
                    state.projection.checkpoint_read_cut(),
                )
            };
            let current = current.checkpoint_candidate()?.snapshot;
            #[cfg(test)]
            crate::local_runtime::live_inspection::trace_read_gate(owner.store.conversation_id());
            let source_cut = cut.source_cut.as_ref().ok_or(ViewError::ReadCutExpired)?;
            let projection =
                super::super::trace::TraceProjection::at_cut(owner.store.as_ref(), source_cut)
                    .map_err(ViewError::observation_store_error)?;
            let mut location = projection
                .locate_workflow_at(&run_id, source_cut)
                .map_err(ViewError::observation_store_error)?;
            if let Some(location) = &mut location {
                location.page.read_cut = Some(cut.clone());
            }
            if owner.runtime.is_some()
                && let Some(location) = &mut location
            {
                super::super::trace::repair_records(&mut location.page.records, &current);
            }
            Ok(location)
        })
        .await
        .map_err(|_| ViewError::RuntimeFailure {
            message: "Trace Workflow locator failed".into(),
        })?
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn projection_page(
        &self,
        after: rustx_model::context::checkpoint::ProjectionActivationId,
        limit: usize,
    ) -> Result<crate::session_view::projection_history::ProjectionPage, ViewError> {
        let through = {
            let state = self.lock_state();
            state.projection.validate_published_source()?;
            state.projection.checkpoint_read_cut().through
        };
        super::super::projection_history::page(self.store.as_ref(), through, after, limit).map_err(
            |e| ViewError::RuntimeFailure {
                message: e.to_string(),
            },
        )
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn trace_detail(
        &self,
        record_id: String,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        if record_id.len() > 256 {
            return Err(ViewError::InvalidRequest {
                message: "Trace record identity is too long".into(),
            });
        }
        let sequence = record_id
            .strip_prefix("trace:")
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| ViewError::InvalidRequest {
                message: "invalid native Trace record identity".into(),
            })?;
        let domain = format!("trace.records.{sequence}.detail");
        self.domain_page(&domain, 0, 32)
    }

    pub(crate) fn transcript_page(
        &self,
        before: Option<ViewTranscriptCursor>,
        limit: usize,
    ) -> Result<ViewTranscriptPage, ViewError> {
        validate_transcript_page_limit(limit)?;
        read_transcript_page(self.store.as_ref(), before, limit, || {
            self.lock_published_state()
                .projection
                .checkpoint_read_cut()
                .source_cut
                .ok_or(ViewError::ReadCutExpired)
        })
    }

    pub(crate) fn user_message_boundaries(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<
        (
            rustx_session::working_set::SurfaceRevision,
            Vec<crate::local_runtime::session::observation::SessionUserMessageBoundaryObservation>,
            Option<usize>,
        ),
        ViewError,
    > {
        if limit == 0 || limit > 32 {
            return Err(ViewError::InvalidRequest {
                message: "boundary pages require 1..32 rows".into(),
            });
        }
        let cut = {
            let state = self.state.lock().expect("native projection lock");
            state.projection.validate_published_source()?;
            state.projection.checkpoint_read_cut()
        };
        let source = cut.source_cut.as_ref().ok_or(ViewError::ReadCutExpired)?;
        let page = self
            .store
            .surface_boundary_header_page(source.surface_revision, offset as u64, limit)
            .map_err(ViewError::observation_store_error)?;
        let boundaries=page.boundaries.into_iter().map(|boundary|{
            let header=boundary.header;
            let locator=header.locator.ok_or(ViewError::ReadCutExpired)?;
            let message=match header.display{Some(rustx_transcript::message::types::MessageBlock::User(user))=>Some(user),None=>None,_=>return Err(ViewError::ReadCutExpired)};
            Ok(crate::local_runtime::session::observation::SessionUserMessageBoundaryObservation{surface_revision:boundary.surface_revision,locator,message,block_count:header.block_count,content:header.content,collections:header.collections})
        }).collect::<Result<Vec<_>,ViewError>>()?;
        Ok((
            page.through,
            boundaries,
            page.next_offset
                .map(usize::try_from)
                .transpose()
                .map_err(|_| ViewError::ReadCutExpired)?,
        ))
    }

    #[must_use]
    pub(crate) fn request_history(&self) -> RequestHistory {
        RequestHistory::new(&self.store)
    }

    pub(crate) fn reconstruct_request(
        &self,
        identity: &RequestIdentity,
    ) -> Result<ModelRequest, RequestHistoryError> {
        self.request_history().reconstruct(identity)
    }
}
