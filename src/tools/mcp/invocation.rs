use std::time::Instant;

use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
use rmcp::service::PeerRequestOptions;

use crate::runtime::identity::McpServerId;
use crate::tools::executor::ToolExecutionContext;
use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};

use super::catalog_store::ManagementCatalog;
use super::outcome::{
    McpPhysicalOutcome, McpResponseOutcome, is_transport_loss, post_dispatch_cancellation_status,
};
use super::request::McpRequestOwnership;
use super::result::{failed_mcp, mcp_empty_terminal, translate_remote_result};
use super::runtime::McpServerRuntime;
#[cfg(test)]
use super::test_sync;
use super::{CanonicalMcpTool, McpError, bound_error, mrtr, uses_inline_lifecycle};

/// Caller-specific contract validation, authorization and interaction for MCP operations.
pub(crate) trait McpProtocolContext: Sync {
    fn validate_contract(
        &self,
        catalog: &ManagementCatalog,
        expected: &CanonicalMcpTool,
    ) -> Result<bool, McpError> {
        catalog.validates(expected)
    }
    fn authorize_call(&self) -> bool {
        true
    }
    fn cancellation(&self) -> &rustx_transcript::runtime::cancellation::ExecutionCancellation;
    fn progress(&self) -> Option<&dyn rustx_host::tools::ProgressReporter>;
    fn questionnaire_requester(
        &self,
    ) -> Option<&crate::runtime::interaction::QuestionnaireRequester>;
}

impl McpProtocolContext for ToolExecutionContext<'_> {
    fn cancellation(&self) -> &rustx_transcript::runtime::cancellation::ExecutionCancellation {
        &self.cancellation
    }
    fn progress(&self) -> Option<&dyn rustx_host::tools::ProgressReporter> {
        Some(self.progress)
    }
    fn questionnaire_requester(
        &self,
    ) -> Option<&crate::runtime::interaction::QuestionnaireRequester> {
        self.questionnaire_requester()
    }
}

impl McpProtocolContext for rustx_transcript::runtime::cancellation::ExecutionCancellation {
    fn cancellation(&self) -> &Self {
        self
    }
    fn progress(&self) -> Option<&dyn rustx_host::tools::ProgressReporter> {
        None
    }
    fn questionnaire_requester(
        &self,
    ) -> Option<&crate::runtime::interaction::QuestionnaireRequester> {
        None
    }
}

pub(super) struct HookContext<'a> {
    pub cancellation: &'a rustx_transcript::runtime::cancellation::ExecutionCancellation,
    pub authorized: &'a crate::runtime::hooks::DispatchAuthority,
}
impl McpProtocolContext for HookContext<'_> {
    fn validate_contract(
        &self,
        catalog: &ManagementCatalog,
        expected: &CanonicalMcpTool,
    ) -> Result<bool, McpError> {
        use crate::runtime::hooks::lifecycle::mcp_contract_digest;
        let digest = mcp_contract_digest(expected);
        catalog.matches_named(&expected.name, |tool| mcp_contract_digest(tool) == digest)
    }

    fn authorize_call(&self) -> bool {
        (self.authorized)()
    }
    fn cancellation(&self) -> &rustx_transcript::runtime::cancellation::ExecutionCancellation {
        self.cancellation
    }
    fn progress(&self) -> Option<&dyn rustx_host::tools::ProgressReporter> {
        None
    }
    fn questionnaire_requester(
        &self,
    ) -> Option<&crate::runtime::interaction::QuestionnaireRequester> {
        None
    }
}
pub(super) enum McpCallOutcome {
    Returned(Box<rmcp::model::CallToolResult>),
    Terminal(ToolExecutionResult),
}

