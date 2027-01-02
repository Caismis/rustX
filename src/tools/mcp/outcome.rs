use rmcp::model::ServerResult;

use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};

use super::bound_error;

pub(super) enum McpPhysicalOutcome {
    RefusedByCancellation {
        reason: rustx_transcript::runtime::types::CancellationReason,
    },
    Refused {
        result: Box<ToolExecutionResult>,
        detail: String,
    },
    Observed {
        response: McpResponseOutcome,
        terminated_local_request: bool,
        cancellation_won: bool,
    },
    CancelledPostFrontier {
        requested: RemoteCancellation,
        #[allow(dead_code, reason = "reported for symmetry with `Observed`")]
        terminated_local_request: bool,
    },
}

pub(super) enum McpResponseOutcome {
    /// The peer answered this request id, with a result or a JSON-RPC error,
    /// or rmcp reported a service-level failure for it.
    ///
    /// Boxed because `ServerResult` is a large union of every MCP result
    /// shape, and this value travels through one `select!` state machine.
    Answered(Box<Result<ServerResult, rmcp::service::ServiceError>>),
    ChannelEnded,
}

impl McpResponseOutcome {
    /// Whether this observation is a **correlated remote response**: a
    /// result, or a JSON-RPC error, that the peer produced for this request
    /// id. It is the only proof of remote terminality rustX accepts.
    ///
    /// rmcp's synthesized `ServiceError::Cancelled` is deliberately *not*
    /// one: it is a local outcome rmcp writes into the request's responder
    /// when it reports a cancellation notification's send outcome, and it
    /// says nothing about what the remote did.
    pub(super) const fn is_correlated_remote_response(&self) -> bool {
        matches!(
            self,
            Self::Answered(answered)
                if matches!(
                    **answered,
                    Ok(_) | Err(rmcp::service::ServiceError::McpError(_))
                )
        )
    }

    pub(super) fn observed(
        response: Result<
            Result<ServerResult, rmcp::service::ServiceError>,
            tokio::sync::oneshot::error::RecvError,
        >,
    ) -> Self {
        match response {
            Ok(answered) => Self::Answered(Box::new(answered)),
            Err(_) => Self::ChannelEnded,
        }
    }
}

pub(super) enum PostFrontierCancellation {
    Correlated(McpResponseOutcome),
    Uncorrelated {
        requested: RemoteCancellation,
        observed: Option<McpResponseOutcome>,
    },
}

/// What became of one call's best-effort `notifications/cancelled`.
///
/// None of these three is settlement evidence: remote cancellation is
/// unacknowledged by the protocol, so even `Sent` proves only that rustX
/// asked. They exist to make the call's diagnostic honest about *which*
/// remote control was actually attempted.
pub(super) enum RemoteCancellation {
    Sent,
    Failed(String),
    Abandoned,
}

/// Whether one rmcp service failure is transport-class evidence that the
/// connection generation itself can no longer carry MCP traffic
/// (Issue #205).
///
/// A remote error *result* proves the opposite — the transport delivered a
/// correlated answer — and never appears here.
pub(super) fn is_transport_loss(error: &rmcp::service::ServiceError) -> bool {
    matches!(
        error,
        rmcp::service::ServiceError::TransportClosed
            | rmcp::service::ServiceError::TransportSend(_)
    )
}

pub(super) fn post_dispatch_cancellation_status(
    cancelled: RemoteCancellation,
    generation_tag: &str,
) -> ToolExecutionStatus {
    let detail = match cancelled {
        RemoteCancellation::Sent => format!(
            "cancellation was requested after dispatch, but remote termination could not be \
             confirmed ({generation_tag})"
        ),
        RemoteCancellation::Failed(error) => format!(
            "cancellation was requested after dispatch and the cancellation request itself \
             failed ({generation_tag}): {error}"
        ),
        RemoteCancellation::Abandoned => format!(
            "cancellation was requested after dispatch; this call's own local request \
             ownership settled before the best-effort remote cancellation left rustX, so \
             remote termination could not be confirmed ({generation_tag})"
        ),
    };
    ToolExecutionStatus::OutcomeUnknown {
        detail: bound_error(&detail),
    }
}

#[cfg(test)]
mod tests {
    use super::{RemoteCancellation, post_dispatch_cancellation_status};
    use rustx_transcript::tools::types::ToolExecutionStatus;

    #[test]
    fn post_dispatch_cancellation_is_outcome_unknown_whether_the_request_succeeded_or_failed() {
        let tag = "MCP server 'fixture' connection generation 2";
        let accepted = post_dispatch_cancellation_status(RemoteCancellation::Sent, tag);
        let ToolExecutionStatus::OutcomeUnknown { detail } = &accepted else {
            panic!("an accepted cancel request is OutcomeUnknown: {accepted:?}");
        };
        assert!(
            detail.contains("remote termination could not be confirmed"),
            "the accepted-request detail names the unproven termination: {detail}"
        );
        assert!(
            detail.contains(tag),
            "the detail correlates the ambiguity with its connection generation: {detail}"
        );

        let huge_error = "x".repeat(64 * 1024);
        let failed = post_dispatch_cancellation_status(RemoteCancellation::Failed(huge_error), tag);
        let ToolExecutionStatus::OutcomeUnknown { detail } = &failed else {
            panic!("a failed cancel request is OutcomeUnknown: {failed:?}");
        };
        assert!(
            detail.contains("the cancellation request itself failed"),
            "the failed-request detail names the failed request: {detail}"
        );
        assert!(
            detail.len() <= 1024 + 128,
            "the detail stays bounded far below the 64KiB input: {} bytes",
            detail.len()
        );
    }
}
