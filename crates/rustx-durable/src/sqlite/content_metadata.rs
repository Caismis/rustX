//! Borrowed native metadata; payload trees are never copied for display indexes.
use rustx_types::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx_types::observation::content::ContentRef;
use rustx_types::runtime::identity::{ToolCallId, ToolId};
use serde::{Serialize, Serializer, ser::SerializeMap as _};
pub struct MessageMetadata<'a>(pub &'a MessageBlock, pub Option<ContentRef>);
impl Serialize for MessageMetadata<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self.0 {
            MessageBlock::User(user) => {
                map.serialize_entry("role", "user")?;
                map.serialize_entry("id", &user.id)?;
                map.serialize_entry("source", &user.source)?;
                map.serialize_entry("kind", &user.kind)?;
                if let Some(timestamp) = user.timestamp {
                    map.serialize_entry("timestamp", &timestamp)?;
                }
            }
            MessageBlock::Assistant(assistant) => {
                map.serialize_entry("role", "assistant")?;
                map.serialize_entry("id", &assistant.id)?;
            }
            MessageBlock::Tool(tool) => {
                map.serialize_entry("role", "tool")?;
                map.serialize_entry("id", &tool.id)?;
                map.serialize_entry("occurrence", &tool.occurrence)?;
                map.serialize_entry("tool_call_id", &tool.tool_call_id)?;
                map.serialize_entry("tool_id", &tool.tool_id)?;
                map.serialize_entry("result", &ResultMetadata(&tool.result, self.1.as_ref()))?;
            }
        }
        map.end()
    }
}
struct ResultMetadata<'a>(
    &'a rustx_types::tools::types::ToolExecutionResult,
    Option<&'a ContentRef>,
);
impl Serialize for ResultMetadata<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let result = self.0;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", &result.status)?;
        map.serialize_entry("duration_ms", &result.duration_ms)?;
        map.serialize_entry("artifacts", &result.artifacts)?;
        if let Some(value) = &result.workflow {
            map.serialize_entry("workflow", value)?;
        }
        if let Some(value) = &result.exit_code {
            map.serialize_entry("exit_code", value)?;
        }
        if let Some(value) = &result.truncation {
            map.serialize_entry("truncation", value)?;
        }
        if let Some(value) = &result.managed_output {
            map.serialize_entry("managed_output", value)?;
        }
        if let Some(reference) = self.1 {
            map.serialize_entry("todo_effects_ref", reference)?;
        } else if !result.todo_effects.is_empty() {
            map.serialize_entry("todo_effects", &result.todo_effects)?;
        }
        if !result.deliveries.is_empty() {
            map.serialize_entry("deliveries", &result.deliveries)?;
        }
        map.end()
    }
}
pub struct AssistantMetadata<'a>(pub &'a AssistantContentBlock);
impl Serialize for AssistantMetadata<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self.0 {
            AssistantContentBlock::Text(_) => map.serialize_entry("type", "text")?,
            AssistantContentBlock::Refusal(_) => map.serialize_entry("type", "refusal")?,
            AssistantContentBlock::Image(_) => map.serialize_entry("type", "image")?,
            AssistantContentBlock::Reasoning(reasoning) => {
                map.serialize_entry("type", "reasoning")?;
                if let Some(state) = &reasoning.provider_state {
                    map.serialize_entry("provider_state", state)?;
                }
            }
            AssistantContentBlock::ToolCall(call) => {
                map.serialize_entry("type", "tool_call")?;
                map.serialize_entry("id", &call.id)?;
                map.serialize_entry("tool_id", &call.tool_id)?;
                map.serialize_entry("name", &call.name)?;
            }
        }
        map.end()
    }
}
#[derive(Serialize)]
pub struct PublicationMetadata<'a> {
    pub id: &'a ToolCallId,
    pub tool_id: &'a ToolId,
    pub name: &'a str,
}
impl PublicationMetadata<'_> {
    #[must_use]
    pub fn tagged(&self) -> TaggedPublication<'_> {
        TaggedPublication {
            kind: "tool_call",
            metadata: self,
        }
    }
}
#[derive(Serialize)]
pub struct TaggedPublication<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    metadata: &'a PublicationMetadata<'a>,
}
#[derive(Serialize)]
pub struct AuditMetadata<'a> {
    pub block_index: &'a ContentBlockIndex,
    pub call_id: &'a ToolCallId,
    pub tool_id: &'a ToolId,
    pub name: &'a str,
    pub complete: &'a bool,
}
impl AuditMetadata<'_> {
    #[must_use]
    pub fn tagged(&self) -> TaggedAudit<'_> {
        TaggedAudit {
            kind: "proposed_tool_call",
            metadata: self,
        }
    }
}
#[derive(Serialize)]
pub struct TaggedAudit<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    metadata: &'a AuditMetadata<'a>,
}