impl McpServerRuntime {
    /// Executes one remote `tools/call` on this transport generation.
    ///
    /// # The external-effect frontier (Issue #205)
    ///
    /// The frontier is the **exact instant
    /// [`rmcp::Peer::send_cancellable_request`] returns `Ok`**, and this is
    /// the strongest fact rustX can establish over rmcp's request path:
    ///
    /// ```text
    /// send_cancellable_request(..) -> Err
    ///     the request was never accepted by the service event loop, so it
    ///     was never serialized and never written to the transport
    ///     => before the frontier: no remote side effect was possible
    ///
    /// send_cancellable_request(..) -> Ok
    ///     the request is enqueued on the peer's outbound channel; the
    ///     service loop may already have serialized and written it
    ///     => at/after the frontier: a remote side effect may have occurred
    /// ```
    ///
    /// rmcp's `Err` is produced by exactly one condition — the outbound
    /// `mpsc` send failing because the service event loop is gone — so it
    /// proves the message was never enqueued. `Ok` proves only enqueueing:
    /// the write happens in the service loop's own spawned send task, and
    /// nothing observable to this call distinguishes "not yet written" from
    /// "written and being executed". The frontier is therefore drawn at
    /// enqueue, deliberately conservatively, rather than at any convenient
    /// polling behaviour of the response future.
    ///
    /// Past the frontier, only a **correlated remote response** — a
    /// `CallToolResult`, or a JSON-RPC error answering this request id —
    /// proves remote terminality. Everything else (transport loss, a
    /// poisoned generation, a cancellation notification rmcp acknowledged,
    /// an abandoned response channel) leaves the external outcome unknown
    /// under the Issue #202 contract.
    ///
    /// # Cancellation
    ///
    /// Cancellation intent delivered before the frontier settles the call as
    /// a proven [`ToolExecutionStatus::Cancelled`]: no request exists, so no
    /// remote effect is possible. After the frontier, the executor sends
    /// `notifications/cancelled` — the strongest cancellation the MCP
    /// protocol defines — and then **keeps the response channel** so a
    /// remote result that beat the cancellation inside rmcp still wins and
    /// is reported as proven remote terminality. Only when no correlated
    /// remote response exists is the outcome unknown; dropping the response
    /// future is never used as evidence of anything.
    pub(super) async fn call(
        &self,
        remote_name: &str,
        identity: &McpCallIdentity<'_>,
        arguments: serde_json::Value,
        context: &ToolExecutionContext<'_>,
        generation: u64,
    ) -> ToolExecutionResult {
        let started = Instant::now();
        let mut result = match self
            .raw_call(
                (remote_name, identity.catalog_epoch),
                Some(identity),
                &arguments,
                context,
                generation,
                started,
            )
            .await
        {
            McpCallOutcome::Returned(reply) => {
                let app = if let Some(uri) = identity.app_uri
                    && context.mcp_app_resources
                    && self.capabilities.resources
                    && reply.is_error != Some(true)
                {
                    self.app_artifact(
                        uri,
                        arguments,
                        &reply,
                        context,
                        (generation, identity.catalog_epoch),
                    )
                    .await
                } else {
                    None
                };
                let mut result =
                    translate_remote_result(*reply, context, started, &self.credentials).await;
                result.artifacts.extend(app);
                result
            }
            McpCallOutcome::Terminal(result) => result,
        };
        match &mut result.status {
            ToolExecutionStatus::Failed { error }
            | ToolExecutionStatus::OutcomeUnknown { detail: error } => {
                *error = bound_error(error);
            }
            _ => {}
        }
        result
    }

