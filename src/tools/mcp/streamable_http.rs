//! rustX-owned local ownership of Streamable HTTP MCP requests (Issue #205).
//!
//! # Why this layer exists
//!
//! `notifications/cancelled` is the strongest cancellation the MCP protocol
//! defines, and it is **remote control**: the peer may honour it, ignore it,
//! or never see it. It says nothing about the local half of a dispatched
//! request. Over stdio there is no local half worth naming — an outbound
//! write owns no resource that outlives it — but over Streamable HTTP every
//! `tools/call` is an HTTP request whose POST future and whose response body
//! stream are live local objects for as long as the server keeps them open.
//!
//! Issue #204 requires that [`crate::tools::executor::ToolSettlement::Unconfirmed`]
//! mean *all rustX-owned local execution and cleanup of the invocation is
//! settled; only the remote effect is uncertain*. Satisfying that over HTTP
//! requires rustX to own, terminate, and **prove the release of** that local
//! half — not to hope a protocol notification did it, and not to drop a
//! future and call the drop a proof.
//!
//! ```text
//! remote external outcome        rustX/rmcp local request ownership
//!   owned by: the server           owned by: this module
//!   proven by: a correlated        proven by: the release latch of the
//!              response                       request's lifecycle entry
//! ```
//!
//! # What this layer is *not*
//!
//! It is not a second Streamable HTTP implementation and must never become
//! one. Every protocol decision stays rmcp's: session semantics (and their
//! deliberate absence from 2026-07-28 under SEP-2567), SSE framing and
//! resumption, and the SEP-2243 routing metadata — `Mcp-Method`,
//! `Mcp-Name`, `Mcp-Param-*`, `Mcp-Protocol-Version` — that rmcp generates
//! per request and hands down as `custom_headers`. This client forwards
//! those headers verbatim to the inner reqwest client and synthesizes none
//! of its own; it introduces no session identity, no cache, and no
//! retry/reinit policy. The only thing it adds to an exchange is the
//! ownership registration of a request-carrying POST.
//!
//! # The request lifecycle
//!
//! [`McpHttpRequestOwnership`] is the per-connection-generation registry of
//! the tool-invocation requests this generation is responsible for. Each one
//! has **one** lifecycle entry, keyed by the exact JSON-RPC
//! [`RequestId`] rmcp put on the wire — never a parallel correlation id —
//! and that entry, not the *absence* of an entry, is what a cancellation
//! reads:
//!
//! ```text
//!   admit(id)                    begin_dispatch(id)
//!   the executor, one statement   the outbound seam, inside
//!   after its effect frontier     `Transport::send`'s synchronous prologue
//!            \                   /
//!             v                 v      whichever arrives first creates it
//!         +-----------------------------+
//!         |      AwaitingDispatch        |  the request is on rmcp's peer
//!         +-----------------------------+  outbound queue; nothing local
//!             |                    |       has begun, and the outbound
//!             |                    |       participant has not arrived
//!             |                    |
//!   Transport::send prologue    the generation's outbound seam ends
//!   takes ownership             (`no_further_dispatch`): the participant
//!             |                  can never arrive
//!             v                    |
//!         +-----------------+       |
//!         |  DispatchOwned  |       |   the send future owns the request
//!         +-----------------+       |   and has not handed it to the
//!             |         |           |   inner transport, or is awaiting it
//!             |         |           |
//!   the POST  |         | the send refuses the request, or resolves,
//!   registers |         | or is dropped
//!             v         |           |
//!         +-------------+           |
//!         |  HttpOwned  |           |   the POST future, then the SSE
//!         +-------------+           |   response body it produced
//!             |                     |
//!   every HTTP owner dropped        |
//!             |                     |
//!             v                     v
//!         +--------------------------------+
//!         |            Released            |  no local participant of this
//!         +--------------------------------+  request can dispatch it or
//!                        |                    hold HTTP activity again
//!         the invocation's admission guard drops
//!                        v
//!                   (forgotten)
//! ```
//!
//! **Absence never means "not yet registered".** The previous shape inferred
//! the pre-registration state from a request id being missing from the live
//! map, which is also what a *completed* request looks like: a cancellation
//! landing after the POST released but before rmcp delivered the correlated
//! response created a pre-termination record for a request that could never
//! register again, and that record then survived until the connection
//! generation closed. An explicit `Released` state answers that question
//! instead of guessing it, and creates nothing.
//!
//! # The three local participants, and why the first one is not optional
//!
//! A request's local activity has three participants, and "no local activity
//! remains" means all three are terminal:
//!
//! - **the outbound dispatch participant.** `Peer::send_cancellable_request`
//!   returning `Ok` only enqueues the request on rmcp's peer channel. rmcp's
//!   service loop dequeues it later and calls [`Transport::send`], whose
//!   **synchronous prologue** is where
//!   [`crate::tools::mcp::dispatch`] takes dispatch ownership. Between those
//!   two instants the request has no local owner and is nevertheless still
//!   fully capable of reaching the network, so `AwaitingDispatch` is a real
//!   ownership state and not a gap. Treating it as "nothing pending" is what
//!   let a terminated invocation's entry be forgotten and then *recreated*
//!   by the very send that was supposed to observe the termination;
//! - **dispatch ownership** is held by the future `Transport::send` returned,
//!   from before it is first polled until it resolves, is dropped, or hands
//!   the baton to the POST;
//! - **HTTP ownership** is taken by [`McpHttpClient`] — the
//!   [`StreamableHttpClient`] rmcp actually posts through — and held for
//!   exactly as long as any HTTP activity of that request exists: the POST
//!   future while it awaits response headers, and then the SSE response body
//!   stream, which the guard travels into.
//!
//! Terminating one request cancels its token. The wrapper reacts by
//! **dropping the inner POST future or the inner response body first, and
//! releasing its ownership only afterwards**, so awaiting the release latch
//! is a real ownership proof rather than a restatement of "we stopped
//! waiting". A request terminated while it is still `AwaitingDispatch` or
//! `DispatchOwned` never reaches the network at all: the seam refuses it
//! before the message is handed to rmcp's transport, and that refusal — not
//! an assumption about it — is what releases the latch.
//!
//! # The terminal ordering contract
//!
//! > Terminal Tool settlement happens-after every local participant capable
//! > of later dispatching that `RequestId` has become terminal.
//!
//! The release latch is what makes that a fact rather than a hope. It fires
//! only when the entry reaches `Released`, and `Released` is reachable only
//! when the outbound participant has arrived and decided, or has been proven
//! unable to arrive because the generation's outbound seam is over.
//!
//! A correlated response is not this release proof. rmcp 3.2.0 forwards a
//! POST SSE response before draining its tail (up to 50 ms) and dropping the
//! response stream. The physical request owner awaits the same release latch
//! on normal answers, retaining admission until the HTTP guard releases.
//! Ordinary cancellation and the existing control-request deadline can end
//! that request-local drain; neither changes the captured response evidence.
//! Standalone GET streams remain connection-owned and are never registered.
//!
//! # One monotone lifecycle per request id
//!
//! > Request lifecycle authority is created once per `RequestId` per
//! > connection generation and may only move toward terminality. It is never
//! > resurrected.
//!
//! An entry is removed only once its phase is `Released` — every participant
//! terminal — *and* no invocation still holds it, so a late participant can
//! never find its own entry missing and create a fresh, uncancelled one in
//! its place. rmcp calls `Transport::send` exactly once per outbound request
//! id, which is the structural premise the create-on-first-arrival path
//! rests on; after `no_further_dispatch` the seam creates nothing at all and
//! refuses unconditionally.
//!
//! # Boundedness
//!
//! One small entry per tool-invocation request this generation has admitted
//! and not yet forgotten — that is, `O(in-flight tool calls)`, never
//! `O(requests ever raced)`. Every entry has a request-local forget point
//! (its invocation's admission guard together with its outbound
//! participant's decision), so normal completion cleans up its own state
//! without waiting for the connection to close; the end of the outbound seam
//! only clears whatever is still genuinely open. No task is spawned, nothing
//! is retried, and nothing survives the connection generation.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt as _};
use http::{HeaderName, HeaderValue};
use rmcp::model::{ClientJsonRpcMessage, ClientRequest, RequestId};
use rmcp::transport::streamable_http_client::{
    SseError, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    StreamableHttpResponseLimits,
};
use sse_stream::Sse;
use tokio::sync::Semaphore;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

/// Remote session deletion is best effort, after local requests have stopped.
/// Match Pi's cleanup bound without shortening any tool-call settlement proof.
const REMOTE_SESSION_CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);

// All connections share the ordinary POST receive and JSON-decode budget.
// Once the SDK returns an SSE stream, its separate per-event bound applies.
const MAX_ORDINARY_POSTS: usize = 32;
static ORDINARY_POST_SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
// A real foreground batch can own 64 progress-bearing replies at once.
// Leave another batch's capacity for unrelated HTTP work on the same Server.
const MAX_SSE_POST_BODIES: usize = 128;
const MAX_SSE_GET_BODIES: usize = 32;
static SSE_POST_SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
static SSE_GET_SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();

/// The Server-Sent Events stream shape of rmcp's Streamable HTTP client.
type SseStream = BoxStream<'static, Result<Sse, SseError>>;
/// The header map every [`StreamableHttpClient`] method takes.
type CustomHeaders = HashMap<HeaderName, HeaderValue>;

/// A one-shot latch that resolves once its request's local ownership has
/// been released.
#[derive(Default)]
pub(crate) struct ReleaseLatch {
    released: AtomicBool,
    notify: tokio::sync::Notify,
}

impl ReleaseLatch {
    fn release(&self) {
        self.released.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    async fn released(&self) {
        // `Notify::notified()` does not join the waiter list until it is
        // polled or explicitly enabled, and `notify_waiters` stores no
        // permit — so merely *creating* the future before the check leaves a
        // window in which a release reaches no waiter and this call waits
        // forever. Enabling it inside the loop closes that window: the
        // waiter is registered before the flag is read, every iteration.
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.released.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}

/// One tool-invocation request's local lifecycle inside one connection
/// generation.
struct RequestLifecycle {
    /// Cancels every local activity of this request. It exists from the
    /// entry's creation, so a termination that arrives before any local
    /// activity exists still binds every activity that starts afterwards.
    terminate: CancellationToken,
    /// Resolves once no rustX-owned local participant of this request
    /// remains — including one that has not reached the outbound seam yet.
    release: Arc<ReleaseLatch>,
    /// Which local participant currently owns this request, and whether any
    /// can still act.
    phase: RequestPhase,
    #[cfg(test)]
    method: Option<String>,
    /// An MCP invocation still holds this entry. Its admission guard is the
    /// request-local forget point.
    admitted: bool,
    /// The outbound dispatch seam created this entry and the invocation's
    /// admission has not arrived yet. It always does — the executor admits
    /// its request id with no await between the effect frontier and the
    /// admission — so this is only ever open across one interleaving, and it
    /// is what stops a completed exchange from forgetting an entry the
    /// admission would then have to recreate.
    awaiting_admission: bool,
    /// Test-only: whether the outbound participant reached the seam and
    /// **refused** the request, rather than dispatching it.
    #[cfg(test)]
    dispatch_refused: bool,
}

/// Where one request's local ownership is, as a single monotone phase.
///
/// Ownership is a **baton, never two parallel owners**: the outbound
/// participant hands it to the POST the moment the POST registers. Holding
/// both would make a cancellation's local settlement wait for rmcp to
/// resolve an outbound send, which is precisely the dependency the
/// Streamable HTTP contract removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestPhase {
    /// The request is on rmcp's peer outbound queue. Nothing local has
    /// begun, and the outbound participant has not reached the seam — but it
    /// exists, and it is still capable of dispatching this request.
    AwaitingDispatch,
    /// `Transport::send`'s synchronous prologue took dispatch ownership. The
    /// send future holds it until it refuses the request, resolves, is
    /// dropped, or hands the baton to the POST.
    DispatchOwned,
    /// An HTTP request guard owns it: the POST future while it awaits
    /// response headers, and then the SSE response body it produced.
    HttpOwned,
    /// Terminal. Every local participant of this request has been and gone:
    /// the outbound participant refused it, dispatched and released it, or
    /// was proven unable to arrive, and no HTTP owner remains. No local
    /// participant can dispatch this request or hold HTTP activity for it
    /// ever again.
    Released,
}

impl RequestLifecycle {
    fn new(phase: RequestPhase) -> Self {
        Self {
            terminate: CancellationToken::new(),
            release: Arc::new(ReleaseLatch::default()),
            phase,
            #[cfg(test)]
            method: None,
            admitted: false,
            awaiting_admission: false,
            #[cfg(test)]
            dispatch_refused: false,
        }
    }

    /// Whether this entry has reached its own terminal forget point: every
    /// local participant is terminal and no invocation still holds it.
    const fn forgettable(&self) -> bool {
        matches!(self.phase, RequestPhase::Released) && !self.admitted && !self.awaiting_admission
    }
}

#[derive(Default)]
struct OwnershipState {
    /// One entry per tool-invocation request of this generation that has
    /// been admitted and not yet forgotten.
    requests: HashMap<RequestId, RequestLifecycle>,
    /// rmcp's service loop for this generation has ended, so no further
    /// `Transport::send` can be called for a peer request. From that point
    /// an `AwaitingDispatch` participant is proven unable to arrive, and the
    /// seam creates no lifecycle authority at all.
    dispatch_closed: bool,
}

/// The rustX-owned local request ownership of one Streamable HTTP
/// connection generation.
#[derive(Default)]
pub(crate) struct McpHttpRequestOwnership {
    state: Mutex<OwnershipState>,
    #[cfg(test)]
    release_probe: Mutex<Option<Arc<HttpReleaseProbe>>>,
}

/// Delays only one exact request's HTTP release publication after its body
/// has been dropped. Per-registry installation prevents parallel-test crosstalk.
#[cfg(test)]
pub(crate) struct HttpReleaseProbe {
    method: &'static str,
    #[cfg(feature = "mcp-fixture")]
    ownership: std::sync::Weak<McpHttpRequestOwnership>,
    state: tokio::sync::watch::Sender<ReleaseProbeState>,
}

#[cfg(test)]
#[derive(Clone, Default)]
struct ReleaseProbeState {
    id: Option<RequestId>,
    held: bool,
    observed: bool,
    released: bool,
}

#[cfg(all(test, feature = "mcp-fixture"))]
impl HttpReleaseProbe {
    pub(crate) async fn wait_held_and_observed(&self) {
        self.state
            .subscribe()
            .wait_for(|s| s.held && s.observed)
            .await
            .expect("release probe");
    }

