use std::sync::Arc;

use futures_util::future::BoxFuture;

use super::compaction::{CapturedCompaction, CompactionExecutionError, GeneratedCompaction};
use super::summarizer::SummaryOperation;
use crate::runtime::identity::{AttemptId, CompactionOperationId};
use rustx_transcript::runtime::cancellation::CancellationSignal;

#[derive(Clone)]
pub(crate) struct CompactionAdmission {
    pub operation_id: CompactionOperationId,
    pub generation: u64,
    /// Owned by the Session, never a child of the triggering Attempt.
    pub cancellation: CancellationSignal,
}

pub(crate) struct ReadyCompaction {
    pub admission: CompactionAdmission,
    pub generated: Arc<GeneratedCompaction>,
}

pub(crate) enum CompactionDelivery {
    Ready(ReadyCompaction),
    Failed(rustx_model::context::error::ContextError),
}

pub(crate) enum CompactionDisposition {
    Committed,
    Superseded,
    Incomparable,
    Cancelled,
    Defer(Option<String>),
    Failed(String),
}

pub(crate) trait CompactionCoordinator: Send + Sync {
    fn admit(
        &self,
        trigger: &AttemptId,
    ) -> Result<Option<CompactionAdmission>, CompactionExecutionError>;
    fn start(
        &self,
        admission: CompactionAdmission,
        captured: CapturedCompaction,
        operation: Box<dyn SummaryOperation>,
    ) -> Result<(), CompactionExecutionError>;
    fn fail_admission(
        &self,
        admission: &CompactionAdmission,
        error: &CompactionExecutionError,
    ) -> Result<(), rustx_model::context::error::ContextError>;
    fn take_ready(&self) -> Option<CompactionDelivery>;
    fn active(&self) -> Option<CompactionAdmission>;
    fn can_join(
        &self,
        admission: &CompactionAdmission,
        context: &super::ContextRuntime,
        request: &rustx_model::types::ModelRequest,
        constraints: &super::engine::CompactionConstraints<'_>,
    ) -> Result<bool, CompactionExecutionError>;
    fn wait<'a>(
        &'a self,
        admission: &'a CompactionAdmission,
        attempt: &'a AttemptId,
        cancellation: &'a CancellationSignal,
    ) -> BoxFuture<'a, Option<CompactionDelivery>>;
    fn settle(
        &self,
        admission: &CompactionAdmission,
        outcome: CompactionDisposition,
    ) -> Result<(), rustx_model::context::error::ContextError>;
    fn head_changed(&self);
}