    /// Drives one rustX `ToolInvocation` across its bounded MCP multi-round-trip
    /// (MRTR) lifetime (Issue #242).
    ///
    /// # The finite state machine
    ///
    /// ```text
    ///            +------------------------------------------+
    ///            |               Calling(round N)           |
    ///            +------------------------------------------+
    ///              |            |            |            |
    ///     final    |   input_   |  protocol  |  cancellation /
    ///     CallTool |   required |  failure   |  deadline
    ///     Result   |            |            |
    ///              v            v            v            v
    ///        +----------+  +----------+  +--------+  +-------------+
    ///        | Final    |  | Input    |  | Failed |  | Cancelled / |
    ///        |          |  | Required |  |        |  | TimedOut /  |
    ///        +----------+  +----------+  +--------+  | OutcomeUnk. |
    ///              |            |                    +-------------+
    ///              |            v                          |
    ///              |   one runtime-owned Questionnaire      |
    ///              |            |                           |
    ///              |            v                           |
    ///              |   Calling(round N+1)  (N+1 <= bound)   |
    ///              v                                        v
    ///        +--------------------------------------------------+
    ///        |   exactly one terminal `ToolExecutionResult`       |
    ///        +--------------------------------------------------+
    /// ```
    ///
    /// `InputRequired` is the **only** non-terminal state. It is not a
    /// `ToolResult`, not a new invocation, not a new `ToolExecutionId`, not a
    /// canonical message, and not durable state: it is transient
    /// execution-local protocol state that lives on this stack frame and is
    /// dropped the moment the invocation settles.
    ///
    /// Every round runs on the **same** admitted connection generation — the
    /// generation was resolved once, before this function — so the whole
    /// invocation keeps one server binding, one execution lease, one remote
    /// tool name, and one set of business arguments.
    pub(super) async fn raw_call(
        &self,
        target: (&str, Option<u64>),
        identity: Option<&McpCallIdentity<'_>>,
        arguments: &serde_json::Value,
        context: &dyn McpProtocolContext,
        generation: u64,
        started: Instant,
    ) -> McpCallOutcome {
        let (remote_name, catalog_epoch) = target;
        let serde_json::Value::Object(arguments) = arguments else {
            return McpCallOutcome::Terminal(failed_mcp(
                "MCP tool arguments must be a JSON object",
                started,
            ));
        };
        let mut continuation = mrtr::McpContinuation::default();
        // The initial call is round 1, so a server may drive at most
        // `MCP_MRTR_MAX_ROUNDS - 1` continuations.
        for round in 1..=mrtr::MCP_MRTR_MAX_ROUNDS {
            let outcome = Box::pin(self.dispatch_one_mcp_round(
                (remote_name, catalog_epoch),
                arguments,
                &continuation,
                context,
                generation,
                started,
            ))
            .await;
            let input_required = match outcome {
                McpRoundOutcome::Returned(result) => return McpCallOutcome::Returned(result),
                McpRoundOutcome::Terminal(result) => return McpCallOutcome::Terminal(result),
                McpRoundOutcome::InputRequired(input_required) => input_required,
                McpRoundOutcome::Task(created) => {
                    return Box::pin(
                        self.drive_remote_task(*created, identity, context, generation, started),
                    )
                    .await;
                }
            };
            let Some(identity) = identity else {
                return McpCallOutcome::Terminal(failed_mcp(
                    "hook MCP calls cannot continue a multi-round request",
                    started,
                ));
            };
            if round == mrtr::MCP_MRTR_MAX_ROUNDS {
                return McpCallOutcome::Terminal(failed_mcp(
                    &format!(
                        "the MCP server asked for more input after {round} tools/call rounds, \
                         which is the rustX multi-round-trip bound"
                    ),
                    started,
                ));
            }
            match self
                .settle_mrtr_round(remote_name, identity, &input_required, context, started)
                .await
            {
                MrtrRoundSettlement::Continue(next) => continuation = next,
                MrtrRoundSettlement::Terminal(result) => return McpCallOutcome::Terminal(result),
            }
        }
        McpCallOutcome::Terminal(failed_mcp(
            "the MCP multi-round-trip loop ended without a terminal result",
            started,
        ))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one intermediate round's whole settlement contract stays in one place"
    )]
    async fn settle_mrtr_round(
        &self,
        remote_name: &str,
        identity: &McpCallIdentity<'_>,
        input_required: &rmcp::model::InputRequiredResult,
        context: &dyn McpProtocolContext,
        started: Instant,
    ) -> MrtrRoundSettlement {
        use rustx_events::runtime::interaction::{
            InteractionFailure, InteractionOutcome, InteractionResponse,
        };

        #[cfg(not(test))]
        let _ = remote_name;

        let unsupported =
            |diagnostic: &str| MrtrRoundSettlement::Terminal(failed_mcp(diagnostic, started));
        if context.cancellation().is_cancelled() {
            return MrtrRoundSettlement::Terminal(mcp_empty_terminal(
                ToolExecutionStatus::Cancelled {
                    reason: context.cancellation().reason(),
                    phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
                },
                started,
            ));
        }
        if let Err(error) = mrtr::validate_request_state(input_required.request_state.as_deref()) {
            return unsupported(&error.diagnostic);
        }
        let plan = match mrtr::plan_round(&self.credentials, input_required.input_requests.as_ref())
        {
            Ok(plan) => plan,
            Err(error) => return unsupported(&error.diagnostic),
        };
        let Some(plan) = plan else {
            let continuation = mrtr::McpContinuation {
                request_state: input_required.request_state.clone(),
                input_responses: None,
            };
            if continuation.is_empty() {
                return unsupported(
                    "the MCP server returned an input_required result carrying neither input \
                     requests nor request state",
                );
            }
            return MrtrRoundSettlement::Continue(continuation);
        };
        let Some(requester) = context.questionnaire_requester() else {
            return unsupported(
                "the MCP server asked for user input, but this execution has no runtime-owned \
                 interaction authority: rustX advertises MCP elicitation only for invocations \
                 that can settle it",
            );
        };
        let Some(requester_identity) = identity.requester(&self.server_id) else {
            return unsupported("the MCP invocation has no registry-resolved tool origin");
        };
        let facts = crate::runtime::interaction::QuestionnaireFacts {
            invocation_id: identity.invocation_id.clone(),
            // The canonical, provider-independent identity of the MCP tool
            // that asked. Registry-owned invocations carry their exact
            // resolved origin; standalone adapters use their own server
            // identity. Neither takes identity from an rmcp value.
            requester: requester_identity,
            questionnaire: plan.questionnaire().clone(),
        };
        let response = match requester.request_questionnaire(facts).await {
            Ok(InteractionOutcome::Responded {
                response: InteractionResponse::Questionnaire { response },
            }) => response,
            Ok(InteractionOutcome::Responded { response: _ }) => {
                return unsupported(
                    "the MCP elicitation interaction settled with a response of another kind",
                );
            }
            Ok(InteractionOutcome::Cancelled { reason }) => {
                return MrtrRoundSettlement::Terminal(mcp_empty_terminal(
                    ToolExecutionStatus::Cancelled {
                        reason,
                        phase:
                            rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
                    },
                    started,
                ));
            }
            Ok(InteractionOutcome::DeadlineExpired { kind: _ }) => {
                return MrtrRoundSettlement::Terminal(mcp_empty_terminal(
                    ToolExecutionStatus::TimedOut,
                    started,
                ));
            }
            Err(failure) => {
                let detail = if failure == InteractionFailure::Unavailable {
                    format!(
                        "the MCP server asked for user input and {failure}, so the call cannot \
                         continue"
                    )
                } else {
                    format!("the MCP elicitation interaction failed: {failure}")
                };
                return unsupported(&detail);
            }
        };
        let input_responses = match plan.responses(&self.credentials, &response) {
            Ok(responses) => responses,
            Err(error) => return unsupported(&error),
        };
        #[cfg(test)]
        test_sync::park_before_mrtr_continuation(remote_name, plan.request_count()).await;
        MrtrRoundSettlement::Continue(mrtr::McpContinuation {
            request_state: input_required.request_state.clone(),
            input_responses: Some(input_responses),
        })
    }

    /// The per-request client capabilities of **every** physical request one
    /// invocation sends: its `tools/call` rounds and the SEP-2663 task
    /// control requests of a task those rounds materialized.
    ///
    /// # Why capabilities are advertised per request, never per connection
    ///
    /// MCP `2026-07-28` carries client capabilities in every request's
    /// `_meta` (SEP-2575), which is exactly the granularity rustX's
    /// interaction ownership has: a foreground (or Workflow) invocation holds
    /// a runtime-owned Questionnaire capability, and a detached background
    /// invocation does not. Advertising elicitation connection-wide would tell
    /// a server that *every* call on that peer can be answered by a human,
    /// which is not true — and §4 of Issue #242 forbids exactly that.
    ///
    /// # Tasks and Elicitation are orthogonal, and are advertised separately
    ///
    /// Driving a remote MCP task is a *protocol* capability rustX always has
    /// on a modern peer: the poll loop, the bounded waits, the terminal-state
    /// projection, and cooperative cancellation are owned by the invocation
    /// itself and need no human. Answering an elicitation is an *authority*
    /// this particular invocation may or may not hold. So:
    ///
    /// ```text
    /// modern peer
    ///     -> _meta advertises extensions { io.modelcontextprotocol/tasks }
    /// modern peer + this invocation holds interaction authority
    ///     -> _meta additionally advertises elicitation { form, url }
    /// modern peer, no interaction authority
    ///     -> Tasks stay advertised; elicitation is absent, and an
    ///        input_required answer — from a round or from a task — is refused
    /// legacy peer
    ///     -> no request `_meta` capabilities at all
    /// ```
    ///
    /// A detached background invocation therefore drives
    /// `CreateTaskResult -> working -> completed` exactly like a foreground
    /// one, and fails honestly the moment such a task asks for a human.
    ///
    /// The connection-level handshake advertises the UI resource type
    /// on both the legacy `initialize` path and the inline `server/discover`
    /// probe, so rustX never claims support for the legacy server-initiated
    /// `elicitation/create` callback it does not implement, and never
    /// declares Tasks to a peer whose requests could not carry the extension
    /// anyway. Legacy connections never receive request `_meta` capabilities
    /// at all: rmcp populates them only for `2026-07-28`+ peers, and this
    /// method adds nothing there.
    pub(super) fn invocation_request_options(
        &self,
        context: &dyn McpProtocolContext,
    ) -> PeerRequestOptions {
        if !uses_inline_lifecycle(&self.protocol_version) {
            return PeerRequestOptions::no_options();
        }
        let mut capabilities = super::apps::capabilities();
        capabilities.extensions.get_or_insert_default().insert(
            rmcp::model::TASKS_EXTENSION_ID.to_owned(),
            rmcp::model::JsonObject::new(),
        );
        if context.questionnaire_requester().is_some() {
            capabilities.elicitation = Some(
                rmcp::model::ElicitationCapability::new()
                    .with_form(rmcp::model::FormElicitationCapability::new())
                    .with_url(rmcp::model::UrlElicitationCapability::new()),
            );
        }
        let mut meta = rmcp::model::RequestMetaObject::new();
        meta.set_client_capabilities(capabilities);
        // rmcp fills protocol version, client info, and its own default
        // capabilities first and then extends with these explicit values, so
        // only the capabilities key is overridden.
        PeerRequestOptions::no_options().with_meta(meta)
    }

    async fn dispatch_one_mcp_round(
        &self,
        (remote_name, catalog_epoch): (&str, Option<u64>),
        arguments: &serde_json::Map<String, serde_json::Value>,
        continuation: &mrtr::McpContinuation,
        context: &dyn McpProtocolContext,
        generation: u64,
        started: Instant,
    ) -> McpRoundOutcome {
        let mut params =
            CallToolRequestParams::new(remote_name.to_owned()).with_arguments(arguments.clone());
        if let Some(request_state) = &continuation.request_state {
            params = params.with_request_state(request_state.clone());
        }
        if let Some(input_responses) = &continuation.input_responses {
            params = params.with_input_responses(input_responses.clone());
        }
        let outcome = self
            .dispatch_owned_request(
                ClientRequest::CallToolRequest(CallToolRequest::new(params)),
                McpRequestOwnership::tool_call(remote_name, catalog_epoch),
                context,
                generation,
                started,
            )
            .await;
        match outcome {
            McpPhysicalOutcome::RefusedByCancellation { reason } => {
                McpRoundOutcome::terminal(mcp_empty_terminal(
                    ToolExecutionStatus::Cancelled {
                        reason,
                        phase:
                            rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
                    },
                    started,
                ))
            }
            McpPhysicalOutcome::Refused { result, .. } => McpRoundOutcome::Terminal(*result),
            McpPhysicalOutcome::Observed {
                response,
                terminated_local_request,
                cancellation_won,
            } => {
                let outcome = self
                    .classify_post_frontier_response(
                        response,
                        started,
                        generation,
                        terminated_local_request,
                    )
                    .await;
                if !cancellation_won {
                    return outcome;
                }
                match outcome {
                    McpRoundOutcome::InputRequired(_) => {
                        McpRoundOutcome::terminal(mcp_empty_terminal(
                            ToolExecutionStatus::Cancelled {
                                reason: context.cancellation().reason(),
                                phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
                            },
                            started,
                        ))
                    }
                    McpRoundOutcome::Task(created) => McpRoundOutcome::terminal(
                        self.abandon_remote_task(*created, context, started, generation)
                            .await,
                    ),
                    outcome @ (McpRoundOutcome::Terminal(_) | McpRoundOutcome::Returned(_)) => {
                        outcome
                    }
                }
            }
            McpPhysicalOutcome::CancelledPostFrontier { requested, .. } => {
                McpRoundOutcome::terminal(mcp_empty_terminal(
                    post_dispatch_cancellation_status(requested, &self.generation_tag(generation)),
                    started,
                ))
            }
        }
    }

    /// Classifies one post-frontier `tools/call` outcome (Issue #205).
    ///
    /// Only a correlated remote response proves remote terminality; every
    /// other outcome leaves the external result unknown.
    ///
    /// `terminated_local_request` records whether *this call* terminated its
    /// own transport-level request as part of settling. When it did, a
    /// transport-send failure for this request is explained by that
    /// termination and is therefore not independent evidence that the
    /// connection generation itself is dead: the Streamable HTTP session
    /// survives an aborted request, and retiring the generation over
    /// rustX's own cancellation would force a needless reconnect on the
    /// next call.
    async fn classify_post_frontier_response(
        &self,
        response: McpResponseOutcome,
        started: Instant,
        generation: u64,
        terminated_local_request: bool,
    ) -> McpRoundOutcome {
        let response = match response {
            McpResponseOutcome::Answered(answered) => *answered,
            McpResponseOutcome::ChannelEnded => {
                if !terminated_local_request {
                    self.note_transport_loss(
                        "the MCP response channel ended without a correlated response",
                    );
                }
                if let Some(diagnostic) = self.poisoned_protocol_violation().await {
                    return McpRoundOutcome::terminal(mcp_empty_terminal(
                        ToolExecutionStatus::OutcomeUnknown {
                            detail: bound_error(&diagnostic),
                        },
                        started,
                    ));
                }
                return McpRoundOutcome::terminal(mcp_empty_terminal(
                    ToolExecutionStatus::OutcomeUnknown {
                        detail: bound_error(&format!(
                            "MCP transport closed during tools/call without a response ({})",
                            self.generation_tag(generation)
                        )),
                    },
                    started,
                ));
            }
        };
        match response {
            Ok(ServerResult::CallToolResult(result)) => McpRoundOutcome::Returned(Box::new(result)),
            Ok(ServerResult::InputRequiredResult(result)) => {
                McpRoundOutcome::InputRequired(Box::new(result))
            }
            Ok(ServerResult::CreateTaskResult(result)) => McpRoundOutcome::Task(Box::new(result)),
            Ok(_) => {
                McpRoundOutcome::terminal(failed_mcp("unexpected MCP tools/call response", started))
            }
            Err(rmcp::service::ServiceError::McpError(error)) => {
                McpRoundOutcome::terminal(failed_mcp(
                    &bound_error(
                        &super::diagnostics::protocol_error(error, &self.credentials).to_string(),
                    ),
                    started,
                ))
            }
            Err(error) => {
                if is_transport_loss(&error) && !terminated_local_request {
                    self.note_transport_loss(&super::diagnostics::service_error(
                        &error,
                        &self.credentials,
                    ));
                }
                if let Some(diagnostic) = self.poisoned_protocol_violation().await {
                    return McpRoundOutcome::terminal(mcp_empty_terminal(
                        ToolExecutionStatus::OutcomeUnknown {
                            detail: bound_error(&diagnostic),
                        },
                        started,
                    ));
                }
                McpRoundOutcome::terminal(mcp_empty_terminal(
                    ToolExecutionStatus::OutcomeUnknown {
                        detail: bound_error(&format!(
                            "the dispatched MCP tools/call produced no correlated remote \
                             response ({}): {}",
                            self.generation_tag(generation),
                            super::diagnostics::service_error(&error, &self.credentials)
                        )),
                    },
                    started,
                ))
            }
        }
    }
}

