//! Finite identity headers of live native interactions.
use super::bounded::bounded_clone;
use rustx_events::runtime::interaction::{
    InteractionKind, InteractionRef, InteractionRequest, InteractionSource,
};
use rustx_identity::{ConversationId, ToolId};
use serde::{Deserialize, Serialize};

/// Constructs only finite identity metadata under the Projection boundary.
/// Full immutable native bodies are source-owned and read independently.
#[cfg(any(test, feature = "test-hooks"))]
#[must_use]
pub fn interaction_header(
    value: &rustx_events::runtime::interaction::RoutedInteraction,
) -> super::interaction::ViewInteractionHeader {
    interaction_request_header(&value.request, value.source.clone())
}
pub fn interaction_request_header(
    request: &rustx_events::runtime::interaction::InteractionRequest,
    source: rustx_events::runtime::interaction::InteractionSource,
) -> super::interaction::ViewInteractionHeader {
    use super::interaction::{ViewInteractionHeader as Header, ViewInteractionKind as Kind};
    let kind = match &request.kind {
        InteractionKind::Approval { .. } => Kind::Approval,
        InteractionKind::Questionnaire { .. } => Kind::Questionnaire,
        InteractionKind::Review { .. } => Kind::Review,
    };
    let (original_node, node_path) = match &request.kind {
        InteractionKind::Approval { invocation_id, .. }
        | InteractionKind::Questionnaire { invocation_id, .. } => (
            match invocation_id {
                rustx_transcript::tools::types::ToolInvocationId::Workflow { node, .. } => {
                    Some(node.as_ref())
                }
                _ => None,
            },
            ["kind", "invocation_id", "node"],
        ),
        InteractionKind::Review { review, .. } => (
            Some(review.instance.as_ref()),
            ["kind", "review", "instance"],
        ),
    };
    let workflow_node = original_node
        .and_then(|node| bounded_clone(node, 1024))
        .map(Box::new);
    let workflow_node_deferred = original_node.is_some() && workflow_node.is_none();
    let body = match request.kind {
        InteractionKind::Questionnaire { .. } => bounded_clone(request, 4096),
        _ => None,
    };
    Header {
        source_offset: 0,
        interaction: request.interaction_ref(),
        source,
        request_id: request.id.clone(),
        conversation_id: request.conversation_id.clone(),
        execution: request.execution.clone(),
        kind,
        approval: approval_summary(&request.kind),
        body_complete: body.is_some(),
        body,
        workflow_node,
        workflow_node_deferred,
        workflow_node_path: workflow_node_deferred.then(|| node_path.map(String::from).into()),
    }
}

fn approval_summary(kind: &InteractionKind) -> Option<ViewApprovalSummary> {
    match kind {
        InteractionKind::Approval {
            tool_id,
            tool_name,
            reason,
            mode,
            approval_mode,
            cwd,
            ..
        } => Some(ViewApprovalSummary {
            tool_id: super::tool::inline_tool_id(tool_id),
            tool_name: tool_name.chars().take(256).collect(),
            reason: reason.chars().take(256).collect(),
            mode: *mode,
            approval_mode: *approval_mode,
            cwd: cwd.as_ref().filter(|value| value.len() <= 256).cloned(),
            deferred_fields: {
                let mut fields = vec![vec!["kind".into(), "arguments".into()]];
                if tool_id.as_str().len() > 256 {
                    fields.push(vec!["kind".into(), "tool_id".into()]);
                }
                if tool_name.len() > 256 {
                    fields.push(vec!["kind".into(), "tool_name".into()]);
                }
                if cwd.as_ref().is_some_and(|path| path.len() > 256) {
                    fields.push(vec!["kind".into(), "cwd".into()]);
                }
                if reason.len() > 256 {
                    fields.push(vec!["kind".into(), "reason".into()]);
                }
                fields
            },
        }),
        _ => None,
    }
}

/// Finite display identity of an actionable native request. A missing body is
/// an explicit deferred source, never an empty or reconstructed Questionnaire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewInteractionHeader {
    /// Exact native source offset, stable for this pending lifetime.
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub source_offset: u64,
    pub interaction: InteractionRef,
    pub source: InteractionSource,
    pub request_id: rustx_identity::InteractionId,
    pub conversation_id: ConversationId,
    pub execution: rustx_events::runtime::interaction::InteractionExecution,
    pub kind: ViewInteractionKind,
    pub approval: Option<ViewApprovalSummary>,
    pub body: Option<InteractionRequest>,
    pub body_complete: bool,
    pub workflow_node: Option<Box<rustx_transcript::runtime::workflow::WorkflowNodeInstance>>,
    pub workflow_node_deferred: bool,
    pub workflow_node_path: Option<Vec<String>>,
}
/// Finite decision metadata; business arguments remain an exact deferred native source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewApprovalSummary {
    pub tool_id: Option<ToolId>,
    pub tool_name: String,
    pub reason: String,
    pub mode: rustx_transcript::tools::types::ToolInvocationMode,
    pub approval_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub deferred_fields: Vec<Vec<String>>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViewInteractionKind {
    Approval,
    Questionnaire,
    Review,
}
