//! Disposable observations for a single live runtime instance.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use rustx_types::{
    events::types::{RuntimeEvent, ToolObservationOccurrence},
    runtime::identity::RequestId,
    tools::types::ToolExecutionStatus,
};
use tokio::sync::watch;

use crate::observation::{content::CanonicalContentLocator, tool::RuntimeClientToolOccurrence};

const RESULT_LIMIT: usize = 1_000;

#[derive(Default)]
struct State {
    revision: u64,
    first_output: Option<(RequestId, u64)>,
    results: VecDeque<(ToolObservationOccurrence, Arc<serde_json::Value>)>,
}

pub(crate) struct LiveInspection(watch::Sender<State>);

impl Default for LiveInspection {
    fn default() -> Self {
        Self(watch::Sender::new(State {
            revision: 1,
            ..State::default()
        }))
    }
}

#[derive(
    Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct TraceLiveInspection {
    pub revision: u64,
    pub first_output_ms: Option<u64>,
    pub tool_result: Option<Arc<serde_json::Value>>,
}

impl LiveInspection {
    pub(crate) fn first_output(&self, request: &RequestId, first_output_ms: u64) {
        self.update(|state| state.first_output = Some((request.clone(), first_output_ms)));
    }

    pub(crate) fn clear_request(&self) {
        self.0.send_if_modified(|state| {
            if state.first_output.take().is_none() {
                return false;
            }
            state.revision += 1;
            true
        });
    }

    pub(crate) fn event(
        &self,
        event: &RuntimeEvent,
        occurrence: Option<&ToolObservationOccurrence>,
    ) {
        if let RuntimeEvent::ToolExecutionCompleted { result, .. } = event
            && matches!(result.status, ToolExecutionStatus::Success)
            && let Some(occurrence) = occurrence
            && let Ok(value) = serde_json::to_value(&result.content)
        {
            self.update(|state| {
                if state.results.len() == RESULT_LIMIT {
                    state.results.pop_front();
                }
                state
                    .results
                    .push_back((occurrence.clone(), Arc::new(value)));
            });
        }
    }

    fn update(&self, apply: impl FnOnce(&mut State)) {
        self.0.send_modify(|state| {
            apply(state);
            state.revision += 1;
        });
    }

    pub(crate) async fn read(
        &self,
        request: Option<&RequestId>,
        tool: Option<&RuntimeClientToolOccurrence>,
        after: Option<u64>,
    ) -> TraceLiveInspection {
        let mut changes = self.0.subscribe();
        if after == Some(changes.borrow_and_update().revision) {
            let _ = tokio::time::timeout(Duration::from_secs(2), changes.changed()).await;
        }
        let state = changes.borrow();
        let first_output_ms = state
            .first_output
            .as_ref()
            .and_then(|(id, millis)| (request == Some(id)).then_some(*millis));
        let tool_result = tool.and_then(|tool| {
            let CanonicalContentLocator::ByLedgerPosition { position } = tool.locator else {
                return None;
            };
            state.results.iter().rev().find_map(|(owner, result)| {
                (owner.ledger_position == position && owner.block_index == tool.block_index)
                    .then(|| Arc::clone(result))
            })
        });
        TraceLiveInspection {
            revision: state.revision,
            first_output_ms,
            tool_result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_types::{
        message::types::ContentBlockIndex,
        runtime::identity::{ToolCallId, ToolId},
        tools::types::{ToolExecutionResult, ToolResultContent},
    };

    #[test]
    fn retains_successful_results_by_count_only() {
        let live = LiveInspection::default();
        let mut result = ToolExecutionResult {
            workflow: None,
            status: ToolExecutionStatus::Success,
            content: vec![],
            duration_ms: 1,
            exit_code: None,
            artifacts: vec![],
            deliveries: vec![],
            truncation: None,
            managed_output: None,
        };
        for position in 0..=RESULT_LIMIT as u64 {
            if position == RESULT_LIMIT as u64 {
                result.content.push(ToolResultContent::Json {
                    value: serde_json::json!("x".repeat(65_537)),
                });
            }
            let occurrence = ToolObservationOccurrence {
                ledger_position: position,
                block_index: ContentBlockIndex::new(0),
                tool_ordinal: position,
            };
            live.event(
                &RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: ToolCallId::new("call"),
                    tool_id: ToolId::new("tool"),
                    result: Arc::new(result.clone()),
                },
                Some(&occurrence),
            );
        }
        let results = &live.0.borrow().results;
        assert_eq!(results.len(), RESULT_LIMIT);
        assert_eq!(results.front().unwrap().0.ledger_position, 1);
        assert_eq!(
            results.back().unwrap().0.ledger_position,
            RESULT_LIMIT as u64
        );
    }

    #[tokio::test]
    async fn follows_first_output_and_result_on_the_exact_live_owner() {
        let live = LiveInspection::default();
        let request = RequestId::new("request");
        let other = RequestId::new("other");
        let occurrence = ToolObservationOccurrence {
            ledger_position: 3,
            block_index: ContentBlockIndex::new(2),
            tool_ordinal: 0,
        };
        let tool = RuntimeClientToolOccurrence {
            locator: CanonicalContentLocator::ByLedgerPosition { position: 3 },
            block_index: occurrence.block_index,
        };
        let initial = live.read(Some(&request), Some(&tool), None).await;
        assert_eq!(initial.first_output_ms, None);
        assert_eq!(initial.tool_result, None);
        live.first_output(&request, 123);
        let value = serde_json::json!({"source": "tool"});
        let content = vec![ToolResultContent::Json { value }];
        live.event(
            &RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: ToolCallId::new("call"),
                tool_id: ToolId::new("tool"),
                result: Arc::new(ToolExecutionResult {
                    workflow: None,
                    status: ToolExecutionStatus::Success,
                    content: content.clone(),
                    duration_ms: 42,
                    exit_code: None,
                    artifacts: vec![],
                    deliveries: vec![],
                    truncation: None,
                    managed_output: None,
                }),
            },
            Some(&occurrence),
        );
        let current = live
            .read(Some(&request), Some(&tool), Some(initial.revision))
            .await;
        assert_eq!(current.first_output_ms, Some(123));
        assert_eq!(
            current.tool_result.as_deref(),
            Some(&serde_json::to_value(content).unwrap())
        );
        assert_eq!(
            live.read(Some(&other), None, None).await.first_output_ms,
            None
        );
        live.clear_request();
        assert_eq!(
            live.read(Some(&request), None, None).await.first_output_ms,
            None
        );
        assert_eq!(
            LiveInspection::default()
                .read(None, Some(&tool), None)
                .await
                .tool_result,
            None
        );
    }
}
