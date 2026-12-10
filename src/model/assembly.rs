//! Canonical model stream assembly and validation.
//!
//! Native model consumers share this pure assembler. It validates the
//! canonical `ModelEvent` contract and assembles one ordered output;
//! consumers retain execution, tool and durable-commit authority:
//!
//! - a stream starts with `Started` (or is a bare terminal `Failed` for a
//!   request rejected before provider execution) and has at most one
//!   terminal event;
//! - no event follows the terminal event;
//! - content blocks assemble in contiguous `ContentBlockIndex` order, with
//!   interleaved text, reasoning, refusal, tool-call, and continuation-state
//!   facts targeting their block;
//! - tool calls assemble by call identity: argument deltas and completion
//!   reference a started call, and a call completes exactly once;
//! - a refusal terminal rolls back provisional non-refusal content, so the
//!   committed message holds only the refusal blocks (the provider streams
//!   provisional output that a later refusal invalidates);
//! - provider continuation state attaches to its reasoning block, and the
//!   boundary (greatest-block-index) state is reported for the next request.
//! - the successful `Completed` event is retained as the sole terminal
//!   authority, including its finish reason and terminal usage;
//! - a `ToolCalls` terminal has at least one complete canonical tool call, and
//!   any complete canonical tool call requires a `ToolCalls` terminal.
//!
//! Violations of the canonical contract are explicit
//! [`RuntimeError::ContractViolation`] failures; impossible streams are
//! never silently accepted.
//!
//! This assembler sits **above** the `ToolCall` acceptance boundary owned by
//! the adapters (`src/model/adapter/proposal.rs`). Every tool call it sees is
//! already canonical, so its rejections describe an impossible canonical
//! stream — an internal contract defect — and never a malformed model
//! generation. They stay fail-closed and are deliberately not the retryable
//! `ModelErrorKind::MalformedToolProposal` class: the two are different types
//! and cannot be confused.

use std::collections::BTreeMap;

use crate::message::content::TextBlock;
use crate::message::types::{
    AssistantContentBlock, ContentBlockIndex, ReasoningBlock, RefusalBlock,
};
use crate::model::event::ModelEvent;
use crate::model::finish::ModelFinishReason;
use crate::model::types::ModelUsage;
use crate::runtime::continuation::ProviderContinuationState;
use crate::runtime::identity::ToolCallId;
use crate::runtime::types::RuntimeError;
use crate::tools::types::ToolCall;

/// The assembled result of one completed model turn.
#[derive(Debug, Clone, PartialEq)]
pub struct AssembledTurn {
    /// The finish reason from the canonical `Completed` event consumed by
    /// this assembler.
    pub finish_reason: ModelFinishReason,
    /// The assembled content blocks in index order, after refusal rollback.
    pub content: Vec<AssistantContentBlock>,
    /// The fully assembled tool calls in block order. Only an Agent owner
    /// may authorize their execution; auxiliary consumers reject tools.
    pub tool_calls: Vec<ToolCall>,
    /// The provider continuation state of the boundary reasoning block, when
    /// the stream reported one. Agent execution may retain it; one-shot
    /// auxiliary consumers discard it without continuation authority.
    pub continuation: Option<ProviderContinuationState>,
    /// Final usage: the terminal event's reported usage, else the latest
    /// usage update.
    pub usage: Option<ModelUsage>,
}

/// The in-flight assembly state of one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingCall {
    block_index: ContentBlockIndex,
    completed: bool,
}

/// The terminal fact consumed by the assembler.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AssemblyTerminal {
    /// A successful canonical model completion and its terminal data.
    Completed {
        finish_reason: ModelFinishReason,
        usage: Option<ModelUsage>,
    },
    /// A normalized model failure. It cannot produce an [`AssembledTurn`].
    Failed,
}

/// Assemblies one canonical `ModelEvent` sequence into an ordered message.
///
/// The assembler owns no runtime event emission and no identities; the loop
/// maps stream facts to runtime events and assigns message identities.
#[derive(Debug, Default)]
pub struct ModelEventAssembler {
    blocks: Vec<Option<AssistantContentBlock>>,
    tool_calls: BTreeMap<ToolCallId, PendingCall>,
    completed_calls: Vec<(ContentBlockIndex, ToolCall)>,
    continuation: Option<(ContentBlockIndex, ProviderContinuationState)>,
    latest_usage: Option<ModelUsage>,
    started: bool,
    terminal: Option<AssemblyTerminal>,
}

