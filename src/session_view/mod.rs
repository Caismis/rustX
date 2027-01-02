//! Session observations, view subscriptions and native controls.
pub mod agent_observation;
mod agent_trace;
pub mod attachment;
pub(crate) mod auxiliary;
pub mod checkpoint;
pub mod delta;
pub(crate) mod domain;
pub mod event;
pub mod host;
pub(crate) mod inspection;
pub mod occupancy;
pub mod projection;
pub mod projection_history;
pub mod response;
pub mod settings;
pub mod snapshot;
pub(crate) mod tool_observation;
pub mod trace;
pub(crate) mod trace_observation;

pub mod types;

#[cfg(test)]
pub(crate) mod test_sync;

pub use crate::runtime::request_history::{RequestHistory, RequestHistoryError};
pub use attachment::RuntimeAttachment;

pub use event::ViewOutcome;
pub use host::{HostConstructionError, ViewDelivery, ViewHost, ViewHostConfig, ViewSubscription};
pub use snapshot::{
    InFlightAssistantMessage, InFlightBlock, InboundDiagnostics, InboundDrainView, InboundItemView,
    RuntimeDurabilityFailure, ViewAgent, ViewAttempt, ViewAttemptPhase, ViewContext, ViewJob,
    ViewJobPage, ViewModelName, ViewSnapshot,
};
pub use types::{
    AttachmentId, InspectionAnswer, InspectionQuery, InspectionReply, RequestId, ViewCursor,
    ViewError,
};

pub(crate) mod state_observation;

pub(crate) mod attempt_identity;
pub mod delivery;
pub(crate) mod history_observation;
pub(crate) mod journal_observation;