enum McpRoundOutcome {
    Terminal(ToolExecutionResult),
    Returned(Box<rmcp::model::CallToolResult>),
    /// The server needs client input before the call can complete. This is
    /// intermediate execution-local protocol state, never a `ToolResult`.
    ///
    /// Boxed because `InputRequiredResult` carries a whole embedded request
    /// map and this value travels through the round loop by value.
    InputRequired(Box<rmcp::model::InputRequiredResult>),
    Task(Box<rmcp::model::CreateTaskResult>),
}

impl McpRoundOutcome {
    fn terminal(result: ToolExecutionResult) -> Self {
        Self::Terminal(result)
    }
}

pub(crate) struct McpCallIdentity<'a> {
    pub(super) invocation_id: &'a rustx_transcript::tools::types::ToolInvocationId,
    pub(super) tool_id: &'a crate::runtime::identity::ToolId,
    pub(super) tool_name: &'a str,
    pub(super) catalog_epoch: Option<u64>,
    pub(super) app_uri: Option<&'a str>,
    pub(super) origin: Option<&'a rustx_transcript::tools::types::ToolOrigin>,
    pub(super) standalone: bool,
}

impl McpCallIdentity<'_> {
    pub(super) fn requester(
        &self,
        server_id: &McpServerId,
    ) -> Option<rustx_events::interaction::InteractionRequester> {
        let origin = match self.origin {
            Some(origin) => origin.clone(),
            None if self.standalone => rustx_transcript::tools::types::ToolOrigin::Mcp {
                server_id: server_id.clone(),
                source: None,
                annotations: None,
                plugin: None,
            },
            None => return None,
        };
        Some(rustx_events::interaction::InteractionRequester {
            tool_id: self.tool_id.clone(),
            tool_name: self.tool_name.to_owned(),
            origin,
        })
    }
}