impl ModelEventAssembler {
    /// Creates an empty assembler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the stream has started at least one tool call.
    #[must_use]
    pub fn has_tool_calls(&self) -> bool {
        !self.tool_calls.is_empty()
    }

    /// Accepts one model event, validating the canonical stream contract.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError::ContractViolation`] when the event violates
    /// the stream contract: an event before `Started` other than a terminal
    /// `Failed`, any event after the terminal event, a second terminal
    /// event, a content delta targeting a foreign or skipped block, or a
    /// tool-call delta that cannot be attributed to an open call.
    pub fn push(&mut self, event: &ModelEvent) -> Result<(), RuntimeError> {
        self.push_inner(event, true)
    }

    /// Validates one text-only consumer event without retaining reasoning text
    /// or provider continuation bytes. Empty reasoning placeholders preserve
    /// canonical block indices and reject foreign continuation envelopes.
    ///
    /// # Errors
    /// Returns a contract violation for invalid stream order, foreign blocks
    /// or any tool proposal. This method grants no tool/continuation authority.
    pub fn push_text_only(&mut self, event: &ModelEvent) -> Result<(), RuntimeError> {
        if matches!(
            event,
            ModelEvent::ToolCallStarted { .. }
                | ModelEvent::ToolCallArgumentsDelta { .. }
                | ModelEvent::ToolCallCompleted { .. }
        ) {
            return Err(violation("text-only model consumer cannot accept tools"));
        }
        self.push_inner(event, false)
    }

    fn push_inner(
        &mut self,
        event: &ModelEvent,
        retain_reasoning: bool,
    ) -> Result<(), RuntimeError> {
        if self.terminal.is_some() {
            return Err(violation("model event after the terminal event"));
        }
        match event {
            ModelEvent::Started => {
                if self.started {
                    return Err(violation("duplicate Started event"));
                }
                self.started = true;
                Ok(())
            }
            ModelEvent::Failed { .. } => {
                self.terminal = Some(AssemblyTerminal::Failed);
                Ok(())
            }
            ModelEvent::Completed {
                finish_reason,
                usage,
            } => {
                if !self.started {
                    return Err(violation("terminal Completed before Started"));
                }
                self.terminal = Some(AssemblyTerminal::Completed {
                    finish_reason: finish_reason.clone(),
                    usage: usage.clone(),
                });
                Ok(())
            }
            _ => {
                if !self.started {
                    return Err(violation("model content before Started"));
                }
                match event {
                    ModelEvent::TextDelta { block_index, text } => {
                        self.push_text(*block_index, text)
                    }
                    ModelEvent::ReasoningDelta { block_index, text } => {
                        if retain_reasoning {
                            self.push_reasoning(*block_index, text)
                        } else {
                            self.block_at(*block_index, BlockKind::Reasoning)
                                .map(|_| ())
                        }
                    }
                    ModelEvent::RefusalDelta { block_index, text } => {
                        self.push_refusal(*block_index, text)
                    }
                    ModelEvent::ToolCallStarted { block_index, call } => {
                        self.register_tool_call(*block_index, call)
                    }
                    ModelEvent::ToolCallArgumentsDelta {
                        block_index,
                        call_id,
                        arguments_delta: _,
                    } => self.validate_arguments_delta(*block_index, call_id),
                    ModelEvent::ToolCallCompleted { block_index, call } => {
                        self.complete_tool_call(*block_index, call)
                    }
                    ModelEvent::UsageUpdate { usage } => {
                        self.latest_usage = Some(usage.clone());
                        Ok(())
                    }
                    ModelEvent::ContinuationState { block_index, state } => {
                        if retain_reasoning {
                            self.attach_continuation(*block_index, state)
                        } else {
                            self.block_at(*block_index, BlockKind::Reasoning)
                                .map(|_| ())
                        }
                    }
                    ModelEvent::Started
                    | ModelEvent::Failed { .. }
                    | ModelEvent::Completed { .. } => unreachable!(),
                }
            }
        }
    }

    /// Returns the latest cumulative `UsageUpdate` snapshot observed for this
    /// exact provider request. Snapshots are replaced, never summed, so a
    /// failed request can retain trustworthy usage without fabricating a
    /// terminal total. Successful terminal usage is exposed only through
    /// [`AssembledTurn::usage`].
    #[must_use]
    pub fn latest_usage(&self) -> Option<ModelUsage> {
        self.latest_usage.clone()
    }

