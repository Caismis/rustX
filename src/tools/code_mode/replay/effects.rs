use crate::message::content::FileReference;
use crate::tools::types::{
    ToolDefinition, ToolExecutionResult, ToolExecutionStatus, ToolOrigin, ToolResultContent,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const AGENT_RECEIPT_FIELDS: &[&str] = &[
    "agent_id",
    "activation_id",
    "activation_started",
    "instance_id",
    "native_activation_id",
    "child_conversation_id",
    "profile",
    "once",
    "message_id",
    "truncated",
    "status",
    "outcome",
    "reason",
];

/// Only the native result of a known operation can produce a receipt. Never
/// inspect JS return values, console output or arbitrary extension content.
pub(super) fn receipt(tool: &ToolDefinition, result: &ToolExecutionResult) -> Option<Value> {
    if result.status != ToolExecutionStatus::Success {
        let status = match result.status {
            ToolExecutionStatus::Failed { .. } => "failed",
            ToolExecutionStatus::Denied { .. } => "denied",
            ToolExecutionStatus::Cancelled { .. } => "cancelled",
            ToolExecutionStatus::TimedOut => "timed_out",
            ToolExecutionStatus::OutcomeUnknown { .. } => "outcome_unknown",
            ToolExecutionStatus::Success => unreachable!(),
        };
        let mut receipt = json!({"tool_id":tool.id, "status":status});
        if let Some(workflow) = &result.workflow {
            receipt["result"] = json!(workflow);
        }
        return Some(receipt);
    }
    let fields = if let Some(workflow) = &result.workflow {
        json!(workflow)
    } else if tool.origin != ToolOrigin::Builtin {
        return None;
    } else if tool.id.as_str() == "tool-job_list" {
        let [ToolResultContent::Json { value }] = result.content.as_slice() else {
            return None;
        };
        let jobs = value["jobs"].as_array()?;
        let ids = jobs
            .iter()
            .take(8)
            .filter_map(|job| job.get("id"))
            .collect::<Vec<_>>();
        json!({"job_ids":ids, "total":jobs.len()})
    } else if let Some(effect) = result.todo_effects.first() {
        json!(effect.snapshot.counts)
    } else {
        let [ToolResultContent::Json { value }] = result.content.as_slice() else {
            return None;
        };
        let (value, keys): (&Value, &[&str]) = match tool.id.as_str() {
            "tool-bash" if value.get("job_id").is_some() => (value, &["job_id", "status"]),
            "tool-job_output" | "tool-job_kill" => {
                (&value["job"], &["id", "owner_agent_id", "status"])
            }
            "tool-agent__spawn" | "tool-agent__send" | "tool-agent__answer"
            | "tool-agent__stop" => (value, AGENT_RECEIPT_FIELDS),
            "native.session__send" => (value, &["as", "message_id", "delivery", "session_id"]),
            "native.schedule_create" | "native.schedule_edit" => {
                (value, &["id", "revision", "status", "deleted"])
            }
            "native.create_goal" | "native.update_goal" => {
                (&value["goal"], &["id", "revision", "phase"])
            }
            "native.fleet_task" if value["kind"] == "conflict" => {
                return Some(json!({"tool_id":tool.id,"status":"conflict"}));
            }
            "native.fleet_task" if value["kind"] == "task" => (
                &value["task"],
                &["fleet_id", "task_id", "revision", "status"],
            ),
            "native.fleet_spawn" | "native.fleet_manage" | "native.fleet_post" => (
                value,
                &[
                    "fleet_id",
                    "membership_id",
                    "message_id",
                    "session_id",
                    "run_id",
                    "task_id",
                    "revision",
                ],
            ),
            _ => return None,
        };
        let mut fields = json!({});
        for key in keys {
            if let Some(v) = value.get(*key)
                && (v.is_string() || v.is_number() || v.is_boolean())
            {
                fields[*key] = v.clone();
            }
        }
        fields
    };
    // A task receipt carries three native identities in addition to the public address.
    let limit = if crate::tools::native::is_agent_control(&tool.name) {
        1024
    } else {
        512
    };
    if fields.to_string().len() > limit {
        return Some(json!({"tool_id":tool.id, "details_omitted":true}));
    }
    Some(json!({"tool_id": tool.id,"result":fields}))
}

#[derive(Default)]
pub(super) struct Effects {
    rows: BTreeMap<u32, Value>,
    artifacts: BTreeMap<u32, Vec<FileReference>>,
    omitted: bool,
    pub(super) user_input: bool,
}

impl Effects {
    pub(super) fn record_artifacts(&mut self, id: u32, artifacts: &[FileReference]) {
        if !artifacts.is_empty() {
            self.artifacts.insert(id, artifacts.to_vec());
        }
    }

    pub(super) fn attach(&mut self, result: &mut ToolExecutionResult) {
        // Archive export and lineage copies follow canonical file references.
        // They must survive independently of the model-facing receipt limit.
        result
            .artifacts
            .extend(std::mem::take(&mut self.artifacts).into_values().flatten());
        if let Some(summary) = self.summary() {
            result.content.insert(0, summary);
        }
    }

    pub(super) fn record(&mut self, id: u32, receipt: &Value) {
        self.user_input |= matches!(
            receipt["tool_id"].as_str(),
            Some("tool-agent__spawn" | "tool-agent__send")
        ) && receipt["result"]["reason"] == "user_input";
        self.rows.insert(id, receipt.clone());
        if self.rows.len() > 16 {
            self.rows.pop_last();
            self.omitted = true;
        }
    }

    pub(super) fn summary(&self) -> Option<ToolResultContent> {
        if self.rows.is_empty() {
            return None;
        }
        Some(ToolResultContent::Json {
            value: json!({"native_receipts":self.rows,"omitted":self.omitted}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_are_bounded_and_preserve_child_order() {
        let mut effects = Effects::default();
        for id in (1..=32).rev() {
            effects.record(id, &json!({"tool_id":"test"}));
            effects.record_artifacts(
                id,
                &[FileReference {
                    artifact_id: crate::runtime::ArtifactId::new(format!("artifact_{id}")),
                    name: None,
                    mime_type: None,
                    description: None,
                }],
            );
        }
        let mut result = crate::tools::invocation::terminal(ToolExecutionStatus::Failed {
            error: "script threw".into(),
        });
        effects.attach(&mut result);
        assert_eq!(result.artifacts.len(), 32);
        assert_eq!(result.artifacts[0].artifact_id.as_str(), "artifact_1");
        assert_eq!(result.artifacts[31].artifact_id.as_str(), "artifact_32");
        let Some(ToolResultContent::Json { value }) = result.content.first() else {
            panic!("expected receipts")
        };
        assert_eq!(value["native_receipts"].as_object().unwrap().len(), 16);
        assert_eq!(value["native_receipts"]["1"]["tool_id"], "test");
        assert!(value["native_receipts"]["17"].is_null());
        assert_eq!(value["omitted"], true);
    }
}
