use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use rustx_model::input::ModelInputMessage;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::types::ModelToolDefinition;
use tokio::sync::watch;
use {
    rustx::context::{ContextSummarizer, SummaryRequest},
    rustx_host::tokens::TokenEstimator,
    rustx_model::context::error::{ContextError, ContextErrorKind},
};

#[derive(Debug, Clone)]
pub enum FakeSummaryStep {
    Return(String),
    Fail(ContextError),
    ParkUntilCancelled,
}

#[derive(Clone)]
pub struct FakeContextSummarizer {
    scripts: Arc<Mutex<VecDeque<FakeSummaryStep>>>,
    requests: Arc<Mutex<Vec<SummaryRequest>>>,
    parked: watch::Sender<bool>,
}

impl FakeContextSummarizer {
    #[must_use]
    pub fn new(scripts: Vec<FakeSummaryStep>) -> Self {
        Self {
            scripts: Arc::new(Mutex::new(scripts.into())),
            requests: Arc::new(Mutex::new(Vec::new())),
            parked: watch::Sender::new(false),
        }
    }

    #[must_use]
    pub fn requests(&self) -> Vec<SummaryRequest> {
        self.requests.lock().expect("fake summarizer lock").clone()
    }

    #[must_use]
    pub fn parked(&self) -> watch::Receiver<bool> {
        self.parked.subscribe()
    }

    fn pop_step(&self) -> FakeSummaryStep {
        self.scripts
            .lock()
            .expect("fake summarizer script lock")
            .pop_front()
            .unwrap_or_else(|| {
                FakeSummaryStep::Fail(ContextError::new(
                    ContextErrorKind::SummaryFailed,
                    "fake summarizer script exhausted",
                ))
            })
    }
}

impl ContextSummarizer for FakeContextSummarizer {
    fn bind_backend(
        &self,
        _backend: Arc<dyn rustx::context::summarizer::SummaryBackend>,
        _resource_revision: u64,
    ) {
    }
    fn has_backend(&self) -> bool {
        true
    }
    fn operation(
        &self,
        budget: rustx::context::compaction_budget::CompactionBudget,
        cancellation: rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Result<Box<dyn rustx::context::summarizer::SummaryOperation>, ContextError> {
        Ok(Box::new(FakeSummaryOperation {
            summarizer: self.clone(),
            budget,
            cancellation: cancellation.child(),
        }))
    }
}

struct FakeSummaryOperation {
    summarizer: FakeContextSummarizer,
    budget: rustx::context::compaction_budget::CompactionBudget,
    cancellation: rustx_transcript::runtime::cancellation::CancellationSignal,
}

impl rustx::context::summarizer::SummaryOperation for FakeSummaryOperation {
    fn budget(&self) -> rustx::context::compaction_budget::CompactionBudget {
        self.budget.clone()
    }
    fn prepare(
        &self,
    ) -> Result<Box<dyn rustx::context::summarizer::PreparedSummary>, ContextError> {
        self.budget.check(&self.cancellation)?;
        Ok(Box::new(FakePreparedSummary {
            summarizer: self.summarizer.clone(),
            cancellation: self.cancellation.child(),
            budget: self.budget.clone(),
        }))
    }
    fn authorize_commit(
        &self,
    ) -> Result<rustx_transcript::runtime::cancellation::CompactionCommitGrant, ContextError> {
        self.cancellation
            .authorize_compaction_commit_with(self.budget.operation_id().clone(), || {
                self.budget.check(&self.cancellation).is_ok()
            })
            .ok_or_else(|| {
                self.budget
                    .check(&self.cancellation)
                    .err()
                    .unwrap_or_else(|| {
                        ContextError::new(
                            ContextErrorKind::Cancelled,
                            "fake Summary operation closed",
                        )
                    })
            })
    }
    fn close(&self) -> BoxFuture<'_, ()> {
        self.cancellation.cancel();
        Box::pin(async {})
    }
}

struct FakePreparedSummary {
    summarizer: FakeContextSummarizer,
    cancellation: rustx_transcript::runtime::cancellation::CancellationSignal,
    budget: rustx::context::compaction_budget::CompactionBudget,
}

impl rustx::context::summarizer::PreparedSummary for FakePreparedSummary {
    fn summarize(
        self: Box<Self>,
        request: SummaryRequest,
        _cut: Option<rustx_model::context::resources::ResourceReadCut>,
    ) -> BoxFuture<'static, Result<rustx::context::summarizer::SummaryGeneration, ContextError>>
    {
        self.summarizer
            .requests
            .lock()
            .expect("fake summarizer request lock")
            .push(request);
        let step = self.summarizer.pop_step();
        let parked = self.summarizer.parked.clone();
        let cancellation = self.cancellation;
        let budget = self.budget;
        Box::pin(async move {
            match step {
                FakeSummaryStep::Return(text) => {
                    Ok(rustx::context::summarizer::SummaryGeneration {
                        text,
                        generation: None,
                        validated_refs: std::collections::BTreeSet::new(),
                    })
                }
                FakeSummaryStep::Fail(error) => Err(error),
                FakeSummaryStep::ParkUntilCancelled => {
                    parked.send_replace(true);
                    tokio::select! {
                        biased;
                        () = cancellation.cancelled() => Err(ContextError::new(ContextErrorKind::Cancelled, "parked summarizer cancelled")),
                        () = budget.wait_until_deadline() => Err(ContextError::new(ContextErrorKind::AuxiliaryDeadlineExceeded, "parked Summary exceeded its operation deadline")),
                    }
                }
            }
        })
    }
}