enum MrtrRoundSettlement {
    Continue(mrtr::McpContinuation),
    Terminal(ToolExecutionResult),
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use rustx_transcript::tools::types::{ToolInvocationId, ToolOrigin};

    #[test]
    fn requester_preserves_registered_origin_and_requires_it_for_owned_invocations() {
        let invocation_id = ToolInvocationId::Agent {
            call_id: crate::runtime::identity::ToolCallId::new("call"),
        };
        let tool_id = crate::runtime::identity::ToolId::new("registered-tool");
        let server = McpServerId::new("transport-server");
        for origin in [
            ToolOrigin::Mcp {
                server_id: McpServerId::new("authored-server"),
                source: Some("workspace".into()),
                annotations: None,
                plugin: None,
            },
            ToolOrigin::ManagedPython {
                package: "python-package".into(),
            },
        ] {
            let identity = McpCallIdentity {
                invocation_id: &invocation_id,
                tool_id: &tool_id,
                tool_name: "registered-name",
                catalog_epoch: None,
                app_uri: None,
                origin: Some(&origin),
                standalone: false,
            };
            assert_eq!(identity.requester(&server).unwrap().origin, origin);
        }
        let mut identity = McpCallIdentity {
            invocation_id: &invocation_id,
            tool_id: &tool_id,
            tool_name: "registered-name",
            catalog_epoch: None,
            app_uri: None,
            origin: None,
            standalone: false,
        };
        assert!(identity.requester(&server).is_none());
        identity.standalone = true;
        assert_eq!(
            identity.requester(&server).unwrap().origin,
            ToolOrigin::Mcp {
                server_id: server,
                source: None,
                annotations: None,
                plugin: None,
            }
        );
    }
}