    pub(crate) fn request_id(&self) -> RequestId {
        self.state.borrow().id.clone().expect("request selected")
    }

    pub(crate) fn release(&self) {
        let mut held = None;
        self.state.send_modify(|s| {
            s.released = true;
            if s.held {
                held.clone_from(&s.id);
            }
        });
        if let (Some(id), Some(ownership)) = (held, self.ownership.upgrade()) {
            ownership.release_http(&id);
        }
    }
}

#[cfg(test)]
impl HttpReleaseProbe {
    fn hold(&self, id: &RequestId) -> bool {
        let mut held = false;
        self.state.send_modify(|s| {
            if s.id.as_ref() == Some(id) && !s.released {
                s.held = true;
                held = true;
            }
        });
        held
    }
}

#[cfg(test)]
impl McpHttpRequestOwnership {
    fn note_http_request(&self, id: &RequestId, message: &ClientJsonRpcMessage) {
        let method = serde_json::to_value(message).expect("fixture request")["method"]
            .as_str()
            .expect("request method")
            .to_owned();
        if let Some(entry) = self
            .state
            .lock()
            .expect("ownership lock")
            .requests
            .get_mut(id)
        {
            entry.method = Some(method.clone());
        }
        if let Some(probe) = self.release_probe.lock().expect("probe lock").as_ref() {
            probe.state.send_modify(|s| {
                if probe.method == method && s.id.is_none() {
                    s.id = Some(id.clone());
                }
            });
        }
    }

    pub(crate) fn note_response_observed(&self, id: &RequestId) {
        if let Some(probe) = self.release_probe.lock().expect("probe lock").as_ref() {
            probe.state.send_modify(|s| {
                if s.id.as_ref() == Some(id) {
                    s.observed = true;
                }
            });
        }
    }
}

#[cfg(all(test, feature = "mcp-fixture"))]
impl McpHttpRequestOwnership {
    pub(crate) fn hold_http_release(
        self: &Arc<Self>,
        method: &'static str,
    ) -> Arc<HttpReleaseProbe> {
        let probe = Arc::new(HttpReleaseProbe {
            method,
            ownership: Arc::downgrade(self),
            state: tokio::sync::watch::channel(ReleaseProbeState::default()).0,
        });
        *self.release_probe.lock().expect("probe lock") = Some(Arc::clone(&probe));
        probe
    }

    pub(crate) fn request_states(&self) -> Vec<(RequestId, Option<String>, String, bool)> {
        self.state
            .lock()
            .expect("ownership lock")
            .requests
            .iter()
            .map(|(id, entry)| {
                (
                    id.clone(),
                    entry.method.clone(),
                    format!("{:?}", entry.phase),
                    entry.admitted,
                )
            })
            .collect()
    }
}

/// What terminating one request's local ownership found, and the proof that
/// it is settled.
///
/// The three cases carry genuinely different settlement evidence, so they
/// are not collapsed: `settled()` is the executor's local settlement bound,
/// and it depends on rustX-owned state only — no remote response, no
/// protocol acknowledgement, and no timer participates in it.
pub(crate) enum LocalRequestTermination {
    /// This transport owns no per-request local state at all. Over stdio an
    /// outbound write owns no resource that outlives it, so there is no
    /// local half of the request to terminate or to prove released.
    NoLocalOwnership,
    /// Every local participant of this request was already terminal before
    /// the termination: the outbound seam had decided and no HTTP owner
    /// remained. Nothing was terminated and nothing is pending. **No record
    /// is created**: this request can never dispatch or register again.
    AlreadyReleased,
    /// A local participant existed and was terminated. The latch resolves
    /// once every one of them is terminal — the outbound participant that
    /// has not reached the seam yet, the send future, the POST future, or
    /// the response body it produced.
    ///
    /// This deliberately covers the pre-dispatch case. A request still on
    /// rmcp's peer outbound queue has a participant that *will* run and is
    /// *capable of dispatching*, so cancelling its token is intent, not
    /// evidence; the evidence is that participant reaching the seam and
    /// refusing, or the generation's outbound seam ending first.
    TerminatedPendingRelease(Arc<ReleaseLatch>),
}

impl LocalRequestTermination {
    /// Whether *this call* terminated its own transport-level request.
    ///
    /// A call that did explains the transport-send failure its dispatch then
    /// observes, so that failure is not independent evidence that the
    /// connection generation died. `AlreadyReleased` deliberately does not
    /// qualify: nothing was terminated there, so a transport failure is
    /// still the transport's own fact.
    pub(crate) const fn terminated_local_request(&self) -> bool {
        matches!(self, Self::TerminatedPendingRelease(_))
    }

    /// Whether [`Self::settled`] is a real event rather than an
    /// already-settled fact.
    ///
    /// Only a termination that is waiting for a local participant to reach
    /// its terminal state can settle *later* than the caller, so only that
    /// case may be raced against the best-effort remote cancellation send.
    pub(crate) const fn awaits_release(&self) -> bool {
        matches!(self, Self::TerminatedPendingRelease(_))
    }

    /// Awaits the proof that no rustX-owned local participant of this
    /// request remains, and that none can act again.
    pub(crate) async fn settled(&self) {
        match self {
            Self::NoLocalOwnership | Self::AlreadyReleased => (),
            Self::TerminatedPendingRelease(latch) => latch.released().await,
        }
    }
}

/// One MCP invocation's hold on its request's lifecycle entry.
///
/// Created at the invocation's own admission — the instant after its effect
/// frontier, where the request id first exists — and dropped when the
/// invocation ends, whatever its outcome. That drop is the request-local
/// forget point: it is why normal completion cleans up its own state instead
/// of leaving one entry per historical request behind until the connection
/// generation closes. It is deliberately *not* sufficient on its own: an
/// entry whose outbound participant has not decided yet outlives the
/// admission, because forgetting it is exactly what would let that
/// participant recreate uncancelled authority.
pub(crate) struct McpRequestAdmission {
    ownership: Arc<McpHttpRequestOwnership>,
    id: RequestId,
}

impl McpRequestAdmission {
    /// Waits for this exact request's ownership baton to reach Released.
    /// Admission remains held during the wait, so late participants cannot
    /// recreate authority before the request-local forget point.
    pub(crate) async fn released(&self) {
        let latch = {
            let state = self
                .ownership
                .state
                .lock()
                .expect("MCP HTTP ownership lock poisoned");
            Arc::clone(
                &state
                    .requests
                    .get(&self.id)
                    .expect("admission retains its request")
                    .release,
            )
        };
        latch.released().await;
    }

    /// Terminates the local ownership of this admitted request.
    ///
    /// Synchronous and unconditional: from the moment it returns, this
    /// request cannot reach the network — the outbound seam refuses every
    /// participant of a cancelled entry, and any POST that somehow still
    /// starts finds the token already cancelled.
    pub(crate) fn terminate(&self) -> LocalRequestTermination {
        self.ownership.terminate(&self.id)
    }
}

impl Drop for McpRequestAdmission {
    fn drop(&mut self) {
        self.ownership.release_admission(&self.id);
    }
}

/// The outbound dispatch participant's hold on one request's lifecycle
/// entry.
///
/// Taken in `Transport::send`'s **synchronous prologue**, so the decision is
/// frozen before the returned send future exists — let alone is polled. The
/// future then carries this guard, and the window in which a POST has not
/// started but is still going to is owned rather than guessed.
pub(crate) struct DispatchOwnership {
    /// `None` over a transport with no per-request lifecycle — stdio, where
    /// an outbound write owns no resource that outlives it.
    ownership: Option<Arc<McpHttpRequestOwnership>>,
    id: Option<RequestId>,
    /// This request's own termination token, captured when ownership was
    /// taken. Reading it needs no lock and is what the send future consults
    /// immediately before it would hand the message to the inner transport.
    terminate: CancellationToken,
}

impl DispatchOwnership {
    /// The ownership of a transport that has no per-request lifecycle.
    pub(crate) fn none() -> Self {
        Self {
            ownership: None,
            id: None,
            terminate: CancellationToken::new(),
        }
    }

    /// Whether the tool invocation this dispatch belongs to has already been
    /// terminated.
    ///
    /// Checked once more after the prologue, immediately before the message
    /// could be handed to the inner transport: a termination that landed in
    /// between must still refuse rather than dispatch.
    pub(crate) fn terminated(&self) -> bool {
        self.terminate.is_cancelled()
    }

    /// This request's own termination token, so a test seam can await the
    /// *applied* termination rather than assume one.
    #[cfg(test)]
    pub(crate) const fn termination(&self) -> &CancellationToken {
        &self.terminate
    }

    /// Consumes this ownership as an explicit refusal: the participant
    /// reached the seam, observed the termination, and will never dispatch.
    ///
    /// This is the fact a pre-dispatch settlement waits for, so it releases
    /// the request's latch exactly as a dropped dispatch does — but it is
    /// recorded distinctly, because "refused" and "dispatched, then
    /// released" are different histories.
    pub(crate) fn refuse(mut self) {
        if let (Some(ownership), Some(id)) = (self.ownership.take(), self.id.take()) {
            ownership.end_dispatch(&id, true);
        }
    }
}

impl Drop for DispatchOwnership {
    fn drop(&mut self) {
        if let (Some(ownership), Some(id)) = (&self.ownership, &self.id) {
            ownership.end_dispatch(id, false);
        }
    }
}

/// What the outbound dispatch seam may do with one request.
pub(crate) enum OutboundDispatch {
    /// The request may go to the transport; the guard owns it until the
    /// outbound send future resolves, refuses, or is dropped.
    Owned(DispatchOwnership),
    /// The request must never be handed to the transport at all: it was
    /// terminated before this participant reached the seam, this generation
    /// no longer dispatches anything, or the request id already has a live
    /// owner. The refusal is recorded on the entry, so a settlement waiting
    /// for this participant is released by it.
    Refused,
}

impl McpHttpRequestOwnership {
    /// Admits one dispatched tool-invocation request.
    ///
    /// Called by the MCP executor at the instant after its effect frontier,
    /// which is the first moment the request id exists. The outbound
    /// dispatch seam may reach the same id first — the peer's outbound queue
    /// and the dispatching task run concurrently — so this is a
    /// get-or-create, and either order produces the same single entry.
    pub(crate) fn admit(self: &Arc<Self>, id: &RequestId) -> McpRequestAdmission {
        {
            let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
            // A generation whose outbound seam is over can never dispatch,
            // so an entry created now is born with every participant already
            // terminal rather than waiting for one that cannot arrive.
            let phase = if state.dispatch_closed {
                RequestPhase::Released
            } else {
                RequestPhase::AwaitingDispatch
            };
            let entry = state
                .requests
                .entry(id.clone())
                .or_insert_with(|| RequestLifecycle::new(phase));
            entry.admitted = true;
            entry.awaiting_admission = false;
            Self::settle_entry(&mut state, id);
        }
        McpRequestAdmission {
            ownership: Arc::clone(self),
            id: id.clone(),
        }
    }

    /// Takes dispatch ownership of one outbound tool-invocation request, or
    /// refuses it.
    ///
    /// Called **synchronously inside `Transport::send`**, before the inner
    /// send future is even constructed. That is the linearization point of
    /// the whole lifecycle: from the instant this returns, whether this
    /// request may reach the network is decided, and a termination that
    /// arrives afterwards is answered by the guard rather than by a state
    /// this participant might never read.
    ///
    /// Refusing here is what makes a pre-dispatch settlement honest: the
    /// request never reaches the network, the refusal is recorded on the one
    /// lifecycle entry, and the settlement waiting for this participant is
    /// released by it.
    pub(crate) fn begin_dispatch(self: &Arc<Self>, id: &RequestId) -> OutboundDispatch {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        if state.dispatch_closed {
            // The generation's outbound seam is over. Nothing it produces
            // may create lifecycle authority for a request again, which is
            // the one path by which a forgotten entry could be resurrected.
            return OutboundDispatch::Refused;
        }
        let entry = state.requests.entry(id.clone()).or_insert_with(|| {
            let mut fresh = RequestLifecycle::new(RequestPhase::AwaitingDispatch);
            fresh.awaiting_admission = true;
            fresh
        });
        let refused = if entry.terminate.is_cancelled() {
            // The invocation already terminated. Consuming the participant
            // here is the evidence its settlement is waiting for.
            if matches!(entry.phase, RequestPhase::AwaitingDispatch) {
                entry.phase = RequestPhase::Released;
                #[cfg(test)]
                {
                    entry.dispatch_refused = true;
                }
            }
            true
        } else if matches!(entry.phase, RequestPhase::AwaitingDispatch) {
            entry.phase = RequestPhase::DispatchOwned;
            false
        } else {
            // Fail closed. One request id is dispatched exactly once per
            // connection generation, so a second outbound send for the same
            // id is either a duplicate or a replay; neither may silently
            // overwrite the ownership state the request already using it
            // holds, and neither may release it.
            true
        };
        if refused {
            Self::settle_entry(&mut state, id);
            return OutboundDispatch::Refused;
        }
        let terminate = state
            .requests
            .get(id)
            .expect("the entry this call just owned")
            .terminate
            .clone();
        drop(state);
        OutboundDispatch::Owned(DispatchOwnership {
            ownership: Some(Arc::clone(self)),
            id: Some(id.clone()),
            terminate,
        })
    }