    /// Appends a text delta to its block.
    fn push_text(
        &mut self,
        block_index: ContentBlockIndex,
        text: &str,
    ) -> Result<(), RuntimeError> {
        let block = self.block_at(block_index, BlockKind::Text)?;
        match block {
            AssistantContentBlock::Text(text_block) => {
                text_block.text.push_str(text);
                Ok(())
            }
            _ => unreachable!("block_at validated the text kind"),
        }
    }

    /// Appends a reasoning delta to its block.
    fn push_reasoning(
        &mut self,
        block_index: ContentBlockIndex,
        text: &str,
    ) -> Result<(), RuntimeError> {
        let block = self.block_at(block_index, BlockKind::Reasoning)?;
        match block {
            AssistantContentBlock::Reasoning(reasoning) => {
                reasoning
                    .text
                    .get_or_insert_with(String::new)
                    .push_str(text);
                Ok(())
            }
            _ => unreachable!("block_at validated the reasoning kind"),
        }
    }

    /// Appends a refusal delta to its block.
    fn push_refusal(
        &mut self,
        block_index: ContentBlockIndex,
        text: &str,
    ) -> Result<(), RuntimeError> {
        let block = self.block_at(block_index, BlockKind::Refusal)?;
        match block {
            AssistantContentBlock::Refusal(refusal) => {
                refusal.text.push_str(text);
                Ok(())
            }
            _ => unreachable!("block_at validated the refusal kind"),
        }
    }

    /// Validates that an argument delta belongs to an open tool call.
    fn validate_arguments_delta(
        &self,
        block_index: ContentBlockIndex,
        call_id: &ToolCallId,
    ) -> Result<(), RuntimeError> {
        let Some(pending) = self.tool_calls.get(call_id) else {
            return Err(violation(&format!(
                "tool-call arguments delta for unknown call {call_id}"
            )));
        };
        if pending.completed {
            return Err(violation(&format!(
                "tool-call arguments delta after completion of {call_id}"
            )));
        }
        if pending.block_index != block_index {
            return Err(violation(&format!(
                "tool-call arguments delta block mismatch for {call_id}"
            )));
        }
        Ok(())
    }

    /// Finalizes the turn: rolls back provisional content on a refusal and
    /// rejects streams without a successful `Completed` terminal, with
    /// incomplete tool calls, or with semantically inconsistent tool calls.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError::ContractViolation`] when the stream did not
    /// end in a successful `Completed` event, when a started tool call never
    /// completed before the terminal event, or when the terminal finish
    /// reason and assembled canonical tool-call collection disagree.
    pub fn finish(self) -> Result<AssembledTurn, RuntimeError> {
        let (finish_reason, terminal_usage) = match self.terminal {
            Some(AssemblyTerminal::Completed {
                finish_reason,
                usage,
            }) => (finish_reason, usage),
            Some(AssemblyTerminal::Failed) => {
                return Err(violation(
                    "a failed model stream cannot produce a successful assembled turn",
                ));
            }
            None => return Err(violation("model stream ended without a terminal event")),
        };
        for (call_id, pending) in &self.tool_calls {
            if !pending.completed {
                return Err(violation(&format!(
                    "tool call {call_id} never completed before the terminal event"
                )));
            }
        }
        let refusal = finish_reason == ModelFinishReason::Refusal;
        let mut content = Vec::with_capacity(self.blocks.len());
        for block in self.blocks {
            let Some(block) = block else {
                return Err(violation("assembly contains a missing block"));
            };
            if !refusal || matches!(block, AssistantContentBlock::Refusal(_)) {
                content.push(block);
            }
        }
        let mut completed_calls = self.completed_calls;
        completed_calls.sort_by_key(|(block_index, _)| *block_index);
        let tool_calls: Vec<ToolCall> = completed_calls.into_iter().map(|(_, call)| call).collect();
        let has_tool_calls = !tool_calls.is_empty();
        if finish_reason == ModelFinishReason::ToolCalls && !has_tool_calls {
            return Err(violation(
                "model stream terminated with ToolCalls but produced no complete canonical tool call",
            ));
        }
        // A turn cut off at the output limit keeps its complete calls; the
        // Agent Loop settles each of them as a failed result unexecuted.
        if !matches!(
            finish_reason,
            ModelFinishReason::ToolCalls | ModelFinishReason::Length
        ) && has_tool_calls
        {
            return Err(violation(&format!(
                "model stream produced complete canonical tool calls but terminated with {finish_reason:?}"
            )));
        }
        Ok(AssembledTurn {
            finish_reason,
            content,
            tool_calls,
            continuation: self.continuation.map(|(_, state)| state),
            usage: terminal_usage.or(self.latest_usage),
        })
    }

