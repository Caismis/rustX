use crate::events::types::AttemptLimit;
use crate::model::finish::ModelFinishReason;
use crate::observation::failure::RuntimeClientAttemptFailure;
use crate::runtime::types::CancellationReason;
use serde::{Deserialize, Serialize};
/// The platform-level settlement outcome of one attempt.
///
/// Provider finish reasons, runtime cancellation, timeout, limit
/// exhaustion, and runtime failure are distinct and never collapsed into
/// one string. A normalized model failure exposes its kind, message, and
/// retry hint — never the provider-specific error code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub enum RuntimeClientOutcome {
    /// The attempt completed.
    Completed {
        /// The normalized finish reason.
        finish_reason: ModelFinishReason,
        /// The original reason exceeds its finite inline preview.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        finish_reason_deferred: bool,
        /// Exact allowlisted reason bytes at the published native cut.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason_source: Option<crate::observation::tool::JournalFieldRef>,
    },
    /// The attempt was cancelled.
    Cancelled {
        /// Why the attempt was cancelled.
        reason: CancellationReason,
    },
    /// The attempt exceeded its runtime time budget.
    TimedOut,
    /// The attempt exceeded one of its execution limits.
    LimitExceeded {
        /// Which limit was exceeded.
        limit: AttemptLimit,
    },
    /// The attempt failed.
    Failed {
        /// The normalized client-visible failure.
        error: RuntimeClientAttemptFailure,
        /// The normalized diagnostic exceeds its finite inline preview.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        error_deferred: bool,
        /// Normalized diagnostic source; never a raw provider error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_source: Option<crate::observation::tool::JournalFieldRef>,
    },
}
