use std::collections::BTreeMap;
use std::sync::OnceLock;

use rustx_code_mode_protocol::{MAX_STORE_CHARS, MAX_STORE_VALUE_CHARS, StoreChanges};
use serde_json::Value;

use crate::message::content::TextBlock;
use crate::tools::deadline::ToolCancellationCause;
use crate::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};

type Values = BTreeMap<String, Value>;
const ROLLBACK: &str = "Store changes were discarded. External actions were not rolled back.";

#[derive(Clone, Copy)]
pub(crate) struct Invocation<'a> {
    snapshot: &'a Values,
    staged: &'a OnceLock<StoreChanges>,
}

impl Invocation<'_> {
    pub(crate) fn snapshot(self) -> Values {
        self.snapshot.clone()
    }

    pub(crate) fn stage(self, changes: StoreChanges) -> Result<(), String> {
        if changes.set.keys().any(|key| changes.delete.contains(key)) {
            return Err(format!("Conflicting Code Mode store changes. {ROLLBACK}"));
        }
        self.staged
            .set(changes)
            .map_err(|_| format!("Code Mode store was staged twice. {ROLLBACK}"))
    }
}

pub(crate) struct Batch {
    values: Values,
    chars: usize,
    staged: Vec<OnceLock<StoreChanges>>,
}

impl Batch {
    pub(crate) fn new(values: Values, slots: usize) -> Self {
        let chars = values
            .iter()
            .map(|(key, value)| entry_chars(key, value))
            .sum();
        Self {
            values,
            chars,
            staged: (0..slots).map(|_| OnceLock::new()).collect(),
        }
    }

    pub(crate) fn invocation(&self, slot: usize) -> Invocation<'_> {
        Invocation {
            snapshot: &self.values,
            staged: &self.staged[slot],
        }
    }

    pub(crate) fn settle(
        &mut self,
        slot: usize,
        result: &mut ToolExecutionResult,
        cancellation: Option<ToolCancellationCause>,
    ) -> bool {
        let pending = self.staged[slot].take();
        if result.status != ToolExecutionStatus::Success {
            return false;
        }
        let (heading, changed) = if let Some(cause) = cancellation {
            result.status = match cause {
                ToolCancellationCause::Attempt(reason) => ToolExecutionStatus::Cancelled {
                    reason,
                    phase: ToolCancellationPhase::DuringExecution,
                },
                ToolCancellationCause::Deadline(_) => ToolExecutionStatus::TimedOut,
            };
            (format!("Script failed\n{ROLLBACK}"), false)
        } else {
            match pending
                .ok_or("Missing Code Mode store outcome")
                .and_then(|delta| self.merge(delta))
            {
                Ok(changed) => ("Script completed".to_owned(), changed),
                Err(reason) => {
                    result.status = ToolExecutionStatus::Failed {
                        error: format!("{reason}. {ROLLBACK}"),
                    };
                    ("Script failed".to_owned(), false)
                }
            }
        };
        // Preserve the host receipt at the front for native consumers. Script
        // text and images follow the settlement heading.
        let index = usize::from(matches!(
            result.content.first(),
            Some(ToolResultContent::Json { value }) if value["native_receipts"].is_object()
        ));
        result
            .content
            .insert(index, ToolResultContent::Text(TextBlock { text: heading }));
        changed
    }

    pub(crate) fn into_values(self) -> Values {
        self.values
    }

    fn merge(&mut self, changes: StoreChanges) -> Result<bool, &'static str> {
        if changes.set.is_empty() && changes.delete.is_empty() {
            return Ok(false);
        }
        let mut chars = self.chars;
        for key in changes.delete.iter().chain(changes.set.keys()) {
            if let Some(old) = self.values.get(key) {
                chars -= entry_chars(key, old);
            }
        }
        for (key, value) in &changes.set {
            let value_chars = value.to_string().encode_utf16().count();
            if value_chars > MAX_STORE_VALUE_CHARS {
                return Err("Code Mode store value exceeds the JSON character limit");
            }
            chars += key.encode_utf16().count() + value_chars;
            if chars > MAX_STORE_CHARS {
                return Err("Code Mode store merge exceeds the total character budget");
            }
        }
        for key in changes.delete {
            self.values.remove(&key);
        }
        self.values.extend(changes.set);
        self.chars = chars;
        Ok(true)
    }
}

