use std::sync::atomic::Ordering;
use std::time::Instant;

use rmcp::model::ClientRequest;
use rmcp::service::RoleClient;

use super::invocation::McpProtocolContext;

use super::outcome::{
    McpPhysicalOutcome, McpResponseOutcome, PostFrontierCancellation, RemoteCancellation,
    is_transport_loss,
};
use super::progress::{McpProgressLease, drain_remote_progress, report_remote_progress};
use super::result::failed_mcp;
use super::runtime::McpServerRuntime;
use super::streamable_http;
#[cfg(test)]
use super::test_sync;

impl McpServerRuntime {
    #[allow(
        clippy::too_many_lines,
        reason = "the effect frontier and its ownership seams must stay in one function"
    )]
    pub(super) async fn dispatch_owned_request(
        &self,
        request: ClientRequest,
        ownership: McpRequestOwnership<'_>,
        context: &dyn McpProtocolContext,
        generation: u64,
        started: Instant,
    ) -> McpPhysicalOutcome {
        let _call_gate = self.call_gate.read().await;
        if ownership.progress_of.is_some() && !context.authorize_call() {
            return McpPhysicalOutcome::Refused {
                result: Box::new(failed_mcp("MCP authorization changed", started)),
                detail: "MCP authorization changed".into(),
            };
        }
        if let Some(violation) = self.poisoned_protocol_violation().await {
            return McpPhysicalOutcome::Refused {
                result: Box::new(failed_mcp(&violation, started)),
                detail: violation,
            };
        }
        if self.closed.load(Ordering::Acquire) {
            const CLOSED: &str = "MCP server runtime is closed";
            return McpPhysicalOutcome::Refused {
                result: Box::new(failed_mcp(CLOSED, started)),
                detail: CLOSED.to_owned(),
            };
        }
        if ownership.refused_by_cancellation() && context.cancellation().is_cancelled() {
            return McpPhysicalOutcome::RefusedByCancellation {
                reason: context.cancellation().reason(),
            };
        }
        #[cfg(test)]
        let is_task_poll = matches!(&request, ClientRequest::GetTaskRequest(_));
        let mut enqueue = std::pin::pin!(
            self.peer
                .send_cancellable_request(request, self.invocation_request_options(context))
        );
        let mut authorization_changed = false;
        let enqueued = tokio::select! {
            biased;
            () = context.cancellation().cancelled(), if ownership.refused_by_cancellation() => {
                return McpPhysicalOutcome::RefusedByCancellation {
                    reason: context.cancellation().reason(),
                };
            }
            enqueued = std::future::poll_fn(|cx| {
                if ownership.progress_of.is_some() && !context.authorize_call() {
                    authorization_changed = true;
                    return std::task::Poll::Ready(None);
                }
                let epoch = self.invalidation.lock();
                // Publication retires the previous owner under this same lock.
                // A lease permits settlement, never a send under a renewed grant.
                let _definition = (self.catalog_publication.is_some() && ownership.progress_of.is_some())
                    .then(super::catalog_store::dispatch_guard);
                if ownership.progress_of.is_some() && self.activation_revoked() {
                    authorization_changed = true;
                    return std::task::Poll::Ready(None);
                }
                if ownership
                    .catalog_epoch
                    .is_some_and(|expected| epoch.epoch(&self.server_id) != expected)
                {
                    return std::task::Poll::Ready(None);
                }
                enqueue.as_mut().poll(cx).map(Some)
            }) => enqueued,
        };
        let Some(enqueued) = enqueued else {
            let detail = if authorization_changed {
                "MCP authorization changed"
            } else {
                "MCP catalog changed before tools/call dispatch; refresh and adopt the validated catalog"
            };
            return McpPhysicalOutcome::Refused {
                result: Box::new(failed_mcp(detail, started)),
                detail: detail.to_owned(),
            };
        };
        let mut handle = match enqueued {
            Ok(handle) => handle,
            Err(error) => {
                // rmcp rejects a request here only when its service event
                // loop is gone, so the request was never enqueued, never
                // serialized, and never written: the frontier was not
                // crossed and this is an ordinary failure. The generation
                // itself is proven unusable.
                self.note_transport_loss(&format!(
                    "the MCP service of '{}' is gone: {}",
                    self.server_id,
                    super::diagnostics::service_error(&error, &self.credentials)
                ));
                let detail = format!(
                    "the MCP request was refused before dispatch and never reached the \
                     transport ({}): {}",
                    self.generation_tag(generation),
                    super::diagnostics::service_error(&error, &self.credentials)
                );
                return McpPhysicalOutcome::Refused {
                    result: Box::new(failed_mcp(&detail, started)),
                    detail,
                };
            }
        };
        let admission = self.admit_local_request(&handle.id);
        let progress_lease = ownership.progress_of.map(|_| {
            self.handler
                .progress
                .lease(handle.id.clone(), handle.progress_token.clone())
        });
        #[cfg(test)]
        if let Some(remote_name) = ownership.progress_of {
            test_sync::park_before_progress_subscription(
                remote_name,
                &handle.id,
                self.handler.progress.scope(),
            )
            .await;
        }
        // Subscribing after dispatch is unavoidable — rmcp mints the token
        // inside the request — but it is no longer a race: the outbound
        // dispatch seam registered this token as known and live before the
        // request could reach the server, so anything the peer sent for it
        // is already owned and is claimed here, including evidence the peer
        // sent before it answered.
        let mut progress = progress_lease.as_ref().map(McpProgressLease::subscribe);
        #[cfg(test)]
        if is_task_poll {
            test_sync::park_task_arbitration(self.server_id.as_str(), &handle).await;
        }
        let bound = ownership
            .response_bound()
            .map(|duration| tokio::time::Instant::now() + duration);
        let response = loop {
            tokio::select! {
                biased;
                response = &mut handle.rx => break response,
                () = context.cancellation().cancelled(), if ownership.arbitrated_by_cancellation() => {
                    if let Some(progress) = progress.as_mut() {
                        drain_remote_progress(context, progress);
                    }
                    drop(progress);
                    drop(progress_lease);
                    return self
                        .settle_post_frontier_cancellation(handle, admission.as_ref())
                        .await;
                }
                () = async {
                    match bound {
                        Some(bound) => tokio::time::sleep_until(bound).await,
                        None => std::future::pending().await,
                    }
                } => {
                    drop(progress);
                    drop(progress_lease);
                    let termination = Self::terminate_local_request(admission.as_ref());
                    termination.settled().await;
                    return McpPhysicalOutcome::CancelledPostFrontier {
                        requested: RemoteCancellation::Abandoned,
                        terminated_local_request: termination.terminated_local_request(),
                    };
                }
                progress_item = async {
                    match progress.as_mut() {
                        Some(progress) => progress.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(progress_item) = progress_item {
                        report_remote_progress(context, progress_item);
                    }
                }
            }
        };
        #[cfg(test)]
        if let Some(ownership) = &self.request_ownership {
            ownership.note_response_observed(&handle.id);
        }
        match &response {
            Ok(Err(error)) if is_transport_loss(error) => {
                self.note_transport_loss(&super::diagnostics::service_error(
                    error,
                    &self.credentials,
                ));
            }
            Err(_) => self.note_transport_loss(
                "the MCP response channel ended without a correlated response",
            ),
            _ => {}
        }
        let mut terminated_local_request = false;
        // rmcp makes a correlated POST response visible before its SSE tail
        // drain drops our HTTP guard. Retain admission and await the exact
        // request's release proof before returning any physical outcome.
        // The response has already won arbitration; cleanup cannot replace it.
        if let Some(admission) = admission.as_ref() {
            tokio::select! {
                biased;
                () = admission.released() => {},
                () = context.cancellation().cancelled(), if ownership.arbitrated_by_cancellation() => {
                    let termination = admission.terminate();
                    terminated_local_request = termination.terminated_local_request();
                    termination.settled().await;
                }
                () = async {
                    match bound {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let termination = admission.terminate();
                    terminated_local_request = termination.terminated_local_request();
                    termination.settled().await;
                }
            }
        }
        if let Some(progress) = progress.as_mut() {
            drain_remote_progress(context, progress);
        }
        drop(progress);
        drop(progress_lease);
        McpPhysicalOutcome::Observed {
            response: McpResponseOutcome::observed(response),
            terminated_local_request,
            cancellation_won: false,
        }
    }

    /// Settles one cancellation intent that arrived after the effect
    /// frontier (Issue #205).
    ///
    /// # Two planes, and only one of them holds settlement authority
    ///
    /// ```text
    /// remote control plane          local ownership plane
    ///   notifications/cancelled       this request's in-flight HTTP
    ///   best-effort, unacknowledged   request (Streamable HTTP only)
    ///   MAY never complete            terminated and *proven released*
    ///                                 by rustX-owned state alone
    /// ```
    ///
    /// `notifications/cancelled` is the strongest cancellation the MCP
    /// protocol defines, and the protocol defines no acknowledgement of it,
    /// so sending it is never proof that the remote operation stopped. It is
    /// also not allowed to hold local settlement hostage: over a transport
    /// whose client cannot make progress on an outbound send while a
    /// previous request is outstanding, awaiting that send would leave this
    /// branch pending indefinitely and hand the call's only bound to the
    /// generic Issue #204 settlement-control guard. That is architecturally
    /// wrong — the MCP executor's own settlement plane must terminate.
    ///
    /// So the send is *raced*, never awaited as a prerequisite, and the
    /// bound is rustX's own local request ownership: terminating this
    /// request's local half and awaiting its release proof depends on no
    /// remote response, no protocol acknowledgement, and no timer.
    ///
    /// What "terminating the local half" means is read from the request's
    /// **explicit lifecycle phase**, never inferred from an absent record:
    ///
    /// ```text
    /// AwaitingDispatch  the request is on rmcp's peer outbound queue: no
    ///                   local activity has begun, and an outbound
    ///                   participant that is still capable of dispatching it
    ///                   has not reached the seam
    ///                   -> terminate it and await the release proof, which
    ///                      that participant publishes when it arrives and
    ///                      refuses (or which the end of the generation's
    ///                      outbound seam publishes when it never can)
    /// DispatchOwned     the send future owns it and has not handed it to
    ///                   the inner transport
    ///                   -> terminate it and await the release proof
    /// HttpOwned         the POST future or the response body owns it
    ///                   -> terminate it and await the release proof
    /// Released          every local participant is already terminal
    ///                   -> nothing to terminate, and no record is created
    /// ```
    ///
    /// The first row is the Issue #205 review finding stated as a phase.
    /// Treating it as "nothing pending" reported settlement while a live
    /// rmcp send future for the same request id was still going to run — and
    /// that future then recreated the lifecycle entry the settlement had
    /// forgotten and dispatched the call. Settlement now happens-after every
    /// participant that could dispatch has become terminal.
    ///
    /// Over stdio there is no local half at all, so the termination is
    /// already settled and the race collapses to the cancellation send and
    /// the response channel.
    ///
    /// # Arbitration
    ///
    /// A **correlated remote response always wins**: it is proven remote
    /// terminality, and the response channel is deliberately retained across
    /// the whole path so a result that beat the cancellation inside rmcp
    /// still becomes the call's outcome. rmcp resolves this request's local
    /// responder in the same event-loop step in which it reports the
    /// notification's send outcome, so after an observed send the response
    /// channel is checked without waiting; and rustX's own local
    /// termination resolves that responder too, through the ordinary
    /// transport-send failure path. Only when no correlated remote response
    /// can be established is the external outcome unknown. Dropping a future
    /// is never used as evidence of anything.
    ///
    /// Nothing is reported until local ownership is settled: that await is
    /// the last thing this function does before it reports a fact, so
    /// `Unconfirmed` keeps its Issue #204 meaning — every rustX-owned local
    /// activity of this request is over, and only the remote effect remains
    /// uncertain.
    async fn settle_post_frontier_cancellation(
        &self,
        mut handle: rmcp::service::RequestHandle<RoleClient>,
        admission: Option<&streamable_http::McpRequestAdmission>,
    ) -> McpPhysicalOutcome {
        let termination = Self::terminate_local_request(admission);
        let outcome = self
            .arbitrate_post_frontier_cancellation(&mut handle, &termination)
            .await;
        // Test-only: everything the MCP settlement plane can do before the
        // local-ownership proof is now done — the best-effort protocol
        // cancellation has been raced and the response channel arbitrated.
        // A regression uses this to distinguish "settlement is waiting for a
        // local participant" from "settlement had nothing to wait for",
        // without timing the network work above.
        #[cfg(test)]
        test_sync::note_awaiting_local_proof(&handle.id);
        termination.settled().await;
        match outcome {
            PostFrontierCancellation::Correlated(response) => McpPhysicalOutcome::Observed {
                response,
                terminated_local_request: termination.terminated_local_request(),
                cancellation_won: true,
            },
            PostFrontierCancellation::Uncorrelated {
                requested,
                observed,
            } => {
                if !termination.terminated_local_request() {
                    match &observed {
                        Some(McpResponseOutcome::Answered(answered)) => {
                            if let Err(error) = answered.as_ref()
                                && is_transport_loss(error)
                            {
                                self.note_transport_loss(&super::diagnostics::service_error(
                                    error,
                                    &self.credentials,
                                ));
                            }
                        }
                        Some(McpResponseOutcome::ChannelEnded) => {
                            self.note_transport_loss(
                                "the MCP response channel ended without a correlated response",
                            );
                        }
                        _ => {}
                    }
                }
                McpPhysicalOutcome::CancelledPostFrontier {
                    requested,
                    terminated_local_request: termination.terminated_local_request(),
                }
            }
        }
    }

    /// Admits one dispatched request into this generation's request
    /// lifecycle registry.
    ///
    /// Stdio owns no per-request local half, so there is no lifecycle to
    /// open there and the settlement plane has nothing to await. Over
    /// Streamable HTTP the entry created here is what a later cancellation
    /// reads its state from, and the returned admission is what forgets it.
    fn admit_local_request(
        &self,
        id: &rmcp::model::RequestId,
    ) -> Option<streamable_http::McpRequestAdmission> {
        self.request_ownership
            .as_ref()
            .map(|ownership| ownership.admit(id))
    }

    /// Terminates rustX's own local ownership of one dispatched request.
    ///
    /// Stdio has no per-request local ownership to terminate, so it settles
    /// immediately; Streamable HTTP reads the request's explicit lifecycle
    /// state and terminates whatever local owner it actually has.
    fn terminate_local_request(
        admission: Option<&streamable_http::McpRequestAdmission>,
    ) -> streamable_http::LocalRequestTermination {
        admission.map_or(
            streamable_http::LocalRequestTermination::NoLocalOwnership,
            streamable_http::McpRequestAdmission::terminate,
        )
    }

    async fn arbitrate_post_frontier_cancellation(
        &self,
        handle: &mut rmcp::service::RequestHandle<RoleClient>,
        termination: &streamable_http::LocalRequestTermination,
    ) -> PostFrontierCancellation {
        let notification =
            rmcp::model::CancelledNotification::new(rmcp::model::CancelledNotificationParam::new(
                Some(handle.id.clone()),
                Some("rustX execution cancellation".to_owned()),
            ));
        let cancel = self.peer.send_notification(notification.into());
        tokio::pin!(cancel);
        // The non-correlated response-channel fact, when the channel
        // resolved with one. rmcp's synthesized local cancellation outcome
        // and a transport failure both land here: neither proves remote
        // terminality, and neither ends the arbitration.
        let mut observed: Option<McpResponseOutcome> = None;
        let requested = loop {
            tokio::select! {
                biased;
                response = &mut handle.rx, if observed.is_none() => {
                    let response = McpResponseOutcome::observed(response);
                    if response.is_correlated_remote_response() {
                        return PostFrontierCancellation::Correlated(response);
                    }
                    observed = Some(response);
                }
                outcome = &mut cancel => break match outcome {
                    Ok(()) => RemoteCancellation::Sent,
                    Err(error) => RemoteCancellation::Failed(super::diagnostics::service_error(&error, &self.credentials)),
                },
                // The local ownership plane reached its terminal decision
                // first, so the best-effort remote control send is abandoned
                // rather than allowed to hold settlement.
                //
                // The guard is what keeps this honest. This arm exists only
                // when the termination is genuinely *waiting* for a local
                // owner to be dropped — the Streamable HTTP `Live` case the
                // bound is for. Every other termination is already settled
                // when it is created, and racing an already-resolved fact
                // would abandon every cancellation send before it could
                // leave.
                () = termination.settled(), if termination.awaits_release() => {
                    break RemoteCancellation::Abandoned;
                }
            }
        };
        // The correlated response still wins if one exists: after an
        // observed cancellation send rmcp has already resolved this
        // request's responder, and rustX's own local termination resolves it
        // through the transport-send failure path. This is a check, never a
        // wait.
        if observed.is_none() {
            match handle.rx.try_recv() {
                Ok(response) => {
                    let response = McpResponseOutcome::Answered(Box::new(response));
                    if response.is_correlated_remote_response() {
                        return PostFrontierCancellation::Correlated(response);
                    }
                    observed = Some(response);
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    observed = Some(McpResponseOutcome::ChannelEnded);
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
            }
        }
        PostFrontierCancellation::Uncorrelated {
            requested,
            observed,
        }
    }
}

pub(super) struct McpRequestOwnership<'a> {
    catalog_epoch: Option<u64>,
    progress_of: Option<&'a str>,
    cancellation: McpRequestCancellation,
}

enum McpRequestCancellation {
    Arbitrated,
    Exempt { bound: std::time::Duration },
}

const MCP_TASK_CANCEL_ACK_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

impl<'a> McpRequestOwnership<'a> {
    pub(super) const fn tool_call(remote_name: &'a str, catalog_epoch: Option<u64>) -> Self {
        Self {
            catalog_epoch,
            progress_of: Some(remote_name),
            cancellation: McpRequestCancellation::Arbitrated,
        }
    }

    pub(super) const fn resource(method: &'a str) -> Self {
        Self::tool_call(method, None)
    }

    pub(super) const fn control() -> Self {
        Self {
            catalog_epoch: None,
            progress_of: None,
            cancellation: McpRequestCancellation::Arbitrated,
        }
    }

    pub(super) const fn task_control() -> Self {
        Self::control()
    }

    pub(super) const fn task_cancellation() -> Self {
        Self {
            catalog_epoch: None,
            progress_of: None,
            cancellation: McpRequestCancellation::Exempt {
                bound: MCP_TASK_CANCEL_ACK_BOUND,
            },
        }
    }

    const fn refused_by_cancellation(&self) -> bool {
        matches!(self.cancellation, McpRequestCancellation::Arbitrated)
    }

    const fn arbitrated_by_cancellation(&self) -> bool {
        matches!(self.cancellation, McpRequestCancellation::Arbitrated)
    }

    const fn response_bound(&self) -> Option<std::time::Duration> {
        match self.cancellation {
            McpRequestCancellation::Arbitrated => None,
            McpRequestCancellation::Exempt { bound } => Some(bound),
        }
    }
}
