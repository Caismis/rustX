use super::WorkflowExecutionContext;
use rustx_declarations::capabilities::selection::ExactToolSelector;
use rustx_transcript::tools::output::stdout::{
    BoundedStdoutCapture, StdoutContent, StdoutFormat, StdoutRef,
};
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionResult, ToolExecutionStatus, ToolInvocationId, ToolResultContent,
};
use {
    super::{
        Deserialize, RuntimeEvent, RuntimeEventEnvelope, Serialize, Utc, Value, WorkflowRun,
        WorkflowRunError, WorkflowRuntime, bound_workflow_diagnostic, execution, expressions,
        workflow_event_id,
    },
    rustx_transcript::runtime::workflow::WorkflowNodeInstance,
};
use {
    crate::tools::invocation::{
        FixedLeafArguments, InvocationControlFailure, LeafInvocationError, LeafInvocationEvent,
        invoke_fixed_leaf,
    },
    rustx_host::tools::terminal,
    rustx_transcript::tools::invocation::NativeInvocationFact,
};

pub(super) fn eligible(definition: &ToolDefinition) -> bool {
    definition.execution_policy
        != rustx_transcript::tools::types::ToolExecutionPolicy::BackgroundOnly
        && !definition
            .id
            .as_str()
            .starts_with(rustx_transcript::runtime::workflow::WORKFLOW_TOOL_ID_PREFIX)
        && !(definition.origin == rustx_transcript::tools::types::ToolOrigin::Builtin
            && (crate::tools::native::is_agent_control(&definition.name)
                || crate::tools::native::session::NAMES.contains(&definition.name.as_str())
                || crate::tools::native::fleet::NAMES.contains(&definition.name.as_str())
                || crate::tools::native::is_domain_control(&definition.name)))
}

/// One builtin Tool an author can choose for a Tool node: its name and the
/// tool-owned description and argument schema an authoring form is built from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowToolChoice {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<rustx_transcript::tools::invocation::McpIcon>,
    pub input_schema: std::sync::Arc<Value>,
    /// The fixed result a node of this Tool commits.
    pub result: WorkflowToolResult,
}

#[derive(Debug, Clone)]
pub enum WorkflowToolArguments {
    Value {
        value: super::WorkflowValue,
        schema: std::sync::Arc<Value>,
    },
    Code {
        language: super::WorkflowCodeLanguage,
        variables: super::BTreeMap<String, super::WorkflowValue>,
        code: String,
    },
}

