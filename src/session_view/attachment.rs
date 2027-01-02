//! An attachment grants scoped access to a conversation.
//!
//! An attachment is the semantic session of one client. A host admits
//! independent writable attachments sharing one Conversation execution owner.
//! Native historical observation handles may still be read-only:
//!
//! - writable attachments never evict or exclude one another;
//! - subscriptions belong to each attachment independently;
//! - explicit detach (or drop) releases attachment ownership;
//! - reconnecting always receives a new attachment identity;
//! - an attachment may resume from a version in the same runtime incarnation.

use std::sync::{Arc, Mutex, Weak};

use super::host::{ClientInner, ViewDelivery, ViewSubscription};
use crate::session_view::types::{AttachmentId, ViewError};

mod auxiliary;

/// One admitted session view attachment.
///
/// The handle is RAII: dropping it releases the attachment (the same
/// semantics as an explicit detach, and never anything more). The handle
/// is intended for use by one task at a time.
pub struct RuntimeAttachment {
    attachment_id: AttachmentId,
    inner: Weak<ClientInner>,
    read_only: bool,
    authority: Arc<Mutex<bool>>,
    subscription: Mutex<Option<ViewSubscription>>,
}

impl RuntimeAttachment {
    pub(crate) fn with_control_authority<T>(
        &self,
        commit: impl FnOnce(&Arc<ClientInner>) -> Result<T, ViewError>,
    ) -> Result<T, ViewError> {
        let live = self.authority.lock().expect("attachment authority");
        if !*live {
            return Err(ViewError::NotAttached);
        }
        let inner = self.inner.upgrade().ok_or(ViewError::NotAttached)?;
        if self.read_only {
            return Err(ViewError::InvalidState {
                message: "historical attachment cannot mutate".into(),
            });
        }
        commit(&inner)
    }
    /// Read the first bounded page for one exact Job identity.
    /// # Errors
    /// Closed attachments, unavailable jobs, and expired native cuts are explicit.
    pub fn job_status(
        &self,
        id: &crate::runtime::identity::ToolExecutionId,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?.job_status_page(id)
    }
    /// Read the next page of supervised Jobs.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn supervised_jobs(
        &self,
        offset: usize,
    ) -> Result<crate::session_view::types::SupervisedJobs, ViewError> {
        self.access(false)?.supervised_jobs(offset)
    }

    /// Observe a supervised Job without consuming its log or completion.
    /// # Errors
    /// Unknown Jobs, invalid timeouts and abandoned publications are explicit.
    pub async fn job_output(
        &self,
        id: crate::runtime::identity::JobId,
        wait: bool,
        timeout_seconds: Option<rustx_execution_protocol::Seconds>,
    ) -> Result<rustx_transcript::tools::background::JobOutput, ViewError> {
        self.access(false)?
            .admit_job_output(id, wait, timeout_seconds)?
            .await
    }

    /// Request a supervised stop and await the native owner's settlement.
    /// # Errors
    /// Read-only attachments, unknown Jobs and unproven settlement are rejected.
    pub async fn job_kill(
        &self,
        id: crate::runtime::identity::JobId,
        reason: Option<String>,
    ) -> Result<rustx_transcript::tools::background::JobKill, ViewError> {
        self.access(true)?.admit_job_kill(id, reason)?.await
    }

    /// Read the finite Job listing through the native owner.
    /// # Errors
    /// Closed attachments and invalid or mismatched cursors are explicit.
    pub fn job_list(
        &self,
        active_only: bool,
        cursor: Option<&str>,
    ) -> Result<crate::session_view::snapshot::ViewJobPage, ViewError> {
        self.access(false)?.job_list(active_only, cursor)
    }
    /// Read a committed activation report and expose its archive to this client.
    /// # Errors
    /// Returns an error for a closed attachment or an unknown activation.
    pub async fn agent_answer(
        &self,
        id: &crate::runtime::identity::AgentId,
        activation: &crate::runtime::identity::SubagentId,
    ) -> Result<serde_json::Value, ViewError> {
        self.access(false)?.agent_answer(id, activation).await
    }
    /// Read the Agent at its current activation.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn agent_status(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?.agent_status(id)
    }
    /// Read the first page of the Agent registry.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn agent_list(&self) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?.agent_list()
    }
    /// Read durable child meters without blocking an async dispatch worker.
    /// # Errors
    /// Closed attachments and unavailable durable evidence are explicit.
    pub async fn agent_statistics(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::observation::statistics::AgentStatistics, ViewError> {
        self.access(false)?.agent_statistics(id).await
    }
    /// Read a child's complete native turn directory in bounded pages.
    /// # Errors
    /// Rejects closed attachments, unknown children and invalid page bounds.
    pub fn agent_turns(
        &self,
        id: &crate::runtime::identity::AgentId,
        offset: Option<usize>,
        limit: usize,
    ) -> Result<crate::observation::turn::ObservedTurnPage, ViewError> {
        self.access(false)?.agent_turns(id, offset, limit)
    }
    /// Locate one child Turn or page around its captured native cut.
    /// # Errors
    /// Rejects foreign identities, invalid cuts and unavailable history.
    pub fn agent_transcript_window(
        &self,
        id: &crate::runtime::identity::AgentId,
        at: &rustx_session::reading::ConversationWindowAt,
        limit: usize,
    ) -> Result<super::snapshot::ConversationWindow, ViewError> {
        self.access(false)?.agent_transcript_window(id, at, limit)
    }

    /// Wait for this exact finite Job's physical settlement.
    /// # Errors
    /// Closed attachments and unknown Jobs are rejected.
    pub async fn job_wait(
        &self,
        id: &crate::runtime::identity::ToolExecutionId,
    ) -> Result<crate::session_view::types::JobOutcome, ViewError> {
        self.access(false)?.job_wait(id).await
    }
    /// Commit cancellation intent for this exact Job without awaiting physical settlement.
    /// # Errors
    /// Read-only attachments and unknown Jobs are rejected.
    pub fn job_cancel(
        &self,
        id: &crate::runtime::identity::ToolExecutionId,
    ) -> Result<crate::runtime::identity::ToolExecutionId, ViewError> {
        self.access(true)?.job_cancel_intent(id)
    }
    /// Read a coherent child-owned conversation cut, waiting after its cursor.
    /// # Errors
    /// Closed attachments, unknown Agents and unavailable live endpoints reject.
    pub async fn agent_observe(
        &self,
        id: &crate::runtime::identity::AgentId,
        after: Option<super::agent_observation::AgentObservationCursor>,
    ) -> Result<crate::session_view::agent_observation::AgentObservation, ViewError> {
        self.access(false)?.agent_observe(id, after).await
    }
    /// Deliver to the active child or atomically admit its next activation.
    /// # Errors
    /// Read-only attachments, unknown Agents and stopping Agents are rejected.
    pub async fn agent_send_message(
        &self,
        id: &crate::runtime::identity::AgentId,
        message: String,
        attachments: Vec<rustx_transcript::message::content::UploadedFileRef>,
    ) -> Result<crate::runtime::subagent::AgentMessageAccepted, ViewError> {
        self.access(true)?
            .agent_send_message(id, message, attachments)
            .await
    }
    /// Capture and wait for the activation current at owner admission.
    /// # Errors
    /// Closed attachments and unknown Agents are rejected.
    pub async fn agent_wait(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::session_view::types::AgentWait, ViewError> {
        self.access(false)?.agent_wait(id).await
    }
    /// Commit interruption intent for the exact reserved/current activation at owner admission.
    /// # Errors
    /// Read-only attachments, unknown Agents and unavailable native owners are rejected.
    pub fn agent_interrupt(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<Option<crate::runtime::identity::SubagentId>, ViewError> {
        self.access(true)?.agent_interrupt_intent(id)
    }

    /// Read the current model selection.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn model_get(&self) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?.model_get()
    }
    /// Read the first page of configured models.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn model_catalog(
        &self,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?.model_catalog()
    }
    /// Read the current runtime capabilities.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn capability(&self) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?.capability()
    }
    /// Replace a standalone conversation's in-memory model selection.
    /// Durable Sessions require their native Session owner instead.
    /// # Errors
    /// Closed/read-only attachments and Session-owned runtimes are rejected;
    /// invalid configurations leave the current selection unchanged.
    pub fn model_set(
        &self,
        config: crate::model::session::SessionModelConfig,
    ) -> Result<(), ViewError> {
        self.access(true)?.model_set(config)
    }
    /// Read or update the Goal through its runtime owner.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn goal_control(
        &self,
        control: rustx_events::goal_lifecycle::GoalControl,
    ) -> Result<rustx_events::goal_lifecycle::GoalView, ViewError> {
        self.access(true)?.goal_control(control)
    }
    /// Read Trace records and refresh the requested identities.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn trace_page(
        &self,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    ) -> Result<crate::session_view::types::TraceRead, ViewError> {
        self.access(false)?.trace_page(before, limit, records)
    }
    /// Read a page of the durable transcript.
    /// # Errors
    /// Returns an error for a closed attachment or a rejected request.
    pub fn transcript_page(
        &self,
        before: Option<crate::observation::transcript::ViewTranscriptCursor>,
        limit: usize,
    ) -> Result<crate::observation::transcript::ViewTranscriptPage, ViewError> {
        self.access(false)?.transcript_page(before, limit)
    }

    /// Await the native maintenance operation.
    /// # Errors
    /// Closed attachment or rejected/failed compaction.
    pub async fn compact_context(
        &self,
        request_id: Option<crate::runtime::identity::ManualCompactionRequestId>,
        instructions: Option<String>,
    ) -> Result<Option<crate::observation::head::ViewCompaction>, ViewError> {
        self.access(true)?
            .compact_context(request_id, instructions)
            .await
    }

    pub(crate) fn operation_authority(&self) -> Result<Arc<ClientInner>, ViewError> {
        self.access(true)
    }
    pub(crate) fn read_authority(&self) -> Result<Arc<ClientInner>, ViewError> {
        self.access(false)
    }

    fn access(&self, write: bool) -> Result<Arc<ClientInner>, ViewError> {
        if !self.is_attached() {
            return Err(ViewError::NotAttached);
        }
        if write && self.read_only {
            return Err(ViewError::InvalidState {
                message: "conversation inspection is read-only".into(),
            });
        }
        self.inner.upgrade().ok_or(ViewError::NotAttached)
    }

    fn is_attached(&self) -> bool {
        *self.authority.lock().expect("attachment authority")
    }

    /// Submit through native admission; no request/correlation envelope is involved.
    /// # Errors
    /// Closed attachments and native admission failures are explicit.
    pub async fn submit_inbound(
        &self,
        content: Vec<rustx_transcript::message::types::UserContentBlock>,
    ) -> Result<crate::runtime::driver::InboundAdmission, ViewError> {
        self.access(true)?.submit_inbound(content).await
    }

    /// Request cancellation through the native attempt owner.
    /// # Errors
    /// Closed attachments or no cancellable attempt.
    pub fn cancel_current_attempt(&self) -> Result<crate::runtime::identity::AttemptId, ViewError> {
        self.access(true)?.cancel_current_attempt()
    }

    /// Read one bounded checkpoint from the native cut owner.
    /// # Errors
    /// Closed attachments, unavailable sources, and expired cuts are explicit.
    pub fn checkpoint(&self) -> Result<super::checkpoint::ViewCheckpoint, ViewError> {
        self.access(false)?
            .attachment_checkpoint(&self.attachment_id, &[])
    }

    /// Answer through the runtime-owned interaction coordinator.
    /// # Errors
    /// Closed attachments, stale interaction or invalid response.
    pub async fn respond_interaction(
        &self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        response: rustx_events::runtime::interaction::InteractionResponse,
    ) -> Result<rustx_events::runtime::interaction::InteractionRef, ViewError> {
        self.access(true)?
            .respond_interaction(interaction, response)
            .await
    }

    /// Cancel exactly one pending interaction at its authoritative coordinator.
    /// # Errors
    /// Closed attachments and stale interactions fail explicitly.
    pub async fn cancel_interaction(
        &self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
    ) -> Result<rustx_events::runtime::interaction::InteractionRef, ViewError> {
        self.access(true)?.cancel_interaction(interaction).await
    }
    pub(crate) fn new(
        attachment_id: AttachmentId,
        inner: &Arc<ClientInner>,
        read_only: bool,
        authority: Arc<Mutex<bool>>,
    ) -> Self {
        Self {
            attachment_id,
            inner: Arc::downgrade(inner),
            read_only,
            authority,
            subscription: Mutex::new(None),
        }
    }

    /// The attachment identity.
    #[must_use]
    pub fn attachment_id(&self) -> &AttachmentId {
        &self.attachment_id
    }

    /// Stop the execution owner and wait for quiescence.
    /// # Errors
    /// Rejects detached or read-only observers and reports shutdown failures.
    pub async fn shutdown(&self) -> Result<(), ViewError> {
        self.access(true)?.shutdown().await
    }
    /// Read a bounded page at the supplied immutable view cut.
    /// # Errors
    /// Rejects expired cuts and invalid ranges.
    pub fn content_read(
        &self,
        reference: &rustx_observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_observation::content::ContentChunk, ViewError> {
        self.access(false)?
            .content_read(reference, offset, max_bytes)
    }
    /// # Errors
    /// Rejects expired interactions, unknown paths, and invalid ranges.
    pub async fn interaction_value(
        &self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::session_view::types::InteractionValueChunk, ViewError> {
        self.access(false)?
            .interaction_value_read_async(interaction, path, (offset, max_bytes))
            .await
    }
    /// # Errors
    /// Rejects expired cuts, unknown domains, and invalid page bounds.
    pub fn checkpoint_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.access(false)?
            .checkpoint_page(cut, domain, offset, limit)
    }
    /// Read a bounded fragment of a value at the supplied view cut.
    /// # Errors
    /// Rejects expired cuts and invalid ranges.
    pub fn checkpoint_value_read(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        item_offset: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::session_view::checkpoint::CheckpointValueChunk, ViewError> {
        self.access(false)?
            .checkpoint_value_read(cut, domain, item_offset, path, offset, max_bytes)
    }

    /// Subscribes to the observation stream after a serviceable cursor and
    /// returns the direct delivery handle.
    ///
    /// The subscription is also stored so `next_view` can poll it; a
    /// later re-subscription replaces it (the old channel closes).
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::NotAttached`] after detach and
    /// [`ViewError::InvalidRequest`] for a future version.
    ///
    /// # Panics
    ///
    /// Panics only if the attachment subscription lock is poisoned, which
    /// would mean a previous operation panicked while holding the lock.
    pub fn subscribe_view(
        &self,
        after_cursor: super::types::ViewCursor,
    ) -> Result<ViewSubscription, ViewError> {
        let subscription = self
            .read_authority()?
            .subscribe_view(&self.attachment_id, after_cursor)?;
        self.store_subscription(subscription.clone());
        Ok(subscription)
    }

    /// The delivery handle of the active subscription, when one exists.
    ///
    /// The handle shares the one registration; it exists so a transport can
    /// deliver views without holding any attachment lock across an await.
    ///
    /// # Panics
    ///
    /// Panics only if the attachment subscription lock is poisoned, which
    /// would mean a previous operation panicked while holding the lock.
    #[must_use]
    pub fn subscription(&self) -> Option<ViewSubscription> {
        self.subscription
            .lock()
            .expect("attachment subscription lock poisoned")
            .clone()
    }

    /// Whether this exact registration has been replaced by a later one.
    ///
    /// A client can re-subscribe while a consumer is parked on the
    /// previous registration. Without this, that consumer's
    /// [`ViewDelivery::Closed`] would be indistinguishable from the end of
    /// residency, and repairing a projection would retire the attachment that
    /// asked for the repair. The host registration is authoritative: its
    /// replacement precedes publication of the attachment's local delivery
    /// handle, and consumers may wake inside that publication interval.
    ///
    /// # Panics
    ///
    /// Panics only if the native host state lock is poisoned.
    #[must_use]
    pub fn superseded(&self, observed: &ViewSubscription) -> bool {
        self.inner
            .upgrade()
            .is_some_and(|inner| inner.subscription_superseded(&self.attachment_id, observed))
    }

    /// Waits for the next delivery of the active subscription.
    ///
    /// Returns [`ViewDelivery::Closed`] when no subscription is active or
    /// the subscription was released (detach or re-subscription).
    ///
    /// # Panics
    ///
    /// Panics only if the attachment subscription lock is poisoned, which
    /// would mean a previous operation panicked while holding the lock.
    pub async fn next_view(&self) -> ViewDelivery {
        let Some(subscription) = self.subscription() else {
            return ViewDelivery::Closed;
        };
        subscription.next().await
    }

    /// Polls the active subscription without waiting.
    ///
    /// # Panics
    ///
    /// Panics only if the attachment subscription lock is poisoned, which
    /// would mean a previous operation panicked while holding the lock.
    #[must_use]
    pub fn try_next_view(&self) -> ViewDelivery {
        match self.subscription() {
            Some(subscription) => subscription.try_next(),
            None => ViewDelivery::Closed,
        }
    }

    /// Releases the attachment explicitly. Idempotent: a second detach
    /// (or a later drop) is a no-op. Detach is never cancellation.
    ///
    /// # Panics
    ///
    /// Panics only if the attachment subscription lock is poisoned, which
    /// would mean a previous operation panicked while holding the lock.
    pub fn detach(&self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.detach(&self.attachment_id);
        } else {
            *self.authority.lock().expect("attachment authority") = false;
        }
        let previous = self
            .subscription
            .lock()
            .expect("attachment subscription lock poisoned")
            .take();
        drop(previous);
    }

    pub(crate) fn store_subscription(&self, subscription: ViewSubscription) {
        let previous = self
            .subscription
            .lock()
            .expect("attachment subscription lock poisoned")
            .replace(subscription);
        drop(previous);
    }
}

impl Drop for RuntimeAttachment {
    fn drop(&mut self) {
        self.detach();
    }
}