    /// Returns the block at `block_index`, creating it with `kind` when it
    /// is the next contiguous block, and rejects foreign or skipped indices.
    fn block_at(
        &mut self,
        block_index: ContentBlockIndex,
        kind: BlockKind,
    ) -> Result<&mut AssistantContentBlock, RuntimeError> {
        let index = block_index.get() as usize;
        if index > self.blocks.len() {
            return Err(violation(&format!(
                "content delta skipped block index {block_index}"
            )));
        }
        if index == self.blocks.len() {
            self.blocks.push(Some(kind.placeholder()));
        }
        let existing = self
            .blocks
            .get(index)
            .and_then(Option::as_ref)
            .expect("block exists after creation");
        if !kind.matches(existing) {
            return Err(violation(&format!(
                "{} delta targets a foreign block {block_index}",
                kind.describe()
            )));
        }
        let block = self
            .blocks
            .get_mut(index)
            .and_then(Option::as_mut)
            .expect("block exists after creation");
        Ok(block)
    }

    fn register_tool_call(
        &mut self,
        block_index: ContentBlockIndex,
        call: &crate::tools::types::ToolCallStart,
    ) -> Result<(), RuntimeError> {
        if self.tool_calls.contains_key(&call.id) {
            return Err(violation(&format!(
                "duplicate start of tool call {}",
                call.id
            )));
        }
        let index = block_index.get() as usize;
        if index != self.blocks.len() {
            return Err(violation(&format!(
                "tool-call start targets a foreign or skipped block {block_index}"
            )));
        }
        self.blocks
            .push(Some(AssistantContentBlock::ToolCall(ToolCall {
                id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                name: call.name.clone(),
                arguments: serde_json::Value::Object(serde_json::Map::new()),
                arguments_error: None,
            })));
        self.tool_calls.insert(
            call.id.clone(),
            PendingCall {
                block_index,
                completed: false,
            },
        );
        Ok(())
    }

    fn complete_tool_call(
        &mut self,
        block_index: ContentBlockIndex,
        call: &ToolCall,
    ) -> Result<(), RuntimeError> {
        let Some(pending) = self.tool_calls.get_mut(&call.id) else {
            return Err(violation(&format!(
                "tool-call completion for unknown call {}",
                call.id
            )));
        };
        if pending.completed {
            return Err(violation(&format!(
                "duplicate completion of tool call {}",
                call.id
            )));
        }
        if pending.block_index != block_index {
            return Err(violation(&format!(
                "tool-call completion block mismatch for {}",
                call.id
            )));
        }
        pending.completed = true;
        let index = block_index.get() as usize;
        self.blocks[index] = Some(AssistantContentBlock::ToolCall(call.clone()));
        self.completed_calls.push((block_index, call.clone()));
        Ok(())
    }

    fn attach_continuation(
        &mut self,
        block_index: ContentBlockIndex,
        state: &ProviderContinuationState,
    ) -> Result<(), RuntimeError> {
        let index = block_index.get() as usize;
        if index > self.blocks.len() {
            return Err(violation(&format!(
                "continuation state skipped block index {block_index}"
            )));
        }
        if index == self.blocks.len() {
            self.blocks
                .push(Some(AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: None,
                    text: None,
                    provider_state: None,
                })));
        }
        let block = self
            .blocks
            .get_mut(index)
            .and_then(Option::as_mut)
            .expect("block exists after creation");
        let AssistantContentBlock::Reasoning(reasoning) = block else {
            return Err(violation(&format!(
                "continuation state targets a non-reasoning block {block_index}"
            )));
        };
        reasoning.provider_state = Some(state.clone());
        if self
            .continuation
            .as_ref()
            .is_none_or(|(current, _)| *current <= block_index)
        {
            self.continuation = Some((block_index, state.clone()));
        }
        Ok(())
    }
}

