//! Trajectory text search over original journal and canonical records.
use super::{TRACE_PAGE_LIMIT, TraceProjection, ensure_page_bound};
use crate::durable::ConversationStoreError;
use crate::durable::presentation::{FactQuery, FactScope};
use crate::events::types::RuntimeEvent;
use crate::message::types::{AssistantContentBlock, MessageBlock};
use crate::observation::content::CanonicalContentLocator;
use crate::observation::trace::{
    TRACE_PAGE_BYTES, TraceCursor, TraceKind, TracePage, TraceRecord, TraceRequestPredecessor,
};
use serde::Serialize;
use serde_json::Value;

impl TraceProjection<'_> {
    pub(crate) fn search(
        &self,
        query: &str,
        before: Option<&TraceCursor>,
        limit: usize,
    ) -> Result<TracePage, ConversationStoreError> {
        let query = query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut before = before.cloned();
        let mut result = TracePage {
            read_cut: Some(self.history_cut()?),
            ..TracePage::default()
        };
        'pages: loop {
            let page = self.page(before.as_ref(), TRACE_PAGE_LIMIT)?;
            for record in page.records.into_iter().rev() {
                if !self.matches_search(&record, &terms)? {
                    continue;
                }
                result.records.push(record);
                if crate::observation::trace::bounds::encoded_len(&result.records)
                    > TRACE_PAGE_BYTES
                    && result.records.len() > 1
                {
                    result.records.pop();
                    result.next_cursor =
                        result.records.last().map(|record| record.position.clone());
                    break 'pages;
                }
                if result.records.len() == limit {
                    result.next_cursor =
                        result.records.last().map(|record| record.position.clone());
                    break 'pages;
                }
            }
            let Some(next) = page.next_cursor else { break };
            before = Some(next);
        }
        result.records.reverse();
        ensure_page_bound(&result)?;
        Ok(result)
    }

    fn matches_search(
        &self,
        record: &TraceRecord,
        terms: &[&str],
    ) -> Result<bool, ConversationStoreError> {
        let mut search = SearchTerms::new(terms);
        search.add(&record.kind)?;
        search.add(&record.state)?;
        search.add(&record.preview)?;
        search.add(&record.location.attempt_id)?;
        search.add(&record.location.step_id)?;
        search.add(&record.native_id)?;
        search.add(&record.id)?;
        if let Some(tool) = &record.tool {
            search.add(&(&tool.name, &tool.tool_id, &tool.call_id, &tool.detail))?;
        }
        if search.matched() {
            return Ok(true);
        }
        let original_kind = match record.kind {
            TraceKind::User | TraceKind::Context => Some("inbound_turn_adopted"),
            TraceKind::Request => Some("model_request_started"),
            TraceKind::Assistant => Some("assistant_message_committed"),
            _ => None,
        };
        let sequence = record.position.sequence()?;
        let original = if let Some(kind) = original_kind {
            self.store.read_presentation_events(&FactQuery {
                scope: FactScope::All,
                kinds: vec![kind],
                before: None,
                after: sequence.saturating_sub(1),
                through: sequence,
                ascending: true,
                limit: 1,
            })?
        } else {
            Vec::new()
        };
        let message_ids = match original.first().map(|envelope| &envelope.event) {
            Some(RuntimeEvent::InboundTurnAdopted { message_ids }) => message_ids.as_slice(),
            Some(RuntimeEvent::AssistantMessageCommitted { message_id, .. }) => {
                std::slice::from_ref(message_id)
            }
            _ => record.message_id.as_slice(),
        };
        for message in self.store.load_messages(message_ids)? {
            search.add(&message)?;
        }
        if let Some(RuntimeEvent::ModelRequestStarted { request_id, .. }) =
            original.first().map(|envelope| &envelope.event)
        {
            let request = self.store.load_request_snapshot(request_id)?;
            search.add(&(
                &request.request_id,
                &request.provider_id,
                &request.invocation,
                &request.effective_system_prompt,
                &request.tool_definitions,
                &request.response_schema,
            ))?;
            if !search.matched()
                && let Some(TraceRequestPredecessor::Available {
                    request_id: Some(previous),
                    ..
                }) = record.request.as_ref().map(|request| &request.predecessor)
            {
                let previous = self.store.load_request_snapshot(previous)?;
                search.add(&(
                    &previous.effective_system_prompt,
                    &previous.invocation,
                    &previous.tool_definitions,
                ))?;
            }
        }
        if let Some(occurrence) = record
            .tool
            .as_ref()
            .and_then(|tool| tool.occurrence.as_ref())
            && let CanonicalContentLocator::ByLedgerPosition { position } = occurrence.locator
            && position > 0
        {
            let page = self.store.load_canonical_page(Some(position - 1), 1)?;
            if page.next_position == Some(position)
                && let Some(MessageBlock::Assistant(assistant)) = page.messages.first()
                && let Some(AssistantContentBlock::ToolCall(call)) =
                    assistant.content.get(occurrence.block_index.get() as usize)
            {
                search.add(call)?;
            }
        }
        Ok(search.matched())
    }
}

struct SearchTerms<'a> {
    remaining: Vec<&'a str>,
}

impl<'a> SearchTerms<'a> {
    fn new(terms: &[&'a str]) -> Self {
        Self {
            remaining: terms.to_vec(),
        }
    }

    fn matched(&self) -> bool {
        self.remaining.is_empty()
    }

    fn add(&mut self, value: &impl Serialize) -> Result<(), ConversationStoreError> {
        if !self.matched() {
            let value = serde_json::to_value(value)
                .map_err(|error| ConversationStoreError::Storage(error.to_string()))?;
            self.scan(&value);
        }
        Ok(())
    }

    fn scan(&mut self, value: &Value) {
        if self.matched() {
            return;
        }
        match value {
            Value::String(value) => self.scan_text(value),
            Value::Array(values) => values.iter().for_each(|value| self.scan(value)),
            Value::Object(entries) => {
                for (key, value) in entries {
                    if key != "provider_state" {
                        self.scan_text(key);
                        self.scan(value);
                    }
                }
            }
            Value::Number(value) => self.scan_text(&value.to_string()),
            Value::Bool(value) => self.scan_text(if *value { "true" } else { "false" }),
            Value::Null => {}
        }
    }

    fn scan_text(&mut self, value: &str) {
        let value = value.to_lowercase();
        self.remaining.retain(|term| !value.contains(term));
    }
}