    /// Registers one request's in-flight HTTP activity and returns the guard
    /// that owns it.
    ///
    /// # The baton is a precondition, not a formality
    ///
    /// A tracked `tools/call` POST exists only because the send future this
    /// seam gave dispatch ownership to handed the message to rmcp's worker,
    /// and that future holds its ownership until the worker answers. A
    /// tracked registration therefore **requires `DispatchOwned`**, and
    /// every other phase is refused with a pre-cancelled, untracked guard:
    ///
    /// - `Released` — the request is terminal. Re-entering HTTP ownership
    ///   from there would resurrect a request whose release proof has
    ///   already been published and whose settlement may already have been
    ///   reported;
    /// - `HttpOwned` — a live HTTP ownership already exists and is not
    ///   overwritten;
    /// - `AwaitingDispatch` — no participant has taken the baton, so no POST
    ///   of this request can exist yet.
    ///
    /// A request with no lifecycle entry is registered as untracked. Tool
    /// invocations enter at the dispatch seam; initialization/discovery enter
    /// in `owned_post` so a cancelled handshake can settle its startup POST.
    ///
    /// The guard's token is already cancelled when the request was
    /// terminated after its dispatch was owned, so the POST is
    /// pre-terminated instead of reaching the network.
    fn register(self: &Arc<Self>, id: RequestId) -> RequestOwnershipGuard {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(&id) else {
            // Not a tracked invocation or handshake: do not create a
            // lifecycle entry nothing would forget.
            return RequestOwnershipGuard {
                ownership: None,
                id,
                terminate: CancellationToken::new(),
            };
        };
        if !matches!(entry.phase, RequestPhase::DispatchOwned) {
            // Fail closed: the registration is given a pre-cancelled,
            // untracked guard, so it cannot reach the network and cannot
            // release ownership that is not its own.
            let refused = CancellationToken::new();
            refused.cancel();
            return RequestOwnershipGuard {
                ownership: None,
                id,
                terminate: refused,
            };
        }
        // The baton passes here: the POST future and the response body are
        // the request's real local activity from now on.
        entry.phase = RequestPhase::HttpOwned;
        let terminate = entry.terminate.clone();
        drop(state);
        RequestOwnershipGuard {
            ownership: Some(Arc::clone(self)),
            id,
            terminate,
        }
    }

    /// Terminates the local ownership of one request, reading its explicit
    /// phase rather than inferring one from an absent record.
    fn terminate(&self, id: &RequestId) -> LocalRequestTermination {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(id) else {
            // Only an admitted request can be terminated, and an admission
            // holds its entry for the whole invocation, so this is
            // unreachable from the executor. Reporting "no local ownership"
            // is the fail-safe direction: it claims no termination happened
            // and creates no record that could outlive the request.
            return LocalRequestTermination::NoLocalOwnership;
        };
        entry.terminate.cancel();
        match entry.phase {
            RequestPhase::Released => LocalRequestTermination::AlreadyReleased,
            RequestPhase::AwaitingDispatch
            | RequestPhase::DispatchOwned
            | RequestPhase::HttpOwned => {
                LocalRequestTermination::TerminatedPendingRelease(Arc::clone(&entry.release))
            }
        }
    }

    /// Terminates every request this generation still owns locally.
    ///
    /// Connection close calls this before it awaits rmcp's service shutdown,
    /// so drain owns the per-request control primitives introduced here
    /// rather than inheriting them. It decides nothing: an outbound
    /// participant that has not reached the seam yet is still capable of
    /// dispatching at this instant, and only [`Self::no_further_dispatch`]
    /// may claim otherwise.
    pub(crate) fn terminate_all(&self) {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        for entry in state.requests.values_mut() {
            entry.terminate.cancel();
        }
    }

    /// A failed/cancelled handshake has dropped its outbound transport. Await
    /// any POST still owned by the worker before its connect owner can settle.
    pub(crate) async fn settle_failed_handshake(&self) {
        self.terminate_all();
        let releases: Vec<_> = self
            .state
            .lock()
            .expect("MCP HTTP ownership lock poisoned")
            .requests
            .values()
            .map(|entry| Arc::clone(&entry.release))
            .collect();
        for release in releases {
            release.released().await;
        }
    }

    /// Declares that this generation's outbound seam is over: no further
    /// `Transport::send` can be called for a peer request.
    ///
    /// rmcp calls `Transport::close` from its service loop **after** that
    /// loop has broken out of its event select, and dropping the transport
    /// is the backstop for every path that never reaches close, so this is
    /// the exact instant an `AwaitingDispatch` participant becomes provably
    /// unable to arrive. Publishing that fact is what keeps a pre-dispatch
    /// settlement bounded when the connection dies underneath it, and it is
    /// the only place allowed to reach `Released` without a participant's
    /// own decision.
    pub(crate) fn no_further_dispatch(&self) {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        state.dispatch_closed = true;
        for entry in state.requests.values_mut() {
            entry.terminate.cancel();
            if matches!(entry.phase, RequestPhase::AwaitingDispatch) {
                entry.phase = RequestPhase::Released;
                entry.release.release();
            }
            // No dispatch of this generation can arrive, so an entry kept
            // open only to bind an admission that never came has nothing
            // left to protect.
            entry.awaiting_admission = false;
        }
        state.requests.retain(|_, entry| !entry.forgettable());
    }

    /// Releases one request's HTTP ownership, but only if the entry is still
    /// the one this guard registered.
    fn release_http(&self, id: &RequestId) {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(id) else {
            return;
        };
        if matches!(entry.phase, RequestPhase::HttpOwned) {
            entry.phase = RequestPhase::Released;
        }
        Self::settle_entry(&mut state, id);
    }

    /// Ends one request's outbound dispatch participation.
    ///
    /// `refused` records *why*: the participant observed the termination and
    /// never handed the message on, rather than having dispatched it and
    /// then released. Either way the participant is terminal, which is what
    /// the release proof is about.
    ///
    /// A no-op once the POST has taken the baton: from that point the HTTP
    /// guard is what owns the request, and the outbound send resolving says
    /// nothing about it.
    fn end_dispatch(&self, id: &RequestId, refused: bool) {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(id) else {
            return;
        };
        if matches!(entry.phase, RequestPhase::DispatchOwned) {
            entry.phase = RequestPhase::Released;
            #[cfg(test)]
            {
                entry.dispatch_refused = refused;
            }
        }
        let _ = refused;
        Self::settle_entry(&mut state, id);
    }

    /// Releases one invocation's admission, which is the request-local
    /// forget point.
    fn release_admission(&self, id: &RequestId) {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(id) else {
            return;
        };
        entry.admitted = false;
        Self::settle_entry(&mut state, id);
    }

    /// Fires the release proof once every local participant is terminal, and
    /// forgets the entry once nothing holds it at all.
    ///
    /// The latch is released *after* the caller has already dropped the
    /// object that owned the request — the POST future, the response body,
    /// or the outbound send future — so awaiting it is ownership evidence
    /// rather than a restatement of "we stopped waiting".
    fn settle_entry(state: &mut OwnershipState, id: &RequestId) {
        let Some(entry) = state.requests.get_mut(id) else {
            return;
        };
        if matches!(entry.phase, RequestPhase::Released) {
            entry.release.release();
        }
        if entry.forgettable() {
            state.requests.remove(id);
        }
    }

    /// How many request lifecycle entries this generation currently holds.
    ///
    /// The memory bound of this layer, exposed so a regression can assert it
    /// directly instead of inferring it.
    #[cfg(test)]
    pub(crate) fn outstanding_requests(&self) -> usize {
        self.state
            .lock()
            .expect("MCP HTTP ownership lock poisoned")
            .requests
            .len()
    }

    /// The explicit lifecycle phase of one request, when it is still known.
    #[cfg(test)]
    fn phase_of(&self, id: &RequestId) -> Option<RequestPhase> {
        self.state
            .lock()
            .expect("MCP HTTP ownership lock poisoned")
            .requests
            .get(id)
            .map(|entry| entry.phase)
    }

    /// Whether one request's outbound participant reached the seam and
    /// refused, when the entry is still known.
    #[cfg(test)]
    fn dispatch_refused(&self, id: &RequestId) -> Option<bool> {
        self.state
            .lock()
            .expect("MCP HTTP ownership lock poisoned")
            .requests
            .get(id)
            .map(|entry| entry.dispatch_refused)
    }
}

/// The ownership of one request's local HTTP activity.
///
/// Dropping it is what releases the request's HTTP ownership, so it is held
/// by whichever local object is still alive: the POST future, and then the
/// response body stream it produced.
///
/// `ownership` is `None` for a request this generation tracks no lifecycle
/// for — anything that is not a tool invocation, and a duplicate
/// registration that was refused — so such a guard releases nothing and can
/// never disturb another request's state.
struct RequestOwnershipGuard {
    ownership: Option<Arc<McpHttpRequestOwnership>>,
    id: RequestId,
    terminate: CancellationToken,
}

impl Drop for RequestOwnershipGuard {
    fn drop(&mut self) {
        if let Some(ownership) = &self.ownership {
            #[cfg(test)]
            if ownership
                .release_probe
                .lock()
                .expect("probe lock")
                .as_ref()
                .is_some_and(|probe| probe.hold(&self.id))
            {
                return;
            }
            ownership.release_http(&self.id);
        }
    }
}

/// One request-scoped Streamable HTTP response body owned by rustX.
///
/// The ordering inside `poll_next` is the whole point: on termination the
/// inner byte stream is dropped **first**, and the ownership guard is
/// released only afterwards. The release latch is therefore a proof that
/// the HTTP response body of this request is gone, not merely that this
/// stream stopped being polled.
/// Field order is load-bearing: Rust drops fields in declaration order, so
/// dropping the whole stream also drops the response body before it releases
/// the guard.
struct OwnedResponseStream<S> {
    inner: Option<S>,
    terminated: Pin<Box<WaitForCancellationFutureOwned>>,
    guard: Option<RequestOwnershipGuard>,
}

impl<S: Stream + Unpin> Stream for OwnedResponseStream<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(None);
        };
        if this.terminated.as_mut().poll(context).is_ready() {
            // Drop order is the ownership proof.
            this.inner = None;
            this.guard = None;
            return Poll::Ready(None);
        }
        match Pin::new(inner).poll_next(context) {
            Poll::Ready(None) => {
                this.inner = None;
                this.guard = None;
                Poll::Ready(None)
            }
            other => other,
        }
    }
}

/// The HTTP client rmcp's Streamable HTTP transport posts through.
///
/// Each request-carrying POST owns local cancellation. A shared slot covers
/// receipt and decoding, ending when JSON decoding completes or the SDK hands
/// off an SSE stream. POST response streams and GET subscriptions/resumes
/// use separate body slots, so an idle subscription cannot occupy a POST
/// response slot. Control POSTs keep their own path.
#[derive(Clone)]
pub(crate) struct McpHttpClient {
    inner: reqwest::Client,
    anonymous_inner: Option<reqwest::Client>,
    redirected_session: Arc<OnceLock<RedirectedSession>>,
    ownership: Arc<McpHttpRequestOwnership>,
    ordinary_posts: Arc<Semaphore>,
    sse_posts: Arc<Semaphore>,
    sse_gets: Arc<Semaphore>,
}

struct RedirectedSession {
    id: String,
    endpoint: Arc<str>,
    client: reqwest::Client,
}

type SetupRedirect = Arc<Mutex<Option<url::Url>>>;

/// Resolve every hostname to a set of addresses that are safe to dial. The
/// HTTP connector receives only these concrete addresses, so a later fallback
/// cannot connect to a forbidden member of a mixed DNS answer.
struct WorkspaceResolver;

impl reqwest::dns::Resolve for WorkspaceResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let hostname = name.as_str().to_owned();
        Box::pin(async move {
            #[cfg(test)]
            if let Some(address) = workspace_fixture_registry()
                .lock()
                .expect("fixture registry")
                .get(&hostname.trim_end_matches('.').to_ascii_lowercase())
                .copied()
            {
                return Ok(Box::new(std::iter::once(address)) as reqwest::dns::Addrs);
            }
            if is_localhost_name(&hostname) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Workspace MCP destination is local",
                )
                .into());
            }
            let addresses =
                permitted_addresses(tokio::net::lookup_host((hostname.as_str(), 0)).await?);
            if addresses.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Workspace MCP has no permitted destination",
                )
                .into());
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn permitted_addresses(
    addresses: impl Iterator<Item = std::net::SocketAddr>,
) -> Vec<std::net::SocketAddr> {
    addresses
        .filter(|address| workspace_address_allowed(address.ip()))
        .collect()
}

fn is_localhost_name(name: &str) -> bool {
    let name = name.trim_end_matches('.');
    name.eq_ignore_ascii_case("localhost") || name.to_ascii_lowercase().ends_with(".localhost")
}

fn workspace_address_allowed(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(ip) => {
            ip.octets()[0] != 0
                && !ip.is_unspecified()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && ip != std::net::Ipv4Addr::new(100, 100, 100, 200)
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return workspace_address_allowed(IpAddr::V4(v4));
            }
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_unicast_link_local()
                && ip != std::net::Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
        }
    }
}