fn violation(message: &str) -> RuntimeError {
    RuntimeError::ContractViolation {
        message: message.to_owned(),
    }
}

/// The content semantic a delta targets; new blocks are created as their
/// kind's placeholder and deltas of another kind are rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Reasoning,
    Refusal,
}

impl BlockKind {
    fn placeholder(self) -> AssistantContentBlock {
        match self {
            Self::Text => AssistantContentBlock::Text(TextBlock {
                text: String::new(),
            }),
            Self::Reasoning => AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: None,
                provider_state: None,
            }),
            Self::Refusal => AssistantContentBlock::Refusal(RefusalBlock {
                text: String::new(),
            }),
        }
    }

    fn matches(self, block: &AssistantContentBlock) -> bool {
        matches!(
            (self, block),
            (Self::Text, AssistantContentBlock::Text(_))
                | (Self::Reasoning, AssistantContentBlock::Reasoning(_))
                | (Self::Refusal, AssistantContentBlock::Refusal(_))
        )
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Reasoning => "reasoning",
            Self::Refusal => "refusal",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AssembledTurn, AssemblyTerminal, ModelEventAssembler};
    use crate::message::types::{AssistantContentBlock, ContentBlockIndex};
    use crate::model::error::{ModelError, ModelErrorKind};
    use crate::model::event::ModelEvent;
    use crate::model::finish::ModelFinishReason;
    use crate::model::types::ModelUsage;
    use crate::runtime::identity::{ToolCallId, ToolId};
    use crate::runtime::types::RuntimeError;
    use crate::tools::types::{ToolCall, ToolCallStart};

    fn text(block: u32, text: &str) -> ModelEvent {
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(block),
            text: text.to_owned(),
        }
    }

    fn reasoning(block: u32, text: &str) -> ModelEvent {
        ModelEvent::ReasoningDelta {
            block_index: ContentBlockIndex::new(block),
            text: text.to_owned(),
        }
    }

    fn refusal(block: u32, text: &str) -> ModelEvent {
        ModelEvent::RefusalDelta {
            block_index: ContentBlockIndex::new(block),
            text: text.to_owned(),
        }
    }

    fn completed(finish: ModelFinishReason) -> ModelEvent {
        ModelEvent::Completed {
            finish_reason: finish,
            usage: None,
        }
    }

    fn call_start(block: u32, id: &str) -> ModelEvent {
        ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(block),
            call: ToolCallStart {
                id: ToolCallId::new(id),
                tool_id: ToolId::new("tool-a"),
                name: "alpha".to_owned(),
            },
        }
    }

    fn call_args(block: u32, id: &str, fragment: &str) -> ModelEvent {
        ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(block),
            call_id: ToolCallId::new(id),
            arguments_delta: fragment.to_owned(),
        }
    }

    fn call_done(block: u32, id: &str, arguments: serde_json::Value) -> ModelEvent {
        ModelEvent::ToolCallCompleted {
            block_index: ContentBlockIndex::new(block),
            call: ToolCall {
                id: ToolCallId::new(id),
                tool_id: ToolId::new("tool-a"),
                name: "alpha".to_owned(),
                arguments,
                arguments_error: None,
            },
        }
    }

    fn assemble(events: &[ModelEvent]) -> AssembledTurn {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        for event in events {
            assembler.push(event).expect("valid stream");
        }
        assembler.finish().expect("finish turn")
    }

    /// A plain text turn assembles deltas in order into one text block.
    #[test]
    fn text_deltas_concatenate_in_order() {
        let turn = assemble(&[
            text(0, "hello"),
            text(0, " world"),
            completed(ModelFinishReason::Stop),
        ]);
        assert_eq!(turn.content.len(), 1);
        let AssistantContentBlock::Text(block) = &turn.content[0] else {
            panic!("expected a text block");
        };
        assert_eq!(block.text, "hello world");
        assert_eq!(turn.finish_reason, ModelFinishReason::Stop);
        assert_eq!(turn.tool_calls, [] as [crate::tools::types::ToolCall; 0]);
        assert!(turn.continuation.is_none());
    }

    /// Interleaved reasoning, tool call, reasoning, and text assemble in index order.
    #[test]
    fn interleaved_blocks_assemble_in_order() {
        let turn = assemble(&[
            reasoning(0, "Think."),
            call_start(1, "call-1"),
            call_args(1, "call-1", r#"{"x":1}"#),
            call_done(1, "call-1", serde_json::json!({"x": 1})),
            reasoning(2, "Think again."),
            text(3, "Answer."),
            completed(ModelFinishReason::ToolCalls),
        ]);
        assert_eq!(turn.content.len(), 4);
        assert!(matches!(
            &turn.content[0],
            AssistantContentBlock::Reasoning(r) if r.text.as_deref() == Some("Think.")
        ));
        assert!(
            matches!(&turn.content[1], AssistantContentBlock::ToolCall(call) if call.id.as_str() == "call-1")
        );
        assert!(matches!(
            &turn.content[2],
            AssistantContentBlock::Reasoning(r) if r.text.as_deref() == Some("Think again.")
        ));
        assert!(matches!(&turn.content[3], AssistantContentBlock::Text(t) if t.text == "Answer."));
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].arguments, serde_json::json!({"x": 1}));
        assert_eq!(turn.finish_reason, ModelFinishReason::ToolCalls);
    }

    #[test]
    fn continuation_state_without_reasoning_text_survives_assembly() {
        use crate::runtime::continuation::{
            OpenAiResponsesContinuation, ProviderContinuationState,
        };

        let state =
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
                items: vec![serde_json::json!({
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [],
                    "encrypted_content": "opaque"
                })]
                .into(),
            });
        let turn = assemble(&[
            ModelEvent::ContinuationState {
                block_index: ContentBlockIndex::new(0),
                state: state.clone(),
            },
            text(1, "Visible answer."),
            completed(ModelFinishReason::Stop),
        ]);
        let [
            AssistantContentBlock::Reasoning(reasoning),
            AssistantContentBlock::Text(answer),
        ] = turn.content.as_slice()
        else {
            panic!("opaque reasoning and visible answer must remain separate blocks");
        };
        assert!(reasoning.text.is_none());
        assert_eq!(reasoning.provider_state.as_ref(), Some(&state));
        assert_eq!(turn.continuation, Some(state));
        assert_eq!(answer.text, "Visible answer.");
    }

    /// A `ToolCalls` terminal without a complete canonical call is rejected
    /// at the canonical assembly boundary.
    #[test]
    fn tool_calls_finish_without_a_complete_call_is_rejected() {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assembler
            .push(&completed(ModelFinishReason::ToolCalls))
            .expect("completed");

        let error = assembler
            .finish()
            .expect_err("an empty ToolCalls turn is invalid");
        let RuntimeError::ContractViolation { message } = error else {
            panic!("expected a canonical contract violation");
        };
        assert!(message.contains("ToolCalls"));
        assert!(message.contains("no complete canonical tool call"));
    }

    /// A complete canonical call requires the matching `ToolCalls` terminal;
    /// the assembler never lets the loop infer a different finish semantic.
    #[test]
    fn complete_tool_call_with_stop_is_rejected() {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assembler.push(&call_start(0, "call-1")).expect("start");
        assembler
            .push(&call_done(0, "call-1", serde_json::json!({"x": 1})))
            .expect("done");
        assembler
            .push(&completed(ModelFinishReason::Stop))
            .expect("completed");

        let error = assembler
            .finish()
            .expect_err("a call under Stop is invalid");
        let RuntimeError::ContractViolation { message } = error else {
            panic!("expected a canonical contract violation");
        };
        assert!(message.contains("complete canonical tool calls"));
        assert!(message.contains("Stop"));
    }

    /// Multiple complete canonical calls remain valid under `ToolCalls`.
    #[test]
    fn multiple_complete_tool_calls_with_tool_calls_are_valid() {
        let turn = assemble(&[
            call_start(0, "call-1"),
            call_done(0, "call-1", serde_json::json!({"x": 1})),
            call_start(1, "call-2"),
            call_done(1, "call-2", serde_json::json!({"x": 2})),
            completed(ModelFinishReason::ToolCalls),
        ]);
        assert_eq!(turn.finish_reason, ModelFinishReason::ToolCalls);
        assert_eq!(
            turn.tool_calls
                .iter()
                .map(|call| call.id.as_str())
                .collect::<Vec<_>>(),
            vec!["call-1", "call-2"]
        );
    }

    /// A refusal terminal rolls back provisional content: only the refusal
    /// blocks remain in the committed message.
    #[test]
    fn refusal_rolls_back_provisional_content() {
        let turn = assemble(&[
            text(0, "I would normally answer, but"),
            refusal(1, "I cannot comply."),
            completed(ModelFinishReason::Refusal),
        ]);
        assert_eq!(turn.content.len(), 1);
        assert!(
            matches!(&turn.content[0], AssistantContentBlock::Refusal(r) if r.text == "I cannot comply.")
        );
        assert_eq!(turn.finish_reason, ModelFinishReason::Refusal);
        assert_eq!(turn.tool_calls, [] as [crate::tools::types::ToolCall; 0]);
    }

    /// Multiple refusal deltas concatenate into one refusal block.
    #[test]
    fn refusal_deltas_concatenate() {
        let turn = assemble(&[
            refusal(0, "I cannot "),
            refusal(0, "comply."),
            completed(ModelFinishReason::Refusal),
        ]);
        let AssistantContentBlock::Refusal(block) = &turn.content[0] else {
            panic!("expected a refusal block");
        };
        assert_eq!(block.text, "I cannot comply.");
    }

    /// A stream ending with a terminal event rejects everything after it.
    #[test]
    fn events_after_terminal_are_rejected() {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assembler
            .push(&completed(ModelFinishReason::Stop))
            .expect("completed");
        let error = assembler.push(&text(0, "late")).expect_err("rejected");
        assert!(matches!(error, RuntimeError::ContractViolation { .. }));
    }

    /// A successful assembled turn exposes the reason retained from its own
    /// `Completed` event; there is no second finish-reason input to override
    /// it during finalization.
    #[test]
    fn completed_terminal_reason_is_retained_by_assembled_turn() {
        let turn = assemble(&[completed(ModelFinishReason::Length)]);
        assert_eq!(turn.finish_reason, ModelFinishReason::Length);
    }

    /// Only a successful `Completed` terminal can produce an assembled turn.
    #[test]
    fn finish_rejects_missing_or_failed_terminal() {
        let mut without_terminal = ModelEventAssembler::new();
        without_terminal
            .push(&ModelEvent::Started)
            .expect("started");
        let error = without_terminal
            .finish()
            .expect_err("a stream without Completed cannot assemble");
        assert!(matches!(
            error,
            RuntimeError::ContractViolation { message }
                if message.contains("without a terminal event")
        ));

        let mut failed = ModelEventAssembler::new();
        failed
            .push(&ModelEvent::Failed {
                error: ModelError {
                    kind: ModelErrorKind::Timeout,
                    message: "boom".to_owned(),
                    retry_disposition: crate::model::error::ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    provider_code: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
            })
            .expect("failed terminal");
        let error = failed
            .finish()
            .expect_err("a failed stream cannot assemble successfully");
        assert!(matches!(
            error,
            RuntimeError::ContractViolation { message }
                if message.contains("failed model stream")
        ));
    }

    /// Content before `Started` and a second terminal are rejected.
    #[test]
    fn malformed_stream_openings_are_rejected() {
        let mut assembler = ModelEventAssembler::new();
        assert!(matches!(
            assembler.push(&text(0, "early")).expect_err("rejected"),
            RuntimeError::ContractViolation { .. }
        ));
        assembler.push(&ModelEvent::Started).expect("started");
        assembler
            .push(&completed(ModelFinishReason::Stop))
            .expect("completed");
        let mut second = ModelEventAssembler::new();
        assert!(matches!(
            second
                .push(&completed(ModelFinishReason::Stop))
                .expect_err("rejected"),
            RuntimeError::ContractViolation { .. }
        ));
    }

    /// A bare terminal `Failed` is a legal stream (request rejected before
    /// provider execution).
    #[test]
    fn bare_terminal_failed_is_legal() {
        let mut assembler = ModelEventAssembler::new();
        assembler
            .push(&ModelEvent::Failed {
                error: ModelError {
                    kind: ModelErrorKind::Timeout,
                    message: "boom".to_owned(),
                    retry_disposition: crate::model::error::ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    provider_code: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
            })
            .expect("legal rejected request");
        assert!(matches!(assembler.terminal, Some(AssemblyTerminal::Failed)));
        assert!(!assembler.started);
    }

    /// Tool-call deltas for unknown calls and duplicate completions are
    /// rejected.
    #[test]
    fn orphan_tool_call_deltas_are_rejected() {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assert!(matches!(
            assembler
                .push(&call_args(0, "ghost", "{}"))
                .expect_err("rejected"),
            RuntimeError::ContractViolation { .. }
        ));
        assembler.push(&call_start(0, "call-1")).expect("start");
        assembler
            .push(&call_done(0, "call-1", serde_json::json!({})))
            .expect("done");
        assert!(matches!(
            assembler
                .push(&call_done(0, "call-1", serde_json::json!({})))
                .expect_err("rejected"),
            RuntimeError::ContractViolation { .. }
        ));
    }

    /// A stream that ends with an unfinished tool call is rejected.
    #[test]
    fn unfinished_tool_call_is_rejected_at_finish() {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assembler.push(&call_start(0, "call-1")).expect("start");
        assembler
            .push(&completed(ModelFinishReason::ToolCalls))
            .expect("completed");
        let error = assembler.finish().expect_err("rejected");
        assert!(matches!(
            error,
            RuntimeError::ContractViolation { message }
                if message.contains("never completed")
        ));
    }

    /// A skipped block index is a contract violation, never a silent gap.
    #[test]
    fn skipped_block_indices_are_rejected() {
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assert!(matches!(
            assembler.push(&text(2, "gap")).expect_err("rejected"),
            RuntimeError::ContractViolation { .. }
        ));
    }

    /// Usage updates are tracked and the terminal reported usage wins.
    #[test]
    fn usage_tracks_updates_with_terminal_winning() {
        let latest_usage = ModelUsage {
            input_tokens: Some(1),
            output_tokens: Some(2),
            total_tokens: Some(3),
            details: None,
        };
        let terminal_usage = ModelUsage {
            input_tokens: Some(4),
            output_tokens: Some(5),
            total_tokens: Some(9),
            details: None,
        };
        let mut assembler = ModelEventAssembler::new();
        assembler.push(&ModelEvent::Started).expect("started");
        assembler.push(&text(0, "hi")).expect("text");
        assembler
            .push(&ModelEvent::UsageUpdate {
                usage: latest_usage,
            })
            .expect("usage");
        assembler.push(&text(0, "!")).expect("text");
        assembler
            .push(&ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: Some(terminal_usage.clone()),
            })
            .expect("completed");
        let turn = assembler.finish().expect("finish");
        assert_eq!(turn.usage, Some(terminal_usage));
    }

    /// When `Completed` omits usage, the latest cumulative update remains the
    /// successful turn's usage fallback.
    #[test]
    fn usage_updates_are_the_successful_terminal_fallback() {
        let usage = ModelUsage {
            input_tokens: Some(1),
            output_tokens: Some(2),
            total_tokens: Some(3),
            details: None,
        };
        let turn = assemble(&[
            ModelEvent::UsageUpdate {
                usage: usage.clone(),
            },
            completed(ModelFinishReason::Stop),
        ]);
        assert_eq!(turn.usage, Some(usage));
    }

    #[test]
    fn text_only_consumer_validates_blocks_without_retaining_reasoning_or_continuation() {
        use crate::runtime::continuation::{AnthropicContinuation, ProviderContinuationState};
        let mut assembler = ModelEventAssembler::new();
        for event in [
            ModelEvent::Started,
            ModelEvent::ReasoningDelta {
                block_index: ContentBlockIndex::new(0),
                text: "private reasoning".into(),
            },
            ModelEvent::ContinuationState {
                block_index: ContentBlockIndex::new(0),
                state: ProviderContinuationState::Anthropic(AnthropicContinuation {
                    opaque: serde_json::json!({"signature": "opaque-state"}).into(),
                }),
            },
            text(1, "visible output"),
            completed(ModelFinishReason::Stop),
        ] {
            assembler.push_text_only(&event).unwrap();
        }
        let turn = assembler.finish().unwrap();
        assert!(turn.continuation.is_none());
        assert_eq!(turn.content.len(), 2);
        let AssistantContentBlock::Reasoning(reasoning) = &turn.content[0] else {
            panic!("canonical reasoning placeholder preserves index zero")
        };
        assert!(reasoning.text.is_none());
        assert!(reasoning.provider_state.is_none());
        let AssistantContentBlock::Text(text) = &turn.content[1] else {
            panic!("visible text preserves index one")
        };
        assert_eq!(text.text, "visible output");
    }
}