#[derive(Debug, Clone)]
pub struct ScriptedEstimator {
    per_message: u64,
    per_block: u64,
    per_tool: u64,
    overrides: HashMap<String, u64>,
}

impl ScriptedEstimator {
    #[must_use]
    pub fn new(per_message: u64, per_block: u64, per_tool: u64) -> Self {
        Self {
            per_message,
            per_block,
            per_tool,
            overrides: HashMap::new(),
        }
    }

    #[must_use]
    pub fn with_override(mut self, message_id: &str, tokens: u64) -> Self {
        self.overrides.insert(message_id.to_owned(), tokens);
        self
    }
}

impl TokenEstimator for ScriptedEstimator {
    fn estimate_input(
        &self,
        messages: &[ModelInputMessage],
        effective_system_prompt: &str,
        tool_definitions: &[ModelToolDefinition],
    ) -> u64 {
        let mut total = tool_definitions.len() as u64 * self.per_tool;
        total += self.items_estimate(messages);
        total += (effective_system_prompt.len() as u64).div_ceil(4);
        total
    }

    fn estimate_conversation_input(&self, messages: &[MessageBlock]) -> u64 {
        let messages = rustx_model::input::canonical_input(messages);
        self.items_estimate(&messages)
    }
}

impl ScriptedEstimator {
    fn items_estimate(&self, messages: &[ModelInputMessage]) -> u64 {
        messages
            .iter()
            .map(|message| match message {
                ModelInputMessage::Canonical(message) => self.message_estimate(message),
                ModelInputMessage::Derived(derived) => match &derived.message {
                    rustx_model::projected::ProjectedMessage::User { content, .. }
                        if derived
                            .transformations
                            .contains(&rustx_model::projected::SemanticTransformation::Summary) =>
                    {
                        content
                            .iter()
                            .filter_map(|b| match b {
                                rustx_transcript::message::types::UserContentBlock::Text(t) => {
                                    Some(t.text.len() as u64)
                                }
                                _ => None,
                            })
                            .sum::<u64>()
                            .div_ceil(4)
                    }
                    rustx_model::projected::ProjectedMessage::User { .. }
                    | rustx_model::projected::ProjectedMessage::Tool { .. } => self.per_message,
                    rustx_model::projected::ProjectedMessage::Assistant { content } => {
                        content.len() as u64 * self.per_block
                    }
                },
                ModelInputMessage::RequestOnly(context) => {
                    (context.render().len() as u64).div_ceil(4)
                }
            })
            .sum()
    }

    #[must_use]
    pub fn message_estimate(&self, message: &MessageBlock) -> u64 {
        if let Some(weight) = self.overrides.get(message_id(message).as_str()) {
            *weight
        } else if let MessageBlock::User(user) = message
            && matches!(user.kind, rustx_transcript::message::types::InboundKind::Context(rustx_transcript::message::types::ContextKind::NativeEnvironment))
            && user.content.iter().any(|block| matches!(block, rustx_transcript::message::types::UserContentBlock::Text(text) if text.text.starts_with("<system-reminder>\nExecution permission mode:")))
        {
            user.content.iter().filter_map(|block| match block {
                rustx_transcript::message::types::UserContentBlock::Text(text) => Some(text.text.len() as u64),
                _ => None,
            }).sum::<u64>().div_ceil(4)
        } else if let MessageBlock::Assistant(assistant) = message {
            assistant.content.len() as u64 * self.per_block
        } else {
            self.per_message
        }
    }
}

fn message_id(message: &MessageBlock) -> rustx::runtime::identity::MessageId {
    match message {
        MessageBlock::User(user) => user.id.clone(),
        MessageBlock::Assistant(assistant) => assistant.id.clone(),
        MessageBlock::Tool(tool) => tool.id.clone(),
    }
}

#[must_use]
pub fn shared_summarizer(summarizer: FakeContextSummarizer) -> Arc<FakeContextSummarizer> {
    Arc::new(summarizer)
}

pub(crate) fn checkpoint_fixture(
    store: &rustx_session::Session,
    id: &str,
    retired: usize,
    text: &str,
) -> rustx_model::context::checkpoint::CheckpointCandidate {
    rustx_session::sqlite::test_support::checkpoint_fixture(store, id, retired, text)
}

pub(crate) fn checkpoint_commit_fixture(
    store: &rustx_session::Session,
    candidate: rustx_model::context::checkpoint::CheckpointCandidate,
    attempt: Option<rustx::runtime::identity::AttemptId>,
) -> rustx_session::projection::ProjectionCommitInput {
    rustx_session::sqlite::test_support::checkpoint_commit_fixture(store, candidate, attempt)
}
