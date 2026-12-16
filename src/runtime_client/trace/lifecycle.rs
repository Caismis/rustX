use super::anchor::AnchorFacts;
use crate::observation::trace::bounds::{encoded_len, identity_fits};
use crate::observation::trace::types::{
    TraceLifecycle, TraceRequestOutcome, TraceToolOutcomeUpdate,
};

const TRACE_LIFECYCLE_BYTES: usize = 65_536;

impl AnchorFacts {
    pub(super) fn lifecycle(
        self,
    ) -> Result<TraceLifecycle, crate::durable::ConversationStoreError> {
        let mut truncated = self.truncated;
        let mut location = self.location;
        if location
            .attempt_id
            .as_ref()
            .is_some_and(|id| !identity_fits(id.as_str()))
        {
            location.attempt_id = None;
            truncated = true;
        }
        if location
            .step_id
            .as_ref()
            .is_some_and(|id| !identity_fits(id.as_str()))
        {
            location.step_id = None;
            truncated = true;
        }
        truncated |= self.native_id.is_some_and(|id| !identity_fits(&id));
        truncated |= self
            .originating_tool_call_id
            .is_some_and(|id| !identity_fits(id.as_str()));
        let request = self.request.map(|request| TraceRequestOutcome {
            failure_kind: request.failure_kind,
            usage: request.usage,
            generation: request.generation,
        });
        let tool = self.tool.map(|tool| TraceToolOutcomeUpdate {
            started: tool.started,
            outcome: tool.outcome,
            detail: tool.detail,
        });
        let mut message_id = self.message_id;
        if message_id
            .as_ref()
            .is_some_and(|id| !identity_fits(id.as_str()))
        {
            message_id = None;
            truncated = true;
        }
        let mut attachments = self.attachments;
        let references = attachments.len();
        attachments.retain(|reference| identity_fits(reference.artifact_id.as_str()));
        truncated |= references != attachments.len();
        let mut update = TraceLifecycle {
            fields: self.fields,
            collections: self.collections,
            id: self.id,
            location,
            state: self.state,
            timing: self.timing,
            request,
            tool,
            compaction: self.compaction,
            message_id,
            attachments,
            truncated,
        };
        if encoded_len(&update) <= TRACE_LIFECYCLE_BYTES {
            return Ok(update);
        }
        update.attachments.clear();
        update.message_id = None;
        update.truncated = true;
        if encoded_len(&update) <= TRACE_LIFECYCLE_BYTES {
            return Ok(update);
        }
        if let Some(tool) = &mut update.tool {
            tool.detail = None;
        }
        if encoded_len(&update) > TRACE_LIFECYCLE_BYTES {
            return Err(crate::durable::ConversationStoreError::ObservationCapacityExceeded);
        }
        Ok(update)
    }
}