fn workspace_endpoint_allowed(endpoint: &str) -> bool {
    let Ok(url) = url::Url::parse(endpoint) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(name)) => !is_localhost_name(name),
        Some(url::Host::Ipv4(ip)) => workspace_address_allowed(ip.into()),
        Some(url::Host::Ipv6(ip)) => workspace_address_allowed(ip.into()),
        None => false,
    }
}

fn workspace_redirect_allowed(origin: &url::Origin, target: &url::Url, anonymous: bool) -> bool {
    (anonymous || target.origin() == *origin) && workspace_endpoint_allowed(target.as_str())
}

impl McpHttpClient {
    /// Builds the client of one Streamable HTTP connection generation,
    /// together with the ownership registry its settlements terminate
    /// through.
    ///
    /// Retain one idle connection within this generation so negotiation and
    /// discovery do not each pay another TCP/TLS handshake. The pool belongs
    /// to this client, never to another Conversation or credential binding.
    /// Request cancellation still drops the exact tracked POST or SSE body;
    /// reqwest does not return an unfinished response to its idle pool.
    /// Host-authored sources do not follow redirects. Workspace requests
    /// with credentials stay within their origin; anonymous requests can
    /// follow a bounded, address-checked cross-origin chain.
    /// # Errors
    ///
    /// Returns an error when the HTTP client cannot be built. This is a
    /// connect-path failure, not a panic: `connect` is reached by ordinary
    /// reconnection, and a bounded reconnect attempt that cannot build a
    /// client must fail that one dispatch rather than take the runtime down.
    pub(crate) fn new() -> Result<(Self, Arc<McpHttpRequestOwnership>), crate::tools::mcp::McpError>
    {
        Self::build(None)
    }

    pub(crate) fn for_workspace(
        endpoint: &str,
        allow_anonymous_redirect: bool,
    ) -> Result<(Self, Arc<McpHttpRequestOwnership>), crate::tools::mcp::McpError> {
        if !workspace_endpoint_allowed(endpoint) {
            return Err(crate::tools::mcp::McpError::Configuration(
                "Workspace MCP destination is not permitted".into(),
            ));
        }
        Self::build_with_anonymous(Some(endpoint), allow_anonymous_redirect, true)
    }

    pub(crate) fn for_workspace_plugin(
        endpoint: &str,
    ) -> Result<(Self, Arc<McpHttpRequestOwnership>), crate::tools::mcp::McpError> {
        if !workspace_endpoint_allowed(endpoint) {
            return Err(crate::tools::mcp::McpError::Discovery(
                "Server connection to the Workspace plugin's MCP destination is denied by Workspace network policy".into(),
            ));
        }
        Self::build_with_anonymous(Some(endpoint), false, false)
    }

    fn build(
        workspace_endpoint: Option<&str>,
    ) -> Result<(Self, Arc<McpHttpRequestOwnership>), crate::tools::mcp::McpError> {
        Self::build_with_anonymous(workspace_endpoint, false, true)
    }

    fn build_with_anonymous(
        workspace_endpoint: Option<&str>,
        allow_anonymous_redirect: bool,
        allow_workspace_redirect: bool,
    ) -> Result<(Self, Arc<McpHttpRequestOwnership>), crate::tools::mcp::McpError> {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let inner =
            Self::build_http_client(workspace_endpoint, false, None, allow_workspace_redirect)?;
        let anonymous_inner = if allow_anonymous_redirect {
            Some(Self::build_http_client(
                workspace_endpoint,
                true,
                None,
                allow_workspace_redirect,
            )?)
        } else {
            None
        };
        Ok((
            Self {
                inner,
                anonymous_inner,
                redirected_session: Arc::default(),
                ownership: Arc::clone(&ownership),
                ordinary_posts: ORDINARY_POST_SLOTS
                    .get_or_init(|| Arc::new(Semaphore::new(MAX_ORDINARY_POSTS)))
                    .clone(),
                sse_posts: SSE_POST_SLOTS
                    .get_or_init(|| Arc::new(Semaphore::new(MAX_SSE_POST_BODIES)))
                    .clone(),
                sse_gets: SSE_GET_SLOTS
                    .get_or_init(|| Arc::new(Semaphore::new(MAX_SSE_GET_BODIES)))
                    .clone(),
            },
            ownership,
        ))
    }

    fn build_http_client(
        workspace_endpoint: Option<&str>,
        anonymous: bool,
        setup_redirect: Option<SetupRedirect>,
        allow_workspace_redirect: bool,
    ) -> Result<reqwest::Client, crate::tools::mcp::McpError> {
        let mut builder = reqwest::Client::builder()
            .pool_max_idle_per_host(1)
            .redirect(reqwest::redirect::Policy::none());
        if workspace_endpoint.is_some() {
            builder = builder.no_proxy().dns_resolver(Arc::new(WorkspaceResolver));
        }
        if let Some(endpoint) = workspace_endpoint.filter(|_| allow_workspace_redirect) {
            let origin = url::Url::parse(endpoint)
                .expect("validated Workspace endpoint")
                .origin();
            builder = builder.redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() > 10 {
                    attempt.error("Workspace MCP exceeded the redirect limit")
                } else if !workspace_redirect_allowed(&origin, attempt.url(), anonymous) {
                    attempt.error("Workspace MCP redirect destination is not permitted")
                } else {
                    if let Some(redirect) = &setup_redirect {
                        let mut issuer = redirect.lock().expect("MCP setup redirect");
                        // A gateway that redirects only within its own
                        // origin can keep serving the configured path.
                        // After crossing origins, remember the final hop
                        // even if the chain returns to the first origin.
                        if issuer.is_some() || attempt.url().origin() != origin {
                            *issuer = Some(attempt.url().clone());
                        }
                    }
                    attempt.follow()
                }
            }));
        }
        builder.build().map_err(|error| {
            crate::tools::mcp::McpError::Configuration(format!(
                "the MCP HTTP client could not be built: {error}"
            ))
        })
    }

    fn route(&self, session: bool, auth: bool, headers: &CustomHeaders) -> &reqwest::Client {
        // The anonymous client is only built for a source with no configured
        // headers. The SDK adds these routing fields after that decision.
        if !session && !auth && Self::protocol_only(headers) {
            self.anonymous_inner.as_ref().unwrap_or(&self.inner)
        } else {
            &self.inner
        }
    }

    fn protocol_only(headers: &CustomHeaders) -> bool {
        headers.iter().all(|(name, value)| {
            !value.is_sensitive()
                && (matches!(
                    name.as_str(),
                    "mcp-protocol-version" | "mcp-method" | "mcp-name"
                ) || name.as_str().starts_with("mcp-param-"))
        })
    }

    fn destination(
        &self,
        uri: Arc<str>,
        session_id: Option<&str>,
        continuation: bool,
        auth: bool,
        headers: &CustomHeaders,
    ) -> Result<(&reqwest::Client, Arc<str>), StreamableHttpError<reqwest::Error>> {
        if let (Some(id), Some(bound)) = (session_id, self.redirected_session.get()) {
            if id != bound.id || auth || !Self::protocol_only(headers) {
                return Err(StreamableHttpError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Workspace MCP request cannot use the redirected session",
                )));
            }
            return Ok((&bound.client, bound.endpoint.clone()));
        }
        Ok((
            self.route(session_id.is_some() || continuation, auth, headers),
            uri,
        ))
    }

    async fn initialize_workspace_session(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        headers: CustomHeaders,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>> {
        if self.redirected_session.get().is_some() {
            return Err(StreamableHttpError::Io(std::io::Error::other(
                "Workspace MCP session is already bound to its redirect destination",
            )));
        }
        // This client is used only for this POST. If it crossed origins,
        // the final accepted hop identifies the issuer of the session ID.
        let redirect = Arc::new(Mutex::new(None));
        let client = Self::build_http_client(Some(&uri), true, Some(redirect.clone()), true)
            .map_err(setup_client_error)?;
        let response = client
            .post_message_with_response_limits(uri, message, None, None, headers, limits)
            .await?;
        let session = match &response {
            StreamableHttpPostResponse::Json(_, session)
            | StreamableHttpPostResponse::Sse(_, session) => session.as_ref(),
            _ => None,
        };
        let target = redirect.lock().expect("MCP setup redirect").take();
        if let (Some(id), Some(target)) = (session, target) {
            let endpoint: Arc<str> = Arc::from(target.as_str());
            let client = Self::build_http_client(Some(&endpoint), false, None, true)
                .map_err(setup_client_error)?;
            self.redirected_session
                .set(RedirectedSession {
                    id: id.clone(),
                    endpoint,
                    client,
                })
                .map_err(|_| {
                    StreamableHttpError::Io(std::io::Error::other(
                        "Workspace MCP redirect issued a second session for this connection",
                    ))
                })?;
        }
        Ok(response)
    }
}

fn setup_client_error(error: crate::tools::mcp::McpError) -> StreamableHttpError<reqwest::Error> {
    StreamableHttpError::Io(std::io::Error::other(error))
}

/// The JSON-RPC request id one outbound message correlates to, when it has
/// one.
fn request_id(message: &ClientJsonRpcMessage) -> Option<RequestId> {
    match message {
        ClientJsonRpcMessage::Request(request) => Some(request.id.clone()),
        _ => None,
    }
}

/// The transport error one locally terminated request reports.
///
/// It is deliberately an ordinary transport-send failure: rmcp resolves the
/// request's local responder from it, so the dispatching call observes its
/// own termination through the same path any other send failure takes. The
/// MCP executor knows it terminated the request and therefore does not read
/// this as evidence about the connection generation's health.
fn locally_terminated() -> StreamableHttpError<reqwest::Error> {
    StreamableHttpError::Io(std::io::Error::other(
        "the MCP HTTP request was terminated by rustX because its tool call was cancelled",
    ))
}

fn without_request_url(
    error: StreamableHttpError<reqwest::Error>,
) -> StreamableHttpError<reqwest::Error> {
    match error {
        StreamableHttpError::Client(error) => StreamableHttpError::Client(error.without_url()),
        other => other,
    }
}

impl McpHttpClient {
    fn bound_post_stream(
        &self,
        response: StreamableHttpPostResponse,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>> {
        match response {
            StreamableHttpPostResponse::Sse(stream, session) => Ok(
                StreamableHttpPostResponse::Sse(bound_sse(stream, &self.sse_posts)?, session),
            ),
            other => Ok(other),
        }
    }

    /// Runs one outbound POST under rustX's local request ownership.
    ///
    /// Requests without a JSON-RPC id (notifications and responses) own no
    /// correlated local state a settlement could ever need to terminate, so
    /// they pass straight through.
    async fn owned_post(
        &self,
        message: &ClientJsonRpcMessage,
        post: impl Future<
            Output = Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>>,
        >,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>> {
        let Some(id) = request_id(message) else {
            return self.bound_post_stream(post.await.map_err(without_request_url)?);
        };
        // Initialization has no tool-invocation admission. Own its HTTP
        // request here so cancelling a handshake can terminate rmcp's startup
        // POST even while its worker is awaiting response headers/body.
        let handshake = matches!(message, ClientJsonRpcMessage::Request(request)
            if matches!(&request.request, ClientRequest::InitializeRequest(_) | ClientRequest::DiscoverRequest(_)));
        let _handshake_admission = handshake.then(|| self.ownership.admit(&id));
        let _handshake_dispatch = if handshake {
            match self.ownership.begin_dispatch(&id) {
                OutboundDispatch::Owned(dispatch) => Some(dispatch),
                OutboundDispatch::Refused => return Err(locally_terminated()),
            }
        } else {
            None
        };
        #[cfg(test)]
        self.ownership.note_http_request(&id, message);
        let guard = self.ownership.register(id);
        let terminate = guard.terminate.clone();
        let receive = async {
            let _slot = self
                .ordinary_posts
                .acquire()
                .await
                .expect("ordinary MCP HTTP budget remains open");
            post.await.map_err(without_request_url)
        };
        let response = tokio::select! {
            biased;
            // Termination drops the queued or active receive before releasing
            // the request guard. The decoder and its slot end together.
            () = terminate.cancelled() => Err(locally_terminated()),
            response = receive => response,
        };
        // An SSE response keeps the HTTP response body open past this
        // function, so ownership travels into the stream rather than ending
        // here. Every other outcome leaves no local HTTP activity, and
        // dropping the guard at the end of this scope releases the latch.
        match self.bound_post_stream(response?)? {
            StreamableHttpPostResponse::Sse(stream, session) => {
                Ok(StreamableHttpPostResponse::Sse(
                    OwnedResponseStream {
                        inner: Some(stream),
                        terminated: Box::pin(terminate.cancelled_owned()),
                        guard: Some(guard),
                    }
                    .boxed(),
                    session,
                ))
            }
            other => Ok(other),
        }
    }
}

fn bound_sse(
    stream: SseStream,
    slots: &Arc<Semaphore>,
) -> Result<SseStream, StreamableHttpError<reqwest::Error>> {
    let permit = slots.clone().try_acquire_owned().map_err(|_| {
        StreamableHttpError::Io(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "MCP HTTP SSE receive capacity is exhausted",
        ))
    })?;
    Ok(
        futures_util::stream::unfold((stream, permit), |(mut stream, permit)| async move {
            stream.next().await.map(|event| (event, (stream, permit)))
        })
        .fuse()
        .boxed(),
    )
}

impl StreamableHttpClient for McpHttpClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: CustomHeaders,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            StreamableHttpResponseLimits::default(),
        )
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: CustomHeaders,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let mut limits = StreamableHttpResponseLimits::default();
        limits.max_sse_event_size = max_sse_event_size;
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            limits,
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: CustomHeaders,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let outbound = message.clone();
        let post = async move {
            if self.anonymous_inner.is_some()
                && session_id.is_none()
                && auth_header.is_none()
                && Self::protocol_only(&custom_headers)
                && matches!(&outbound, ClientJsonRpcMessage::Request(request)
                    if matches!(&request.request, ClientRequest::InitializeRequest(_)))
            {
                return self
                    .initialize_workspace_session(uri, outbound, custom_headers, limits)
                    .await;
            }
            let (client, uri) = self.destination(
                uri,
                session_id.as_deref(),
                false,
                auth_header.is_some(),
                &custom_headers,
            )?;
            client
                .post_message_with_response_limits(
                    uri,
                    outbound,
                    session_id,
                    auth_header,
                    custom_headers,
                    limits,
                )
                .await
        };
        self.owned_post(&message, post).await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: CustomHeaders,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        let (client, uri) = self.destination(
            uri,
            Some(&session_id),
            false,
            auth_header.is_some(),
            &custom_headers,
        )?;
        // rmcp has already stopped its POSTs/streams before this callback.
        // A slow remote DELETE must not hold the old Conversation's local
        // shutdown open for the SDK's full five-second cleanup allowance.
        match tokio::time::timeout(
            REMOTE_SESSION_CLEANUP_TIMEOUT,
            client.delete_session(uri, session_id, auth_header, custom_headers),
        )
        .await
        {
            Ok(result) => result.map_err(without_request_url),
            Err(_) => Err(StreamableHttpError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "MCP remote session cleanup exceeded one second",
            ))),
        }
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: CustomHeaders,
    ) -> Result<SseStream, StreamableHttpError<Self::Error>> {
        let (client, uri) = self.destination(
            uri,
            session_id.as_deref(),
            last_event_id.is_some(),
            auth_header.is_some(),
            &custom_headers,
        )?;
        let stream = client
            .get_stream(uri, session_id, last_event_id, auth_header, custom_headers)
            .await
            .map_err(without_request_url)?;
        bound_sse(stream, &self.sse_gets)
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: CustomHeaders,
        max_sse_event_size: usize,
    ) -> Result<SseStream, StreamableHttpError<Self::Error>> {
        let (client, uri) = self.destination(
            uri,
            session_id.as_deref(),
            last_event_id.is_some(),
            auth_header.is_some(),
            &custom_headers,
        )?;
        let stream = client
            .get_stream_with_max_sse_event_size(
                uri,
                session_id,
                last_event_id,
                auth_header,
                custom_headers,
                max_sse_event_size,
            )
            .await
            .map_err(without_request_url)?;
        // The SDK checks the status and media type before it returns a lazy
        // event parser. A 405 probe never consumes a body slot.
        bound_sse(stream, &self.sse_gets)
    }
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../../tests/support/workspace_http.rs"]
pub(crate) mod workspace_http;

