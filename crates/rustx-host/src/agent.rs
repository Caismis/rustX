//! The Host owns the only Agent Loop. A commit hands it the next operation
//! with live payloads. A reopened session supplies the corresponding inputs
//! by identity. In both cases work runs through the same phase handlers.

use rustx_identity::MessageId;
use rustx_session::claim::{Action, GenerationResume, ToolBatch};
use rustx_session::stream::Backoff;
use std::future::Future;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Begin,
    Advance,
    Prepared,
}

pub enum Retry {
    Backoff { plan: Backoff, deadline_ms: u64 },
    Rebuild(rustx_session::work::Rebuild<Box<rustx_model::error::ModelError>>),
    Checkpoint(GenerationResume),
}

pub enum Batch<T> {
    Prepared(T, rustx_session::ToolOrder),
    Open(Box<ToolBatch>),
}

pub enum Results<T> {
    Committed(T),
    Stored {
        assistant: MessageId,
        binding: Option<String>,
        post: Option<Box<rustx_session::hooks::HookOccurrence>>,
        anchor: rustx_transcript::durable::canonical::TranscriptCursor,
    },
}

pub enum Step<R, T, C> {
    Prepare(Turn),
    Request(R),
    Retry(Retry),
    Tools(Batch<T>),
    AfterTools(Results<C>),
    Stop { reclaim: bool },
}

impl<R, T, C> From<Action> for Step<R, T, C> {
    fn from(action: Action) -> Self {
        match action {
            Action::Begin => Self::Prepare(Turn::Begin),
            Action::Advance => Self::Prepare(Turn::Advance),
            Action::Prepare => Self::Prepare(Turn::Prepared),
            Action::Generation(input) => Self::Retry(Retry::Checkpoint(input)),
            Action::Tools(batch) => Self::Tools(Batch::Open(batch)),
            Action::AfterTools {
                assistant,
                post,
                binding,
                anchor,
            } => Self::AfterTools(Results::Stored {
                assistant,
                post,
                binding,
                anchor,
            }),
            Action::Stop => Self::Stop { reclaim: true },
        }
    }
}

pub type Next<A> = Step<<A as Agent>::Request, <A as Agent>::Tools, <A as Agent>::Results>;

pub trait Agent: Send {
    type End: Send;
    type Request: Send;
    type Tools: Send;
    type Results: Send;

    fn prepare(
        &mut self,
        turn: Turn,
    ) -> impl Future<Output = Result<Self::Request, Self::End>> + Send;
    fn request(
        &mut self,
        request: Self::Request,
    ) -> impl Future<Output = Result<Next<Self>, Self::End>> + Send;
    fn retry(
        &mut self,
        retry: Retry,
    ) -> impl Future<Output = Result<Self::Request, Self::End>> + Send;
    fn tools(
        &mut self,
        tools: Batch<Self::Tools>,
    ) -> impl Future<Output = Result<Self::Results, Self::End>> + Send;
    fn after_tools(
        &mut self,
        results: Results<Self::Results>,
    ) -> impl Future<Output = Result<(), Self::End>> + Send;
    fn stop(&mut self, reclaim: bool) -> impl Future<Output = Result<(), Self::End>> + Send;
}

pub async fn run<A: Agent>(agent: &mut A, entry: Action) -> A::End {
    let mut step = Next::<A>::from(entry);
    loop {
        let next = match step {
            Step::Prepare(turn) => Box::pin(agent.prepare(turn)).await.map(Step::Request),
            Step::Request(request) => Box::pin(agent.request(request)).await,
            Step::Retry(retry) => Box::pin(agent.retry(retry)).await.map(Step::Request),
            Step::Tools(batch) => Box::pin(agent.tools(batch))
                .await
                .map(|output| Step::AfterTools(Results::Committed(output))),
            Step::AfterTools(output) => agent
                .after_tools(output)
                .await
                .map(|()| Step::Prepare(Turn::Prepared)),
            Step::Stop { reclaim } => agent
                .stop(reclaim)
                .await
                .map(|()| Step::Prepare(Turn::Advance)),
        };
        match next {
            Ok(task) => step = task,
            Err(end) => return end,
        }
    }
}