impl WorkflowToolArguments {
    pub(super) fn evaluate(
        &self,
        input: &Value,
        values: &execution::Variables,
    ) -> Result<FixedLeafArguments, WorkflowRunError> {
        match self {
            Self::Value { value, .. } => {
                super::evaluate_value(value, input, values).map(FixedLeafArguments::Native)
            }
            Self::Code {
                language,
                variables,
                code,
            } => {
                let inputs = expressions::evaluate_object(
                    variables.iter().map(|(name, value)| (name.as_str(), value)),
                    input,
                    values,
                )?;
                Ok(FixedLeafArguments::WorkflowCode(super::code::arguments(
                    *language, inputs, code,
                )))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum WorkflowToolProjection {
    Native(WorkflowToolResult),
    Code { schema: Value },
}

impl WorkflowToolProjection {
    pub(super) fn schema(&self) -> Value {
        match self {
            Self::Native(result) => tool_result_schema(result),
            Self::Code { schema } => schema.clone(),
        }
    }

    pub(super) fn stdout_capture(
        &self,
        selector: &ExactToolSelector,
    ) -> Option<BoundedStdoutCapture> {
        let format = match self {
            Self::Code { .. } => StdoutFormat::Code,
            Self::Native(result) if matches!(selector, ExactToolSelector::Builtin { name } if name == crate::tools::native::BASH_TOOL_NAME) => {
                match result {
                    WorkflowToolResult::Text {} => StdoutFormat::Text,
                    WorkflowToolResult::Json { schema }
                        if schema["properties"]["stdout"]["type"] == "string" =>
                    {
                        StdoutFormat::BashString
                    }
                    WorkflowToolResult::Json { .. } => StdoutFormat::Bash,
                }
            }
            Self::Native(_) => return None,
        };
        Some(BoundedStdoutCapture::new(
            format,
            rustx_transcript::runtime::workflow::MAX_VALUE_BYTES,
        ))
    }

    pub(super) async fn project(
        &self,
        result: &ToolExecutionResult,
        node: &WorkflowNodeInstance,
        stdout: Option<&BoundedStdoutCapture>,
        context: &WorkflowExecutionContext,
        cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> Result<Value, WorkflowRunError> {
        if matches!(self, Self::Code { .. }) && result.exit_code == Some(127) {
            return Err(WorkflowRunError::ToolFailed {
                node: node.to_string(),
                status: ToolExecutionStatus::Failed {
                    error: "Code runner exited with code 127. For Python, check the workspace .venv or install uv >= 0.10.0 on the execution host PATH and reopen the session. For JavaScript, check that node is on the execution host PATH.".into(),
                },
            });
        }
        if result.status != ToolExecutionStatus::Success {
            return Err(WorkflowRunError::ToolFailed {
                node: node.to_string(),
                status: bounded_status(&result.status),
            });
        }
        let Some(stdout) = stdout else {
            return match self {
                Self::Native(projection) => tool_result_project(projection, result, node),
                Self::Code { .. } => Err(WorkflowRunError::InvalidValue(
                    "Code has no result channel".into(),
                )),
            };
        };
        let output = stdout
            .take_complete()
            .map_err(WorkflowRunError::InvalidValue)?;
        let value = match self {
            Self::Native(_) => {
                let [ToolResultContent::Json { value }] = result.content.as_slice() else {
                    return Err(WorkflowRunError::InvalidValue(
                        "Bash result has no single structured JSON part".into(),
                    ));
                };
                stdout
                    .format
                    .native_value(value, &output, stdout.limit)
                    .map_err(|error| WorkflowRunError::InvalidValue(error.into()))?
            }
            Self::Code { .. } => {
                let bytes = match output {
                    StdoutContent::Inline(bytes) => bytes,
                    StdoutContent::Artifact(reference) => {
                        let store = context.native.runtime.artifacts().clone();
                        let cancellation = cancellation.clone();
                        tokio::task::spawn_blocking(move || {
                            read_code_stdout(&store, &reference, &cancellation)
                        })
                        .await
                        .map_err(|error| WorkflowRunError::InvalidValue(error.to_string()))??
                    }
                };
                serde_json::from_slice(&bytes).map_err(|_| {
                    WorkflowRunError::InvalidValue("Code stdout must be one JSON object".into())
                })?
            }
        };
        expressions::bounded_value_bytes(&value)?;
        execution::validate_commit(&self.schema(), &value)?;
        Ok(value)
    }
}

fn read_code_stdout(
    store: &crate::tools::ArtifactStore,
    reference: &StdoutRef,
    cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
) -> Result<Vec<u8>, WorkflowRunError> {
    let mut bytes = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut space = false;
    let separator = |byte| matches!(byte, b'[' | b']' | b'{' | b'}' | b',' | b':');
    crate::tools::output::read_stdout(store, reference, cancellation, |page| {
        for &byte in page {
            if !quoted && matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                space = true;
                continue;
            }
            if space && !separator(byte) && bytes.last().is_some_and(|&last| !separator(last)) {
                bytes.push(b' ');
            }
            space = false;
            if bytes.len() >= rustx_transcript::runtime::workflow::MAX_VALUE_BYTES {
                return Err(std::io::Error::other(
                    "structured stdout exceeds its byte bound",
                ));
            }
            bytes.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'"' {
                quoted = !quoted;
            } else if quoted && byte == b'\\' {
                escaped = true;
            }
        }
        Ok(())
    })
    .map_err(|error| WorkflowRunError::InvalidValue(error.to_string()))?;
    Ok(bytes)
}

/// The builtin Tools a Workflow Tool node can select at all, in the native
/// order. Authoring presents these as choices; admission against the
/// adopted generation remains the only authority.
#[must_use]
pub fn selectable_builtin_tools() -> Vec<WorkflowToolChoice> {
    crate::tools::native::definitions(
        crate::tools::native::NativeToolPolicies::default(),
        &crate::runtime::subagent::AgentCatalog::default(),
    )
    .into_iter()
    .filter(|(definition, policy)| {
        definition.origin == rustx_transcript::tools::types::ToolOrigin::Builtin
            && *policy == rustx_transcript::tools::deadline::ForegroundPolicy::Leaf
            && definition.name != crate::tools::ASK_USER_TOOL_NAME
            && eligible(definition)
    })
    .map(|(mut definition, _)| {
        let result = if definition.name == crate::tools::native::BASH_TOOL_NAME {
            definition.input_schema = std::sync::Arc::new(crate::tools::native::fixed_bash_input_schema());
            definition.description = "Run one foreground Bash command until it exits or the earliest command, host or ancestor deadline stops it.".into();
            tool_result_declared(Some(&crate::tools::native::bash_workflow_output_schema()))
        } else {
            WorkflowToolResult::Text {}
        };
        WorkflowToolChoice {
            result,
            name: definition.name,
            description: definition.description,
            title: None,
            icons: Vec::new(),
            input_schema: definition.input_schema,
        }
    })
    .collect()
}

impl WorkflowRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn invoke_tool(
        &self,
        run: &WorkflowRun,
        context: &WorkflowExecutionContext,
        node: &WorkflowNodeInstance,
        selector: &ExactToolSelector,
        arguments: &FixedLeafArguments,
        command_timeout: Option<std::time::Duration>,
        stdout: Option<rustx_transcript::tools::output::stdout::BoundedStdoutCapture>,
        id: &ToolInvocationId,
        cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> Result<(ToolExecutionResult, bool), WorkflowRunError> {
        let definition = run.tools.get(selector).ok_or_else(|| {
            WorkflowRunError::CapabilityNotAdmitted(
                "capability was not admitted to this Workflow".into(),
            )
        })?;
        self.read_model.node(node, |view| {
            view.bash_deadline = None;
            view.invocation = Some(id.clone());
            view.tool_id = Some(definition.id.clone());
        });
        let waiting = |reason| {
            self.read_model.node(node, |view| {
                view.state = super::read_model::WorkflowState::Waiting { reason };
            });
        };
        let observe = |event| {
            use rustx_transcript::runtime::workflow::read_model::WorkflowWait;
            match event {
                LeafInvocationEvent::Fact(fact) => {
                    let prepared = matches!(fact, NativeInvocationFact::Prepared { .. });
                    let started = matches!(fact, NativeInvocationFact::Started);
                    self.emit_native(run, id, &definition.id, fact);
                    if prepared && let Some(effects) = &run.effects {
                        effects
                            .owner(
                                node,
                                super::scheduled::lifecycle::ScheduledEffectOwner::Tool {
                                    invocation: id.clone(),
                                },
                            )
                            .map_err(|error| {
                                InvocationControlFailure::Authority(error.to_string())
                            })?;
                    }
                    if started {
                        if let Some(requested) = command_timeout {
                            let limit = super::fixed_bash::deadline(
                                context.native.leaf_policy,
                                requested,
                                context.ancestor_remaining(cancellation),
                            );
                            self.read_model
                                .node(node, |view| view.bash_deadline = Some(limit));
                        }
                        waiting(if definition.name == crate::tools::ASK_USER_TOOL_NAME {
                            WorkflowWait::Questionnaire
                        } else {
                            WorkflowWait::Tool
                        });
                    }
                }
                LeafInvocationEvent::Authorizing => waiting(WorkflowWait::Approval),
            }
            Ok(())
        };
        let outcome = invoke_fixed_leaf(
            &context.invocation_scope(cancellation),
            id.clone(),
            definition,
            arguments,
            stdout,
            observe,
        )
        .await;
        match outcome {
            Ok(settled) => {
                let confirmed = settled.settlement
                    == rustx_transcript::tools::deadline::ToolSettlementCertainty::Confirmed;
                if !confirmed && let Some(effects) = &run.effects {
                    effects.unproven(node, "native Tool outcome is unconfirmed; inspect its original owner, never replay the Workflow");
                }
                Ok((settled.result, confirmed))
            }
            Err(LeafInvocationError::Rejected(error)) => Err(WorkflowRunError::InvalidValue(error)),
            Err(LeafInvocationError::Unavailable(error)) => {
                Err(WorkflowRunError::IdentityChanged(error))
            }
            Err(LeafInvocationError::Control(InvocationControlFailure::Authority(error))) => {
                Err(WorkflowRunError::InvocationAuthority(error))
            }
            Err(LeafInvocationError::Control(InvocationControlFailure::TerminalityUnproven(
                detail,
            ))) => {
                if let Some(effects) = &run.effects {
                    effects.unproven(node, &detail);
                }
                Ok((
                    terminal(ToolExecutionStatus::OutcomeUnknown { detail }),
                    false,
                ))
            }
        }
    }

    pub(super) fn commit_delivery(
        &self,
        run: &WorkflowRun,
        node: &WorkflowNodeInstance,
        invocation: ToolInvocationId,
        files: Vec<rustx_transcript::tools::session_files::SessionFileReference>,
        cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> Result<(), WorkflowRunError> {
        use rustx_session::StoreError;
        let started = run.admitted_nodes.lock().expect("Workflow node starts");
        let event = RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: rustx_events::types::workflow_delivery_event_id(&invocation),
            sequence: 0,
            conversation_id: run.run_id.conversation_id.clone(),
            attempt_id: run.run_id.origin.attempt_id().cloned(),
            turn_id: None,
            timestamp: Utc::now(),
            event: RuntimeEvent::WorkflowDeliveryCommitted {
                invocation,
                after_nodes: *started,
                files,
            },
        };
        let signal = cancellation.clone();
        let committed = self
            .event_store
            .commit_workflow_delivery(event, Box::new(move || signal.is_cancelled()));
        drop(started);
        match committed {
            Ok(event) => {
                self.read_model.publish_committed(event.sequence);
                Ok(())
            }
            Err(StoreError::OperationCancelled) => {
                Err(WorkflowRunError::from_cancellation(cancellation))
            }
            Err(error) => {
                let detail = bound_workflow_diagnostic(format!(
                    "Workflow delivery commit unconfirmed, inspect the original invocation and do not replay the Workflow: {error}"
                ));
                if let Some(effects) = &run.effects {
                    effects.unproven(node, &detail);
                }
                Err(WorkflowRunError::ToolFailed {
                    node: node.to_string(),
                    status: ToolExecutionStatus::OutcomeUnknown { detail },
                })
            }
        }
    }

    fn emit_native(
        &self,
        run: &WorkflowRun,
        id: &ToolInvocationId,
        tool_id: &crate::runtime::identity::ToolId,
        fact: NativeInvocationFact,
    ) {
        let event = RuntimeEvent::NativeToolInvocation {
            invocation_id: id.clone(),
            tool_id: tool_id.clone(),
            fact,
        };
        let event_id = workflow_event_id(&event);
        #[cfg(test)]
        self.observations
            .send_modify(|events| events.push(event.clone()));
        let _ = self
            .event_store
            .record_workflow_progress(RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id,
                sequence: 0,
                conversation_id: run.run_id.conversation_id.clone(),
                attempt_id: run.run_id.origin.attempt_id().cloned(),
                turn_id: None,
                timestamp: Utc::now(),
                event,
            });
    }
}

fn bounded_status(status: &ToolExecutionStatus) -> ToolExecutionStatus {
    match status {
        ToolExecutionStatus::Failed { error } => ToolExecutionStatus::Failed {
            error: bound_workflow_diagnostic(error.clone()),
        },
        ToolExecutionStatus::Denied { reason } => ToolExecutionStatus::Denied {
            reason: bound_workflow_diagnostic(reason.clone()),
        },
        ToolExecutionStatus::OutcomeUnknown { detail } => ToolExecutionStatus::OutcomeUnknown {
            detail: bound_workflow_diagnostic(detail.clone()),
        },
        status => status.clone(),
    }
}

/// Only the native Bash projection owns this tagged stdout contract. A
/// similarly shaped ordinary Tool schema does not opt into artifact access.
pub(super) fn typed_result(
    selector: &super::WorkflowToolSelector,
    result: &WorkflowToolResult,
) -> WorkflowToolResult {
    let mut result = result.clone();
    if let super::WorkflowToolSelector::Builtin { name } = selector
        && name == crate::tools::native::BASH_TOOL_NAME
        && let WorkflowToolResult::Json { schema } = &mut result
        && schema["properties"]["stdout"]
            == crate::tools::native::bash_workflow_output_schema()["properties"]["stdout"]
    {
        schema["properties"]["stdout"] = super::content::schema();
    }
    result
}

pub(super) fn tool_result_schema(result: &WorkflowToolResult) -> Value {
    match result {
        WorkflowToolResult::Json { schema } => schema.clone(),
        WorkflowToolResult::Text {} => serde_json::json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
            "additionalProperties": false,
        }),
    }
}

pub(super) fn validate_provider_output(
    definition: &ToolDefinition,
    result: &ToolExecutionResult,
) -> Result<(), WorkflowRunError> {
    let Some(schema) = crate::tools::mcp::structured_output(definition) else {
        return Ok(());
    };
    let mut parts = result.content.iter().filter_map(|part| match part {
        ToolResultContent::Json { value } => Some(value),
        _ => None,
    });
    let (Some(value), None) = (parts.next(), parts.next()) else {
        return Err(WorkflowRunError::InvalidValue(
            "Expected one structured result from the provider".into(),
        ));
    };
    execution::validate_commit(schema, value)
}

pub(super) fn tool_result_project(
    result: &WorkflowToolResult,
    execution: &rustx_transcript::tools::types::ToolExecutionResult,
    node: &WorkflowNodeInstance,
) -> Result<Value, WorkflowRunError> {
    if execution.status != ToolExecutionStatus::Success {
        return Err(WorkflowRunError::ToolFailed {
            node: node.to_string(),
            status: bounded_status(&execution.status),
        });
    }
    let value = match result {
        WorkflowToolResult::Json { .. } => {
            let mut parts = execution.content.iter().filter_map(|part| match part {
                ToolResultContent::Json { value } => Some(value),
                _ => None,
            });
            match (parts.next(), parts.next()) {
                (Some(value), None) => {
                    expressions::bounded_value_bytes(value)?;
                    value.clone()
                }
                _ => {
                    return Err(WorkflowRunError::InvalidValue(
                        "Tool result has no single structured JSON part".into(),
                    ));
                }
            }
        }
        WorkflowToolResult::Text {} => {
            let mut text = String::new();
            if execution.deliveries.is_empty()
                && !execution
                    .content
                    .iter()
                    .any(|part| matches!(part, ToolResultContent::Text(_)))
            {
                return Err(WorkflowRunError::InvalidValue(
                    "Tool result has no text part".into(),
                ));
            }
            for part in &execution.content {
                if let ToolResultContent::Text(block) = part {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&block.text);
                    if text.len() > rustx_transcript::runtime::workflow::MAX_VALUE_BYTES {
                        return Err(WorkflowRunError::InvalidValue(
                            "Tool text exceeds Workflow value bound".into(),
                        ));
                    }
                }
            }
            serde_json::json!({ "text": text })
        }
    };
    expressions::bounded_value_bytes(&value)?;
    execution::validate_commit(&tool_result_schema(result), &value)?;
    Ok(value)
}

pub use rustx_workflow::tool_result::WorkflowToolResult;

pub(crate) fn tool_result_declared(output_schema: Option<&Value>) -> WorkflowToolResult {
    match output_schema {
        Some(schema)
            if super::schema_type(schema) == Some("object")
                && super::validate_workflow_schema(schema, "Tool result").is_ok() =>
        {
            WorkflowToolResult::Json {
                schema: schema.clone(),
            }
        }
        _ => WorkflowToolResult::Text {},
    }
}