#[cfg(test)]
fn workspace_fixture_registry()
-> &'static std::sync::Mutex<std::collections::BTreeMap<String, std::net::SocketAddr>> {
    static REGISTRY: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<String, std::net::SocketAddr>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

#[cfg(test)]
pub(crate) struct WorkspaceFixtureGuard {
    host: String,
    address: std::net::SocketAddr,
}

#[cfg(test)]
impl WorkspaceFixtureGuard {
    pub(crate) async fn bind() -> (tokio::net::TcpListener, Self) {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind controlled Workspace HTTP fixture listener");
        let address = listener.local_addr().expect("fixture listener address");
        let host = format!(
            "workspace-fixture-{}.test",
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        workspace_fixture_registry()
            .lock()
            .expect("fixture registry")
            .insert(host.clone(), address);
        (listener, Self { host, address })
    }

    pub(crate) fn authority(&self) -> String {
        format!("{}:{}", self.host, self.address.port())
    }

    pub(crate) fn origin(&self) -> String {
        format!("http://{}", self.authority())
    }

    #[allow(dead_code)]
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin(), path)
    }
}

#[cfg(test)]
impl Drop for WorkspaceFixtureGuard {
    fn drop(&mut self) {
        workspace_fixture_registry()
            .lock()
            .expect("fixture registry")
            .remove(&self.host);
    }
}