fn entry_chars(key: &str, value: &Value) -> usize {
    key.encode_utf16().count() + value.to_string().encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::types::CancellationReason;
    use crate::tools::deadline::ToolDeadlineKind;
    use crate::tools::invocation::terminal;
    use serde_json::json;

    fn write(key: &str, value: Value) -> StoreChanges {
        StoreChanges {
            set: [(key.into(), value)].into(),
            ..Default::default()
        }
    }

    #[test]
    fn siblings_read_one_snapshot_and_merge_in_canonical_order() {
        let mut batch = Batch::new([("key".into(), json!(0))].into(), 2);
        let mut later = write("key", json!(2));
        later.delete.insert("absent".into());
        batch.invocation(1).stage(later).unwrap();
        let first = batch.invocation(0);
        assert_eq!(first.snapshot()["key"], json!(0));
        let mut earlier = write("key", json!(1));
        earlier.set.insert("kept".into(), json!([true, null]));
        earlier.set.insert("absent".into(), json!(true));
        first.stage(earlier).unwrap();
        assert!(first.stage(StoreChanges::default()).is_err());
        for slot in 0..2 {
            let mut result = terminal(ToolExecutionStatus::Success);
            assert!(batch.settle(slot, &mut result, None));
            assert!(
                matches!(&result.content[0], ToolResultContent::Text(block) if block.text == "Script completed")
            );
        }
        assert_eq!(
            batch.into_values(),
            [
                ("key".into(), json!(2)),
                ("kept".into(), json!([true, null]))
            ]
            .into()
        );
    }

    #[test]
    fn settlement_preserves_the_native_receipt_before_the_heading() {
        let mut batch = Batch::new(Values::new(), 1);
        batch.invocation(0).stage(StoreChanges::default()).unwrap();
        let mut result = terminal(ToolExecutionStatus::Success);
        let receipt = ToolResultContent::Json {
            value: json!({"native_receipts":{"1":{"tool_id":"tool-todo_write"}},"omitted":false}),
        };
        result.content.push(receipt.clone());
        batch.settle(0, &mut result, None);
        assert_eq!(result.content[0], receipt);
        assert!(
            matches!(&result.content[1], ToolResultContent::Text(block) if block.text == "Script completed")
        );
    }

    #[test]
    fn merged_overflow_rejects_all_changes_and_keeps_partial_output() {
        let mut batch = Batch::new(Values::new(), 3);
        let mut full = StoreChanges::default();
        for key in ["a", "b", "c", "d"] {
            full.set
                .insert(key.into(), json!("x".repeat(MAX_STORE_VALUE_CHARS - 3)));
        }
        batch.invocation(0).stage(full).unwrap();
        let mut excess = write("new", json!("🙂".repeat((MAX_STORE_VALUE_CHARS - 2) / 2)));
        excess.delete.insert("a".into());
        batch.invocation(1).stage(excess).unwrap();
        batch.invocation(2).stage(write("b", json!(null))).unwrap();
        assert!(batch.settle(0, &mut terminal(ToolExecutionStatus::Success), None));
        assert_eq!(batch.chars, MAX_STORE_CHARS);
        let mut result = terminal(ToolExecutionStatus::Success);
        result.content.push(ToolResultContent::Json {
            value: json!("partial"),
        });
        assert!(!batch.settle(1, &mut result, None));
        assert!(
            matches!(result.status, ToolExecutionStatus::Failed { error } if error.contains("budget") && error.contains(ROLLBACK))
        );
        assert!(
            matches!(&result.content[0], ToolResultContent::Text(block) if block.text == "Script failed")
        );
        assert_eq!(
            result.content[1],
            ToolResultContent::Json {
                value: json!("partial")
            }
        );
        assert!(batch.settle(2, &mut terminal(ToolExecutionStatus::Success), None));
        let values = batch.into_values();
        assert!(values.contains_key("a"));
        assert!(!values.contains_key("new"));
        assert_eq!(values["b"], Value::Null);
    }

    #[test]
    fn non_success_or_cancellation_winner_discards_staged_changes() {
        let reason = CancellationReason::UserRequested;
        for (status, cause, expected) in [
            (
                ToolExecutionStatus::Success,
                Some(ToolCancellationCause::Deadline(ToolDeadlineKind::Hard)),
                ToolExecutionStatus::TimedOut,
            ),
            (
                ToolExecutionStatus::Success,
                Some(ToolCancellationCause::Attempt(reason)),
                ToolExecutionStatus::Cancelled {
                    reason,
                    phase: ToolCancellationPhase::DuringExecution,
                },
            ),
            (
                ToolExecutionStatus::Failed {
                    error: "failed".into(),
                },
                None,
                ToolExecutionStatus::Failed {
                    error: "failed".into(),
                },
            ),
            (
                ToolExecutionStatus::OutcomeUnknown {
                    detail: "lost".into(),
                },
                None,
                ToolExecutionStatus::OutcomeUnknown {
                    detail: "lost".into(),
                },
            ),
        ] {
            let mut batch = Batch::new(Values::new(), 1);
            batch
                .invocation(0)
                .stage(write("key", json!(true)))
                .unwrap();
            let mut result = terminal(status);
            assert!(!batch.settle(0, &mut result, cause));
            assert_eq!(result.status, expected);
            assert!(batch.into_values().is_empty());
        }
    }
}