/// Deterministic regressions for the request lifecycle contract
/// (Issue #205).
///
/// These pin the state machine itself, with no transport, no server, and no
/// timer: every transition is driven explicitly, so "the outbound
/// participant has not arrived yet", "the POST has not registered yet" and
/// "the POST already finished" are three different proven states rather than
/// three readings of the same missing record.
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rmcp::model::RequestId;

    use super::{LocalRequestTermination, McpHttpRequestOwnership, OutboundDispatch, RequestPhase};

    #[test]
    fn workspace_addresses_cover_mapped_and_link_local_without_banning_private_networks() {
        for blocked in [
            "127.0.0.1",
            "127.2.3.4",
            "0.0.0.0",
            "0.1.2.3",
            "169.254.169.254",
            "100.100.100.200",
            "::",
            "::1",
            "fe80::1",
            "fd00:ec2::254",
            "::ffff:100.100.100.200",
            "::ffff:127.2.3.4",
            "::ffff:0.1.2.3",
            "::ffff:169.254.3.4",
        ] {
            assert!(
                !super::workspace_address_allowed(blocked.parse().unwrap()),
                "{blocked}"
            );
        }
        for allowed in [
            "10.0.0.2",
            "172.17.0.2",
            "192.168.0.2",
            "100.64.0.1",
            "100.100.100.201",
            "fd00:ec2::255",
            "8.8.8.8",
            "::ffff:8.8.8.8",
        ] {
            assert!(
                super::workspace_address_allowed(allowed.parse().unwrap()),
                "{allowed}"
            );
        }
        for blocked in [
            "http://localhost/mcp",
            "http://127.0.0.1/mcp",
            "http://0.0.0.0/mcp",
            "http://0.1.2.3/mcp",
            "http://[::1]/mcp",
            "http://[::]/mcp",
            "http://[::ffff:127.0.0.1]/mcp",
            "http://169.254.169.254/mcp",
        ] {
            assert!(!super::workspace_endpoint_allowed(blocked), "{blocked}");
        }
    }

    #[test]
    fn workspace_dns_and_redirects_check_each_selected_destination() {
        let addresses = ["8.8.8.8:80", "127.0.0.1:80", "[::1]:80", "10.0.0.1:80"]
            .into_iter()
            .map(|value| value.parse().unwrap());
        let allowed = super::permitted_addresses(addresses);
        assert_eq!(
            allowed,
            [
                "8.8.8.8:80".parse::<std::net::SocketAddr>().unwrap(),
                "10.0.0.1:80".parse::<std::net::SocketAddr>().unwrap()
            ]
        );
        let origin = url::Url::parse("https://public.example/mcp")
            .unwrap()
            .origin();
        let target = |url| url::Url::parse(url).unwrap();
        assert!(super::workspace_redirect_allowed(
            &origin,
            &target("https://public.example/next"),
            false
        ));
        assert!(!super::workspace_redirect_allowed(
            &origin,
            &target("https://other.example/next"),
            false
        ));
        assert!(super::workspace_redirect_allowed(
            &origin,
            &target("https://other.example/next"),
            true
        ));
        assert!(!super::workspace_redirect_allowed(
            &origin,
            &target("http://127.0.0.1/next"),
            true
        ));
    }

    #[tokio::test]
    async fn workspace_localhost_is_refused_before_any_connection() {
        use reqwest::dns::Resolve;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        assert!(super::McpHttpClient::for_workspace(&endpoint, true).is_err());
        assert!(
            super::WorkspaceResolver
                .resolve("localhost".parse().unwrap())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn workspace_redirect_rechecks_a_real_local_destination() {
        let forbidden = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/forbidden", forbidden.local_addr().unwrap());
        let (listener, guard) = super::WorkspaceFixtureGuard::bind().await;
        let origin = guard.origin();
        let app = axum::Router::new()
            .route(
                "/bad",
                axum::routing::get(move || async move {
                    (http::StatusCode::FOUND, [(http::header::LOCATION, target)])
                }),
            )
            .route(
                "/same",
                axum::routing::get(|| async {
                    (http::StatusCode::FOUND, [(http::header::LOCATION, "/ok")])
                }),
            )
            .route("/ok", axum::routing::get(|| async { http::StatusCode::OK }));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (client, _) = super::McpHttpClient::for_workspace(&origin, true).unwrap();
        let anonymous = client.anonymous_inner.as_ref().unwrap();
        assert_eq!(
            anonymous
                .get(format!("{origin}/same"))
                .send()
                .await
                .unwrap()
                .status(),
            http::StatusCode::OK
        );
        assert!(anonymous.get(format!("{origin}/bad")).send().await.is_err());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), forbidden.accept())
                .await
                .is_err()
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn mixed_dns_fallback_never_reaches_the_forbidden_socket() {
        use reqwest::dns::{Addrs, Name, Resolve, Resolving};
        struct FixtureResolver(Vec<std::net::SocketAddr>);
        impl Resolve for FixtureResolver {
            fn resolve(&self, _: Name) -> Resolving {
                let addresses = super::permitted_addresses(self.0.iter().copied());
                Box::pin(async move { Ok(Box::new(addresses.into_iter()) as Addrs) })
            }
        }
        let forbidden = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = forbidden.local_addr().unwrap().port();
        let ip = if let Some(private) = super::workspace_http::select_private_ipv4() {
            // Prove the permitted local address has no listener at this port;
            // the connector therefore exercises its fallback list.
            drop(
                tokio::net::TcpListener::bind((private, port))
                    .await
                    .unwrap(),
            );
            std::net::IpAddr::V4(private)
        } else {
            // Loopback-only namespaces without an external route reject TEST-NET-1
            // immediately while keeping the candidate address permitted by policy.
            std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1))
        };
        let allowed = std::net::SocketAddr::from((ip, port));
        let denied = forbidden.local_addr().unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(FixtureResolver(vec![allowed, denied])))
            .connect_timeout(std::time::Duration::from_millis(250))
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        assert!(
            client
                .get(format!("http://fixture.invalid:{port}/mcp"))
                .send()
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), forbidden.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn anonymous_redirect_client_accepts_protocol_headers_and_keeps_session_and_auth_local() {
        let (client, _) =
            super::McpHttpClient::for_workspace("https://public.example/mcp", true).unwrap();
        let empty = super::CustomHeaders::new();
        assert!(std::ptr::eq(
            client.route(false, false, &empty),
            client.anonymous_inner.as_ref().unwrap()
        ));
        let protocol = super::CustomHeaders::from([
            (
                http::HeaderName::from_static("mcp-protocol-version"),
                http::HeaderValue::from_static("2026-07-28"),
            ),
            (
                http::HeaderName::from_static("mcp-method"),
                http::HeaderValue::from_static("tools/list"),
            ),
        ]);
        assert!(std::ptr::eq(
            client.route(false, false, &protocol),
            client.anonymous_inner.as_ref().unwrap()
        ));
        assert!(std::ptr::eq(
            client.route(true, false, &protocol),
            std::ptr::from_ref(&client.inner)
        ));
        assert!(std::ptr::eq(
            client.route(false, true, &protocol),
            std::ptr::from_ref(&client.inner)
        ));
        let mut headers = protocol;
        headers.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_static("x"),
        );
        assert!(std::ptr::eq(
            client.route(false, false, &headers),
            std::ptr::from_ref(&client.inner)
        ));
    }

    async fn redirect_fixture(
        location: String,
    ) -> (super::WorkspaceFixtureGuard, tokio::task::JoinHandle<()>) {
        let (listener, guard) = super::WorkspaceFixtureGuard::bind().await;
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::any(move |headers: http::HeaderMap| async move {
                assert!(!headers.contains_key("mcp-session-id"));
                (
                    http::StatusCode::TEMPORARY_REDIRECT,
                    [(http::header::LOCATION, location)],
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (guard, server)
    }

    #[tokio::test]
    async fn protocol_only_workspace_request_follows_a_permitted_cross_origin_redirect() {
        let (landing, landing_guard) = super::WorkspaceFixtureGuard::bind().await;
        let location = landing_guard.url("/mcp");
        let landing_app = axum::Router::new().route(
            "/mcp",
            axum::routing::get(|headers: http::HeaderMap| async move {
                assert_eq!(headers["mcp-protocol-version"], "2026-07-28");
                assert!(!headers.contains_key(http::header::AUTHORIZATION));
                http::StatusCode::OK
            }),
        );
        let landing_server =
            tokio::spawn(async move { axum::serve(landing, landing_app).await.unwrap() });
        let (entry_guard, entry_server) = redirect_fixture(location).await;
        let endpoint = entry_guard.url("/mcp");
        let (client, _) = super::McpHttpClient::for_workspace(&endpoint, true).unwrap();
        let header = http::HeaderName::from_static("mcp-protocol-version");
        let value = http::HeaderValue::from_static("2026-07-28");
        let protocol = super::CustomHeaders::from([(header.clone(), value.clone())]);
        assert_eq!(
            client
                .route(false, false, &protocol)
                .get(&endpoint)
                .header(header.clone(), value.clone())
                .send()
                .await
                .unwrap()
                .status(),
            http::StatusCode::OK
        );
        assert!(
            client
                .route(false, true, &protocol)
                .get(endpoint)
                .header(header, value)
                .bearer_auth("fixture")
                .send()
                .await
                .is_err()
        );
        entry_server.abort();
        landing_server.abort();
    }

    #[cfg(feature = "mcp-fixture")]
    async fn connect_redirected_workspace(
        endpoint: String,
        workspace: &std::path::Path,
    ) -> Arc<crate::tools::mcp::McpServerRuntime> {
        use crate::runtime::identity::McpServerId;
        use crate::tools::mcp::{
            McpInvalidationState, McpServerBinding, McpServerRuntime, McpTransportConfig,
        };
        use std::collections::BTreeMap;

        let binding = McpServerBinding {
            credentials: crate::credentials::SourceCredentials {
                client_owned: true,
                ..Default::default()
            },
            transport: McpTransportConfig::StreamableHttp {
                endpoint,
                headers: BTreeMap::new(),
            },
            policy: crate::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            tool_permissions: BTreeMap::new(),
            plugin: None,
        };
        McpServerRuntime::connect_fixture(
            &McpServerId::new("redirected"),
            &binding,
            &crate::tools::Workspace::new(workspace).unwrap(),
            Arc::new(McpInvalidationState::new()),
        )
        .await
        .unwrap()
    }

    #[cfg(feature = "mcp-fixture")]
    #[tokio::test]
    async fn redirected_workspace_sdk_discovers_and_calls_a_routed_tool() {
        use crate::tools::mcp::fixture::{FixtureServer, ROUTED_TOOL};
        use rmcp::model::{CallToolRequestParams, ProtocolVersion};
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        let (landing, landing_guard) = super::WorkspaceFixtureGuard::bind().await;
        let fixture = FixtureServer {
            supported_versions: Some(vec![ProtocolVersion::V_2026_07_28]),
            modern_conformance_tools: true,
            ..Default::default()
        };
        let mut config = StreamableHttpServerConfig::default();
        config.allowed_hosts = vec![landing_guard.authority()];
        let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
            move || Ok(fixture.clone()),
            Arc::default(),
            config,
        );
        let routed = Arc::new(AtomicBool::new(false));
        let landing_app = axum::Router::new().nest_service("/mcp", service).layer(
            axum::middleware::from_fn_with_state(
                Arc::clone(&routed),
                |axum::extract::State(routed): axum::extract::State<Arc<AtomicBool>>,
                 request: axum::extract::Request,
                 next: axum::middleware::Next| async move {
                    if request
                        .headers()
                        .get("mcp-method")
                        .is_some_and(|value| value == "tools/call")
                    {
                        assert_eq!(request.headers()["mcp-param-region"], "us-west1");
                        assert!(!request.headers().contains_key(http::header::AUTHORIZATION));
                        routed.store(true, Ordering::Relaxed);
                    }
                    next.run(request).await
                },
            ),
        );
        let landing_server =
            tokio::spawn(async move { axum::serve(landing, landing_app).await.unwrap() });
        let (entry_guard, entry_server) = redirect_fixture(landing_guard.url("/mcp")).await;
        let workspace = tempfile::tempdir().unwrap();
        let runtime = connect_redirected_workspace(entry_guard.url("/mcp"), workspace.path()).await;
        let tools = runtime.list_tools().await.unwrap();
        assert!(tools.iter().any(|tool| tool.name == ROUTED_TOOL));
        let response = runtime
            .peer
            .call_tool(CallToolRequestParams::new(ROUTED_TOOL).with_arguments(
                serde_json::from_value(serde_json::json!({"region": "us-west1"})).unwrap(),
            ))
            .await
            .unwrap();
        assert!(
            serde_json::to_string(&response)
                .unwrap()
                .contains("us-west1")
        );
        assert!(
            routed.load(Ordering::Relaxed),
            "the SDK's routed call reached the redirect target"
        );
        runtime.close().await.unwrap();
        entry_server.abort();
        landing_server.abort();
    }

    #[cfg(feature = "mcp-fixture")]
    #[tokio::test]
    async fn redirected_stateful_workspace_session_discovers_tools_and_cleans_up_at_the_issuer() {
        check_redirected_stateful_workspace_session(WorkspaceRedirect::CrossOrigin).await;
    }

    #[cfg(feature = "mcp-fixture")]
    #[tokio::test]
    async fn same_origin_initialize_redirect_keeps_the_configured_session_path() {
        check_redirected_stateful_workspace_session(WorkspaceRedirect::SameOrigin).await;
    }

    #[cfg(feature = "mcp-fixture")]
    #[tokio::test]
    async fn initialize_redirect_returning_to_the_first_origin_pins_the_issuer_path() {
        check_redirected_stateful_workspace_session(WorkspaceRedirect::ReturnToStart).await;
    }

    #[cfg(feature = "mcp-fixture")]
    #[derive(PartialEq, Eq)]
    enum WorkspaceRedirect {
        CrossOrigin,
        SameOrigin,
        ReturnToStart,
    }

    #[cfg(feature = "mcp-fixture")]
    type ObservedSessions = Arc<std::sync::Mutex<Vec<(http::Method, http::HeaderValue, String)>>>;

    #[cfg(feature = "mcp-fixture")]
    async fn observe_stateful_workspace_session(
        axum::extract::State((observed, initialize_redirect)): axum::extract::State<(
            ObservedSessions,
            Option<String>,
        )>,
        axum::extract::OriginalUri(original): axum::extract::OriginalUri,
        request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        use axum::response::IntoResponse as _;
        use rmcp::model::{DiscoverRequestMethod, ErrorData, ServerJsonRpcMessage};

        // The fixture implements Discover even with only a legacy revision
        // configured. Require the SDK to fall back to Initialize.
        if request
            .headers()
            .get("mcp-method")
            .is_some_and(|method| method == "server/discover")
        {
            let body = axum::body::to_bytes(request.into_body(), 64 * 1024)
                .await
                .unwrap();
            let message = serde_json::from_slice(&body).unwrap();
            let id = super::request_id(&message).expect("Discover request ID");
            return axum::Json(ServerJsonRpcMessage::error(
                ErrorData::method_not_found::<DiscoverRequestMethod>(),
                Some(id),
            ))
            .into_response();
        }
        let path = original.path();
        if let Some(id) = request.headers().get("mcp-session-id") {
            observed
                .lock()
                .unwrap()
                .push((request.method().clone(), id.clone(), path.to_owned()));
        } else if let Some(issuer) = initialize_redirect
            && path == "/mcp"
            && request.method() == http::Method::POST
        {
            return (
                http::StatusCode::TEMPORARY_REDIRECT,
                [(http::header::LOCATION, issuer)],
            )
                .into_response();
        }
        next.run(request).await
    }

    #[cfg(feature = "mcp-fixture")]
    async fn check_redirected_stateful_workspace_session(topology: WorkspaceRedirect) {
        use crate::tools::mcp::fixture::FixtureServer;
        use rmcp::model::ProtocolVersion;
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };

        let observed: ObservedSessions = Arc::default();
        let (landing, landing_guard) = super::WorkspaceFixtureGuard::bind().await;
        let fixture = FixtureServer {
            supported_versions: Some(vec![ProtocolVersion::V_2025_11_25]),
            ..Default::default()
        };
        let mut config = StreamableHttpServerConfig::default();
        config.allowed_hosts = vec![landing_guard.authority()];
        let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
            move || Ok(fixture.clone()),
            Arc::default(),
            config,
        );
        let issuer = landing_guard.url("/issuer");
        let relay = if topology == WorkspaceRedirect::SameOrigin {
            None
        } else {
            Some(redirect_fixture(issuer.clone()).await)
        };
        let (entry, initialize_redirect) = match topology {
            WorkspaceRedirect::CrossOrigin => (relay.as_ref().unwrap().0.url("/mcp"), None),
            WorkspaceRedirect::SameOrigin => (landing_guard.url("/mcp"), Some(issuer)),
            WorkspaceRedirect::ReturnToStart => (
                landing_guard.url("/mcp"),
                Some(relay.as_ref().unwrap().0.url("/mcp")),
            ),
        };
        let app = axum::Router::new()
            .nest_service("/issuer", service.clone())
            .nest_service("/mcp", service)
            .layer(axum::middleware::from_fn_with_state(
                (observed.clone(), initialize_redirect),
                observe_stateful_workspace_session,
            ));
        let landing_server = tokio::spawn(async move { axum::serve(landing, app).await.unwrap() });
        let workspace = tempfile::tempdir().unwrap();
        let runtime = connect_redirected_workspace(entry, workspace.path()).await;
        assert_eq!(runtime.protocol_version(), &ProtocolVersion::V_2025_11_25);
        assert!(
            runtime
                .list_tools()
                .await
                .unwrap()
                .iter()
                .any(|tool| tool.name == "echo")
        );
        runtime.close().await.unwrap();
        let seen = observed.lock().unwrap();
        let (_, id, _) = seen
            .iter()
            .find(|(method, _, _)| *method == http::Method::DELETE)
            .expect("SDK cleanup reached the session server");
        assert!(
            seen.iter()
                .any(|(method, seen_id, _)| *method == http::Method::POST && seen_id == id)
        );
        let expected_path = if topology == WorkspaceRedirect::SameOrigin {
            "/mcp"
        } else {
            "/issuer"
        };
        assert!(seen.iter().all(|(_, _, path)| path == expected_path));
        if let Some((_, server)) = relay {
            server.abort();
        }
        landing_server.abort();
    }

    fn id(value: i64) -> RequestId {
        RequestId::Number(value)
    }

    /// Remote cleanup is attempted, but a server withholding its DELETE
    /// response cannot delay local close beyond the cleanup allowance.
    #[tokio::test]
    async fn remote_session_cleanup_is_attempted_and_bounded() {
        use axum::extract::State;
        use axum::http::StatusCode;
        use rmcp::transport::streamable_http_client::{StreamableHttpClient, StreamableHttpError};

        async fn withhold(State(entered): State<Arc<tokio::sync::Notify>>) -> StatusCode {
            entered.notify_one();
            std::future::pending().await
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/fast",
                axum::routing::delete(|| async { StatusCode::NO_CONTENT }),
            )
            .route("/slow", axum::routing::delete(withhold))
            .with_state(entered.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let (client, _) = super::McpHttpClient::new().unwrap();
        client
            .delete_session(
                format!("{endpoint}/fast").into(),
                "fixture".into(),
                None,
                std::collections::HashMap::new(),
            )
            .await
            .expect("successful remote cleanup");
        let deletion = tokio::spawn(async move {
            client
                .delete_session(
                    format!("{endpoint}/slow").into(),
                    "fixture".into(),
                    None,
                    std::collections::HashMap::new(),
                )
                .await
        });
        // Advance time only after the real server has received the DELETE.
        // No wall-clock speed assertion or timer race stands in for that proof.
        entered.notified().await;
        assert!(!deletion.is_finished());
        tokio::time::pause();
        tokio::time::advance(super::REMOTE_SESSION_CLEANUP_TIMEOUT).await;
        let outcome = deletion.await.unwrap();
        tokio::time::resume();
        assert!(
            matches!(outcome, Err(StreamableHttpError::Io(error)) if error.kind() == std::io::ErrorKind::TimedOut)
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    #[allow(
        clippy::too_many_lines,
        reason = "the same live HTTP peers prove JSON admission, cancellation and stream handoff"
    )]
    async fn independent_http_clients_share_decode_slots_and_release_on_sse_handoff() {
        use axum::body::{Body, Bytes};
        use axum::extract::State;
        use axum::http::{StatusCode, header};
        use axum::response::{IntoResponse as _, Response};
        use futures_util::StreamExt as _;
        use rmcp::model::ClientJsonRpcMessage;
        use rmcp::transport::streamable_http_client::{
            StreamableHttpClient, StreamableHttpPostResponse,
        };

        #[derive(Clone)]
        struct Peer {
            observed: tokio::sync::mpsc::UnboundedSender<String>,
            release_json: Arc<tokio::sync::Notify>,
        }

        async fn receive(
            State(peer): State<Peer>,
            axum::Json(message): axum::Json<serde_json::Value>,
        ) -> Response {
            let Some(id) = message["id"].as_i64() else {
                peer.observed
                    .send(message["method"].as_str().unwrap().to_owned())
                    .unwrap();
                return StatusCode::ACCEPTED.into_response();
            };
            peer.observed.send(id.to_string()).unwrap();
            if id == 1 {
                let partial = futures_util::stream::once(async {
                    Ok::<_, std::convert::Infallible>(Bytes::from_static(
                        br#"{"jsonrpc":"2.0","id":1,"result":"#,
                    ))
                });
                let rest = futures_util::stream::once(async move {
                    peer.release_json.notified().await;
                    Ok(Bytes::from_static(b"{}}"))
                });
                return Response::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from_stream(partial.chain(rest)))
                    .unwrap();
            }
            if id == 4 {
                return axum::Json(serde_json::json!({
                    "jsonrpc": "2.0", "id": id, "result": {},
                }))
                .into_response();
            }
            let stream = futures_util::stream::once(async {
                Ok::<_, std::convert::Infallible>(Bytes::from_static(b"id: cut-3\ndata: live\n\n"))
            });
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(
                    stream.chain(futures_util::stream::pending()),
                ))
                .unwrap()
        }

        async fn resume(State(peer): State<Peer>, headers: axum::http::HeaderMap) -> Response {
            let last = headers.get("last-event-id").unwrap().to_str().unwrap();
            peer.observed.send(format!("resume {last}")).unwrap();
            if last == "unsupported" {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from("id: next-3\ndata: resumed\n\n"))
                .unwrap()
        }

        let (seen, mut calls) = tokio::sync::mpsc::unbounded_channel();
        let release_json = Arc::new(tokio::sync::Notify::new());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint: Arc<str> = format!("http://{}", listener.local_addr().unwrap()).into();
        let app = axum::Router::new()
            .route("/", axum::routing::post(receive).get(resume))
            .with_state(Peer {
                observed: seen,
                release_json: release_json.clone(),
            });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (mut first, _) = super::McpHttpClient::new().unwrap();
        let (mut second, owner) = super::McpHttpClient::new().unwrap();
        let slots = Arc::new(super::Semaphore::new(1));
        first.ordinary_posts = slots.clone();
        second.ordinary_posts = slots.clone();
        let post_streams = Arc::new(super::Semaphore::new(1));
        let get_streams = Arc::new(super::Semaphore::new(1));
        first.sse_posts = post_streams.clone();
        second.sse_posts = post_streams.clone();
        first.sse_gets = get_streams.clone();
        second.sse_gets = get_streams.clone();

        let ping = |id| -> ClientJsonRpcMessage {
            serde_json::from_value(serde_json::json!({
                "jsonrpc": "2.0", "method": "ping", "id": id,
            }))
            .unwrap()
        };
        let empty_headers = std::collections::HashMap::new;
        let first_endpoint = endpoint.clone();
        let held = tokio::spawn(async move {
            first
                .post_message(first_endpoint, ping(1), None, None, empty_headers())
                .await
                .unwrap()
        });
        assert_eq!(calls.recv().await.as_deref(), Some("1"));
        assert_eq!(slots.available_permits(), 0);
        assert!(!held.is_finished());

        let admission = owner.admit(&id(2));
        let OutboundDispatch::Owned(_dispatch) = owner.begin_dispatch(&id(2)) else {
            panic!("admit the second request");
        };
        let mut queued = std::pin::pin!(second.post_message(
            endpoint.clone(),
            ping(2),
            None,
            None,
            empty_headers(),
        ));
        assert!(futures_util::poll!(&mut queued).is_pending());
        assert_eq!(
            calls.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        );

        let cancellation = serde_json::from_value(serde_json::json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": 1, "reason": "fixture"},
        }))
        .unwrap();
        let control = second
            .post_message(endpoint.clone(), cancellation, None, None, empty_headers())
            .await
            .unwrap();
        assert!(matches!(control, StreamableHttpPostResponse::Accepted));
        assert_eq!(
            calls.recv().await.as_deref(),
            Some("notifications/cancelled")
        );
        assert!(admission.terminate().awaits_release());
        assert!(queued.await.is_err());
        admission.released().await;
        assert_eq!(
            calls.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        );
        assert_eq!(slots.available_permits(), 0);

        let mut resumed = std::pin::pin!(second.post_message(
            endpoint.clone(),
            ping(3),
            None,
            None,
            empty_headers()
        ));
        assert!(futures_util::poll!(&mut resumed).is_pending());
        release_json.notify_one();
        assert!(matches!(
            held.await.unwrap(),
            StreamableHttpPostResponse::Json(..)
        ));
        let StreamableHttpPostResponse::Sse(mut response, _) = resumed.await.unwrap() else {
            panic!("open HTTP response stream");
        };
        assert_eq!(calls.recv().await.as_deref(), Some("3"));
        assert!(response.next().await.unwrap().is_ok());
        assert_eq!(
            slots.available_permits(),
            1,
            "handoff returns the JSON decode slot"
        );
        assert_eq!(post_streams.available_permits(), 0);
        let get_resume = |last_event_id: &str| {
            second.get_stream_with_max_sse_event_size(
                endpoint.clone(),
                None,
                Some(last_event_id.to_owned()),
                None,
                empty_headers(),
                64 * 1024,
            )
        };
        let mut resumed = get_resume("cut-3").await.unwrap();
        assert_eq!(calls.recv().await.as_deref(), Some("resume cut-3"));
        assert_eq!(get_streams.available_permits(), 0);
        assert_eq!(post_streams.available_permits(), 0);
        assert!(
            matches!(get_resume("cut-3").await, Err(super::StreamableHttpError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        assert_eq!(calls.recv().await.as_deref(), Some("resume cut-3"));
        assert!(matches!(
            get_resume("unsupported").await,
            Err(super::StreamableHttpError::ServerDoesNotSupportSse)
        ));
        assert_eq!(calls.recv().await.as_deref(), Some("resume unsupported"));
        assert!(
            matches!(second.post_message(endpoint.clone(), ping(5), None, None, empty_headers()).await,
                Err(super::StreamableHttpError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        assert_eq!(calls.recv().await.as_deref(), Some("5"));
        assert!(matches!(
            second
                .post_message(endpoint.clone(), ping(4), None, None, empty_headers())
                .await
                .unwrap(),
            StreamableHttpPostResponse::Json(..)
        ));
        assert_eq!(calls.recv().await.as_deref(), Some("4"));
        drop(response);
        assert_eq!(post_streams.available_permits(), 1);
        assert_eq!(get_streams.available_permits(), 0);
        assert!(resumed.next().await.unwrap().is_ok());
        assert!(resumed.next().await.is_none());
        assert!(resumed.next().await.is_none());
        assert_eq!(get_streams.available_permits(), 1);
        assert_eq!(
            calls.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        );
        server.abort();
        let _ = server.await;
    }

    /// A real HTTP/1 connection is reused only after the complete response
    /// body is consumed. Observe peer addresses at the server, not a builder
    /// setting or a timing threshold.
    #[tokio::test]
    async fn completed_http_requests_reuse_the_generation_connection() {
        use axum::extract::{ConnectInfo, State};
        use rmcp::transport::streamable_http_client::{
            StreamableHttpClient, StreamableHttpPostResponse,
        };
        use std::collections::HashMap;
        use std::net::SocketAddr;
        use std::sync::Mutex;

        type Peers = Arc<Mutex<Vec<SocketAddr>>>;
        async fn echo(
            ConnectInfo(peer): ConnectInfo<SocketAddr>,
            State(peers): State<Peers>,
            axum::Json(request): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            peers.lock().unwrap().push(peer);
            axum::Json(serde_json::json!({"jsonrpc":"2.0", "id":request["id"], "result":{}}))
        }

        let peers = Peers::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint: Arc<str> = format!("http://{}/mcp", listener.local_addr().unwrap()).into();
        let router = axum::Router::new()
            .route("/mcp", axum::routing::post(echo))
            .with_state(peers.clone());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let (client, ownership) = super::McpHttpClient::new().unwrap();
        for value in 1..=3 {
            let _admission = ownership.admit(&id(value));
            let _dispatch = dispatch(&ownership, value);
            let message = serde_json::from_value(serde_json::json!({
                "jsonrpc":"2.0", "id":value, "method":"ping"
            }))
            .unwrap();
            let response = client
                .post_message(endpoint.clone(), message, None, None, HashMap::new())
                .await
                .unwrap();
            assert!(matches!(response, StreamableHttpPostResponse::Json(_, _)));
        }
        // A different generation/credential binding receives a different
        // client and must not borrow this generation's idle connection.
        let (other, _) = super::McpHttpClient::new().unwrap();
        other
            .inner
            .post(endpoint.as_ref())
            .json(&serde_json::json!({"id":4}))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        server.abort();
        let _ = server.await;
        let observed = peers.lock().unwrap();
        assert_eq!(observed.len(), 4);
        assert!(
            observed[..3].iter().all(|peer| *peer == observed[0]),
            "completed responses must reuse one TCP connection: {observed:?}"
        );
        assert_ne!(observed[3], observed[0]);
    }

    /// Takes dispatch ownership, asserting it was not refused.
    fn dispatch(ownership: &Arc<McpHttpRequestOwnership>, value: i64) -> super::DispatchOwnership {
        match ownership.begin_dispatch(&id(value)) {
            OutboundDispatch::Owned(guard) => guard,
            OutboundDispatch::Refused => panic!("request {value} must be dispatchable"),
        }
    }

    /// Whether a future is still pending after every already-runnable task
    /// of this single-threaded test has had a chance to run.
    ///
    /// This is a scheduling fact, not a timing one: `yield_now` hands the
    /// runtime every task that is ready, so a proof that stays pending
    /// across it is pending because nothing has released it.
    async fn still_pending(future: impl std::future::Future<Output = ()>) -> bool {
        tokio::pin!(future);
        for _ in 0..64 {
            if futures_util::poll!(future.as_mut()).is_ready() {
                return false;
            }
            tokio::task::yield_now().await;
        }
        true
    }

    /// The release proof is a proof: it must not resolve while any local
    /// participant of the request — the outbound participant that has not
    /// reached the seam, the send future, the POST future, or the response
    /// body that future produced — can still act.
    #[tokio::test]
    async fn the_release_proof_resolves_only_after_every_local_owner_is_dropped() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(1));
        let dispatching = dispatch(&ownership, 1);
        // While only the outbound send owns the request, that is the owner a
        // termination has to wait for.
        let pre_registration = admission.terminate();
        assert!(pre_registration.awaits_release());
        assert!(
            still_pending(pre_registration.settled()).await,
            "the proof does not resolve while the outbound dispatch owns the request"
        );
        let guard = ownership.register(id(1));
        assert!(
            guard.terminate.is_cancelled(),
            "the POST inherits the termination and is pre-terminated"
        );
        // The baton passed to the POST, so the outbound send future
        // resolving is no longer what settlement waits for.
        drop(dispatching);
        assert!(
            still_pending(pre_registration.settled()).await,
            "the proof does not resolve while the POST owns the request"
        );
        drop(guard);
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            pre_registration.settled(),
        )
        .await
        .expect("anti-hang guard: dropping the owning guard releases the proof");
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// **Cancellation before the outbound seam consumed the request.** The
    /// request is admitted, rmcp has not called `Transport::send` for it yet,
    /// and the cancellation wins.
    ///
    /// The settlement is *not* immediate, and that is the whole finding: an
    /// outbound participant exists on rmcp's peer queue and is still capable
    /// of dispatching. Settlement completes exactly when that participant
    /// arrives and refuses — never merely because a token was set.
    #[tokio::test]
    async fn cancellation_before_dispatch_settles_only_when_the_seam_refuses() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(7));
        assert_eq!(
            ownership.phase_of(&id(7)),
            Some(RequestPhase::AwaitingDispatch),
            "the outbound participant exists and has not reached the seam"
        );
        let termination = admission.terminate();
        assert!(termination.terminated_local_request());
        assert!(
            termination.awaits_release(),
            "an outbound participant that can still dispatch is a pending local owner"
        );
        assert!(
            still_pending(termination.settled()).await,
            "settlement cannot complete while an outbound participant may still dispatch"
        );
        // The outbound seam is only reached now — and refuses, so the
        // request never leaves rustX.
        assert!(
            matches!(ownership.begin_dispatch(&id(7)), OutboundDispatch::Refused),
            "a terminated request is never handed to the transport"
        );
        assert_eq!(
            ownership.dispatch_refused(&id(7)),
            Some(true),
            "the refusal is recorded on the one lifecycle entry"
        );
        tokio::time::timeout(std::time::Duration::from_secs(30), termination.settled())
            .await
            .expect("anti-hang guard: the refusal releases the settlement");
        // Any POST that somehow still started owns no baton and can never
        // reach the network.
        assert!(
            ownership.register(id(7)).terminate.is_cancelled(),
            "a request with no dispatch ownership never registers an HTTP owner"
        );
        drop(admission);
        assert_eq!(
            ownership.outstanding_requests(),
            0,
            "the invocation's own forget point clears the entry"
        );
    }

    /// **The connection dies before the outbound participant arrives.** The
    /// participant can never reach the seam, so the generation says so
    /// explicitly rather than leaving the settlement waiting forever.
    #[tokio::test]
    async fn an_outbound_participant_that_can_never_arrive_settles_the_termination() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(21));
        let termination = admission.terminate();
        assert!(
            still_pending(termination.settled()).await,
            "the participant has not arrived and has not been proven unable to"
        );
        // rmcp's service loop ended: `Transport::close` (or the transport's
        // own drop) publishes that no further send can be called.
        ownership.no_further_dispatch();
        tokio::time::timeout(std::time::Duration::from_secs(30), termination.settled())
            .await
            .expect("anti-hang guard: a participant proven unable to arrive settles it");
        assert!(
            matches!(ownership.begin_dispatch(&id(21)), OutboundDispatch::Refused),
            "the closed seam refuses unconditionally"
        );
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// **A stale outbound continuation can never recreate lifecycle
    /// authority.** This is the review finding, pinned at the state machine
    /// with no transport and no timer.
    ///
    /// The old shape settled a pre-dispatch cancellation immediately, let
    /// the admission drop forget the entry, and then let the outbound
    /// participant's `entry(id).or_insert_with(..)` mint a **fresh,
    /// uncancelled** entry — dispatching a `tools/call` after its canonical
    /// terminal result already existed.
    #[tokio::test]
    async fn a_stale_outbound_continuation_never_resurrects_a_terminal_request() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(31));
        let termination = admission.terminate();
        // The invocation is done with its entry: it settles, reports, and
        // drops its admission. Under the old shape this was the point at
        // which the entry disappeared.
        drop(admission);
        assert_eq!(
            ownership.phase_of(&id(31)),
            Some(RequestPhase::AwaitingDispatch),
            "the entry outlives the admission precisely because a participant may still act"
        );
        // The stale participant finally runs.
        assert!(
            matches!(ownership.begin_dispatch(&id(31)), OutboundDispatch::Refused),
            "the participant attaches to the lifecycle entry it belongs to and fails closed"
        );
        assert_eq!(
            ownership.phase_of(&id(31)),
            None,
            "the refusal is the entry's last transition, so it is forgotten by it"
        );
        tokio::time::timeout(std::time::Duration::from_secs(30), termination.settled())
            .await
            .expect("anti-hang guard: the refusal releases the settlement");
        assert_eq!(
            ownership.outstanding_requests(),
            0,
            "the registry reaches zero once every participant is terminal"
        );
        // And a participant arriving after the entry is gone creates nothing
        // executable: one request id gets one monotone lifecycle.
        ownership.no_further_dispatch();
        assert!(
            matches!(ownership.begin_dispatch(&id(31)), OutboundDispatch::Refused),
            "a terminal request id never transitions back to executable"
        );
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// **Cancellation while live.** A POST owns the request; cancellation
    /// terminates that exact request and settlement waits for the release
    /// proof, never for a remote answer.
    #[tokio::test]
    async fn cancellation_while_live_terminates_that_exact_request() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(2));
        let dispatching = dispatch(&ownership, 2);
        let guard = ownership.register(id(2));
        assert_eq!(ownership.phase_of(&id(2)), Some(RequestPhase::HttpOwned));
        let termination = admission.terminate();
        assert!(
            termination.awaits_release(),
            "a live local owner must be proven released before settlement"
        );
        // The outbound send future resolving is deliberately not part of the
        // proof: settlement must never depend on rmcp servicing a send.
        drop(dispatching);
        assert!(
            still_pending(termination.settled()).await,
            "the POST still owns this request"
        );
        drop(guard);
        tokio::time::timeout(std::time::Duration::from_secs(30), termination.settled())
            .await
            .expect("anti-hang guard: the release proof resolves");
        assert_eq!(ownership.phase_of(&id(2)), Some(RequestPhase::Released));
    }

    /// **The response released before `handle.rx` delivery.** This is the
    /// race the previous shape could not see.
    ///
    /// Every local participant of the request is terminal — the POST
    /// finished, its body is gone, and the outbound send already handed the
    /// baton on — but rmcp has not delivered the correlated response into
    /// the executor's channel yet, so a deadline or cancellation can still
    /// land here. Under the old shape the request id was simply absent from
    /// the live map, which was read as "the POST has not started yet", and a
    /// pre-termination record was created for a request that could never
    /// register again and then survived until the connection generation
    /// closed.
    #[tokio::test]
    async fn cancellation_after_release_creates_no_record_and_leaks_nothing() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(3));
        let dispatching = dispatch(&ownership, 3);
        let guard = ownership.register(id(3));
        // The HTTP exchange completes normally: body consumed, POST done.
        // The outbound send future is still pending — rmcp has not resolved
        // it yet — and that deliberately does not hold the request open,
        // because the baton left it when the POST registered.
        drop(guard);
        assert_eq!(
            ownership.phase_of(&id(3)),
            Some(RequestPhase::Released),
            "the completed request is known to be released, not inferred to be unstarted"
        );
        // The correlated response has not reached the executor yet; the
        // deadline fires here.
        let termination = admission.terminate();
        assert!(
            matches!(termination, LocalRequestTermination::AlreadyReleased),
            "every local participant is already terminal, so nothing was terminated"
        );
        assert!(
            !termination.terminated_local_request(),
            "nothing was terminated, so a transport failure is still the transport's own fact"
        );
        termination.settled().await;
        // No future dispatch and no future registration can occur, and no
        // record was created to stop one.
        assert!(
            matches!(ownership.begin_dispatch(&id(3)), OutboundDispatch::Refused),
            "a released request id is never dispatched again"
        );
        drop(admission);
        drop(dispatching);
        assert_eq!(
            ownership.outstanding_requests(),
            0,
            "the race leaves no request lifecycle state behind"
        );
    }

    /// **`Released -> HttpOwned` is impossible.** A tracked POST registration
    /// requires the dispatch baton, so a released request cannot acquire a
    /// second HTTP owner, and its release proof stays terminal.
    #[tokio::test]
    async fn a_released_request_never_takes_http_ownership_again() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(41));
        let dispatching = dispatch(&ownership, 41);
        let live = ownership.register(id(41));
        assert_eq!(ownership.phase_of(&id(41)), Some(RequestPhase::HttpOwned));
        drop(live);
        drop(dispatching);
        assert_eq!(ownership.phase_of(&id(41)), Some(RequestPhase::Released));
        // The release proof has already been published for this request.
        let release_proof = admission.terminate();
        assert!(matches!(
            release_proof,
            LocalRequestTermination::AlreadyReleased
        ));

        // A stale or duplicate POST registration arrives.
        let stale = ownership.register(id(41));
        assert!(
            stale.terminate.is_cancelled(),
            "a registration with no dispatch baton is pre-cancelled and never reaches the network"
        );
        assert_eq!(
            ownership.phase_of(&id(41)),
            Some(RequestPhase::Released),
            "the released request stays released: no second HTTP owner appears"
        );
        // Dropping the refused guard releases nothing that belongs to the
        // request, and the original release proof stays terminal.
        drop(stale);
        assert_eq!(ownership.phase_of(&id(41)), Some(RequestPhase::Released));
        release_proof.settled().await;
        // A duplicate dispatch after release fails closed the same way.
        assert!(
            matches!(ownership.begin_dispatch(&id(41)), OutboundDispatch::Refused),
            "one request id gets one monotone lifecycle"
        );
        assert_eq!(ownership.phase_of(&id(41)), Some(RequestPhase::Released));
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// A POST cannot register before the outbound participant has taken the
    /// baton: no local activity of a request can exist before its dispatch
    /// is owned.
    #[tokio::test]
    async fn a_post_without_the_dispatch_baton_is_refused() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(43));
        let premature = ownership.register(id(43));
        assert!(
            premature.terminate.is_cancelled(),
            "an AwaitingDispatch request has no POST to register"
        );
        assert_eq!(
            ownership.phase_of(&id(43)),
            Some(RequestPhase::AwaitingDispatch),
            "the refused registration changed nothing"
        );
        drop(premature);
        let dispatching = dispatch(&ownership, 43);
        let live = ownership.register(id(43));
        assert!(!live.terminate.is_cancelled());
        drop(live);
        drop(dispatching);
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// **Normal successful requests clean up their own state.** No
    /// cancellation, no close: after many complete exchanges the registry is
    /// empty, so the memory bound is the in-flight request count and not the
    /// count of requests this generation ever served.
    #[tokio::test]
    async fn many_successful_requests_leave_an_empty_registry() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        for value in 0..1_000 {
            let admission = ownership.admit(&id(value));
            let dispatching = dispatch(&ownership, value);
            let guard = ownership.register(id(value));
            drop(guard);
            drop(dispatching);
            drop(admission);
        }
        assert_eq!(
            ownership.outstanding_requests(),
            0,
            "every request forgets its own state at its own terminal point"
        );
    }

    /// **Many released-versus-cancellation races.** The state stays bounded
    /// by the requests actually in flight, whichever way each race lands.
    #[tokio::test]
    async fn many_cancellation_races_stay_bounded_by_the_in_flight_set() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        for value in 0..2_000 {
            let admission = ownership.admit(&id(value));
            let dispatching = dispatch(&ownership, value);
            let guard = ownership.register(id(value));
            if value % 2 == 0 {
                // The release wins the race.
                drop(guard);
                drop(dispatching);
                assert!(matches!(
                    admission.terminate(),
                    LocalRequestTermination::AlreadyReleased
                ));
            } else {
                // The cancellation wins the race.
                let termination = admission.terminate();
                assert!(termination.awaits_release());
                drop(guard);
                drop(dispatching);
                termination.settled().await;
            }
            drop(admission);
            assert_eq!(
                ownership.outstanding_requests(),
                0,
                "request {value} left no state behind"
            );
        }
    }

    /// An unrelated request is untouched by another's termination.
    #[tokio::test]
    async fn termination_is_per_request() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let kept_admission = ownership.admit(&id(1));
        let doomed_admission = ownership.admit(&id(2));
        let _kept_dispatch = dispatch(&ownership, 1);
        let _doomed_dispatch = dispatch(&ownership, 2);
        let kept = ownership.register(id(1));
        let doomed = ownership.register(id(2));
        doomed_admission.terminate();
        assert!(doomed.terminate.is_cancelled());
        assert!(
            !kept.terminate.is_cancelled(),
            "only the named request ends"
        );
        drop(kept_admission);
    }

    /// Every outstanding pre-dispatch termination is honoured, however many
    /// are open at once. The count is not a bound: a forgotten record would
    /// let a POST reach the server *after* its tool call had already
    /// settled.
    #[tokio::test]
    async fn every_outstanding_pre_dispatch_termination_is_honoured() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let outstanding = 512_i64;
        let admissions: Vec<_> = (0..outstanding)
            .map(|value| ownership.admit(&id(value)))
            .collect();
        let terminations: Vec<_> = admissions
            .iter()
            .map(McpRequestAdmissionExt::terminate_admission)
            .collect();
        assert!(
            terminations
                .iter()
                .all(LocalRequestTermination::awaits_release),
            "each one waits for its own outbound participant"
        );
        // Dispatch order is rmcp's, not settlement's, so the oldest
        // termination must hold as surely as the newest.
        for value in (0..outstanding).rev() {
            assert!(
                matches!(
                    ownership.begin_dispatch(&id(value)),
                    OutboundDispatch::Refused
                ),
                "request {value} was terminated before dispatch and must never reach \
                 the transport"
            );
        }
        for termination in &terminations {
            tokio::time::timeout(std::time::Duration::from_secs(30), termination.settled())
                .await
                .expect("anti-hang guard: every refusal releases its own settlement");
        }
        drop(admissions);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// One request id owns one lifecycle entry per connection generation.
    /// A duplicate dispatch or a duplicate registration fails closed rather
    /// than overwriting the ownership state the live request is using.
    #[tokio::test]
    async fn duplicate_dispatch_and_registration_fail_closed() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(5));
        let dispatching = dispatch(&ownership, 5);
        assert!(
            matches!(ownership.begin_dispatch(&id(5)), OutboundDispatch::Refused),
            "a second outbound send for a live request id is refused"
        );
        assert_eq!(
            ownership.phase_of(&id(5)),
            Some(RequestPhase::DispatchOwned),
            "the refused duplicate did not disturb the live dispatch ownership"
        );
        let live = ownership.register(id(5));
        let duplicate = ownership.register(id(5));
        assert!(
            duplicate.terminate.is_cancelled(),
            "the duplicate registration can never reach the network"
        );
        assert!(
            !live.terminate.is_cancelled(),
            "the live registration is untouched by the refused duplicate"
        );
        // The refused duplicate owns nothing, so dropping it releases
        // nothing that belongs to the live request.
        drop(duplicate);
        assert_eq!(ownership.phase_of(&id(5)), Some(RequestPhase::HttpOwned));
        drop(live);
        assert_eq!(ownership.phase_of(&id(5)), Some(RequestPhase::Released));
        drop(dispatching);
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// A request that is not a tool invocation has no lifecycle entry, so
    /// its POST registers untracked and creates nothing for anyone to
    /// forget.
    #[tokio::test]
    async fn an_untracked_request_creates_no_lifecycle_state() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let guard = ownership.register(id(11));
        assert!(!guard.terminate.is_cancelled());
        assert_eq!(ownership.outstanding_requests(), 0);
        drop(guard);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    /// The generation's outbound seam ending terminates every request it
    /// still owns, so drain inherits no live per-request control primitive —
    /// and it clears the entries that only existed to bind a dispatch that
    /// can no longer happen.
    #[tokio::test]
    async fn close_terminates_and_clears_what_the_generation_still_owns() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admissions: Vec<_> = (1..=5).map(|value| ownership.admit(&id(value))).collect();
        let dispatches: Vec<_> = (1..=5).map(|value| dispatch(&ownership, value)).collect();
        let guards: Vec<_> = (1..=5).map(|value| ownership.register(id(value))).collect();
        // A request the outbound seam opened whose invocation never arrived.
        assert!(matches!(
            ownership.begin_dispatch(&id(99)),
            OutboundDispatch::Owned(_)
        ));
        // Runtime close cancels every request; it decides nothing about
        // participants that have not arrived.
        ownership.terminate_all();
        assert!(guards.iter().all(|guard| guard.terminate.is_cancelled()));
        // The transport's own close then publishes that no dispatch can
        // arrive again.
        ownership.no_further_dispatch();
        drop(guards);
        drop(dispatches);
        drop(admissions);
        assert_eq!(
            ownership.outstanding_requests(),
            0,
            "close leaves no request lifecycle state alive"
        );
    }

    #[test]
    fn workspace_http_reexec_proof_rejects_zero_tests_run() {
        use std::os::unix::process::ExitStatusExt;

        let dir = tempfile::tempdir().unwrap();
        let proof_path = dir.path().join("proof.marker");
        let empty_output = std::process::Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: b"\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 108 filtered out; finished in 0.00s\n\n".to_vec(),
            stderr: Vec::new(),
        };
        assert!(
            super::workspace_http::verify_reexec_proof(
                "target::exact_test",
                &empty_output,
                &proof_path
            )
            .is_err()
        );

        std::fs::write(&proof_path, "target::exact_test").unwrap();
        assert!(
            super::workspace_http::verify_reexec_proof(
                "target::exact_test",
                &empty_output,
                &proof_path
            )
            .is_err()
        );

        let passed_output = std::process::Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: b"\nrunning 1 test\ntest target::exact_test ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 107 filtered out; finished in 0.10s\n\n".to_vec(),
            stderr: Vec::new(),
        };
        assert!(
            super::workspace_http::verify_reexec_proof(
                "target::exact_test",
                &passed_output,
                &proof_path
            )
            .is_ok()
        );
    }

    /// A borrow-free way to call [`super::McpRequestAdmission::terminate`]
    /// through a shared reference in an iterator chain.
    trait McpRequestAdmissionExt {
        fn terminate_admission(&self) -> LocalRequestTermination;
    }

    impl McpRequestAdmissionExt for super::McpRequestAdmission {
        fn terminate_admission(&self) -> LocalRequestTermination {
            self.terminate()
        }
    }
}
